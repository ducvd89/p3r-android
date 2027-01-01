//! The view a registered texture ID stands for (`vka_tex.c` 3941-4047): its `view_t` (levels, layers,
//! format, target, swizzle, depth-stencil mode) over the texture's image, and the open pass's attachments
//! it is cut against.
//!
//! [`view_of`] runs WITHOUT the cache's lock: [`super::views::image_view`] takes it, and so does
//! [`pin_of`]. Nobody may call [`view_of`] with the lock held.

use super::cache;
use super::fmt;
use super::registry::{Entry, ViewObj};
use super::rules;
use super::shape;
use super::sys;
use super::twin;
use super::views;
use crate::gfx::tex_layout::{TARGET_3D, TARGET_CUBEMAP, TARGET_CUBEMAP_ARRAY};
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::cell::Cell;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

/// `g_fb_im` / `g_fb_lv` / `g_nfb`: the attachments of the open render pass, read with and without the
/// cache's lock, so atomics and no lock. A sampled view of the same image whose levels start below an
/// attached level and include it is cut to the levels below.
static FB_IM: [AtomicUsize; 9] = [const { AtomicUsize::new(0) }; 9];
static FB_LV: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];
static FB_N: AtomicUsize = AtomicUsize::new(0);

/// `vka_tex_feedback`: up to nine attachments of the open pass. The count goes first and the entries
/// after it, as the C's does.
pub fn feedback(ims: &[*mut Img], levels: &[u32]) {
    let n = ims.len().min(levels.len()).min(9);
    FB_N.store(n, Ordering::Relaxed);
    for i in 0..n {
        FB_IM[i].store(ims[i] as usize, Ordering::Relaxed);
        FB_LV[i].store(levels[i], Ordering::Relaxed);
    }
}

/// `g_nfb`: how many attachments the open pass has.
pub fn fb_n() -> usize {
    FB_N.load(Ordering::Relaxed)
}

/// `in_fb`: the image is a target of the open pass (any level).
pub fn in_fb(im: *mut Img) -> bool {
    let n = FB_N.load(Ordering::Relaxed);
    let a = im as usize;
    (0..n).any(|i| FB_IM[i].load(Ordering::Relaxed) == a)
}

thread_local! {
    /// `t_fb_loop`: the aspects of a view that still holds an attached level since the last
    /// [`fb_loop_take`], on the recording thread.
    static FB_LOOP: Cell<u32> = const { Cell::new(0) };
    /// `t_view_sid`: the sampler ID whose pinned level a view of the open pass's own target follows.
    static VIEW_SID: Cell<i32> = const { Cell::new(0) };
}

/// `vka_tex_fb_loop_take`: the aspects seen since the last call, and clear it.
pub fn fb_loop_take() -> u32 {
    FB_LOOP.with(|c| {
        let m = c.get();
        c.set(0);
        m
    })
}

/// `t_view_sid`: the sampler the next views on this thread are read through (0: not known).
pub fn set_view_sid(sid: i32) {
    VIEW_SID.with(|c| c.set(sid));
}

/// `fb_pin_of`: the level the draw's sampler pins, or -1. Takes the cache's lock, so [`view_of`] must
/// run without it.
pub fn pin_of(sid: i32) -> i32 {
    if sid <= 0 {
        return -1;
    }
    let c = cache::lock();
    if (sid as usize) < c.samp.sreg.len() {
        twin::samp_pin(&c.samp.sreg[sid as usize])
    } else {
        -1
    }
}

