//! The recording thread's memos (`vka_tex.c` 4337-4408, 4487-4528 and 4946-5008): the views, the pending
//! answers, the texel buffers, the classes and the samplers a draw asks for over and over.
//!
//! One thread at a time uses them — the replay's, or the submitting one inline — so they are one
//! [`Memos`] behind a static with an [`UnsafeCell`], made zeroed on the heap once and never on a game
//! thread's stack. An entry is only read after [`hit`] said yes, so an entry may hold the address of an
//! image that is gone.

use super::cache;
use super::id::{self, Out};
use super::remake;
use super::registry;
use super::rules;
use super::sys;
use super::tables;
use super::viewof;
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::cell::UnsafeCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// `TREG_GPU`: IDs from here are kept for direct binds, not in Vulkan set 1.
const GPU: i32 = registry::GPU;
/// `4096 * 8`: every pool's span of sampler IDs.
const SAMP_IDS: i32 = registry::SAMP_IDS;
/// `g_vm`.
const VM: usize = 8192;
/// `g_pm`.
const PM: usize = 4096;
/// `vka_tex_id_tbuf_rec`'s table.
const TB: usize = 2048;
/// `vka_tex_id_class_rec`'s table.
const CL: usize = 8192;
/// `vka_samp_id_rec`'s memo.
const SM: usize = 2048;
/// `g_ism`.
const IS: usize = 4096;
/// `vka_samp_id_rec`'s line: the first eight nearest samplers, then nothing more.
const SAMP_LOG: u32 = 8;
/// `VKSF_LINEAR` (vka_sampfilter.h): the format feature a linear filter needs. The tests below ask for it.
#[cfg(test)]
const VKSF_LINEAR: u32 = 0x1000;

/// `vmemo`: the view memo. The view's resolved format is kept with its handle.
#[derive(Clone, Copy)]
struct VMemo {
    id: i32,
    dim: u8,
    ver: u32,
    tg: u32,
    im: *mut Img,
    v: VkImageView,
    fmt: VkFormat,
    stamp: tables::Stamp,
}

/// `pmemo`: the per-submission premake memo.
#[derive(Clone, Copy)]
struct PMemo {
    sub: u64,
    id: i32,
    dim: u8,
    ver: u32,
    tg: u32,
    stamp: tables::Stamp,
}

/// `vka_tex_id_tbuf_rec`'s entry.
#[derive(Clone, Copy)]
struct TBEntry {
    id: i32,
    want: u8,
    storage: u8,
    ok: u8,
    ver: u32,
    addr: u64,
    bytes: u64,
    fmt: VkFormat,
    texel: u32,
}

/// `vka_tex_id_class_rec`'s entry.
#[derive(Clone, Copy)]
struct CLEntry {
    id: i32,
    ver: u32,
    cls: i32,
}

/// `vka_samp_id_rec`'s memo entry.
#[derive(Clone, Copy)]
struct SMEntry {
    id: i32,
    ver: u32,
    fmt: VkFormat,
    s: VkSampler,
}

/// `ismemo`: the combined image+sampler descriptor memo.
#[derive(Clone, Copy)]
struct ISMemo {
    tid: i32,
    sid: i32,
    dim: u8,
    tver: u32,
    sver: u32,
    tg: u32,
    im: *mut Img,
    v: VkImageView,
    s: VkSampler,
    stamp: tables::Stamp,
}

/// The six tables, zeroed: the C's `g_vm`, `g_pm`, the two statics of the rec functions, `memo` and
/// `g_ism`.
pub struct Memos {
    vm: [VMemo; VM],
    pm: [PMemo; PM],
    tb: [TBEntry; TB],
    cl: [CLEntry; CL],
    sm: [SMEntry; SM],
    is: [ISMemo; IS],
}

// SAFETY: one thread at a time uses the memos, as the C's statics are.
unsafe impl Sync for Memos {}

