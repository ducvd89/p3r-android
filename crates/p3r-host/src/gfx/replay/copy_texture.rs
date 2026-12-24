//! The texture-to-texture copies (`vka_exec.c`'s `copy_t2t`, and `vka_t2tpath.h`).
//!
//! The copy goes by the formats of the two TEXTURES the game named, not by their images': a texture may
//! be a view of an image of another format, and judged by the images a copy between two of the same
//! format was a "format-changing" one, so a blit converted the colour into the other image's format.
//! A side whose image has another format than its texture, or one side sRGB and the other linear, goes
//! through a scratch image of the texture's format.
//!
//! [`way`] is the whole of the decision, [`sub`] the two subresources; [`record`] and the functions it
//! calls do the commands. [`t2t_path`] and [`clamp_extent`] are `vka_t2tpath.h`.

use super::clears::level_size;
use super::copy_buffer::img_lv;
use super::copy_depth::{depth_draw, DepthCopy, Pipelines};
use super::scratch_images::{self as sconv, Sconv};
use crate::gfx::nvn::obj::Tex;
use crate::gfx::nvn::rec::{CopyRegion, CopyT2T, DM_COPY_RESOLVE};
use crate::gfx::vka::{Fmt, Img};
use crate::gfx::vk::*;
use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// `NVN_COPY_FLAGS_LINEAR_FILTER_BIT`.
pub const LINEAR_FILTER: c_int = 0x1;
/// `NVN_COPY_FLAGS_MIRROR_X_BIT`.
pub const MIRROR_X: c_int = 0x4;
/// `NVN_COPY_FLAGS_MIRROR_Y_BIT`.
pub const MIRROR_Y: c_int = 0x8;
/// `NVN_COPY_FLAGS_MIRROR_Z_BIT`.
pub const MIRROR_Z: c_int = 0x10;

/// `t2t_path`'s answers.
pub mod path {
    /// `vkCmdCopyImage`: same size, no mirror, same block size and sample count.
    pub const COPY: i32 = 1;
    /// `vkCmdBlitImage`: scaled or mirrored, between formats of one kind.
    pub const BLIT: i32 = 2;
    /// A full-viewport draw that samples the source and writes `gl_FragDepth`.
    pub const DEPTH_DRAW: i32 = 3;
    /// Needs a draw the replay has not got: not done.
    pub const NONE: i32 = 4;
}

/// `t2t_path`: how the copy is done. `exact` is the plain-copy condition of [`Facts::plain`].
///
/// A blit into a format without `BLIT_DST` is invalid, and Vulkan does not require it for depth formats:
/// Adreno's system driver has none for D16, D32, D24S8 or D32S8. A depth destination is then drawn; a
/// stencil or depth-stencil one is not done, nor is a colour one.
pub fn t2t_path(exact: bool, skind: u8, dkind: u8, compressed: bool, ms: bool, blit_dst: bool) -> i32 {
    if exact {
        return path::COPY;
    }
    if skind == 5 && dkind == 3 && !compressed && !ms {
        // Depth-stencil into depth: no copy or blit converts between depth formats; the draw samples the
        // depth plane.
        return path::DEPTH_DRAW;
    }
    if skind != dkind || (skind != 0 && skind < 3) || compressed || ms {
        return path::NONE;
    }
    if !blit_dst {
        return if dkind == 3 { path::DEPTH_DRAW } else { path::NONE };
    }
    path::BLIT
}

/// `t2t_clamp_extent`: clamp a plain copy's extents to both source and destination level dimensions.
/// NVN clips `CopyTextureToTexture` to the subresource extents; an oversized region is undefined in
/// Vulkan and overflows out of the destination image. `None` is no positive region left.
pub fn clamp_extent(sx: c_int, sy: c_int, dx: c_int, dy: c_int, w: c_int, h: c_int, sw: u32, sh: u32, dw: u32, dh: u32) -> Option<(u32, u32)> {
    if sx < 0 || sy < 0 || dx < 0 || dy < 0 || w <= 0 || h <= 0 {
        return None;
    }
    let mut rw = w as i64;
    let mut rh = h as i64;
    if rw > sw as i64 - sx as i64 {
        rw = sw as i64 - sx as i64;
    }
    if rw > dw as i64 - dx as i64 {
        rw = dw as i64 - dx as i64;
    }
    if rh > sh as i64 - sy as i64 {
        rh = sh as i64 - sy as i64;
    }
    if rh > dh as i64 - dy as i64 {
        rh = dh as i64 - dy as i64;
    }
    if rw <= 0 || rh <= 0 {
        return None;
    }
    Some((rw as u32, rh as u32))
}

/// Why a texture copy is not done, with the C's line that says so.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum No {
    /// A colour texture and a depth one.
    ColorVsDepth,
    /// A layer range past the image's.
    Layers,
    /// A multisample resolve with no region inside both textures.
    ResolveNoRegion,
    /// A stencil-only resolve.
    StencilOnly,
    /// A plain copy with no region inside both textures.
    PlainNoRegion,
    /// A plain copy with no depth region inside both textures.
    PlainNoDepth,
    /// Needs a draw the replay has not got.
    NeedsDraw,
    /// No scratch image for the conversion, and the destination's image is no blit destination.
    NoBlitDst,
}

/// How a texture copy is done.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    /// `vkCmdResolveImage`, a multisample resolve of a colour target.
    Resolve,
    /// A drawn multisample depth resolve.
    DepthResolve,
    /// `vkCmdCopyImage`, between equal formats.
    Plain,
    /// `vkCmdBlitImage` straight into the destination's image.
    Blit,
    /// Through scratch images of the two textures' formats: `us` and `ud` say which sides need one.
    Converted { us: bool, ud: bool },
    /// A drawn scaled or mirrored depth copy.
    DepthDraw,
    /// Not done.
    Nothing(No),
}

/// What [`way`] decides from.
#[derive(Clone, Copy)]
pub struct Facts {
    /// The source image's aspect before it is met with the destination's.
    pub sa0: VkImageAspectFlags,
    /// The destination image's aspect.
    pub da: VkImageAspectFlags,
    /// The two sides' common aspect.
    pub sa: VkImageAspectFlags,
    pub sl: u32,
    pub dl: u32,
    pub sz0: u32,
    pub dz0: u32,
    pub s3: bool,
    pub d3: bool,
    pub nz: i32,
    pub s_layers: u32,
    pub d_layers: u32,
    /// The two images' depths, for a plain copy's depth region.
    pub s_depth: u32,
    pub d_depth: u32,
    /// The two textures' formats.
    pub tsf: Fmt,
    pub tdf: Fmt,
    /// The Vulkan format of the destination's image, which may differ from its texture's.
    pub d_vk: VkFormat,
    /// A side's image has another format than its texture.
    pub fs: bool,
    pub fd: bool,
    pub flags: c_int,
    pub s_samples: u32,
    pub d_samples: u32,
    pub sr: CopyRegion,
    pub dr: CopyRegion,
    /// The source and destination levels' sizes.
    pub sw: u32,
    pub sh: u32,
    pub dw: u32,
    pub dh: u32,
    /// The format the blit would write has `BLIT_DST`.
    pub blit_dst: bool,
}

impl Facts {
    /// The two copies' subresources: the level, the first layer and the layer count of each side.
    pub fn sub(&self) -> (VkImageSubresourceLayers, VkImageSubresourceLayers) {
        (
            VkImageSubresourceLayers { aspectMask: self.sa, mipLevel: self.sl, baseArrayLayer: if self.s3 { 0 } else { self.sz0.wrapping_add(self.sr.zoffset as u32) }, layerCount: if self.s3 { 1 } else { self.nz as u32 } },
            VkImageSubresourceLayers { aspectMask: self.sa, mipLevel: self.dl, baseArrayLayer: if self.d3 { 0 } else { self.dz0.wrapping_add(self.dr.zoffset as u32) }, layerCount: if self.d3 { 1 } else { self.nz as u32 } },
        )
    }

