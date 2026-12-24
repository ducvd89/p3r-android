//! `IoMap.cs` and `EnumConversion.cs`.

use crate::error::{Result, fail};
use crate::spv::{BuiltIn, ExecutionModel};
use crate::types::{AggregateType, IoVariable, ShaderStage, StorageKind};

/// At least 16 attributes are guaranteed by the spec.
const MAX_ATTRIBUTES: i32 = 16;

/// `None` where the C# answers `AggregateType.Invalid`.
pub fn spirv_built_in(io_variable: IoVariable) -> Option<(BuiltIn, AggregateType)> {
    use AggregateType as T;
    let array_f32 = T::Array | T::FP32;
    let vec3_f32 = T::Vector3 | T::FP32;
    let vec3_u32 = T::Vector3 | T::U32;
    let vec4_u32 = T::Vector4 | T::U32;
    Some(match io_variable {
        IoVariable::BaryCoord => (BuiltIn::BARY_COORD_KHR, vec3_f32),
        IoVariable::BaryCoordNoPersp => (BuiltIn::BARY_COORD_NO_PERSP_KHR, vec3_f32),
        IoVariable::BaseInstance => (BuiltIn::BASE_INSTANCE, T::S32),
        IoVariable::BaseVertex => (BuiltIn::BASE_VERTEX, T::S32),
        IoVariable::ClipDistance => (BuiltIn::CLIP_DISTANCE, array_f32),
        IoVariable::CtaId => (BuiltIn::WORKGROUP_ID, vec3_u32),
        IoVariable::DrawIndex => (BuiltIn::DRAW_INDEX, T::S32),
        IoVariable::FragmentCoord => (BuiltIn::FRAG_COORD, T::Vector4 | T::FP32),
        IoVariable::FragmentOutputDepth => (BuiltIn::FRAG_DEPTH, T::FP32),
        IoVariable::FrontFacing => (BuiltIn::FRONT_FACING, T::Bool),
        IoVariable::HelperInvocation => (BuiltIn::HELPER_INVOCATION, T::Bool),
        IoVariable::GlobalId => (BuiltIn::GLOBAL_INVOCATION_ID, vec3_u32),
        IoVariable::InstanceId => (BuiltIn::INSTANCE_ID, T::S32),
        IoVariable::InstanceIndex => (BuiltIn::INSTANCE_INDEX, T::S32),
        IoVariable::InvocationId => (BuiltIn::INVOCATION_ID, T::S32),
        IoVariable::Layer => (BuiltIn::LAYER, T::S32),
        IoVariable::PatchVertices => (BuiltIn::PATCH_VERTICES, T::S32),
        IoVariable::PointCoord => (BuiltIn::POINT_COORD, T::Vector2 | T::FP32),
        IoVariable::PointSize => (BuiltIn::POINT_SIZE, T::FP32),
        IoVariable::Position => (BuiltIn::POSITION, T::Vector4 | T::FP32),
        IoVariable::PrimitiveId => (BuiltIn::PRIMITIVE_ID, T::S32),
        IoVariable::SampleId => (BuiltIn::SAMPLE_ID, T::S32),
        IoVariable::SubgroupEqMask => (BuiltIn::SUBGROUP_EQ_MASK, vec4_u32),
        IoVariable::SubgroupGeMask => (BuiltIn::SUBGROUP_GE_MASK, vec4_u32),
        IoVariable::SubgroupGtMask => (BuiltIn::SUBGROUP_GT_MASK, vec4_u32),
        IoVariable::SubgroupLaneId => (BuiltIn::SUBGROUP_LOCAL_INVOCATION_ID, T::U32),
        IoVariable::SubgroupLeMask => (BuiltIn::SUBGROUP_LE_MASK, vec4_u32),
        IoVariable::SubgroupLtMask => (BuiltIn::SUBGROUP_LT_MASK, vec4_u32),
        IoVariable::TessellationCoord => (BuiltIn::TESS_COORD, vec3_f32),
        IoVariable::TessellationLevelInner => (BuiltIn::TESS_LEVEL_INNER, array_f32),
        IoVariable::TessellationLevelOuter => (BuiltIn::TESS_LEVEL_OUTER, array_f32),
        IoVariable::ThreadId => (BuiltIn::LOCAL_INVOCATION_ID, vec3_u32),
        IoVariable::ThreadKill => (BuiltIn::HELPER_INVOCATION, T::Bool),
        IoVariable::VertexId => (BuiltIn::VERTEX_ID, T::S32),
        IoVariable::VertexIndex => (BuiltIn::VERTEX_INDEX, T::S32),
        IoVariable::ViewportIndex => (BuiltIn::VIEWPORT_INDEX, T::S32),
        IoVariable::ViewportMask => (BuiltIn::VIEWPORT_MASK_NV, T::Array | T::S32),
        _ => return None,
    })
}

pub fn built_in_array_length(io_variable: IoVariable) -> i32 {
    match io_variable {
        IoVariable::ClipDistance => 8,
        IoVariable::TessellationLevelInner => 2,
        IoVariable::TessellationLevelOuter => 4,
        IoVariable::ViewportMask => 1,
        IoVariable::UserDefined => MAX_ATTRIBUTES,
        _ => 1,
    }
}

pub fn is_per_vertex(io_variable: IoVariable, stage: ShaderStage, is_output: bool) -> bool {
    matches!(
        io_variable,
        IoVariable::Layer
            | IoVariable::ViewportIndex
            | IoVariable::PointSize
            | IoVariable::Position
            | IoVariable::UserDefined
            | IoVariable::ClipDistance
            | IoVariable::PointCoord
            | IoVariable::ViewportMask
    ) && !is_output
        && matches!(
            stage,
            ShaderStage::TessellationControl
                | ShaderStage::TessellationEvaluation
                | ShaderStage::Geometry
        )
}

pub fn is_per_vertex_built_in(io_variable: IoVariable) -> bool {
    matches!(
        io_variable,
        IoVariable::Position | IoVariable::PointSize | IoVariable::ClipDistance
    )
}

pub fn is_per_vertex_array_built_in(storage_kind: StorageKind, stage: ShaderStage) -> bool {
    if storage_kind == StorageKind::Output {
        stage == ShaderStage::TessellationControl
    } else {
        matches!(
            stage,
            ShaderStage::TessellationControl
                | ShaderStage::TessellationEvaluation
                | ShaderStage::Geometry
        )
    }
}

pub fn per_vertex_struct_field_index(io_variable: IoVariable) -> Result<i32> {
    Ok(match io_variable {
        IoVariable::Position => 0,
        IoVariable::PointSize => 1,
        IoVariable::ClipDistance => 2,
        _ => fail!("Invalid built-in variable {}.", io_variable.name()),
    })
}

pub fn execution_model(stage: ShaderStage) -> Result<ExecutionModel> {
    Ok(match stage {
        ShaderStage::Compute => ExecutionModel::GL_COMPUTE,
        ShaderStage::Vertex => ExecutionModel::VERTEX,
        ShaderStage::TessellationControl => ExecutionModel::TESSELLATION_CONTROL,
        ShaderStage::TessellationEvaluation => ExecutionModel::TESSELLATION_EVALUATION,
        ShaderStage::Geometry => ExecutionModel::GEOMETRY,
        ShaderStage::Fragment => ExecutionModel::FRAGMENT,
        _ => fail!("Invalid shader stage \"{}\".", stage.name()),
    })
}
