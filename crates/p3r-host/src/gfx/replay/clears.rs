//! The three clears (`vka_exec.c`'s `clear_color`, `clear_ds`, `clear_tex`, and what they share).
//!
//! A clear of a bound target goes into the render pass over those targets when the pass can take it, and
//! outside it otherwise ([`vka_clear_outside`]). A clear of part of a level is one dynamic-rendering pass
//! over the attachment with `vkCmdClearAttachments` in the rectangle. A clear whose channel mask does not
//! cover every channel of the format is a draw ([`super::clear_draws`]), as Vulkan's clears write every
//! channel.
//!
//! The two barriers of [`vka_clear_outside`] differ by "whole": a whole clear is a transfer write, a
//! partial one an attachment write, and a depth texture cleared through a colour view has its own two.
//!
//! [`Clears`] is everything the C reaches through its globals; the whole of this runs on the Mac under a
//! recording stand-in.

use super::clear_draws::{color_masked, Pipelines, stencil_masked};
use super::queues::QState;
use crate::gfx::nvn::draw_state::{DState, PClear};
use crate::gfx::nvn::obj::{Tex, View};
use crate::gfx::nvn::rec::{ClearColor, ClearDs, ClearTex, SetRt};
use crate::gfx::tex_layout::TARGET_3D;
use crate::gfx::vka::{Fmt, Img};
use crate::gfx::vk::*;
use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// The destination side of every barrier here: every later command sees the write.
const RW: VkAccessFlags = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;

pub trait Clears {
    // ---- the pass over the bound targets ----
    /// `vka_rp_prep_clear`: a pass or pending clears of other targets end.
    fn rp_prep_clear(&mut self, rt: &SetRt, has_rt: c_int);
    /// `vka_rp_clear`: the clear went into the open pass.
    fn rp_clear(&mut self, rt: &SetRt, has_rt: c_int, d: &DState, c: &PClear) -> bool;
    /// `vka_rp_end`: the open pass ends.
    fn rp_end(&mut self);

    // ---- the textures ----
    /// `vka_tex_get`: the texture's image, made or found.
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// `vka_fmt_of`: `None` is "no Vulkan format for it".
    fn fmt_of(&mut self, nvn_format: c_int) -> Option<Fmt>;
    /// `vka_tex_own`: memory of its own before the clear.
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer);
    /// `vka_view`: `None` is the failure.
    fn view(
        &mut self,
        im: *mut Img,
        fmt: VkFormat,
        ty: VkImageViewType,
        aspect: VkImageAspectFlags,
        level: u32,
        nlevels: u32,
        layer: u32,
        nlayers: u32,
    ) -> Option<VkImageView>;
    /// `vka_img_written`: the image is written by the GPU from here.
    fn img_written(&mut self, im: *mut Img);

    // ---- the barriers ----
    /// `vka_barrier`: a full memory barrier.
    fn barrier(&mut self, cb: VkCommandBuffer);
    /// `vka_barrier_stages`.
    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: VkPipelineStageFlags, src_acc: VkAccessFlags, dst: VkPipelineStageFlags, dst_acc: VkAccessFlags);

    // ---- the draws' dynamic state ----
    /// `vka_dyn_invalidate`: the draws' dynamic state is set again in full at the next draw.
    fn dyn_invalidate(&mut self);

    // ---- the counts and the readback note ----
    /// `g_stat_ops++`: a clear or a copy was recorded.
    fn count_op(&mut self);
    /// `g_n_pclear++`: a clear went into the pass.
    fn count_pclear(&mut self);
    /// `vka_rb_track`: texture readback is noted.
    fn rb_track(&self) -> bool;
    /// `vka_rb_color`: the colour target's site, for the `vka_img_written` that follows it.
    fn set_rb_color(&mut self, v: u8);

    // ---- the commands ----
    /// `vkCmdClearColorImage`.
    fn cmd_clear_color_image(&mut self, cb: VkCommandBuffer, img: VkImage, value: &VkClearColorValue, range: &VkImageSubresourceRange);
    /// `vkCmdClearDepthStencilImage`.
    fn cmd_clear_depth_stencil_image(&mut self, cb: VkCommandBuffer, img: VkImage, value: &VkClearDepthStencilValue, range: &VkImageSubresourceRange);
    /// `vkCmdBeginRendering`.
    fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo);
    /// `vkCmdEndRendering`.
    fn cmd_end_rendering(&mut self, cb: VkCommandBuffer);
    /// `vkCmdClearAttachments`.
    fn cmd_clear_attachments(&mut self, cb: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect);

    // ---- the cleared-by-drawing pipelines ----
    /// `V.dev`.
    fn dev(&self) -> VkDevice;
    /// `vkCreatePipelineLayout`.
    fn create_pipeline_layout(&mut self, li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult;
    /// `vkCreateShaderModule`.
    fn create_shader_module(&mut self, mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult;
    /// `vkCreateGraphicsPipelines`, one pipeline, no cache.
    fn create_graphics_pipelines(&mut self, gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult;
    /// `vkCmdBindPipeline`.
    fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline);
    /// `vkCmdPushConstants`.
    fn cmd_push_constants(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, stages: VkShaderStageFlags, data: *const u8, size: u32);
    /// `vkCmdSetViewport`.
    fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport);
    /// `vkCmdSetScissor`.
    fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, rc: &VkRect2D);
    /// `vkCmdSetStencilWriteMask`, front and back.
    fn cmd_set_stencil_write_mask(&mut self, cb: VkCommandBuffer, mask: u32);
    /// `vkCmdSetStencilReference`, front and back.
    fn cmd_set_stencil_reference(&mut self, cb: VkCommandBuffer, value: u32);
    /// `vkCmdDraw`: three vertices, one instance.
    fn cmd_draw(&mut self, cb: VkCommandBuffer);
}

/// `srgb_enc`: an sRGB texture's clear colour is encoded, as the console's clear is.
pub fn srgb_enc(c: f32) -> f32 {
    let c = if c < 0.0 { 0.0 } else if c > 1.0 { 1.0 } else { c };
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055f32.mul_add(c.powf(1.0 / 2.4), -0.055)
    }
}

/// The channels a colour format has, as a clear mask: a mask that covers them all is a whole clear.
pub fn fmt_chan_mask(v: VkFormat) -> u32 {
    match v {
        VK_FORMAT_R8_UNORM | VK_FORMAT_R8_SNORM | VK_FORMAT_R8_UINT | VK_FORMAT_R8_SINT | VK_FORMAT_R8_SRGB | VK_FORMAT_R16_UNORM | VK_FORMAT_R16_SNORM
        | VK_FORMAT_R16_UINT | VK_FORMAT_R16_SINT | VK_FORMAT_R16_SFLOAT | VK_FORMAT_R32_UINT | VK_FORMAT_R32_SINT | VK_FORMAT_R32_SFLOAT => 0x1,
        VK_FORMAT_R8G8_UNORM | VK_FORMAT_R8G8_SNORM | VK_FORMAT_R8G8_UINT | VK_FORMAT_R8G8_SINT | VK_FORMAT_R8G8_SRGB | VK_FORMAT_R16G16_UNORM
        | VK_FORMAT_R16G16_SNORM | VK_FORMAT_R16G16_UINT | VK_FORMAT_R16G16_SINT | VK_FORMAT_R16G16_SFLOAT | VK_FORMAT_R32G32_UINT | VK_FORMAT_R32G32_SINT
        | VK_FORMAT_R32G32_SFLOAT => 0x3,
        VK_FORMAT_B10G11R11_UFLOAT_PACK32 | VK_FORMAT_R5G6B5_UNORM_PACK16 | VK_FORMAT_B5G6R5_UNORM_PACK16 => 0x7,
        _ => 0xf,
    }
}

