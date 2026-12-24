//! The pure rules of the render pass (`vka_draw.c`, `vka_imgstore.h`, `vka_dloop.h`): which targets
//! are the same, how large the render area is, where a pending clear goes, which store operations a draw
//! may keep. The level and layers a target's view takes are [`crate::gfx::replay::clears::rt_range`].

use crate::gfx::nvn::draw_state::PClear;
use crate::gfx::nvn::obj::View;
use crate::gfx::nvn::rec::{Scissor, SetRt};
use crate::gfx::vk::{VkExtent2D, VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_ASPECT_STENCIL_BIT};

/// The same view, field by field (the record's padding is not compared). A range that is not set in both
/// compares nothing else.
pub fn view_same(a: &View, b: &View) -> bool {
    a.set_levels() == b.set_levels()
        && a.set_layers() == b.set_layers()
        && a.set_format() == b.set_format()
        && (!a.set_levels() || (a.base_level == b.base_level && a.nlevels == b.nlevels))
        && (!a.set_layers() || (a.min_layer == b.min_layer && a.nlayers == b.nlayers))
        && (!a.set_format() || a.format == b.format)
}

/// The same targets: the same textures and the same views of them. `ha` / `hb`: the record is valid.
pub fn rt_same(a: &SetRt, ha: bool, b: &SetRt, hb: bool) -> bool {
    if !ha || !hb {
        return !ha && !hb;
    }
    if a.n != b.n || a.depth != b.depth || (a.has_dview != 0) != (b.has_dview != 0) || (a.has_dview != 0 && !view_same(&a.dview, &b.dview)) {
        return false;
    }
    for i in 0..a.n.clamp(0, 8) as usize {
        if a.color[i] != b.color[i] || (a.has_cview[i] != 0) != (b.has_cview[i] != 0) {
            return false;
        }
        // a colour that is null in both compares nothing else
        if !a.color[i].is_null() && a.has_cview[i] != 0 && !view_same(&a.cview[i], &b.cview[i]) {
            return false;
        }
    }
    true
}

/// A scissor's edges `(x0, y0, x1, y1)`: the low side is clamped at 0, the high side is not moved by it.
pub fn scissor(sc: &Scissor) -> (i64, i64, i64, i64) {
    let x0 = if sc.x < 0 { 0 } else { sc.x };
    let y0 = if sc.y < 0 { 0 } else { sc.y };
    (i64::from(x0), i64::from(y0), i64::from(sc.x) + i64::from(sc.w), i64::from(sc.y) + i64::from(sc.h))
}

/// Passes on very large targets that load their attachments bound the render area to the scissor's far
/// corner; a later draw or clear outside it ends the pass. `None`: the whole `w` x `h`.
/// `second_miss`: a draw over these targets already left a narrowed area twice.
pub fn cut(w: u32, h: u32, sc: Option<&Scissor>, rast_discard: bool, clears_pending: bool, second_miss: bool) -> Option<(u32, u32)> {
    let size = u64::from(w) * u64::from(h);
    if size < 16 << 20 || second_miss || clears_pending || rast_discard {
        return None;
    }
    let (x0, y0, mut x1, mut y1) = scissor(sc?);
    x1 = x1.min(i64::from(w));
    y1 = y1.min(i64::from(h));
    if x1 > x0 && y1 > y0 && (x1 as u64).wrapping_mul(y1 as u64).wrapping_mul(2) <= size && ((x1 as u32) < w || (y1 as u32) < h) {
        Some((x1 as u32, y1 as u32))
    } else {
        None
    }
}

/// Where a pending clear goes when the pass of its targets opens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// The attachment's load operation.
    Load,
    /// `vkCmdClearAttachments` once the pass has begun.
    Inside,
    /// Done on the image before the pass begins.
    Outside,
}

