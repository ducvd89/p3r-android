//! The NVN state a queue keeps between submissions (`vka.h`): `vka_dstate`, and the two records' shapes
//! the draw and clear paths pass around it.
//!
//! `vka_state_op` in `vka_draw.c` fills a [`DState`] from the state records; `vka_draw` reads it. The
//! bindings themselves are [`BindState`] (`vka_bind.h`), already mirrored in [`crate::gfx::bind`].

use crate::gfx::bind::{BindState, Range};
use crate::gfx::tex_layout::TexDesc;
use crate::gfx::vka::Img;
use crate::gfx::vk::{VkClearValue, VkFormat, VkImageAspectFlags, VkRect2D};
use super::obj::{BlendSt, ChMaskSt, ColorSt, DsSt, MsSt, PolySt, Prog, VaSt, VsSt};
use super::rec::{CopyRegion, PolyOffset, PrimRestart};
use std::ffi::c_int;
use std::mem::{offset_of, size_of};

/// The NVN stages: 0 vertex, 1 fragment, 2 geometry, 3 and 4 tessellation, 5 compute, 6 task, 7 mesh.
pub const NSTAGE: usize = crate::gfx::bind::NSTAGE;
/// Texture slots of a stage: combined 0-127, separate 128-255.
pub const NTEX: usize = crate::gfx::bind::NTEX;
/// A stage's storage buffer slots.
pub const NBUF_SLOT: usize = 16;
/// A stage's separate sampler slots.
pub const NSAMP: usize = 128;
/// A stage's image slots.
pub const NIMG: usize = 32;
/// Viewports and vertex attributes.
pub const NVP: usize = 16;
/// Colour targets.
pub const NRT: usize = 8;

/// `vka_dstate`: the NVN state of one queue, as `nvn_mtl.m`'s S keeps it between submissions.
#[repr(C)]
pub struct DState {
    pub b: BindState,
    /// The program bound per graphics stage (NVN stage bits; [5] unused, [6] / [7] NVN2's task and mesh),
    /// and the compute program.
    pub bst: [*const Prog; NSTAGE],
    pub cprog: *const Prog,
    pub blend: [BlendSt; NRT],
    pub color: ColorSt,
    pub chmask: ChMaskSt,
    pub ms: MsSt,
    pub poly: PolySt,
    pub ds: DsSt,
    pub attr: [VaSt; NVP],
    pub nattr: c_int,
    pub stream: [VsSt; NVP],
    pub nstream: c_int,
    pub vbuf: [Range; NVP],
    pub st_vmask: [u32; 2],
    pub st_wmask: [u32; 2],
    pub st_ref: [u32; 2],
    pub po: PolyOffset,
    pub vp: [[f32; 4]; NVP],
    pub dr: [f32; 2],
    pub has_vp: c_int,
    pub depth_clamp: c_int,
    pub vp_sw: [[u8; 4]; NVP],
    pub blend_color: [f32; 4],
    pub alpha_ref: f32,
    pub restart: PrimRestart,
    pub rast_discard: c_int,
    pub inited: c_int,
    /// Raised by every state record but a uniform buffer bind.
    pub bind_gen: u32,
    /// Uniform buffer slots bound since the open run's last draw, a bit per slot.
    pub ubo_dirty: [u32; NSTAGE],
    /// Stamps of what a state record last changed, so a draw can tell an input it derived from is
    /// unchanged without comparing it.
    pub s_vfmt: u64,
    pub s_vbuf: u64,
    pub s_ssbo: [u64; NSTAGE],
    pub s_tex: [u64; NSTAGE],
    pub s_push: u64,
}

