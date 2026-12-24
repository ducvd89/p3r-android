//! Render targets Vulkan cannot attach (`vka_draw.c` `bcrt_*`, `zrt_attach`): a block-compressed texture
//! drawn into through an uncompressed view, and a depth texture drawn into through a colour view. The pass
//! draws into a shadow of the replay's own, filled from the texture before it and copied back after it.
//!
//! The texture cache keeps a texture object's address, so the objects are boxed; the image is looked up at
//! every pass, as it may have been let go and made again.

use super::pass::Api;
use crate::gfx::nvn::obj::View;
use crate::gfx::replay::clears::rt_range;
use crate::gfx::shader::types::Span;
use crate::gfx::tex::registry::TexObj;
use crate::gfx::tex_layout::{nvn_tex_layout, TARGET_2D, TARGET_2D_ARRAY, TARGET_3D};
use crate::gfx::vka::{Fmt, Img};
use crate::gfx::vk::*;
use crate::{vlog, vred_once};

/// Shadow shapes of block-compressed targets.
const BC_MAX: usize = 256;
/// Shadow shapes of depth textures drawn through colour views.
const Z_MAX: usize = 16;

struct Bc {
    fmt: i32,
    w: u32,
    h: u32,
    nl: u32,
    t: TexObj,
}

struct Z {
    fmt: i32,
    w: u32,
    h: u32,
    nl: u32,
    slot: u32,
    t: TexObj,
    buf: Span,
}

/// The shadows made so far.
#[derive(Default)]
pub struct Shadows {
    bc: Vec<Box<Bc>>,
    z: Vec<Box<Z>>,
    /// Passes drawn through a depth shadow (logged at milestones).
    z_passes: u64,
    bc_logged: u32,
}

/// A copy owed at the pass's end.
#[derive(Clone, Copy)]
pub struct Back {
    pub im: *mut Img,
    pub sh: *mut Img,
    pub lv: u32,
    pub l0: u32,
    pub nl: u32,
    pub bw: u32,
    pub bh: u32,
    /// The staging buffer of a depth texture's shadow; null for a block-compressed one.
    pub zb: VkBuffer,
    pub zo: VkDeviceSize,
}

/// The open pass's shadowed targets. Valid as zero bytes.
#[derive(Clone, Copy)]
pub struct Copies {
    pub e: [Back; 8],
    pub n: usize,
}

/// A target's shadow: the view to attach, the shadow and its size.
pub struct Attach {
    pub view: VkImageView,
    pub sh: *mut Img,
    pub w: u32,
    pub h: u32,
    pub nl: u32,
}

/// A new texture object of the replay's own.
fn shadow_tex(a: &mut impl Api, fmt: i32, w: u32, h: u32, nl: u32) -> TexObj {
    let mut t = TexObj::default();
    t.d.target = if nl > 1 { TARGET_2D_ARRAY } else { TARGET_2D };
    t.d.format = fmt;
    t.d.width = w;
    t.d.height = h;
    t.d.depth = nl;
    t.d.levels = 1;
    // SAFETY: both point into the local object.
    unsafe { nvn_tex_layout(&t.d, &mut t.l) };
    t.serial = a.new_serial();
    t
}

impl Shadows {
    fn bc_shadow(&mut self, a: &mut impl Api, cb: VkCommandBuffer, fmt: i32, w: u32, h: u32, nl: u32) -> *mut Img {
        let k = match self.bc.iter().position(|e| e.fmt == fmt && e.w == w && e.h == h && e.nl == nl) {
            Some(k) => k,
            None => {
                if self.bc.len() == BC_MAX {
                    vred_once!("block-compressed render targets: more than {} shadow shapes: the rest are not drawn into", BC_MAX);
                    return std::ptr::null_mut();
                }
                if self.bc.try_reserve(1).is_err() {
                    vred_once!("block-compressed render targets: could not grow the shadow table");
                    return std::ptr::null_mut();
                }
                let t = shadow_tex(a, fmt, w, h, nl);
                vlog!("block-compressed render target: a shadow of {}x{} x{} in NVN format {:#x} (serial {})", w, h, nl, fmt as u32, t.serial);
                self.bc.push(Box::new(Bc { fmt, w, h, nl, t }));
                self.bc.len() - 1
            }
        };
        a.tex_get_obj(&self.bc[k].t, cb)
    }