    /// The condition of a plain copy: one size, no mirror, the same block size and sample count, and
    /// formats a blit cannot convert between.
    fn plain(&self) -> bool {
        self.sr.width == self.dr.width
            && self.sr.height == self.dr.height
            && self.flags & (MIRROR_X | MIRROR_Y | MIRROR_Z) == 0
            && self.s_samples == self.d_samples
            && self.tsf.bpb == self.tdf.bpb
            && self.tsf.bw == self.tdf.bw
            && self.tsf.bh == self.tdf.bh
            && ((self.tsf.vk == self.tdf.vk && self.tsf.srgb == self.tdf.srgb)
                || self.sa != VK_IMAGE_ASPECT_COLOR_BIT
                || (self.tsf.kind != 0 && self.tsf.kind < 3 && self.tdf.kind != 0 && self.tdf.kind < 3))
    }

    /// A plain copy's region: the smaller of the two rectangles, kept inside both images' levels.
    fn plain_region(&self) -> Option<(u32, u32)> {
        clamp_extent(self.sr.xoffset, self.sr.yoffset, self.dr.xoffset, self.dr.yoffset, self.sr.width, self.sr.height, self.sw, self.sh, self.dw, self.dh)
    }

    /// A plain copy's depth region: the slices both sides have at their levels.
    fn plain_depth(&self) -> Option<i64> {
        let sd = if self.s3 {
            if self.s_depth >> self.sl != 0 { self.s_depth >> self.sl } else { 1 }
        } else {
            1
        };
        let dd = if self.d3 {
            if self.d_depth >> self.dl != 0 { self.d_depth >> self.dl } else { 1 }
        } else {
            1
        };
        self.plain_depth_at(sd, dd)
    }

    fn plain_depth_at(&self, sd: u32, dd: u32) -> Option<i64> {
        let mut rz = if self.s3 || self.d3 { self.nz as i64 } else { 1 };
        if self.s3 && rz > sd as i64 - self.sr.zoffset as i64 {
            rz = sd as i64 - self.sr.zoffset as i64;
        }
        if self.d3 && rz > dd as i64 - self.dr.zoffset as i64 {
            rz = dd as i64 - self.dr.zoffset as i64;
        }
        if rz <= 0 {
            None
        } else {
            Some(rz)
        }
    }

    /// A multisample resolve's region: the part both textures have.
    fn resolve_region(&self) -> Option<(i64, i64)> {
        let mut rw = self.sr.width.min(self.dr.width) as i64;
        let mut rh = self.sr.height.min(self.dr.height) as i64;
        if rw > self.sw as i64 - self.sr.xoffset as i64 {
            rw = self.sw as i64 - self.sr.xoffset as i64;
        }
        if rw > self.dw as i64 - self.dr.xoffset as i64 {
            rw = self.dw as i64 - self.dr.xoffset as i64;
        }
        if rh > self.sh as i64 - self.sr.yoffset as i64 {
            rh = self.sh as i64 - self.sr.yoffset as i64;
        }
        if rh > self.dh as i64 - self.dr.yoffset as i64 {
            rh = self.dh as i64 - self.dr.yoffset as i64;
        }
        if rw <= 0 || rh <= 0 || self.sr.xoffset < 0 || self.sr.yoffset < 0 || self.dr.xoffset < 0 || self.dr.yoffset < 0 {
            None
        } else {
            Some((rw, rh))
        }
    }

    /// The format the blit writes, which is asked for `BLIT_DST`: the destination's image, or the
    /// scratch image of the destination texture's format the copy goes through.
    pub fn blit_format(&self) -> VkFormat {
        if self.sa == VK_IMAGE_ASPECT_COLOR_BIT && !self.s3 && !self.d3 && self.nz == 1 && (self.fd || (self.tsf.srgb != self.tdf.srgb && self.tdf.srgb != 0)) {
            if self.tdf.srgb != 0 {
                self.tdf.view
            } else {
                self.tdf.vk
            }
        } else {
            self.d_vk
        }
    }

    /// A multisample resolve.
    fn resolves(&self) -> bool {
        self.flags & DM_COPY_RESOLVE != 0 && self.s_samples > 1 && self.d_samples == 1
    }
}

/// `copy_t2t`'s decision: how the copy is done, or why it is not.
pub fn way(f: &Facts) -> Way {
    if (f.sa0 == VK_IMAGE_ASPECT_COLOR_BIT) != (f.da == VK_IMAGE_ASPECT_COLOR_BIT) {
        return Way::Nothing(No::ColorVsDepth);
    }
    let (ss, ds) = f.sub();
    if ss.baseArrayLayer.wrapping_add(ss.layerCount) > f.s_layers || ds.baseArrayLayer.wrapping_add(ds.layerCount) > f.d_layers {
        return Way::Nothing(No::Layers);
    }
    if f.resolves() {
        return match f.resolve_region() {
            None => Way::Nothing(No::ResolveNoRegion),
            Some(_) if f.sa == VK_IMAGE_ASPECT_COLOR_BIT => Way::Resolve,
            Some(_) if f.sa & VK_IMAGE_ASPECT_DEPTH_BIT != 0 => Way::DepthResolve,
            Some(_) => Way::Nothing(No::StencilOnly),
        };
    }
    if f.plain() {
        return match f.plain_region() {
            None => Way::Nothing(No::PlainNoRegion),
            Some(_) if f.plain_depth().is_none() => Way::Nothing(No::PlainNoDepth),
            Some(_) => Way::Plain,
        };
    }
    let compressed = f.tsf.bw > 1 || f.tdf.bw > 1;
    let ms = f.s_samples > 1 || f.d_samples > 1;
    match t2t_path(false, f.tsf.kind, f.tdf.kind, compressed, ms, f.blit_dst) {
        path::NONE => Way::Nothing(No::NeedsDraw),
        path::DEPTH_DRAW => Way::DepthDraw,
        _ => {
            if f.fs || f.fd {
                let us = f.fs || (f.tsf.srgb != f.tdf.srgb && f.tsf.srgb != 0);
                let ud = f.fd || (f.tsf.srgb != f.tdf.srgb && f.tdf.srgb != 0);
                if f.sa == VK_IMAGE_ASPECT_COLOR_BIT && !f.s3 && !f.d3 && f.nz == 1 {
                    return Way::Converted { us, ud };
                }
            }
            Way::Blit
        }
    }
}

/// What a texture copy asks of the host, beyond the scratch images and the depth draw.
pub trait T2T: Sconv + DepthCopy {
    /// `vka_fmt_of`: `None` is "no Vulkan format for it".
    fn fmt_of(&mut self, nvn_format: c_int) -> Option<Fmt>;
    /// `vka_tex_get_src`: the source texture's image, as a copy source.
    fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// `vka_tex_get`: the destination texture's image.
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// `vka_tex_own`: memory of its own before the copy writes it.
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer);
    /// `vkGetPhysicalDeviceFormatProperties`.
    fn format_properties(&mut self, f: VkFormat) -> VkFormatProperties;
    /// `vkCmdResolveImage`, both layouts GENERAL.
    fn cmd_resolve_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageResolve);
    /// `vkCmdCopyImage`, both layouts GENERAL.
    fn cmd_copy_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageCopy);
    /// `vkCmdBlitImage`, both layouts GENERAL.
    fn cmd_blit_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageBlit, filter: VkFilter);
    /// `vka_tex_mirror_mip`: a whole mip copied into both the image and its CPU backing. Called only
    /// after recording a plain image copy.
    fn tex_mirror_mip(&mut self, c: &CopyT2T, s: *mut Img, d: *mut Img) -> bool;
    /// `vka_img_written`.
    fn img_written(&mut self, im: *mut Img);
    /// `vka_img_written_rect`: the copied destination rectangle, so BC alias sync copies only the
    /// updated region.
    fn img_written_rect(&mut self, im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32);
    /// `g_stat_ops++`.
    fn count_op(&mut self);
}