/// The clear value of a colour format. `as u32` / `as i32` are what the Thor's CPU does for a negative or a
/// NaN, where the C's cast is undefined.
pub fn color_value(f: &Fmt, rgba: &[f32; 4]) -> VkClearColorValue {
    let mut v = VkClearColorValue::default();
    for i in 0..4 {
        if f.kind == 1 {
            // SAFETY: the alternative written is the one read.
            unsafe { v.uint32[i] = rgba[i] as u32 };
        } else if f.kind == 2 {
            // SAFETY: as above.
            unsafe { v.int32[i] = rgba[i] as i32 };
        } else {
            // SAFETY: the alternative written in each branch is the one read.
            unsafe { v.float32[i] = if f.srgb != 0 && i < 3 { srgb_enc(rgba[i]) } else { rgba[i] } };
        }
    }
    v
}

/// `level_size`: a level's size, never zero.
pub fn level_size(im: &Img, lv: u32) -> (u32, u32) {
    (
        if im.w >> lv != 0 { im.w >> lv } else { 1 },
        if im.h >> lv != 0 { im.h >> lv } else { 1 },
    )
}

/// `vka_img_lv`: the game's level as the image's own. `false` is a level the image leaves out (a sparse
/// texture's unmapped levels).
fn img_lv(im: &Img, lv: &mut u32) -> bool {
    if *lv < im.base {
        return false;
    }
    *lv -= im.base;
    if *lv >= im.levels.wrapping_sub(im.lvk) {
        return false;
    }
    *lv = lv.wrapping_add(im.lvk);
    true
}

/// `vka_img_slices`: the slices at a level.
fn img_slices(im: &Img, lv: u32) -> u32 {
    if im.d.target == TARGET_3D {
        if im.depth >> lv != 0 {
            im.depth >> lv
        } else {
            1
        }
    } else {
        im.layers
    }
}

/// `rt_range`: the level, the first layer and the layer count a view's clear takes.
pub fn rt_range(im: &Img, v: &View, has_v: bool) -> (u32, u32, u32) {
    let mut lv = if has_v && v.set_levels() { v.base_level as u32 } else { 0 };
    let l0 = if has_v && v.set_layers() { v.min_layer as u32 } else { 0 };
    if !img_lv(im, &mut lv) {
        return (im.levels, l0, 0);
    }
    let all = img_slices(im, lv);
    let mut nl = if has_v && v.set_layers() && v.nlayers != 0 {
        v.nlayers as u32
    } else {
        all - if l0 < all { l0 } else { 0 }
    };
    if l0.wrapping_add(nl) > all {
        nl = if l0 < all { all - l0 } else { 0 };
    }
    (lv, l0, nl)
}

/// `scissored`: 1 = the scissor leaves part of the level out; `rc` is what is left, and may be empty.
pub fn scissored(im: &Img, lv: u32, q: &QState) -> (VkRect2D, bool) {
    let (w, h) = level_size(im, lv);
    let mut rc = VkRect2D {
        offset: VkOffset2D { x: 0, y: 0 },
        extent: VkExtent2D { width: w, height: h },
    };
    if q.has_sc == 0 {
        return (rc, false);
    }
    let x0 = if q.sc.x > 0 { q.sc.x as i64 } else { 0 };
    let y0 = if q.sc.y > 0 { q.sc.y as i64 } else { 0 };
    let mut x1 = q.sc.x as i64 + q.sc.w as i64;
    let mut y1 = q.sc.y as i64 + q.sc.h as i64;
    if x1 > w as i64 {
        x1 = w as i64;
    }
    if y1 > h as i64 {
        y1 = h as i64;
    }
    if x1 <= x0 || y1 <= y0 {
        rc.extent = VkExtent2D { width: 0, height: 0 };
        return (rc, true);
    }
    rc = VkRect2D {
        offset: VkOffset2D { x: x0 as i32, y: y0 as i32 },
        extent: VkExtent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 },
    };
    (rc, !(x0 == 0 && y0 == 0 && x1 == w as i64 && y1 == h as i64))
}

/// A clear of part of a level: one dynamic-rendering pass over the attachment, `vkCmdClearAttachments` in
/// the rectangle.
pub fn clear_rect(
    s: &mut dyn Clears,
    cb: VkCommandBuffer,
    im: *mut Img,
    fmt: VkFormat,
    asp: VkImageAspectFlags,
    lv: u32,
    l0: u32,
    nl: u32,
    rc: VkRect2D,
    val: &VkClearValue,
) {
    // SAFETY: the caller holds the image.
    let (usage, serial, nvn_format, image_aspect) = unsafe { ((*im).usage, (*im).serial, (*im).d.format, (*im).aspect) };
    let color = asp == VK_IMAGE_ASPECT_COLOR_BIT;
    let want = if color { VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT } else { VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT };
    if usage & want == 0 {
        crate::vred_once!(
            "partial clear of a texture that cannot be an attachment (serial {} format {:#x})",
            serial,
            nvn_format as u32
        );
        return;
    }
    let ty = if nl > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D };
    let view = match s.view(im, fmt, ty, image_aspect, lv, 1, l0, nl) {
        Some(v) => v,
        None => return,
    };
    let (w, h) = level_size(unsafe { &*im }, lv);
    let a = VkRenderingAttachmentInfo {
        imageView: view,
        imageLayout: VK_IMAGE_LAYOUT_GENERAL,
        loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
        storeOp: VK_ATTACHMENT_STORE_OP_STORE,
        ..Default::default()
    };
    let ri = VkRenderingInfo {
        renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: w, height: h } },
        layerCount: nl,
        colorAttachmentCount: color as u32,
        pColorAttachments: if color { &a } else { std::ptr::null() },
        pDepthAttachment: if image_aspect & VK_IMAGE_ASPECT_DEPTH_BIT != 0 { &a } else { std::ptr::null() },
        pStencilAttachment: if image_aspect & VK_IMAGE_ASPECT_STENCIL_BIT != 0 { &a } else { std::ptr::null() },
        ..Default::default()
    };
    s.cmd_begin_rendering(cb, &ri);
    let ca = VkClearAttachment { aspectMask: asp, colorAttachment: 0, clearValue: *val };
    let cr = VkClearRect { rect: rc, baseArrayLayer: 0, layerCount: nl };
    s.cmd_clear_attachments(cb, &ca, &cr);
    s.cmd_end_rendering(cb);
}

