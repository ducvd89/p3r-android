//! The dynamic state of a draw from the NVN state and the open pass: viewport, scissor, the box the
//! draws write, rasterizer, depth, stencil, bias, restart and the feedback loop.

use super::area;
use super::dynst::{DynCmd, Set};
use super::pass::Pass;
use super::unplaced::hex;
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::obj::{face, front_face, polygon_mode};
use crate::gfx::nvn::rec::Scissor;
use crate::gfx::vk::*;
use crate::{vlog, vred_once};

/// `NVNindexType`.
const INDEX_UNSIGNED_BYTE: i32 = 0;
const INDEX_UNSIGNED_SHORT: i32 = 1;
/// `NVNpolygonOffsetEnable`.
const OFFSET_POINT: u32 = 1;
const OFFSET_LINE: u32 = 2;
const OFFSET_FILL: u32 = 4;
/// The viewport swizzle that only flips y.
const SWIZZLE_Y_FLIP: u32 = 0x100;

/// Fragment shaders whose feedback loop was said. Valid as zero bytes.
pub struct Feedback {
    seen: [u64; 16],
    n: usize,
}

/// What the state reads beside the NVN state and the pass.
#[derive(Clone, Copy)]
pub struct Env {
    /// The window origin is lower left (`vka_origin_ll`).
    pub origin_ll: bool,
    /// The submitting queue's raster origin (`vka_queue_origin_ll`).
    pub queue_origin_ll: bool,
    pub depth_bias_clamp: bool,
    /// `VK_EXT_attachment_feedback_loop_dynamic_state`.
    pub fb_loop: bool,
}

/// Both faces culled with the rasterizer on: the draw produces nothing.
pub fn all_culled(d: &DState) -> bool {
    d.poly.cull() as i32 == face::FRONT_AND_BACK && d.rast_discard == 0
}

/// The viewport. The shaders' clip space is y up with the origin upper left: flipped for a lower-left
/// window origin and for the y-flip swizzle, then given a negative height.
pub fn viewport(d: &DState, full_w: u32, full_h: u32, origin_ll: bool) -> VkViewport {
    let has = d.has_vp != 0;
    let (vx, mut vy, mut vw, mut vh) = if has { (d.vp[0][0], d.vp[0][1], d.vp[0][2], d.vp[0][3]) } else { (0.0, 0.0, full_w as f32, full_h as f32) };
    if origin_ll {
        vy += vh;
        vh = -vh;
    }
    let sw = d.vp_sw[0];
    let word = u32::from_le_bytes(sw);
    if word == SWIZZLE_Y_FLIP {
        vy += vh;
        vh = -vh;
    } else if word != 0 {
        vred_once!("viewport swizzle {},{},{},{} not implemented (drawn unswizzled)", sw[0], sw[1] ^ 2, sw[2] ^ 4, sw[3] ^ 6);
    }
    // not `clamp`: a NaN passes through, as the comparisons leave it
    let unit = |v: f32| {
        if v < 0.0 {
            0.0
        } else if v > 1.0 {
            1.0
        } else {
            v
        }
    };
    if vw == 0.0 {
        vw = 1.0;
    }
    if vh == 0.0 {
        vh = 1.0;
    }
    VkViewport { x: vx, y: vy + vh, width: vw, height: -vh, minDepth: unit(d.dr[0]), maxDepth: unit(d.dr[1]) }
}