/// One thread at a time: the replay's, or the submitting one inline. The 28,672 entries are made zeroed
/// on the heap once, so they are never on a game thread's stack.
struct One(UnsafeCell<Memos>);
// SAFETY: one thread at a time is here, and no reference outlives the call.
unsafe impl Send for One {}
// SAFETY: one thread at a time is here.
unsafe impl Sync for One {}

static MEMOS: OnceLock<Box<One>> = OnceLock::new();

fn m() -> &'static mut Memos {
    let b = MEMOS.get_or_init(|| {
        // Zeroed straight into the heap: a Memos is near a megabyte and must not be built on a stack.
        // SAFETY: the layout is One's, and the block is never freed.
        let p = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::new::<One>()) }.cast::<One>();
        // SAFETY: p is a block of One's size and alignment.
        unsafe { Box::from_raw(p) }
    });
    // SAFETY: one thread at a time is here, and no reference outlives the call.
    unsafe { &mut *b.0.get() }
}

/// `vm_slot`: the view memo of (id, dim).
fn vm_slot(id: i32, dim: u8) -> *mut VMemo {
    let i = ((id as u32).wrapping_mul(2654435761) ^ (dim as u32).wrapping_mul(40503)) & (VM as u32 - 1);
    std::ptr::from_mut(&mut m().vm[i as usize])
}

/// `vm_hit`: the memo holds (id, dim) and nothing moved since: the same registration version, the same
/// generation, a stamp still current, and the image not a target of the open pass.
fn hit(slot: *const VMemo, id: i32, dim: u8) -> bool {
    // SAFETY: slot is a view memo slot.
    let e = unsafe { &*slot };
    e.id == id
        && e.dim == dim
        && e.ver == registry::ver(id)
        && e.tg == cache::tgen()
        && cache::stamp_valid(e.stamp)
        && !viewof::in_fb(e.im)
}

/// `vka_tex_id_view_rec`: [`id::view`] for the recording thread, with the memo. Storage images take the
/// full path.
pub fn view_rec(id: i32, cb: VkCommandBuffer, dim: u8, storage: i32, actual: &mut VkFormat) -> VkImageView {
    if storage != 0 || id <= 0 || id >= GPU {
        let mut out = Out::new();
        let v = id::id_view(id, cb, dim, storage, VK_FORMAT_UNDEFINED, &mut out);
        *actual = out.actual;
        return v;
    }
    let slot = vm_slot(id, dim);
    if hit(slot, id, dim) {
        // SAFETY: the memo's image, when it has one.
        unsafe {
            if !(*slot).im.is_null() {
                (*(*slot).im).last_frame = sys::frame();
                (*(*slot).im).last_fence = sys::fence_last();
            }
        }
        *actual = unsafe { (*slot).fmt };
        return unsafe { (*slot).v };
    }
    // the generation and the version are read BEFORE id_view runs, and those older values go into the memo
    let tg = cache::tgen();
    let ver = registry::ver(id);
    let mut out = Out::new();
    let v = id::id_view(id, cb, dim, 0, VK_FORMAT_UNDEFINED, &mut out);
    if !out.im.is_null() {
        // SAFETY: out.im is the image id_view made.
        unsafe {
            (*out.im).last_frame = sys::frame();
            (*out.im).last_fence = sys::fence_last();
        }
    }
    // not memoized while its image waits to be remade
    if !v.is_null() && !out.im.is_null() && !viewof::in_fb(out.im) && !remake::relist_im_pending(out.im) {
        // SAFETY: slot is a view memo slot.
        unsafe { *slot = VMemo { id, dim, ver, tg, im: out.im, v, fmt: out.actual, stamp: out.stamp } };
    }
    *actual = out.actual;
    v
}

