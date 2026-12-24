//! FSR 1 upscale in the present: AMD's EASU into an intermediate image of the picture's size, then RCAS
//! into the swapchain image (`vka_present.c`, `vka_present_fsr.h`). `DM_VK_FSR=1` replaces the bilinear
//! blit or the rotated copy when the picture is scaled up; `DM_VK_FSR_SHARP` is RCAS's sharpness in
//! stops (0 = the most, each stop halves it; AMD's default 0.25). Both are live.
//!
//! With the sharpening off and no turn, EASU draws straight into the letterbox of the swapchain image:
//! no intermediate image and no RCAS pass.

use super::fit::letterbox_turn;
use super::pass::{self, Ctx, Drv, Kit, Passes, FSR_PUSH, BARS};
use super::fsr_spv::{FSR_EASU_FRAG, FSR_RCAS_FRAG, FSR_VERT};
use super::swapchain::NFRAME;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Img};
use crate::{vred, vred_once, vlog};

/// `VKA_ENVF(key, def)`: the switch as a float, cached at this call site.
macro_rules! envf {
    ($key:literal, $def:expr) => {{
        static C: vka::EnvCache = vka::EnvCache::new();
        const KEY: &::std::ffi::CStr = match ::std::ffi::CStr::from_bytes_with_nul(concat!($key, "\0").as_bytes()) {
            Ok(k) => k,
            Err(_) => panic!("key"),
        };
        C.get(KEY, f64::from($def)) as f32
    }};
}

/// `g_sgsr_failed`: SGSR 1's pipeline could not be made, so `DM_VK_PRESENT_SGSR` falls back to FSR 1.
pub static SGSR_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `fsr_wanted`: FSR on, or SGSR asked for and its pipeline broken.
pub fn wanted() -> bool {
    crate::vka_env!("DM_VK_FSR", 0) != 0 || (SGSR_FAILED.load(std::sync::atomic::Ordering::Relaxed) && crate::vka_env!("DM_VK_PRESENT_SGSR", 0) != 0)
}

/// Frame k's intermediate image, made again when its size changes.
struct Mid {
    img: VkImage,
    mem: VkDeviceMemory,
    view: VkImageView,
    w: u32,
    h: u32,
}

impl Default for Mid {
    fn default() -> Self {
        Mid { img: VkImage::NULL, mem: VkDeviceMemory::NULL, view: VkImageView::NULL, w: 0, h: 0 }
    }
}

/// The FSR passes' state.
pub struct Fsr {
    kit: Option<Kit>,
    pub easu: VkPipeline,
    pub rcas: VkPipeline,
    /// EASU straight into the swapchain image (sharpness off, no turn); none: through RCAS as before.
    pub easu_sc: VkPipeline,
    pub fmt: VkFormat,
    mid: [Mid; NFRAME as usize],
    /// 0 new, 1 ready for a format, -1 failed for good.
    state: i32,
}

/// The state, for a test.
pub fn state_of(f: &Fsr) -> i32 {
    f.state
}

/// Whether frame k has an intermediate image: only its own submissions read it, so it goes with the
/// frame's fence, and with FSR switched off live it is freed at the next present of that frame.
pub fn has_mid(f: &Fsr, k: u32) -> bool {
    !f.mid[k as usize].img.is_null()
}

impl Default for Fsr {
    fn default() -> Self {
        Fsr { kit: None, easu: VkPipeline::NULL, rcas: VkPipeline::NULL, easu_sc: VkPipeline::NULL, fmt: 0, mid: Default::default(), state: 0 }
    }
}