/// `cube_view_layers`: a cube view's layer range as Vulkan counts it (NVN counts a cube view's layers in
/// cubes). 0 leaves the range as it was. The log's first four lines and then each power of two.
fn cube_view_layers(v: Option<&ViewObj>, im: *mut Img, tgt: i32, shader_cube: bool, a0: &mut u32, na: &mut u32) -> i32 {
    let Some(v) = v else { return 0 };
    // SAFETY: im is a live image the caller holds.
    let (serial, w, h, layers, cflags) = unsafe { ((*im).serial, (*im).w, (*im).h, (*im).layers, (*im).cflags) };
    let Some((b0, bn, how)) = rules::cube_range(
        v.set_layers(),
        v.min_layer as u32,
        v.nlayers as u32,
        tgt == TARGET_CUBEMAP || tgt == TARGET_CUBEMAP_ARRAY,
        shader_cube,
        cflags & VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT != 0,
        layers,
    ) else {
        return 0;
    };
    *a0 = b0;
    *na = bn;
    static N: AtomicI32 = AtomicI32::new(0);
    let c = N.fetch_add(1, Ordering::Relaxed) + 1;
    if c <= 4 {
        sys::log(&format!(
            "cube view fix: texture serial {} ({}x{}, {} faces), NVN target {}, layers {} + {}{}: widened to its six faces (layers {} + {})",
            serial,
            w,
            h,
            layers,
            tgt,
            v.min_layer,
            v.nlayers,
            if how == 1 { " counted in cubes" } else { " sampled as a cube" },
            b0,
            bn
        ));
    } else if c & (c - 1) == 0 {
        sys::log(&format!("cube view fix: {} cube view requests widened to their faces so far", c));
    }
    how
}

