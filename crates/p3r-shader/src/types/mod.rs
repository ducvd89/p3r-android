//! The C#'s enums and small value types, with its numbers, its member names and the helpers it hangs on them.

mod raw;
mod instruction;
mod macros;
mod texture;

pub use raw::*;
pub use instruction::Instruction;
pub(crate) use macros::{net_enum, net_flags};
pub use texture::*;

use crate::error::{Result, fail};

net_enum!(StorageKind: u8 {
    None, Input, InputPerPatch, Output, OutputPerPatch, ConstantBuffer, StorageBuffer, LocalMemory, SharedMemory,
    SharedMemory8, SharedMemory16, GlobalMemory, GlobalMemoryS8, GlobalMemoryS16, GlobalMemoryU8, GlobalMemoryU16,
    GlobalMemoryVector,
});

impl StorageKind {
    pub fn is_input_or_output(self) -> bool {
        matches!(
            self,
            Self::Input | Self::InputPerPatch | Self::Output | Self::OutputPerPatch
        )
    }

    pub fn is_output(self) -> bool {
        matches!(self, Self::Output | Self::OutputPerPatch)
    }

    pub fn is_per_patch(self) -> bool {
        matches!(self, Self::InputPerPatch | Self::OutputPerPatch)
    }
}

net_enum!(IoVariable: u8 {
    Invalid, BackColorDiffuse, BackColorSpecular, BaseInstance, BaseVertex, ClipDistance, CtaId, DrawIndex, FogCoord,
    FragmentCoord, FragmentOutputColor, FragmentOutputDepth, FrontColorDiffuse, FrontColorSpecular, FrontFacing,
    GlobalId, InstanceId, InstanceIndex, InvocationId, Layer, PatchVertices, PointCoord, PointSize, Position,
    PrimitiveId, SampleId, SubgroupEqMask, SubgroupGeMask, SubgroupGtMask, SubgroupLaneId, SubgroupLeMask,
    SubgroupLtMask, TessellationCoord, TessellationLevelInner, TessellationLevelOuter, TextureCoord, ThreadId,
    ThreadKill, UserDefined, VertexId, VertexIndex, ViewportIndex, ViewportMask, HelperInvocation, BaryCoord,
    BaryCoordNoPersp, DirectCbeAddressLow, DirectCbeAddressHigh, IsbeOutput, UserDefinedPerVertex,
});

net_enum!(OperandType: u8 {
    Argument, Constant, ConstantBuffer, Label, LocalVariable, Register, Undefined,
});

net_flags!(AggregateType: u32 {
    Invalid = 0,
    Void = 1,
    Bool = 2,
    FP32 = 3,
    FP64 = 4,
    S32 = 5,
    U32 = 6,
    ElementTypeMask = 0xff,
    ElementCountMask = 3 << 8,
    Scalar = 0,
    Vector2 = 1 << 8,
    Vector3 = 2 << 8,
    Vector4 = 3 << 8,
    Array = 1 << 10,
});

#[allow(non_upper_case_globals)]
impl AggregateType {
    pub const ElementCountShift: u32 = 8;

    pub fn size_in_bytes(self) -> i32 {
        let element = match self & Self::ElementTypeMask {
            Self::Bool | Self::FP32 | Self::S32 | Self::U32 => 4,
            Self::FP64 => 8,
            _ => 0,
        };
        match self & Self::ElementCountMask {
            Self::Vector2 => element * 2,
            Self::Vector3 => element * 3,
            Self::Vector4 => element * 4,
            _ => element,
        }
    }
}

net_enum!(ShaderStage: u8 {
    Compute, Vertex, TessellationControl, TessellationEvaluation, Geometry, Fragment, Count,
});

impl ShaderStage {
    pub fn supports_render_scale(self) -> bool {
        matches!(self, Self::Vertex | Self::Fragment | Self::Compute)
    }

    pub fn is_vtg(self) -> bool {
        matches!(
            self,
            Self::Vertex
                | Self::TessellationControl
                | Self::TessellationEvaluation
                | Self::Geometry
        )
    }
}

net_enum!(InputTopology: u8 {
    Points, Lines, LinesAdjacency, Triangles, TrianglesAdjacency,
});

impl InputTopology {
    pub fn input_vertex_count(self) -> i32 {
        match self {
            Self::Points => 1,
            Self::Lines => 2,
            Self::LinesAdjacency => 4,
            Self::Triangles => 3,
            Self::TrianglesAdjacency => 6,
        }
    }

