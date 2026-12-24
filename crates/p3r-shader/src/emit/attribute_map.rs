//! `Instructions/AttributeMap.cs`: attribute byte offsets to I/O variables. `CreateOutputStore` belongs to the direct-CBE pass and is
//! not here.

use super::context::EmitterContext;
use crate::defs::{ShaderDefinitions, attribute_consts};
use crate::error::{Error, Result};
use crate::ir::OperandId;
use crate::types::{AggregateType, IoVariable, ShaderStage, StorageKind};

const VERTEX: u8 = 1 << ShaderStage::Vertex as u8;
const TESS_CONTROL: u8 = 1 << ShaderStage::TessellationControl as u8;
const TESS_EVAL: u8 = 1 << ShaderStage::TessellationEvaluation as u8;
const GEOMETRY: u8 = 1 << ShaderStage::Geometry as u8;
const FRAGMENT: u8 = 1 << ShaderStage::Fragment as u8;
const NONE: u8 = 0;
const TESSELLATION: u8 = TESS_CONTROL | TESS_EVAL;
const VTG: u8 = VERTEX | TESSELLATION | GEOMETRY;
const TGF: u8 = TESSELLATION | GEOMETRY | FRAGMENT;
const ALL_GRAPHICS: u8 = VERTEX | TESSELLATION | GEOMETRY | FRAGMENT;

#[derive(Clone, Copy)]
struct AttributeEntry {
    base_offset: i32,
    kind: AggregateType,
    io_variable: IoVariable,
    input_mask: u8,
    output_mask: u8,
}

/// One `Add` call: (offset, type, variable, inputs, outputs, count, upper bound).
type Row = (i32, AggregateType, IoVariable, u8, u8, i32, i32);

fn find(rows: &[Row], offset: i32) -> Option<AttributeEntry> {
    rows.iter()
        .find(|&&(base, kind, _, _, _, count, upper)| {
            let end = (base + 4 * count * element_count(kind)).min(upper);
            offset >= base && offset < end && (offset - base) % 4 == 0
        })
        .map(
            |&(base_offset, kind, io_variable, input_mask, output_mask, _, _)| AttributeEntry {
                base_offset,
                kind,
                io_variable,
                input_mask,
                output_mask,
            },
        )
}

fn lookup(offset: i32, per_patch: bool) -> Option<AttributeEntry> {
    use AggregateType as T;
    use IoVariable as V;
    let v4 = T::Vector4 | T::FP32;
    let v3 = T::Vector3 | T::FP32;
    let v2 = T::Vector2 | T::FP32;
    let max = 0x400;
    if per_patch {
        return find(
            &[
                (
                    0x000,
                    v4,
                    V::TessellationLevelOuter,
                    TESS_EVAL,
                    TESS_CONTROL,
                    1,
                    max,
                ),
                (
                    0x010,
                    v2,
                    V::TessellationLevelInner,
                    TESS_EVAL,
                    TESS_CONTROL,
                    1,
                    max,
                ),
                (
                    0x018,
                    v4,
                    V::UserDefined,
                    TESS_EVAL,
                    TESS_CONTROL,
                    31,
                    0x200,
                ),
            ],
            offset,
        );
    }
    #[rustfmt::skip]
    let rows = [
        (0x060, T::S32, V::PrimitiveId, TGF, GEOMETRY, 1, max),
        (0x064, T::S32, V::Layer, FRAGMENT, VTG, 1, max),
        (0x068, T::S32, V::ViewportIndex, FRAGMENT, VTG, 1, max),
        (0x06c, T::FP32, V::PointSize, NONE, VTG, 1, max),
        (0x070, v4, V::Position, TGF, VTG, 1, max),
        (0x080, v4, V::UserDefined, ALL_GRAPHICS, VTG, 32, max),
        (0x280, v4, V::FrontColorDiffuse, TGF, VTG, 1, max),
        (0x290, v4, V::FrontColorSpecular, TGF, VTG, 1, max),
        (0x2a0, v4, V::BackColorDiffuse, TGF, VTG, 1, max),
        (0x2b0, v4, V::BackColorSpecular, TGF, VTG, 1, max),
        (0x2c0, T::Array | T::FP32, V::ClipDistance, TGF, VTG, 8, max),
        (0x2e0, v2, V::PointCoord, FRAGMENT, NONE, 1, max),
        (0x2e8, T::FP32, V::FogCoord, TGF, VTG, 1, max),
        (0x2f0, v2, V::TessellationCoord, TESS_EVAL, NONE, 1, max),
        (0x2f8, T::S32, V::InstanceId, VERTEX, NONE, 1, max),
        (0x2fc, T::S32, V::VertexId, VERTEX, NONE, 1, max),
        (0x300, v4, V::TextureCoord, TGF, VTG, 1, max),
        (0x3a0, T::Array | T::S32, V::ViewportMask, FRAGMENT, VTG, 1, max),
        (0x3a8, v3, V::BaryCoordNoPersp, FRAGMENT, NONE, 1, max),
        (attribute_consts::BARY_COORD_X, v3, V::BaryCoord, FRAGMENT, NONE, 1, max),
        (0x3fc, T::Bool, V::FrontFacing, FRAGMENT, NONE, 1, max),
    ];
    find(&rows, offset)
}