    /// The shadow of colour target `cview` of `im`, or `None` (not this case, or it cannot: logged).
    #[allow(clippy::too_many_arguments)]
    pub fn bc_attach(&mut self, a: &mut impl Api, cb: VkCommandBuffer, c: &mut Copies, cview: &View, has_cview: bool, im: *mut Img, f: &Fmt) -> Option<Attach> {
        // SAFETY: the caller holds the image.
        let i = unsafe { &*im };
        let (imf, levels, iw, ih) = (i.f, i.levels, i.w, i.h);
        if !(has_cview && cview.set_format()) || !imf.compressed() || f.kind >= 3 || f.compressed() || f.bpb != imf.bpb {
            return None;
        }
        let (lv, l0, nl) = rt_range(i, cview, has_cview);
        if lv >= levels || nl == 0 || c.n == 8 {
            return None;
        }
        let mw = if iw >> lv != 0 { iw >> lv } else { 1 };
        let mh = if ih >> lv != 0 { ih >> lv } else { 1 };
        // a mip smaller than one block still occupies a whole block
        let bw = mw.div_ceil(u32::from(imf.bw));
        let bh = mh.div_ceil(u32::from(imf.bh));
        let fmt = i32::from(cview.format);
        let sh = self.bc_shadow(a, cb, fmt, bw, bh, nl);
        // SAFETY: the cache's image when not null.
        if sh.is_null() || unsafe { (*sh).usage } & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT == 0 {
            vred_once!("block-compressed render target: no shadow image of NVN format {:#x}: not drawn into", fmt as u32);
            return None;
        }
        a.own(im, cb);
        a.own(sh, cb);
        let ty = if nl > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D };
        let view = a.view(sh, f.view, ty, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, nl);
        if view == VkImageView::NULL {
            return None;
        }
        // what the texture holds, for a pass that loads it or covers only part of it
        // SAFETY: both images are alive.
        let (src, dst, target) = unsafe { ((*im).img, (*sh).img, (*im).d.target) };
        let rc = region(target, lv, l0, nl, bw, bh, false);
        a.barrier(cb);
        a.copy_image(cb, src, dst, &rc);
        a.barrier(cb);
        c.e[c.n] = Back { im, sh, lv, l0, nl, bw, bh, zb: VkBuffer::NULL, zo: 0 };
        c.n += 1;
        let n = self.bc_logged;
        self.bc_logged = n.wrapping_add(1);
        if n < 4 {
            // SAFETY: the image is alive.
            let (serial, nvn) = unsafe { ((*im).serial, (*im).d.format) };
            vlog!(
                "block-compressed render target: texture serial {} (NVN format {:#x}, {}x{} level {}, layers or planes {}+{}) drawn through a {}x{} shadow in NVN format {:#x}",
                serial, nvn as u32, mw, mh, lv, l0, nl, bw, bh, fmt as u32
            );
        }
        Some(Attach { view, sh, w: bw, h: bh, nl })
    }

    /// A depth texture drawn into through a colour view of colour slot `slot`.
    #[allow(clippy::too_many_arguments)]
    pub fn z_attach(&mut self, a: &mut impl Api, cb: VkCommandBuffer, c: &mut Copies, cview: &View, has_cview: bool, slot: u32, im: *mut Img, f: &Fmt) -> Option<Attach> {
        // SAFETY: the caller holds the image.
        let i = unsafe { &*im };
        let (imf, levels, iw, ih, samples, target) = (i.f, i.levels, i.w, i.h, i.samples, i.d.target);
        if !(has_cview && cview.set_format())
            || !(imf.vk == VK_FORMAT_D16_UNORM || imf.vk == VK_FORMAT_D32_SFLOAT)
            || f.kind >= 3
            || f.compressed()
            || f.bpb != imf.bpb
            || samples != 1
            || target == TARGET_3D
            || c.n == 8
        {
            return None;
        }
        let (lv, l0, nl) = rt_range(i, cview, has_cview);
        if lv >= levels || nl == 0 {
            return None;
        }
        let mw = if iw >> lv != 0 { iw >> lv } else { 1 };
        let mh = if ih >> lv != 0 { ih >> lv } else { 1 };
        let fmt = i32::from(cview.format);
        let bytes = u64::from(mw).wrapping_mul(u64::from(mh)).wrapping_mul(u64::from(nl)).wrapping_mul(u64::from(imf.bpb));
        let k = match self.z.iter().position(|e| e.fmt == fmt && e.w == mw && e.h == mh && e.nl == nl && e.slot == slot) {
            Some(k) => k,
            None => {
                if self.z.len() == Z_MAX {
                    vred_once!("depth textures through colour views: more than 16 shadow shapes so the rest keep the old view");
                    return None;
                }
                let Some(buf) = a.static_buf(bytes, 256) else {
                    vred_once!("depth textures through colour views: no staging buffer of {} bytes so the old view is used", bytes);
                    return None;
                };
                let t = shadow_tex(a, fmt, mw, mh, nl);
                vlog!(
                    "depth texture drawn through a colour view: a {}x{} x{} colour shadow in NVN format {:#x} for colour slot {} (serial {}) with {} staging bytes",
                    mw, mh, nl, fmt as u32, slot, t.serial, bytes
                );
                self.z.push(Box::new(Z { fmt, w: mw, h: mh, nl, slot, t, buf }));
                self.z.len() - 1
            }
        };
        let sh = a.tex_get_obj(&self.z[k].t, cb);
        // SAFETY: the cache's image when not null.
        let fits = !sh.is_null() && unsafe {
            let s = &*sh;
            s.usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT != 0 && s.f.vk == f.view && s.f.bpb == imf.bpb && s.w == mw && s.h == mh
        };
        if !fits {
            vred_once!("depth texture drawn through a colour view: no colour shadow in NVN format {:#x} ({}x{}) so the old view is used", fmt as u32, mw, mh);
            return None;
        }
        a.own(im, cb);
        a.own(sh, cb);
        let ty = if nl > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D };
        let view = a.view(sh, f.view, ty, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, nl);
        if view == VkImageView::NULL {
            return None;
        }
        // the level copied in, for a pass that loads it or draws only part of it
        let (buf, off) = (self.z[k].buf.buf, self.z[k].buf.off);
        let zc = buffer_copy(off, VK_IMAGE_ASPECT_DEPTH_BIT, lv, l0, nl, mw, mh);
        let cc = buffer_copy(off, VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, nl, mw, mh);
        // SAFETY: both images are alive.
        let (src, dst) = unsafe { ((*im).img, (*sh).img) };
        a.barrier(cb);
        a.copy_image_to_buffer(cb, src, buf, &zc);
        a.barrier(cb);
        a.copy_buffer_to_image(cb, buf, dst, &cc);
        a.barrier(cb);
        c.e[c.n] = Back { im, sh, lv, l0, nl, bw: mw, bh: mh, zb: buf, zo: off };
        c.n += 1;
        self.z_passes = self.z_passes.wrapping_add(1);
        let n = self.z_passes;
        if n <= 8 || n == 100 || n == 1000 || n == 10000 || n == 100000 || n == 1000000 {
            // SAFETY: both images are alive.
            let (i, s) = unsafe { (&*im, &*sh) };
            vlog!(
                "depth texture drawn through a colour view (pass {} of them): frame {} texture serial {} (VkFormat {} {}x{} level {} layers {}+{}) as colour slot {} through a {}x{} shadow (serial {} VkFormat {}) copied in and back through {} bytes",
                n, a.frame(), i.serial, i.f.vk, i.w, i.h, lv, l0, nl, slot, mw, mh, s.serial, s.f.vk, bytes
            );
        }
        Some(Attach { view, sh, w: mw, h: mh, nl })
    }
}

