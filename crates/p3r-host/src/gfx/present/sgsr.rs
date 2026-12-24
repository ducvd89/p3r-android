//! SGSR 1 in the present: the picture scaled up into the letterbox with Qualcomm's Snapdragon Game
//! Super Resolution 1 (`vka_present.c`, `vka_present_sgsr.h`, `sgsr/sgsr_present.frag`).
//! `DM_VK_PRESENT_SGSR=1` (live; the launcher's Upscaler "SGSR 1") replaces the blit, the rotated copy
//! or FSR when the picture is scaled up: one full-screen pass, its own sharpening, no intermediate image.
//! Below the CRT look, above FSR. Its shader is BSD-3-Clause.
//!
//! A failure sets [`SGSR_FAILED`], which makes [`super::fsr::wanted`] true while SGSR is asked for: FSR 1
//! is the upscale the SGSR 1 choice had before.

use super::crt::onepass;
use super::fit::letterbox_turn;
use super::pass::{self, Ctx, Drv, Kit, Passes, LOOK_PUSH};
use super::sgsr_spv::SGSR_PRESENT_FRAG;
use super::swapchain::NFRAME;
use crate::gfx::vk::*;
use crate::gfx::vka::Img;
use crate::{vka_env, vred, vlog};

/// `sgsr_wanted`.
pub fn wanted() -> bool {
    vka_env!("DM_VK_PRESENT_SGSR", 0) != 0
}

/// The SGSR 1 state.
pub struct Sgsr {
    kit: Option<Kit>,
    pub pipe: VkPipeline,
    pub fmt: VkFormat,
    /// 0 new, 1 ready for a format, -1 failed for good.
    state: i32,
}

/// The state, for a test.
pub fn state_of(s: &Sgsr) -> i32 {
    s.state
}

impl Default for Sgsr {
    fn default() -> Self {
        Sgsr { kit: None, pipe: VkPipeline::NULL, fmt: 0, state: 0 }
    }
}

impl Sgsr {
    /// 1 = ready for `fmt`. A failure is logged once, sets [`super::fsr::SGSR_FAILED`] and leaves FSR 1.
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
                    vred!("SGSR 1: descriptor set, layout or sampler: {}; FSR 1 instead", r);
                    self.state = -1;
                    super::fsr::SGSR_FAILED.store(true, std::sync::atomic::Ordering::Relaxed);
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
        let r = pass::pipeline(d, fns, &super::fsr_spv::FSR_VERT, &SGSR_PRESENT_FRAG, fmt, kit.lay, false, &mut pipe);
        if r != 0 {
            vred!("SGSR 1: pipeline for format {}: {}", fmt, r);
            self.state = -1;
            super::fsr::SGSR_FAILED.store(true, std::sync::atomic::Ordering::Relaxed);
            vred!("SGSR 1: no pipeline: FSR 1 instead");
            return false;
        }
        self.pipe = pipe;
        self.fmt = fmt;
        self.state = 1;
        vlog!("SGSR 1 upscale on (Snapdragon Game Super Resolution 1, BSD-3-Clause)");
        true
    }

    /// The texture's crop `[cx, cx + cw) x [cy, cy + ch)` scaled with SGSR 1 into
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
                "SGSR 1: window texture serial {} (format {:#x}) has no view to sample: scaled without it",
                unsafe { (*im).serial },
                unsafe { (*im).d.format }
            );
            return false;
        }
        d.barrier(cb);
        let kit = self.kit.as_ref().unwrap();
        kit.write(d, kit.sets[k as usize], kit.samp[0], src, VK_IMAGE_LAYOUT_GENERAL);
        let (v, m) = letterbox_turn(ctx.pre, ctx.ext, dx, dy, dw, dh);
        let (tw, th) = unsafe { ((*im).w as f32, (*im).h as f32) };
        let pc = sgsr_constants(&m, dw, dh, cx, cy, cw, ch, tw, th, pass::origin_ll());
        onepass(d, cb, idx, self.pipe, kit.lay, kit.sets[k as usize], &pc, &v, ctx);
        true
    }
}

/// The push constants: `m` in words 0-5, then fourteen floats ending in SGSR's ViewportInfo.
pub fn sgsr_constants(m: &[i32; 6], dw: i32, dh: i32, cx: i32, cy: i32, cw: i32, ch: i32, tw: f32, th: f32, origin_ll: bool) -> [u32; 20] {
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
    let f = [dw as f32, dh as f32, uv[0], uv[1], uv[2], uv[3], 1.0 / tw, 1.0 / th, tw, th, 0.0, 0.0, 0.0, 0.0];
    for (i, w) in f.iter().enumerate() {
        pc[6 + i] = w.to_bits();
    }
    pc
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [i32; 6] = [1, 0, 0, 1, 0, 0];

    /// A 1920x1080 picture into a 1920x1080 letterbox: the size, the crop over the texture and the
    /// texture's own size and reciprocals, then SGSR's four zeroes.
    #[test]
    fn sgsr_at_the_same_size() {
        let pc = sgsr_constants(&ID, 1920, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        assert_eq!(pc[0..6], [1, 0, 0, 1, 0, 0]);
        let f: Vec<f32> = pc[6..].iter().map(|&w| f32::from_bits(w)).collect();
        assert_eq!((f[0], f[1]), (1920.0, 1080.0));
        assert_eq!((f[2], f[3], f[4], f[5]), (0.0, 0.0, 1.0, 1.0));
        assert_eq!((f[6], f[7]), (1.0 / 1920.0, 1.0 / 1080.0));
        assert_eq!((f[8], f[9]), (1920.0, 1080.0));
        assert_eq!(&f[10..], &[0.0, 0.0, 0.0, 0.0], "ViewportInfo");
    }

    /// Scaled to a 2400 wide letterbox: the crop still covers the whole texture, and the size is the
    /// letterbox's.
    #[test]
    fn sgsr_scaled_up() {
        let pc = sgsr_constants(&ID, 2400, 1080, 0, 0, 1920, 1080, 1920.0, 1080.0, false);
        let f: Vec<f32> = pc[6..].iter().map(|&w| f32::from_bits(w)).collect();
        assert_eq!((f[0], f[1]), (2400.0, 1080.0));
        assert_eq!((f[2], f[3], f[4], f[5]), (0.0, 0.0, 1.0, 1.0));
    }

    /// A lower-left origin: the v offset is the crop's top and its scale is negated.
    #[test]
    fn sgsr_uv_from_the_bottom() {
        let pc = sgsr_constants(&ID, 1920, 1080, 0, 100, 1920, 540, 1920.0, 1080.0, true);
        let f: Vec<f32> = pc[6..].iter().map(|&w| f32::from_bits(w)).collect();
        assert_eq!(f[3], (100.0 + 540.0) / 1080.0);
        assert_eq!(f[5], -(540.0 / 1080.0));
    }
}