/// `copy_t2t`: one texture-to-texture copy. `pl` and `sc` are the depth copy's pipelines and the
/// scratch images' cache, kept between copies.
pub fn record(s: &mut dyn T2T, cb: VkCommandBuffer, c: &CopyT2T, pl: &mut Pipelines, sc: &mut sconv::Cache) {
    if c.src.is_null() || c.dst.is_null() {
        return;
    }
    let si = s.tex_get_src(c.src, cb);
    let di = s.tex_get(c.dst, cb);
    if si.is_null() || di.is_null() {
        return;
    }
    s.tex_own(di, cb);
    // The copy goes by the formats of the two textures the game named, not by their images'.
    let mut tsf = unsafe { (*si).f };
    let mut tdf = unsafe { (*di).f };
    // SAFETY: the caller holds both textures for the length of the submission.
    if unsafe { (*c.src).d.format } != unsafe { (*si).d.format } {
        if let Some(tq) = s.fmt_of(unsafe { (*c.src).d.format }) {
            if tq.bpb == tsf.bpb && tq.bw == tsf.bw && tq.bh == tsf.bh {
                tsf = tq;
            }
        }
    }
    // SAFETY: as above.
    if unsafe { (*c.dst).d.format } != unsafe { (*di).d.format } {
        if let Some(tq) = s.fmt_of(unsafe { (*c.dst).d.format }) {
            if tq.bpb == tdf.bpb && tq.bw == tdf.bw && tq.bh == tdf.bh {
                tdf = tq;
            }
        }
    }
    let fs = tsf.vk != unsafe { (*si).f.vk };
    let fd = tdf.vk != unsafe { (*di).f.vk };
    let mut sl = if c.has_sv != 0 && c.sv.set_levels() { c.sv.base_level as u32 } else { 0 };
    let mut dl = if c.has_dv != 0 && c.dv.set_levels() { c.dv.base_level as u32 } else { 0 };
    let sz0 = if c.has_sv != 0 && c.sv.set_layers() { c.sv.min_layer as u32 } else { 0 };
    let dz0 = if c.has_dv != 0 && c.dv.set_layers() { c.dv.min_layer as u32 } else { 0 };
    if !img_lv(unsafe { &*si }, &mut sl) || !img_lv(unsafe { &*di }, &mut dl) {
        return;
    }
    let mut f = Facts {
        sa0: unsafe { (*si).aspect } & (if unsafe { (*si).f.kind } >= 3 { VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT }),
        da: unsafe { (*di).aspect },
        sa: 0,
        sl,
        dl,
        sz0,
        dz0,
        s3: unsafe { (*si).depth } > 1,
        d3: unsafe { (*di).depth } > 1,
        nz: if c.sr.depth > 0 { c.sr.depth } else { 1 },
        s_layers: unsafe { (*si).layers },
        d_layers: unsafe { (*di).layers },
        s_depth: unsafe { (*si).depth },
        d_depth: unsafe { (*di).depth },
        tsf,
        tdf,
        d_vk: unsafe { (*di).f.vk },
        fs,
        fd,
        flags: c.flags,
        s_samples: unsafe { (*si).samples },
        d_samples: unsafe { (*di).samples },
        sr: c.sr,
        dr: c.dr,
        sw: 0,
        sh: 0,
        dw: 0,
        dh: 0,
        blit_dst: false,
    };
    f.sa = f.sa0 & f.da;
    let (sw, sh) = level_size(unsafe { &*si }, sl);
    let (dw, dh) = level_size(unsafe { &*di }, dl);
    f.sw = sw;
    f.sh = sh;
    f.dw = dw;
    f.dh = dh;
    // BLIT_DST is asked of the format the blit will write, and only for a copy that may be a blit.
    let refused = matches!(way(&f), Way::Nothing(No::ColorVsDepth | No::Layers));
    f.blit_dst = !refused && !f.resolves() && !f.plain() && s.format_properties(f.blit_format()).optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_DST_BIT != 0;
    let (ss, ds) = f.sub();
    let done = match way(&f) {
        Way::Resolve | Way::DepthResolve => resolve(s, cb, si, di, &ss, &ds, &f, pl),
        Way::Plain => plain(s, cb, si, di, c, &ss, &ds, &f),
        Way::DepthDraw => {
            let mut x0 = c.sr.xoffset;
            let mut x1 = x0.wrapping_add(c.sr.width);
            let mut y0 = c.sr.yoffset;
            let mut y1 = y0.wrapping_add(c.sr.height);
            if c.flags & MIRROR_X != 0 {
                std::mem::swap(&mut x0, &mut x1);
            }
            if c.flags & MIRROR_Y != 0 {
                std::mem::swap(&mut y0, &mut y1);
            }
            if !depth_draw(s, cb, pl, si, di, ss, ds, x0, y0, x1, y1, dest_rect(c)) {
                return;
            }
            s.img_written(di);
            s.count_op();
            s.barrier(cb);
            return;
        }
        Way::Blit | Way::Converted { .. } => blit(s, cb, si, di, c, &ss, &ds, &f, sc),
        Way::Nothing(no) => {
            say(no, c, di, &f);
            return;
        }
    };
    if done {
        return;
    }
    // Pass the copied destination rectangle so BC alias sync copies only the updated region.
    if !f.d3 && c.dr.xoffset >= 0 && c.dr.yoffset >= 0 && c.dr.width > 0 && c.dr.height > 0 {
        s.img_written_rect(di, ds.mipLevel, ds.baseArrayLayer, ds.layerCount, c.dr.xoffset as u32, c.dr.yoffset as u32, c.dr.width as u32, c.dr.height as u32);
    } else {
        s.img_written(di);
    }
    s.count_op();
    s.barrier(cb);
}

/// The destination rectangle of a drawn depth copy.
fn dest_rect(c: &CopyT2T) -> VkRect2D {
    VkRect2D { offset: VkOffset2D { x: c.dr.xoffset, y: c.dr.yoffset }, extent: VkExtent2D { width: c.dr.width as u32, height: c.dr.height as u32 } }
}

/// The C's line for each refusal.
fn say(no: No, c: &CopyT2T, di: *mut Img, f: &Facts) {
    match no {
        No::ColorVsDepth => crate::vred_once!(
            "texture copy between a color and a depth texture (formats {:#x} → {:#x})",
            unsafe { (*c.src).d.format },
            unsafe { (*c.dst).d.format }
        ),
        No::Layers => crate::vred_once!("texture copy layers out of range"),
        No::ResolveNoRegion => crate::vred_once!("multisample resolve with no region inside both textures: not done"),
        No::StencilOnly => crate::vred_once!("stencil-only resolve is not on Vulkan yet"),
        No::PlainNoRegion => crate::vred_once!("texture copy with no region inside both textures: not done"),
        No::PlainNoDepth => crate::vred_once!("texture copy with no depth region inside both textures: not done"),
        No::NeedsDraw => crate::vred_once!(
            "texture copy {:#x} → {:#x} needs a draw (integer, compressed, multisampled, stencil, or into a format that is no blit destination, VkFormat {})",
            unsafe { (*c.src).d.format },
            unsafe { (*c.dst).d.format },
            f.blit_format()
        ),
        No::NoBlitDst => crate::vred_once!(
            "texture copy {:#x} → {:#x}: no scratch image for the conversion, and the destination's image (VkFormat {}) is no blit destination: not done",
            unsafe { (*c.src).d.format },
            unsafe { (*c.dst).d.format },
            unsafe { (*di).f.vk }
        ),
    }
}

