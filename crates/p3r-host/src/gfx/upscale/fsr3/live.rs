//! FSR 3.1's evaluation (`vka_fsr3.c`'s `vka_dlss_fsr3`): one DLSS replacement, on the replay's thread.
//!
//! The game renders with a sub-pixel camera jitter and hands DLSS the jittered colour, depth, motion
//! vectors and the jitter. FSR 3.1 takes the same inputs and accumulates the frames along the motion
//! vectors, which removes the jitter and the aliasing.

use super::consts::{Consts, Spd, FRAME, LUT_OFF, RING, SLOT};
use super::motion::State as MState;
use super::setup::{
    clear, set_free, Set, State, ACC, DEF_REACT, DMV, DDEPTH, DREACT, FARTHEST, FARTHEST_MIP1, INFO, LOCKS, LUMA, LUMA_HIST, LUT, OUT, PREV_DEPTH, SHADING, SPD, SPD_ATOMIC, UP,
};
use super::{groups, lanczos, sharpen, spd, Pass, TILE, Track};
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Img};
use crate::{vlog, vred_once};
use std::cell::UnsafeCell;
use std::ffi::c_int;
use std::ptr::{null, null_mut};

// The stand-in's own evaluation (upscale/live.rs): FSR 3.1's sRGB output goes through its encoding copy.
use super::super::live::{vka_dlss_ready, vka_dlss_scale, Taa};

/// `NVNcopyRegion` (nvn.h): one axis of a rectangle.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CopyRegion {
    pub xoffset: c_int,
    pub yoffset: c_int,
    pub zoffset: c_int,
    pub width: c_int,
    pub height: c_int,
    pub depth: c_int,
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<CopyRegion>() == 24);
};

/// `tex_t` (nvn_obj.h): never read through here, only its size matters.
#[repr(C)]
pub struct TexT {
    _opaque: [u64; 16],
}

/// `view_t` (nvn_obj.h): 16 bytes, never read through here.
#[repr(C)]
pub struct ViewT {
    _opaque: [u8; 16],
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<TexT>() == 128);
    assert!(size_of::<ViewT>() == 16);
};

/// `p_copy_t2t` (nvn_obj.h): the colour and output rectangles of a texture-to-texture copy.
#[repr(C)]
pub struct CopyT2T {
    pub src: *const TexT,
    pub dst: *const TexT,
    pub sv: ViewT,
    pub dv: ViewT,
    pub has_sv: u8,
    pub has_dv: u8,
    pub sr: CopyRegion,
    pub dr: CopyRegion,
    pub flags: c_int,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<CopyT2T>() == 104);
    assert!(offset_of!(CopyT2T, src) == 0);
    assert!(offset_of!(CopyT2T, dst) == 8);
    assert!(offset_of!(CopyT2T, sv) == 16);
    assert!(offset_of!(CopyT2T, dv) == 32);
    assert!(offset_of!(CopyT2T, has_sv) == 48);
    assert!(offset_of!(CopyT2T, has_dv) == 49);
    assert!(offset_of!(CopyT2T, sr) == 52);
    assert!(offset_of!(CopyT2T, dr) == 76);
    assert!(offset_of!(CopyT2T, flags) == 100);
};

/// `p_dlss_t2t` (nvn_obj.h): one DLSS evaluation's inputs.
#[repr(C)]
pub struct Dlss {
    pub c: CopyT2T,
    pub depth: *const TexT,
    pub motion: *const TexT,
    pub jitter: [f32; 2],
    pub mv: [f32; 2],
    pub reset: u32,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Dlss>() == 144);
    assert!(offset_of!(Dlss, c) == 0);
    assert!(offset_of!(Dlss, depth) == 104);
    assert!(offset_of!(Dlss, motion) == 112);
    assert!(offset_of!(Dlss, jitter) == 120);
    assert!(offset_of!(Dlss, mv) == 128);
    assert!(offset_of!(Dlss, reset) == 136);
};