/// The scissor inside the pass's render area; `None`: empty, nothing is drawn. `sc`: the scissor the
/// game set, when it set one.
pub fn scissor(d: &DState, sc: Option<&Scissor>, render_area: VkRect2D) -> Option<VkRect2D> {
    let Some(sc) = sc.filter(|_| d.rast_discard == 0) else { return Some(render_area) };
    let (x0, y0, mut x1, mut y1) = area::scissor(sc);
    x1 = x1.min(i64::from(render_area.extent.width));
    y1 = y1.min(i64::from(render_area.extent.height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(VkRect2D { offset: VkOffset2D { x: x0 as i32, y: y0 as i32 }, extent: VkExtent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } })
}

/// Grows the box the pass's draws write (the alias copies at the pass's end cover it) by this draw's
/// viewport cut to its scissor. A geometry shader may write anywhere.
pub fn track_box(pass: &mut Pass, has_gs: bool, rast_discard: bool, vp: &VkViewport, scr: &VkRect2D) {
    if pass.nci == 0 || pass.bc_full || rast_discard {
        return;
    }
    if has_gs {
        pass.bc_full = true;
        return;
    }
    let vx0 = if vp.width >= 0.0 { vp.x } else { vp.x + vp.width };
    let vx1 = if vp.width >= 0.0 { vp.x + vp.width } else { vp.x };
    let vy0 = if vp.height >= 0.0 { vp.y } else { vp.y + vp.height };
    let vy1 = if vp.height >= 0.0 { vp.y + vp.height } else { vp.y };
    let (mut x0, mut x1) = (vx0.floor() as i64, vx1.ceil() as i64);
    let (mut y0, mut y1) = (vy0.floor() as i64, vy1.ceil() as i64);
    x0 = x0.max(i64::from(scr.offset.x));
    y0 = y0.max(i64::from(scr.offset.y));
    x1 = x1.min(i64::from(scr.offset.x) + i64::from(scr.extent.width));
    y1 = y1.min(i64::from(scr.offset.y) + i64::from(scr.extent.height));
    x0 = x0.max(0);
    y0 = y0.max(0);
    x1 = x1.min(i64::from(pass.full_w));
    y1 = y1.min(i64::from(pass.full_h));
    if x1 > x0 && y1 > y0 {
        pass.bc_x0 = pass.bc_x0.min(x0 as u32);
        pass.bc_y0 = pass.bc_y0.min(y0 as u32);
        pass.bc_x1 = pass.bc_x1.max(x1 as u32);
        pass.bc_y1 = pass.bc_y1.max(y1 as u32);
    }
}

fn compare_op(f: u32) -> u32 {
    if (1..=8).contains(&f) {
        f - 1
    } else {
        VK_COMPARE_OP_ALWAYS as u32
    }
}

fn stencil_op_of(o: u32) -> u32 {
    if (1..=8).contains(&o) {
        o - 1
    } else {
        VK_STENCIL_OP_KEEP as u32
    }
}

fn strip_or_fan(topo: VkPrimitiveTopology) -> bool {
    matches!(
        topo,
        VK_PRIMITIVE_TOPOLOGY_LINE_STRIP
            | VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP
            | VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN
            | VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY
            | VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY
    )
}

/// What the draw brings to [`apply`].
pub struct Call<'a> {
    pub scissor: Option<&'a Scissor>,
    pub topo: VkPrimitiveTopology,
    /// The index type of an indexed draw.
    pub itype: Option<i32>,
    pub has_gs: bool,
    /// The aspects this draw samples at an attached level of its own pass (`vka_tex_fb_loop_take`).
    pub fbl_seen: u32,
    /// The pixel shader's key, 0 without one.
    pub fs_key: u64,
}

/// What [`apply`] answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Applied {
    /// Every setter ran: restart is as said.
    Done { restart: bool },
    /// The scissor is empty. The viewport is set; the draw returns and nothing is counted.
    Empty,
}