/// `vka_tex_id_view_samp_rec`: the same read through sampler ID `sid`, whose pinned level a view of the
/// open pass's own target follows. Such a view is never memoized, so the memo needs no sampler.
pub fn view_samp_rec(id: i32, sid: i32, cb: VkCommandBuffer, dim: u8, storage: i32, actual: &mut VkFormat) -> VkImageView {
    viewof::set_view_sid(sid);
    let v = view_rec(id, cb, dim, storage, actual);
    viewof::set_view_sid(0);
    v
}

/// `vka_tex_id_pending_rec`: false at once when the memo holds the ID (its image was made).
pub fn pending_rec(id: i32, dim: u8) -> bool {
    if id > 0 && id < GPU && hit(vm_slot(id, dim), id, dim) {
        return false;
    }
    id::pending(id)
}

/// `vka_tex_id_in_pass_rec`: the same question as [`id::in_pass`], answered from the memo when it holds
/// the ID.
pub fn in_pass_rec(id: i32, dim: u8) -> i32 {
    if viewof::fb_n() == 0 || id <= 0 {
        return 0;
    }
    if id < GPU {
        let slot = vm_slot(id, dim);
        // SAFETY: slot is a view memo slot.
        let e = unsafe { &*slot };
        if e.id == id && e.dim == dim && e.ver == registry::ver(id) && e.tg == cache::tgen() && cache::stamp_valid(e.stamp) && !e.im.is_null() {
            // SAFETY: e.im is the memo's image.
            return if viewof::in_fb(e.im) {
                if unsafe { (*e.im).f.kind } >= 3 {
                    2
                } else {
                    1
                }
            } else {
                0
            };
        }
    }
    id::in_pass(id)
}

/// `vka_tex_id_premake_rec`: once (id, dim) has been confirmed non-pending, slotted and stamped in
/// submission `sub`, subsequent draws in the same submission skip the pending and view lookups while its
/// registration and image epochs hold. True = the image is not made yet.
pub fn premake_rec(id: i32, cb: VkCommandBuffer, dim: u8, dry: bool, sub: u64) -> bool {
    if id <= 0 || id >= GPU {
        if pending_rec(id, dim) {
            if dry {
                return true;
            }
            id::view(id, cb, dim, 0);
            return true;
        }
        if dry {
            let mut a = VK_FORMAT_UNDEFINED;
            view_rec(id, cb, dim, 0, &mut a);
        }
        return false;
    }
    let tg = cache::tgen();
    let ver = registry::ver(id);
    let p = {
        let i = ((id as u32).wrapping_mul(7).wrapping_add(dim as u32) & (PM as u32 - 1)) as usize;
        std::ptr::from_mut(&mut m().pm[i])
    };
    // SAFETY: p is a premake slot.
    if unsafe { (*p).sub == sub && (*p).id == id && (*p).dim == dim && (*p).ver == ver && (*p).tg == tg && cache::stamp_valid((*p).stamp) } {
        return false;
    }
    let slot = vm_slot(id, dim);
    if hit(slot, id, dim) {
        stamp_view(slot, p, id, dim, sub, ver, tg);
        return false;
    }
    if id::pending(id) {
        if dry {
            return true;
        }
        let mut a = VK_FORMAT_UNDEFINED;
        view_rec(id, cb, dim, 0, &mut a);
        if hit(slot, id, dim) {
            stamp_view(slot, p, id, dim, sub, ver, tg);
        }
        return true;
    }
    if dry {
        let mut a = VK_FORMAT_UNDEFINED;
        view_rec(id, cb, dim, 0, &mut a);
        if hit(slot, id, dim) {
            stamp_view(slot, p, id, dim, sub, ver, tg);
        }
    }
    false
}

/// Writes the premake memo from the view memo's stamp, and stamps the image as used in this submission.
fn stamp_view(slot: *mut VMemo, p: *mut PMemo, id: i32, dim: u8, sub: u64, ver: u32, tg: u32) {
    // SAFETY: both are memo slots, and hit said the view memo holds an image.
    unsafe {
        (*(*slot).im).last_frame = sys::frame();
        (*(*slot).im).last_fence = sys::fence_last();
        *p = PMemo { sub, id, dim, ver, tg, stamp: (*slot).stamp };
    }
}