/// A multisample resolve: `vkCmdResolveImage`, or a drawn depth resolve. `true` = finished.
fn resolve(s: &mut dyn T2T, cb: VkCommandBuffer, si: *mut Img, di: *mut Img, ss: &VkImageSubresourceLayers, ds: &VkImageSubresourceLayers, f: &Facts, pl: &mut Pipelines) -> bool {
    let (rw, rh) = match f.resolve_region() {
        Some(x) => x,
        None => return true,
    };
    if rw != f.sr.width as i64 || rh != f.sr.height as i64 {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.swap(1, Relaxed) == 0 {
            crate::vlog!(
                "multisample resolve of {}x{} (serial {}, {} samples) into {}x{} (serial {}): the {}x{} both have",
                f.sr.width,
                f.sr.height,
                unsafe { (*si).serial },
                f.s_samples,
                f.dr.width,
                f.dr.height,
                unsafe { (*di).serial },
                rw,
                rh
            );
        }
    }
    let r = VkImageResolve {
        srcSubresource: *ss,
        srcOffset: VkOffset3D { x: f.sr.xoffset, y: f.sr.yoffset, z: 0 },
        dstSubresource: *ds,
        dstOffset: VkOffset3D { x: f.dr.xoffset, y: f.dr.yoffset, z: 0 },
        extent: VkExtent3D { width: rw as u32, height: rh as u32, depth: 1 },
    };
    if f.sa == VK_IMAGE_ASPECT_COLOR_BIT {
        s.cmd_resolve_image(cb, unsafe { (*si).img }, unsafe { (*di).img }, &r);
        false
    } else {
        !depth_draw(
            s,
            cb,
            pl,
            si,
            di,
            *ss,
            *ds,
            f.sr.xoffset,
            f.sr.yoffset,
            f.sr.xoffset.wrapping_add(rw as c_int),
            f.sr.yoffset.wrapping_add(rh as c_int),
            VkRect2D { offset: VkOffset2D { x: f.dr.xoffset, y: f.dr.yoffset }, extent: VkExtent2D { width: rw as u32, height: rh as u32 } },
        )
    }
}

/// A plain copy between equal formats. `true` = finished (the mirror took it).
fn plain(s: &mut dyn T2T, cb: VkCommandBuffer, si: *mut Img, di: *mut Img, c: &CopyT2T, ss: &VkImageSubresourceLayers, ds: &VkImageSubresourceLayers, f: &Facts) -> bool {
    if f.tsf.vk != f.tdf.vk {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.swap(1, Relaxed) == 0 {
            crate::vlog!(
                "texture copy between formats of one size, {:#x} → {:#x} (Vulkan {} → {}): copied as bits, not converted",
                unsafe { (*c.src).d.format },
                unsafe { (*c.dst).d.format },
                unsafe { (*si).f.vk },
                unsafe { (*di).f.vk }
            );
        }
    }
    let (rw, rh) = match f.plain_region() {
        Some(x) => x,
        None => {
            crate::vred_once!("texture copy with no region inside both textures: not done");
            return true;
        }
    };
    let sd = if f.s3 {
        if f.s_depth >> ss.mipLevel != 0 { f.s_depth >> ss.mipLevel } else { 1 }
    } else {
        1
    };
    let dd = if f.d3 {
        if f.d_depth >> ds.mipLevel != 0 { f.d_depth >> ds.mipLevel } else { 1 }
    } else {
        1
    };
    let rz = match f.plain_depth_at(sd, dd) {
        Some(x) => x,
        None => {
            crate::vred_once!("texture copy with no depth region inside both textures: not done");
            return true;
        }
    };
    if rw != f.sr.width as u32 || rh != f.sr.height as u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.swap(1, Relaxed) == 0 {
            crate::vlog!(
                "texture copy {}x{} clamped to {}x{} (src serial {} {}x{}, dst serial {} {}x{})",
                f.sr.width,
                f.sr.height,
                rw,
                rh,
                unsafe { (*si).serial },
                f.sw,
                f.sh,
                unsafe { (*di).serial },
                f.dw,
                f.dh
            );
        }
    }
    let r = VkImageCopy {
        srcSubresource: *ss,
        srcOffset: VkOffset3D { x: f.sr.xoffset, y: f.sr.yoffset, z: if f.s3 { f.sr.zoffset } else { 0 } },
        dstSubresource: *ds,
        dstOffset: VkOffset3D { x: f.dr.xoffset, y: f.dr.yoffset, z: if f.d3 { f.dr.zoffset } else { 0 } },
        extent: VkExtent3D { width: rw, height: rh, depth: rz as u32 },
    };
    s.cmd_copy_image(cb, unsafe { (*si).img }, unsafe { (*di).img }, &r);
    // A copy mirrored into storage is not a GPU-only write to the destination.
    let mut c_cl = *c;
    c_cl.sr.width = rw as c_int;
    c_cl.dr.width = rw as c_int;
    c_cl.sr.height = rh as c_int;
    c_cl.dr.height = rh as c_int;
    if s.tex_mirror_mip(&c_cl, si, di) {
        s.count_op();
        s.barrier(cb);
        true
    } else {
        false
    }
}

