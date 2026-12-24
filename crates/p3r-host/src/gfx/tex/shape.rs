//! Texture shapes beside `vka_tex.c`: the view type a target makes, a level's range in the storage, the
//! dense bytes from a base level, the sparse base and vmin, whether a sparse texture is sampled or
//! GPU-written, whether a residency image is worth it, and whether two textures share one image
//! (`same_shape`'s first tests).

use crate::gfx::tex_layout::{TexDesc, TexLayout, level_offset};
use crate::gfx::vka::tex::Fmt;
use crate::gfx::vk::*;

// NVN texture targets (legacy/dm/gfx/nvn/include/nvn.h).
const T_1D: i32 = 0x0;
const T_2D: i32 = 0x1;
const T_3D: i32 = 0x2;
const T_1D_ARRAY: i32 = 0x3;
const T_2D_ARRAY: i32 = 0x4;
const T_2D_MULTISAMPLE_ARRAY: i32 = 0x6;
const T_CUBEMAP: i32 = 0x8;
const T_CUBEMAP_ARRAY: i32 = 0x9;
const T_BUFFER: i32 = 0xA;
// NVN texture flags.
const F_IMAGE: i32 = 0x4;
const F_COMPRESSIBLE: i32 = 0x8;
const F_LINEAR: i32 = 0x10;
const F_SPARSE: i32 = 0x20;
const F_LINEAR_RT: i32 = 0x40;

/// `view_type`: the Vulkan view type an NVN target and layer count make.
pub fn view_type(target: i32, layers: u32) -> VkImageViewType {
    match target {
        T_1D => VK_IMAGE_VIEW_TYPE_2D,
        T_1D_ARRAY => VK_IMAGE_VIEW_TYPE_2D_ARRAY,
        T_3D => VK_IMAGE_VIEW_TYPE_3D,
        T_2D_ARRAY | T_2D_MULTISAMPLE_ARRAY => VK_IMAGE_VIEW_TYPE_2D_ARRAY,
        T_CUBEMAP => {
            if layers >= 6 {
                VK_IMAGE_VIEW_TYPE_CUBE
            } else {
                VK_IMAGE_VIEW_TYPE_2D_ARRAY
            }
        }
        T_CUBEMAP_ARRAY => {
            if layers >= 12 {
                VK_IMAGE_VIEW_TYPE_CUBE_ARRAY
            } else {
                VK_IMAGE_VIEW_TYPE_2D_ARRAY
            }
        }
        _ => VK_IMAGE_VIEW_TYPE_2D,
    }
}

/// `sub_range`: level lv of layer ly in the storage, as (offset, length).
pub fn sub_range(d: &TexDesc, l: &TexLayout, lv: u32, ly: u32) -> (u64, u64) {
    let n = if d.levels != 0 { d.levels } else { 1 };
    let o = level_offset(d, lv);
    let e = if lv + 1 < n { level_offset(d, lv + 1) } else { l.layer_size };
    let off = (ly as u64) * l.layer_size + o;
    let len = if e > o { e - o } else { 0 };
    (off, len)
}

/// `dense_bytes`: the bytes a dense image from level b would take.
pub fn dense_bytes(d: &TexDesc, l: &TexLayout, b: u32) -> u64 {
    let lo = level_offset(d, b);
    let ly = if l.layer_size > lo { l.layer_size - lo } else { 0 };
    ly * (if l.layers != 0 { l.layers } else { 1 }) as u64
}

/// `dense_floor`: the coarsest level from b whose dense bytes fit DM_VK_SPARSE_RES (128 MiB; 0: no cap).
pub fn dense_floor(d: &TexDesc, l: &TexLayout, b: u32) -> u32 {
    let cap = 128.0 * 1048576.0;
    let n = if d.levels != 0 { d.levels } else { 1 };
    if cap <= 0.0 || d.target == T_3D {
        return b;
    }
    let mut b = b;
    while b + 1 < n && (dense_bytes(d, l, b) as f64) > cap {
        b += 1;
    }
    b
}

