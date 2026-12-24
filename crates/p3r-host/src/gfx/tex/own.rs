//! An image made again in place (`vka_tex.c` 1683-1740 and 1808-1889). A sparse texture whose pages or
//! mappings moved is rebased to a finer level, or two or more coarser, and made again; a zero-shared
//! image gets memory of its own at its first write. Both swap the new image's handles into the old one
//! and let the old go after the submission, or once its holders let it go.
//!
//! Every function is called with the cache's lock held and takes `c: &mut Cache`, except [`tex_own`] and
//! [`slots_now`], which take the lock themselves, let go of it, and take it again, at the C's places.

use super::cache::Cache;
use super::make::{self, Src, Want};
use super::paged;
use super::plan;
use super::registry;
use super::shape;
use super::sys;
use super::trace;
use super::whole::Img;
use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_3D};
use crate::gfx::vk::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// `NVN_TEXTURE_FLAGS_IMAGE`: an image with storage use keeps it when it is made again.
const F_IMAGE: i32 = 0x4;

/// `g_rebase`: how many times an image was made again, for the two lines' first 32.
static REBASE: AtomicU64 = AtomicU64::new(0);
/// `g_zown`: how many zero-shared images got memory of their own, for the line's first 16.
static ZOWN: AtomicU64 = AtomicU64::new(0);
/// The red line's first 8 refusals of memory of its own.
static ZFAIL: AtomicU64 = AtomicU64::new(0);

/// The description an image is made again from: the five fields the C sets, and nothing else. An image
/// that has storage use gets `NVN_TEXTURE_FLAGS_IMAGE`, so its storage use and learned formats stay.
fn src_of(im: *mut Img) -> (TexDesc, TexLayout) {
    // SAFETY: im is a live image.
    unsafe {
        let mut d = (*im).d;
        if (*im).usage & VK_IMAGE_USAGE_STORAGE_BIT != 0 {
            d.flags |= F_IMAGE;
        }
        (d, (*im).L)
    }
}