/// A scaled, mirrored or format-changing copy: a blit, a drawn depth copy, or one through scratch
/// images. `true` = finished without a command of its own.
fn blit(s: &mut dyn T2T, cb: VkCommandBuffer, si: *mut Img, di: *mut Img, c: &CopyT2T, ss: &VkImageSubresourceLayers, ds: &VkImageSubresourceLayers, f: &Facts, sc: &mut sconv::Cache) -> bool {
    let bdf = f.blit_format();
    let mut x0 = c.sr.xoffset;
    let mut x1 = x0.wrapping_add(c.sr.width);
    let mut y0 = c.sr.yoffset;
    let mut y1 = y0.wrapping_add(c.sr.height);
    if c.flags & MIRROR_X != 0 {
        std::mem::swap(&mut x0, &mut x1);
    }
    if c.flags & MIRROR_Y != 0 {
        std::mem::swap(&mut y0, &mut y1);
    }
    let r = VkImageBlit {
        srcSubresource: *ss,
        srcOffsets: [VkOffset3D { x: x0, y: y0, z: 0 }, VkOffset3D { x: x1, y: y1, z: 1 }],
        dstSubresource: *ds,
        dstOffsets: [
            VkOffset3D { x: c.dr.xoffset, y: c.dr.yoffset, z: 0 },
            VkOffset3D { x: c.dr.xoffset.wrapping_add(c.dr.width), y: c.dr.yoffset.wrapping_add(c.dr.height), z: 1 },
        ],
    };
    let fp = s.format_properties(f.tsf.vk);
    let fl = if c.flags & LINEAR_FILTER != 0 && f.sa == VK_IMAGE_ASPECT_COLOR_BIT && fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0 {
        VK_FILTER_LINEAR
    } else {
        VK_FILTER_NEAREST
    };
    // A converting copy with a side whose image has another format than its texture: that side goes
    // through a scratch image of the texture's format, its bytes copied raw in and out.
    if f.fs || f.fd {
        static NOTE: AtomicI32 = AtomicI32::new(0);
        let ts = VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
        let mut ok = f.sa == VK_IMAGE_ASPECT_COLOR_BIT && !f.s3 && !f.d3 && f.nz == 1;
        let us = f.fs || (f.tsf.srgb != f.tdf.srgb && f.tsf.srgb != 0);
        let ud = f.fd || (f.tsf.srgb != f.tdf.srgb && f.tdf.srgb != 0);
        let mut t1 = VkImage::NULL;
        let mut t2 = VkImage::NULL;
        if ok && us {
            t1 = sconv::image(s, cb, sc, if f.tsf.srgb != 0 { f.tsf.view } else { f.tsf.vk }, f.sr.width as u32, f.sr.height as u32);
            ok = !t1.is_null();
        }
        if ok && ud {
            t2 = sconv::image_not(s, cb, sc, if f.tdf.srgb != 0 { f.tdf.view } else { f.tdf.vk }, f.dr.width as u32, f.dr.height as u32, t1);
            ok = !t2.is_null();
        }
        if NOTE.swap(1, Relaxed) == 0 {
            crate::vlog!(
                "texture copy {:#x} → {:#x} between textures whose images have other formats (Vulkan {} in a {} image → {} in a {} image): {}",
                unsafe { (*c.src).d.format },
                unsafe { (*c.dst).d.format },
                f.tsf.vk,
                unsafe { (*si).f.vk },
                f.tdf.vk,
                unsafe { (*di).f.vk },
                if ok { "converted through scratch images of the textures' formats" } else { "no scratch image for it: blitted between the images as they are" }
            );
        }
        if ok {
            let mut src = unsafe { (*si).img };
            let mut sx = *ss;
            let mut bx0 = x0;
            let mut bx1 = x1;
            let mut by0 = y0;
            let mut by1 = y1;
            if us {
                let cp = VkImageCopy {
                    srcSubresource: *ss,
                    srcOffset: VkOffset3D { x: f.sr.xoffset, y: f.sr.yoffset, z: 0 },
                    dstSubresource: ts,
                    dstOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    extent: VkExtent3D { width: f.sr.width as u32, height: f.sr.height as u32, depth: 1 },
                };
                s.cmd_copy_image(cb, unsafe { (*si).img }, t1, &cp);
                s.barrier(cb);
                src = t1;
                sx = ts;
                bx0 -= f.sr.xoffset;
                bx1 -= f.sr.xoffset;
                by0 -= f.sr.yoffset;
                by1 -= f.sr.yoffset;
            }
            if ud {
                let b = VkImageBlit {
                    srcSubresource: sx,
                    srcOffsets: [VkOffset3D { x: bx0, y: by0, z: 0 }, VkOffset3D { x: bx1, y: by1, z: 1 }],
                    dstSubresource: ts,
                    dstOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: c.dr.width, y: c.dr.height, z: 1 }],
                };
                s.cmd_blit_image(cb, src, t2, &b, fl);
                s.barrier(cb);
                let cp = VkImageCopy {
                    srcSubresource: ts,
                    srcOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    dstSubresource: *ds,
                    dstOffset: VkOffset3D { x: c.dr.xoffset, y: c.dr.yoffset, z: 0 },
                    extent: VkExtent3D { width: c.dr.width as u32, height: c.dr.height as u32, depth: 1 },
                };
                s.cmd_copy_image(cb, t2, unsafe { (*di).img }, &cp);
            } else {
                let b = VkImageBlit {
                    srcSubresource: sx,
                    srcOffsets: [VkOffset3D { x: bx0, y: by0, z: 0 }, VkOffset3D { x: bx1, y: by1, z: 1 }],
                    dstSubresource: *ds,
                    dstOffsets: [
                        VkOffset3D { x: c.dr.xoffset, y: c.dr.yoffset, z: 0 },
                        VkOffset3D { x: c.dr.xoffset.wrapping_add(c.dr.width), y: c.dr.yoffset.wrapping_add(c.dr.height), z: 1 },
                    ],
                };
                s.cmd_blit_image(cb, src, unsafe { (*di).img }, &b, fl);
            }
            return false;
        }
    }
    // One side sRGB, the other linear: an sRGB image holds its UNORM twin, so a blit between the
    // VkImages neither encodes on the write nor decodes on the read. It goes through a scratch image of
    // the real sRGB format instead.
    if unsafe { (*si).f.srgb } != unsafe { (*di).f.srgb } && f.sa == VK_IMAGE_ASPECT_COLOR_BIT && !f.s3 && !f.d3 && f.nz == 1 {
        let ts = VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
        if unsafe { (*di).f.srgb } != 0 {
            let t = sconv::image(s, cb, sc, unsafe { (*di).f.view }, f.dr.width as u32, f.dr.height as u32);
            if !t.is_null() {
                let b = VkImageBlit {
                    srcSubresource: *ss,
                    srcOffsets: [VkOffset3D { x: x0, y: y0, z: 0 }, VkOffset3D { x: x1, y: y1, z: 1 }],
                    dstSubresource: ts,
                    dstOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: c.dr.width, y: c.dr.height, z: 1 }],
                };
                s.cmd_blit_image(cb, unsafe { (*si).img }, t, &b, fl);
                s.barrier(cb);
                let cp = VkImageCopy {
                    srcSubresource: ts,
                    srcOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    dstSubresource: *ds,
                    dstOffset: VkOffset3D { x: c.dr.xoffset, y: c.dr.yoffset, z: 0 },
                    extent: VkExtent3D { width: c.dr.width as u32, height: c.dr.height as u32, depth: 1 },
                };
                s.cmd_copy_image(cb, t, unsafe { (*di).img }, &cp);
                return false;
            }
        } else {
            let t = sconv::image(s, cb, sc, unsafe { (*si).f.view }, f.sr.width as u32, f.sr.height as u32);
            if !t.is_null() {
                let cp = VkImageCopy {
                    srcSubresource: *ss,
                    srcOffset: VkOffset3D { x: f.sr.xoffset, y: f.sr.yoffset, z: 0 },
                    dstSubresource: ts,
                    dstOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    extent: VkExtent3D { width: f.sr.width as u32, height: f.sr.height as u32, depth: 1 },
                };
                s.cmd_copy_image(cb, unsafe { (*si).img }, t, &cp);
                s.barrier(cb);
                // The mirrored source rectangle, moved to the scratch's origin.
                let b = VkImageBlit {
                    srcSubresource: ts,
                    srcOffsets: [
                        VkOffset3D { x: x0.wrapping_sub(f.sr.xoffset), y: y0.wrapping_sub(f.sr.yoffset), z: 0 },
                        VkOffset3D { x: x1.wrapping_sub(f.sr.xoffset), y: y1.wrapping_sub(f.sr.yoffset), z: 1 },
                    ],
                    dstSubresource: *ds,
                    dstOffsets: [
                        VkOffset3D { x: c.dr.xoffset, y: c.dr.yoffset, z: 0 },
                        VkOffset3D { x: c.dr.xoffset.wrapping_add(c.dr.width), y: c.dr.yoffset.wrapping_add(c.dr.height), z: 1 },
                    ],
                };
                s.cmd_blit_image(cb, t, unsafe { (*di).img }, &b, fl);
                return false;
            }
        }
    }
    // The blit goes into the destination's image after all: BLIT_DST was asked of the scratch image's
    // format above, so it is asked of the image's here.
    if bdf != unsafe { (*di).f.vk } {
        let ip = s.format_properties(unsafe { (*di).f.vk });
        if ip.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_DST_BIT == 0 {
            say(No::NoBlitDst, c, di, f);
            return true;
        }
    }
    s.cmd_blit_image(cb, unsafe { (*si).img }, unsafe { (*di).img }, &r, fl);
    false
}

