//! The graphics pipeline key of a draw, from the open pass, the state and the pixel shader's library
//! record, and the rule for which draws do not wait for a background pipeline.

use super::fmt::{adv_blend, blend_factor, blend_op, is_src1, topo_class, zero_src1};
use super::pass::Pass;
use super::unplaced::{Cause, COUNTS};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::obj::{alpha_func, logic_op, polygon_mode, BlendSt};
use crate::gfx::pso::key::{Att, GKey};
use crate::gfx::pso::state::{FS_RETYPE, MOD_BASE, MOD_UINT, MOD_UINT_MIXED};
use crate::gfx::vk::*;
use crate::vred;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// `DMSH_VK_MOD_DUAL`: output 1 as the second source.
const MOD_DUAL: i32 = 3;
/// `DMSH_VK_F_ALPHA_TEST`: the entry has the alpha function constant.
const F_ALPHA_TEST: u16 = 2048;
/// `DMSH_VK_TYPE_*`.
const TYPE_FLOAT: u32 = 0;
const TYPE_SINT: u32 = 1;
const TYPE_UINT: u32 = 2;

/// `Pass::ckind`.
const KIND_UINT: u8 = 1;
const KIND_SINT: u8 = 2;

/// What the device and the clip convention give the key.
#[derive(Clone, Copy)]
pub struct Caps {
    pub fill_lines: bool,
    pub depth_clamp: bool,
    pub logic_op: bool,
    pub dual_src: bool,
    /// Depth is -1..1 (`!vka_depth_zero()`).
    pub gl_depth: bool,
}

/// What the key reads of the pixel shader and its library entry.
#[derive(Clone, Copy)]
pub struct Fs {
    pub key: u64,
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub fout_types: u16,
    pub flags: u16,
    /// The components of each output the shader writes.
    pub fcomp: [u8; 8],
}

fn src1(b: &BlendSt) -> bool {
    [b.src_rgb(), b.dst_rgb(), b.src_a(), b.dst_a()].iter().any(|&f| is_src1(f as i32))
}