/// `sparse_base`: the finest level with a mapped page in any layer (the image's base), and vmin, the
/// finest level from which every level of every layer is wholly mapped. `any` and `whole` ask the page
/// table of (offset, length); 3D textures keep every level.
pub fn base(d: &TexDesc, l: &TexLayout, mut any: impl FnMut(u64, u64) -> bool, mut whole: impl FnMut(u64, u64) -> bool) -> (u32, u32) {
    let n = if d.levels != 0 { d.levels } else { 1 };
    let layers = if l.layers != 0 { l.layers } else { 1 };
    let mut b = n - 1;
    let mut r = n;
    if d.target == T_3D {
        return (0, 0);
    }
    let mut lv = 0;
    while lv + 1 < n && b == n - 1 {
        let mut ly = 0;
        while ly < layers {
            let (o, len) = sub_range(d, l, lv, ly);
            if len != 0 && any(o, len) {
                b = lv;
                break;
            }
            ly += 1;
        }
        lv += 1;
    }
    let mut full = true;
    while r > b && full {
        full = true;
        let mut ly = 0;
        while ly < layers && full {
            let (o, len) = sub_range(d, l, r - 1, ly);
            full = len == 0 || whole(o, len);
            ly += 1;
        }
        if full {
            r -= 1;
        }
    }
    let vmin = if r < n { r } else { n - 1 };
    (b, vmin)
}

/// `sparse_sampled`: a sparse pool's texture whose content is its storage. The pool (a lock) is asked
/// last of the cheap tests.
pub fn sparse_sampled(d: &TexDesc, has_mem: bool, pool_sparse: impl FnOnce() -> bool, kind: i32) -> bool {
    has_mem
        && d.samples <= 1
        && kind < 3
        && d.target != T_BUFFER
        && (d.flags & (F_LINEAR | F_LINEAR_RT | F_COMPRESSIBLE | F_IMAGE)) == 0
        && pool_sparse()
}

/// `sparse_gpu`: a sparse pool's SPARSE texture whose content is the GPU's. The pool is asked last.
pub fn sparse_gpu(d: &TexDesc, has_mem: bool, pool_sparse: impl FnOnce() -> bool, kind: i32) -> bool {
    has_mem
        && (d.flags & F_SPARSE) != 0
        && (d.flags & (F_COMPRESSIBLE | F_IMAGE)) != 0
        && d.samples <= 1
        && kind < 3
        && (d.target == T_2D || d.target == T_2D_ARRAY)
        && (d.flags & (F_LINEAR | F_LINEAR_RT)) == 0
        && pool_sparse()
}

/// `res_worth`: the end of `res_candidate` from nvn_tex_sparse_tiles on: `tiles` is (the tile count, td);
/// the residency image is worth it when the count is past base, td is 1, and the bytes from base reach
/// 32 MiB.
pub fn res_worth(d: &TexDesc, l: &TexLayout, base: u32, tiles: Option<(i32, u32)>) -> bool {
    let Some((count, td)) = tiles else { return false };
    if count <= base as i32 || td != 1 {
        return false;
    }
    let lo = level_offset(d, base);
    let ly = if l.layer_size > lo { l.layer_size - lo } else { 0 };
    (ly * (if l.layers != 0 { l.layers } else { 1 }) as u64) as f64 >= 32.0 * 1048576.0
}

/// Whether two textures share one image: `same_shape`'s first tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Share {
    Same,
    Pair,
    No,
}

/// The shape `same_shape` compares, plus the format.
#[derive(Clone, Copy)]
pub struct Shape {
    pub mem: u64,
    pub target: i32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub samples: u32,
    pub fmt: Fmt,
}

