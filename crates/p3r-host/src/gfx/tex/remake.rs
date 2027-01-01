//! Images remade in place (`vka_tex.c` 4049-4217): a new image of the same texture is made, its content
//! copied into it and the two exchanged field by field, so every serial and view that shared the old one
//! follows. Everything here runs with the cache's lock held unless it says otherwise.
//!
//! Not ported: `im->rsc` and `im->rs` (the render scale is not here), `rs_set_locked`, `t_decl_remake`
//! (`vka_tex_id_decl_pending` is always 0 in this build, so nobody sets it) and `im->rb_holds` (a
//! texture readback's hold: `im.holds` alone stands for it).

use super::cache::{self, Cache};
use super::fmt;
use super::learn;
use super::make::{self, Src, Want};
use super::registry::{self, Entry, TexObj};
use super::relist;
use super::sys;
use super::viewof;
use crate::gfx::vka::tex::{Img, VKFL_MAX};
use crate::gfx::vk::*;

/// `NVN_TEXTURE_FLAGS_IMAGE`.
const F_IMAGE: i32 = 0x4;
/// `VK_IMAGE_USAGE_STORAGE_BIT`.
const USAGE_STORAGE: VkImageUsageFlags = VK_IMAGE_USAGE_STORAGE_BIT;

/// `img_lists`: the image's format list takes views in `v`.
fn img_lists(im: &Img, v: VkFormat) -> bool {
    im.fl.has(im.f.vk as u32, v as u32)
}