/// `view_of`: the view a registered texture stands for. `vt_want` is the view type the shader's binding
/// names, or -1 for the registration's own target; `storage` is a storage image view (no sRGB decode, no
/// swizzle); `ovr` is a view format override; `strict` answers null instead of the image's own format.
///
/// Runs WITHOUT the cache's lock.
pub fn view_of(e: &Entry, im: *mut Img, vt_want: i32, storage: bool, ovr: VkFormat, strict: bool, actual: Option<&mut VkFormat>) -> VkImageView {
    // SAFETY: im is a live image the caller holds, and nothing here takes the cache's lock until
    // image_view at the end.
    let (base, levels, lvk, vmin, vtrack, dtarget, depth, layers, cflags, w, h, samples, aspect, kind) = unsafe {
        (
            (*im).base,
            (*im).levels,
            (*im).lvk,
            (*im).vmin,
            (*im).vtrack,
            (*im).d.target,
            (*im).depth,
            (*im).layers,
            (*im).cflags,
            (*im).w,
            (*im).h,
            (*im).samples,
            (*im).aspect,
            (*im).f.kind,
        )
    };
    let v = e.has_v.then_some(&e.v);
    // The view's own format when it sets one, else the texture's; not found, the image's.
    let nf = v.filter(|v| v.set_format()).map_or(e.t.d.format, |v| v.format as i32);
    let f = fmt::of(nf).unwrap_or_else(|| {
        // SAFETY: im is a live image.
        unsafe { (*im).f }
    });
    let tgt = v.filter(|v| v.set_target()).map_or(e.t.d.target, |v| v.target as i32);

    // The levels: the view's when it sets them, else the image's whole chain from its base.
    let tl = base.wrapping_add(levels).wrapping_sub(lvk);
    let mut l0 = v.filter(|v| v.set_levels()).map_or(0, |v| v.base_level as u32);
    let mut nl = match v.filter(|v| v.set_levels()).filter(|v| v.nlevels != 0) {
        Some(v) => v.nlevels as u32,
        None if tl > l0 => tl.wrapping_sub(l0),
        None => 1,
    };
    // A sparse texture: from its wholly mapped levels.
    if vtrack != 0 && !storage && l0 < vmin {
        let cut = vmin - l0;
        nl = if nl > cut { nl - cut } else { 1 };
        l0 = vmin;
    }
    let (l0, nl2) = twin::soft_view(base, l0, nl);
    let mut l0 = l0 + lvk; // a level child: from its parent's level lvk
    let mut nl = nl2;

    // A 3D image has no array layers of its own: its registered view's layer range names a depth-slice
    // range instead, bounded by its depth.
    let img3d = dtarget == TARGET_3D;
    let dmax = if img3d { if depth != 0 { depth } else { 1 } } else { layers };
    let mut a0 = v.filter(|v| v.set_layers()).map_or(0, |v| v.min_layer as u32);
    let mut na = match v.filter(|v| v.set_layers()).filter(|v| v.nlayers != 0) {
        Some(v) => v.nlayers as u32,
        None if a0 < dmax => dmax - a0,
        None => 1,
    };
    cube_view_layers(v, im, tgt, vt_want == VK_IMAGE_VIEW_TYPE_CUBE || vt_want == VK_IMAGE_VIEW_TYPE_CUBE_ARRAY, &mut a0, &mut na);

    // Refusals, before the clamps.
    if l0 >= levels || a0 >= dmax {
        return VkImageView::NULL;
    }
    if l0 + nl > levels {
        nl = levels - l0;
    }
    // SAFETY: im is a live image.
    let (xl, xl_ok) = unsafe { ((*im).xl, (*im).xl_ok) };
    if xl_ok != 0 && !storage && levels == 1 && super::own_mips::on() {
        nl += u32::from(xl);
    }
    if a0 + na > dmax {
        na = dmax - a0;
    }

    // The feedback loop over every attachment of the open pass.
    if vt_want >= 0 && !storage {
        let n = FB_N.load(Ordering::Relaxed);
        let a = im as usize;
        let mut pin = -2;
        for i in 0..n {
            if FB_IM[i].load(Ordering::Relaxed) != a {
                continue;
            }
            if pin == -2 {
                pin = pin_of(VIEW_SID.with(|c| c.get()));
            }
            let att = FB_LV[i].load(Ordering::Relaxed);
            let (ol0, onl) = (l0, nl);
            let (bl0, bnl, how) = twin::view_levels(l0, nl, att, pin);
            l0 = bl0;
            nl = bnl;
            if how == 1 && sys::counted("fb-pinned", 1) {
                // SAFETY: im is a live image.
                let serial = unsafe { (*im).serial };
                sys::log(&format!(
                    "a pass samples the texture it renders (serial {} level {}) through levels {}+{}, its sampler pinned to level {}: sampled through that level alone",
                    serial, att, ol0, onl, l0
                ));
            }
            if how == 2 && sys::counted("fb-cut", 1) {
                // SAFETY: im is a live image.
                let serial = unsafe { (*im).serial };
                sys::log(&format!(
                    "a pass samples the texture it renders (serial {} level {}) through levels {}+{}: sampled through the levels below it",
                    serial, att, ol0, onl
                ));
            }
            // The aspect bit is set from the values after the cut.
            if att >= l0 && att.wrapping_sub(l0) < nl {
                let bit = if kind >= 3 { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT };
                FB_LOOP.with(|c| c.set(c.get() | bit));
            }
        }
    }

    // The swizzle: none for a storage view, the view's, the texture's four times three bits, else alpha
    // is ONE for the listed formats.
    let mut m = VkComponentMapping::default();
    if storage {
        nl = 1;
    } else if let Some(v) = v.filter(|v| v.set_swizzle()) {
        m = VkComponentMapping { r: twin::swz(v.swz[0] as i32), g: twin::swz(v.swz[1] as i32), b: twin::swz(v.swz[2] as i32), a: twin::swz(v.swz[3] as i32) };
    } else if e.t.set_swz() {
        let s = e.t.swz as i32;
        m = VkComponentMapping { r: twin::swz(s & 7), g: twin::swz(s >> 3 & 7), b: twin::swz(s >> 6 & 7), a: twin::swz(s >> 9 & 7) };
    } else if matches!(nf, 0x37 | 0x6D | 0x6E | 0x6F | 0x70 | 0x99 | 0x9B) || (0x71..=0x78).contains(&nf) {
        m.a = VK_COMPONENT_SWIZZLE_ONE;
    }

    let vt = if vt_want >= 0 { vt_want as VkImageViewType } else { shape::view_type(tgt, na) };
    if vt == VK_IMAGE_VIEW_TYPE_1D || vt == VK_IMAGE_VIEW_TYPE_1D_ARRAY {
        return VkImageView::NULL; // no 1D images
    }
    if img3d {
        if vt != VK_IMAGE_VIEW_TYPE_3D && vt != VK_IMAGE_VIEW_TYPE_2D && vt != VK_IMAGE_VIEW_TYPE_2D_ARRAY {
            return VkImageView::NULL;
        }
    } else if vt == VK_IMAGE_VIEW_TYPE_3D {
        return VkImageView::NULL;
    }
    if img3d && vt != VK_IMAGE_VIEW_TYPE_3D {
        nl = 1; // a slice view of a 3D image is one level
    }
    if vt == VK_IMAGE_VIEW_TYPE_CUBE || vt == VK_IMAGE_VIEW_TYPE_CUBE_ARRAY {
        if cflags & VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT == 0 || w != h || layers < 6 || layers % 6 != 0 || samples > 1 || na < 6 {
            return VkImageView::NULL;
        }
        if vt == VK_IMAGE_VIEW_TYPE_CUBE {
            na = 6;
        } else {
            na -= na % 6;
        }
    } else if vt == VK_IMAGE_VIEW_TYPE_1D || vt == VK_IMAGE_VIEW_TYPE_2D {
        na = 1;
    } else if vt == VK_IMAGE_VIEW_TYPE_3D {
        a0 = 0;
        na = 1;
    }

    let asp = if aspect == VK_IMAGE_ASPECT_COLOR_BIT {
        VK_IMAGE_ASPECT_COLOR_BIT
    } else if e.t.stencil() || v.is_some_and(|v| v.set_dsmode() && v.dsmode() != 0) {
        VK_IMAGE_ASPECT_STENCIL_BIT
    } else if aspect & VK_IMAGE_ASPECT_DEPTH_BIT != 0 {
        VK_IMAGE_ASPECT_DEPTH_BIT
    } else {
        VK_IMAGE_ASPECT_STENCIL_BIT
    };

    let fmt0 = if ovr != VK_FORMAT_UNDEFINED { ovr } else if e.img || storage { f.vk } else { f.view };
    views::image_view(im, fmt0, vt, asp, l0, nl, a0, na, if storage { None } else { Some(m) }, strict, actual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::{self, Cache, ViewEnt};
    use super::super::registry::TexObj;
    use crate::gfx::tex::rules::Sampler;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D, TARGET_2D_ARRAY, TARGET_3D, TARGET_CUBEMAP};
    use crate::gfx::vka::tex::Fmt;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const VK_RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT
    }

    /// A fresh cache, a cleared log and the stand-ins, on this test's own thread, with the cache's lock
    /// held: another test must not slip in between.
    fn setup() -> std::sync::MutexGuard<'static, Cache> {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.feats.push((VK_RGBA8, feats()));
            m.feat_default = feats();
            m.views.push((VK_SUCCESS, VkImageView(21)));
        });
        FB_LOOP.with(|c| c.set(0));
        VIEW_SID.with(|c| c.set(0));
        feedback(&[], &[]);
        let mut c = cache::lock();
        *c = Cache::new();
        c
    }

    /// An image of `target`, `w`x`h`, `levels` levels and `layers` layers, whose format list takes every
    /// format.
    fn img(c: &mut Cache, target: i32, w: u32, h: u32, levels: u32, layers: u32, depth: u32, cflags: VkImageCreateFlags) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 1;
            (*im).d = TexDesc { target, format: 0x25, width: w, height: h, depth, levels, samples: 1, ..Default::default() };
            (*im).L = TexLayout { size: 1024, layer_size: 1024, align: 256, layers, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: VK_RGBA8, view: VK_RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = w;
            (*im).h = h;
            (*im).depth = if depth != 0 { depth } else { 1 };
            (*im).layers = layers;
            (*im).levels = levels;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).img = VkImage(9);
            (*im).usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT;
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).cflags = cflags;
            (*im).fl.any = 1;
        }
        c.live_add(im);
        im
    }

    fn entry(t: TexObj, v: Option<ViewObj>) -> Entry {
        Entry { t, v: v.unwrap_or_default(), has_v: v.is_some(), img: false, fresh: false, pgen: 0 }
    }

    /// The type, level and layer range, aspect and swizzle of the view made last.
    fn last(im: *mut Img) -> (i32, u32, u32, u32, u32, u32, [i32; 4]) {
        let _c = cache::lock();
        // SAFETY: im is a live image with at least one view.
        let e = unsafe { &*((*im).views as *const ViewEnt) };
        (e.t, e.l0, e.nl, e.a0, e.na, e.asp, e.swz)
    }

    #[test]
    fn a_2d_array_view_takes_the_layers_from_its_first() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D_ARRAY, 64, 64, 1, 6, 0, 0);
        drop(c);
        let mut t = TexObj::default();
        t.d = TexDesc { target: TARGET_2D_ARRAY, format: 0x25, ..Default::default() };
        let v = ViewObj { bits: 2, min_layer: 2, ..Default::default() }; // set_layers
        let _ = view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        // a0 2, na 6 - 2
        assert_eq!(last(im), (VK_IMAGE_VIEW_TYPE_2D_ARRAY as i32, 0, 1, 2, 4, VK_IMAGE_ASPECT_COLOR_BIT, [0; 4]));
    }

    #[test]
    fn a_cube_view_of_one_cube_is_widened_to_six_faces() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_CUBEMAP, 64, 64, 1, 6, 0, VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT);
        drop(c);
        let mut t = TexObj::default();
        t.d = TexDesc { target: TARGET_CUBEMAP, format: 0x25, ..Default::default() };
        let v = ViewObj { bits: 2, min_layer: 0, nlayers: 1, ..Default::default() };
        let _ = view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        let got = last(im);
        assert_eq!(got.0, VK_IMAGE_VIEW_TYPE_CUBE as i32);
        assert_eq!((got.3, got.4), (0, 6));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("cube view fix")));
    }

    #[test]
    fn a_cube_view_needs_a_cube_compatible_image() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_CUBEMAP, 64, 64, 1, 6, 0, 0); // no CUBE_COMPATIBLE
        let im2 = img(&mut c, TARGET_CUBEMAP, 64, 32, 1, 6, 0, VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT);
        drop(c);
        let mut t = TexObj::default();
        t.d = TexDesc { target: TARGET_CUBEMAP, format: 0x25, ..Default::default() };
        let v = ViewObj { bits: 2, min_layer: 0, nlayers: 6, ..Default::default() };
        assert!(view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None).is_null());
        // and a cube over a non-square image
        assert!(view_of(&entry(t, Some(v)), im2, -1, false, VK_FORMAT_UNDEFINED, false, None).is_null());
    }

    #[test]
    fn a_3d_image_is_viewed_by_slice_and_a_slice_is_one_level() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_3D, 8, 8, 2, 1, 4, 0);
        let im2 = img(&mut c, TARGET_2D, 8, 8, 1, 1, 0, 0);
        drop(c);
        let mut t = TexObj::default();
        t.d = TexDesc { target: TARGET_3D, format: 0x25, ..Default::default() };
        // a view of two slices, as a 2D-array view
        let v = ViewObj { bits: 2 | 8, min_layer: 1, nlayers: 2, target: TARGET_2D_ARRAY as u8, ..Default::default() };
        let _ = view_of(&entry(t, Some(v)), im, VK_IMAGE_VIEW_TYPE_2D_ARRAY as i32, false, VK_FORMAT_UNDEFINED, false, None);
        let got = last(im);
        assert_eq!(got.0, VK_IMAGE_VIEW_TYPE_2D_ARRAY as i32);
        assert_eq!((got.2, got.3, got.4), (1, 1, 2)); // nl forced to 1 for a slice
        // a whole-volume 3D view takes a0 0 and na 1
        let _ = view_of(&entry(t, None), im, VK_IMAGE_VIEW_TYPE_3D as i32, false, VK_FORMAT_UNDEFINED, false, None);
        let got = last(im);
        assert_eq!((got.0, got.1, got.3, got.4), (VK_IMAGE_VIEW_TYPE_3D as i32, 0, 0, 1));
        // a 3D view of a 2D image is refused
        assert!(view_of(&entry(t, None), im2, VK_IMAGE_VIEW_TYPE_3D as i32, false, VK_FORMAT_UNDEFINED, false, None).is_null());
    }

    #[test]
    fn a_level_child_starts_at_its_parent_s_level() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 3, 1, 0, 0);
        // SAFETY: im is a live image.
        unsafe { (*im).lvk = 1 };
        drop(c);
        let t = TexObj::default();
        let _ = view_of(&entry(t, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        // tl = 0 + 3 - 1 = 2, so nl 2 from level 0, then + lvk
        assert_eq!(last(im).1, 1);
    }

    #[test]
    fn a_sparse_texture_s_view_starts_at_its_mapped_levels() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 4, 1, 0, 0);
        // SAFETY: im is a live image.
        unsafe { (*im).vtrack = 1; (*im).vmin = 2 };
        drop(c);
        let t = TexObj::default();
        let v = ViewObj { bits: 1, base_level: 0, nlevels: 4, ..Default::default() }; // set_levels
        let _ = view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        // cut 2 off the front: l0 2, nl 2
        assert_eq!((last(im).1, last(im).2), (2, 2));
    }

    #[test]
    fn the_refusals_before_the_clamps() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 2, 1, 0, 0);
        drop(c);
        let t = TexObj::default();
        // a level past the image's
        let v = ViewObj { bits: 1, base_level: 5, nlevels: 1, ..Default::default() };
        assert!(view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None).is_null());
        // a layer past the image's
        let v2 = ViewObj { bits: 2, min_layer: 3, nlayers: 1, ..Default::default() };
        assert!(view_of(&entry(t, Some(v2)), im, -1, false, VK_FORMAT_UNDEFINED, false, None).is_null());
        // a 1D view type: no 1D images
        assert!(view_of(&entry(t, None), im, VK_IMAGE_VIEW_TYPE_1D as i32, false, VK_FORMAT_UNDEFINED, false, None).is_null());
        assert!(view_of(&entry(t, None), im, VK_IMAGE_VIEW_TYPE_1D_ARRAY as i32, false, VK_FORMAT_UNDEFINED, false, None).is_null());
    }

    #[test]
    fn the_feedback_cut_and_its_pinned_level() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 4, 1, 0, 0);
        c.samp.register(
            3,
            &Sampler { minf: 2, magf: 0, ws: 0, wt: 0, wr: 0, cmp_mode: 0, cmp_func: 0, reduction: 0, lod_min: 3.0, lod_max: 3.0, lod_bias: 0.0, aniso: 1.0, border: [0.0; 4] },
        );
        drop(c);
        let t = TexObj::default();
        // no pin: cut to the levels below the attached one
        feedback(&[im], &[2]);
        let _ = view_of(&entry(t, None), im, VK_IMAGE_VIEW_TYPE_2D as i32, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!((last(im).1, last(im).2), (0, 2));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("sampled through the levels below it")));
        // a pinned level other than the attached one: that level alone
        feedback(&[], &[]);
        sys::take_logs();
        feedback(&[im], &[2]);
        VIEW_SID.with(|c| c.set(3));
        let _ = view_of(&entry(t, None), im, VK_IMAGE_VIEW_TYPE_2D as i32, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!((last(im).1, last(im).2), (3, 1));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("its sampler pinned to level 3")));
        VIEW_SID.with(|c| c.set(0));
    }

    #[test]
    fn a_view_that_still_holds_the_attached_level_announces_a_loop() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 4, 1, 0, 0);
        drop(c);
        // a single-level view of the attached level: left as it is, and it is a feedback loop
        feedback(&[im], &[2]);
        let t = TexObj::default();
        let v = ViewObj { bits: 1, base_level: 2, nlevels: 1, ..Default::default() };
        let _ = view_of(&entry(t, Some(v)), im, VK_IMAGE_VIEW_TYPE_2D as i32, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(fb_loop_take(), VK_IMAGE_ASPECT_COLOR_BIT);
        assert_eq!(fb_loop_take(), 0);
        // a depth image announces the depth aspect
        let c = cache::lock();
        // SAFETY: im is a live image.
        unsafe { (*im).f.kind = 3 };
        drop(c);
        feedback(&[im], &[2]);
        let _ = view_of(&entry(t, Some(v)), im, VK_IMAGE_VIEW_TYPE_2D as i32, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(fb_loop_take(), VK_IMAGE_ASPECT_DEPTH_BIT);
    }

    #[test]
    fn the_swizzle_rules() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 1, 1, 0, 0);
        drop(c);
        let t = TexObj::default();
        // a storage view: no swizzle
        let _ = view_of(&entry(t, None), im, -1, true, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).6, [0; 4]);
        // the view's own
        let v = ViewObj { bits: 16, swz: [2, 3, 4, 5], ..Default::default() };
        let _ = view_of(&entry(t, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).6, [3, 4, 5, 6]);
        // the texture's four times three bits
        let mut t2 = TexObj::default();
        t2.bits = 1; // set_swz
        t2.swz = (5 << 9) | (4 << 6) | (3 << 3) | 2;
        let _ = view_of(&entry(t2, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).6, [3, 4, 5, 6]);
        // else alpha is ONE for the listed formats
        for nf in [0x37i32, 0x6D, 0x6E, 0x6F, 0x70, 0x71, 0x78, 0x99, 0x9B] {
            let mut t3 = TexObj::default();
            t3.d.format = nf;
            let _ = view_of(&entry(t3, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
            assert_eq!(last(im).6, [0, 0, 0, 2], "format {nf:#x}");
        }
        // and not for one outside the list
        for nf in [0x26i32, 0x79, 0x9A, 0x9C] {
            let mut t4 = TexObj::default();
            t4.d.format = nf;
            let _ = view_of(&entry(t4, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
            assert_eq!(last(im).6, [0, 0, 0, 0], "format {nf:#x}");
        }
    }

    #[test]
    fn the_aspect_follows_the_stencil_and_the_depth_mode() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 1, 1, 0, 0);
        // SAFETY: im is a live image.
        unsafe { (*im).aspect = VK_IMAGE_ASPECT_DEPTH_BIT };
        drop(c);
        let mut t = TexObj::default();
        t.bits = 2; // stencil
        let _ = view_of(&entry(t, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).5, VK_IMAGE_ASPECT_STENCIL_BIT);
        let t2 = TexObj::default();
        let v = ViewObj { bits: 32 | (1 << 6), ..Default::default() }; // set_dsmode, dsmode 1
        let _ = view_of(&entry(t2, Some(v)), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).5, VK_IMAGE_ASPECT_STENCIL_BIT);
        let _ = view_of(&entry(t2, None), im, -1, false, VK_FORMAT_UNDEFINED, false, None);
        assert_eq!(last(im).5, VK_IMAGE_ASPECT_DEPTH_BIT);
    }

    #[test]
    fn the_format_is_the_view_s_or_the_texture_s_or_the_image_s() {
        let _g = guard();
        let mut c = setup();
        let im = img(&mut c, TARGET_2D, 64, 64, 1, 1, 0, 0);
        // SAFETY: im is a live image. Its list takes R8_UINT and nothing else.
        unsafe { (*im).fl.any = 0; (*im).fl.alt = VK_FORMAT_R8_UINT as u32; (*im).fl.nx = 0 };
        drop(c);
        let mut t = TexObj::default();
        t.d.format = 0x26; // R8G8B8A8_SNORM, which the list does not take
        let mut got = VK_FORMAT_UNDEFINED;
        let _ = view_of(&entry(t, None), im, -1, false, VK_FORMAT_UNDEFINED, false, Some(&mut got));
        assert_eq!(got, VK_RGBA8); // the image's own
        // an override wins over both
        let mut got2 = VK_FORMAT_UNDEFINED;
        let _ = view_of(&entry(t, None), im, -1, false, VK_FORMAT_R8_UINT, false, Some(&mut got2));
        assert_eq!(got2, VK_FORMAT_R8_UINT);
    }
}