/// `img_rebase`: the image of texture `im` from level `base`, made again in place. 1 = it was made
/// again; 0 = it stays as it is.
pub fn rebase(c: &mut Cache, im: *mut Img, base: u32, cb: VkCommandBuffer) -> bool {
    let (d, l) = src_of(im);
    let t = Src { serial: unsafe { (*im).serial }, mem: unsafe { (*im).mem }, pool: unsafe { (*im).vpool }, off: 0, has_layout: false, d: &d, l: &l };
    // SAFETY: im is a live image.
    let f = unsafe { &(*im).f };
    let n = make::img_create(c, &t, f, base, Want { zero: false });
    if n.is_null() {
        return false;
    }
    // SAFETY: n is the image just made, im the one being rebased.
    let (n_base, n_levels, n_rs, n_bneed, n_dcap, n_bytes) = unsafe { ((*n).base, (*n).levels, !(*n).rs.is_null(), (*n).bneed, (*n).dcap, (*n).bytes) };
    // SAFETY: im is a live image.
    let (im_base, im_levels, im_rs, im_va) = unsafe { ((*im).base, (*im).levels, !(*im).rs.is_null(), (*im).va) };
    // Going finer but the address space (which still counts this image's own) did not take it: the image
    // stays as it is, rather than one at a coarser level or dense.
    if plan::rebase_kept(im_base, im_levels, im_rs, n_base, n_levels, n_rs, base) {
        let floored = base < im_base;
        // a start finer than im->base asks for more than im itself: n's ask may be of a coarser level
        let need = if n_bneed > im_va { n_bneed } else { im_va.wrapping_add(1) };
        // its dense images are capped: sparse_refresh does not make this one again
        if n_dcap != 0 {
            // SAFETY: im is a live image.
            unsafe { (*im).dcap = 1 };
        }
        c.img_bytes = c.img_bytes.wrapping_sub(n_bytes);
        // SAFETY: n is the image just made and no one holds it.
        unsafe { Cache::img_destroy(n.cast()) };
        if floored {
            // tried again once what the finer level asked for is free
            // SAFETY: im is a live image.
            unsafe {
                (*im).bfloor = im_base;
                (*im).bneed = need;
            }
        }
        return false;
    }
    // The C's calloc failing cannot happen here.
    let old = Cache::img_new();
    // SAFETY: old and im are images of their own.
    unsafe {
        (*old).img = (*im).img;
        (*old).m = (*im).m;
        (*old).views = (*im).views;
        (*old).rs = (*im).rs;
        (*old).va = (*im).va;
    }
    // SAFETY: im is a live image.
    let (ob, ol, obytes) = unsafe { ((*im).base, (*im).levels, (*im).bytes) };
    c.img_bytes = c.img_bytes.wrapping_sub(obytes);
    // SAFETY: n and im are images of their own; every field the C moves is moved.
    unsafe {
        (*im).img = (*n).img;
        (*im).m = (*n).m;
        (*im).views = std::ptr::null_mut();
        (*im).usage = (*n).usage;
        (*im).cflags = (*n).cflags;
        (*im).nvf = (*n).nvf;
        (*im).vf = (*n).vf;
        (*im).w = (*n).w;
        (*im).h = (*n).h;
        (*im).levels = (*n).levels;
        (*im).base = (*n).base;
        (*im).bytes = (*n).bytes;
        (*im).fl = (*n).fl;
        (*im).rs = (*n).rs;
        (*im).va = (*n).va;
        (*im).rs_tw = (*n).rs_tw;
        (*im).rs_th = (*n).rs_th;
        (*im).bfloor = (*n).bfloor;
        (*im).bneed = (*n).bneed;
        (*im).dcap = (*n).dcap;
    }
    // n is freed WITHOUT being destroyed: its handles now belong to im, and it was never an image that
    // died, so img_made's count is not let go of here.
    // SAFETY: n is the image just made and its handles moved to im.
    unsafe { drop(Box::from_raw(n)) };
    // old's address space, still counted, goes back at its img_destroy: a finer start is tried again once
    // enough is free.
    sys::after(sys::fence_last().wrapping_add(1), Some(Cache::img_destroy), old.cast());
    // the old views go with old: the recording memo must not hand them out again
    Cache::raise_tgen();
    // SAFETY: im is a live image.
    sys::img_barrier(cb, unsafe { (*im).img }, unsafe { (*im).aspect }, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    let nid = registry::redirty(c, Some(im));
    if REBASE.fetch_add(1, Ordering::Relaxed) < 32 {
        // SAFETY: im is a live image.
        unsafe {
            sys::log(&format!(
                "sparse texture serial {} {}x{} format {:#x}: levels {}+{} → {}+{} ({:.1} → {:.1} MiB of image memory, {} texture IDs written again)",
                (*im).serial,
                (*im).d.width,
                (*im).d.height,
                (*im).d.format,
                ob,
                ol,
                (*im).base,
                (*im).levels,
                obytes as f64 / 1048576.0,
                (*im).bytes as f64 / 1048576.0,
                nid
            ));
        }
    }
    true
}

/// `sparse_refresh`: a sparse texture whose pages or mappings changed: its finest mapped level moved
/// finer, or two or more coarser, → made again; else the changed parts uploaded.
pub fn sparse_refresh(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer) {
    // SAFETY: im is a live image.
    let (vpool, mem, d, l) = unsafe { ((*im).vpool, (*im).mem as usize as u64, (*im).d, (*im).L) };
    let (mut b, vmin) = shape::base(
        &d,
        &l,
        |o, len| sys::sparse_any(vpool.cast(), mem.wrapping_add(o), len),
        |o, len| sys::sparse_mapped(vpool.cast(), mem.wrapping_add(o), len),
    );
    // SAFETY: im is a live image.
    let (bfloor, bneed, dcap, rs) = unsafe { ((*im).bfloor, (*im).bneed, (*im).dcap, (*im).rs) };
    // levels left out for the sparse address space; tried again once what the finer level asked for is
    // free: a rebase counts the old image's address space until it goes, and a finer start must fit
    // beside the current image.
    if b < bfloor && sys::vks_va_free() < bneed {
        b = bfloor;
    }
    // a dense image under DM_VK_SPARSE_RES dense_mb=: no rebase to a start the cap moves back
    if dcap != 0 && rs.is_null() {
        let bd = shape::dense_floor(&d, &l, b);
        if bd > b {
            b = bd;
        }
    }
    // SAFETY: im is a live image.
    if vmin != unsafe { (*im).vmin } {
        // the views start elsewhere: the texture IDs that name it are written again
        if REBASE.load(Ordering::Relaxed) < 32 {
            // SAFETY: im is a live image.
            unsafe {
                sys::log(&format!(
                    "sparse texture serial {} {}x{} format {:#x}: sampled from level {} (was {})",
                    (*im).serial,
                    d.width,
                    d.height,
                    d.format,
                    vmin,
                    (*im).vmin
                ));
            }
        }
        // SAFETY: im is a live image.
        unsafe { (*im).vmin = vmin };
        registry::redirty(c, Some(im));
        // views now start at another level: the memo's views of the old range expire
        Cache::raise_tgen();
    }
    // A new image (rebase): its barrier and its whole upload in the upload batch when cb is the replay's
    // (nothing recorded before reads the new image).
    // SAFETY: im is a live image.
    let im_base = unsafe { (*im).base };
    if d.target != TARGET_3D && (b < im_base || b >= im_base.wrapping_add(2)) {
        let ucb = if !cb.is_null() && cb == sys::rp_cb() { sys::up_begin() } else { VkCommandBuffer::NULL };
        let rc = if !ucb.is_null() { ucb } else { cb };
        let made = rebase(c, im, b, rc);
        if made {
            paged::upload_sparse(c, im, rc, true);
        }
        if !ucb.is_null() {
            sys::up_end();
        }
        if made {
            return;
        }
    }
    paged::upload_sparse(c, im, cb, false);
}

/// `ds_here`: a depth image's first content goes into the submission being recorded when no pass is open
/// there, not into the upload batch: a clear has no staging for the batch to retire.
pub fn ds_here(im: *mut Img, cb: VkCommandBuffer) -> bool {
    // SAFETY: im is a live image.
    (unsafe { (*im).f.kind }) >= 3 && !cb.is_null() && cb == sys::rp_cb() && !sys::rp_is_open()
}

/// `img_own`: memory of its own for a zero-shared image at its first write. 1 = it has it already,
/// 2 = it got it now, 0 = it could not.
pub fn own(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer) -> i32 {
    // SAFETY: im is a live image.
    if !unsafe { (*im).m.z() } {
        return 1;
    }
    trace::vol(im, "takes memory of its own");
    let (d, l) = src_of(im);
    let t = Src { serial: unsafe { (*im).serial }, mem: unsafe { (*im).mem }, pool: std::ptr::null(), off: 0, has_layout: false, d: &d, l: &l };
    // SAFETY: im is a live image.
    let f = unsafe { &(*im).f };
    let ucb = if !sys::up_here() && !ds_here(im, cb) && !cb.is_null() && cb == sys::rp_cb() { sys::up_begin() } else { VkCommandBuffer::NULL };
    let rc = if !ucb.is_null() { ucb } else { cb };
    // SAFETY: im is a live image.
    let n = if !rc.is_null() {
        make::img_create(c, &t, f, unsafe { (*im).base }, Want { zero: false })
    } else {
        std::ptr::null_mut()
    };
    if n.is_null() {
        if !ucb.is_null() {
            sys::up_end();
        }
        if ZFAIL.fetch_add(1, Ordering::Relaxed) < 8 {
            // SAFETY: im is a live image.
            unsafe {
                sys::red(&format!(
                    "zero-shared image serial {} {}x{} format {:#x}: no memory of its own ({:.0} MiB{}): its writes go to the memory it shares",
                    (*im).serial,
                    (*im).w,
                    (*im).h,
                    (*im).d.format,
                    (*im).m.size as f64 / 1048576.0,
                    if rc.is_null() { ", no command buffer" } else { "" }
                ));
            }
        }
        return 0;
    }
    // SAFETY: n is the image just made.
    sys::img_barrier(rc, unsafe { (*n).img }, unsafe { (*n).aspect }, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    // SAFETY: n is the image just made.
    let rg = VkImageSubresourceRange {
        aspectMask: unsafe { (*n).aspect },
        baseMipLevel: 0,
        levelCount: VK_REMAINING_MIP_LEVELS,
        baseArrayLayer: 0,
        layerCount: VK_REMAINING_ARRAY_LAYERS,
    };
    // SAFETY: n is the image just made and rg outlives the call.
    if unsafe { (*n).f.kind } >= 3 {
        sys::cmd_clear_depth(rc, unsafe { (*n).img }, VK_IMAGE_LAYOUT_GENERAL, &rg);
    } else {
        sys::cmd_clear_color(rc, unsafe { (*n).img }, VK_IMAGE_LAYOUT_GENERAL, &rg);
    }
    sys::full_barrier(rc);
    if !ucb.is_null() {
        sys::up_end();
    }
    // SAFETY: n is the image just made.
    unsafe { (*n).inited = 1 };
    // The swap: im takes the new image's, n takes the old one's. img_bytes is not touched: the bytes of
    // a zero-shared image are the shared allocation's, counted once when it was made.
    // SAFETY: im and n are images of their own.
    unsafe {
        let (oi, om, ov) = ((*im).img, (*im).m, (*im).views);
        (*im).img = (*n).img;
        (*im).m = (*n).m;
        (*im).views = std::ptr::null_mut();
        (*im).usage = (*n).usage;
        (*im).bytes = (*n).bytes;
        (*im).fl = (*n).fl;
        (*n).img = oi;
        (*n).m = om;
        (*n).views = ov;
        (*n).bytes = 0;
    }
    // SAFETY: im and n are images of their own.
    unsafe {
        if (*im).holds != 0 {
            // a holder may read im->img unlocked: the old image stays until it lets go
            (*n).zold = (*im).zold;
            (*im).zold = n;
        } else {
            // after the submission being recorded, which may hold commands that read it
            sys::after(sys::fence_last().wrapping_add(1), Some(Cache::img_destroy), n.cast());
        }
    }
    Cache::raise_tgen();
    let nid = registry::redirty(c, Some(im));
    sys::zowned();
    if ZOWN.fetch_add(1, Ordering::Relaxed) < 16 {
        // SAFETY: im is a live image.
        unsafe {
            sys::log(&format!(
                "zero-shared image serial {} {}x{} layers {} format {:#x}: memory of its own at its first write ({:.1} MiB, frame {}, {} texture IDs written again)",
                (*im).serial,
                (*im).w,
                (*im).h,
                (*im).layers,
                (*im).d.format,
                (*im).bytes as f64 / 1048576.0,
                sys::frame(),
                nid
            ));
        }
    }
    2
}

/// `rewrite_pool_slots_now` (target 18): a texture a buffer → texture copy filled gets its pool slots
/// now. Set once, before anything is replayed.
pub struct PoolSlots {
    pub rewrite: fn(*mut Img),
}

static POOLSLOTS: OnceLock<PoolSlots> = OnceLock::new();

/// Set the hook. A second call is a bug: the hooks are set once, at device init.
pub fn set_pool_slots(p: PoolSlots) {
    let _ = POOLSLOTS.set(p);
}

fn rewrite(im: *mut Img) {
    let p = POOLSLOTS.get().unwrap_or_else(|| crate::die!("the pool slot hook was not set"));
    (p.rewrite)(im);
}

/// `vka_tex_slots_now`: the slots are written now, with the image held and the lock let go between.
pub fn slots_now(im: *mut Img) {
    if im.is_null() {
        return;
    }
    {
        let _c = super::cache::lock();
        // SAFETY: im is a held image.
        unsafe { (*im).holds += 1 };
    }
    rewrite(im);
    let mut c = super::cache::lock();
    c.unhold(im);
}

/// `vka_tex_own`: a zero-shared image's first write gives it memory of its own, then its pool slots are
/// written with the image held.
#[track_caller]
pub fn tex_own(im: *mut Img, cb: VkCommandBuffer) {
    if !im.is_null() {
        trace::note(im);
        trace::vol(im, "GPU write");
    }
    if im.is_null() {
        return;
    }
    // m.z changes on the recording thread only, so it is read without the lock
    // SAFETY: im is a live image.
    if !unsafe { (*im).m.z() } {
        return;
    }
    let r = {
        let mut c = super::cache::lock();
        let r = own(&mut c, im, cb);
        if r == 2 {
            // SAFETY: im is a live image.
            unsafe { (*im).holds += 1 };
        }
        r
    };
    if r == 2 {
        rewrite(im);
        let mut c = super::cache::lock();
        c.unhold(im);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex::cache;
    use crate::gfx::tex_layout::{TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;
    use std::ffi::c_void;


    const RS: usize = 0x5253;

    fn rgba8() -> Fmt {
        Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 }
    }

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
    }

    /// A cache, a cleared log and the stand-ins answering for a sparse residency image that is made.
    fn fresh() -> std::sync::MutexGuard<'static, cache::Cache> {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.feats.push((VK_FORMAT_R8G8B8A8_UNORM, feats()));
            m.feat_default = feats();
            m.fmt_props.push((
                VK_SUCCESS,
                VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() },
            ));
            // enough for every image the tests make: two format queries and one image each
            for _ in 1..8 {
                m.fmt_props.push((
                    VK_SUCCESS,
                    VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() },
                ));
                m.created.push((VK_SUCCESS, VkImage(7)));
                m.vks_take.push(1);
            }
            m.created.push((VK_SUCCESS, VkImage(7)));
            m.reqs = VkMemoryRequirements { size: 4096, alignment: 4096, memoryTypeBits: 3 };
            m.mem_types.push(1);
            m.mem_types.push(1);
            m.bind = VK_SUCCESS;
            m.pool = 0xB001;
            m.pool_flags = 1;
            m.pool_sparse = true;
            m.sparse_props = 4;
            m.vks_new = RS;
            m.vks_take.push(1);
            m.vks_tiled = 1;
        });
        let mut c = cache::lock();
        *c = cache::Cache::new();
        c
    }

    /// A 4096² sparse texture: its residency image is worth making.
    fn desc() -> TexDesc {
        TexDesc { target: TARGET_2D, format: 0x19, flags: 0x20, samples: 1, width: 4096, height: 4096, levels: 1, stride: 0, ..Default::default() }
    }

    fn layout() -> TexLayout {
        TexLayout { size: 4096 * 4096 * 4, layer_size: 4096 * 4096 * 4, layers: 1, bpb: 4, tile_h: 3, tile_d: 0, ..Default::default() }
    }

    /// An image of that texture from `base`, made as `img_create` would. The log is cleared after it:
    /// what the tests look at is what the call under test records.
    fn made(c: &mut cache::Cache, base: u32, levels: u32) -> *mut Img {
        let mut d = desc();
        d.levels = levels;
        let l = layout();
        let t = Src { serial: 11, mem: 0x1000 as *const u8, pool: 0xB001 as *const c_void, off: 0, has_layout: false, d: &d, l: &l };
        let im = make::img_create(c, &t, &rgba8(), base, Want { zero: false });
        sys::take();
        im
    }

    fn kinds(ev: &[sys::Event]) -> Vec<&'static str> {
        ev.iter().map(|e| e.what).collect()
    }

    /// The events of the given names, in order: the image `own` makes records its own calls too.
    fn pick(ev: &[sys::Event], names: &[&'static str]) -> Vec<&'static str> {
        ev.iter().filter(|e| names.contains(&e.what)).map(|e| e.what).collect()
    }

    #[test]
    fn a_rebase_finer_and_coarser_makes_the_image_again() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        // an image at level 1, made again from level 0: finer
        let im = made(&mut c, 1, 1);
        assert!(!im.is_null());
        // SAFETY: im is the image under test.
        unsafe {
            (*im).base = 1;
            (*im).levels = 1;
        }
        let before = c.img_bytes;
        assert!(rebase(&mut c, im, 0, VkCommandBuffer(1)));
        // SAFETY: im is the image under test.
        unsafe {
            assert_eq!((*im).base, 0);
            assert_eq!((*im).levels, 1);
            assert!(!(*im).rs.is_null());
            assert_eq!((*im).views, std::ptr::null_mut());
        }
        assert_ne!(c.img_bytes, before);
        // the old image goes after the submission being recorded, and the new one is barred
        let (ev, after) = sys::take();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].0, sys::fence_last() + 1);
        assert!(kinds(&ev).contains(&"imgbar"));
        sys::run_after(u64::MAX);
        // coarser: two levels at level 0, made again from level 1
        let im2 = made(&mut c, 0, 2);
        assert!(rebase(&mut c, im2, 1, VkCommandBuffer(1)));
        // SAFETY: im2 is the image under test.
        assert_eq!(unsafe { (*im2).base }, 1);
    }

    #[test]
    fn a_refused_rebase_leaves_the_image_as_it_was() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).base = 0;
            (*im).levels = 1;
            (*im).img.0 = 42;
            (*im).bytes = 999;
            (*im).w = 4096;
        }
        let before = c.img_bytes;
        // neither side has a residency, the same start and the same levels: nothing changes
        assert!(!rebase(&mut c, im, 0, VkCommandBuffer(1)));
        // SAFETY: im is the image under test.
        unsafe {
            assert_eq!((*im).base, 0);
            assert_eq!((*im).levels, 1);
            assert_eq!((*im).img.0, 42);
            assert_eq!((*im).bytes, 999);
            assert_eq!((*im).w, 4096);
            assert!(!(*im).rs.is_null());
        }
        assert_eq!(c.img_bytes, before);
        // the new image was destroyed, not freed quietly
        assert!(kinds(&sys::take().0).contains(&"image"));
    }

    #[test]
    fn a_finer_start_the_address_space_refused_is_kept() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 1, 1);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).base = 2;
            (*im).levels = 1;
            // a residency of its own, which the finer start does not get
            (*im).rs = RS as *mut std::ffi::c_void;
            (*im).va = 0x900;
        }
        // no residency any more: the finer start is dense, im has one
        sys::set_make(|m| m.vks_on = 0);
        assert!(!rebase(&mut c, im, 0, VkCommandBuffer(1)));
        // SAFETY: im is the image under test.
        unsafe {
            assert_eq!((*im).base, 2);
            assert!(!(*im).rs.is_null());
            // tried again once what the finer level asked for is free
            assert_eq!((*im).bfloor, 2);
        }
    }

    #[test]
    fn own_gives_memory_of_its_own_in_the_batch() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).m.mark_z();
            (*im).img.0 = 42;
            (*im).bytes = 7;
        }
        sys::set_make(|m| {
            m.rp_cb = 5;
            m.up_here = false;
            m.rp_open = false;
        });
        assert_eq!(own(&mut c, im, VkCommandBuffer(5)), 2);
        let ev = sys::take().0;
        // the batch's own command buffer, the barrier, the clear, the full barrier, then the batch ends
        assert_eq!(
            pick(&ev, &["upbegin", "imgbar", "clear", "fullbar", "upend"]),
            vec!["upbegin", "imgbar", "clear", "fullbar", "upend"]
        );
        // SAFETY: im is the image under test.
        unsafe {
            assert_ne!((*im).img.0, 42);
            assert_eq!((*im).views, std::ptr::null_mut());
            // the memory of its own is not zero-shared any more
            assert!(!(*im).m.z());
            assert_eq!((*im).zold, std::ptr::null_mut());
        }
        assert_eq!(sys::zowned_n(), 1);
    }

    #[test]
    fn a_depth_image_is_cleared_in_the_replay_s_own_command_buffer() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).m.mark_z();
            (*im).f.kind = 3;
        }
        sys::set_make(|m| {
            m.rp_cb = 5;
            m.up_here = false;
            m.rp_open = false;
        });
        assert_eq!(own(&mut c, im, VkCommandBuffer(5)), 2);
        // no batch: a clear has no staging for it to retire
        assert_eq!(pick(&sys::take().0, &["upbegin", "imgbar", "clearz", "fullbar", "upend"]), vec!["imgbar", "clearz", "fullbar"]);
    }

    #[test]
    fn a_depth_image_inside_an_open_pass_goes_into_the_batch() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).m.mark_z();
            (*im).f.kind = 3;
        }
        sys::set_make(|m| {
            m.rp_cb = 5;
            m.up_here = false;
            m.rp_open = true;
        });
        assert_eq!(own(&mut c, im, VkCommandBuffer(5)), 2);
        assert_eq!(
            pick(&sys::take().0, &["upbegin", "imgbar", "clearz", "fullbar", "upend"]),
            vec!["upbegin", "imgbar", "clearz", "fullbar", "upend"]
        );
    }

    #[test]
    fn a_holder_keeps_the_old_image_and_the_chain_grows() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // an image already left behind by an earlier swap
        let old = Cache::img_new();
        // SAFETY: im and old are images of their own.
        unsafe {
            (*im).m.mark_z();
            (*im).holds = 1;
            (*im).img.0 = 42;
            (*im).zold = old;
        }
        sys::set_make(|m| {
            m.rp_cb = 5;
            m.up_here = false;
            m.rp_open = false;
        });
        assert_eq!(own(&mut c, im, VkCommandBuffer(5)), 2);
        // SAFETY: im is the image under test.
        let first = unsafe { (*im).zold };
        assert!(!first.is_null());
        assert_ne!(first, old);
        // the old image's handles went to it, and the one before it is still behind
        assert_eq!(unsafe { (*first).img.0 }, 42);
        assert_eq!(unsafe { (*first).zold }, old);
        // nothing was queued for destruction: the holders let it go
        assert!(sys::pending_after().is_empty());
    }

    #[test]
    fn without_a_command_buffer_no_image_is_made() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = made(&mut c, 0, 1);
        // SAFETY: im is the image under test.
        unsafe { (*im).m.mark_z() };
        sys::set_make(|m| {
            m.rp_cb = 0;
            m.up_here = false;
        });
        assert_eq!(own(&mut c, im, VkCommandBuffer::NULL), 0);
        assert!(sys::take().0.is_empty());
        assert!(sys::logs().iter().any(|(_, s)| s.contains("no memory of its own") && s.contains(", no command buffer")));
        // SAFETY: im is the image under test.
        assert!(unsafe { (*im).zold }.is_null());
    }

    #[test]
    fn tex_own_twice_gives_memory_of_its_own_once() {
        let _g = crate::gfx::tex::sys::test_lock();
        let im = {
            // tex_own takes the cache's lock itself, so the setup's guard goes before it
            let mut c = fresh();
            let im = made(&mut c, 0, 1);
            // SAFETY: im is the image under test.
            unsafe { (*im).m.mark_z() };
            im
        };
        sys::set_make(|m| {
            m.rp_cb = 5;
            m.up_here = false;
            m.rp_open = false;
        });
        set_pool_slots(PoolSlots { rewrite: |_| {} });
        tex_own(im, VkCommandBuffer(5));
        assert_eq!(sys::zowned_n(), 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 0);
        // the second write: it has memory of its own already, so nothing is made
        tex_own(im, VkCommandBuffer(5));
        assert_eq!(sys::zowned_n(), 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 0);
    }
}