impl Fsr {
    /// 1 = ready for `fmt`. A failure is logged once and leaves the bilinear blit.
    pub fn ready(&mut self, d: &mut dyn Drv, p: &mut Passes, fmt: VkFormat) -> bool {
        if self.state > 0 && self.fmt == fmt {
            return true;
        }
        if self.state < 0 {
            return false;
        }
        if self.state == 0 {
            let Some(fns) = p.fns(d) else {
                self.state = -1;
                return false;
            };
            let kit = match Kit::make(d, FSR_PUSH, 2 * NFRAME, &[(VK_FILTER_LINEAR, VK_FILTER_LINEAR)]) {
                Ok(k) => k,
                Err(r) => {
                    vred!("FSR: descriptor set, layout or sampler: {}; the picture is blitted", r);
                    self.state = -1;
                    return false;
                }
            };
            // the EASU pipeline is made once, into an RGBA8 intermediate image
            let mut easu = VkPipeline::NULL;
            let r = pass::pipeline(d, fns, &FSR_VERT, &FSR_EASU_FRAG, VK_FORMAT_R8G8B8A8_UNORM, kit.lay, false, &mut easu);
            if r != 0 {
                vred!("FSR: pipeline for format {}: {}", VK_FORMAT_R8G8B8A8_UNORM, r);
                self.state = -1;
                return false;
            }
            self.easu = easu;
            self.kit = Some(kit);
        }
        let (kit, fns) = (self.kit.as_ref().unwrap(), p.fns(d).unwrap());
        if !self.rcas.is_null() {
            // a new swapchain format: no pass in flight
            d.queue_idle();
            d.destroy_pipeline(self.rcas);
            self.rcas = VkPipeline::NULL;
        }
        if !self.easu_sc.is_null() {
            d.destroy_pipeline(self.easu_sc);
            self.easu_sc = VkPipeline::NULL;
        }
        let mut rcas = VkPipeline::NULL;
        let r = pass::pipeline(d, fns, &FSR_VERT, &FSR_RCAS_FRAG, fmt, kit.lay, false, &mut rcas);
        if r != 0 {
            vred!("FSR: pipeline for format {}: {}", fmt, r);
            self.state = -1;
            return false;
        }
        self.rcas = rcas;
        let mut easu_sc = VkPipeline::NULL;
        pass::pipeline(d, fns, &FSR_VERT, &FSR_EASU_FRAG, fmt, kit.lay, false, &mut easu_sc);
        self.easu_sc = easu_sc;
        self.fmt = fmt;
        self.state = 1;
        vlog!("FSR 1 upscale on (RCAS sharpness {:.2} stops)", envf!("DM_VK_FSR_SHARP", 0.25));
        true
    }

    /// Frame k's intermediate image freed: only frame k's submissions use it, so the caller has waited
    /// for frame k's fence (or the queue idle).
    pub fn free(&mut self, d: &mut dyn Drv, k: u32) {
        let m = &mut self.mid[k as usize];
        if !m.view.is_null() {
            d.destroy_image_view(m.view);
        }
        if !m.img.is_null() {
            d.destroy_image(m.img);
        }
        if !m.mem.is_null() {
            d.free_memory(m.mem);
        }
        *m = Mid::default();
    }