    pub fn input_vertex_count_no_adjacency(self) -> i32 {
        match self {
            Self::Points => 1,
            Self::Lines | Self::LinesAdjacency => 2,
            Self::Triangles | Self::TrianglesAdjacency => 3,
        }
    }
}

net_enum!(TargetApi: u8 { OpenGL, Vulkan });
net_enum!(TargetLanguage: u8 { Glsl, Spirv, Arb });
net_enum!(TessPatchType: u8 { Isolines = 0, Triangles = 1, Quads = 2 });
net_enum!(TessSpacing: u8 { EqualSpacing = 0, FractionalEventSpacing = 1, FractionalOddSpacing = 2 });
net_enum!(AlphaTestOp: u8 {
    // `default(AlphaTestOp)` is 0, which the C# gives no name
    Unset = 0, Never = 1, Less, Equal, LessOrEqual, Greater, NotEqual, GreaterOrEqual, Always,
});
net_enum!(BufferLayout: u8 { Std140, Std430 });
net_enum!(AstBlockType: u8 { DoWhile, If, Else, ElseIf, Main, While });
net_enum!(FunctionType: u8 { User, Unused, BuiltInFSIBegin, BuiltInFSIEnd });
net_enum!(RegisterType: u8 { Flag, Gpr, Predicate, Uniform, UniformPredicate, Shadow });
net_enum!(HelperFunctionName: u8 {
    Invalid, ConvertDoubleToFloat, ConvertFloatToDouble, Hmma16816F16, SharedFence, SharedAtomicMaxS32,
    SharedAtomicMinS32, SharedStore8, SharedStore16, Shuffle, ShuffleDown, ShuffleUp, ShuffleXor, TexelFetchScale,
    TextureSizeUnscale,
});
net_enum!(SupportBufferField: u8 {
    FragmentAlphaTest, FragmentIsBgra, ViewportInverse, ViewportSize, FragmentRenderScaleCount, RenderScale,
    TfeOffset, TfeVertexCount,
});

/// `SupportBuffer.Binding`.
pub const SUPPORT_BUFFER_BINDING: i32 = 0;

net_flags!(FeatureFlags: u32 {
    None = 0,
    FragCoordXY = 1 << 1,
    Bindless = 1 << 2,
    InstanceId = 1 << 3,
    DrawParameters = 1 << 4,
    RtLayer = 1 << 5,
    Shuffle = 1 << 6,
    ViewportIndex = 1 << 7,
    ViewportMask = 1 << 8,
    FixedFuncAttr = 1 << 9,
    LocalMemory = 1 << 10,
    SharedMemory = 1 << 11,
    Store = 1 << 12,
    VtgAsCompute = 1 << 13,
    DirectCbe = 1 << 14,
});

net_flags!(TranslationFlags: u32 {
    None = 0,
    VertexA = 1 << 0,
    Compute = 1 << 1,
    DebugMode = 1 << 2,
    MetalImageAtomics = 1 << 3,
    Ampere = 1 << 4,
    TaskShader = 1 << 5,
    MeshShader = 1 << 6,
    MetalUniformBounds = 1 << 7,
    MetalBufferImageBias = 1 << 8,
    MetalStorageBounds = 1 << 9,
});

net_flags!(HelperFunctionsMask: u32 {
    MultiplyHighS32 = 1 << 2,
    MultiplyHighU32 = 1 << 3,
    SwizzleAdd = 1 << 10,
    FSI = 1 << 11,
});

net_flags!(BufferUsageFlags: u8 {
    None = 0,
    Write = 1 << 0,
    Bounded = 1 << 1,
});

net_flags!(AttributeType: u8 {
    Float = 0,
    Sint = 1,
    Uint = 2,
    Sscaled = 3,
    Uscaled = 4,
    Packed = 1 << 6,
    PackedRgb10A2Signed = 1 << 7,
    AnyPacked = (1 << 6) | (1 << 7),
});

impl AttributeType {
    pub fn aggregate(self) -> Result<AggregateType> {
        match self & !Self::AnyPacked {
            Self::Float => Ok(AggregateType::FP32),
            Self::Sint => Ok(AggregateType::S32),
            Self::Uint => Ok(AggregateType::U32),
            _ => fail!("Invalid attribute type {}.", self.0),
        }
    }

    pub fn as_aggregate(self, supports_scaled_formats: bool) -> Result<AggregateType> {
        let scaled = |other| {
            if supports_scaled_formats {
                AggregateType::FP32
            } else {
                other
            }
        };
        match self & !Self::AnyPacked {
            Self::Float => Ok(AggregateType::FP32),
            Self::Sint => Ok(AggregateType::S32),
            Self::Uint => Ok(AggregateType::U32),
            Self::Sscaled => Ok(scaled(AggregateType::S32)),
            Self::Uscaled => Ok(scaled(AggregateType::U32)),
            _ => fail!("Invalid attribute type {}.", self.0),
        }
    }
}