/// The attachments a pass is about to open with, as far as a clear asks about them.
pub struct Attached<'a> {
    pub ncolor: usize,
    /// Bit i: colour attachment i has a view.
    pub color: u8,
    pub layers: u32,
    pub cnl: &'a [u32; 8],
    pub cext: &'a [VkExtent2D; 8],
    pub dnl: u32,
    pub dext: VkExtent2D,
    pub depth: bool,
    pub stencil: bool,
}

/// One pending clear against the pass `w` x `h`. `after_late`: an earlier one is done inside the pass, so
/// a load operation would come before it.
pub fn place(c: &PClear, a: &Attached, w: u32, h: u32, after_late: bool) -> Place {
    let ci = c.ci;
    let att = if ci >= 0 {
        let i = ci as usize;
        i < a.ncolor.min(8) && a.color >> i & 1 != 0 && a.cnl[i] == a.layers && a.cnl[i] == c.nl
    } else {
        a.dnl == a.layers
            && a.dnl == c.nl
            && (c.asp & VK_IMAGE_ASPECT_DEPTH_BIT == 0 || a.depth)
            && (c.asp & VK_IMAGE_ASPECT_STENCIL_BIT == 0 || a.stencil)
    };
    let e = if ci >= 0 { a.cext.get(ci as usize).copied().unwrap_or(VkExtent2D { width: 0, height: 0 }) } else { a.dext };
    let whole = att
        && c.rc.offset.x == 0
        && c.rc.offset.y == 0
        && c.rc.extent.width == w
        && c.rc.extent.height == h
        && e.width == w
        && e.height == h;
    let in_area = att && (c.rc.offset.x as u32).wrapping_add(c.rc.extent.width) <= w && (c.rc.offset.y as u32).wrapping_add(c.rc.extent.height) <= h;
    if whole && !after_late {
        Place::Load
    } else if in_area {
        Place::Inside
    } else {
        Place::Outside
    }
}

/// The colour attachments the next draw writes by rasterization. `fs`: the fragment shader's library entry
/// (`fout_mask`, `fcomp`), `None` when there is none.
pub fn draw_rast_colors(rast_discard: bool, fs: Option<(u8, [u8; 8])>, chmask: u32) -> u8 {
    let Some((fo, fcomp)) = fs else { return 0 };
    if rast_discard {
        return 0;
    }
    let mut m = 0;
    for (i, &comps) in fcomp.iter().enumerate() {
        if fo >> i & 1 != 0 && chmask >> (4 * i) & 0xf != 0 && comps != 0 {
            m |= 1 << i;
        }
    }
    m
}

/// Whether the open pass can keep its store operations for the next draw. `c_load`: colours loaded;
/// `c_dc`: colours whose store is DONT_CARE; `rmask`: colours the draw writes by rasterization;
/// `img_mask`: colours a writable storage image of the draw aliases.
pub fn keeps_color_store(c_load: u8, c_dc: u8, rmask: u8, img_mask: u8) -> bool {
    c_dc & rmask == 0 && c_load & !c_dc & img_mask & !rmask == 0
}

/// What a draw that samples the pass's depth does to the pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DreadAct {
    None,
    Mark,
    Keep,
}

/// Read-only depth samplers always mark; a draw that samples and writes depth keeps the pass when the
/// feedback loop layout is there (or the switch says so).
pub fn dloop_action(ds: bool, dw_d: bool, fb_loop: bool, dloop_keep: bool) -> DreadAct {
    if !ds {
        DreadAct::None
    } else if dw_d && (fb_loop || dloop_keep) {
        DreadAct::Keep
    } else {
        DreadAct::Mark
    }
}

/// A draw that samples the depth its open pass wrote reads undefined values on a tiler (the writes are
/// still in tile memory): true = end the pass first.
pub fn dfeed_split(ds: bool, dwrote: bool, act: DreadAct, on: bool) -> bool {
    on && ds && dwrote && act != DreadAct::Keep
}

#[cfg(test)]
mod tests;