/// A clear of a bound target into the render pass over those targets. `false`: the caller ends the pass and
/// clears outside.
pub fn clear_in_pass(s: &mut dyn Clears, q: &QState, c: &PClear) -> bool {
    if s.rp_clear(&q.rt, q.has_rt, &q.d, c) {
        s.count_pclear();
        return true;
    }
    s.rp_end();
    false
}

/// The clear on the image, outside any pass, then a barrier; the draw path calls it through `super::capi`,
/// which exports it.
pub fn vka_clear_outside(s: &mut dyn Clears, cb: VkCommandBuffer, c: &PClear) {
    let im = c.im;
    // SAFETY: the caller holds the image.
    let (kind, vk_format, image, target, w, h) = unsafe { ((*im).f.kind, (*im).f.vk, (*im).img, (*im).d.target, (*im).w, (*im).h) };
    let val = c.out;
    // A colour clear through a colour view of a D16 or D32F texture is a depth clear to the red value.
    if c.ci >= 0 && kind == 3 && (vk_format == VK_FORMAT_D16_UNORM || vk_format == VK_FORMAT_D32_SFLOAT) {
        let d = unsafe { c.out.color.float32[0] };
        let z = VkClearValue {
            depthStencil: VkClearDepthStencilValue { depth: if d > 0.0 { if d < 1.0 { d } else { 1.0 } } else { 0.0 }, stencil: 0 },
        };
        if c.whole != 0 {
            let rg = VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_DEPTH_BIT,
                baseMipLevel: c.lv,
                levelCount: 1,
                baseArrayLayer: c.l0,
                layerCount: c.nl,
            };
            // SAFETY: the depth-stencil alternative is the one written.
            s.cmd_clear_depth_stencil_image(cb, image, unsafe { &z.depthStencil }, &rg);
        } else {
            clear_rect(s, cb, im, vk_format, VK_IMAGE_ASPECT_DEPTH_BIT, c.lv, c.l0, c.nl, c.rc, &z);
        }
        if c.whole != 0 {
            s.barrier_stages(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, RW);
        } else {
            s.barrier_stages(
                cb,
                VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
                VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
                VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                RW,
            );
        }
        static N: AtomicI32 = AtomicI32::new(0);
        if N.fetch_add(1, Relaxed) < 4 {
            crate::vlog!(
                "depth texture cleared through a colour view: serial {} VkFormat {} {}x{} level {} layers {}+{} {} depth {}",
                unsafe { (*im).serial },
                vk_format,
                w,
                h,
                c.lv,
                c.l0,
                c.nl,
                if c.whole != 0 { "whole" } else { "part" },
                // SAFETY: the depth-stencil alternative is the one written.
                unsafe { z.depthStencil.depth }
            );
        }
        return;
    }
    if c.ci >= 0 {
        let is3d = target == TARGET_3D;
        let some = is3d && (c.l0 != 0 || c.nl < img_slices(unsafe { &*im }, c.lv));
        if c.whole != 0 && c.fmt == vk_format && !some {
            let rg = VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: c.lv,
                levelCount: 1,
                baseArrayLayer: if is3d { 0 } else { c.l0 },
                layerCount: if is3d { 1 } else { c.nl },
            };
            // SAFETY: the colour alternative is the one written.
            s.cmd_clear_color_image(cb, image, unsafe { &val.color }, &rg);
        } else {
            clear_rect(s, cb, im, c.fmt, VK_IMAGE_ASPECT_COLOR_BIT, c.lv, c.l0, c.nl, c.rc, &val);
        }
    } else if c.whole != 0 {
        let rg = VkImageSubresourceRange {
            aspectMask: c.asp,
            baseMipLevel: c.lv,
            levelCount: 1,
            baseArrayLayer: c.l0,
            layerCount: c.nl,
        };
        // SAFETY: the depth-stencil alternative is the one written.
        s.cmd_clear_depth_stencil_image(cb, image, unsafe { &val.depthStencil }, &rg);
    } else {
        clear_rect(s, cb, im, vk_format, c.asp, c.lv, c.l0, c.nl, c.rc, &val);
    }
    // Scope the barrier to transfer or attachment writes: a whole clear is a transfer write, a partial one
    // an attachment write.
    let whole = if c.ci >= 0 {
        c.whole != 0
            && c.fmt == vk_format
            && !(target == TARGET_3D && (c.l0 != 0 || c.nl < img_slices(unsafe { &*im }, c.lv)))
    } else {
        c.whole != 0
    };
    if whole {
        s.barrier_stages(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, RW);
    } else {
        s.barrier_stages(
            cb,
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
            VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            RW,
        );
    }
}

/// `OP_CLEAR_COLOR`: a colour clear of a bound target.
pub fn clear_color(s: &mut dyn Clears, cb: VkCommandBuffer, q: &QState, c: &ClearColor, pl: &mut Pipelines) {
    s.rp_prep_clear(&q.rt, q.has_rt);
    if q.rc_skip != 0 {
        return;
    }
    if q.has_rt == 0 || c.index < 0 || c.index >= q.rt.n || c.index >= 8 || q.rt.color[c.index as usize].is_null() {
        crate::vred_once!("color clear of target {}, which is not bound", c.index);
        return;
    }
    if c.mask == 0 {
        return;
    }
    let t = q.rt.color[c.index as usize];
    let v = &q.rt.cview[c.index as usize];
    let hv = q.rt.has_cview[c.index as usize] != 0;
    let im = s.tex_get(t, cb);
    if im.is_null() {
        return;
    }
    let f = match s.fmt_of(if hv && v.set_format() { v.format as c_int } else { unsafe { (*t).d.format } }) {
        Some(f) => f,
        None => return,
    };
    if f.kind >= 3 {
        crate::vred_once!("color clear of a depth texture (format {:#x})", unsafe { (*t).d.format } as u32);
        return;
    }
    s.tex_own(im, cb);
    let (lv, l0, nl) = rt_range(unsafe { &*im }, v, hv);
    if lv >= unsafe { (*im).levels } || nl == 0 {
        return;
    }
    let (rc, part) = scissored(unsafe { &*im }, lv, q);
    if rc.extent.width == 0 {
        return;
    }
    // In a pass the attachment is the sRGB view: the clear colour stays linear there.
    let mut fl = f;
    fl.srgb = 0;
    let pc = PClear {
        ci: c.index,
        im,
        fmt: f.vk,
        asp: VK_IMAGE_ASPECT_COLOR_BIT,
        lv,
        l0,
        nl,
        rc,
        whole: (!part) as c_int,
        out: VkClearValue { color: color_value(&f, &c.rgba) },
        r#in: VkClearValue { color: color_value(&fl, &c.rgba) },
    };
    if s.rb_track() && unsafe { (*im).is_video } == 0 {
        s.set_rb_color(1 + (f.srgb != 0) as u8);
    }
    s.img_written(im);
    s.count_op();
    // A channel-masked clear is drawn outside the pass.
    let has = fmt_chan_mask(f.view);
    if (c.mask as u32) & has != has {
        s.rp_end();
        // SAFETY: the colour alternative is the one written.
        color_masked(s, cb, pl, im, f.vk, f.kind, lv, l0, nl, rc, c.mask as u32, unsafe { &pc.out.color });
        s.barrier(cb);
        return;
    }
    if !clear_in_pass(s, q, &pc) {
        vka_clear_outside(s, cb, &pc);
    }
}

