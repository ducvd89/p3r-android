//! SPIR-V enumerants, only those the code generator uses. Made from the C# `spirv.cs`.

macro_rules! enums {
    ($($name:ident { $($k:ident = $v:literal,)* })*) => {$(
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub struct $name(pub u32);
        impl $name {
            $(pub const $k: Self = Self($v);)*
        }
    )*};
}

enums! {
    Capability {
        SHADER = 1,
        GEOMETRY = 2,
        TESSELLATION = 3,
        FLOAT64 = 10,
        INT64 = 11,
        IMAGE_GATHER_EXTENDED = 25,
        SAMPLE_RATE_SHADING = 35,
        SAMPLED_BUFFER = 46,
        IMAGE_BUFFER = 47,
        STORAGE_IMAGE_EXTENDED_FORMATS = 49,
        IMAGE_QUERY = 50,
        TRANSFORM_FEEDBACK = 53,
        GROUP_NON_UNIFORM_VOTE = 62,
        GROUP_NON_UNIFORM_BALLOT = 64,
        GROUP_NON_UNIFORM_SHUFFLE = 65,
        DRAW_PARAMETERS = 4427,
        GEOMETRY_SHADER_PASSTHROUGH_NV = 5251,
        SHADER_VIEWPORT_INDEX_LAYER_EXT = 5254,
        SHADER_VIEWPORT_MASK_NV = 5255,
        MESH_SHADING_EXT = 5283,
        FRAGMENT_BARYCENTRIC_KHR = 5284,
        SHADER_NON_UNIFORM = 5301,
        SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING = 5307,
        STORAGE_IMAGE_ARRAY_NON_UNIFORM_INDEXING = 5309,
        PHYSICAL_STORAGE_BUFFER_ADDRESSES = 5347,
        FRAGMENT_SHADER_PIXEL_INTERLOCK_EXT = 5378,
    }
    Decoration {
        SPEC_ID = 1,
        BLOCK = 2,
        BUFFER_BLOCK = 3,
        ARRAY_STRIDE = 6,
        BUILT_IN = 11,
        NO_PERSPECTIVE = 13,
        FLAT = 14,
        PATCH = 15,
        INVARIANT = 18,
        COHERENT = 23,
        LOCATION = 30,
        COMPONENT = 31,
        INDEX = 32,
        BINDING = 33,
        DESCRIPTOR_SET = 34,
        OFFSET = 35,
        XFB_BUFFER = 36,
        XFB_STRIDE = 37,
        NO_CONTRACTION = 42,
        PASSTHROUGH_NV = 5250,
        PER_PRIMITIVE_EXT = 5271,
        NON_UNIFORM = 5300,
    }
    BuiltIn {
        POSITION = 0,
        POINT_SIZE = 1,
        CLIP_DISTANCE = 3,
        CULL_DISTANCE = 4,
        VERTEX_ID = 5,
        INSTANCE_ID = 6,
        PRIMITIVE_ID = 7,
        INVOCATION_ID = 8,
        LAYER = 9,
        VIEWPORT_INDEX = 10,
        TESS_LEVEL_OUTER = 11,
        TESS_LEVEL_INNER = 12,
        TESS_COORD = 13,
        PATCH_VERTICES = 14,
        FRAG_COORD = 15,
        POINT_COORD = 16,
        FRONT_FACING = 17,
        SAMPLE_ID = 18,
        FRAG_DEPTH = 22,
        HELPER_INVOCATION = 23,
        NUM_WORKGROUPS = 24,
        WORKGROUP_ID = 26,
        LOCAL_INVOCATION_ID = 27,
        GLOBAL_INVOCATION_ID = 28,
        LOCAL_INVOCATION_INDEX = 29,
        SUBGROUP_LOCAL_INVOCATION_ID = 41,
        VERTEX_INDEX = 42,
        INSTANCE_INDEX = 43,
        SUBGROUP_EQ_MASK = 4416,
        SUBGROUP_GE_MASK = 4417,
        SUBGROUP_GT_MASK = 4418,
        SUBGROUP_LE_MASK = 4419,
        SUBGROUP_LT_MASK = 4420,
        BASE_VERTEX = 4424,
        BASE_INSTANCE = 4425,
        DRAW_INDEX = 4426,
        VIEWPORT_MASK_NV = 5253,
        BARY_COORD_KHR = 5286,
        BARY_COORD_NO_PERSP_KHR = 5287,
        PRIMITIVE_POINT_INDICES_EXT = 5294,
        PRIMITIVE_TRIANGLE_INDICES_EXT = 5296,
        CULL_PRIMITIVE_EXT = 5299,
    }
    StorageClass {
        UNIFORM_CONSTANT = 0,
        INPUT = 1,
        UNIFORM = 2,
        OUTPUT = 3,
        WORKGROUP = 4,
        PRIVATE = 6,
        FUNCTION = 7,
        IMAGE = 11,
        STORAGE_BUFFER = 12,
        PHYSICAL_STORAGE_BUFFER = 5349,
        TASK_PAYLOAD_WORKGROUP_EXT = 5402,
    }
    ExecutionModel {
        VERTEX = 0,
        TESSELLATION_CONTROL = 1,
        TESSELLATION_EVALUATION = 2,
        GEOMETRY = 3,
        FRAGMENT = 4,
        GL_COMPUTE = 5,
        TASK_EXT = 5364,
        MESH_EXT = 5365,
    }
    ExecutionMode {
        INVOCATIONS = 0,
        SPACING_EQUAL = 1,
        SPACING_FRACTIONAL_EVEN = 2,
        SPACING_FRACTIONAL_ODD = 3,
        VERTEX_ORDER_CW = 4,
        VERTEX_ORDER_CCW = 5,
        ORIGIN_UPPER_LEFT = 7,
        ORIGIN_LOWER_LEFT = 8,
        EARLY_FRAGMENT_TESTS = 9,
        XFB = 11,
        DEPTH_REPLACING = 12,
        LOCAL_SIZE = 17,
        INPUT_POINTS = 19,
        INPUT_LINES = 20,
        INPUT_LINES_ADJACENCY = 21,
        TRIANGLES = 22,
        INPUT_TRIANGLES_ADJACENCY = 23,
        QUADS = 24,
        ISOLINES = 25,
        OUTPUT_VERTICES = 26,
        OUTPUT_POINTS = 27,
        OUTPUT_LINE_STRIP = 28,
        OUTPUT_TRIANGLE_STRIP = 29,
        OUTPUT_PRIMITIVES_EXT = 5270,
        OUTPUT_TRIANGLES_EXT = 5298,
        PIXEL_INTERLOCK_ORDERED_EXT = 5366,
    }
    ImageFormat {
        UNKNOWN = 0,
        RGBA32F = 1,
        RGBA16F = 2,
        R32F = 3,
        RGBA8 = 4,
        RGBA8_SNORM = 5,
        RG32F = 6,
        RG16F = 7,
        R11F_G11F_B10F = 8,
        R16F = 9,
        RGBA16 = 10,
        RGB10_A2 = 11,
        RG16 = 12,
        RG8 = 13,
        R16 = 14,
        R8 = 15,
        RGBA16_SNORM = 16,
        RG16_SNORM = 17,
        RG8_SNORM = 18,
        R16_SNORM = 19,
        R8_SNORM = 20,
        RGBA32I = 21,
        RGBA16I = 22,
        RGBA8I = 23,
        R32I = 24,
        RG32I = 25,
        RG16I = 26,
        RG8I = 27,
        R16I = 28,
        R8I = 29,
        RGBA32UI = 30,
        RGBA16UI = 31,
        RGBA8UI = 32,
        R32UI = 33,
        RGB10A2UI = 34,
        RG32UI = 35,
        RG16UI = 36,
        RG8UI = 37,
        R16UI = 38,
        R8UI = 39,
    }
    Dim {
        DIM1_D = 0,
        DIM2_D = 1,
        DIM3_D = 2,
        CUBE = 3,
        BUFFER = 5,
    }
    AddressingModel {
        LOGICAL = 0,
        PHYSICAL_STORAGE_BUFFER64 = 5348,
    }
    MemoryModel {
        GLSL450 = 1,
    }
    Scope {
        DEVICE = 1,
        WORKGROUP = 2,
        SUBGROUP = 3,
    }
    MemorySemantics {
        ACQUIRE_RELEASE = 8,
        UNIFORM_MEMORY = 64,
        WORKGROUP_MEMORY = 256,
        ATOMIC_COUNTER_MEMORY = 1024,
        IMAGE_MEMORY = 2048,
    }
    ImageOperands {
        NONE = 0,
        BIAS = 1,
        LOD = 2,
        GRAD = 4,
        CONST_OFFSET = 8,
        OFFSET = 16,
        CONST_OFFSETS = 32,
        SAMPLE = 64,
    }
    SelectionControl {
        NONE = 0,
    }
    LoopControl {
        NONE = 0,
    }
    FunctionControl {
        NONE = 0,
    }
    MemoryAccess {
        ALIGNED = 2,
    }
}