/// The sharpness switch, read once and cached.
static SHARP: vka::EnvCache = vka::EnvCache::new();
const SHARP_KEY: &std::ffi::CStr = match std::ffi::CStr::from_bytes_with_nul(b"DM_VK_FSR3_SHARP\0") {
    Ok(k) => k,
    Err(_) => panic!("key"),
};

/// A raw copy into the mapped uniform buffer: no reference into it outlives the write.
///
/// # Safety
/// `at + n` lies inside the mapped buffer.
unsafe fn put(m: *mut u8, at: u32, src: *const u8, n: usize) {
    core::ptr::copy_nonoverlapping(src, m.add(at as usize), n);
}

/// C's `%p` of a Vulkan handle: `0x…`, and `0x0` for a null one.
fn handle(v: u64) -> String {
    format!("0x{v:x}")
}

/// The evaluation's state. Only the replay's thread comes here.
struct F {
    st: State,
    mv: MState,
    res: Option<Box<Set>>,
    ring: u32,
    first: bool,
    parity: usize,
    track: Track,
    last: libc::timespec,
    logged: u32,
    noted: bool,
}

impl F {
    const NEW: F = F {
        st: State::Untried,
        mv: MState::Untried,
        res: None,
        ring: 0,
        first: true,
        parity: 0,
        track: Track::new(),
        last: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        logged: 0,
        noted: false,
    };
}

struct DCell(UnsafeCell<F>);
// SAFETY: only the replay's thread is inside, and never twice at once.
unsafe impl Sync for DCell {}

static D: DCell = DCell(UnsafeCell::new(F::NEW));

/// # Safety
/// The replay's thread, and the borrow ends before another is taken.
unsafe fn state() -> &'static mut F {
    // SAFETY: above.
    unsafe { &mut *D.0.get() }
}

/// `vka_barrier(cb)`: the site names the step that ends there in the GPU profile's report.
macro_rules! barrier {
    ($cb:expr) => {
        vka::vka_barrier_at($cb, c"fsr3/live.rs".as_ptr(), line!() as c_int)
    };
}

/// NVN2's DLSS evaluation, replaced by FSR 3.1. 0 = not done; the caller falls back to FSR 1.
///
/// # Safety
/// The replay's thread, recording into `cb` outside a render pass; the pointers are the replay's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_dlss_fsr3(cb: VkCommandBuffer, src: *mut Img, sfmt: VkFormat, dst: *mut Img, enc: c_int, depth: *mut Img, motion: *mut Img, o: *const Dlss) -> c_int {
    // SAFETY: the caller's parameters, on the replay's thread.
    unsafe { run(cb, src, sfmt, dst, enc, depth, Motion::Image(motion), &*o) }
}

/// FSR 3.1 for a game's own TAA compute (no DLSS evaluation, no motion texture): the colour `src` at the
/// render size, the depth and the reprojection in `tx`, the whole of `dst` as output. The motion image is
/// made from the depth by [`super::motion`]. 1 = done, 0 = the caller runs the game's TAA.
///
/// # Safety
/// The replay's thread, recording into `cb` outside a render pass; the pointers are the replay's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fsr3_taa(cb: VkCommandBuffer, src: *mut Img, dst: *mut Img, jitter: *const f32, tx: *const Taa) -> c_int {
    // SAFETY: the caller's parameters, on the replay's thread.
    unsafe {
        let o = Dlss {
            c: CopyT2T {
                src: src.cast(),
                dst: dst.cast(),
                sv: ViewT { _opaque: [0; 16] },
                dv: ViewT { _opaque: [0; 16] },
                has_sv: 0,
                has_dv: 0,
                // the whole of each image, from its origin
                sr: CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: (*src).w as c_int, height: (*src).h as c_int, depth: 1 },
                dr: CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: (*dst).w as c_int, height: (*dst).h as c_int, depth: 1 },
                flags: 0,
            },
            depth: tx.cast(),
            motion: null(),
            jitter: [*jitter, *jitter.add(1)],
            // the motion the shader writes is already in pixels at scale 1
            mv: [1.0, 1.0],
            reset: 0,
        };
        run(cb, src, 0, dst, 0, (*tx).depth, Motion::Depth(&*tx), &o)
    }
}