    /// Frame k's intermediate image at `w` x `h`: made again when the size changes (frame k's fence is
    /// waited for, so nothing reads the old one). 1 = ready.
    pub fn mid(&mut self, d: &mut dyn Drv, k: u32, w: u32, h: u32) -> bool {
        let m = &self.mid[k as usize];
        if !m.img.is_null() && m.w == w && m.h == h {
            return true;
        }
        self.free(d, k);
        let ci = VkImageCreateInfo {
            imageType: VK_IMAGE_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            extent: VkExtent3D { width: w, height: h, depth: 1 },
            mipLevels: 1,
            arrayLayers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            ..Default::default()
        };
        let m = &mut self.mid[k as usize];
        let mut r = d.create_image(&ci, &mut m.img);
        let mut mr = VkMemoryRequirements::default();
        if r == 0 {
            d.image_memory_requirements(m.img, &mut mr);
        }
        let ty = d.mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
        let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: ty, ..Default::default() };
        if r == 0 && ty == u32::MAX {
            r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
        }
        if r == 0 {
            r = d.allocate_memory(&ai, &mut m.mem);
        }
        if r == 0 {
            r = d.bind_image_memory(m.img, m.mem);
        }
        let vi = VkImageViewCreateInfo {
            image: m.img,
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
            ..Default::default()
        };
        if r == 0 {
            r = d.create_image_view(&vi, &mut m.view);
        }
        if r != 0 {
            vred_once!("FSR: intermediate image {}x{}: {}; the picture is blitted", w, h, r);
            return false;
        }
        m.w = w;
        m.h = h;
        true
    }

    /// The texture's crop `[cx, cx + cw) x [cy, cy + ch)` scaled to `[dx, dx + dw) x [dy, dy + dh)` of
    /// swapchain image `idx`, the rest black. The barrier for the replay's writes is made here, after
    /// the view. 0 = nothing recorded (the texture has no view to sample): the caller blits.
    #[allow(clippy::too_many_arguments)]
    pub fn copy(
        &mut self,
        d: &mut dyn Drv,
        cb: VkCommandBuffer,
        k: u32,
        idx: u32,
        im: *mut Img,
        cx: i32,
        cy: i32,
        cw: i32,
        ch: i32,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        ctx: &Ctx,
    ) -> bool {
        let src = pass::view(im, ctx);
        if src.is_null() {
            vred_once!(
                "FSR: window texture serial {} (format {:#x}) has no view to sample: blitted",
                unsafe { (*im).serial },
                unsafe { (*im).d.format }
            );
            return false;
        }
        d.barrier(cb);
        let kit = self.kit.as_ref().unwrap();
        let m = &self.mid[k as usize];
        let ii = [
            VkDescriptorImageInfo { sampler: kit.samp[0], imageView: src, imageLayout: VK_IMAGE_LAYOUT_GENERAL },
            VkDescriptorImageInfo { sampler: kit.samp[0], imageView: m.view, imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL },
        ];
        let w = [
            VkWriteDescriptorSet { dstSet: kit.sets[2 * k as usize], descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, pImageInfo: &ii[0], ..Default::default() },
            VkWriteDescriptorSet { dstSet: kit.sets[2 * k as usize + 1], descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, pImageInfo: &ii[1], ..Default::default() },
        ];
        d.update_descriptor_sets(&w);
        let (tw, th) = unsafe { ((*im).w as f32, (*im).h as f32) };
        let sx = cw as f32 / dw as f32;
        let sy = ch as f32 / dh as f32;
        let rw = 1.0 / tw;
        let rh = 1.0 / th;
        let mut easu = easu_constants(sx, sy, rw, rh, cx, cy, ch, pass::origin_ll());
        if envf!("DM_VK_FSR_SHARP", 0.25) < 0.0 && !self.easu_sc.is_null() && ctx.pre == VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR {
            // EASU draws straight into the letterbox: its fragment coordinates start at the letterbox
            // corner, so the constants' offsets move by (dx, dy) in output pixels
            let e2 = easu[2] - dx as f32 * easu[0];
            let e3 = easu[3] - dy as f32 * easu[1];
            easu[2] = e2;
            easu[3] = e3;
            let pc = bits(&easu);
            let vd = VkViewport { x: dx as f32, y: dy as f32, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 };
            let sd = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: ctx.ext };
            let img = ctx.img(idx);
            d.img_barrier(cb, img, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
            let ca = VkRenderingAttachmentInfo {
                imageView: ctx.view(idx),
                imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
                storeOp: VK_ATTACHMENT_STORE_OP_STORE,
                clearValue: VkClearValue { color: VkClearColorValue { float32: BARS } },
                ..Default::default()
            };
            let ri = VkRenderingInfo { renderArea: sd, layerCount: 1, colorAttachmentCount: 1, pColorAttachments: &ca, ..Default::default() };
            d.cmd_begin_rendering(cb, &ri);
            d.cmd_bind_pipeline(cb, self.easu_sc);
            d.cmd_bind_descriptor_sets(cb, kit.lay, 0, &kit.sets[2 * k as usize..2 * k as usize + 1]);
            d.cmd_push_constants(cb, kit.lay, VK_SHADER_STAGE_FRAGMENT_BIT, &pc);
            d.cmd_set_viewport(cb, &vd);
            d.cmd_set_scissor(cb, &sd);
            d.cmd_draw(cb);
            d.cmd_end_rendering(cb);
            d.img_barrier(cb, img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
            return true;
        }
        let mut pc = bits(&easu);
        let v = VkViewport { x: 0.0, y: 0.0, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 };
        let mut sc = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: dw as u32, height: dh as u32 } };
        d.img_barrier(cb, m.img, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        let ca = VkRenderingAttachmentInfo {
            imageView: m.view,
            imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            ..Default::default()
        };
        let ri = VkRenderingInfo { renderArea: sc, layerCount: 1, colorAttachmentCount: 1, pColorAttachments: &ca, ..Default::default() };
        d.cmd_begin_rendering(cb, &ri);
        d.cmd_bind_pipeline(cb, self.easu);
        d.cmd_bind_descriptor_sets(cb, kit.lay, 0, &kit.sets[2 * k as usize..2 * k as usize + 1]);
        d.cmd_push_constants(cb, kit.lay, VK_SHADER_STAGE_FRAGMENT_BIT, &pc);
        d.cmd_set_viewport(cb, &v);
        d.cmd_set_scissor(cb, &sc);
        d.cmd_draw(cb);
        d.cmd_end_rendering(cb);
        d.img_barrier(cb, m.img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
        // RCAS: words 4-9 turn the swapchain pixel q back to the picture's, the viewport as rot_copy's
        let (v, m6) = letterbox_turn(ctx.pre, ctx.ext, dx, dy, dw, dh);
        pc = [0; 16];
        let st = envf!("DM_VK_FSR_SHARP", 0.25);
        pc[0] = if st < 0.0 { 0.0 } else { (-st).exp2() }.to_bits();
        for (i, &x) in m6.iter().enumerate() {
            pc[4 + i] = x as u32;
        }
        sc = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: ctx.ext };
        let img = ctx.img(idx);
        d.img_barrier(cb, img, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        let ca = VkRenderingAttachmentInfo {
            imageView: ctx.view(idx),
            imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            clearValue: VkClearValue { color: VkClearColorValue { float32: BARS } },
            ..Default::default()
        };
        let ri = VkRenderingInfo { renderArea: sc, layerCount: 1, colorAttachmentCount: 1, pColorAttachments: &ca, ..Default::default() };
        d.cmd_begin_rendering(cb, &ri);
        d.cmd_bind_pipeline(cb, self.rcas);
        d.cmd_bind_descriptor_sets(cb, kit.lay, 0, &kit.sets[2 * k as usize + 1..2 * k as usize + 2]);
        d.cmd_push_constants(cb, kit.lay, VK_SHADER_STAGE_FRAGMENT_BIT, &pc);
        d.cmd_set_viewport(cb, &v);
        d.cmd_set_scissor(cb, &sc);
        d.cmd_draw(cb);
        d.cmd_end_rendering(cb);
        d.img_barrier(cb, img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
        true
    }
}

/// The constants as the words the shader reads.
fn bits(a: &[f32]) -> [u32; 16] {
    let mut pc = [0u32; 16];
    for (i, &x) in a.iter().enumerate() {
        pc[i] = x.to_bits();
    }
    pc
}

/// The first six of them, for the push constant call.
fn six(a: &[f32]) -> [u32; 6] {
    [a[0].to_bits(), a[1].to_bits(), a[2].to_bits(), a[3].to_bits(), a[4].to_bits(), a[5].to_bits()]
}

/// AMD's FsrEasuConOffset in the C's order. For a lower-left origin (the texture stored bottom-up)
/// EASU's rows are read from the bottom: con0's y scale negated and its offset from the crop's top.
pub fn easu_constants(sx: f32, sy: f32, rw: f32, rh: f32, cx: i32, cy: i32, ch: i32, origin_ll: bool) -> [f32; 16] {
    let cx = cx as f32;
    let cy = cy as f32;
    let mut e = [
        sx,
        sy,
        0.5 * sx - 0.5 + cx,
        0.5 * sy - 0.5 + cy,
        rw,
        rh,
        rw,
        -rh,
        -rw,
        2.0 * rh,
        rw,
        2.0 * rh,
        0.0,
        4.0 * rh,
        0.0,
        0.0,
    ];
    if origin_ll {
        e[1] = -sy;
        e[3] = cy + ch as f32 - 0.5 * sy - 0.5;
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1920x1080 picture into a 1920x1080 letterbox: the scales are 1 and the reciprocals are the
    /// texture's.
    #[test]
    fn easu_at_the_same_size() {
        let rw = 1.0f32 / 1920.0;
        let rh = 1.0f32 / 1080.0;
        let e = easu_constants(1.0, 1.0, rw, rh, 0, 0, 1080, false);
        assert_eq!(e[0], 1.0);
        assert_eq!(e[1], 1.0);
        assert_eq!(e[2], 0.0, "0.5 * sx - 0.5 + cx");
        assert_eq!(e[3], 0.0);
        assert_eq!((e[4], e[5], e[6], e[7]), (rw, rh, rw, -rh));
        assert_eq!((e[8], e[9], e[10], e[11]), (-rw, 2.0 * rh, rw, 2.0 * rh));
        assert_eq!((e[12], e[13], e[14], e[15]), (0.0, 4.0 * rh, 0.0, 0.0));
    }

    /// The same picture scaled to a 2400 wide letterbox: the x scale is 1920/2400 and con0's x offset
    /// follows it.
    #[test]
    fn easu_when_scaled_up() {
        let rw = 1.0f32 / 1920.0;
        let rh = 1.0f32 / 1080.0;
        let sx = 1920.0f32 / 2400.0;
        let e = easu_constants(sx, 1.0, rw, rh, 0, 0, 1080, false);
        assert_eq!(e[0], sx);
        assert_eq!(e[2], 0.5 * sx - 0.5);
        // a crop not at the origin moves both offsets
        let e = easu_constants(sx, 1.0, rw, rh, 100, 50, 1080, false);
        assert_eq!(e[2], 0.5 * sx - 0.5 + 100.0);
        assert_eq!(e[3], 0.5 - 0.5 + 50.0);
    }

    /// A lower-left origin reads EASU's rows from the bottom: the y scale is negated and the offset is
    /// from the crop's top.
    #[test]
    fn easu_from_the_bottom() {
        let rw = 1.0f32 / 1920.0;
        let rh = 1.0f32 / 1080.0;
        let e = easu_constants(1.0, 1.0, rw, rh, 0, 100, 540, true);
        assert_eq!(e[1], -1.0);
        assert_eq!(e[3], 100.0 + 540.0 - 0.5 - 0.5);
        // and the rest is untouched
        assert_eq!(e[0], 1.0);
        assert_eq!(e[13], 4.0 * rh);
    }

    /// The words the shader reads are the floats' bits, in the C's order.
    #[test]
    fn the_words_are_the_bits() {
        let e = easu_constants(1.0, 1.0, 1.0 / 1920.0, 1.0 / 1080.0, 0, 0, 1080, false);
        let pc = bits(&e);
        assert_eq!(pc[0], 1.0f32.to_bits());
        assert_eq!(pc.len(), 16);
        assert_eq!(six(&e)[5], e[5].to_bits());
    }
}