/// Fills the parts of `k` that the pass, the state and the pixel shader decide. `k` starts as
/// [`GKey::ZERO`] with the texture class masks already in it; the vertex input is written afterwards.
/// `has_module(variant)`: the library has that module of the pixel shader. `retyped(uint, sint)`: the
/// base module's float outputs at those targets could be retyped as integers.
#[allow(clippy::too_many_arguments)]
pub fn fill(k: &mut GKey, pass: &Pass, d: &DState, topo: VkPrimitiveTopology, caps: Caps, fs: Option<&Fs>, mut has_module: impl FnMut(i32) -> bool, retyped: impl FnOnce(u32, u32) -> bool) {
    let ncolor = (pass.ncolor as usize).min(8);
    k.ncolor = pass.ncolor as u8;
    k.samples = pass.samples as u8;
    k.dfmt = pass.df as u32;
    k.sfmt = pass.sf as u32;
    k.topo = topo_class(topo) as u8;
    let mode = d.poly.mode() as i32;
    k.poly_mode = if mode == polygon_mode::LINE && caps.fill_lines {
        VK_POLYGON_MODE_LINE
    } else if mode == polygon_mode::POINT && caps.fill_lines {
        VK_POLYGON_MODE_POINT
    } else {
        VK_POLYGON_MODE_FILL
    } as u8;
    k.depth_clamp = u8::from(d.depth_clamp != 0 && caps.depth_clamp);
    k.a2c = u8::from(d.ms.a2c != 0);
    if d.color.logic_op() != logic_op::COPY as u32 && caps.logic_op {
        k.logic_en = 1;
        k.logic_op = d.color.logic_op() as u8;
    }
    k.gl_depth = u8::from(caps.gl_depth);
    let fs = if d.rast_discard != 0 { None } else { fs };

    // UINT when every target the shader writes is a UINT attachment, UINT_MIXED when the UINT ones are
    // exactly its uint mask, DUAL when target 0 blends with a second-source factor, else the base
    let (mut umask, mut amask) = (0u32, 0u32);
    for i in 0..ncolor {
        if pass.cf[i] != 0 {
            amask |= 1 << i;
            if pass.ckind[i] == KIND_UINT {
                umask |= 1 << i;
            }
        }
    }
    let mut variant = MOD_BASE;
    if let Some(fs) = fs {
        let fm = u32::from(fs.fout_mask);
        if umask & fm != 0 && umask & fm == amask & fm && has_module(i32::from(MOD_UINT)) {
            variant = i32::from(MOD_UINT);
        } else if umask & fm != 0 && u32::from(fs.uint_mask) == umask & fm && has_module(i32::from(MOD_UINT_MIXED)) {
            variant = i32::from(MOD_UINT_MIXED);
        } else if d.color.blend_en() & 1 != 0 && caps.dual_src && has_module(MOD_DUAL) && src1(&adv_blend(d.blend[0])) {
            variant = MOD_DUAL;
        }
        if fs.flags & F_ALPHA_TEST != 0 && d.color.alpha_func() != alpha_func::ALWAYS as u32 {
            k.alpha_func = d.color.alpha_func() as u8;
        }
    }
    // No library variant for a float output into an integer attachment: the base module with those
    // outputs retyped as integer vectors of their bits. A module the rewrite refuses is not used, and
    // UINT_MIXED / DUAL keep their variant.
    if let Some(fs) = fs.filter(|_| variant == MOD_BASE) {
        let (mut fu, mut fsm) = (0u32, 0u32);
        for i in 0..ncolor {
            if pass.cf[i] != 0
                && (pass.ckind[i] == KIND_UINT || pass.ckind[i] == KIND_SINT)
                && fs.fout_mask >> i & 1 != 0
                && u32::from(fs.fout_types) >> (2 * i) & 3 == TYPE_FLOAT
            {
                if pass.ckind[i] == KIND_UINT {
                    fu |= 1 << i;
                } else {
                    fsm |= 1 << i;
                }
            }
        }
        if fu | fsm != 0 && retyped(fu, fsm) {
            variant = i32::from(FS_RETYPE);
        }
    }
    k.fs_variant = variant as u8;
    // no geometry shader of this game writes memory: no claim
    k.gs_fx = 0;

    let mut src1_used = false;
    for i in 0..ncolor {
        k.cfmt[i] = pass.cf[i] as u32;
        if pass.cf[i] == 0 {
            continue;
        }
        let m = (d.chmask.mask >> (4 * i) & 0xf) as u8;
        let mut written = fs.is_some_and(|f| f.fout_mask >> i & 1 != 0);
        let mut out_cls = match fs {
            None => TYPE_FLOAT,
            Some(f) if variant == i32::from(MOD_UINT) || (variant == i32::from(MOD_UINT_MIXED) && f.uint_mask >> i & 1 != 0) => TYPE_UINT,
            Some(f) => u32::from(f.fout_types) >> (2 * i) & 3,
        };
        let att_cls = match pass.ckind[i] {
            KIND_UINT => TYPE_UINT,
            KIND_SINT => TYPE_SINT,
            _ => TYPE_FLOAT,
        };
        if variant == i32::from(FS_RETYPE) && out_cls == TYPE_FLOAT && att_cls != TYPE_FLOAT {
            out_cls = att_cls; // retyped in the module
        }
        if written && out_cls != att_cls {
            // Vulkan leaves a class mismatch undefined: the target is not written
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 4 {
                let name = |c| match c {
                    TYPE_FLOAT => "float",
                    TYPE_SINT => "sint",
                    _ => "uint",
                };
                vred!("fragment shader {:016x} writes a {} output to a {} target {i}: that target is not written", fs.map_or(0, |f| f.key), name(out_cls), name(att_cls));
            }
            written = false;
        }
        // outputs, and components of an output, the shader does not write leave the target as it was
        let comps = fs.map_or(0, |f| f.fcomp[i]);
        k.att[i].mask = if written { m & comps } else { 0 };
        if written && d.color.blend_en() >> i & 1 != 0 && att_cls == TYPE_FLOAT {
            let mut b = adv_blend(d.blend[i]);
            if variant != MOD_DUAL && src1(&b) {
                // no second source: it reads as zero
                src1_used = true;
                b.set_src_rgb(zero_src1(b.src_rgb() as i32) as u32);
                b.set_dst_rgb(zero_src1(b.dst_rgb() as i32) as u32);
                b.set_src_a(zero_src1(b.src_a() as i32) as u32);
                b.set_dst_a(zero_src1(b.dst_a() as i32) as u32);
            }
            // the blended target keeps the whole channel mask
            k.att[i] = Att {
                en: 1,
                src: blend_factor(b.src_rgb() as i32) as u8,
                dst: blend_factor(b.dst_rgb() as i32) as u8,
                op: blend_op(b.eq_rgb() as i32) as u8,
                srca: blend_factor(b.src_a() as i32) as u8,
                dsta: blend_factor(b.dst_a() as i32) as u8,
                opa: blend_op(b.eq_a() as i32) as u8,
                mask: m,
            };
            // ONE, ZERO, ADD means the source, but on Adreno ZERO times a NaN in the target is NaN, so
            // such a NaN outlives every copy over it: drawn without blending, and sharing the pipelines
            // of an unblended target
            let (one, zero, add) = (VK_BLEND_FACTOR_ONE as u8, VK_BLEND_FACTOR_ZERO as u8, VK_BLEND_OP_ADD as u8);
            let a = k.att[i];
            if a.src == one && a.dst == zero && a.op == add && a.srca == one && a.dsta == zero && a.opa == add {
                k.att[i] = Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: m & comps };
            }
        }
    }
    if src1_used {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            vred!("fragment shader {:016x}: a SRC1 blend factor with no dual-source module (MOD_DUAL; add its key to the profile's dual_want.tsv) or no dualSrcBlend: the second source reads as zero", fs.map_or(0, |f| f.key));
        }
    }
}