/// The copy between a compressed level and its shadow's blocks. The extent is in the source's texels: the
/// compressed level's size copying in, the shadow's blocks copying `back`; a 3D texture's depth planes are
/// the shadow's layers.
pub fn region(target: i32, lv: u32, l0: u32, nl: u32, bw: u32, bh: u32, back: bool) -> VkImageCopy {
    let is3d = target == TARGET_3D;
    let bc = VkImageSubresourceLayers {
        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
        mipLevel: lv,
        baseArrayLayer: if is3d { 0 } else { l0 },
        layerCount: if is3d { 1 } else { nl },
    };
    let sh = VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: nl };
    let bo = VkOffset3D { x: 0, y: 0, z: if is3d { l0 as i32 } else { 0 } };
    let so = VkOffset3D::default();
    let depth = if is3d { nl } else { 1 };
    let extent = if back {
        VkExtent3D { width: bw, height: bh, depth }
    } else {
        VkExtent3D { width: bw.wrapping_mul(4), height: bh.wrapping_mul(4), depth }
    };
    if back {
        VkImageCopy { srcSubresource: sh, srcOffset: so, dstSubresource: bc, dstOffset: bo, extent }
    } else {
        VkImageCopy { srcSubresource: bc, srcOffset: bo, dstSubresource: sh, dstOffset: so, extent }
    }
}