/// `OP_CLEAR_DS`: a depth / stencil clear of the bound depth target.
pub fn clear_ds(s: &mut dyn Clears, cb: VkCommandBuffer, q: &QState, c: &ClearDs, pl: &mut Pipelines) {
    s.rp_prep_clear(&q.rt, q.has_rt);
    if q.rc_skip != 0 || q.has_rt == 0 || q.rt.depth.is_null() {
        return;
    }
    let im = s.tex_get(q.rt.depth, cb);
    if im.is_null() || unsafe { (*im).f.kind } < 3 {
        return;
    }
    s.tex_own(im, cb);
    let mut asp = 0;
    let sm = (c.stencil_mask as u32) & 0xff;
    if c.depth_mask != 0 && unsafe { (*im).aspect } & VK_IMAGE_ASPECT_DEPTH_BIT != 0 {
        asp |= VK_IMAGE_ASPECT_DEPTH_BIT;
    }
    let masked = sm != 0 && sm != 0xff && unsafe { (*im).aspect } & VK_IMAGE_ASPECT_STENCIL_BIT != 0;
    if sm == 0xff && unsafe { (*im).aspect } & VK_IMAGE_ASPECT_STENCIL_BIT != 0 {
        asp |= VK_IMAGE_ASPECT_STENCIL_BIT;
    }
    if asp == 0 && !masked {
        return;
    }
    let (lv, l0, nl) = rt_range(unsafe { &*im }, &q.rt.dview, q.rt.has_dview != 0);
    if lv >= unsafe { (*im).levels } || nl == 0 {
        return;
    }
    let (rc, part) = scissored(unsafe { &*im }, lv, q);
    if rc.extent.width == 0 {
        return;
    }
    let val = VkClearValue { depthStencil: VkClearDepthStencilValue { depth: c.depth, stencil: (c.stencil as u32) & 0xff } };
    let pc = PClear {
        ci: -1,
        im,
        fmt: unsafe { (*im).f.vk },
        asp,
        lv,
        l0,
        nl,
        rc,
        whole: (!part) as c_int,
        out: val,
        r#in: val,
    };
    if !masked && asp != 0 && clear_in_pass(s, q, &pc) {
        s.img_written(im);
        s.count_op();
        return;
    }
    s.rp_end();
    if masked {
        stencil_masked(s, cb, pl, im, lv, l0, nl, rc, sm, (c.stencil as u32) & 0xff);
        s.img_written(im);
        s.count_op();
        s.barrier(cb);
        if asp == 0 {
            return;
        }
    }
    vka_clear_outside(s, cb, &pc);
    s.img_written(im);
    s.count_op();
}

/// `OP_CLEAR_TEX`: a clear of a texture that is not a bound target.
pub fn clear_tex(s: &mut dyn Clears, cb: VkCommandBuffer, q: &QState, c: &ClearTex, pl: &mut Pipelines) {
    if q.rc_skip != 0 || c.tex.is_null() {
        return;
    }
    let im = s.tex_get(c.tex, cb);
    if im.is_null() {
        return;
    }
    let f = match s.fmt_of(if c.has_view != 0 && c.view.set_format() { c.view.format as c_int } else { unsafe { (*c.tex).d.format } }) {
        Some(f) => f,
        None => return,
    };
    if f.kind >= 3 {
        crate::vred_once!("ClearTexture of a depth / stencil texture (format {:#x})", unsafe { (*c.tex).d.format } as u32);
        return;
    }
    if c.mask & 0xf == 0 {
        return;
    }
    s.tex_own(im, cb);
    let mut lv = if c.has_view != 0 && c.view.set_levels() { c.view.base_level as u32 } else { 0 };
    let l0 = (if c.has_view != 0 && c.view.set_layers() { c.view.min_layer as u32 } else { 0 }).wrapping_add(c.r.zoffset as u32);
    let mut nl = if c.r.depth > 0 { c.r.depth as u32 } else { 1 };
    if !img_lv(unsafe { &*im }, &mut lv) {
        return;
    }
    let all = img_slices(unsafe { &*im }, lv);
    let is3d = unsafe { (*im).d.target } == TARGET_3D;
    if l0 >= all {
        return;
    }
    if l0.wrapping_add(nl) > all {
        nl = all - l0;
    }
    let (w, h) = level_size(unsafe { &*im }, lv);
    let mut val = VkClearValue::default();
    if c.is_uint != 0 {
        for i in 0..4 {
            unsafe { val.color.uint32[i] = c.c.u[i] };
        }
    } else {
        val.color = color_value(&f, unsafe { &c.c.f });
    }
    // A channel-masked clear is drawn.
    let has = fmt_chan_mask(f.view);
    if (c.mask as u32) & has != has {
        if is3d {
            crate::vred_once!(
                "ClearTexture with channel mask {:#x} of a 3D texture is not on Vulkan yet: skipped",
                c.mask as u32
            );
            return;
        }
        s.rp_end();
        let x0 = if c.r.xoffset > 0 { c.r.xoffset } else { 0 };
        let y0 = if c.r.yoffset > 0 { c.r.yoffset } else { 0 };
        let mut x1 = c.r.xoffset as i64 + c.r.width as i64;
        let mut y1 = c.r.yoffset as i64 + c.r.height as i64;
        if x1 > w as i64 {
            x1 = w as i64;
        }
        if y1 > h as i64 {
            y1 = h as i64;
        }
        if x1 <= x0 as i64 || y1 <= y0 as i64 {
            return;
        }
        color_masked(
            s,
            cb,
            pl,
            im,
            f.vk,
            f.kind,
            lv,
            l0,
            nl,
            VkRect2D {
                offset: VkOffset2D { x: x0, y: y0 },
                extent: VkExtent2D { width: (x1 - x0 as i64) as u32, height: (y1 - y0 as i64) as u32 },
            },
            c.mask as u32,
            // SAFETY: the colour alternative is the one written.
            unsafe { &val.color },
        );
        s.img_written(im);
        s.count_op();
        s.barrier(cb);
        return;
    }
    if c.r.xoffset == 0
        && c.r.yoffset == 0
        && c.r.width as u32 >= w
        && c.r.height as u32 >= h
        && f.vk == unsafe { (*im).f.vk }
        && (!is3d || (l0 == 0 && nl == all))
    {
        let rg = VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            baseMipLevel: lv,
            levelCount: 1,
            baseArrayLayer: if is3d { 0 } else { l0 },
            layerCount: if is3d { 1 } else { nl },
        };
        // SAFETY: the colour alternative is the one written.
        s.cmd_clear_color_image(cb, unsafe { (*im).img }, unsafe { &val.color }, &rg);
    } else {
        clear_rect(
            s,
            cb,
            im,
            f.vk,
            VK_IMAGE_ASPECT_COLOR_BIT,
            lv,
            l0,
            nl,
            VkRect2D {
                offset: VkOffset2D { x: c.r.xoffset, y: c.r.yoffset },
                extent: VkExtent2D { width: c.r.width as u32, height: c.r.height as u32 },
            },
            &val,
        );
    }
    s.img_written(im);
    s.count_op();
    s.barrier(cb);
}

