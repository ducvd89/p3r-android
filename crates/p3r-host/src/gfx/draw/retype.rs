//! `img_retype`: a dispatch's pipeline whose images and textures have the class of the textures bound.
//!
//! The translator types an image float when the shader facts give no format, so a float image bound to a
//! texture viewed as integers takes a module retyped to that class, and its records ask for views of the
//! class. The other way round, an integer image (a raw or formatted surface access) bound to a float
//! texture reads and writes it as floats in its own format, the bits handed over as the Switch does.

use crate::gfx::bind::{what, Res};
use crate::gfx::shader::types::IdTab;
use crate::gfx::vk::*;

/// `DMSH_VK_DIM_SINT`, `DMSH_VK_DIM_UINT`.
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

/// The kinds of float reading of an integer image (`VKID_F_*`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Float {
    /// The integer image stays.
    None,
    /// The floats bit-cast.
    Cast,
    /// Halves packed into the words, four or two channels.
    H4,
    H2,
}

/// The bytes of a 32-bit integer format the translator declares, 0 for any other.
pub fn int_bytes(decl: u32) -> i32 {
    match decl {
        98 | 99 => 4,
        101 | 102 => 8,
        107 | 108 => 16,
        _ => 0,
    }
}

/// `vkid_float_rule`: how an integer image declared `decl` reads a float texture of format `tex` with
/// `tex_bytes` a texel (0: not a plain colour texel). A raw read of a texel of 8-bit, packed or 16-bit
/// UNORM channels needs its bits, which only a view in the declared format gives.
pub fn float_rule(decl: u32, tex: u32, tex_bytes: i32, decl_views: bool) -> Float {
    const R16G16_SFLOAT: u32 = 83;
    const R16G16B16A16_SFLOAT: u32 = 97;
    const R32_SFLOAT: u32 = 100;
    const R32G32_SFLOAT: u32 = 103;
    let db = int_bytes(decl);
    if db == 0 || tex_bytes <= 0 {
        return Float::None;
    }
    // its declared-format view gives the texel's bits without a variant
    if decl_views && db == tex_bytes {
        return Float::None;
    }
    if db == 16 {
        return Float::Cast;
    }
    if db == 8 {
        return match tex {
            R16G16B16A16_SFLOAT => Float::H4,
            R32G32_SFLOAT => Float::Cast,
            _ => Float::None,
        };
    }
    match tex {
        R16G16_SFLOAT => Float::H2,
        R32_SFLOAT => Float::Cast,
        _ => Float::None,
    }
}

/// `vkid_find`: the format `binding` declares, 0 for none.
pub fn find(t: &IdTab, binding: u32) -> u32 {
    (0..usize::from(t.n).min(t.b.len())).find(|&i| u32::from(t.b[i]) == binding).map_or(0, |i| t.f[i])
}

/// The bindings (bit = set 0 binding) to make unsigned, signed, and float images of, of which `h4` and
/// `h2` pack halves.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Masks {
    pub um: u64,
    pub sm: u64,
    pub fm: u64,
    pub h4: u64,
    pub h2: u64,
}

pub trait Api {
    /// The numeric class of texture `tid`'s view: 1 uint, 2 sint, 0 any other.
    fn class(&mut self, tid: i32) -> i32;
    /// The bytes of its texel (0: block compressed or none) and its format.
    fn texel(&mut self, tid: i32) -> (i32, VkFormat);
    /// The variant's pipeline; null when it cannot be made or is being made.
    fn variant(&mut self, m: Masks) -> VkPipeline;
    /// The last `variant` returned none because a background thread is to make it.
    fn last_pending(&mut self) -> bool;
}

fn bit(r: &Res) -> u64 {
    1u64 << r.binding
}

/// The pipeline to dispatch with, given the base `p`: `None` while a variant is being made. The results'
/// class bits are changed to what the variant's views need.
pub fn retype(api: &mut impl Api, idecl: &IdTab, decl_views: bool, r: &mut [Res], p: VkPipeline) -> Option<VkPipeline> {
    let (mut um, mut sm, mut fm) = (0u64, 0u64, 0u64);
    for x in r.iter() {
        let img = x.what == what::IMG && (i32::from(x.desc) == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE || i32::from(x.desc) == VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER);
        let tex = (x.what == what::TEX && (i32::from(x.desc) == VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER || i32::from(x.desc) == VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE))
            || (x.what == what::TBUF && i32::from(x.desc) == VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER);
        if !(img || tex) || x.binding >= 64 || x.dim & (DIM_SINT | DIM_UINT) != 0 {
            continue;
        }
        let mut c = if x.tid != 0 { api.class(x.tid) } else { 0 };
        // an array binding keeps its float type
        if x.elem != 0 {
            c = 0;
        }
        match c {
            1 => um |= bit(x),
            2 => sm |= bit(x),
            _ => fm |= bit(x),
        }
    }
    // an array binding with elements of more than one class keeps its float type
    let mixed = (um & sm) | ((um | sm) & fm);
    um &= !mixed;
    sm &= !mixed;

    let mut m = Masks { um, sm, ..Masks::default() };
    for x in r.iter() {
        if x.what != what::IMG || i32::from(x.desc) != VK_DESCRIPTOR_TYPE_STORAGE_IMAGE || x.binding >= 64 || x.elem != 0 || x.tid == 0 || x.dim & (DIM_SINT | DIM_UINT) == 0 {
            continue;
        }
        // an integer texture: the declared class is its own
        if api.class(x.tid) != 0 {
            continue;
        }
        let (bytes, fmt) = api.texel(x.tid);
        let k = float_rule(find(idecl, u32::from(x.binding)), fmt as u32, bytes, decl_views);
        if k == Float::None {
            continue;
        }
        m.fm |= bit(x);
        match k {
            Float::H4 => m.h4 |= bit(x),
            Float::H2 => m.h2 |= bit(x),
            _ => {}
        }
    }
    if m.um | m.sm | m.fm == 0 {
        return Some(p);
    }
    let mut q = api.variant(m);
    if q.is_null() && api.last_pending() {
        return None;
    }
    // a module the float images cannot be made in: the integer images, the integer retype kept
    if q.is_null() && m.fm != 0 {
        m.fm = 0;
        m.h4 = 0;
        m.h2 = 0;
        if m.um | m.sm == 0 {
            return Some(p);
        }
        q = api.variant(m);
        if q.is_null() {
            return (!api.last_pending()).then_some(p);
        }
    }
    if q.is_null() {
        return Some(p);
    }
    // the floats' class is cleared before the integers' is set: views in the texture's format
    for x in r.iter_mut() {
        if x.what == what::IMG && x.binding < 64 && (m.fm >> x.binding) & 1 != 0 {
            x.dim &= !(DIM_UINT | DIM_SINT);
        }
    }
    for x in r.iter_mut() {
        if (x.what == what::IMG || x.what == what::TEX || x.what == what::TBUF) && x.binding < 64 && ((m.um | m.sm) >> x.binding) & 1 != 0 {
            x.dim |= if (m.um >> x.binding) & 1 != 0 { DIM_UINT } else { DIM_SINT };
        }
    }
    Some(q)
}

#[cfg(test)]
mod tests;