fn buffer_copy(off: VkDeviceSize, asp: VkImageAspectFlags, lv: u32, l0: u32, nl: u32, w: u32, h: u32) -> VkBufferImageCopy {
    VkBufferImageCopy {
        bufferOffset: off,
        imageSubresource: VkImageSubresourceLayers { aspectMask: asp, mipLevel: lv, baseArrayLayer: l0, layerCount: nl },
        imageExtent: VkExtent3D { width: w, height: h, depth: 1 },
        ..Default::default()
    }
}

/// `bcrt_flush`: the shadows' contents into their textures, after the pass's barrier.
pub fn flush(a: &mut impl Api, cb: VkCommandBuffer, c: &mut Copies) {
    if c.n == 0 {
        return;
    }
    for k in 0..c.n {
        let e = c.e[k];
        // SAFETY: both images were alive when the pass opened and are its targets.
        let (src, dst, target) = unsafe { ((*e.sh).img, (*e.im).img, (*e.im).d.target) };
        if e.zb != VkBuffer::NULL {
            let cc = buffer_copy(e.zo, VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, e.nl, e.bw, e.bh);
            let zc = buffer_copy(e.zo, VK_IMAGE_ASPECT_DEPTH_BIT, e.lv, e.l0, e.nl, e.bw, e.bh);
            a.copy_image_to_buffer(cb, src, e.zb, &cc);
            a.barrier(cb);
            a.copy_buffer_to_image(cb, e.zb, dst, &zc);
            a.barrier(cb);
            a.written(e.im, -1, false);
            c.e[k].zb = VkBuffer::NULL;
            continue;
        }
        let rc = region(target, e.lv, e.l0, e.nl, e.bw, e.bh, true);
        a.copy_image(cb, src, dst, &rc);
        a.written(e.im, -1, false);
    }
    c.n = 0;
    a.barrier(cb);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_of_2d_arrays_and_3d_both_ways() {
        // (target, depth of the extent, base layer, layer count, z offset) on the compressed side
        for (target, depth, base, layers, z) in [(TARGET_2D, 1, 2, 3, 0), (TARGET_2D_ARRAY, 1, 2, 3, 0), (TARGET_3D, 3, 0, 1, 2)] {
            for back in [false, true] {
                let r = region(target, 1, 2, 3, 5, 6, back);
                let (bc, bo, sh, so) =
                    if back { (r.dstSubresource, r.dstOffset, r.srcSubresource, r.srcOffset) } else { (r.srcSubresource, r.srcOffset, r.dstSubresource, r.dstOffset) };
                assert_eq!((bc.mipLevel, bc.baseArrayLayer, bc.layerCount, bo.z), (1, base, layers, z));
                assert_eq!((sh.mipLevel, sh.baseArrayLayer, sh.layerCount, so.x, so.y, so.z), (0, 0, 3, 0, 0, 0));
                let (w, h) = if back { (5, 6) } else { (20, 24) };
                assert_eq!((r.extent.width, r.extent.height, r.extent.depth), (w, h, depth));
            }
        }
    }
}