/// `vka_tex_id_tbuf_rec`: [`id::tbuf`] keyed by the registration version, so hot texel-buffer bindings
/// skip the cache's lock and [`id::tbuf`]'s feature cache.
pub fn tbuf_rec(id: i32, want: i32, storage: i32) -> Option<(usize, u64, VkFormat, u32)> {
    if id <= 0 || id >= GPU {
        return id::tbuf(id, want, storage);
    }
    let ver = registry::ver(id);
    let e = {
        let i = ((id as u32).wrapping_mul(13) ^ (want as u32).wrapping_mul(5) ^ (storage != 0) as u32) & (TB as u32 - 1);
        std::ptr::from_mut(&mut m().tb[i as usize])
    };
    // SAFETY: e is a texel buffer slot.
    let cur = unsafe { &*e };
    if cur.id == id && cur.want == want as u8 && cur.storage == (storage != 0) as u8 && cur.ver == ver {
        if cur.ok == 0 {
            return None;
        }
        return Some((cur.addr as usize, cur.bytes, cur.fmt, cur.texel));
    }
    let r = id::tbuf(id, want, storage);
    // SAFETY: e is a texel buffer slot.
    unsafe {
        *e = TBEntry {
            id,
            want: want as u8,
            storage: (storage != 0) as u8,
            ok: r.is_some() as u8,
            ver,
            addr: r.map_or(0, |(a, _, _, _)| a as u64),
            bytes: r.map_or(0, |(_, n, _, _)| n),
            fmt: r.map_or(VK_FORMAT_UNDEFINED, |(_, _, f, _)| f),
            texel: r.map_or(0, |(_, _, _, t)| t),
        };
    }
    r
}

/// `vka_tex_id_class_rec`: [`id::class`] by ID, valid while the ID was not registered again.
pub fn class_rec(id: i32) -> i32 {
    if id <= 0 || id >= GPU {
        return id::class(id);
    }
    let ver = registry::ver(id);
    let e = {
        let i = (id as u32 & (CL as u32 - 1)) as usize;
        std::ptr::from_mut(&mut m().cl[i])
    };
    // SAFETY: e is a class slot.
    let cur = unsafe { &*e };
    if cur.id == id && cur.ver == ver {
        return cur.cls;
    }
    let c = id::class(id);
    // SAFETY: e is a class slot.
    unsafe { *e = CLEntry { id, ver, cls: c } };
    c
}

/// `vka_samp_id_rec`: the sampler of ID `id` read in format `fmt`, memoized by the registration version.
/// A format the device cannot filter as the sampler asks is sampled nearest instead, and logged.
pub fn samp_rec(id: i32, fmt: VkFormat) -> VkSampler {
    if id <= 0 || id >= SAMP_IDS {
        return VkSampler::NULL;
    }
    let i = ((id as u32).wrapping_add(31u32.wrapping_mul(fmt as u32)) & (SM as u32 - 1)) as usize;
    let slot = std::ptr::from_mut(&mut m().sm[i]);
    let ver = registry::sver(id);
    // SAFETY: slot is a sampler memo slot.
    if unsafe { (*slot).id == id && (*slot).ver == ver && (*slot).fmt == fmt && (*slot).s.0 != 0 } {
        return unsafe { (*slot).s };
    }
    let s = {
        let mut c = cache::lock();
        let mut s = VkSampler::NULL;
        if (id as usize) < c.samp.sreg.len() {
            if (id as usize) >= c.samp.sres.len() {
                c.samp.sres.resize(id as usize + 1, [VkSampler::NULL; 2]);
            }
            let p = c.samp.sreg[id as usize];
            let required = if fmt == VK_FORMAT_UNDEFINED { 0 } else { rules::filter_needs(&p, sys::minmax()) };
            let nearest = required != 0 && sys::feats(fmt) & required == 0;
            if c.samp.sres[id as usize][nearest as usize].0 == 0 {
                if nearest {
                    let mut n = p;
                    rules::filter_nearest(&mut n);
                    s = c.samp.of(&n, &sys::limits(), sys::minmax());
                    static NOTES: AtomicU32 = AtomicU32::new(0);
                    if s.0 != 0 && NOTES.load(Ordering::Relaxed) < SAMP_LOG {
                        NOTES.fetch_add(1, Ordering::Relaxed);
                        sys::log(&format!(
                            "sampler ID {id}: VkFormat {fmt} does not support its filter (min {}, mag {}); nearest sampling for this view",
                            p.minf, p.magf
                        ));
                    }
                } else {
                    s = c.samp.of(&p, &sys::limits(), sys::minmax());
                }
                c.samp.sres[id as usize][nearest as usize] = s;
            } else {
                s = c.samp.sres[id as usize][nearest as usize];
            }
        }
        s
    };
    // SAFETY: slot is a sampler memo slot.
    unsafe { *slot = SMEntry { id, ver, fmt, s } };
    s
}

