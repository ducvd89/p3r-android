//! The CRT look: the picture drawn into the letterbox as a CRT shows it (`vka_present.c`,
//! `vka_present_crt.h`, `crt/crt.frag`). `DM_VK_CRT` (live; the launcher's Display › CRT filter):
//! 0 off, 1 scanlines, 2 a flat CRT (scanlines, an aperture-grille mask, a light vignette), 3 a curved
//! CRT, 4 a handheld LCD's dot matrix, 5 an LCD's subpixel columns (LCD3x). It replaces the present's
//! scaling step (the blit, the rotated copy or FSR), so it costs one full-screen pass with one bilinear
//! sample per pixel.

use super::fit::letterbox_turn;
use super::pass::{self, Ctx, Drv, Kit, Passes, LOOK_PUSH, BARS};
use super::crt_spv::CRT_FRAG;
use super::swapchain::NFRAME;
use crate::gfx::vk::*;
use crate::gfx::vka::Img;
use crate::{vka_env, vred, vlog};

/// `crt_mode`: the look, 1 to 5, or 0 when the switch is out of that range.
pub fn mode() -> i32 {
    let m = vka_env!("DM_VK_CRT", 0);
    if (1..=5).contains(&m) {
        m
    } else {
        0
    }
}

/// The looks as they are: scanlines over the height, scanline strength, mask strength, curvature;
/// vignette, brightness (to make up for the dark between the lines and stripes); dot matrix and LCD3x
/// (crt.frag's own looks: only the rows and curvature count; LCD3x's cells are 6 screen pixels on a
/// 1080-line picture, 2 per subpixel column).
pub const LOOKS: [[f32; 7]; 6] = [
    [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    [360.0, 0.55, 0.0, 0.0, 0.0, 1.20, 0.0],
    [270.0, 0.70, 0.30, 0.0, 0.20, 1.40, 0.0],
    [270.0, 0.70, 0.30, 0.035, 0.40, 1.45, 0.0],
    [270.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0],
    [180.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0],
];

/// The CRT look's state.
pub struct Crt {
    kit: Option<Kit>,
    pub pipe: VkPipeline,
    pub fmt: VkFormat,
    /// 0 new, 1 ready for a format, -1 failed for good.
    state: i32,
}

/// The state, for a test.
pub fn state_of(c: &Crt) -> i32 {
    c.state
}

impl Default for Crt {
    fn default() -> Self {
        Crt { kit: None, pipe: VkPipeline::NULL, fmt: 0, state: 0 }
    }
}

impl Crt {
    /// 1 = ready for `fmt`. A failure is logged once and leaves the present's own scaling.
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
            let kit = match Kit::make(d, LOOK_PUSH, NFRAME, &[(VK_FILTER_LINEAR, VK_FILTER_LINEAR)]) {
                Ok(k) => k,
                Err(r) => {
                    vred!("CRT: descriptor set, layout or sampler: {}; the picture is shown without it", r);
                    self.state = -1;
                    return false;
                }
            };
            self.kit = Some(kit);
        }
        let (kit, fns) = (self.kit.as_ref().unwrap(), p.fns(d).unwrap());
        if !self.pipe.is_null() {
            // a new swapchain format: no pass in flight
            d.queue_idle();
            d.destroy_pipeline(self.pipe);
            self.pipe = VkPipeline::NULL;
        }
        let mut pipe = VkPipeline::NULL;
        let r = pass::pipeline(d, fns, &super::fsr_spv::FSR_VERT, &CRT_FRAG, fmt, kit.lay, false, &mut pipe);
        if r != 0 {
            vred!("CRT: pipeline for format {}: {}", fmt, r);
            self.state = -1;
            return false;
        }
        self.pipe = pipe;
        self.fmt = fmt;
        self.state = 1;
        vlog!("CRT look on (DM_VK_CRT={})", mode());
        true
    }

    /// The texture's crop `[cx, cx + cw) x [cy, cy + ch)` drawn with the CRT look into
    /// `[dx, dx + dw) x [dy, dy + dh)` of swapchain image `idx`, the rest black. The barrier for the
    /// replay's writes is made here, after the view. 0 = nothing recorded: the caller scales as before.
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
            crate::vred_once!(
                "CRT: window texture serial {} (format {:#x}) has no view to sample: shown without it",
                unsafe { (*im).serial },
                unsafe { (*im).d.format }
            );
            return false;
        }
        d.barrier(cb);
        let kit = self.kit.as_ref().unwrap();
        kit.write(d, kit.sets[k as usize], kit.samp[0], src, VK_IMAGE_LAYOUT_GENERAL);
        let (v, m) = letterbox_turn(ctx.pre, ctx.ext, dx, dy, dw, dh);
        let pc = look_constants(&m, &LOOKS[mode() as usize], dw, dh, cx, cy, cw, ch, unsafe { (*im).w as f32 }, unsafe { (*im).h as f32 }, pass::origin_ll());
        onepass(d, cb, idx, self.pipe, kit.lay, kit.sets[k as usize], &pc, &v, ctx);
        true
    }
}

