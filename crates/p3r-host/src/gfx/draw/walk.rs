//! Each stage's bindings, walked once a draw or dispatch, and what is asked of the walk before the pass and
//! the descriptors: the images written, the colour attachments stored to, the integer views a pipeline has
//! to be retyped for.

use super::area;
use super::dynst::Dy;
use super::pass::Later;
use super::table::{Walk, DESC_MAX};
use crate::gfx::bind::{vka_walk, what, ReadFn, Res};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::shader::types::{Shader, TexKey, NSTAGE};
use crate::gfx::vka::Img;
use std::ffi::c_void;

const BF_RW_ATOMIC: u8 = 1 | 2;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;
const STAGE_BINDINGS: u64 = 64;
const MOD_BASE: i32 = 0;

/// The shader modules of each NVN stage, null where the draw has none.
pub type Stages = [*mut Shader; NSTAGE];

/// Walks every stage's binding records into `walk`.
///
/// # Safety
/// Every non-null shader is made and alive; `rd` may be called with `ctx`.
pub unsafe fn walk_all(walk: &mut Walk, d: &DState, sh: &Stages, sb_align: u64, rd: ReadFn, ctx: *mut c_void) {
    // SAFETY: the caller's contract; a made shader has its library open.
    unsafe { walk_with(walk, d, sh, |s| u32::from((*s.lib).header().ssbo_align), sb_align, rd, ctx) }
}

/// [`walk_all`] with the storage alignment of a shader's library given by `align`.
///
/// # Safety
/// As [`walk_all`], and `align` may be called with every non-null shader.
pub unsafe fn walk_with(walk: &mut Walk, d: &DState, sh: &Stages, align: impl Fn(&Shader) -> u32, sb_align: u64, rd: ReadFn, ctx: *mut c_void) {
    // Target 9: its times of the walk and of the whole draw are taken around this call.
    walk.has_rw_img = false;
    for st in 0..NSTAGE {
        walk.n[st] = 0;
        walk.pool[st] = 0;
        if sh[st].is_null() {
            continue;
        }
        // SAFETY: a made shader: its entry and records are readable; the arrays hold `DESC_MAX` results
        // and 200 bytes of reason.
        unsafe {
            let s = &*sh[st];
            walk.n[st] = vka_walk(
                &d.b,
                st as i32,
                s.e,
                s.b,
                align(s),
                sb_align,
                rd,
                ctx,
                walk.r[st].as_mut_ptr(),
                DESC_MAX as i32,
                &mut walk.pool[st],
                walk.why[st].as_mut_ptr().cast(),
                walk.why[st].len(),
            );
        }
        // the render pass keeps a stored colour only when there is such a write
        if !walk.has_rw_img && !(st == 1 && d.rast_discard != 0) {
            walk.has_rw_img = walk.results(st).iter().any(written_img);
        }
    }
}

/// A storage image of a texture that the shader writes.
fn written_img(r: &Res) -> bool {
    r.what == what::IMG && r.flags & BF_RW_ATOMIC != 0 && r.tid > 0
}

/// The colour attachments the next draw writes by rasterization.
///
/// # Safety
/// A non-null fragment shader is made and alive.
pub unsafe fn rast_colors(sh: &Stages, d: &DState) -> u8 {
    // SAFETY: the caller's contract.
    let fs = unsafe { sh[1].as_ref() }.and_then(|s| {
        // SAFETY: a made shader's entry is readable.
        unsafe { s.e.as_ref() }.map(|e| (e.fout_mask, s.fcomp))
    });
    area::draw_rast_colors(d.rast_discard != 0, fs, d.chmask.mask)
}

/// The colour attachments (of the first `n` of `catt`) whose image a stage writes by image stores. `img`:
/// the image of a texture ID (`vka_tex_id_img`), null when it has none.
pub fn img_alias_colors(walk: &Walk, sh: &Stages, d: &DState, catt: &[*mut Img; 8], n: usize, mut img: impl FnMut(i32) -> *mut Img) -> u8 {
    let mut m = 0;
    if n == 0 {
        return 0;
    }
    for (st, s) in sh.iter().enumerate() {
        if s.is_null() || (st == 1 && d.rast_discard != 0) || walk.n[st] <= 0 {
            continue;
        }
        for r in walk.results(st).iter().filter(|r| written_img(r)) {
            let wi = img(r.tid);
            if wi.is_null() {
                continue;
            }
            for (i, &c) in catt.iter().take(n).enumerate() {
                if c == wi {
                    m |= 1 << i;
                }
            }
        }
    }
    m
}

/// Whether the draw writes memory: a storage buffer or image it writes, raw global stores (their write
/// log), a geometry shader's claimed writes.
///
/// # Safety
/// A non-null geometry shader is made and alive.
pub unsafe fn draw_writes(walk: &Walk, sh: &Stages, d: &DState) -> bool {
    // SAFETY: the caller's contract.
    if unsafe { sh[2].as_ref() }.is_some_and(|gs| gs.gs_fx > 0) {
        return true;
    }
    for (st, s) in sh.iter().enumerate() {
        if s.is_null() || (st == 1 && d.rast_discard != 0) {
            continue;
        }
        // a walk that failed may write
        if walk.n[st] < 0 {
            return true;
        }
        if walk.results(st).iter().any(|r| r.flags & BF_RW_ATOMIC != 0 || r.what == what::GMEM_LOG) {
            return true;
        }
    }
    false
}