#[cfg(test)]
mod tests {
    use super::super::copy_depth::DepthCopy;
    use super::super::scratch_images::Sconv;
    use super::*;
    use crate::gfx::nvn::obj::View;
    use crate::gfx::vka::Img;

    const CB: VkCommandBuffer = VkCommandBuffer(1);
    const RGBA: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;

    fn fmt(vk: VkFormat, kind: u8, srgb: u8) -> Fmt {
        Fmt { vk, view: vk, kind, srgb, bpb: 4, bw: 1, bh: 1 }
    }

    fn image(serial: u64, f: Fmt, aspect: VkImageAspectFlags, depth: u32, samples: u32, usage: VkImageUsageFlags) -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        unsafe {
            (*im).serial = serial;
            (*im).f = f;
            (*im).aspect = aspect;
            (*im).depth = depth;
            (*im).samples = samples;
            (*im).usage = usage;
            (*im).w = 64;
            (*im).h = 64;
            (*im).levels = 1;
            (*im).layers = 8;
            (*im).img = VkImage(serial);
            (*im).d.format = 1;
        }
        im
    }

    fn tex(format: c_int) -> *const Tex {
        let mut t = Box::new(Tex::new());
        t.d.format = format;
        Box::into_raw(t)
    }

    /// The NVN format a texture names.
    fn set_fmt(t: *const Tex, format: c_int) {
        let t = t as *mut Tex;
        // SAFETY: the caller holds the texture.
        unsafe {
            (*t).d.format = format;
        }
    }

    fn rec(sr: CopyRegion, dr: CopyRegion, flags: c_int) -> CopyT2T {
        CopyT2T { src: std::ptr::null(), dst: std::ptr::null(), sv: View::new(), dv: View::new(), has_sv: 0, has_dv: 0, sr, dr, flags }
    }

    fn reg(x: i32, y: i32, z: i32, w: i32, h: i32, d: i32) -> CopyRegion {
        CopyRegion { xoffset: x, yoffset: y, zoffset: z, width: w, height: h, depth: d }
    }

    fn facts(sa: VkImageAspectFlags, tsf: Fmt, tdf: Fmt) -> Facts {
        Facts {
            sa0: sa,
            da: sa,
            sa,
            sl: 0,
            dl: 0,
            sz0: 0,
            dz0: 0,
            s3: false,
            d3: false,
            nz: 1,
            s_layers: 8,
            d_layers: 8,
            s_depth: 1,
            d_depth: 1,
            tsf,
            tdf,
            d_vk: tdf.vk,
            fs: false,
            fd: false,
            flags: 0,
            s_samples: 1,
            d_samples: 1,
            sr: reg(0, 0, 0, 32, 32, 0),
            dr: reg(0, 0, 0, 32, 32, 0),
            sw: 64,
            sh: 64,
            dw: 64,
            dh: 64,
            blit_dst: true,
        }
    }

    #[test]
    fn t2t_path_picks_the_way_from_the_kinds_and_the_features() {
        assert_eq!(t2t_path(true, 0, 3, false, false, false), path::COPY);
        // depth-stencil into depth is drawn, whatever the blit can do
        assert_eq!(t2t_path(false, 5, 3, false, false, true), path::DEPTH_DRAW);
        assert_eq!(t2t_path(false, 5, 3, true, false, true), path::NONE);
        assert_eq!(t2t_path(false, 5, 3, false, true, true), path::NONE);
        // integer and compressed and multisampled are none
        assert_eq!(t2t_path(false, 1, 1, false, false, true), path::NONE);
        assert_eq!(t2t_path(false, 0, 0, true, false, true), path::NONE);
        assert_eq!(t2t_path(false, 0, 0, false, true, true), path::NONE);
        // without BLIT_DST a depth destination is drawn and a colour one is not
        assert_eq!(t2t_path(false, 3, 3, false, false, false), path::DEPTH_DRAW);
        assert_eq!(t2t_path(false, 0, 0, false, false, false), path::NONE);
        assert_eq!(t2t_path(false, 0, 0, false, false, true), path::BLIT);
    }

    #[test]
    fn a_plain_copy_is_clamped_to_both_levels() {
        assert_eq!(clamp_extent(0, 0, 0, 0, 32, 32, 64, 64, 64, 64), Some((32, 32)));
        // the smaller of the two levels wins
        assert_eq!(clamp_extent(0, 0, 0, 0, 96, 96, 64, 64, 48, 48), Some((48, 48)));
        // an offset near the end of a level leaves what is left of it
        assert_eq!(clamp_extent(60, 0, 0, 0, 32, 32, 64, 64, 64, 64), Some((4, 32)));
        assert_eq!(clamp_extent(64, 0, 0, 0, 32, 32, 64, 64, 64, 64), None);
        assert_eq!(clamp_extent(-1, 0, 0, 0, 32, 32, 64, 64, 64, 64), None);
        assert_eq!(clamp_extent(0, 0, 0, 0, 0, 32, 64, 64, 64, 64), None);
    }

    #[test]
    fn the_way_is_chosen_from_the_record_and_the_formats() {
        let a = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        assert_eq!(way(&a), Way::Plain);
        // a different size is a blit
        let mut b = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        b.dr = reg(0, 0, 0, 16, 16, 0);
        assert_eq!(way(&b), Way::Blit);
        // a mirror is a blit too
        let mut c = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        c.flags = MIRROR_X;
        assert_eq!(way(&c), Way::Blit);
        // integer of one size to another is none: a blit cannot convert between them
        let mut d = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 1, 0), fmt(RGBA, 1, 0));
        d.dr = reg(0, 0, 0, 16, 16, 0);
        assert_eq!(way(&d), Way::Nothing(No::NeedsDraw));
        // depth to depth of one size to another is a blit
        let mut g = facts(VK_IMAGE_ASPECT_DEPTH_BIT, fmt(126, 3, 0), fmt(126, 3, 0));
        g.dr = reg(0, 0, 0, 16, 16, 0);
        assert_eq!(way(&g), Way::Blit);
        // depth-stencil into depth of one size to another is drawn
        let mut h = facts(VK_IMAGE_ASPECT_DEPTH_BIT, fmt(127, 5, 0), fmt(126, 3, 0));
        h.dr = reg(0, 0, 0, 16, 16, 0);
        assert_eq!(way(&h), Way::DepthDraw);
        // a side whose image has another format converts through scratch
        let mut e = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 1));
        e.fs = true;
        // an sRGB destination converts too, whatever its image
        assert_eq!(way(&e), Way::Converted { us: true, ud: true });
        e.fd = true;
        assert_eq!(way(&e), Way::Converted { us: true, ud: true });
        // one side sRGB and the other linear is not a converting way of its own: the recorder's last
        // block takes a scratch image of the image's own format then
        let mut f = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 1), fmt(RGBA, 0, 0));
        assert_eq!(way(&f), Way::Blit);
    }

    #[test]
    fn each_refusal_is_the_c_s_own() {
        // a colour texture and a depth one
        let mut a = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        a.da = VK_IMAGE_ASPECT_DEPTH_BIT;
        a.sa = 0;
        assert_eq!(way(&a), Way::Nothing(No::ColorVsDepth));
        // a layer range past the image's
        let mut b = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        b.nz = 9;
        assert_eq!(way(&b), Way::Nothing(No::Layers));
        // a resolve with no region inside both textures
        let mut c = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        c.flags = DM_COPY_RESOLVE;
        c.s_samples = 4;
        c.sr = reg(64, 0, 0, 32, 32, 0);
        assert_eq!(way(&c), Way::Nothing(No::ResolveNoRegion));
        // a stencil-only resolve
        let mut d = facts(VK_IMAGE_ASPECT_STENCIL_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        d.flags = DM_COPY_RESOLVE;
        d.s_samples = 4;
        assert_eq!(way(&d), Way::Nothing(No::StencilOnly));
        // a plain copy with no region
        let mut e = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        e.sr = reg(64, 0, 0, 32, 32, 0);
        assert_eq!(way(&e), Way::Nothing(No::PlainNoRegion));
        // a plain copy with no depth region
        let mut f = facts(VK_IMAGE_ASPECT_DEPTH_BIT, fmt(126, 3, 0), fmt(126, 3, 0));
        f.s3 = true;
        f.nz = 4;
        f.sr = reg(0, 0, 3, 32, 32, 4);
        assert_eq!(way(&f), Way::Nothing(No::PlainNoDepth));
        // and a resolve of a colour target is the resolve itself
        let mut g = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        g.flags = DM_COPY_RESOLVE;
        g.s_samples = 4;
        assert_eq!(way(&g), Way::Resolve);
        // a depth one is drawn
        let mut h = facts(VK_IMAGE_ASPECT_DEPTH_BIT, fmt(126, 3, 0), fmt(126, 3, 0));
        h.flags = DM_COPY_RESOLVE;
        h.s_samples = 4;
        assert_eq!(way(&h), Way::DepthResolve);
    }

    #[test]
    fn the_blit_format_is_the_destination_texture_s_when_a_side_converts() {
        let mut a = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        assert_eq!(a.blit_format(), RGBA);
        a.fd = true;
        assert_eq!(a.blit_format(), RGBA);
        // an sRGB destination writes its view format
        let mut b = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 1));
        assert_eq!(b.blit_format(), RGBA);
        // a 3D or a multisampled copy never does
        let mut c = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 1));
        c.s3 = true;
        assert_eq!(c.blit_format(), RGBA);
    }

    /// A pretend host: every call is written down.
    struct Rec {
        calls: Vec<String>,
        si: *mut Img,
        di: *mut Img,
        st: *const Tex,
        dt: *const Tex,
        blit_dst: bool,
        mirror: bool,
        next: u64,
        fmt_of: Option<Fmt>,
    }

    impl Rec {
        fn new() -> Rec {
            let si = image(1, fmt(RGBA, 0, 0), VK_IMAGE_ASPECT_COLOR_BIT, 1, 1, VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT);
            let di = image(2, fmt(RGBA, 0, 0), VK_IMAGE_ASPECT_COLOR_BIT, 1, 1, VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT);
            Rec { calls: Vec::new(), si, di, st: tex(1), dt: tex(1), blit_dst: true, mirror: false, next: 70, fmt_of: None }
        }

        fn has(&self, s: &str) -> bool {
            self.calls.iter().any(|c| c == s)
        }
    }

    impl Drop for Rec {
        fn drop(&mut self) {
            unsafe {
                drop(Box::from_raw(self.si));
                drop(Box::from_raw(self.di));
                drop(Box::from_raw(self.st as *mut Tex));
                drop(Box::from_raw(self.dt as *mut Tex));
            }
        }
    }

    impl Sconv for Rec {
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn create_image(&mut self, _ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            self.next += 1;
            *out = VkImage(self.next);
            VK_SUCCESS
        }
        fn image_memory_requirements(&mut self, _img: VkImage, out: &mut VkMemoryRequirements) {
            out.size = 1024;
        }
        fn mem_type(&mut self, _b: u32, _w: VkMemoryPropertyFlags, _a: VkMemoryPropertyFlags) -> u32 {
            1
        }
        fn allocate_memory(&mut self, _ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            *out = VkDeviceMemory(2);
            VK_SUCCESS
        }
        fn bind_image_memory(&mut self, _i: VkImage, _m: VkDeviceMemory, _o: VkDeviceSize) -> VkResult {
            VK_SUCCESS
        }
        fn destroy_image(&mut self, _i: VkImage) {}
        fn free_memory(&mut self, _m: VkDeviceMemory) {}
        fn img_barrier(&mut self, _cb: VkCommandBuffer, _i: VkImage, _a: VkImageAspectFlags, _f: VkImageLayout, _t: VkImageLayout) {}
    }

    impl DepthCopy for Rec {
        fn push_desc(&self) -> c_int {
            1
        }
        fn create_descriptor_set_layout(&mut self, _ci: &VkDescriptorSetLayoutCreateInfo, o: &mut VkDescriptorSetLayout) -> VkResult {
            *o = VkDescriptorSetLayout(1);
            VK_SUCCESS
        }
        fn create_pipeline_layout(&mut self, _li: &VkPipelineLayoutCreateInfo, o: &mut VkPipelineLayout) -> VkResult {
            *o = VkPipelineLayout(2);
            VK_SUCCESS
        }
        fn create_shader_module(&mut self, _mv: &VkShaderModuleCreateInfo, o: &mut VkShaderModule) -> VkResult {
            *o = VkShaderModule(3);
            VK_SUCCESS
        }
        fn create_sampler(&mut self, _si: &VkSamplerCreateInfo, o: &mut VkSampler) -> VkResult {
            *o = VkSampler(4);
            VK_SUCCESS
        }
        fn create_graphics_pipelines(&mut self, _gi: &VkGraphicsPipelineCreateInfo, o: &mut VkPipeline) -> VkResult {
            *o = VkPipeline(5);
            VK_SUCCESS
        }
        fn view(&mut self, _im: *mut Img, _f: VkFormat, _t: VkImageViewType, _a: VkImageAspectFlags, l: u32, _n: u32, la: u32, _nl: u32) -> Option<VkImageView> {
            self.calls.push(format!("view {} {}", l, la));
            Some(VkImageView(6))
        }
        fn barrier(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("barrier".into());
        }
        fn dyn_invalidate(&mut self) {
            self.calls.push("dyn_invalidate".into());
        }
        fn cmd_begin_rendering(&mut self, _cb: VkCommandBuffer, _ri: &VkRenderingInfo) {
            self.calls.push("begin".into());
        }
        fn cmd_bind_pipeline(&mut self, _cb: VkCommandBuffer, _p: VkPipeline) {
            self.calls.push("bind".into());
        }
        fn cmd_push_descriptor_set(&mut self, _cb: VkCommandBuffer, _l: VkPipelineLayout, _w: &VkWriteDescriptorSet) {
            self.calls.push("push_desc".into());
        }
        fn cmd_push_constants(&mut self, _cb: VkCommandBuffer, _l: VkPipelineLayout, _s: VkShaderStageFlags, _d: *const u8, _n: u32) {
            self.calls.push("push_const".into());
        }
        fn cmd_set_viewport(&mut self, _cb: VkCommandBuffer, _v: &VkViewport) {
            self.calls.push("viewport".into());
        }
        fn cmd_set_scissor(&mut self, _cb: VkCommandBuffer, _r: &VkRect2D) {
            self.calls.push("scissor".into());
        }
        fn cmd_draw(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("draw".into());
        }
        fn cmd_end_rendering(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("end".into());
        }
    }

    impl T2T for Rec {
        fn fmt_of(&mut self, _n: c_int) -> Option<Fmt> {
            self.fmt_of
        }
        fn tex_get_src(&mut self, _t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.calls.push("tex_get_src".into());
            self.si
        }
        fn tex_get(&mut self, _t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.calls.push("tex_get".into());
            self.di
        }
        fn tex_own(&mut self, _im: *mut Img, _cb: VkCommandBuffer) {
            self.calls.push("tex_own".into());
        }
        fn format_properties(&mut self, f: VkFormat) -> VkFormatProperties {
            self.calls.push(format!("props {}", f));
            VkFormatProperties { optimalTilingFeatures: if self.blit_dst { VK_FORMAT_FEATURE_BLIT_DST_BIT } else { 0 }, ..Default::default() }
        }
        fn cmd_resolve_image(&mut self, _cb: VkCommandBuffer, s: VkImage, d: VkImage, _r: &VkImageResolve) {
            self.calls.push(format!("resolve {} -> {}", s.0, d.0));
        }
        fn cmd_copy_image(&mut self, _cb: VkCommandBuffer, s: VkImage, d: VkImage, r: &VkImageCopy) {
            self.calls.push(format!(
                "copy {} -> {} {} {}->{} {}x{}x{}",
                s.0,
                d.0,
                r.srcSubresource.baseArrayLayer,
                r.srcOffset.x,
                r.dstOffset.x,
                r.extent.width,
                r.extent.height,
                r.extent.depth
            ));
        }
        fn cmd_blit_image(&mut self, _cb: VkCommandBuffer, s: VkImage, d: VkImage, r: &VkImageBlit, f: VkFilter) {
            self.calls.push(format!(
                "blit {} -> {} {} {}->{} {}x{} {}",
                s.0,
                d.0,
                r.srcOffsets[0].x,
                r.dstOffsets[0].x,
                r.dstOffsets[1].x,
                r.dstOffsets[1].x - r.dstOffsets[0].x,
                r.dstOffsets[1].y - r.dstOffsets[0].y,
                f
            ));
        }
        fn tex_mirror_mip(&mut self, _c: &CopyT2T, _s: *mut Img, _d: *mut Img) -> bool {
            self.calls.push("mirror".into());
            self.mirror
        }
        fn img_written(&mut self, _im: *mut Img) {
            self.calls.push("img_written".into());
        }
        fn img_written_rect(&mut self, _im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
            self.calls.push(format!("written_rect {} {} {} {} {} {} {}", lv, l0, nl, x, y, w, h));
        }
        fn count_op(&mut self) {
            self.calls.push("count_op".into());
        }
    }

    fn run(r: &mut Rec, c: &mut CopyT2T) {
        let mut pl = Pipelines::default();
        let mut sc = super::super::scratch_images::Cache::new();
        c.src = r.st;
        c.dst = r.dt;
        record(r, CB, c, &mut pl, &mut sc);
    }

    #[test]
    fn a_plain_copy_is_one_vkcmdcopyimage_and_a_written_rectangle() {
        let mut r = Rec::new();
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(4, 8, 0, 32, 32, 0), 0);
        run(&mut r, &mut c);
        assert_eq!(
            r.calls,
            vec![
                "tex_get_src",
                "tex_get",
                "tex_own",
                "copy 1 -> 2 0 0->4 32x32x1",
                "mirror",
                "written_rect 0 0 1 4 8 32 32",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn a_plain_copy_that_is_mirrored_into_storage_ends_there() {
        let mut r = Rec::new();
        r.mirror = true;
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(0, 0, 0, 32, 32, 0), 0);
        run(&mut r, &mut c);
        assert_eq!(r.calls[r.calls.len() - 3], "mirror");
        assert_eq!(r.calls[r.calls.len() - 2], "count_op");
        assert_eq!(r.calls[r.calls.len() - 1], "barrier");
        assert!(!r.has("written_rect 0 0 1 0 0 32 32"));
    }

    #[test]
    fn a_scaled_copy_is_a_blit_with_the_mirrored_source_rectangle() {
        let mut r = Rec::new();
        let mut c = rec(reg(8, 4, 0, 32, 32, 0), reg(0, 0, 0, 16, 16, 0), MIRROR_X);
        run(&mut r, &mut c);
        // the source rectangle is swapped, so the blit reads it from the far side
        assert!(r.calls.contains(&"blit 1 -> 2 40 0->16 16x16 0".to_string()), "{:?}", r.calls);
        assert!(r.has("written_rect 0 0 1 0 0 16 16"));
    }

    #[test]
    fn a_converting_copy_goes_through_two_scratch_images() {
        let mut r = Rec::new();
        // the textures name a format their images do not have, so both sides go through a scratch
        r.fmt_of = Some(Fmt { vk: 20, view: 20, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 });
        set_fmt(r.st, 2);
        set_fmt(r.dt, 2);
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(0, 0, 0, 16, 16, 0), 0);
        run(&mut r, &mut c);
        assert_eq!(
            r.calls,
            vec![
                "tex_get_src",
                "tex_get",
                "tex_own",
                "props 20",
                "props 20",
                "copy 1 -> 71 0 0->0 32x32x1",
                "barrier",
                "blit 71 -> 72 0 0->16 16x16 0",
                "barrier",
                "copy 72 -> 2 0 0->0 16x16x1",
                "written_rect 0 0 1 0 0 16 16",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn a_depth_copy_is_drawn_and_the_destination_is_written() {
        let mut r = Rec::new();
        unsafe {
            (*r.si).f = fmt(127, 5, 0);
            (*r.di).f = fmt(126, 3, 0);
            (*r.si).aspect = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
            (*r.di).aspect = VK_IMAGE_ASPECT_DEPTH_BIT;
            (*r.di).usage |= VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
        }
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(0, 0, 0, 16, 16, 0), 0);
        run(&mut r, &mut c);
        assert!(r.has("draw"), "{:?}", r.calls);
        assert!(r.has("img_written"));
        assert!(!r.has("written_rect 0 0 1 0 0 16 16"));
    }

    #[test]
    fn a_multisample_resolve_is_one_vkcmdresolveimage() {
        let mut r = Rec::new();
        unsafe {
            (*r.si).samples = 4;
        }
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(4, 8, 0, 32, 32, 0), DM_COPY_RESOLVE);
        run(&mut r, &mut c);
        assert_eq!(
            r.calls,
            vec![
                "tex_get_src",
                "tex_get",
                "tex_own",
                "resolve 1 -> 2",
                "written_rect 0 0 1 4 8 32 32",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn an_srgb_destination_is_written_through_a_scratch_of_its_own_format() {
        let mut r = Rec::new();
        // an sRGB source and a linear destination: the blit goes through a scratch of the source's view
        unsafe {
            (*r.si).f.srgb = 1;
        }
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(0, 0, 0, 16, 16, 0), 0);
        run(&mut r, &mut c);
        assert_eq!(
            r.calls,
            vec![
                "tex_get_src",
                "tex_get",
                "tex_own",
                "props 37",
                "props 37",
                "copy 1 -> 71 0 0->0 32x32x1",
                "barrier",
                "blit 71 -> 2 0 0->16 16x16 0",
                "written_rect 0 0 1 0 0 16 16",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn a_refusal_records_nothing() {
        let mut r = Rec::new();
        // integer to integer of one size to another needs a draw the replay has not got
        r.fmt_of = Some(fmt(RGBA, 1, 0));
        set_fmt(r.st, 2);
        set_fmt(r.dt, 2);
        let mut c = rec(reg(0, 0, 0, 32, 32, 0), reg(0, 0, 0, 16, 16, 0), 0);
        run(&mut r, &mut c);
        assert_eq!(r.calls, vec!["tex_get_src", "tex_get", "tex_own", "props 37"]);
    }

    #[test]
    fn the_blit_format_of_a_volume_is_its_image_s() {
        // the textures name another format than the destination's image: only a one-layer 2D colour copy
        // goes through a scratch image, so only that one asks the texture's format
        let mut f = facts(VK_IMAGE_ASPECT_COLOR_BIT, fmt(RGBA, 0, 0), fmt(RGBA, 0, 0));
        f.d_vk = 100;
        f.fd = true;
        assert_eq!(f.blit_format(), RGBA);
        f.nz = 2;
        assert_eq!(f.blit_format(), 100);
        f.nz = 1;
        f.d3 = true;
        assert_eq!(f.blit_format(), 100);
    }
}
