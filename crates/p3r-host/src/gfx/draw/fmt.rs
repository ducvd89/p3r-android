//! NVN formats and fixed-function values as Vulkan's (`vka_draw.c`), and the primitive topologies.

use crate::gfx::nvn::obj::{blend_func as func, BlendSt};
use crate::gfx::vk::*;
use crate::vred_once;

/// `NVNdrawPrimitive`.
pub mod primitive {
    pub const POINTS: i32 = 0x0;
    pub const LINES: i32 = 0x1;
    pub const LINE_LOOP: i32 = 0x2;
    pub const LINE_STRIP: i32 = 0x3;
    pub const TRIANGLES: i32 = 0x4;
    pub const TRIANGLE_STRIP: i32 = 0x5;
    pub const TRIANGLE_FAN: i32 = 0x6;
    pub const QUADS: i32 = 0x7;
    pub const QUAD_STRIP: i32 = 0x8;
    pub const POLYGON: i32 = 0x9;
    pub const LINES_ADJACENCY: i32 = 0xA;
    pub const LINE_STRIP_ADJACENCY: i32 = 0xB;
    pub const TRIANGLES_ADJACENCY: i32 = 0xC;
    pub const TRIANGLE_STRIP_ADJACENCY: i32 = 0xD;
}

/// `DMSH_VK_TYPE_*`: the class of a shader input.
pub const TYPE_FLOAT: u32 = 0;
pub const TYPE_SINT: u32 = 1;
pub const TYPE_UINT: u32 = 2;

macro_rules! row {
    ($a:ident $b:ident $c:ident $d:ident $e:ident $f:ident $g:ident $h:ident $i:ident $j:ident $k:ident $l:ident) => {
        [$a, $b, $c, $d, $e, $f, $g, $h, $i, $j, $k, $l]
    };
}

/// NVN vertex formats 0x01-0x30: four rows (1-4 components) of {UNORM8, SNORM8, UINT8, SINT8, FLOAT16,
/// UNORM16, SNORM16, UINT16, SINT16, FLOAT32, UINT32, SINT32}.
const VROW: [[VkFormat; 12]; 4] = [
    row!(VK_FORMAT_R8_UNORM VK_FORMAT_R8_SNORM VK_FORMAT_R8_UINT VK_FORMAT_R8_SINT VK_FORMAT_R16_SFLOAT VK_FORMAT_R16_UNORM VK_FORMAT_R16_SNORM VK_FORMAT_R16_UINT VK_FORMAT_R16_SINT VK_FORMAT_R32_SFLOAT VK_FORMAT_R32_UINT VK_FORMAT_R32_SINT),
    row!(VK_FORMAT_R8G8_UNORM VK_FORMAT_R8G8_SNORM VK_FORMAT_R8G8_UINT VK_FORMAT_R8G8_SINT VK_FORMAT_R16G16_SFLOAT VK_FORMAT_R16G16_UNORM VK_FORMAT_R16G16_SNORM VK_FORMAT_R16G16_UINT VK_FORMAT_R16G16_SINT VK_FORMAT_R32G32_SFLOAT VK_FORMAT_R32G32_UINT VK_FORMAT_R32G32_SINT),
    row!(VK_FORMAT_R8G8B8_UNORM VK_FORMAT_R8G8B8_SNORM VK_FORMAT_R8G8B8_UINT VK_FORMAT_R8G8B8_SINT VK_FORMAT_R16G16B16_SFLOAT VK_FORMAT_R16G16B16_UNORM VK_FORMAT_R16G16B16_SNORM VK_FORMAT_R16G16B16_UINT VK_FORMAT_R16G16B16_SINT VK_FORMAT_R32G32B32_SFLOAT VK_FORMAT_R32G32B32_UINT VK_FORMAT_R32G32B32_SINT),
    row!(VK_FORMAT_R8G8B8A8_UNORM VK_FORMAT_R8G8B8A8_SNORM VK_FORMAT_R8G8B8A8_UINT VK_FORMAT_R8G8B8A8_SINT VK_FORMAT_R16G16B16A16_SFLOAT VK_FORMAT_R16G16B16A16_UNORM VK_FORMAT_R16G16B16A16_SNORM VK_FORMAT_R16G16B16A16_UINT VK_FORMAT_R16G16B16A16_SINT VK_FORMAT_R32G32B32A32_SFLOAT VK_FORMAT_R32G32B32A32_UINT VK_FORMAT_R32G32B32A32_SINT),
];

