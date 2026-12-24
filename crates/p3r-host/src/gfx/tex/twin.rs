//! The pure halves of `vka_tex.c`'s view rules: the view type a shader's binding dim names, the class
//! twin of a format, the view format override a storage binding asks for, a sampler's pinned level, the
//! level cut of a pass that samples its own target, the NVN-to-Vulkan swizzle numbers and the level
//! shift of an image that starts below texture level 0.

use crate::gfx::tex::rules::Sampler;
use crate::gfx::vka::tex::Fmt;
use crate::gfx::vk::*;

// DMSH_VK_DIM_* (legacy/dm/gfx/nvn/dmsh_abi_vk.h): SPIR-V's Dim in the low three bits, then these.
const DIM_MASK: u8 = 7;
const DIM_ARRAY: u8 = 8;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

/// `NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST`.
const MIN_NEAREST_MIPMAP_NEAREST: u8 = 2;


/// `VK_COMPONENT_SWIZZLE_ZERO`, which gfx/vk.rs does not mirror. The test below asks for it.
#[cfg(test)]
const SWIZZLE_ZERO: VkComponentSwizzle = 1;

/// `dim_view_type`: the view type a shader's binding dim names, or -1 for a dim that is not 1D, 2D, 3D
/// or cube.
pub fn dim_view_type(dim: u8) -> i32 {
    let a = dim & DIM_ARRAY != 0;
    match dim & DIM_MASK {
        0 => {
            if a {
                VK_IMAGE_VIEW_TYPE_1D_ARRAY
            } else {
                VK_IMAGE_VIEW_TYPE_1D
            }
        }
        1 => {
            if a {
                VK_IMAGE_VIEW_TYPE_2D_ARRAY
            } else {
                VK_IMAGE_VIEW_TYPE_2D
            }
        }
        2 => VK_IMAGE_VIEW_TYPE_3D,
        3 => {
            if a {
                VK_IMAGE_VIEW_TYPE_CUBE_ARRAY
            } else {
                VK_IMAGE_VIEW_TYPE_CUBE
            }
        }
        _ => -1,
    }
}

/// `class_twin`'s table: the same texel size and channel layout in numeric class 0 (float / unorm),
/// 1 (uint) and 2 (sint).
const TWINS: [[VkFormat; 3]; 9] = [
    [VK_FORMAT_R8_UNORM, VK_FORMAT_R8_UINT, VK_FORMAT_R8_SINT],
    [VK_FORMAT_R8G8_UNORM, VK_FORMAT_R8G8_UINT, VK_FORMAT_R8G8_SINT],
    [VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UINT, VK_FORMAT_R8G8B8A8_SINT],
    [VK_FORMAT_R16_SFLOAT, VK_FORMAT_R16_UINT, VK_FORMAT_R16_SINT],
    [VK_FORMAT_R16G16_SFLOAT, VK_FORMAT_R16G16_UINT, VK_FORMAT_R16G16_SINT],
    [VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_UINT, VK_FORMAT_R16G16B16A16_SINT],
    [VK_FORMAT_R32_SFLOAT, VK_FORMAT_R32_UINT, VK_FORMAT_R32_SINT],
    [VK_FORMAT_R32G32_SFLOAT, VK_FORMAT_R32G32_UINT, VK_FORMAT_R32G32_SINT],
    [VK_FORMAT_R32G32B32A32_SFLOAT, VK_FORMAT_R32G32B32A32_UINT, VK_FORMAT_R32G32B32A32_SINT],
];

