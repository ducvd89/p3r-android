//! The pre-rotation: a small draw that copies the picture rotated into the swapchain image, so the
//! compositor shows it as it is instead of rotating every frame (`vka_present.c`, `vka_present_rot.h`).
//!
//! The swapchain takes the surface's rotation as its preTransform and this pass undoes it: the display's
//! (u, v) lands on the image's (s, t) = (1 - v, u) for ROTATE_90, (1 - u, 1 - v) for ROTATE_180 and
//! (v, 1 - u) for ROTATE_270. The vertex shader maps the viewport's own (0..1) position to texture
//! coordinates with the six push constants [`crate::gfx::present::fit::rot_uniforms`] makes.

use super::fit::letterbox_turn;
use super::pass::{self, Ctx, Drv, Kit, Passes, ROT_PUSH, BARS};
use super::rot_spv::{ROT_FRAG, ROT_VERT};
use super::swapchain::NFRAME;
use crate::gfx::vk::*;
use crate::gfx::vka::Img;
use crate::{vka_env, vred};

/// The rotated copy's state: the kit, the pipeline and the format it was made for.
pub struct Rot {
    kit: Option<Kit>,
    pub pipe: VkPipeline,
    pub fmt: VkFormat,
    /// 0 new, 1 ready for a format, -1 failed for good.
    state: i32,
}

/// The state, for a test.
pub fn state_of(r: &Rot) -> i32 {
    r.state
}

impl Default for Rot {
    fn default() -> Self {
        Rot { kit: None, pipe: VkPipeline::NULL, fmt: 0, state: 0 }
    }
}

impl Rot {
    /// The kit, once [`Rot::ready`] has made it. The overlay draws with it: its layout, its set layout
    /// and its nearest sampler.
    pub fn kit(&self) -> &Kit {
        self.kit.as_ref().unwrap()
    }

    /// 1 = ready for `fmt`. A failure is logged once and leaves the rotation to the compositor. The kit
    /// is made once; the pipeline again for a new format, after a queue idle.
    pub fn ready(&mut self, d: &mut dyn Drv, p: &mut Passes, fmt: VkFormat) -> bool {
        if self.state > 0 && self.fmt == fmt {
            return true;
        }
        if self.state < 0 {
            return false;
        }
        if self.state == 0 {
            if p.fns(d).is_none() {
                self.state = -1;
                return false;
            }
            // two samplers: nearest and linear
            let kit = match Kit::make(d, ROT_PUSH, NFRAME, &[(VK_FILTER_NEAREST, VK_FILTER_NEAREST), (VK_FILTER_LINEAR, VK_FILTER_LINEAR)]) {
                Ok(k) => k,
                Err(r) => {
                    vred!("pre-rotation: descriptor set, layout or sampler: {}", r);
                    self.state = -1;
                    return false;
                }
            };
            self.kit = Some(kit);
            self.state = 1;
        }
        let (kit, fns) = (self.kit.as_ref().unwrap(), p.fns(d).unwrap());
        if !self.pipe.is_null() {
            // a new swapchain format: no copy in flight
            d.queue_idle();
            d.destroy_pipeline(self.pipe);
            self.pipe = VkPipeline::NULL;
        }
        let mut pipe = VkPipeline::NULL;
        let r = pass::pipeline(d, fns, &ROT_VERT, &ROT_FRAG, fmt, kit.lay, false, &mut pipe);
        if r != 0 {
            vred!("pre-rotation: pipeline for format {}: {}; the compositor rotates", fmt, r);
            self.state = -1;
            return false;
        }
        self.pipe = pipe;
        self.fmt = fmt;
        true
    }

    /// The letterboxed picture `[dx, dx + dw) x [dy, dy + dh)` of the display drawn into swapchain image
    /// `idx`, the rest black. Without a view it still clears the image and leaves it ready to present.
    /// `linear` picks the sampler when `DM_VK_PRESENT_NEAREST` is off. The caller makes the barrier for
    /// the replay's writes before it.
    #[allow(clippy::too_many_arguments)]
    pub fn copy(
        &mut self,
        d: &mut dyn Drv,
        p: &mut Passes,
        cb: VkCommandBuffer,
        k: u32,
        idx: u32,
        im: *mut Img,
        ok: bool,
        cx: i32,
        cy: i32,
        cw: i32,
        ch: i32,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        linear: bool,
        ctx: &Ctx,
    ) {
        if !self.ready(d, p, ctx.fmt) {
            return;
        }
        let kit = self.kit.as_ref().unwrap();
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
        let ri = VkRenderingInfo {
            renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: ctx.ext },
            layerCount: 1,
            colorAttachmentCount: 1,
            pColorAttachments: &ca,
            ..Default::default()
        };
        d.cmd_begin_rendering(cb, &ri);
        let view = if ok { pass::view(im, ctx) } else { VkImageView::NULL };
        if !view.is_null() {
            let nearest = vka_env!("DM_VK_PRESENT_NEAREST", 0) != 0;
            let samp = kit.samp[if linear && !nearest { 1 } else { 0 }];
            kit.write(d, kit.sets[k as usize], samp, view, VK_IMAGE_LAYOUT_GENERAL);
            let (tw, th) = unsafe { ((*im).w as i32, (*im).h as i32) };
            let (_, pc) = super::fit::rot_uniforms(ctx.pre, ctx.ext, tw, th, cx, cy, cw, ch, dx, dy, dw, dh, pass::origin_ll());
            let (v, _) = letterbox_turn(ctx.pre, ctx.ext, dx, dy, dw, dh);
            let sc = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: ctx.ext };
            d.cmd_bind_pipeline(cb, self.pipe);
            d.cmd_bind_descriptor_sets(cb, kit.lay, 0, &kit.sets[k as usize..k as usize + 1]);
            d.cmd_push_constants(cb, kit.lay, VK_SHADER_STAGE_VERTEX_BIT, &pc.map(|x| x.to_bits()));
            d.cmd_set_viewport(cb, &v);
            d.cmd_set_scissor(cb, &sc);
            d.cmd_draw(cb);
        }
        d.cmd_end_rendering(cb);
        d.img_barrier(cb, img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    }
}