/// The push constants: `m` in words 0-5, then fourteen floats. `lines` is the look's own, limited to a
/// third of the picture's height and then at least 1.
pub fn look_constants(m: &[i32; 6], l: &[f32; 7], dw: i32, dh: i32, cx: i32, cy: i32, cw: i32, ch: i32, tw: f32, th: f32, origin_ll: bool) -> [u32; 20] {
    let mut lines = l[0];
    if lines > dh as f32 / 3.0 {
        lines = dh as f32 / 3.0;
    }
    if lines < 1.0 {
        lines = 1.0;
    }
    // one red, green and blue stripe over 3 pixels, 4 on a dense screen
    let mask_pitch = if dw >= 2400 || dh >= 1400 { 4.0 } else { 3.0 };
    let mut uv = [cx as f32 / tw, cy as f32 / th, cw as f32 / tw, ch as f32 / th];
    if origin_ll {
        // the window texture is stored bottom-up
        uv[1] = (cy + ch) as f32 / th;
        uv[3] = -uv[3];
    }
    let mut pc = [0u32; 20];
    for (i, &x) in m.iter().enumerate() {
        pc[i] = x as u32;
    }
    let f = [
        dw as f32,
        dh as f32,
        uv[0],
        uv[1],
        uv[2],
        uv[3],
        lines,
        l[1],
        l[2],
        l[3],
        l[4],
        l[5],
        mask_pitch,
        l[6],
    ];
    for (i, w) in f.iter().enumerate() {
        pc[6 + i] = w.to_bits();
    }
    pc
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [i32; 6] = [1, 0, 0, 1, 0, 0];

    /// The flat CRT on a 1920x1080 letterbox: 270 lines (a third of the height is 360, so they stay),
    /// a mask pitch of 3 and the look's own strengths.
    #[test]
    fn the_flat_crt_on_a_full_hd_letterbox() {
        let pc = look_constants(&ID, &LOOKS[2], 1920, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        assert_eq!(pc[0..6], [1, 0, 0, 1, 0, 0], "the turn's matrix, word for word");
        let f: Vec<f32> = pc[6..].iter().map(|&w| f32::from_bits(w)).collect();
        assert_eq!(f[0], 1920.0);
        assert_eq!(f[1], 1080.0);
        assert_eq!((f[2], f[3], f[4], f[5]), (0.0, 0.0, 1.0, 1.0), "the crop over the texture");
        assert_eq!(f[6], 270.0, "the look's own lines");
        assert_eq!((f[7], f[8], f[9], f[10], f[11]), (0.70, 0.30, 0.0, 0.20, 1.40));
        assert_eq!(f[12], 3.0, "one stripe over 3 pixels");
        assert_eq!(f[13], 0.0);
    }

    /// A 2400 wide letterbox is dense enough for a mask pitch of 4.
    #[test]
    fn a_dense_screen_gets_four() {
        let pc = look_constants(&ID, &LOOKS[2], 2400, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        assert_eq!(f32::from_bits(pc[6 + 12]), 4.0);
        // and a tall one too
        let pc = look_constants(&ID, &LOOKS[2], 1920, 1440, 0, 0, 1920, 1440, 1920.0, 1440.0, false);
        assert_eq!(f32::from_bits(pc[6 + 12]), 4.0);
    }

    /// The lines are limited to a third of the picture's height, and then at least 1.
    #[test]
    fn the_lines_are_limited() {
        // 360 lines over 600 pixels: a third is 200, so they are cut to it
        let pc = look_constants(&ID, &LOOKS[1], 1920, 600, 0, 0, 1920, 600, 1920.0, 600.0, false);
        assert_eq!(f32::from_bits(pc[6 + 6]), 200.0);
        // exactly a third stays
        let pc = look_constants(&ID, &LOOKS[1], 1920, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        assert_eq!(f32::from_bits(pc[6 + 6]), 360.0);
        // and a look with no lines of its own is raised to one
        let pc = look_constants(&ID, &LOOKS[0], 1920, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        assert_eq!(f32::from_bits(pc[6 + 6]), 1.0);
    }

    /// A lower-left origin: the window texture is stored bottom-up, so the v offset is the crop's top
    /// and its scale is negated.
    #[test]
    fn the_uv_from_the_bottom() {
        let pc = look_constants(&ID, &LOOKS[2], 1920, 1080, 0, 100, 1920, 540, 1920.0, 1080.0, true);
        let f: Vec<f32> = pc[6..].iter().map(|&w| f32::from_bits(w)).collect();
        assert_eq!(f[3], (100.0 + 540.0) / 1080.0);
        assert_eq!(f[5], -(540.0 / 1080.0));
    }

    /// The table is the C's, digit by digit.
    #[test]
    fn the_looks_table() {
        assert_eq!(LOOKS[0], [0.0; 7]);
        assert_eq!(LOOKS[1], [360.0, 0.55, 0.0, 0.0, 0.0, 1.20, 0.0]);
        assert_eq!(LOOKS[2], [270.0, 0.70, 0.30, 0.0, 0.20, 1.40, 0.0]);
        assert_eq!(LOOKS[3], [270.0, 0.70, 0.30, 0.035, 0.40, 1.45, 0.0]);
        assert_eq!(LOOKS[4], [270.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);
        assert_eq!(LOOKS[5], [180.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0]);
    }
}

/// One covering-triangle pass into the viewport `v` of swapchain image `idx`, the rest cleared black
/// (the bars), the image left ready to present.
pub fn onepass(d: &mut dyn Drv, cb: VkCommandBuffer, idx: u32, pipe: VkPipeline, lay: VkPipelineLayout, set: VkDescriptorSet, pc: &[u32], v: &VkViewport, ctx: &Ctx) {
    let sc = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: ctx.ext };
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
    d.cmd_bind_pipeline(cb, pipe);
    d.cmd_bind_descriptor_sets(cb, lay, 0, &[set]);
    d.cmd_push_constants(cb, lay, VK_SHADER_STAGE_FRAGMENT_BIT, pc);
    d.cmd_set_viewport(cb, v);
    d.cmd_set_scissor(cb, &sc);
    d.cmd_draw(cb);
    d.cmd_end_rendering(cb);
    d.img_barrier(cb, img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
}