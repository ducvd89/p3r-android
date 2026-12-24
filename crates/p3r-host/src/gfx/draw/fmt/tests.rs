//! The expected values are read off the C's tables: VROW's columns are UN8 SN8 UI8 SI8 F16 UN16 SN16
//! UI16 SI16 F32 UI32 SI32, and formats 0x01-0x30 run row by row (1 to 4 components).

use super::*;

const F: u32 = TYPE_FLOAT;
const S: u32 = TYPE_SINT;
const U: u32 = TYPE_UINT;

#[test]
fn vertex_formats_match_the_c() {
    // (f, want, scaled_cvt, fmt, changed, retype, cvt)
    #[rustfmt::skip]
    let t: &[(i32, u32, bool, VkFormat, bool, u32, bool)] = &[
        (0x01, F, false, VK_FORMAT_R8_UNORM, false, 0, false),
        (0x01, S, false, VK_FORMAT_R8_SINT, true, 0, false),
        (0x01, U, true, VK_FORMAT_R8_UINT, true, 0, false),
        (0x02, U, false, VK_FORMAT_R8_UINT, true, 0, false),
        (0x02, S, false, VK_FORMAT_R8_SINT, true, 0, false),
        (0x03, F, false, VK_FORMAT_R8_UINT, false, U, false),
        (0x03, S, false, VK_FORMAT_R8_SINT, true, 0, false),
        (0x03, U, false, VK_FORMAT_R8_UINT, false, 0, false),
        (0x04, F, false, VK_FORMAT_R8_SINT, false, S, false),
        (0x04, U, false, VK_FORMAT_R8_UINT, true, 0, false),
        (0x05, F, false, VK_FORMAT_R16_SFLOAT, false, 0, false),
        (0x05, U, false, VK_FORMAT_R16_UINT, true, 0, false),
        (0x05, S, false, VK_FORMAT_R16_SINT, true, 0, false),
        (0x07, U, false, VK_FORMAT_R16_UINT, true, 0, false),
        (0x08, F, true, VK_FORMAT_R16_UINT, false, U, false),
        (0x09, F, true, VK_FORMAT_R16_SINT, false, S, false),
        (0x0A, F, false, VK_FORMAT_R32_SFLOAT, false, 0, false),
        (0x0A, S, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x0A, U, false, VK_FORMAT_R32_UINT, true, 0, false),
        (0x0B, F, false, VK_FORMAT_R32_UINT, false, U, false),
        (0x0B, S, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x0C, F, false, VK_FORMAT_R32_SINT, false, S, false),
        (0x0D, F, false, VK_FORMAT_R8G8_UNORM, false, 0, false),
        (0x0F, F, false, VK_FORMAT_R8G8_UINT, false, U, false),
        (0x14, F, false, VK_FORMAT_R16G16_UINT, false, U, false),
        (0x11, F, false, VK_FORMAT_R16G16_SFLOAT, false, 0, false),
        (0x19, F, false, VK_FORMAT_R8G8B8_UNORM, false, 0, false),
        (0x22, F, false, VK_FORMAT_R32G32B32_SFLOAT, false, 0, false),
        (0x25, F, false, VK_FORMAT_R8G8B8A8_UNORM, false, 0, false),
        (0x26, F, false, VK_FORMAT_R8G8B8A8_SNORM, false, 0, false),
        (0x29, F, false, VK_FORMAT_R16G16B16A16_SFLOAT, false, 0, false),
        (0x2E, F, false, VK_FORMAT_R32G32B32A32_SFLOAT, false, 0, false),
        (0x30, F, false, VK_FORMAT_R32G32B32A32_SINT, false, S, false),
        (0x30, U, false, VK_FORMAT_R32G32B32A32_UINT, true, 0, false),
        (0x00, F, false, VK_FORMAT_UNDEFINED, false, 0, false),
        (0x31, F, false, VK_FORMAT_UNDEFINED, false, 0, false),
        (0x31, U, true, VK_FORMAT_UNDEFINED, false, 0, false),
        (0x50, F, false, VK_FORMAT_UNDEFINED, false, 0, false),
        (0x3D, F, false, VK_FORMAT_A2B10G10R10_UNORM_PACK32, false, 0, false),
        (0x3D, U, false, VK_FORMAT_R32_UINT, true, 0, false),
        (0x3D, S, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x3F, F, true, VK_FORMAT_B10G11R11_UFLOAT_PACK32, false, 0, false),
        (0x69, F, false, VK_FORMAT_A2B10G10R10_SNORM_PACK32, false, 0, false),
        (0x9A, F, false, VK_FORMAT_B8G8R8A8_UNORM, false, 0, false),
        (0x9A, S, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x51, F, false, VK_FORMAT_R8_USCALED, false, 0, false),
        (0x51, F, true, VK_FORMAT_R8_UINT, false, U, true),
        (0x52, F, false, VK_FORMAT_R8_SSCALED, false, 0, false),
        (0x52, F, true, VK_FORMAT_R8_SINT, false, S, true),
        (0x52, U, true, VK_FORMAT_R8_UINT, true, 0, false),
        (0x53, F, false, VK_FORMAT_R16_USCALED, false, 0, false),
        (0x53, F, true, VK_FORMAT_R16_UINT, false, U, true),
        (0x54, S, true, VK_FORMAT_R16_SINT, false, 0, false),
        (0x55, F, false, VK_FORMAT_R32_UINT, true, 0, false),
        (0x55, F, true, VK_FORMAT_R32_UINT, true, 0, false),
        (0x55, U, false, VK_FORMAT_R32_UINT, false, 0, false),
        (0x55, S, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x56, F, false, VK_FORMAT_R32_SINT, true, 0, false),
        (0x57, F, false, VK_FORMAT_R8G8_USCALED, false, 0, false),
        (0x5F, F, false, VK_FORMAT_R16G16B16_USCALED, false, 0, false),
        (0x63, F, false, VK_FORMAT_R8G8B8A8_USCALED, false, 0, false),
        (0x66, F, false, VK_FORMAT_R16G16B16A16_SSCALED, false, 0, false),
        (0x66, F, true, VK_FORMAT_R16G16B16A16_SINT, false, S, true),
        (0x68, F, false, VK_FORMAT_R32G32B32A32_SINT, true, 0, false),
    ];
    for &(f, want, cvt_on, fmt, changed, retype, cvt) in t {
        assert_eq!(vin_format(f, want, cvt_on), VinFormat { fmt, changed, retype, cvt }, "f {f:#x} want {want} cvt {cvt_on}");
    }
}