/// Sets the draw's dynamic state, only what changed, in the order of the calls.
pub fn apply<C: DynCmd>(mut set: Set<'_, C>, d: &DState, pass: &mut Pass, env: Env, said: &mut Feedback, call: &Call) -> Applied {
    let vp = viewport(d, pass.full_w, pass.full_h, env.origin_ll);
    set.viewport(vp);
    let Some(scr) = scissor(d, call.scissor, pass.area) else { return Applied::Empty };
    set.scissor(scr);
    track_box(pass, call.has_gs, d.rast_discard != 0, &vp, &scr);

    let cull = d.poly.cull() as i32;
    set.cull_mode(match cull {
        face::FRONT => VK_CULL_MODE_FRONT_BIT,
        face::BACK => VK_CULL_MODE_BACK_BIT,
        face::FRONT_AND_BACK => VK_CULL_MODE_FRONT_AND_BACK,
        _ => VK_CULL_MODE_NONE,
    } as u32);
    let ccw = (d.poly.front() as i32 == front_face::CCW) != env.queue_origin_ll;
    set.front_face(if ccw { VK_FRONT_FACE_COUNTER_CLOCKWISE } else { VK_FRONT_FACE_CLOCKWISE } as u32);
    set.topology(call.topo as u32);
    let hd = pass.df != VK_FORMAT_UNDEFINED;
    let hs = pass.sf != VK_FORMAT_UNDEFINED;
    set.depth_test(u32::from(hd && d.ds.dt() != 0));
    set.depth_write(u32::from(hd && d.ds.dt() != 0 && d.ds.dw() != 0));
    set.depth_compare(compare_op(d.ds.df()));
    set.depth_bounds_test(0);
    set.stencil_test(u32::from(hs && d.ds.st() != 0));
    set.stencil_op([
        stencil_op_of(d.ds.fail_f()),
        stencil_op_of(d.ds.zpass_f()),
        stencil_op_of(d.ds.zfail_f()),
        compare_op(d.ds.sf_f()),
        stencil_op_of(d.ds.fail_b()),
        stencil_op_of(d.ds.zpass_b()),
        stencil_op_of(d.ds.zfail_b()),
        compare_op(d.ds.sf_b()),
    ]);
    set.stencil_masks([d.st_vmask[0], d.st_vmask[1], d.st_wmask[0], d.st_wmask[1], d.st_ref[0], d.st_ref[1]]);
    let bias_bit = match d.poly.mode() as i32 {
        polygon_mode::POINT => OFFSET_POINT,
        polygon_mode::LINE => OFFSET_LINE,
        _ => OFFSET_FILL,
    };
    let bias = d.poly.offset_en() & bias_bit != 0;
    set.depth_bias_enable(u32::from(bias));
    set.depth_bias([
        if bias { d.po.units } else { 0.0 },
        if bias && env.depth_bias_clamp { d.po.clamp } else { 0.0 },
        if bias { d.po.factor } else { 0.0 },
    ]);
    set.rasterizer_discard(u32::from(d.rast_discard != 0));
    set.blend_constants(d.blend_color);
    set.line_width();

    // Vulkan restarts only strips and fans, and only at the all-ones index
    let restart = call.itype.is_some() && d.restart.on != 0 && strip_or_fan(call.topo);
    if let Some(itype) = call.itype.filter(|_| restart) {
        let all = match itype {
            INDEX_UNSIGNED_BYTE => 0xff,
            INDEX_UNSIGNED_SHORT => 0xffff,
            _ => 0xffff_ffff,
        };
        if d.restart.index != all {
            vred_once!("primitive restart index {} is not the all-ones index Vulkan restarts at", hex(u64::from(d.restart.index)));
        }
    }
    set.primitive_restart(u32::from(restart));

    if env.fb_loop {
        feedback(&mut set, pass, said, call);
    }
    set.done();
    Applied::Done { restart }
}

/// A draw that samples a level its own pass draws into announces the feedback loop: the colour aspect
/// whenever a colour attachment is sampled, depth only when the draw writes depth. After one that did
/// both, the depth aspect stays for every depth-writing draw of the pass.
fn feedback<C: DynCmd>(set: &mut Set<'_, C>, pass: &mut Pass, said: &mut Feedback, call: &Call) {
    let (color, depth) = (VK_IMAGE_ASPECT_COLOR_BIT as u32, VK_IMAGE_ASPECT_DEPTH_BIT as u32);
    let depth_written = set.dy.dw != 0;
    let own = (call.fbl_seen & color) | if call.fbl_seen & depth != 0 && depth_written { depth } else { 0 };
    if own & depth != 0 {
        pass.dloop = true;
    }
    if own != 0 {
        let key = call.fs_key;
        if !said.seen[..said.n].contains(&key) && said.n < said.seen.len() {
            said.seen[said.n] = key;
            said.n += 1;
            let what = if own & color == 0 {
                "depth"
            } else if own & depth != 0 {
                "colour and depth"
            } else {
                "colour"
            };
            vlog!(
                "feedback loop: fragment {key:016x} samples its pass's own {what} attachment ({} x {}): the pass is announced as a feedback loop ({} shaders so far; a tiling driver renders it in system memory)",
                pass.area.extent.width, pass.area.extent.height, said.n
            );
        }
    }
    set.feedback_loop(own | if pass.dloop && depth_written { depth } else { 0 });
}

#[cfg(test)]
mod tests;