/// `class_twin`: the format of the same texel size and channel layout in numeric class `cls`
/// (0 float / unorm, 1 uint, 2 sint), for a view that reads a texture as another class; UNDEFINED when
/// there is none. A row's own entry is answered for its own class, as the C does.
pub fn class_twin(v: VkFormat, cls: i32) -> VkFormat {
    for row in TWINS {
        if row[0] == v || row[1] == v || row[2] == v {
            return row[cls as usize];
        }
    }
    if v == VK_FORMAT_R16_UNORM || v == VK_FORMAT_R16_SNORM {
        return match cls {
            1 => VK_FORMAT_R16_UINT,
            2 => VK_FORMAT_R16_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    if v == VK_FORMAT_R16G16_UNORM || v == VK_FORMAT_R16G16_SNORM {
        return match cls {
            1 => VK_FORMAT_R16G16_UINT,
            2 => VK_FORMAT_R16G16_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    // A packed 4-byte texel with no integer layout of its own, read through a uint / int shader image:
    // the texel's 32-bit word, as Maxwell's raw image load gives it.
    if rawview_on()
        && (v == VK_FORMAT_B10G11R11_UFLOAT_PACK32
            || v == VK_FORMAT_E5B9G9R9_UFLOAT_PACK32
            || v == VK_FORMAT_A2B10G10R10_UNORM_PACK32
            || v == VK_FORMAT_A2R10G10B10_UNORM_PACK32
            || v == VK_FORMAT_B8G8R8A8_UNORM
            || v == VK_FORMAT_B8G8R8A8_SRGB
            || v == VK_FORMAT_R8G8B8A8_SRGB)
    {
        return match cls {
            1 => VK_FORMAT_R32_UINT,
            2 => VK_FORMAT_R32_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    VK_FORMAT_UNDEFINED
}

/// `rawview_on`: DM_VK_UBWC_RAWVIEW, on for every game. Raw uint views of packed 4-byte formats and
/// uncompressed images that hold one.
pub fn rawview_on() -> bool {
    true
}

/// `raw32_class` (vka_raw32.h): a shader image of an integer class over a 4-byte colour texture of
/// another class is the texel's raw bits. `on` is the profile's `image_raw32`, which is 0 for this
/// game, so this answers 0 here.
pub fn raw32_class(on: bool, storage: bool, want: i32, bpb: u32, bw: u32, bh: u32, color: bool) -> i32 {
    if on && storage && (want == 1 || want == 2) && bpb == 4 && bw == 1 && bh == 1 && color {
        want
    } else {
        0
    }
}

/// `DM_GAME_IMAGE_RAW32` (gen/game_profile.h): off for this game, so [`raw32_class`] never answers.
const IMAGE_RAW32: bool = false;

/// `dim_view_fmt_ovr`: the view format override a storage binding asks for, when the shader's numeric
/// class differs from the format's. `None` is incompatible (the binding reads as unbound);
/// `Some(UNDEFINED)` is the view's own format.
pub fn fmt_ovr(vf: &Fmt, dim: u8, storage: bool, aspect: u32) -> Option<VkFormat> {
    let want = if dim & DIM_SINT != 0 { 2 } else if dim & DIM_UINT != 0 { 1 } else { 0 };
    let have = match vf.kind {
        1 => 1,
        2 => 2,
        _ => 0,
    };
    if want == have || (vf.kind >= 3 && want == 0) {
        return Some(VK_FORMAT_UNDEFINED);
    }
    let mut tw = class_twin(vf.vk, want);
    let r32 = raw32_class(IMAGE_RAW32, storage, want, vf.bpb as u32, vf.bw as u32, vf.bh as u32, aspect == VK_IMAGE_ASPECT_COLOR_BIT);
    if r32 != 0 {
        tw = if r32 == 1 { VK_FORMAT_R32_UINT } else { VK_FORMAT_R32_SINT };
    }
    // A depth or stencil format has no twin of another class, and neither has a format with none.
    if tw == VK_FORMAT_UNDEFINED || vf.kind > 2 {
        return None;
    }
    Some(tw)
}

/// `fb_samp_pin`: the level a sampler lets a draw read, counted from the view's base, or -1. With a mip
/// filter, a minimum and maximum LOD that are the same whole number pin every fetch to that level.
pub fn samp_pin(p: &Sampler) -> i32 {
    if p.minf < MIN_NEAREST_MIPMAP_NEAREST || p.lod_min != p.lod_max || !(p.lod_min >= 0.0 && p.lod_min <= 15.0) || p.lod_min != (p.lod_min as i32) as f32 {
        return -1;
    }
    p.lod_min as i32
}

/// `fb_view_levels`: the levels (l0, nl) of a sampled view of a pass's own target, against its attached
/// level `att`, and how (0 left as it is, 1 pinned to one level, 2 cut to the levels below). A pinned
/// level other than `att` gives that level alone, on either side of it; otherwise a view starting below
/// `att` is cut to the levels below it.
pub fn view_levels(l0: u32, nl: u32, att: u32, pin: i32) -> (u32, u32, i32) {
    if att < l0 || att.wrapping_sub(l0) >= nl || nl < 2 {
        return (l0, nl, 0);
    }
    if pin >= 0 {
        let lv = l0.wrapping_add(if (pin as u32) < nl { pin as u32 } else { nl - 1 });
        if lv != att {
            return (lv, 1, 1);
        }
    }
    if att > l0 {
        return (l0, att.wrapping_sub(l0), 2);
    }
    (l0, nl, 0)
}

/// `swz1`: an NVN component number (ZERO ONE R G B A) as Vulkan's, which is one higher.
pub fn swz(n: i32) -> VkComponentSwizzle {
    if (0..=5).contains(&n) {
        (n + 1) as VkComponentSwizzle
    } else {
        VK_COMPONENT_SWIZZLE_IDENTITY
    }
}

/// `vksoft_view` (vka_soft.h): a view's texture levels [l0, l0 + nl) as the levels of an image that
/// starts at texture level `base`. A view that starts at a left-out level starts at the image's level 0,
/// with the left-out levels cut off its count (at least one level is left).
pub fn soft_view(base: u32, mut l0: u32, mut nl: u32) -> (u32, u32) {
    if l0 < base {
        let cut = base - l0;
        nl = if nl > cut { nl - cut } else { 1 };
        l0 = 0;
    } else {
        l0 -= base;
    }
    (l0, nl)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samp() -> Sampler {
        Sampler { minf: MIN_NEAREST_MIPMAP_NEAREST, magf: 0, ws: 0, wt: 0, wr: 0, cmp_mode: 0, cmp_func: 0, reduction: 0, lod_min: 0.0, lod_max: 1.0, lod_bias: 0.0, aniso: 1.0, border: [0.0; 4] }
    }

    #[test]
    fn dim_view_type_rules() {
        assert_eq!(dim_view_type(0), VK_IMAGE_VIEW_TYPE_1D);
        assert_eq!(dim_view_type(1), VK_IMAGE_VIEW_TYPE_2D);
        assert_eq!(dim_view_type(2), VK_IMAGE_VIEW_TYPE_3D);
        assert_eq!(dim_view_type(3), VK_IMAGE_VIEW_TYPE_CUBE);
        assert_eq!(dim_view_type(8), VK_IMAGE_VIEW_TYPE_1D_ARRAY);
        assert_eq!(dim_view_type(9), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(dim_view_type(11), VK_IMAGE_VIEW_TYPE_CUBE_ARRAY);
        // the array bit and the class bits do not change the dim
        assert_eq!(dim_view_type(1 | DIM_SINT), VK_IMAGE_VIEW_TYPE_2D);
        // a buffer dim (5) is not an image view type
        assert_eq!(dim_view_type(5), -1);
        assert_eq!(dim_view_type(6), -1);
        assert_eq!(dim_view_type(7), -1);
    }

    #[test]
    fn class_twin_gives_its_row_for_every_class() {
        // every format of the table, times every class
        for row in TWINS {
            for &f in &row {
                for cls in 0..3 {
                    assert_ne!(class_twin(f, cls), VK_FORMAT_UNDEFINED);
                }
            }
        }
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_UNORM, 0), VK_FORMAT_R8G8B8A8_UNORM); // its own row's entry for its own class
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_SINT, 1), VK_FORMAT_R8G8B8A8_UINT);
        assert_eq!(class_twin(VK_FORMAT_R32_SFLOAT, 2), VK_FORMAT_R32_SINT);
        // a format outside the table and outside the four extra rules
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_SNORM, 1), VK_FORMAT_UNDEFINED);
        assert_eq!(class_twin(VK_FORMAT_BC1_RGB_UNORM_BLOCK, 1), VK_FORMAT_UNDEFINED);
    }

    #[test]
    fn class_twin_extra_rules() {
        assert_eq!(class_twin(VK_FORMAT_R16_UNORM, 1), VK_FORMAT_R16_UINT);
        assert_eq!(class_twin(VK_FORMAT_R16_SNORM, 2), VK_FORMAT_R16_SINT);
        assert_eq!(class_twin(VK_FORMAT_R16_UNORM, 0), VK_FORMAT_UNDEFINED);
        assert_eq!(class_twin(VK_FORMAT_R16G16_UNORM, 1), VK_FORMAT_R16G16_UINT);
        assert_eq!(class_twin(VK_FORMAT_R16G16_SNORM, 2), VK_FORMAT_R16G16_SINT);
        // the packed 4-byte formats
        assert_eq!(class_twin(VK_FORMAT_B10G11R11_UFLOAT_PACK32, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_E5B9G9R9_UFLOAT_PACK32, 2), VK_FORMAT_R32_SINT);
        assert_eq!(class_twin(VK_FORMAT_A2B10G10R10_UNORM_PACK32, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_A2R10G10B10_UNORM_PACK32, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_B8G8R8A8_UNORM, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_B8G8R8A8_SRGB, 2), VK_FORMAT_R32_SINT);
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_SRGB, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_B8G8R8A8_UNORM, 0), VK_FORMAT_UNDEFINED);
        // a 2-byte packed format is not one
        assert_eq!(class_twin(VK_FORMAT_A1B5G5R5_UNORM_PACK16, 1), VK_FORMAT_UNDEFINED);
    }

    #[test]
    fn raw32_class_rules() {
        assert_eq!(raw32_class(true, true, 1, 4, 1, 1, true), 1);
        assert_eq!(raw32_class(true, true, 2, 4, 1, 1, true), 2);
        assert_eq!(raw32_class(true, false, 1, 4, 1, 1, true), 0); // not a shader image
        assert_eq!(raw32_class(true, true, 0, 4, 1, 1, true), 0); // a float class
        assert_eq!(raw32_class(true, true, 1, 2, 1, 1, true), 0); // not 4-byte texels
        assert_eq!(raw32_class(true, true, 1, 4, 2, 1, true), 0); // block compressed
        assert_eq!(raw32_class(true, true, 1, 4, 1, 1, false), 0); // not a colour aspect
        // the profile key is off for this game
        assert_eq!(raw32_class(false, true, 1, 4, 1, 1, true), 0);
    }

    #[test]
    fn fmt_ovr_rules() {
        let f = Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        // the same class: the view's own format
        assert_eq!(fmt_ovr(&f, 0, false, VK_IMAGE_ASPECT_COLOR_BIT), Some(VK_FORMAT_UNDEFINED));
        // a uint shader over a float format: the class twin
        assert_eq!(fmt_ovr(&f, DIM_UINT, false, VK_IMAGE_ASPECT_COLOR_BIT), Some(VK_FORMAT_R8G8B8A8_UINT));
        assert_eq!(fmt_ovr(&f, DIM_SINT, false, VK_IMAGE_ASPECT_COLOR_BIT), Some(VK_FORMAT_R8G8B8A8_SINT));
        // a float shader over an integer format: the twin back
        let u = Fmt { vk: VK_FORMAT_R8G8B8A8_UINT, kind: 1, ..f };
        assert_eq!(fmt_ovr(&u, 0, false, VK_IMAGE_ASPECT_COLOR_BIT), Some(VK_FORMAT_R8G8B8A8_UNORM));
        // a depth format with a float shader: no twin, incompatible
        let d = Fmt { vk: VK_FORMAT_D32_SFLOAT, kind: 3, ..f };
        assert_eq!(fmt_ovr(&d, DIM_UINT, false, VK_IMAGE_ASPECT_DEPTH_BIT), None);
        // a depth format with a float shader (want 0 == have 0): the view's own
        assert_eq!(fmt_ovr(&d, 0, false, VK_IMAGE_ASPECT_DEPTH_BIT), Some(VK_FORMAT_UNDEFINED));
        // a format with no twin of the asked class
        let sn = Fmt { vk: VK_FORMAT_R8G8B8A8_SNORM, kind: 0, ..f };
        assert_eq!(fmt_ovr(&sn, DIM_UINT, false, VK_IMAGE_ASPECT_COLOR_BIT), None);
    }

    #[test]
    fn samp_pin_rules() {
        let mut p = samp();
        p.lod_min = 3.0;
        p.lod_max = 3.0;
        assert_eq!(samp_pin(&p), 3);
        // no mip filter
        p.minf = 0;
        assert_eq!(samp_pin(&p), -1);
        p.minf = MIN_NEAREST_MIPMAP_NEAREST;
        // a range, not a pin
        p.lod_max = 4.0;
        assert_eq!(samp_pin(&p), -1);
        p.lod_max = 3.0;
        // not a whole number
        p.lod_min = 3.5;
        p.lod_max = 3.5;
        assert_eq!(samp_pin(&p), -1);
        // out of range
        p.lod_min = 16.0;
        p.lod_max = 16.0;
        assert_eq!(samp_pin(&p), -1);
        p.lod_min = -1.0;
        p.lod_max = -1.0;
        assert_eq!(samp_pin(&p), -1);
        // NaN: never a pin
        p.lod_min = f32::NAN;
        p.lod_max = f32::NAN;
        assert_eq!(samp_pin(&p), -1);
    }

    #[test]
    fn view_levels_rules() {
        // a view of the whole chain over an attachment at level 1: cut to the level below
        assert_eq!(view_levels(0, 4, 1, -1), (0, 1, 2));
        // the attachment is the view's first level: left as it is
        assert_eq!(view_levels(1, 3, 1, -1), (1, 3, 0));
        // a single-level view: left as it is
        assert_eq!(view_levels(0, 1, 0, -1), (0, 1, 0));
        // the attachment past the view: left as it is
        assert_eq!(view_levels(0, 2, 5, -1), (0, 2, 0));
        // the attachment below the view: left as it is
        assert_eq!(view_levels(2, 2, 1, -1), (2, 2, 0));
        // a pinned level other than the attachment: that level alone, below it
        assert_eq!(view_levels(0, 4, 2, 0), (0, 1, 1));
        // and above it
        assert_eq!(view_levels(0, 4, 1, 3), (3, 1, 1));
        // a pin past the view's last level: its last level
        assert_eq!(view_levels(0, 2, 0, 9), (1, 1, 1));
        // a pin equal to the attachment: the cut below runs
        assert_eq!(view_levels(0, 4, 2, 2), (0, 2, 2));
    }

    /// The C's `fb_view_levels` written out as it reads, for the sweep below.
    fn c_view_levels(l0: u32, nl: u32, att: u32, pin: i32) -> (u32, u32, i32) {
        if att < l0 || att.wrapping_sub(l0) >= nl || nl < 2 {
            return (l0, nl, 0);
        }
        if pin >= 0 {
            let lv = l0.wrapping_add(if (pin as u32) < nl { pin as u32 } else { nl.wrapping_sub(1) });
            if lv != att {
                return (lv, 1, 1);
            }
        }
        if att > l0 {
            return (l0, att.wrapping_sub(l0), 2);
        }
        (l0, nl, 0)
    }

    #[test]
    fn view_levels_matches_the_c_over_every_small_value() {
        for l0 in 0..6u32 {
            for nl in 0..6u32 {
                for att in 0..6u32 {
                    for pin in [-1, 0, 1, 2, 3, 5, 9] {
                        assert_eq!(view_levels(l0, nl, att, pin), c_view_levels(l0, nl, att, pin), "l0 {l0} nl {nl} att {att} pin {pin}");
                    }
                }
            }
        }
    }

    #[test]
    fn swz_rules() {
        assert_eq!(swz(0), SWIZZLE_ZERO);
        assert_eq!(swz(1), VK_COMPONENT_SWIZZLE_ONE);
        assert_eq!(swz(2), VK_COMPONENT_SWIZZLE_R);
        assert_eq!(swz(5), VK_COMPONENT_SWIZZLE_A);
        assert_eq!(swz(6), VK_COMPONENT_SWIZZLE_IDENTITY);
        assert_eq!(swz(-1), VK_COMPONENT_SWIZZLE_IDENTITY);
    }

    #[test]
    fn soft_view_shifts_the_levels() {
        // a view inside the image: shifted by the base
        assert_eq!(soft_view(2, 2, 3), (0, 3));
        // a view below the base: starts at the image's level 0, the left-out levels cut off
        assert_eq!(soft_view(2, 0, 3), (0, 1));
        assert_eq!(soft_view(2, 1, 1), (0, 1)); // at least one level is left
        // no base: unchanged
        assert_eq!(soft_view(0, 3, 2), (3, 2));
    }
}