/// `same_shape`'s first tests: the memory and shape must match, then the same format shares, and
/// differing formats of one uncompressed texel size are a Pair (the format list must be asked).
pub fn shares(a: &Shape, b: &Shape) -> Share {
    if a.mem != b.mem
        || a.target != b.target
        || a.width != b.width
        || a.height != b.height
        || a.depth != b.depth
        || a.levels != b.levels
        || a.samples != b.samples
    {
        return Share::No;
    }
    if a.fmt.vk == b.fmt.vk {
        return Share::Same;
    }
    if !(a.fmt.kind <= 2 && b.fmt.kind <= 2 && a.fmt.bpb == b.fmt.bpb && !a.fmt.compressed() && !b.fmt.compressed()) {
        return Share::No;
    }
    Share::Pair
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(target: i32, levels: u32) -> TexDesc {
        TexDesc { target, levels, ..Default::default() }
    }
    fn layout(layer_size: u64, layers: u32) -> TexLayout {
        TexLayout { layer_size, layers, ..Default::default() }
    }

    #[test]
    fn view_type_rules() {
        assert_eq!(view_type(T_1D, 1), VK_IMAGE_VIEW_TYPE_2D);
        assert_eq!(view_type(T_1D_ARRAY, 1), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(view_type(T_3D, 1), VK_IMAGE_VIEW_TYPE_3D);
        assert_eq!(view_type(T_2D_ARRAY, 1), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(view_type(T_CUBEMAP, 6), VK_IMAGE_VIEW_TYPE_CUBE);
        assert_eq!(view_type(T_CUBEMAP, 5), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(view_type(T_CUBEMAP_ARRAY, 12), VK_IMAGE_VIEW_TYPE_CUBE_ARRAY);
        assert_eq!(view_type(T_CUBEMAP_ARRAY, 11), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(view_type(T_2D, 1), VK_IMAGE_VIEW_TYPE_2D);
    }

    #[test]
    fn sub_range_and_dense() {
        // not block-linear: level_offset is 0 for every level, so only the last level has a length
        let d = desc(T_2D, 4);
        let l = layout(1000, 2);
        assert_eq!(sub_range(&d, &l, 0, 0), (0, 0));
        assert_eq!(sub_range(&d, &l, 0, 1), (1000, 0));
        assert_eq!(sub_range(&d, &l, 3, 0), (0, 1000)); // last level: e == layer_size
        assert_eq!(sub_range(&d, &l, 3, 1), (1000, 1000));
        assert_eq!(dense_bytes(&d, &l, 0), 2000);
        // dense_floor: 128 MiB cap, these levels never exceed it
        assert_eq!(dense_floor(&d, &l, 0), 0);
        // 3D keeps every level
        assert_eq!(dense_floor(&desc(T_3D, 4), &l, 2), 2);
    }

    #[test]
    fn base_finds_finest_mapped() {
        let d = desc(T_2D, 4);
        let l = layout(1000, 1);
        // nothing mapped: base and vmin are the coarsest level
        assert_eq!(base(&d, &l, |_, _| false, |_, _| false), (3, 3));
        // wholly mapped from the coarsest on: vmin stays the coarsest
        assert_eq!(base(&d, &l, |_, _| false, |_, _| true), (3, 3));
        // 3D keeps every level
        assert_eq!(base(&desc(T_3D, 4), &l, |_, _| true, |_, _| true), (0, 0));
    }

    #[test]
    fn sparse_rules() {
        let d = TexDesc { target: T_2D, samples: 1, flags: 0, ..Default::default() };
        assert!(sparse_sampled(&d, true, || true, 0));
        assert!(!sparse_sampled(&d, false, || true, 0));
        assert!(!sparse_sampled(&d, true, || false, 0));
        assert!(!sparse_sampled(&d, true, || true, 3));
        let lin = TexDesc { flags: F_LINEAR, ..d };
        assert!(!sparse_sampled(&lin, true, || true, 0));
        let g = TexDesc { flags: F_SPARSE | F_IMAGE, ..d };
        assert!(sparse_gpu(&g, true, || true, 0));
        assert!(!sparse_gpu(&d, true, || true, 0)); // not SPARSE
        assert!(!sparse_gpu(&g, true, || false, 0));
    }

    #[test]
    fn res_worth_rules() {
        let d = desc(T_2D, 4);
        let l = layout(40 * 1048576, 1); // 40 MiB per layer
        // count past base, td 1, bytes from base >= 32 MiB
        assert!(res_worth(&d, &l, 0, Some((1, 1))));
        assert!(!res_worth(&d, &l, 0, Some((0, 1)))); // count <= base
        assert!(!res_worth(&d, &l, 0, Some((1, 2)))); // td != 1
        assert!(!res_worth(&d, &l, 0, None));
        let small = layout(16 * 1048576, 1);
        assert!(!res_worth(&d, &small, 0, Some((1, 1)))); // under 32 MiB
    }

    #[test]
    fn shares_rules() {
        let a = Shape { mem: 1, target: T_2D, width: 8, height: 8, depth: 1, levels: 1, samples: 1, fmt: Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, bpb: 4, ..Default::default() } };
        let mut b = a;
        assert_eq!(shares(&a, &b), Share::Same);
        b.mem = 2;
        assert_eq!(shares(&a, &b), Share::No);
        b = a;
        b.fmt.vk = VK_FORMAT_R8G8B8A8_SRGB; // same kind, same bpb, uncompressed: Pair
        assert_eq!(shares(&a, &b), Share::Pair);
        b.fmt.kind = 3;
        assert_eq!(shares(&a, &b), Share::No);
        b = a;
        b.fmt.vk = VK_FORMAT_R8G8B8A8_SRGB;
        b.fmt.bpb = 1;
        assert_eq!(shares(&a, &b), Share::No);
        b = a;
        b.fmt.vk = VK_FORMAT_R8G8B8A8_SRGB;
        b.fmt.bw = 4; // compressed
        assert_eq!(shares(&a, &b), Share::No);
    }
}