/// `vka_tex_img_samp_rec`: the combined image+sampler descriptor memo for the recording thread. The memo
/// takes the view memo's stamp and image, not new ones.
pub fn img_samp_rec(tid: i32, sid: i32, cb: VkCommandBuffer, dim: u8, frame: u64, fence: u64) -> Option<(VkImageView, VkSampler)> {
    if tid <= 0 || tid >= GPU || sid < 0 || sid >= SAMP_IDS {
        return None;
    }
    if registry::is_buffer(tid) {
        return None;
    }
    let tg = cache::tgen();
    let tver = registry::ver(tid);
    let sver = if sid != 0 { registry::sver(sid) } else { 0 };
    let slot = {
        let i = ((tid as u32).wrapping_mul(131) ^ (sid as u32).wrapping_mul(17) ^ dim as u32) & (IS as u32 - 1);
        std::ptr::from_mut(&mut m().is[i as usize])
    };
    // SAFETY: slot is a descriptor memo slot.
    let cur = unsafe { &*slot };
    if cur.tid == tid && cur.sid == sid && cur.dim == dim && cur.tver == tver && cur.sver == sver && cur.tg == tg && cache::stamp_valid(cur.stamp) && !cur.im.is_null() && !viewof::in_fb(cur.im) {
        // SAFETY: cur.im is the memo's image.
        unsafe {
            if (*cur.im).last_frame != frame {
                (*cur.im).last_frame = frame;
            }
            if (*cur.im).last_fence != fence {
                (*cur.im).last_fence = fence;
            }
        }
        return Some((cur.v, cur.s));
    }
    let mut fmt = VK_FORMAT_UNDEFINED;
    let v = view_samp_rec(tid, sid, cb, dim, 0, &mut fmt);
    if v.is_null() {
        return None;
    }
    let mut s = if sid != 0 { samp_rec(sid, fmt) } else { VkSampler::NULL };
    if s.0 == 0 {
        s = cache::lock().samp.default();
    }
    let vm = vm_slot(tid, dim);
    // SAFETY: both are memo slots.
    unsafe {
        let vme = &*vm;
        if vme.id == tid && vme.dim == dim && vme.ver == tver && vme.tg == tg && !vme.im.is_null() && !viewof::in_fb(vme.im) {
            *slot = ISMemo { tid, sid, dim, tver, sver, tg, im: vme.im, v, s, stamp: vme.stamp };
        }
    }
    Some((v, s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::{self, Cache};
    use super::super::registry::TexObj;
    use super::super::rules::Sampler;
    use super::super::viewof;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;

    fn setup() {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.feats.push((RGBA8, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VKSF_LINEAR));
            m.feat_default = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
            for _ in 0..64 {
                m.views.push((VK_SUCCESS, VkImageView(21)));
            }
            m.samplers.push((VK_SUCCESS, VkSampler(31)));
            m.samplers.push((VK_SUCCESS, VkSampler(32)));
        });
        viewof::feedback(&[], &[]);
        *cache::lock() = Cache::new();
    }

    /// A registered ID whose serial has an image, held `holds` times.
    fn put(id: i32, holds: i32) -> *mut Img {
        let mut c = cache::lock();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 1000 + id as u64;
            (*im).d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 4096, layer_size: 4096, align: 256, layers: 1, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: RGBA8, view: RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).img = VkImage(9);
            (*im).usage = VK_IMAGE_USAGE_SAMPLED_BIT;
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).fl.any = 1;
            (*im).holds = holds;
        }
        c.map_put(1000 + id as u64, im);
        let mut t = TexObj::default();
        t.serial = 1000 + id as u64;
        t.d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
        c.reg.register(id, Some(&t), None, false, 0);
        im
    }

    /// How many views have been made since the test began.
    fn views_made() -> usize {
        sys::events().iter().filter(|e| e.what == "view").count()
    }

    /// Drops an image's view list without freeing it, so the next read makes a view again. A view of an
    /// image already in its list is reused, which would hide a memo miss.
    fn forget_views(im: *mut Img) {
        let _c = cache::lock();
        // SAFETY: im is the image under test.
        unsafe { (*im).views = std::ptr::null_mut() };
    }

    #[test]
    fn a_view_memo_hits_and_each_of_its_conditions_misses() {
        let _g = guard();
        setup();
        let mut a = VK_FORMAT_UNDEFINED;
        let mut b = VK_FORMAT_UNDEFINED;
        // a hit: a fresh image makes its view once, and the second read makes nothing
        let im = put(7, 0);
        let before = views_made();
        assert_eq!(view_rec(7, VkCommandBuffer::NULL, 1, 0, &mut a), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        assert_eq!(view_rec(7, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        assert_eq!(a, b);
        // a storage read never memoizes, and takes the full path
        let mut s = VK_FORMAT_UNDEFINED;
        view_rec(7, VkCommandBuffer::NULL, 1, rules::VIEW_STORAGE, &mut s);
        // another dim (the same 2D, as an array): a miss, and then a hit of its own
        put(11, 0);
        let before = views_made();
        assert_eq!(view_rec(11, VkCommandBuffer::NULL, 1 | 8, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        assert_eq!(view_rec(11, VkCommandBuffer::NULL, 1 | 8, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        // the registration again: a new version, a miss
        {
            let mut c = cache::lock();
            let mut t = TexObj::default();
            t.serial = 1000 + 12 as u64;
            t.d = TexDesc { target: TARGET_2D, format: 0x25, ..Default::default() };
            c.reg.register(12, Some(&t), None, false, 0);
        }
        put(12, 0);
        let before = views_made();
        assert_eq!(view_rec(12, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        {
            let mut c = cache::lock();
            let mut t = TexObj::default();
            // another serial as well: the registration is new, so its image is made again
            t.serial = 1000 + 112 as u64;
            t.d = TexDesc { target: TARGET_2D, format: 0x25, ..Default::default() };
            c.reg.register(12, Some(&t), None, false, 0);
        }
        let before = views_made();
        assert_eq!(view_rec(12, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        // the generation raised: a miss
        let im13 = put(13, 0);
        let before = views_made();
        assert_eq!(view_rec(13, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        Cache::raise_tgen();
        forget_views(im13);
        let before = views_made();
        assert_eq!(view_rec(13, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        // the serial's bucket versioned: the stamp is not current, a miss, and the image is made again
        put(14, 0);
        let before = views_made();
        assert_eq!(view_rec(14, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        {
            let mut c = cache::lock();
            c.map_del(1000 + 14 as u64);
        }
        let before = views_made();
        assert_eq!(view_rec(14, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        // a target of the open pass: the read still answers, and the pass's question is answered from
        // the registration, not from a memo that was not kept
        let im2 = put(8, 0);
        viewof::feedback(&[im2], &[0]);
        assert_eq!(view_rec(8, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(view_rec(8, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(in_pass_rec(8, 1), 1);
        viewof::feedback(&[], &[]);
        // once it is not a target the memo is kept: the second read of a fresh ID makes nothing
        let im3 = put(10, 0);
        let before = views_made();
        assert_eq!(view_rec(10, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(view_rec(10, VkCommandBuffer::NULL, 1, 0, &mut b), VkImageView(21));
        assert_eq!(views_made() - before, 1);
        assert_eq!(in_pass_rec(10, 1), 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 0);
        assert!(!im3.is_null());
    }

    #[test]
    fn one_id_has_two_samplers_and_each_is_made_once() {
        let _g = guard();
        setup();
        {
            let mut c = cache::lock();
            // a mip filter and linear magnification: LINEAR is required
            c.samp.register(
                3,
                &Sampler { minf: 3, magf: 1, ws: 0, wt: 0, wr: 0, cmp_mode: 0, cmp_func: 0, reduction: 0, lod_min: 0.0, lod_max: 4.0, lod_bias: 0.0, aniso: 1.0, border: [0.0; 4] },
            );
        }
        // RGBA8 has the feature: the sampler as registered, kept beside it
        let a = samp_rec(3, RGBA8);
        assert_eq!(a, VkSampler(31));
        assert_eq!(samp_rec(3, RGBA8), a);
        // R8_UNORM has none: nearest sampling, kept in the other half, and the line
        let b = samp_rec(3, VK_FORMAT_R8_UNORM);
        assert_eq!(b, VkSampler(32));
        assert_eq!(samp_rec(3, VK_FORMAT_R8_UNORM), b);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("nearest sampling for this view")));
        {
            let c = cache::lock();
            assert_eq!(c.samp.sres[3], [VkSampler(31), VkSampler(32)]);
        }
        // an ID that is not registered, and one past the span: no sampler
        assert!(samp_rec(40_000, RGBA8).is_null());
        assert!(samp_rec(0, RGBA8).is_null());
    }

    #[test]
    fn premake_rec_answers_in_each_of_its_ways() {
        let _g = guard();
        setup();
        // an ID outside the memo's range is never pending and never memoized
        assert!(!premake_rec(1 << 20, VkCommandBuffer::NULL, 1, true, 1));
        assert!(!premake_rec(1 << 20, VkCommandBuffer::NULL, 1, false, 1));
        assert!(!premake_rec(0, VkCommandBuffer::NULL, 1, true, 1));
        // a registered ID whose image is not made: pending, so 1 dry and 1 not dry
        {
            let mut c = cache::lock();
            let mut t = TexObj::default();
            t.serial = 2000;
            t.d = TexDesc { target: TARGET_2D, format: 0x25, ..Default::default() };
            c.reg.register(9, Some(&t), None, false, 0);
        }
        assert!(premake_rec(9, VkCommandBuffer::NULL, 1, true, 1));
        assert!(premake_rec(9, VkCommandBuffer::NULL, 1, false, 1));
        // now the image is made: not pending, and the run makes the view memo
        put(9, 0);
        assert!(!premake_rec(9, VkCommandBuffer::NULL, 1, false, 2));
        // the same submission again: the premake memo answers 0 at once
        assert!(!premake_rec(9, VkCommandBuffer::NULL, 1, false, 2));
        // a dry run of another submission stamps it too
        assert!(!premake_rec(9, VkCommandBuffer::NULL, 1, true, 3));
        assert!(!premake_rec(9, VkCommandBuffer::NULL, 1, false, 3));
    }
}