#[test]
fn vertex_formats_hold_their_rules_for_every_number() {
    for f in 0..=0xFFi32 {
        let mapped = matches!(f, 0x01..=0x30 | 0x51..=0x68 | 0x3D | 0x3F | 0x69 | 0x9A);
        for want in [F, S, U] {
            for on in [false, true] {
                let r = vin_format(f, want, on);
                assert_eq!(r.fmt != VK_FORMAT_UNDEFINED, mapped, "f {f:#x}");
                assert!(mapped || (!r.changed && !r.cvt && r.retype == 0));
                assert!(r.retype == 0 || want == F);
                // a conversion only for 8 and 16 bit integers read as floats, with the switch on
                let narrow = (0x51..=0x68).contains(&f) && ((f - 0x51) >> 1) % 3 != 2;
                assert_eq!(r.cvt, on && want == F && narrow, "f {f:#x}");
            }
        }
    }
}

#[test]
fn every_blend_factor_and_equation() {
    let t = [
        (0x1, VK_BLEND_FACTOR_ZERO),
        (0x2, VK_BLEND_FACTOR_ONE),
        (0x3, VK_BLEND_FACTOR_SRC_COLOR),
        (0x4, VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR),
        (0x5, VK_BLEND_FACTOR_SRC_ALPHA),
        (0x6, VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA),
        (0x7, VK_BLEND_FACTOR_DST_ALPHA),
        (0x8, VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA),
        (0x9, VK_BLEND_FACTOR_DST_COLOR),
        (0xA, VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR),
        (0xB, VK_BLEND_FACTOR_SRC_ALPHA_SATURATE),
        (0x10, VK_BLEND_FACTOR_SRC1_COLOR),
        (0x11, VK_BLEND_FACTOR_ONE_MINUS_SRC1_COLOR),
        (0x12, VK_BLEND_FACTOR_SRC1_ALPHA),
        (0x13, VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA),
        (0x61, VK_BLEND_FACTOR_CONSTANT_COLOR),
        (0x62, VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR),
        (0x63, VK_BLEND_FACTOR_CONSTANT_ALPHA),
        (0x64, VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA),
    ];
    for f in -1..=0x80 {
        let want = t.iter().find(|e| e.0 == f).map_or(VK_BLEND_FACTOR_ONE, |e| e.1);
        assert_eq!(blend_factor(f), want, "f {f:#x}");
        assert_eq!(is_src1(f), (0x10..=0x13).contains(&f), "f {f:#x}");
        let z = match f {
            0x10 | 0x12 => 0x1,
            0x11 | 0x13 => 0x2,
            _ => f,
        };
        assert_eq!(zero_src1(f), z, "f {f:#x}");
    }
    assert_eq!([1, 2, 3, 4, 5].map(blend_op), [0, 1, 2, 3, 4]);
    assert_eq!([0, 6, -1, i32::MIN].map(blend_op), [VK_BLEND_OP_ADD; 4]);
}

#[test]
fn every_primitive() {
    let t = [
        (0x0, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 0),
        (0x1, VK_PRIMITIVE_TOPOLOGY_LINE_LIST, 0),
        (0x2, VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 2),
        (0x3, VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 0),
        (0x4, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 0),
        (0x5, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 0),
        (0x6, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN, 0),
        (0x7, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 1),
        (0x8, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 0),
        (0x9, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN, 0),
        (0xA, VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY, 0),
        (0xB, VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY, 0),
        (0xC, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST_WITH_ADJACENCY, 0),
        (0xD, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY, 0),
        (0xE, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, -1),
        (-1, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, -1),
    ];
    for (p, topo, expand) in t {
        assert_eq!(topology(p), (topo, expand), "prim {p:#x}");
    }
}

#[test]
fn the_pipeline_takes_one_topology_of_each_class() {
    let line = [
        VK_PRIMITIVE_TOPOLOGY_LINE_LIST,
        VK_PRIMITIVE_TOPOLOGY_LINE_STRIP,
        VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY,
        VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY,
    ];
    for t in line {
        assert_eq!(topo_class(t), VK_PRIMITIVE_TOPOLOGY_LINE_LIST);
    }
    let tri = [
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN,
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST_WITH_ADJACENCY,
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY,
    ];
    for t in tri {
        assert_eq!(topo_class(t), VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST);
    }
    assert_eq!(topo_class(VK_PRIMITIVE_TOPOLOGY_POINT_LIST), VK_PRIMITIVE_TOPOLOGY_POINT_LIST);
}

#[test]
fn an_advanced_mode_leaves_the_state_s_functions() {
    let mut b = BlendSt::new(0);
    b.set_adv(0x8);
    let r = adv_blend(b);
    assert_eq!(r.w, b.w);
}