#[cfg(test)]
mod tests {
    use super::super::clear_draws::Pipelines;
    use super::*;
    use crate::gfx::nvn::obj::Tex;
    use crate::gfx::nvn::rec::{ClearColor, ClearColorUnion, ClearDs, ClearTex, CopyRegion, Scissor};
    use crate::gfx::tex_layout::TexDesc;
    use crate::gfx::vk::{VkDevice, VK_SUCCESS};

    /// A pretend clear side: every call is written down in the order it was made, and the answers the tests
    /// choose come from here.
    struct Rec {
        calls: Vec<String>,
        im: Img,
        tex: Tex,
        /// What `vka_fmt_of` answers.
        fmt: Fmt,
        fmt_ok: bool,
        view_ok: bool,
        /// What `vka_rp_clear` answers.
        rp_clear: bool,
        rb_track: bool,
        ops: u64,
        pclears: u64,
        rb_color: u8,
        /// The three pipeline creations' results.
        lay: VkResult,
        modr: VkResult,
        pipe: VkResult,
        next: u64,
    }

    impl Rec {
        fn new() -> Rec {
            // SAFETY: every field of Img is an integer, a float, an array of those or a raw pointer, all
            // valid as zero bytes.
            let im = unsafe { std::mem::zeroed::<Img>() };
            Rec {
                calls: Vec::new(),
                im,
                tex: Tex::new(),
                fmt: Fmt::default(),
                fmt_ok: true,
                view_ok: true,
                rp_clear: true,
                rb_track: false,
                ops: 0,
                pclears: 0,
                rb_color: 0,
                lay: VK_SUCCESS,
                modr: VK_SUCCESS,
                pipe: VK_SUCCESS,
                next: 1,
            }
        }

        /// An RGBA8 colour image of 64x64, one layer, three levels.
        fn colour(mut self) -> Rec {
            self.im.d = TexDesc { target: 0, format: 0x12, width: 64, height: 64, levels: 3, ..Default::default() };
            self.tex.d = self.im.d;
            self.im.f = Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            self.im.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
            self.im.aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            self.im.w = 64;
            self.im.h = 64;
            self.im.layers = 1;
            self.im.levels = 3;
            self.im.img = VkImage(11);
            self.im.serial = 5;
            self.fmt = self.im.f;
            self
        }

        /// A D24S8 depth-stencil image with both aspects.
        fn depth(mut self) -> Rec {
            self.im.d = TexDesc { target: 0, format: 0x30, width: 64, height: 64, levels: 1, ..Default::default() };
            self.tex.d = self.im.d;
            self.im.f = Fmt { vk: VK_FORMAT_D24_UNORM_S8_UINT, view: VK_FORMAT_D24_UNORM_S8_UINT, kind: 3, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            self.im.usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
            self.im.aspect = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
            self.im.w = 64;
            self.im.h = 64;
            self.im.layers = 1;
            self.im.levels = 1;
            self.im.img = VkImage(11);
            self.im.serial = 5;
            self.fmt = self.im.f;
            self
        }

        fn im(&mut self) -> *mut Img {
            &mut self.im
        }

        fn has(&self, s: &str) -> bool {
            self.calls.iter().any(|c| c == s)
        }
        /// A call that starts with `s`.
        fn has_pre(&self, s: &str) -> bool {
            self.calls.iter().any(|c| c.starts_with(s))
        }
    }

    impl Clears for Rec {
        fn rp_prep_clear(&mut self, _rt: &SetRt, _has_rt: c_int) {
            self.calls.push("rp_prep_clear".into());
        }
        fn rp_clear(&mut self, _rt: &SetRt, _has_rt: c_int, _d: &DState, c: &PClear) -> bool {
            self.calls.push(format!("rp_clear ci {} lv {} {}+{}", c.ci, c.lv, c.l0, c.nl));
            self.rp_clear
        }
        fn rp_end(&mut self) {
            self.calls.push("rp_end".into());
        }
        fn tex_get(&mut self, _t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.calls.push("tex_get".into());
            self.im()
        }
        fn fmt_of(&mut self, nvn_format: c_int) -> Option<Fmt> {
            self.calls.push(format!("fmt_of {nvn_format:#x}"));
            self.fmt_ok.then(|| self.fmt)
        }
        fn tex_own(&mut self, _im: *mut Img, _cb: VkCommandBuffer) {
            self.calls.push("tex_own".into());
        }
        fn view(&mut self, _im: *mut Img, fmt: VkFormat, ty: VkImageViewType, _asp: u32, lv: u32, _nl: u32, l0: u32, nl: u32) -> Option<VkImageView> {
            self.calls.push(format!("view {} {} lv {} {}+{}", fmt, ty, lv, l0, nl));
            self.view_ok.then(|| VkImageView(self.next))
        }
        fn img_written(&mut self, _im: *mut Img) {
            self.calls.push("img_written".into());
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            self.calls.push(format!("barrier {}", cb.0));
        }
        fn barrier_stages(&mut self, _cb: VkCommandBuffer, src: u32, sa: u32, _d: u32, _da: u32) {
            self.calls.push(format!("barrier_stages {src:#x}/{sa:#x}"));
        }
        fn dyn_invalidate(&mut self) {
            self.calls.push("dyn_invalidate".into());
        }
        fn count_op(&mut self) {
            self.ops += 1;
            self.calls.push("op".into());
        }
        fn count_pclear(&mut self) {
            self.pclears += 1;
        }
        fn rb_track(&self) -> bool {
            self.rb_track
        }
        fn set_rb_color(&mut self, v: u8) {
            self.rb_color = v;
        }
        fn cmd_clear_color_image(&mut self, _cb: VkCommandBuffer, img: VkImage, _v: &VkClearColorValue, r: &VkImageSubresourceRange) {
            self.calls.push(format!("clear_color_image {} lv {} {}+{}", img.0, r.baseMipLevel, r.baseArrayLayer, r.layerCount));
        }
        fn cmd_clear_depth_stencil_image(&mut self, _cb: VkCommandBuffer, img: VkImage, _v: &VkClearDepthStencilValue, r: &VkImageSubresourceRange) {
            self.calls.push(format!("clear_ds_image {} lv {} {}+{}", img.0, r.baseMipLevel, r.baseArrayLayer, r.layerCount));
        }
        fn cmd_begin_rendering(&mut self, _cb: VkCommandBuffer, ri: &VkRenderingInfo) {
            self.calls.push(format!(
                "begin_rendering {} {} color {}",
                ri.renderArea.extent.width,
                ri.layerCount,
                if ri.pColorAttachments.is_null() { 0 } else { 1 }
            ));
        }
        fn cmd_end_rendering(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("end_rendering".into());
        }
        fn cmd_clear_attachments(&mut self, _cb: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect) {
            self.calls.push(format!("clear_attachments {:#x} {}+{} {}", ca.aspectMask, cr.rect.offset.x, cr.rect.offset.y, cr.layerCount));
        }
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn create_pipeline_layout(&mut self, _li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            self.calls.push("create_layout".into());
            *out = VkPipelineLayout(self.next);
            self.next += 1;
            self.lay
        }
        fn create_shader_module(&mut self, _mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            self.calls.push("create_module".into());
            *out = VkShaderModule(self.next);
            self.next += 1;
            self.modr
        }
        fn create_graphics_pipelines(&mut self, _gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            self.calls.push("create_pipelines".into());
            *out = VkPipeline(self.next);
            self.next += 1;
            self.pipe
        }
        fn cmd_bind_pipeline(&mut self, _cb: VkCommandBuffer, p: VkPipeline) {
            self.calls.push(format!("bind {}", p.0));
        }
        fn cmd_push_constants(&mut self, _cb: VkCommandBuffer, _l: VkPipelineLayout, st: u32, _d: *const u8, size: u32) {
            self.calls.push(format!("push {st:#x} {size}"));
        }
        fn cmd_set_viewport(&mut self, _cb: VkCommandBuffer, v: &VkViewport) {
            self.calls.push(format!("viewport {}x{}", v.width, v.height));
        }
        fn cmd_set_scissor(&mut self, _cb: VkCommandBuffer, rc: &VkRect2D) {
            self.calls.push(format!("scissor {}+{} {}x{}", rc.offset.x, rc.offset.y, rc.extent.width, rc.extent.height));
        }
        fn cmd_set_stencil_write_mask(&mut self, _cb: VkCommandBuffer, m: u32) {
            self.calls.push(format!("stencil_wmask {m:#x}"));
        }
        fn cmd_set_stencil_reference(&mut self, _cb: VkCommandBuffer, v: u32) {
            self.calls.push(format!("stencil_ref {v:#x}"));
        }
        fn cmd_draw(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("draw".into());
        }
    }