/// Integers read as floats: [components][8 / 16 bits][unsigned / signed].
const VSCALED: [[[VkFormat; 2]; 2]; 4] = [
    [[VK_FORMAT_R8_USCALED, VK_FORMAT_R8_SSCALED], [VK_FORMAT_R16_USCALED, VK_FORMAT_R16_SSCALED]],
    [[VK_FORMAT_R8G8_USCALED, VK_FORMAT_R8G8_SSCALED], [VK_FORMAT_R16G16_USCALED, VK_FORMAT_R16G16_SSCALED]],
    [[VK_FORMAT_R8G8B8_USCALED, VK_FORMAT_R8G8B8_SSCALED], [VK_FORMAT_R16G16B16_USCALED, VK_FORMAT_R16G16B16_SSCALED]],
    [[VK_FORMAT_R8G8B8A8_USCALED, VK_FORMAT_R8G8B8A8_SSCALED], [VK_FORMAT_R16G16B16A16_USCALED, VK_FORMAT_R16G16B16A16_SSCALED]],
];

/// What [`vin_format`] answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VinFormat {
    /// `VK_FORMAT_UNDEFINED`: not mapped.
    pub fmt: VkFormat,
    /// The format is not the NVN one: values may differ from the hardware's fetch.
    pub changed: bool,
    /// The class the shader's input must be declared with instead (`TYPE_SINT` / `TYPE_UINT`), 0 none.
    pub retype: u32,
    /// An integer read as float, fetched as integers: the vertex module converts it.
    pub cvt: bool,
}

/// The Vulkan format for NVN vertex format `f` whose shader input has class `want`: the format's own
/// when its class matches, else the same layout in that class (Vulkan wants the classes equal). An
/// integer format into a float input keeps its own format and asks for the input's class to change: the
/// hardware puts the integer's bits in the register the shader bit-casts.
pub fn vin_format(f: i32, want: u32, scaled_cvt: bool) -> VinFormat {
    let made = |fmt| VinFormat { fmt, changed: false, retype: 0, cvt: false };
    let changed = |fmt| VinFormat { fmt, changed: true, retype: 0, cvt: false };
    let n: usize; // row (components - 1)
    let col: usize;
    if (0x01..=0x30).contains(&f) {
        n = ((f - 1) / 12) as usize;
        col = ((f - 1) % 12) as usize;
    } else if (0x51..=0x68).contains(&f) {
        // integers read as floats: USCALED / SSCALED, none for 32 bits
        let i = ((f - 0x51) >> 1) as usize;
        let sg = ((f - 0x51) & 1) as usize;
        let bits = 8 << (i % 3);
        n = i / 3;
        col = match bits {
            8 => 2 + sg,
            16 => 7 + sg,
            _ => 10 + sg,
        };
        if bits < 32 && want == TYPE_FLOAT {
            if scaled_cvt {
                let retype = if sg != 0 { TYPE_SINT } else { TYPE_UINT };
                return VinFormat { fmt: VROW[n][col], changed: false, retype, cvt: true };
            }
            return made(VSCALED[n][usize::from(bits == 16)][sg]);
        }
        if want == TYPE_FLOAT {
            return changed(VROW[n][col]);
        }
    } else {
        let p = match f {
            0x3D => VK_FORMAT_A2B10G10R10_UNORM_PACK32,
            0x69 => VK_FORMAT_A2B10G10R10_SNORM_PACK32,
            0x3F => VK_FORMAT_B10G11R11_UFLOAT_PACK32,
            0x9A => VK_FORMAT_B8G8R8A8_UNORM,
            _ => VK_FORMAT_UNDEFINED,
        };
        if p != VK_FORMAT_UNDEFINED && want != TYPE_FLOAT {
            return changed(if want == TYPE_UINT { VK_FORMAT_R32_UINT } else { VK_FORMAT_R32_SINT });
        }
        return made(p);
    }
    // the class of each column
    const CLS: [u32; 12] = [0, 0, 2, 1, 0, 0, 0, 2, 1, 0, 2, 1];
    if CLS[col] == want {
        return made(VROW[n][col]);
    }
    if want == TYPE_FLOAT {
        return VinFormat { fmt: VROW[n][col], changed: false, retype: CLS[col], cvt: false };
    }
    let bits = if col < 4 {
        8
    } else if col < 9 {
        16
    } else {
        32
    };
    // the integer of the same width, in the class asked
    let base = match bits {
        8 => 2,
        16 => 7,
        _ => 10,
    };
    changed(VROW[n][base + usize::from(want == TYPE_SINT)])
}