impl DState {
    /// `vka_dstate_reset`: NVN's defaults. `stamp` is `vka_stamp`, a value never 0 and never given twice.
    pub fn reset(&mut self, mut stamp: impl FnMut() -> u64) {
        // SAFETY: every field is an integer, a float, an array of those or a raw pointer, all valid as zero
        // bytes. In place: the state is 32 KB, too much for a copy on a game thread's stack.
        unsafe { std::ptr::write_bytes(self, 0, 1) };
        self.inited = 1;
        for (i, b) in self.blend.iter_mut().enumerate() {
            *b = BlendSt::new(i as u32);
        }
        self.color = ColorSt::new();
        self.chmask = ChMaskSt::new();
        self.poly = PolySt::new();
        self.ds = DsSt::new();
        self.st_vmask = [0xff; 2];
        self.st_wmask = [0xff; 2];
        self.dr[1] = 1.0;
        self.b.samples = 1;
        self.s_vfmt = stamp();
        self.s_vbuf = stamp();
        self.s_push = stamp();
        for st in 0..NSTAGE {
            self.s_ssbo[st] = stamp();
            self.s_tex[st] = stamp();
        }
    }

    /// A zeroed state: what `memset(d, 0, sizeof *d)` at the start of the reset leaves.
    #[cfg(test)]
    fn zeroed() -> DState {
        // SAFETY: every field is an integer, a float, an array of those or a raw pointer, all valid as
        // zero bytes.
        unsafe { std::mem::zeroed::<DState>() }
    }
}

/// `vka_pclear`: a clear of a bound target, as the draw path's clears and `vka_clear_outside` take it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PClear {
    /// The colour target, or -1 for depth / stencil.
    pub ci: c_int,
    pub im: *mut Img,
    pub fmt: VkFormat,
    pub asp: VkImageAspectFlags,
    pub lv: u32,
    pub l0: u32,
    pub nl: u32,
    pub rc: VkRect2D,
    /// The whole level is cleared: no partial clear.
    pub whole: c_int,
    /// The value outside a pass, and the one for the attachment inside one.
    pub out: VkClearValue,
    pub r#in: VkClearValue,
}

/// `vka_dl_taa`: the game's own TAA compute — the reversed depth, the clip-to-previous-clip matrix in
/// rows and this frame's jitter in NDC.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DlTaa {
    pub depth: *mut Img,
    pub m: [f32; 16],
    pub jc: [f32; 2],
}