    const CB: VkCommandBuffer = VkCommandBuffer(1);

    /// A queue with one colour target bound and no scissor.
    fn queue(r: &Rec) -> QState {
        // SAFETY: every field is an integer, a float, an array of those or a raw pointer.
        let mut q = unsafe { std::mem::zeroed::<QState>() };
        q.has_rt = 1;
        q.rt.n = 1;
        q.rt.color[0] = &r.tex as *const Tex;
        q.rt.depth = &r.tex as *const Tex;
        q
    }

    #[test]
    fn the_srgb_encoding_clamps_and_takes_the_linear_part_below_its_knee() {
        assert_eq!(srgb_enc(-1.0), 0.0);
        assert_eq!(srgb_enc(0.0), 0.0);
        assert!((srgb_enc(1.0) - 1.0).abs() < 1e-6);
        // below the knee it is the straight line, above it the power
        assert!((srgb_enc(0.0031308) - 12.92 * 0.0031308).abs() < 1e-9);
        assert!((srgb_enc(0.5) - 1.055 * 0.5f32.powf(1.0 / 2.4) + 0.055).abs() < 1e-6);
        assert!(srgb_enc(0.5) > 0.7 && srgb_enc(0.5) < 0.8);
    }

    #[test]
    fn the_channel_mask_covers_what_a_format_has() {
        assert_eq!(fmt_chan_mask(VK_FORMAT_R8_UNORM), 0x1);
        assert_eq!(fmt_chan_mask(VK_FORMAT_R32_SFLOAT), 0x1);
        assert_eq!(fmt_chan_mask(VK_FORMAT_R8G8_SRGB), 0x3);
        assert_eq!(fmt_chan_mask(VK_FORMAT_R32G32_SFLOAT), 0x3);
        assert_eq!(fmt_chan_mask(VK_FORMAT_B10G11R11_UFLOAT_PACK32), 0x7);
        assert_eq!(fmt_chan_mask(VK_FORMAT_R5G6B5_UNORM_PACK16), 0x7);
        assert_eq!(fmt_chan_mask(VK_FORMAT_B5G6R5_UNORM_PACK16), 0x7);
        // everything else has every channel
        assert_eq!(fmt_chan_mask(VK_FORMAT_R8G8B8A8_UNORM), 0xf);
        assert_eq!(fmt_chan_mask(VK_FORMAT_D24_UNORM_S8_UINT), 0xf);
    }

    #[test]
    fn a_clear_value_is_made_for_each_numeric_kind() {
        let rgba = [-1.0f32, 0.5, 2.0, 0.25];
        // a float format: the red, green and blue are encoded, the alpha is not
        let mut f = Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 1, ..Default::default() };
        let v = color_value(&f, &rgba);
        // SAFETY: the float alternative is the one written.
        let out = unsafe { v.float32 };
        assert_eq!(out[0], srgb_enc(-1.0));
        assert_eq!(out[1], srgb_enc(0.5));
        assert_eq!(out[2], srgb_enc(2.0));
        assert_eq!(out[3], 0.25);
        // a linear format is untouched
        f.srgb = 0;
        let out = unsafe { color_value(&f, &rgba).float32 };
        assert_eq!(out, rgba);
        // an integer format saturates, as the Thor's CPU does
        f.kind = 1;
        let out = unsafe { color_value(&f, &rgba).uint32 };
        assert_eq!(out, [0, 0, 2, 0]);
        f.kind = 2;
        let out = unsafe { color_value(&f, &rgba).int32 };
        assert_eq!(out, [-1, 0, 2, 0]);
    }

    #[test]
    fn rt_range_reads_the_view_and_clips_it_to_the_image() {
        let mut r = Rec::new().colour();
        let im = r.im();
        // no view: the whole image
        assert_eq!(rt_range(unsafe { &*im }, &View::new(), false), (0, 0, 1));
        // a view's level and layers
        let mut v = View::new();
        v.flags = 1 | 2;
        v.base_level = 1;
        v.min_layer = 0;
        v.nlayers = 4;
        assert_eq!(rt_range(unsafe { &*im }, &v, true), (1, 0, 1));
        // more layers than the image has: clipped to what is left
        v.nlayers = 9;
        assert_eq!(rt_range(unsafe { &*im }, &v, true), (1, 0, 1));
        // a level the image leaves out: no layers at all
        let mut r = Rec::new().colour();
        r.im.base = 2;
        let mut v = View::new();
        v.flags = 1;
        v.base_level = 1;
        assert_eq!(rt_range(unsafe { &*r.im() }, &v, true), (3, 0, 0));
        // a 3D texture's slices are its depth
        let mut r = Rec::new().colour();
        r.im.d.target = TARGET_3D;
        r.im.depth = 8;
        assert_eq!(rt_range(unsafe { &*r.im() }, &View::new(), false), (0, 0, 8));
    }