pub fn blend_factor(f: i32) -> VkBlendFactor {
    match f {
        func::ZERO => VK_BLEND_FACTOR_ZERO,
        func::ONE => VK_BLEND_FACTOR_ONE,
        func::SRC_COLOR => VK_BLEND_FACTOR_SRC_COLOR,
        func::ONE_MINUS_SRC_COLOR => VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
        func::SRC_ALPHA => VK_BLEND_FACTOR_SRC_ALPHA,
        func::ONE_MINUS_SRC_ALPHA => VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
        func::DST_ALPHA => VK_BLEND_FACTOR_DST_ALPHA,
        func::ONE_MINUS_DST_ALPHA => VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA,
        func::DST_COLOR => VK_BLEND_FACTOR_DST_COLOR,
        func::ONE_MINUS_DST_COLOR => VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
        func::SRC_ALPHA_SATURATE => VK_BLEND_FACTOR_SRC_ALPHA_SATURATE,
        func::SRC1_COLOR => VK_BLEND_FACTOR_SRC1_COLOR,
        func::ONE_MINUS_SRC1_COLOR => VK_BLEND_FACTOR_ONE_MINUS_SRC1_COLOR,
        func::SRC1_ALPHA => VK_BLEND_FACTOR_SRC1_ALPHA,
        func::ONE_MINUS_SRC1_ALPHA => VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA,
        func::CONSTANT_COLOR => VK_BLEND_FACTOR_CONSTANT_COLOR,
        func::ONE_MINUS_CONSTANT_COLOR => VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR,
        func::CONSTANT_ALPHA => VK_BLEND_FACTOR_CONSTANT_ALPHA,
        func::ONE_MINUS_CONSTANT_ALPHA => VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA,
        _ => VK_BLEND_FACTOR_ONE,
    }
}

/// `NVNblendEquation` 1-5 are Vulkan's 0-4.
pub fn blend_op(e: i32) -> VkBlendOp {
    if (1..=5).contains(&e) {
        e - 1
    } else {
        VK_BLEND_OP_ADD
    }
}

/// Whether the factor reads the second source (NVN's numbers are a range).
pub fn is_src1(f: i32) -> bool {
    (func::SRC1_COLOR..=func::ONE_MINUS_SRC1_ALPHA).contains(&f)
}

/// A second-source factor with that source read as zero; any other factor unchanged.
pub fn zero_src1(f: i32) -> i32 {
    match f {
        func::SRC1_COLOR | func::SRC1_ALPHA => func::ZERO,
        func::ONE_MINUS_SRC1_COLOR | func::ONE_MINUS_SRC1_ALPHA => func::ONE,
        _ => f,
    }
}

/// The game sets no advanced blend mode: the state's own blend functions are used, and a mode is
/// reported once.
pub fn adv_blend(b: BlendSt) -> BlendSt {
    if b.adv() != 0 {
        vred_once!("advanced blend mode {:#x} has no fixed-function equivalent: the state's blend functions are used", b.adv());
    }
    b
}

/// NVN primitive to Vulkan topology, and how its indices are expanded on the CPU: 1 quads, 2 line loop,
/// 0 none, -1 not drawable.
pub fn topology(prim: i32) -> (VkPrimitiveTopology, i32) {
    use primitive as p;
    match prim {
        p::POINTS => (VK_PRIMITIVE_TOPOLOGY_POINT_LIST, 0),
        p::LINES => (VK_PRIMITIVE_TOPOLOGY_LINE_LIST, 0),
        p::LINE_LOOP => (VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 2),
        p::LINE_STRIP => (VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, 0),
        p::TRIANGLES => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 0),
        // a quad strip rasterizes as the triangle strip of its vertices
        p::TRIANGLE_STRIP | p::QUAD_STRIP => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, 0),
        p::TRIANGLE_FAN | p::POLYGON => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN, 0),
        p::QUADS => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 1),
        p::LINES_ADJACENCY => (VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY, 0),
        p::LINE_STRIP_ADJACENCY => (VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY, 0),
        p::TRIANGLES_ADJACENCY => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST_WITH_ADJACENCY, 0),
        p::TRIANGLE_STRIP_ADJACENCY => (VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY, 0),
        _ => (VK_PRIMITIVE_TOPOLOGY_POINT_LIST, -1),
    }
}

/// The pipeline's topology: one of each class, the draw sets its own dynamically.
pub fn topo_class(t: VkPrimitiveTopology) -> VkPrimitiveTopology {
    match t {
        VK_PRIMITIVE_TOPOLOGY_POINT_LIST => t,
        VK_PRIMITIVE_TOPOLOGY_LINE_LIST
        | VK_PRIMITIVE_TOPOLOGY_LINE_STRIP
        | VK_PRIMITIVE_TOPOLOGY_LINE_LIST_WITH_ADJACENCY
        | VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY => VK_PRIMITIVE_TOPOLOGY_LINE_LIST,
        _ => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
    }
}

#[cfg(test)]
mod tests;