/// Instruction opcodes.
pub mod op {
    pub const NAME: u16 = 5;
    pub const MEMBER_NAME: u16 = 6;
    pub const EXTENSION: u16 = 10;
    pub const EXT_INST_IMPORT: u16 = 11;
    pub const EXT_INST: u16 = 12;
    pub const MEMORY_MODEL: u16 = 14;
    pub const ENTRY_POINT: u16 = 15;
    pub const EXECUTION_MODE: u16 = 16;
    pub const CAPABILITY: u16 = 17;
    pub const TYPE_VOID: u16 = 19;
    pub const TYPE_BOOL: u16 = 20;
    pub const TYPE_INT: u16 = 21;
    pub const TYPE_FLOAT: u16 = 22;
    pub const TYPE_VECTOR: u16 = 23;
    pub const TYPE_IMAGE: u16 = 25;
    pub const TYPE_SAMPLER: u16 = 26;
    pub const TYPE_SAMPLED_IMAGE: u16 = 27;
    pub const TYPE_ARRAY: u16 = 28;
    pub const TYPE_RUNTIME_ARRAY: u16 = 29;
    pub const TYPE_STRUCT: u16 = 30;
    pub const TYPE_POINTER: u16 = 32;
    pub const TYPE_FUNCTION: u16 = 33;
    pub const CONSTANT_TRUE: u16 = 41;
    pub const CONSTANT_FALSE: u16 = 42;
    pub const CONSTANT: u16 = 43;
    pub const CONSTANT_COMPOSITE: u16 = 44;
    pub const CONSTANT_NULL: u16 = 46;
    pub const FUNCTION: u16 = 54;
    pub const FUNCTION_PARAMETER: u16 = 55;
    pub const FUNCTION_END: u16 = 56;
    pub const FUNCTION_CALL: u16 = 57;
    pub const VARIABLE: u16 = 59;
    pub const IMAGE_TEXEL_POINTER: u16 = 60;
    pub const LOAD: u16 = 61;
    pub const STORE: u16 = 62;
    pub const ACCESS_CHAIN: u16 = 65;
    pub const ARRAY_LENGTH: u16 = 68;
    pub const DECORATE: u16 = 71;
    pub const MEMBER_DECORATE: u16 = 72;
    pub const VECTOR_EXTRACT_DYNAMIC: u16 = 77;
    pub const VECTOR_SHUFFLE: u16 = 79;
    pub const COMPOSITE_CONSTRUCT: u16 = 80;
    pub const COMPOSITE_EXTRACT: u16 = 81;
    pub const SAMPLED_IMAGE: u16 = 86;
    pub const IMAGE_SAMPLE_IMPLICIT_LOD: u16 = 87;
    pub const IMAGE_SAMPLE_EXPLICIT_LOD: u16 = 88;
    pub const IMAGE_SAMPLE_DREF_IMPLICIT_LOD: u16 = 89;
    pub const IMAGE_SAMPLE_DREF_EXPLICIT_LOD: u16 = 90;
    pub const IMAGE_FETCH: u16 = 95;
    pub const IMAGE_GATHER: u16 = 96;
    pub const IMAGE_DREF_GATHER: u16 = 97;
    pub const IMAGE_READ: u16 = 98;
    pub const IMAGE_WRITE: u16 = 99;
    pub const IMAGE: u16 = 100;
    pub const IMAGE_QUERY_SIZE_LOD: u16 = 103;
    pub const IMAGE_QUERY_SIZE: u16 = 104;
    pub const IMAGE_QUERY_LOD: u16 = 105;
    pub const IMAGE_QUERY_LEVELS: u16 = 106;
    pub const IMAGE_QUERY_SAMPLES: u16 = 107;
    pub const CONVERT_F_TO_U: u16 = 109;
    pub const CONVERT_F_TO_S: u16 = 110;
    pub const CONVERT_S_TO_F: u16 = 111;
    pub const CONVERT_U_TO_F: u16 = 112;
    pub const F_CONVERT: u16 = 115;
    pub const CONVERT_U_TO_PTR: u16 = 120;
    pub const BITCAST: u16 = 124;
    pub const S_NEGATE: u16 = 126;
    pub const F_NEGATE: u16 = 127;
    pub const I_ADD: u16 = 128;
    pub const F_ADD: u16 = 129;
    pub const I_SUB: u16 = 130;
    pub const F_SUB: u16 = 131;
    pub const I_MUL: u16 = 132;
    pub const F_MUL: u16 = 133;
    pub const U_DIV: u16 = 134;
    pub const S_DIV: u16 = 135;
    pub const F_DIV: u16 = 136;
    pub const U_MOD: u16 = 137;
    pub const F_MOD: u16 = 141;
    pub const U_MUL_EXTENDED: u16 = 151;
    pub const S_MUL_EXTENDED: u16 = 152;
    pub const ALL: u16 = 155;
    pub const IS_NAN: u16 = 156;
    pub const LOGICAL_NOT_EQUAL: u16 = 165;
    pub const LOGICAL_OR: u16 = 166;
    pub const LOGICAL_AND: u16 = 167;
    pub const LOGICAL_NOT: u16 = 168;
    pub const SELECT: u16 = 169;
    pub const I_EQUAL: u16 = 170;
    pub const I_NOT_EQUAL: u16 = 171;
    pub const U_GREATER_THAN: u16 = 172;
    pub const S_GREATER_THAN: u16 = 173;
    pub const U_GREATER_THAN_EQUAL: u16 = 174;
    pub const S_GREATER_THAN_EQUAL: u16 = 175;
    pub const U_LESS_THAN: u16 = 176;
    pub const S_LESS_THAN: u16 = 177;
    pub const U_LESS_THAN_EQUAL: u16 = 178;
    pub const S_LESS_THAN_EQUAL: u16 = 179;
    pub const F_ORD_EQUAL: u16 = 180;
    pub const F_ORD_NOT_EQUAL: u16 = 182;
    pub const F_ORD_LESS_THAN: u16 = 184;
    pub const F_ORD_GREATER_THAN: u16 = 186;
    pub const F_ORD_LESS_THAN_EQUAL: u16 = 188;
    pub const F_ORD_GREATER_THAN_EQUAL: u16 = 190;
    pub const SHIFT_RIGHT_LOGICAL: u16 = 194;
    pub const SHIFT_RIGHT_ARITHMETIC: u16 = 195;
    pub const SHIFT_LEFT_LOGICAL: u16 = 196;
    pub const BITWISE_OR: u16 = 197;
    pub const BITWISE_XOR: u16 = 198;
    pub const BITWISE_AND: u16 = 199;
    pub const NOT: u16 = 200;
    pub const BIT_FIELD_INSERT: u16 = 201;
    pub const BIT_FIELD_S_EXTRACT: u16 = 202;
    pub const BIT_FIELD_U_EXTRACT: u16 = 203;
    pub const BIT_REVERSE: u16 = 204;
    pub const BIT_COUNT: u16 = 205;
    pub const D_PDX: u16 = 207;
    pub const D_PDY: u16 = 208;
    pub const EMIT_VERTEX: u16 = 218;
    pub const END_PRIMITIVE: u16 = 219;
    pub const CONTROL_BARRIER: u16 = 224;
    pub const MEMORY_BARRIER: u16 = 225;
    pub const ATOMIC_EXCHANGE: u16 = 229;
    pub const ATOMIC_COMPARE_EXCHANGE: u16 = 230;
    pub const ATOMIC_I_INCREMENT: u16 = 232;
    pub const ATOMIC_I_DECREMENT: u16 = 233;
    pub const ATOMIC_I_ADD: u16 = 234;
    pub const ATOMIC_S_MIN: u16 = 236;
    pub const ATOMIC_U_MIN: u16 = 237;
    pub const ATOMIC_S_MAX: u16 = 238;
    pub const ATOMIC_U_MAX: u16 = 239;
    pub const ATOMIC_AND: u16 = 240;
    pub const ATOMIC_OR: u16 = 241;
    pub const ATOMIC_XOR: u16 = 242;
    pub const PHI: u16 = 245;
    pub const LOOP_MERGE: u16 = 246;
    pub const SELECTION_MERGE: u16 = 247;
    pub const LABEL: u16 = 248;
    pub const BRANCH: u16 = 249;
    pub const BRANCH_CONDITIONAL: u16 = 250;
    pub const KILL: u16 = 252;
    pub const RETURN: u16 = 253;
    pub const RETURN_VALUE: u16 = 254;
    pub const GROUP_NON_UNIFORM_ALL: u16 = 334;
    pub const GROUP_NON_UNIFORM_ANY: u16 = 335;
    pub const GROUP_NON_UNIFORM_ALL_EQUAL: u16 = 336;
    pub const GROUP_NON_UNIFORM_BALLOT: u16 = 339;
    pub const GROUP_NON_UNIFORM_SHUFFLE: u16 = 345;
    pub const GROUP_NON_UNIFORM_SHUFFLE_XOR: u16 = 346;
    pub const GROUP_NON_UNIFORM_SHUFFLE_UP: u16 = 347;
    pub const GROUP_NON_UNIFORM_SHUFFLE_DOWN: u16 = 348;
    pub const BEGIN_INVOCATION_INTERLOCK_EXT: u16 = 5364;
    pub const END_INVOCATION_INTERLOCK_EXT: u16 = 5365;
}