fn has_stage(mask: u8, stage: ShaderStage) -> bool {
    mask & (1 << stage as u8) != 0
}

fn element_count(kind: AggregateType) -> i32 {
    match kind & AggregateType::ElementCountMask {
        AggregateType::Vector2 => 2,
        AggregateType::Vector3 => 3,
        AggregateType::Vector4 => 4,
        _ => 1,
    }
}

fn is_supported_by_host(context: &EmitterContext, io_variable: IoVariable) -> bool {
    let stage = context.tc.stage();
    let accessor = context.tc.accessor;
    if io_variable == IoVariable::ViewportIndex
        && stage != ShaderStage::Geometry
        && stage != ShaderStage::Fragment
    {
        accessor.query_host_supports_viewport_index_vertex_tessellation()
    } else if io_variable == IoVariable::ViewportMask {
        accessor.query_host_supports_viewport_mask()
    } else {
        true
    }
}

fn io_variable_of(stage: ShaderStage, entry: AttributeEntry) -> IoVariable {
    if entry.io_variable == IoVariable::Position && stage == ShaderStage::Fragment {
        IoVariable::FragmentCoord
    } else {
        entry.io_variable
    }
}

fn type_of(
    definitions: &ShaderDefinitions,
    is_output: bool,
    inner_index: i32,
    entry: AttributeEntry,
) -> Result<AggregateType> {
    let location = inner_index / 4;
    let kind = match entry.io_variable {
        IoVariable::UserDefined => definitions.user_defined_type(location, is_output),
        IoVariable::FragmentOutputColor => definitions.fragment_output_color_type(location),
        _ => Some(entry.kind),
    };
    kind.ok_or_else(|| Error(format!("no type for the attribute at location {location}")))
}

/// The indices of a load or store, after the primitive vertex or invocation id has its place: (that operand, the indices after it).
/// `vertex` is the operand that is not an array index.
fn indices(
    context: &mut EmitterContext,
    vertex: Option<OperandId>,
    inner_index: i32,
    element_count: i32,
    is_array: bool,
    has_array_index: bool,
) -> (Option<OperandId>, Vec<OperandId>) {
    let has_element_index = element_count > 1;
    if has_array_index && has_element_index {
        let array_index = context.constant(inner_index / element_count);
        let element_index = context.constant(inner_index % element_count);
        match vertex {
            Some(v) if !is_array => (Some(array_index), vec![v, element_index]),
            _ => (vertex, vec![array_index, element_index]),
        }
    } else if has_array_index || has_element_index {
        let index = context.constant(inner_index);
        match vertex {
            Some(v) if !is_array && has_array_index => (Some(index), vec![v]),
            _ => (vertex, vec![index]),
        }
    } else {
        (vertex, Vec::new())
    }
}

fn not_valid(context: &EmitterContext, offset: i32, per_patch: bool) -> Option<AttributeEntry> {
    let entry = lookup(offset, per_patch);
    if entry.is_none() {
        context
            .tc
            .accessor
            .log(&format!("Attribute offset 0x{offset:X} is not valid."));
    }
    entry
}