/// What [`tex_masks`] asks of a shader and the texture tables.
pub trait Masks {
    /// `vka_shader_tex_range`.
    fn range(&mut self, s: *mut Shader) -> i32;
    /// `vka_tex_id_class_rec`: 0 float, 1 uint, 2 sint.
    fn class(&mut self, tid: i32) -> i32;
    /// Whether `vka_shader_tex_module` makes a module for `key`.
    fn module(&mut self, s: *mut Shader, key: &TexKey) -> bool;
}

fn texture_like(w: u8) -> bool {
    w == what::TEX || w == what::IMG || w == what::TBUF
}

/// A graphics stage's float textures, images and texel buffers bound to integer views: `tu` / `ts` get, per
/// module range, the bindings the pipeline's module is to be retyped for, and the walk's results for those
/// bindings ask for views of the integer class. A binding that is also read as float, or as both integer
/// classes, is left alone, and so is a stage whose module the rewrite refuses.
pub fn tex_masks(walk: &mut Walk, sh: &Stages, tu: &mut [u64; 5], ts: &mut [u64; 5], api: &mut impl Masks) {
    for st in [0, 1, 2, 3, 4, 6, 7] {
        let s = sh[st];
        if s.is_null() {
            continue;
        }
        let rg = api.range(s);
        if !(0..5).contains(&rg) {
            continue;
        }
        let rg = rg as usize;
        let n = usize::try_from(walk.n[st]).unwrap_or(0);
        let r = &mut walk.r[st][..n];
        let lo = rg as u64 * STAGE_BINDINGS;
        let in_range = |b: u16| u64::from(b) >= lo && u64::from(b) < lo + STAGE_BINDINGS;
        let (mut um, mut sm, mut fm) = (0u64, 0u64, 0u64);
        for x in r.iter() {
            if !texture_like(x.what) || x.tid == 0 || x.dim & (DIM_SINT | DIM_UINT) != 0 {
                continue;
            }
            // combined, sampled, storage image, uniform and storage texel buffer
            if !matches!(x.desc, 1..=5) || !in_range(x.binding) {
                continue;
            }
            let c = api.class(x.tid);
            let bit = 1u64 << (u64::from(x.binding) - lo);
            // an array binding keeps its float type
            if x.elem != 0 {
                fm |= bit;
            }
            match c {
                1 => um |= bit,
                2 => sm |= bit,
                _ => fm |= bit,
            }
        }
        let mixed = (um & sm) | ((um | sm) & fm);
        um &= !mixed;
        sm &= !mixed;
        if um | sm == 0 {
            continue;
        }
        let key = TexKey { variant: MOD_BASE, vin_u: 0, vin_s: 0, fout_u: 0, fout_s: 0, tex_u: um, tex_s: sm };
        if !api.module(s, &key) {
            continue;
        }
        tu[rg] |= um;
        ts[rg] |= sm;
        for x in r.iter_mut() {
            if texture_like(x.what) && in_range(x.binding) && (um | sm) >> (u64::from(x.binding) - lo) & 1 != 0 {
                x.dim |= if um >> (u64::from(x.binding) - lo) & 1 != 0 { DIM_UINT } else { DIM_SINT };
            }
        }
    }
}

/// What opening a pass asks of the draw being recorded (target 2's [`Later`]).
pub struct PassLater<'a, F> {
    pub walk: &'a Walk,
    pub sh: &'a Stages,
    pub d: &'a DState,
    /// The dynamic state the command buffer holds.
    pub dy: &'a mut Dy,
    /// `vka_tex_id_img` in the submission's command buffer.
    pub img: F,
}

impl<F: FnMut(i32) -> *mut Img> Later for PassLater<'_, F> {
    fn has_rw_img(&mut self) -> bool {
        self.walk.has_rw_img
    }

    fn rast_colors(&mut self) -> u8 {
        // SAFETY: the draw's shaders are alive while it is recorded.
        unsafe { rast_colors(self.sh, self.d) }
    }

    fn img_alias_colors(&mut self, catt: &[*mut Img; 8], n: usize) -> u8 {
        img_alias_colors(self.walk, self.sh, self.d, catt, n, &mut self.img)
    }

    fn fbl_pass_begin(&mut self) {
        self.dy.fbl_pass_begin();
    }

    fn ds_forget(&mut self) {
        self.dy.ds_forget();
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    //! The real calls.

    use super::*;
    use crate::gfx::shader::modules;

    pub struct Live;

    impl Masks for Live {
        fn range(&mut self, s: *mut Shader) -> i32 {
            modules::tex_range(s) as i32
        }

        fn class(&mut self, tid: i32) -> i32 {
            crate::gfx::tex::memo::class_rec(tid)
        }

        fn module(&mut self, s: *mut Shader, key: &TexKey) -> bool {
            !modules::tex_module(s, key).is_null()
        }
    }
}

#[cfg(test)]
mod tests;