/// `img_swap_in`: `n`, a new image of `im`'s texture, takes `im`'s place. `im`'s content is copied into
/// it, its VkImage, memory, usage and format list swapped into `im`, so every serial and view that
/// shares `im` follows; the old VkImage goes once the submissions that may use it complete (or with the
/// last hold). Returns how many texture IDs were rewritten.
///
/// What stays `im`'s: `span`, `track`, `gpu_owned` and `inited`, and everything else the C does not move.
pub fn swap_in(c: &mut Cache, im: *mut Img, n: *mut Img, cb: VkCommandBuffer) -> i32 {
    super::trace::vol(im, "remade, its content copied to the new image");
    // SAFETY: im and n are live images the caller holds.
    let (aspect, levels, layers, w, h, depth, old_img, old_m, old_views, old_bytes) = unsafe {
        (
            (*im).aspect,
            (*im).levels,
            (*im).layers,
            (*im).w,
            (*im).h,
            (*im).depth,
            (*im).img,
            (*im).m,
            (*im).views,
            (*im).bytes,
        )
    };
    sys::img_barrier(cb, unsafe { (*n).img }, aspect, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    let mut copies = Vec::with_capacity(16);
    // SAFETY: im and n are live images the caller holds.
    let xl = unsafe { if (*im).xl == (*n).xl && (*im).xl_ok != 0 { u32::from((*im).xl) } else { 0 } };
    for lv in 0..levels + xl {
        if copies.len() == 16 {
            break;
        }
        let sr = VkImageSubresourceLayers { aspectMask: aspect, mipLevel: lv, baseArrayLayer: 0, layerCount: layers };
        copies.push(VkImageCopy {
            srcSubresource: sr,
            srcOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            dstSubresource: sr,
            dstOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            extent: VkExtent3D {
                width: if w >> lv != 0 { w >> lv } else { 1 },
                height: if h >> lv != 0 { h >> lv } else { 1 },
                depth: if depth >> lv != 0 { depth >> lv } else { 1 },
            },
        });
    }
    sys::cmd_copy_image(cb, unsafe { (*im).img }, unsafe { (*n).img }, &copies);
    sys::full_barrier(cb);
    // The exchange: im takes n's image, memory, views, usage, flags, format list and bytes; n takes
    // im's old ones.
    // SAFETY: im and n are live images, and the new image's list is copied whole, its learned formats
    // among them.
    unsafe {
        (*im).img = (*n).img;
        std::mem::swap(&mut (*im).xl, &mut (*n).xl);
        (*im).xl_ok = (xl != 0) as u8;
        (*im).m = (*n).m;
        (*im).views = std::ptr::null_mut();
        (*im).usage = (*n).usage;
        (*im).cflags = (*n).cflags;
        (*im).nvf = (*n).nvf;
        std::ptr::copy_nonoverlapping((*n).vf.as_ptr(), (*im).vf.as_mut_ptr(), (*im).vf.len());
        (*im).bytes = (*n).bytes;
        (*im).fl = (*n).fl;
        (*n).img = old_img;
        (*n).m = old_m;
        (*n).views = old_views;
        (*n).bytes = old_bytes;
    }
    c.img_bytes = c.img_bytes.wrapping_sub(old_bytes);
    if unsafe { (*im).holds } != 0 {
        // held: the old image stays alive under the new one until the last hold goes
        // SAFETY: n is the image just made.
        unsafe {
            (*n).zold = (*im).zold;
            (*im).zold = n;
        }
    } else {
        sys::after(sys::fence_last().wrapping_add(1), Some(Cache::img_destroy), n.cast());
    }
    // Views made of the old image are gone with it: the recording memo and the registered pool slots
    // that name the image are made again.
    Cache::raise_tgen();
    registry::redirty(c, Some(im)) as i32
}

/// `storage_able`: the image can take a storage view: not refused one before, colour, and its own format
/// or the one the binding asks for has storage use.
pub fn storage_able(im: &Img, need: VkFormat) -> bool {
    im.no_storage == 0
        && im.rs.is_null()
        && im.aspect == VK_IMAGE_ASPECT_COLOR_BIT
        && (sys::feats(im.f.vk) & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT != 0 || (need != VK_FORMAT_UNDEFINED && sys::feats(need) & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT != 0))
}

/// `img_storage_upgrade`: a texture made without NVN's IMAGE flag and then bound to a shader image slot.
/// Its image was made without storage use, so the shader's writes went nowhere. The image is remade with
/// storage use, its content copied and swapped in place. 0 = not remade, 1 = it has storage use already,
/// 2 = remade.
///
/// `need` is a view format the binding asks for (UNDEFINED: the image's own).
pub fn storage_upgrade(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, need: VkFormat) -> i32 {
    let listed = need == VK_FORMAT_UNDEFINED || {
        // SAFETY: im is a live image the caller holds.
        img_lists(unsafe { &*im }, need)
    };
    if unsafe { (*im).usage } & USAGE_STORAGE != 0 && listed {
        return 1;
    }
    // SAFETY: im is a live image the caller holds.
    if !unsafe { (*im).par }.is_null() || unsafe { (*im).nkids } != 0 {
        // SAFETY: im is a live image the caller holds.
        let serial = unsafe { (*im).serial };
        sys::red_once(
            "storage-child",
            &format!("texture serial {serial}: a level child or its parent bound as a shader image needs remaking with storage use, which they do not take (vka_tex.c level_child): the binding reads as unbound"),
        );
        return 0;
    }
    // SAFETY: im is a live image the caller holds.
    let (holds, usable) = unsafe { ((*im).holds, storage_able(&*im, need)) };
    if cb.0 == 0 || !usable || holds > 1 {
        return 0;
    }
    let mut t = TexObj::default();
    // SAFETY: im is a live image the caller holds.
    unsafe {
        t.serial = (*im).serial;
        t.mem = (*im).mem.cast_mut();
        t.d = (*im).d;
        t.d.flags |= F_IMAGE;
        t.l = (*im).L;
    }
    let src = Src { serial: t.serial, mem: t.mem, pool: t.pool, off: t.off, has_layout: t.has_layout != 0, d: &t.d, l: &t.l };
    // g_zwant is 0 outside vka_tex_get and the render scale is not here.
    let n = make::img_create(c, &src, unsafe { &(*im).f }, unsafe { (*im).base }, Want { zero: false });
    if n.is_null() {
        return 0;
    }
    // SAFETY: n is the image just made.
    if need != VK_FORMAT_UNDEFINED && !img_lists(unsafe { &*n }, need) {
        // the pair is not in the table (full, or DM_VK_VIEW_LEARN=0): the image stays as it is
        // SAFETY: n is the image just made.
        c.img_bytes = c.img_bytes.wrapping_sub(unsafe { (*n).bytes });
        // SAFETY: n is the image just made, and no one holds it.
        unsafe { Cache::img_destroy(n.cast()) };
        return 0;
    }
    // SAFETY: n is the image just made.
    if unsafe { (*n).usage } & USAGE_STORAGE == 0 {
        // the format's image limits refuse storage at this shape
        // SAFETY: im is a live image the caller holds, and n the image just made.
        let (serial, w, h, vk) = unsafe { ((*im).serial, (*im).w, (*im).h, (*im).f.vk) };
        sys::red(&format!(
            "texture serial {serial} {w}x{h} VkFormat {vk}: bound as a shader image, but the driver has no storage use for it at this shape: its writes go nowhere"
        ));
        // SAFETY: n is the image just made.
        c.img_bytes = c.img_bytes.wrapping_sub(unsafe { (*n).bytes });
        // SAFETY: n is the image just made, and no one holds it.
        unsafe { Cache::img_destroy(n.cast()) };
        // SAFETY: im is a live image the caller holds.
        unsafe { (*im).no_storage = 1 };
        return 0;
    }
    let named = swap_in(c, im, n, cb);
    if sys::counted("storage-remade", 16) {
        // SAFETY: im is a live image the caller holds.
        let (serial, w, h, nf, vk, flags) = unsafe { ((*im).serial, (*im).w, (*im).h, (*im).d.format, (*im).f.vk, (*im).d.flags) };
        sys::log(&format!(
            "texture serial {serial} {w}x{h} format {nf:#x} (VkFormat {vk}) flags {}: bound as a shader image {}, remade with storage use{} (content copied, {named} texture IDs rewritten)",
            if flags == 0 { "0".to_string() } else { format!("{flags:#x}") },
            if listed { "without the image flag" } else { "through a view in another format" },
            if listed { "" } else { " and that format in its list" },
        ));
    }
    2
}

/// `img_view_learn_fmt`: a shader-image binding's view format need, when it is another uncompressed
/// format of `im`'s texel size that `im`'s format list lacks. The pair is learned for every size of
/// image-intent textures. UNDEFINED: none needed, or the pair cannot be listed.
///
/// Takes the cache's lock. In the C the learned table had a lock of its own (`g_vlmu`) taken after
/// `g_tmu` was let go; here the cache's lock is held across the learn.
pub fn learn_fmt(need: VkFormat, im: *mut Img) -> VkFormat {
    // SAFETY: im is a live image the caller holds; the C reads these before its lock too.
    let (own, kind, compressed, nf, w, h) = unsafe { ((*im).f.vk, (*im).f.kind, fmt::compressed(&(*im).f), (*im).d.format, (*im).w, (*im).h) };
    if need == VK_FORMAT_UNDEFINED || need == own || kind > 2 || compressed {
        return VK_FORMAT_UNDEFINED;
    }
    let mut c = cache::lock();
    if img_lists(unsafe { &*im }, need) {
        return VK_FORMAT_UNDEFINED;
    }
    let ok = learn::pair_ok(own, need);
    if ok && c.learned.learn(own, need, 0, 0, false) {
        sys::log(&format!(
            "image VkFormat {own} (NVN {nf:#x}, {w}x{h}) bound as a shader image through a view as VkFormat {need}: learned for image-intent textures of that format at every size"
        ));
    }
    if ok {
        need
    } else {
        VK_FORMAT_UNDEFINED
    }
}

/// `view_fmt`: the format texture `e` is viewed in: its texture view's, else its own.
fn view_fmt(e: &Entry, im: &Img) -> VkFormat {
    let nf = if e.has_v && e.v.set_format() { e.v.format as i32 } else { e.t.d.format };
    fmt::of(nf).map_or(im.f.vk, |f| f.vk)
}

/// `img_view_learn`: [`learn_fmt`] for the format texture `e` is viewed in. Takes the cache's lock.
pub fn learn_view(e: &Entry, im: *mut Img) -> VkFormat {
    let need = {
        // SAFETY: im is a live image the caller holds.
        let f = unsafe { &*im };
        view_fmt(e, f)
    };
    learn_fmt(need, im)
}

/// `relist_on`: DM_VK_VIEW_RELIST is on for every game.
fn relist_on() -> bool {
    true
}

/// `relist_able`: the image can be remade in place: not a level child or parent, not sparse, not bound
/// to an image family's allocation, not zero-shared, not video, an uncompressed colour format, and not a target of the open pass (nothing is
/// noted for one: the next draw that binds it asks again).
pub fn relist_able(im: &Img) -> bool {
    im.img.0 != 0
        && !im.m.fam()
        && !viewof::in_fb(std::ptr::from_ref(im).cast_mut())
        && im.par.is_null()
        && im.nkids == 0
        && im.vpool.is_null()
        && im.vbind == 0
        && !im.m.z()
        && im.is_video == 0
        && im.f.kind <= 2
        && !im.f.compressed()
}

/// `relist_takes`: the pair (im's format, v) learned for im's size, and an image remade now takes v in
/// its list. Runs, and learns and prints, also when the pair is not ok or the image cannot be remade,
/// as the C's argument of `vkrl_view_plan` does.
fn relist_takes(c: &mut Cache, im: *mut Img, v: VkFormat) -> bool {
    // SAFETY: im is a live image the caller holds.
    let (own, nf, w, h, img_flag, storage) = unsafe { ((*im).f.vk, (*im).d.format, (*im).w, (*im).h, (*im).d.flags & F_IMAGE != 0, (*im).usage & USAGE_STORAGE != 0) };
    if !learn::pair_ok(own, v) {
        return false;
    }
    if c.learned.learn(own, v, w, h, false) {
        sys::log(&format!(
            "image VkFormat {own} (NVN {nf:#x}, {w}x{h}) asked for a sampled view as VkFormat {v}, which its format list does not have: learned (images of this format and size made from now on, and in the next runs, take it); this image is remade with it"
        ));
    }
    let mut out = Vec::new();
    let n = c.learned.formats(own, w, h, img_flag || storage, &mut out, VKFL_MAX);
    out[..n].contains(&v)
}

/// `relist_cb_ok`: a command buffer outside a render pass.
fn relist_cb_ok(cb: VkCommandBuffer) -> bool {
    cb.0 != 0 && !(cb == sys::rp_cb() && sys::rp_is_open())
}

/// `img_relist`: remake `im` with `v` in its list, its content copied. `off` says whether no remake
/// could be tried (a pass open, the image held): possible later. True = remade.
fn relist(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, v: VkFormat, off: &mut bool) -> bool {
    *off = false;
    // SAFETY: im is a live image the caller holds.
    if img_lists(unsafe { &*im }, v) {
        return true;
    }
    // SAFETY: im is a live image the caller holds.
    if unsafe { (*im).img }.0 != 0 && viewof::in_fb(im) {
        *off = true;
        return false; // a target of the open pass: after it
    }
    // SAFETY: im is a live image the caller holds.
    if !relist_able(unsafe { &*im }) {
        return false;
    }
    // SAFETY: im is a live image the caller holds.
    if !relist_cb_ok(cb) || unsafe { (*im).holds } > 1 {
        *off = true;
        return false;
    }
    let mut t = TexObj::default();
    // SAFETY: im is a live image the caller holds.
    unsafe {
        t.serial = (*im).serial;
        t.mem = (*im).mem.cast_mut();
        t.d = (*im).d;
        t.l = (*im).L;
        if (*im).usage & USAGE_STORAGE != 0 {
            t.d.flags |= F_IMAGE; // storage use it was given stays
        }
    }
    let src = Src { serial: t.serial, mem: t.mem, pool: t.pool, off: t.off, has_layout: t.has_layout != 0, d: &t.d, l: &t.l };
    let n = make::img_create(c, &src, unsafe { &(*im).f }, unsafe { (*im).base }, Want { zero: false });
    if n.is_null() {
        *off = true;
        return false;
    }
    // SAFETY: im and n are live images.
    let same = unsafe {
        img_lists(&*n, v)
            && (*n).samples == (*im).samples
            && (*n).levels == (*im).levels
            && (*n).layers == (*im).layers
            && (*n).depth == (*im).depth
            && (*n).w == (*im).w
            && (*n).h == (*im).h
            && ((*im).usage & !(*n).usage) & (VK_IMAGE_USAGE_SAMPLED_BIT | USAGE_STORAGE | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT) == 0
    };
    if !same {
        // SAFETY: n is the image just made.
        c.img_bytes = c.img_bytes.wrapping_sub(unsafe { (*n).bytes });
        // SAFETY: n is the image just made, and no one holds it.
        unsafe { Cache::img_destroy(n.cast()) };
        return false;
    }
    // what drew or wrote im before is done before the copy reads it
    sys::full_barrier(cb);
    let named = swap_in(c, im, n, cb);
    if sys::counted("relist-remade", 16) {
        // SAFETY: im is a live image the caller holds.
        let (serial, w, h, d, nf, vk) = unsafe { ((*im).serial, (*im).w, (*im).h, (*im).depth, (*im).d.format, (*im).f.vk) };
        sys::log(&format!(
            "texture serial {serial} {w}x{h}x{d} format {nf:#x} (VkFormat {vk}): sampled through a view as VkFormat {v}, remade with that format in its list (content copied, {named} texture IDs rewritten)"
        ));
    }
    true
}

/// `relist_step`: id_view's step for a sampled view in format `v` (UNDEFINED: none asked) of `im`. A
/// remake pending for `im` is made now when `cb` is outside a pass, whichever binding of `im` brought
/// it here; then `v`: remade now when possible, else noted pending. One try per image and format.
pub fn relist_step(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, v: VkFormat) {
    if !relist_on() {
        return;
    }
    let now = sys::frame();
    let mut changed = false;
    if c.relist.npend() != 0 {
        c.relist.age(now);
        changed = true;
    }
    // SAFETY: im is a live image the caller holds.
    let serial = unsafe { (*im).serial };
    let pend = if c.relist.npend() != 0 { c.relist.pending(im as usize, serial) } else { 0 };
    if pend != 0 && relist_cb_ok(cb) {
        let mut off = false;
        let ok = relist(c, im, cb, pend as VkFormat, &mut off);
        c.relist.tried(im as usize, serial, pend, !ok && off, now);
    }
    // SAFETY: im is a live image the caller holds.
    let (own, fl) = unsafe { ((*im).f.vk, (*im).fl) };
    if v != VK_FORMAT_UNDEFINED
        && !img_lists(unsafe { &*im }, v)
        && !c.relist.has(im as usize, serial, v as u32)
        && relist::plan(
            &fl,
            own as u32,
            v as u32,
            learn::pair_ok(own, v),
            relist_able(unsafe { &*im }),
            relist_takes(c, im, v),
        ) == relist::Plan::Relist
    {
        // off starts at 1: no remake could be tried yet
        let mut off = true;
        if !(relist_cb_ok(cb) && relist(c, im, cb, v, &mut off)) && c.relist.note(im as usize, serial, v as u32, now) {
            changed = true;
            if off {
                if sys::counted("relist-put-off", 8) {
                    sys::log(&format!(
                        "texture serial {serial}: a sampled view as VkFormat {v} asked inside a pass: the image is remade with it before the next draw that binds it"
                    ));
                }
            } else {
                // refused for good: the binding reads as before, and the image is not tried again with v
                c.relist.tried(im as usize, serial, v as u32, false, now);
            }
        }
    }
    if changed {
        cache::set_relist_npend(c.relist.npend());
    }
}

/// `relist_im_pending`: the image of a view the recording memo would keep waits to be remade. Takes the
/// cache's lock, and only after the atomic says something waits.
pub fn relist_im_pending(im: *mut Img) -> bool {
    if im.is_null() || cache::relist_npend() == 0 {
        return false;
    }
    let c = cache::lock();
    // SAFETY: im is a live image.
    unsafe { c.relist.pending(im as usize, (*im).serial) != 0 }
}

/// `relist_pending_locked`: a remake pending for the image of texture ID `id`. Caller holds the lock.
pub fn relist_pending(c: &mut Cache, id: i32) -> bool {
    if cache::relist_npend() == 0 || !relist_on() {
        return false;
    }
    let Some(te) = c.reg.lookup(id) else { return false };
    if te.t.serial == 0 {
        return false;
    }
    let im = c.map_get(te.t.serial).unwrap_or(std::ptr::null_mut());
    if im.is_null() {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe { c.relist.pending(im as usize, (*im).serial) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;

    const MIB: u64 = 1048576;

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
    }

    /// A cache, a cleared log and the stand-ins answering for an image that is made, with the cache's
    /// lock held: another test must not slip in between.
    fn setup() -> std::sync::MutexGuard<'static, cache::Cache> {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.feats.push((VK_FORMAT_R8G8B8A8_UNORM, feats()));
            m.feat_default = feats();
            m.fmt_props.push((VK_SUCCESS, VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() }));
            m.created.push((VK_SUCCESS, VkImage(7)));
            m.reqs = VkMemoryRequirements { size: 4096, alignment: 4096, memoryTypeBits: 3 };
            m.mem_types.push(1);
            m.mem_types.push(1);
            m.bind = VK_SUCCESS;
            m.pool = 0xB001;
            m.pool_flags = 1;
            // the replay's command buffer, so cb() is inside it when a pass is open
            m.rp_cb = 5;
        });
        let mut c = cache::lock();
        *c = cache::Cache::new();
        c
    }

    /// An image of serial `serial`, 64x64, one level and one layer, with `usage` and `holds`.
    fn img(c: &mut cache::Cache, serial: u64, usage: VkImageUsageFlags, holds: i32) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = serial;
            (*im).d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, levels: 1, samples: 1, ..Default::default() };
            (*im).L = TexLayout { size: 4096, layer_size: 4096, align: 256, layers: 1, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).img = VkImage(serial as u64 + 10);
            (*im).usage = usage;
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).bytes = 4096;
            (*im).holds = holds;
            (*im).fl.any = 1;
        }
        c.live_add(im);
        im
    }

    fn cb() -> VkCommandBuffer {
        VkCommandBuffer(5)
    }

    #[test]
    fn relist_able_rules() {
        let _g = sys::test_lock();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).img = VkImage(1);
            assert!(relist_able(&*im));
            (*im).m.mark_fam();
            assert!(!relist_able(&*im)); // bound to a family's allocation
            (*im).m.flags = 0;
            (*im).par = Cache::img_new();
            assert!(!relist_able(&*im)); // a level child
            (*im).par = std::ptr::null_mut();
            (*im).nkids = 1;
            assert!(!relist_able(&*im)); // or its parent
            (*im).nkids = 0;
            (*im).vbind = 1;
            assert!(!relist_able(&*im));
            (*im).vbind = 0;
            (*im).m.mark_z();
            assert!(!relist_able(&*im)); // zero-shared
            (*im).m.flags = 0;
            (*im).is_video = 1;
            assert!(!relist_able(&*im));
            (*im).is_video = 0;
            (*im).f.kind = 3;
            assert!(!relist_able(&*im)); // not a colour format
            (*im).f.kind = 0;
            (*im).f.bw = 4;
            assert!(!relist_able(&*im)); // compressed
        }
    }

    #[test]
    fn the_swap_moves_the_image_and_keeps_the_rest() {
        let _g = sys::test_lock();
        let mut c = setup();
        let im = img(&mut c, 1, VK_IMAGE_USAGE_TRANSFER_DST_BIT, 0);
        let n = img(&mut c, 2, VK_IMAGE_USAGE_TRANSFER_DST_BIT | USAGE_STORAGE, 0);
        // SAFETY: n is the new image.
        unsafe { (*n).img = VkImage(77); (*n).bytes = 8192; (*n).usage |= VK_IMAGE_USAGE_SAMPLED_BIT };
        c.img_bytes = 4096 + 8192;
        let named = swap_in(&mut c, im, n, cb());
        // SAFETY: im and n are live images.
        unsafe {
            assert_eq!((*im).img, VkImage(77)); // im took n's image
            assert_eq!((*n).img, VkImage(11)); // n took im's old one
            assert_eq!((*im).bytes, 8192);
            assert_eq!((*n).bytes, 4096);
            assert_eq!((*im).usage & USAGE_STORAGE, USAGE_STORAGE);
            assert!((*im).zold.is_null() && (*n).zold.is_null()); // not held: n goes at the next fence
            assert_eq!((*im).span, std::ptr::null()); // what stays im's stays
        }
        assert_eq!(c.img_bytes, 8192); // down by the OLD bytes (4096)
        assert_eq!(named, 0); // no texture ID is registered
        assert_eq!(sys::pending_after().iter().map(|a| a.0).collect::<Vec<_>>(), vec![1]); // fence_last() + 1
        let ev = sys::events();
        assert!(ev.iter().any(|e| e.what == "imgbar"));
        assert!(ev.iter().any(|e| e.what == "copyimg2"));
        assert!(ev.iter().any(|e| e.what == "fullbar"));
    }

    #[test]
    fn a_held_swap_puts_the_old_image_under_the_new_one() {
        let _g = sys::test_lock();
        let mut c = setup();
        let im = img(&mut c, 1, VK_IMAGE_USAGE_TRANSFER_DST_BIT, 1);
        let n = img(&mut c, 2, VK_IMAGE_USAGE_TRANSFER_DST_BIT, 0);
        // SAFETY: n is the new image, and im already left a zero-shared one behind.
        let z = Cache::img_new();
        unsafe { (*im).zold = z; (*n).img = VkImage(77) };
        swap_in(&mut c, im, n, cb());
        // SAFETY: im and n are live images.
        unsafe {
            assert_eq!((*im).zold, n); // n takes im's place, held
            assert_eq!((*n).zold, z); // and takes im's old one with it
        }
        // the old image is not destroyed at the next fence: it waits for the last hold
        assert!(sys::pending_after().is_empty());
    }

    #[test]
    fn a_new_image_is_refused_for_each_reason() {
        let _g = sys::test_lock();
        let mut c = setup();
        // no command buffer
        let im = img(&mut c, 1, 0, 0);
        assert_eq!(storage_upgrade(&mut c, im, VkCommandBuffer(0), VK_FORMAT_UNDEFINED), 0);
        // held by another thread
        let im = img(&mut c, 2, 0, 2);
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_UNDEFINED), 0);
        // a level child
        let im = img(&mut c, 3, 0, 0);
        // SAFETY: im is the image under test.
        unsafe { (*im).par = Cache::img_new() };
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_UNDEFINED), 0);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("a level child or its parent")));
        // a format with no storage use at all
        let im = img(&mut c, 4, 0, 0);
        // SAFETY: im is the image under test.
        unsafe { (*im).aspect = VK_IMAGE_ASPECT_DEPTH_BIT };
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_UNDEFINED), 0);
        // it has storage use already
        let im = img(&mut c, 5, USAGE_STORAGE, 0);
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_UNDEFINED), 1);
        // and with a listed need too
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_R8_UINT), 1);
    }

    #[test]
    fn a_remade_image_without_storage_use_is_destroyed_and_marks_no_storage() {
        let _g = sys::test_lock();
        let mut c = setup();
        // the driver refuses storage at this shape: the new image goes at once and im is marked. The
        // image's own format has no storage use, so the need is what makes storage_able answer true; the
        // need is the image's sRGB twin, which its format list holds already, so the new image's usage
        // takes no storage either.
        sys::set_make(|m| {
            m.feats.clear();
            m.feats.push((VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT));
            m.feat_default = feats();
        });
        let im = img(&mut c, 6, 0, 0);
        // SAFETY: im is the image under test.
        unsafe { (*im).fl.any = 0 };
        assert_eq!(storage_upgrade(&mut c, im, cb(), VK_FORMAT_R8G8B8A8_SRGB), 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).no_storage }, 1);
        sys::run_after(u64::MAX);
        let ev = sys::events();
        assert!(ev.iter().any(|e| e.what == "image"));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("the driver has no storage use for it")));
    }

    #[test]
    fn a_remake_put_off_in_a_pass_is_made_after_it() {
        let _g = sys::test_lock();
        let mut c = setup();
        let im = img(&mut c, 7, 0, 0);
        // SAFETY: im is the image under test. Its list takes no other format.
        unsafe { (*im).fl.any = 0 };
        // inside a pass: no remake could be tried, so the entry is noted pending
        sys::set_make(|m| m.rp_open = true);
        relist_step(&mut c, im, cb(), VK_FORMAT_R8G8B8A8_SNORM);
        assert_eq!(cache::relist_npend(), 1);
        assert_eq!(c.relist.pending(im as usize, unsafe { (*im).serial }), VK_FORMAT_R8G8B8A8_SNORM as u32);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("asked inside a pass")));
        // after it: the pending remake is made
        sys::set_make(|m| m.rp_open = false);
        relist_step(&mut c, im, cb(), VK_FORMAT_UNDEFINED);
        assert_eq!(cache::relist_npend(), 0);
        // SAFETY: im is the image under test.
        assert!(img_lists(unsafe { &*im }, VK_FORMAT_R8G8B8A8_SNORM));
        // and a second ask for the same format is not tried again
        relist_step(&mut c, im, cb(), VK_FORMAT_R8G8B8A8_SNORM);
        assert_eq!(cache::relist_npend(), 0);
    }

    #[test]
    fn a_target_of_the_open_pass_is_not_noted() {
        let _g = sys::test_lock();
        let mut c = setup();
        let im = img(&mut c, 8, 0, 0);
        // SAFETY: im is the image under test. Its list takes no other format.
        unsafe { (*im).fl.any = 0 };
        sys::set_make(|m| m.rp_open = true);
        viewof::feedback(&[im], &[0]);
        relist_step(&mut c, im, cb(), VK_FORMAT_R8G8B8A8_SNORM);
        // vkrl_view_plan gets relist_able = 0 for it: unbound now, and nothing waits
        assert_eq!(cache::relist_npend(), 0);
        assert!(!c.relist.has(im as usize, 8, VK_FORMAT_R8G8B8A8_SNORM as u32));
        // no target any more: noted as any other
        viewof::feedback(&[], &[]);
        relist_step(&mut c, im, cb(), VK_FORMAT_R8G8B8A8_SNORM);
        assert_eq!(cache::relist_npend(), 1);
        *c = cache::Cache::new();
        cache::set_relist_npend(0);
    }
}