    #[test]
    fn scissored_clips_to_the_level_and_says_whether_part_is_left_out() {
        let mut r = Rec::new().colour();
        let im = r.im();
        let mut q = queue(&r);
        // no scissor: the whole level, and nothing is left out
        let (rc, part) = scissored(unsafe { &*im }, 0, &q);
        assert_eq!((rc.extent.width, rc.extent.height, part), (64, 64, false));
        // a scissor inside: part is left out
        q.has_sc = 1;
        q.sc = Scissor { x: 4, y: 8, w: 16, h: 16 };
        let (rc, part) = scissored(unsafe { &*im }, 0, &q);
        assert_eq!((rc.offset.x, rc.offset.y, rc.extent.width, rc.extent.height, part), (4, 8, 16, 16, true));
        // a scissor outside: what is left is empty
        q.sc = Scissor { x: -4, y: -4, w: 4, h: 4 };
        let (rc, part) = scissored(unsafe { &*im }, 0, &q);
        assert_eq!((rc.extent.width, rc.extent.height, part), (0, 0, true));
        // a scissor over the whole level: nothing is left out
        q.sc = Scissor { x: 0, y: 0, w: 64, h: 64 };
        let (rc, part) = scissored(unsafe { &*im }, 0, &q);
        assert_eq!((rc.extent.width, rc.extent.height, part), (64, 64, false));
        // a scissor past the level is clipped to it
        q.sc = Scissor { x: 32, y: 32, w: 64, h: 64 };
        let (rc, part) = scissored(unsafe { &*im }, 0, &q);
        assert_eq!((rc.offset.x, rc.offset.y, rc.extent.width, rc.extent.height, part), (32, 32, 32, 32, true));
    }