/// `Decoders/RegisterConsts.cs`.
pub mod register_consts {
    pub const GPRS_COUNT: i32 = 255;
    pub const PREDS_COUNT: i32 = 7;
    pub const FLAGS_COUNT: i32 = 4;
    pub const UNIFORMS_COUNT: i32 = 63;
    pub const UNIFORM_PREDS_COUNT: i32 = 7;
    pub const SHADOWS_COUNT: i32 = 256;
    pub const TOTAL_COUNT: i32 = GPRS_COUNT
        + PREDS_COUNT
        + FLAGS_COUNT
        + UNIFORMS_COUNT
        + UNIFORM_PREDS_COUNT
        + SHADOWS_COUNT;
    pub const REGISTER_ZERO_INDEX: i32 = GPRS_COUNT;
    pub const PREDICATE_TRUE_INDEX: i32 = PREDS_COUNT;
    pub const UNIFORM_ZERO_INDEX: i32 = UNIFORMS_COUNT;
    pub const UNIFORM_PREDICATE_TRUE_INDEX: i32 = UNIFORM_PREDS_COUNT;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Register {
    pub index: i32,
    pub kind: RegisterType,
}

impl Register {
    pub fn new(index: i32, kind: RegisterType) -> Self {
        Self { index, kind }
    }

    pub fn is_rz(self) -> bool {
        self.kind == RegisterType::Gpr && self.index == register_consts::REGISTER_ZERO_INDEX
    }

    pub fn is_pt(self) -> bool {
        self.kind == RegisterType::Predicate && self.index == register_consts::PREDICATE_TRUE_INDEX
    }

    pub fn is_urz(self) -> bool {
        self.kind == RegisterType::Uniform && self.index == register_consts::UNIFORM_ZERO_INDEX
    }

    pub fn is_upt(self) -> bool {
        self.kind == RegisterType::UniformPredicate
            && self.index == register_consts::UNIFORM_PREDICATE_TRUE_INDEX
    }
}

/// `IrConsts`.
pub mod ir_consts {
    pub const FALSE: i32 = 0;
    pub const TRUE: i32 = -1;
}

/// `Constants.cs`.
pub mod constants {
    pub const CONSTANT_BUFFER_SIZE: i32 = 0x10000;
    pub const MAX_ATTRIBUTES: i32 = 16;
    pub const ALL_ATTRIBUTES_MASK: i32 = (u32::MAX >> (32 - MAX_ATTRIBUTES)) as i32;
    pub const NVN_BASE_VERTEX_BYTE_OFFSET: i32 = 0x640;
    pub const NVN_BASE_INSTANCE_BYTE_OFFSET: i32 = 0x644;
    pub const NVN_DRAW_INDEX_BYTE_OFFSET: i32 = 0x648;
    pub const NX_FIRST_UNIFORM_SLOT: i32 = 3;
    pub const NX_UNIFORM_SLOTS: i32 = 14;
    pub const NX_UNIFORM_SIZES_BANK: i32 = 25;
    pub const NX_BUFFER_IMAGE_BIAS_BANK: i32 = 26;
    pub const NX_BUFFER_IMAGE_BIASES: i32 = 512;
    pub const NX_STORAGE_LENGTHS_BANK: i32 = 27;
    pub const NX_STORAGE_LENGTH_SLOTS: i32 = 32;
}

/// `Translation/IoUsage.cs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoUsage {
    used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub user_defined_map: i32,
}

impl IoUsage {
    pub fn new(
        used_features: FeatureFlags,
        clip_distances_written: u8,
        user_defined_map: i32,
    ) -> Self {
        Self {
            used_features,
            clip_distances_written,
            user_defined_map,
        }
    }

    pub fn uses_rt_layer(self) -> bool {
        self.used_features.has_flag(FeatureFlags::RtLayer)
    }

    pub fn uses_viewport_index(self) -> bool {
        self.used_features.has_flag(FeatureFlags::ViewportIndex)
    }

    pub fn uses_viewport_mask(self) -> bool {
        self.used_features.has_flag(FeatureFlags::ViewportMask)
    }

    pub fn combine(self, other: Self) -> Self {
        Self::new(
            self.used_features | other.used_features,
            self.clip_distances_written | other.clip_distances_written,
            self.user_defined_map | other.user_defined_map,
        )
    }
}