/// Why a draw's missing pipeline is made on the frame path (`vkps_why`): 0 = it is not, and the draw
/// is skipped until a background thread has made it. The draws whose result the game keeps must not be
/// skipped: a small target (luminance, exposure, lookup tables, a cube map's captures) or memory
/// writes.
pub const WHY_SMALL: i32 = 1;
pub const WHY_WRITES: i32 = 2;
/// A small target's side at most, and that of each layer of a layered one.
const SMALL_PX: u32 = 64;
const LAYERED_PX: u32 = 128;

/// `writes`: the shaders write memory, or the rasterizer is off. `w`, `h`: the pass's target (0: not
/// known). `layers`: the pass's layers (0 or 1: one).
pub fn why(writes: bool, w: u32, h: u32, layers: u32) -> i32 {
    let px = if layers > 1 { LAYERED_PX } else { SMALL_PX };
    if w != 0 && h != 0 && w <= px && h <= px {
        WHY_SMALL
    } else if writes {
        WHY_WRITES
    } else {
        0
    }
}

/// The `count` a pipeline made now is logged with: -1 for an indirect draw and a multi-draw.
pub fn now_count(ind: u64, mdi_cnt: u64, count: i32) -> i64 {
    if ind != 0 || mdi_cnt != 0 {
        -1
    } else {
        i64::from(count)
    }
}

/// The draw's pipeline once the lookup answered `p`: a missing one a background thread is to make is
/// made now when [`why`] says so. `None`: the skip is counted (warm, or the pipeline's refusal) and the
/// draw returns. `pending` is asked only for a missing pipeline; `now(why, count, w, h)` makes it.
#[allow(clippy::too_many_arguments)]
pub fn pipeline(
    p: VkPipeline,
    pending: impl FnOnce() -> bool,
    writes: impl FnOnce() -> bool,
    pass: &Pass,
    count: i64,
    now: impl FnOnce(i32, i64, u32, u32) -> VkPipeline,
) -> Option<VkPipeline> {
    let mut p = p;
    let mut warm = p.is_null() && pending();
    if p.is_null() {
        let (w, h) = (pass.full_w, pass.full_h);
        let why = why(writes(), w, h, pass.layers);
        if why != 0 {
            p = now(why, count, w, h);
            warm = false; // none now: refused
        }
    }
    if p.is_null() {
        COUNTS.skip();
        if warm {
            COUNTS.skip_warm();
        } else {
            COUNTS.skip_device(Cause::Pipeline);
        }
        return None;
    }
    Some(p)
}

#[cfg(test)]
mod tests;