fn check(context: &EmitterContext, offset: i32, entry: AttributeEntry, mask: u8) -> bool {
    let stage = context.tc.stage();
    let variable = entry.io_variable.name();
    if !has_stage(mask, stage) {
        context.tc.accessor.log(&format!(
            "Attribute offset 0x{offset:X} ({variable}) is not valid for stage {}.",
            stage.name()
        ));
        return false;
    }
    if !is_supported_by_host(context, entry.io_variable) {
        context.tc.accessor.log(&format!(
            "Attribute offset 0x{offset:X} ({variable}) is not supported by the host for stage {}.",
            stage.name()
        ));
        return false;
    }
    true
}

pub fn generate_attribute_load(
    context: &mut EmitterContext,
    mut prim_vertex: Option<OperandId>,
    offset: i32,
    is_output: bool,
    is_per_patch: bool,
) -> Result<OperandId> {
    let Some(entry) = not_valid(context, offset, is_per_patch) else {
        return Ok(context.constant(0));
    };
    let mask = if is_output {
        entry.output_mask
    } else {
        entry.input_mask
    };
    if !check(context, offset, entry, mask) {
        return Ok(context.constant(0));
    }
    if has_invocation_id(context.tc.stage(), is_output) && !is_per_patch {
        prim_vertex =
            Some(context.load_io(StorageKind::Input, IoVariable::InvocationId, None, &[]));
    }
    let inner_index = (offset - entry.base_offset) / 4;
    let storage_kind = match (is_per_patch, is_output) {
        (true, true) => StorageKind::OutputPerPatch,
        (true, false) => StorageKind::InputPerPatch,
        (false, true) => StorageKind::Output,
        (false, false) => StorageKind::Input,
    };
    let io_variable = io_variable_of(context.tc.stage(), entry);
    let kind = type_of(&context.tc.definitions, is_output, inner_index, entry)?;
    let is_array = kind.has_flag(AggregateType::Array);
    let has_array_index = is_array
        || context
            .tc
            .definitions
            .has_per_location_input_or_output(io_variable, is_output);
    let (first, rest) = indices(
        context,
        prim_vertex,
        inner_index,
        element_count(kind),
        is_array,
        has_array_index,
    );
    Ok(context.load_io(storage_kind, io_variable, first, &rest))
}

pub fn generate_attribute_store(
    context: &mut EmitterContext,
    offset: i32,
    is_per_patch: bool,
    value: OperandId,
) -> Result<()> {
    let Some(entry) = not_valid(context, offset, is_per_patch) else {
        return Ok(());
    };
    if !check(context, offset, entry, entry.output_mask) {
        return Ok(());
    }
    let invocation_id = (has_invocation_id(context.tc.stage(), true) && !is_per_patch)
        .then(|| context.load_io(StorageKind::Input, IoVariable::InvocationId, None, &[]));
    let inner_index = (offset - entry.base_offset) / 4;
    let storage_kind = if is_per_patch {
        StorageKind::OutputPerPatch
    } else {
        StorageKind::Output
    };
    let io_variable = io_variable_of(context.tc.stage(), entry);
    let kind = type_of(&context.tc.definitions, true, inner_index, entry)?;
    let is_array = kind.has_flag(AggregateType::Array);
    let has_array_index = is_array
        || context
            .tc
            .definitions
            .has_per_location_input_or_output(io_variable, true);
    let (first, rest) = indices(
        context,
        invocation_id,
        inner_index,
        element_count(kind),
        is_array,
        has_array_index,
    );
    context.store_io(storage_kind, io_variable, first, &rest, value);
    Ok(())
}

/// `GetIoVariable(definitions, offset, out location)`.
pub fn get_io_variable(definitions: &ShaderDefinitions, offset: i32) -> (IoVariable, i32) {
    let Some(entry) = lookup(offset, false) else {
        return (IoVariable::Invalid, 0);
    };
    if !has_stage(entry.output_mask, definitions.stage) {
        return (IoVariable::Invalid, 0);
    }
    let location = if definitions.has_per_location_input_or_output(entry.io_variable, true) {
        (offset - entry.base_offset) / 16
    } else {
        0
    };
    (io_variable_of(definitions.stage, entry), location)
}

pub fn has_primitive_vertex(stage: ShaderStage, is_output: bool) -> bool {
    !is_output
        && matches!(
            stage,
            ShaderStage::TessellationControl
                | ShaderStage::TessellationEvaluation
                | ShaderStage::Geometry
        )
}

pub fn has_invocation_id(stage: ShaderStage, is_output: bool) -> bool {
    is_output && stage == ShaderStage::TessellationControl
}