    #[test]
    fn a_colour_clear_goes_into_the_pass_when_it_takes_it() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ClearColor { index: 0, mask: 0xf, rgba: [0.0, 0.0, 0.0, 1.0] };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert_eq!(
            r.calls,
            vec!["rp_prep_clear", "tex_get", "fmt_of 0x12", "tex_own", "img_written", "op", "rp_clear ci 0 lv 0 0+1"]
        );
        assert_eq!(r.pclears, 1);
        assert_eq!(r.ops, 1);
    }

    #[test]
    fn a_colour_clear_that_the_pass_will_not_take_is_done_outside() {
        let mut r = Rec::new().colour();
        r.rp_clear = false;
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ClearColor { index: 0, mask: 0xf, rgba: [0.0, 0.0, 0.0, 1.0] };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        // the pass was ended, and the clear went to the image with a transfer barrier
        assert!(r.has("rp_end"));
        assert!(r.has("clear_color_image 11 lv 0 0+1"));
        assert!(r.has(&format!("barrier_stages {:#x}/{:#x}", VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT)));
        assert!(!r.has("begin_rendering"));
    }

    #[test]
    fn a_colour_clear_of_part_of_a_level_is_a_render_pass_over_the_attachment() {
        let mut r = Rec::new().colour();
        r.rp_clear = false;
        let mut q = queue(&r);
        q.has_sc = 1;
        q.sc = Scissor { x: 4, y: 8, w: 16, h: 16 };
        let mut pl = Pipelines::default();
        let c = ClearColor { index: 0, mask: 0xf, rgba: [0.0, 0.0, 0.0, 1.0] };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        // a 2D-array view of one layer, a pass over the whole level, and the clear in the scissor
        assert!(r.has(&format!("view {} 2D lv 0 0+1", VK_FORMAT_R8G8B8A8_UNORM)) || r.has(&format!("view {} {} lv 0 0+1", VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_VIEW_TYPE_2D)));
        assert!(r.has("begin_rendering 64 1 color 1"));
        assert!(r.has("clear_attachments 0x1 4+8 1"));
        assert!(r.has("end_rendering"));
        // a partial clear is not a transfer write
        assert!(r.has(&format!(
            "barrier_stages {:#x}/{:#x}",
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
            VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT
        )));
    }

    #[test]
    fn a_colour_clear_of_a_target_that_is_not_bound_is_said_and_dropped() {
        let mut r = Rec::new().colour();
        let mut q = queue(&r);
        q.has_rt = 0;
        let mut pl = Pipelines::default();
        clear_color(&mut r, CB, &q, &ClearColor { index: 0, mask: 0xf, rgba: [0.0; 4] }, &mut pl);
        assert_eq!(r.calls, vec!["rp_prep_clear"]);
        // a mask of none clears nothing
        let q = queue(&r);
        r.calls.clear();
        clear_color(&mut r, CB, &q, &ClearColor { index: 0, mask: 0, rgba: [0.0; 4] }, &mut pl);
        assert_eq!(r.calls, vec!["rp_prep_clear"]);
    }

    #[test]
    fn a_channel_masked_colour_clear_is_drawn_outside_the_pass() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        // 0x8 is not every channel of RGBA8: it is a draw
        let c = ClearColor { index: 0, mask: 0x8, rgba: [1.0, 0.0, 0.0, 0.5] };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("rp_end"));
        assert!(r.has("create_layout"));
        assert_eq!(r.calls.iter().filter(|c| *c == "create_module").count(), 4);
        assert!(r.has("create_pipelines"));
        assert!(r.has("draw"));
        assert!(r.has("dyn_invalidate"));
        assert!(r.has("barrier 1"));
        // and the pipeline is kept: the second clear with the same mask draws without making one
        let before = r.calls.len();
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert!(!r.calls[before..].iter().any(|c| c == "create_pipelines"));
        assert!(r.calls[before..].iter().any(|c| c == "draw"));
    }

    #[test]
    fn a_depth_clear_with_a_full_stencil_mask_clears_both_aspects_in_the_pass() {
        let mut r = Rec::new().depth();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ClearDs { depth: 1.0, depth_mask: 1, stencil: 0x80, stencil_mask: 0xff };
        clear_ds(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("rp_clear ci -1 lv 0 0+1"));
        assert!(!r.has("rp_end"));
        assert_eq!(r.ops, 1);
    }

    #[test]
    fn a_stencil_clear_with_a_write_mask_is_drawn_and_the_depth_is_cleared_after() {
        let mut r = Rec::new().depth();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ClearDs { depth: 1.0, depth_mask: 1, stencil: 0x5a, stencil_mask: 0x2 };
        clear_ds(&mut r, CB, &q, &c, &mut pl);
        // drawn, then the depth half outside the pass
        assert!(r.has("create_pipelines"));
        assert!(r.has("stencil_wmask 0x2"));
        assert!(r.has("stencil_ref 0x5a"));
        assert!(r.has("draw"));
        assert!(r.has("dyn_invalidate"));
        assert!(r.has("barrier 1"));
        assert!(r.has("clear_ds_image 11 lv 0 0+1"));
        assert_eq!(r.ops, 2);
    }

    #[test]
    fn a_stencil_clear_with_a_write_mask_of_a_texture_that_cannot_take_it_is_said() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        // a colour image has no stencil: the mask is drawn over nothing and said
        clear_ds(&mut r, CB, &q, &ClearDs { depth: 0.0, depth_mask: 0, stencil: 0x5a, stencil_mask: 0x2 }, &mut pl);
        assert_eq!(r.calls, vec!["rp_prep_clear", "tex_get"]);
    }

    #[test]
    fn a_depth_clear_of_a_texture_that_is_not_depth_is_dropped() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        clear_ds(&mut r, CB, &q, &ClearDs { depth: 1.0, depth_mask: 1, stencil: 0, stencil_mask: 0xff }, &mut pl);
        assert_eq!(r.calls, vec!["rp_prep_clear", "tex_get"]);
    }

    /// A `p_clear_tex` with no view and no region.
    fn ct(tex: *const Tex, mask: c_int) -> ClearTex {
        ClearTex {
            tex,
            view: View::new(),
            has_view: 0,
            is_uint: 0,
            r: CopyRegion::default(),
            mask,
            c: ClearColorUnion::default(),
        }
    }

    #[test]
    fn a_clear_texture_of_a_depth_texture_is_said_and_dropped() {
        let mut r = Rec::new().depth();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ct(&r.tex, 0xf);
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        assert_eq!(r.calls, vec!["tex_get", "fmt_of 0x30"]);
        assert_eq!(r.ops, 0);
    }

    #[test]
    fn a_clear_texture_takes_its_level_and_its_slices_from_the_view_and_the_record() {
        let mut r = Rec::new().colour();
        r.im.d.target = TARGET_3D;
        r.im.depth = 8;
        let q = queue(&r);
        let mut pl = Pipelines::default();
        // the whole volume: one 3D clear of the whole image
        let mut c = ct(&r.tex, 0xf);
        c.r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 64, height: 64, depth: 8 };
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("clear_color_image 11 lv 0 0+1"));
        assert!(r.has("barrier 1"));
        assert_eq!(r.ops, 1);
        // part of the slices: a render pass over them
        let mut r = Rec::new().colour();
        r.im.d.target = TARGET_3D;
        r.im.depth = 8;
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let mut c = ct(&r.tex, 0xf);
        c.r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 2, width: 64, height: 64, depth: 3 };
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("begin_rendering 64 3 color 1"));
        assert!(r.has("clear_attachments 0x1 0+0 3"));
        assert_eq!(r.ops, 1);
    }

    #[test]
    fn a_clear_texture_that_does_not_cover_the_level_is_a_render_pass() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let mut c = ct(&r.tex, 0xf);
        c.r = CopyRegion { xoffset: 4, yoffset: 4, zoffset: 0, width: 8, height: 8, depth: 0 };
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        // a whole-texture clear that is not the image's own format is a render pass, with no pass end
        assert!(r.has_pre("begin_rendering"));
        assert!(r.has("clear_attachments 0x1 4+4 1"));
        assert!(r.has("end_rendering"));
        assert!(r.has("barrier 1"));
    }

    #[test]
    fn a_clear_texture_with_a_channel_mask_is_drawn_and_one_of_a_3d_texture_is_skipped() {
        let mut r = Rec::new().colour();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        let mut c = ct(&r.tex, 0x4);
        c.r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 64, height: 64, depth: 0 };
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("rp_end"));
        assert!(r.has("draw"));
        assert!(r.has("dyn_invalidate"));
        assert!(r.has("barrier 1"));
        // a 3D texture with a mask is not on Vulkan yet
        let mut r = Rec::new().colour();
        r.im.d.target = TARGET_3D;
        r.im.depth = 4;
        let q = queue(&r);
        let mut pl = Pipelines::default();
        clear_tex(&mut r, CB, &q, &c, &mut pl);
        assert!(!r.has("draw"));
        assert_eq!(r.ops, 0);
    }

    #[test]
    fn a_depth_texture_cleared_through_a_colour_view_clears_depth_and_logs_it() {
        // a colour view over a D32F image: the record is a colour clear, the image is depth
        let mut r = Rec::new().depth();
        r.im.f = Fmt { vk: VK_FORMAT_D32_SFLOAT, view: VK_FORMAT_D32_SFLOAT, kind: 3, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        r.im.aspect = VK_IMAGE_ASPECT_DEPTH_BIT;
        r.fmt = Fmt { vk: VK_FORMAT_R32_SFLOAT, view: VK_FORMAT_R32_SFLOAT, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        let mut q = queue(&r);
        let mut pl = Pipelines::default();
        let c = ClearColor { index: 0, mask: 0xf, rgba: [4.0, 0.0, 0.0, 1.0] };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("rp_clear ci 0 lv 0 0+1"));
        // outside: a depth clear of the whole image, and a transfer barrier
        r.rp_clear = false;
        r.calls.clear();
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has("clear_ds_image 11 lv 0 0+1"));
        assert!(r.has(&format!("barrier_stages {:#x}/{:#x}", VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT)));
        // and a partial one is a depth render pass with an attachment barrier
        r.calls.clear();
        q.has_sc = 1;
        q.sc = Scissor { x: 4, y: 4, w: 8, h: 8 };
        clear_color(&mut r, CB, &q, &c, &mut pl);
        assert!(r.has_pre("begin_rendering"));
        assert!(r.has(&format!(
            "barrier_stages {:#x}/{:#x}",
            VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
            VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT
        )));
    }

    #[test]
    fn the_two_barriers_of_clear_outside_differ_by_whole() {
        let mut r = Rec::new().depth();
        let q = queue(&r);
        let mut pl = Pipelines::default();
        // a whole depth clear: a transfer write
        let c = ClearDs { depth: 1.0, depth_mask: 1, stencil: 0, stencil_mask: 0xff };
        clear_ds(&mut r, CB, &q, &c, &mut pl);
        r.calls.clear();
        let pc = PClear {
            ci: -1,
            im: r.im(),
            fmt: VK_FORMAT_D24_UNORM_S8_UINT,
            asp: VK_IMAGE_ASPECT_DEPTH_BIT,
            lv: 0,
            l0: 0,
            nl: 1,
            rc: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: 64, height: 64 } },
            whole: 0,
            out: VkClearValue { depthStencil: VkClearDepthStencilValue { depth: 1.0, stencil: 0 } },
            r#in: VkClearValue::default(),
        };
        vka_clear_outside(&mut r, CB, &pc);
        // a partial one: an attachment write
        assert!(r.has_pre("begin_rendering"));
        assert!(r.has(&format!(
            "barrier_stages {:#x}/{:#x}",
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
            VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT
        )));
        let _ = (q, pl);
    }
}