const _: () = {
    assert!(size_of::<DState>() == 32496);
    assert!(offset_of!(DState, b) == 0 && offset_of!(DState, bst) == 31272 && offset_of!(DState, cprog) == 31336);
    assert!(offset_of!(DState, blend) == 31344 && offset_of!(DState, color) == 31408 && offset_of!(DState, chmask) == 31412);
    assert!(offset_of!(DState, ms) == 31416 && offset_of!(DState, poly) == 31428 && offset_of!(DState, ds) == 31432);
    assert!(offset_of!(DState, attr) == 31440 && offset_of!(DState, nattr) == 31504 && offset_of!(DState, stream) == 31508);
    assert!(offset_of!(DState, nstream) == 31636 && offset_of!(DState, vbuf) == 31640);
    assert!(offset_of!(DState, st_vmask) == 31896 && offset_of!(DState, st_wmask) == 31904 && offset_of!(DState, st_ref) == 31912);
    assert!(offset_of!(DState, po) == 31920 && offset_of!(DState, vp) == 31932 && offset_of!(DState, dr) == 32188);
    assert!(offset_of!(DState, has_vp) == 32196 && offset_of!(DState, depth_clamp) == 32200 && offset_of!(DState, vp_sw) == 32204);
    assert!(offset_of!(DState, blend_color) == 32268 && offset_of!(DState, alpha_ref) == 32284 && offset_of!(DState, restart) == 32288);
    assert!(offset_of!(DState, rast_discard) == 32296 && offset_of!(DState, inited) == 32300 && offset_of!(DState, bind_gen) == 32304);
    assert!(offset_of!(DState, ubo_dirty) == 32308 && offset_of!(DState, s_vfmt) == 32344 && offset_of!(DState, s_vbuf) == 32352);
    assert!(offset_of!(DState, s_ssbo) == 32360 && offset_of!(DState, s_tex) == 32424 && offset_of!(DState, s_push) == 32488);
    assert!(offset_of!(PClear, ci) == 0 && offset_of!(PClear, im) == 8 && offset_of!(PClear, fmt) == 16);
    assert!(offset_of!(PClear, asp) == 20 && offset_of!(PClear, lv) == 24 && offset_of!(PClear, l0) == 28 && offset_of!(PClear, nl) == 32);
    assert!(offset_of!(PClear, rc) == 36 && offset_of!(PClear, whole) == 52 && offset_of!(PClear, out) == 56 && offset_of!(PClear, r#in) == 72);
    assert!(size_of::<PClear>() == 88);
    assert!(size_of::<DlTaa>() == 80 && offset_of!(DlTaa, depth) == 0 && offset_of!(DlTaa, m) == 8 && offset_of!(DlTaa, jc) == 72);
    // the shapes the state is made of
    assert!(size_of::<CopyRegion>() == 24);
    assert!(size_of::<TexDesc>() == 40);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_state_holds_nvn_s_defaults() {
        let mut d = DState::zeroed();
        let mut n = 0u64;
        d.reset(|| {
            n += 1;
            n
        });
        assert_eq!(d.inited, 1);
        for (i, b) in d.blend.iter().enumerate() {
            assert_eq!(b.target(), i as u32);
            assert_eq!(b.src_rgb(), crate::gfx::nvn::obj::blend_func::ONE as u32);
            assert_eq!(b.dst_rgb(), crate::gfx::nvn::obj::blend_func::ZERO as u32);
        }
        assert_eq!(d.color.logic_op(), crate::gfx::nvn::obj::logic_op::COPY as u32);
        assert_eq!(d.color.alpha_func(), crate::gfx::nvn::obj::alpha_func::ALWAYS as u32);
        assert_eq!(d.chmask.mask, 0xffff_ffff);
        assert_eq!(d.poly.cull(), crate::gfx::nvn::obj::face::NONE as u32);
        assert_eq!(d.ds.dw(), 1);
        assert_eq!(d.ds.df(), crate::gfx::nvn::obj::depth_func::LESS as u32);
        assert_eq!(d.st_vmask, [0xff, 0xff]);
        assert_eq!(d.st_wmask, [0xff, 0xff]);
        assert_eq!(d.st_ref, [0, 0]);
        assert_eq!(d.dr, [0.0, 1.0]);
        assert_eq!(d.b.samples, 1);
        // every stamp is taken, and none is zero
        assert_ne!(d.s_vfmt, 0);
        assert_ne!(d.s_vbuf, 0);
        assert_ne!(d.s_push, 0);
        for st in 0..NSTAGE {
            assert_ne!(d.s_ssbo[st], 0);
            assert_ne!(d.s_tex[st], 0);
        }
        assert_eq!(n as usize, 3 + 2 * NSTAGE);
        // and the rest is zero, as the memset leaves it
        assert_eq!(d.nattr, 0);
        assert_eq!(d.nstream, 0);
        assert_eq!(d.has_vp, 0);
        assert_eq!(d.depth_clamp, 0);
        assert_eq!(d.rast_discard, 0);
        assert_eq!(d.bind_gen, 0);
        assert!(d.cprog.is_null() && d.bst[0].is_null());
    }

    #[test]
    fn a_reset_clears_what_was_bound() {
        let mut d = DState::zeroed();
        d.inited = 1;
        d.bind_gen = 7;
        d.nattr = 4;
        d.blend[0].set_src_rgb(9);
        d.reset(|| 1);
        assert_eq!(d.bind_gen, 0);
        assert_eq!(d.nattr, 0);
        assert_eq!(d.blend[0].src_rgb(), crate::gfx::nvn::obj::blend_func::ONE as u32);
    }
}