/// Where the motion vectors come from: the caller's own motion image, or the game's TAA's depth and
/// clip-to-previous-clip matrix, from which [`super::motion`] makes one.
#[derive(Clone, Copy)]
enum Motion<'a> {
    Image(*mut Img),
    Depth(&'a Taa),
}

// SAFETY: the arguments come from the caller above, on the replay's thread.
#[inline]
unsafe fn run(cb: VkCommandBuffer, src: *mut Img, sfmt: VkFormat, dst: *mut Img, enc: c_int, depth: *mut Img, mv: Motion, o: &Dlss) -> c_int {
    let s = &o.c.sr;
    let d = &o.c.dr;
    let taa = match mv {
        Motion::Depth(t) => Some(t),
        Motion::Image(_) => None,
    };
    // The motion image is the caller's only for the DLSS entry; the TAA entry's is ours, at the render size
    let mimg = match mv {
        Motion::Image(m) => m,
        Motion::Depth(_) => null_mut(),
    };
    // The TAA entry has no motion image of the caller's: it makes its own below
    if src.is_null() || dst.is_null() || depth.is_null() || src == dst || (taa.is_none() && mimg.is_null()) {
        vred_once!(
            "FSR 3.1: the evaluation lacks {}",
            if depth.is_null() { "depth" } else if taa.is_none() && mimg.is_null() { "motion vectors" } else { "colour" }
        );
        return 0;
    }
    let rw = s.width as u32;
    let rh = s.height as u32;
    let uw = d.width as u32;
    let uh = d.height as u32;
    // Ours is made at the render size, so it always fits
    let msize = match taa {
        Some(_) => (rw, rh),
        None => (unsafe { (*mimg).w }, unsafe { (*mimg).h }),
    };
    // SAFETY: the images the replay holds.
    unsafe {
        if s.xoffset != 0
            || s.yoffset != 0
            || rw != (*src).w
            || rh != (*src).h
            || (*depth).w != rw
            || (*depth).h != rh
            || msize.0 != rw
            || msize.1 != rh
            || (*src).aspect != VK_IMAGE_ASPECT_COLOR_BIT
            || (*dst).aspect != VK_IMAGE_ASPECT_COLOR_BIT
            || (*depth).aspect & VK_IMAGE_ASPECT_DEPTH_BIT == 0
            || (*src).samples != 1
            || (*dst).samples != 1
            || (*depth).samples != 1
            || (*src).base != 0
            || (*dst).base != 0
            || d.xoffset < 0
            || d.yoffset < 0
            || uw < rw
            || uh < rh
            || (d.xoffset as u32).wrapping_add(uw) > (*dst).w
            || (d.yoffset as u32).wrapping_add(uh) > (*dst).h
        {
            vred_once!(
                "FSR 3.1: unsupported evaluation (colour {}x{}+{},{} of {}x{}, depth {}x{}, motion {}x{}, output {}x{}+{},{} of {}x{})",
                rw,
                rh,
                s.xoffset,
                s.yoffset,
                (*src).w,
                (*src).h,
                (*depth).w,
                (*depth).h,
                msize.0,
                msize.1,
                uw,
                uh,
                d.xoffset,
                d.yoffset,
                (*dst).w,
                (*dst).h
            );
            return 0;
        }
    }
    let f = state();
    if !f.st.ready() {
        return 0;
    }
    // SAFETY: the replay's output image.
    let mut fp = VkFormatProperties::default();
    vka::vkGetPhysicalDeviceFormatProperties(vka::v().pd, unsafe { (*dst).f.vk }, &mut fp);
    // SAFETY: the replay's output image.
    let native = unsafe { (*dst).f.vk };
    // An sRGB output takes the linear result from an RGBA16F image through the stand-in's encoding copy
    let missing = if enc != 0 { vka_dlss_ready() == 0 } else { fp.optimalTilingFeatures & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT == 0 };
    if missing {
        vred_once!("FSR 3.1: output format {} is not a storage format (or no encoding copy for sRGB)", native);
        return 0;
    }
    let out_fmt = if enc != 0 { VK_FORMAT_R16G16B16A16_SFLOAT } else { native };
    // SAFETY: the replay's output image.
    let direct = enc == 0 && unsafe { (*dst).usage } & VK_IMAGE_USAGE_STORAGE_BIT != 0 && d.xoffset == 0 && d.yoffset == 0 && uw == unsafe { (*dst).w } && uh == unsafe { (*dst).h };
    if !direct && unsafe { (*dst).usage } & VK_IMAGE_USAGE_TRANSFER_DST_BIT == 0 {
        return 0;
    }
    // The colour through the texture's own view format: an sRGB input arrives linear
    let vcol = vka::vka_view(src, if sfmt != 0 { sfmt } else { view_fmt(src) }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, null());
    let vdep = vka::vka_view(depth, unsafe { (*depth).f.vk }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_DEPTH_BIT, 0, 1, 0, 1, null());
    // Ours is made with the set below, so there is no view of the caller's to take
    let vmv = match mv {
        Motion::Image(m) => vka::vka_view(m, unsafe { (*m).f.vk }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, null()),
        Motion::Depth(_) => VkImageView::NULL,
    };
    let mut vout = if direct {
        vka::vka_view(dst, unsafe { (*dst).f.vk }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, null())
    } else {
        VkImageView::NULL
    };
    if vcol.is_null() || vdep.is_null() || (taa.is_none() && vmv.is_null()) || (direct && vout.is_null()) {
        vred_once!("FSR 3.1: input views ({} {} {} {})", handle(vcol.0), handle(vdep.0), handle(vmv.0), handle(vout.0));
        return 0;
    }

    // The images by sizes; the old set goes once the GPU is past it
    let stale = match &f.res {
        None => true,
        Some(r) => {
            r.rw != rw || r.rh != rh || r.uw != uw || r.uh != uh || (!direct && (r.t[OUT].img.is_null() || r.out_fmt != out_fmt)) || (taa.is_some() && r.mv.img.is_null())
        }
    };
    if stale {
        let n = match Set::make(rw, rh, uw, uh, out_fmt, !direct, taa.is_some()) {
            Some(n) => n,
            None => return 0,
        };
        if let Some(old) = f.res.replace(n) {
            vka::vka_after(vka::vka_fence_last(), Some(set_free), Box::into_raw(old).cast());
        }
        f.first = true;
        f.parity = 0;
    }
    let r = f.res.as_ref().unwrap();
    if !direct {
        vout = r.t[OUT].view;
    }
    // What the first pass reads: the caller's motion image, or the one the motion pass writes
    let vmv = if taa.is_some() { r.mv.view } else { vmv };
    // The motion pass is made here, before anything of this evaluation is recorded or remembered: a
    // failure then leaves the game's TAA to run with none of it done.
    let mpass = match taa {
        Some(_) => match f.mv.ready() {
            true => Some(f.mv.motion()),
            false => return 0,
        },
        None => None,
    };

    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now);
    let last = f.last;
    // The first evaluation has no previous time: it counts as a 30 Hz frame
    let dt_ms = if last.tv_sec != 0 {
        (((now.tv_sec - last.tv_sec) as f64) * 1e3 + ((now.tv_nsec - last.tv_nsec) as f64) / 1e6) as f32
    } else {
        1000.0 / 30.0
    };
    f.last = now;
    let first = f.first;
    f.first = false;
    let reset = first || o.reset != 0 || dt_ms > 250.0;

    let k = f.track.eval(rw, rh, uw, uh, o.jitter, o.mv, dt_ms, first, reset);
    if f.logged < 3 {
        f.logged += 1;
        vlog!(
            "FSR 3.1 evaluation: {}x{} -> {}x{}, jitter {:.3} {:.3}, motion scale {:.1} {:.1}, reset {}, depth format {}, motion format {}",
            rw,
            rh,
            uw,
            uh,
            o.jitter[0],
            o.jitter[1],
            o.mv[0],
            o.mv[1],
            o.reset,
            unsafe { (*depth).f.vk },
            // ours is the RGBA16F the motion pass writes
            if taa.is_some() { VK_FORMAT_R16G16B16A16_SFLOAT } else { unsafe { (*mimg).f.vk } }
        );
    }
    let sp = spd(rw, rh);
    let (sharpen_on, rcas) = sharpen(SHARP.get(SHARP_KEY, 0.5));
    let off = (f.ring % RING) * FRAME;
    f.ring = f.ring.wrapping_add(1);
    // SAFETY: the mapped uniform buffer, `off` inside it and the three blocks of this slot inside that.
    unsafe {
        let m = f.st.setup().mapped();
        put(m, off, core::ptr::addr_of!(k).cast(), core::mem::size_of::<Consts>());
        put(m, off + SLOT, core::ptr::addr_of!(sp).cast(), core::mem::size_of::<Spd>());
        put(m, off + 2 * SLOT, rcas.as_ptr().cast(), 16);
    }

    // The game's draws wrote the inputs; the previous evaluation our images
    barrier!(cb);
    let p = f.parity;
    let q = p ^ 1;
    if first {
        // SAFETY: the set's images.
        unsafe {
            for t in r.texs() {
                if !t.img.is_null() {
                    vka::vka_img_barrier(cb, t.img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
                }
            }
            if !r.mv.img.is_null() {
                vka::vka_img_barrier(cb, r.mv.img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
            }
        }
        let lut = lanczos();
        // SAFETY: the mapped uniform buffer, at the table's own offset.
        unsafe {
            put(f.st.setup().mapped(), LUT_OFF, lut.as_ptr().cast(), 256);
        }
        let bc = VkBufferImageCopy {
            bufferOffset: LUT_OFF as VkDeviceSize,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: 128, height: 1, depth: 1 },
        };
        vka::vkCmdCopyBufferToImage(cb, f.st.setup().ubo(), r.t[LUT].img, VK_IMAGE_LAYOUT_GENERAL, 1, &bc);
        // SAFETY: the set's images.
        unsafe {
            for (i, t) in r.texs().iter().enumerate() {
                if !t.img.is_null() && i != LUT && i != INFO {
                    clear(cb, t.img, 0.0, 0.0);
                }
            }
        }
    }
    // The motion the shader writes is previous minus current in pixels, y down, the jitter removed:
    // FSR's convention at scale 1.
    if let (Some(mp), Some(t)) = (mpass, taa) {
        mp.run(cb, f.st.setup(), vdep, r.mv.view, t, rw, rh);
    }
    clear(cb, r.t[PREV_DEPTH].img, 0.0, 0.0);
    clear(cb, r.t[SPD_ATOMIC].img, 0.0, 0.0);
    clear(cb, r.t[SPD].img, 0.0, 0.0);
    if reset {
        clear(cb, r.t[ACC + p].img, 0.0, 0.0);
        clear(cb, r.t[INFO].img, -1.0, 1.0);
    }
    barrier!(cb);

    let exposure = r.t[INFO].view;
    let cur_luma = r.t[LUMA + p].view;
    let mip = |l: u32| r.t[SPD].lv[l.min(r.t[SPD].levels - 1) as usize];
    let sgx = groups(rw, TILE);
    let sgy = groups(rh, TILE);
    let t8 = |v: u32| groups(v, 8);
    // SAFETY: the views above and the set's.
    unsafe {
        let st = f.st.setup();
        st.pass(
            cb,
            Pass::Prep,
            &[vmv, vdep, vcol, r.t[DMV].view, r.t[DDEPTH].view, r.t[PREV_DEPTH].view, r.t[FARTHEST].view, cur_luma],
            t8(rw),
            t8(rh),
            off,
        );
        st.pass(
            cb,
            Pass::Luma,
            &[cur_luma, r.t[FARTHEST].view, r.t[SPD_ATOMIC].view, exposure, mip(0), mip(1), mip(2), mip(3), mip(4), mip(5), r.t[FARTHEST_MIP1].view],
            sgx,
            sgy,
            off,
        );
        st.pass(
            cb,
            Pass::ShadingPyramid,
            &[cur_luma, r.t[LUMA + q].view, r.t[DMV].view, exposure, r.t[SPD_ATOMIC].view, mip(0), mip(1), mip(2), mip(3), mip(4), mip(5)],
            sgx,
            sgy,
            off,
        );
        st.pass(cb, Pass::Shading, &[r.t[SPD].view, r.t[SHADING].view], t8(rw / 2), t8(rh / 2), off);
        st.pass(
            cb,
            Pass::React,
            &[
                r.t[PREV_DEPTH].view,
                r.t[DMV].view,
                r.t[DDEPTH].view,
                r.t[DEF_REACT].view,
                r.t[DEF_REACT].view,
                r.t[ACC + p].view,
                r.t[SHADING].view,
                cur_luma,
                exposure,
                r.t[DREACT].view,
                r.t[LOCKS].view,
                r.t[ACC + q].view,
            ],
            t8(rw),
            t8(rh),
            off,
        );
        st.pass(
            cb,
            Pass::Instability,
            &[exposure, r.t[DREACT].view, r.t[DMV].view, exposure, r.t[LUMA_HIST + p].view, r.t[FARTHEST_MIP1].view, cur_luma, r.t[LUMA_HIST + q].view, r.t[FARTHEST].view],
            t8(rw),
            t8(rh),
            off,
        );
        st.pass(
            cb,
            if sharpen_on { Pass::AccumulateSharpen } else { Pass::Accumulate },
            &[exposure, r.t[DREACT].view, r.t[DMV].view, r.t[UP + p].view, r.t[LUT].view, r.t[FARTHEST_MIP1].view, cur_luma, r.t[FARTHEST].view, vcol, r.t[UP + q].view, vout, r.t[LOCKS].view],
            t8(uw),
            t8(uh),
            off,
        );
        if sharpen_on {
            st.pass(cb, Pass::Rcas, &[exposure, r.t[UP + q].view, vout], groups(uw, 16), groups(uh, 16), off);
        }
    }
    if enc != 0 {
        barrier!(cb);
        if vka_dlss_scale(cb, r.t[OUT].view, 0, 0, uw as c_int, uh as c_int, uw, uh, dst, 0, d.xoffset, d.yoffset, uw as c_int, uh as c_int, 1) == 0 {
            f.parity = q;
            return 0;
        }
    } else if !direct {
        let l = VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
        barrier!(cb);
        let region = VkImageCopy {
            srcSubresource: l,
            srcOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            dstSubresource: l,
            dstOffset: VkOffset3D { x: d.xoffset, y: d.yoffset, z: 0 },
            extent: VkExtent3D { width: uw, height: uh, depth: 1 },
        };
        vka::vkCmdCopyImage(cb, r.t[OUT].img, VK_IMAGE_LAYOUT_GENERAL, unsafe { (*dst).img }, VK_IMAGE_LAYOUT_GENERAL, 1, &region);
    }
    barrier!(cb);
    f.parity = q;
    if !f.noted {
        f.noted = true;
        vlog!(
            "DLSS replaced by FSR 3.1: {}x{} -> {}x{}{}, sharpening {}",
            rw,
            rh,
            uw,
            uh,
            if enc != 0 { " (then sRGB-encoded into the output)" } else { "" },
            if sharpen_on { "on" } else { "off" }
        );
    }
    1
}

/// The colour's view format: the caller's override, else the texture's view format, else its own.
///
/// # Safety
/// `im` points at an image the replay owns.
unsafe fn view_fmt(im: *mut Img) -> VkFormat {
    // SAFETY: the caller's image.
    unsafe {
        if (*im).f.view != 0 {
            (*im).f.view
        } else {
            (*im).f.vk
        }
    }
}