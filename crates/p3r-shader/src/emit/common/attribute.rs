//! The parts of `InstEmitAttribute` the Ampere emitters call: `EmitAld`, `EmitAst`, `EmitIpa`, `EmitOut`.

use super::get_src_reg;
use crate::defs::{PixelImap, attribute_consts as attr};
use crate::emit::attribute_map::{
    generate_attribute_load, generate_attribute_store, has_invocation_id, has_primitive_vertex,
};
use crate::emit::context::{C, EmitterContext, F};
use crate::emit::enums::IpaOp;
use crate::error::Result;
use crate::ir::OperandId;
use crate::types::{
    AttributeType, Instruction, IoVariable, Register, RegisterType, SUPPORT_BUFFER_BINDING,
    ShaderStage, StorageKind, SupportBufferField, constants, register_consts,
};

const FP32: Instruction = Instruction::FP32;

/// (vecIndex, elemIndex) of an attribute byte address.
fn indexed_address(context: &mut EmitterContext, address: OperandId) -> (OperandId, OperandId) {
    let offset = context.isubtract(address, C(attr::USER_ATTRIBUTE_BASE));
    let vec_index = context.shift_right_u32(offset, C(4));
    let word = context.shift_right_u32(offset, C(2));
    let elem_index = context.bitwise_and(word, C(3));
    (vec_index, elem_index)
}

#[allow(clippy::too_many_arguments)]
pub fn emit_ald(
    context: &mut EmitterContext,
    dest: i32,
    src_a: i32,
    src_b: i32,
    imm11: i32,
    al_size: i32,
    p: bool,
    o: bool,
    phys: bool,
) -> Result<()> {
    // Some attributes are per invocation: no primitive vertex indexing for those.
    let mut has_vertex = has_primitive_vertex(context.tc.stage(), o) && !p;
    if !phys {
        has_vertex &= !matches!(
            imm11,
            attr::PRIMITIVE_ID | attr::TESS_COORD_X | attr::TESS_COORD_Y
        );
    }
    let prim_vertex = has_vertex.then(|| {
        let src = get_src_reg(context, src_b, false);
        context.copy(src)
    });

    for index in 0..al_size + 1 {
        let rd = Register::new(dest + index, RegisterType::Gpr);
        if rd.is_rz() {
            break;
        }
        if phys {
            let src = get_src_reg(context, src_a, false);
            let (vec_index, elem_index) = indexed_address(context, src);
            let storage_kind = if o {
                StorageKind::Output
            } else {
                StorageKind::Input
            };
            let value = context.load_io(
                storage_kind,
                IoVariable::UserDefined,
                prim_vertex,
                &[vec_index, elem_index],
            );
            context.copy_to(rd, value);
        } else if src_b == register_consts::REGISTER_ZERO_INDEX || p {
            let offset = fixed_func_to_user_attribute(context, imm11 + index * 4, o);
            let is_output = o && can_load_output(offset);
            if !p
                && !is_output
                && let Some(value) = try_convert_id_to_index_for_vulkan(context, offset)
            {
                context.copy_to(rd, value);
                continue;
            }
            let mut value = generate_attribute_load(context, prim_vertex, offset, is_output, p)?;
            if !context.tc.definitions.supports_scaled_vertex_formats
                && context.tc.stage() == ShaderStage::Vertex
                && !o
                && (0x80..0x280).contains(&offset)
            {
                // No scaled vertex formats: the integer is converted here.
                let location = (offset - 0x80) >> 4;
                match context.tc.definitions.attribute_type(location) {
                    Some(AttributeType::Sscaled) => value = context.iconvert_s32_to_fp32(value),
                    Some(AttributeType::Uscaled) => value = context.iconvert_u32_to_fp32(value),
                    Some(_) => {}
                    None => crate::error::fail!("no attribute {location}"),
                }
            } else if offset == attr::PRIMITIVE_ID && context.tc.definitions.halve_primitive_id() {
                value = context.shift_right_s32(value, C(1));
            }
            context.copy_to(rd, value);
        } else {
            let offset = fixed_func_to_user_attribute(context, imm11 + index * 4, o);
            let is_output = o && can_load_output(offset);
            let dest = context.arg(rd);
            let value = generate_attribute_load(context, prim_vertex, offset, is_output, false)?;
            context.copy_to(dest, value);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn emit_ast(
    context: &mut EmitterContext,
    src_a: i32,
    data: i32,
    imm11: i32,
    al_size: i32,
    p: bool,
    phys: bool,
) -> Result<()> {
    for index in 0..al_size + 1 {
        if data + index > register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        let rd = Register::new(data + index, RegisterType::Gpr);
        if phys {
            let src = get_src_reg(context, src_a, false);
            let (vec_index, elem_index) = indexed_address(context, src);
            let invocation_id = has_invocation_id(context.tc.stage(), true)
                .then(|| context.load_io(StorageKind::Input, IoVariable::InvocationId, None, &[]));
            context.store_io(
                StorageKind::Output,
                IoVariable::UserDefined,
                invocation_id,
                &[vec_index, elem_index],
                rd,
            );
        } else {
            // TODO (as the C#): indirect stores using Ra.
            let offset = imm11 + index * 4;
            if !context
                .program
                .attribute_usage
                .is_used_output_attribute(offset)
            {
                return Ok(());
            }
            let offset = fixed_func_to_user_attribute(context, offset, true);
            let value = context.arg(rd);
            generate_attribute_store(context, offset, p, value)?;
        }
    }
    Ok(())
}

/// `EmitIpa`. `idx_address`: the whole attribute address of IPA.IDX. `at`: the word of an IPA at an offset from the pixel centre.
#[allow(clippy::too_many_arguments)]
pub fn emit_ipa(
    context: &mut EmitterContext,
    idx_address: Option<OperandId>,
    imm10: i32,
    ipa_op: IpaOp,
    src_b: i32,
    sat: bool,
    dest: i32,
    at: Option<OperandId>,
) -> Result<()> {
    let mut res;
    let mut is_fixed_func = false;

    if let Some(address) = idx_address {
        let (vec_index, elem_index) = indexed_address(context, address);
        res = context.load_io(
            StorageKind::Input,
            IoVariable::UserDefined,
            None,
            &[vec_index, elem_index],
        );
        res = multiply_by_w(context, res);
    } else {
        (is_fixed_func, res) = try_fixed_func_to_user_attribute_ipa(context, imm10)?;

        const BARY: i32 = attr::BARY_COORD_X;
        if (attr::USER_ATTRIBUTE_BASE..attr::USER_ATTRIBUTE_END).contains(&imm10) {
            let index = ((imm10 - attr::USER_ATTRIBUTE_BASE) >> 4) as usize;
            let Some(imap) = context.tc.definitions.imap_types.get(index) else {
                crate::error::fail!("no interpolation type for attribute {index}");
            };
            if imap.first_used_type() == PixelImap::Perspective {
                res = multiply_by_w(context, res);
            }
        } else if imm10 == BARY || imm10 == BARY + 4 || imm10 == BARY + 8 {
            // Perspective barycentric coordinates are read over w, like a perspective attribute.
            res = multiply_by_w(context, res);
        } else if imm10 == attr::POSITION_X || imm10 == attr::POSITION_Y {
            // The shader does not expect scaled coordinates.
            let scale = context.load_binding2(
                StorageKind::ConstantBuffer,
                SUPPORT_BUFFER_BINDING,
                C(SupportBufferField::RenderScale.value()),
                C(0),
            );
            res = context.fp_divide(res, scale, FP32);
            if imm10 == attr::POSITION_Y && context.tc.definitions.y_negate_enabled() {
                let height = context.load_binding2(
                    StorageKind::ConstantBuffer,
                    0,
                    C(SupportBufferField::ViewportSize.value()),
                    C(1),
                );
                res = context.fp_subtract(height, res, FP32);
            }
        } else if imm10 == attr::PRIMITIVE_ID && context.tc.definitions.halve_primitive_id() {
            res = context.shift_right_s32(res, C(1));
        } else if imm10 == attr::FRONT_FACING
            && context.tc.accessor.query_host_has_front_facing_bug()
        {
            let float = context.conditional_select(res, F(1.0), F(0.0));
            let int = context.fp32_convert_to_s32(float);
            let negated = context.inegate(int);
            res = context.icompare_less(negated, C(0));
        }
    }

    if let Some(at) = at
        && ipa_op != IpaOp::Constant
        && (idx_address.is_some() || is_interpolated_float(imm10))
    {
        // The value at an offset is the centre's plus the offset times its screen derivatives. The offset word holds x in bits
        // 8..11 and y in bits 24..27, signed, in 1/16 pixel.
        let ox = offset_coordinate(context, at, 20);
        let oy = offset_coordinate(context, at, 4);
        let ddx = context.value(Instruction::Ddx, &[res]);
        let ddy = context.value(Instruction::Ddy, &[res]);
        let along_x = context.fp_multiply(ddx, ox, FP32);
        let along_y = context.fp_multiply(ddy, oy, FP32);
        let delta = context.fp_add(along_x, along_y, FP32);
        res = context.fp_add(res, delta, FP32);
    }

    if ipa_op == IpaOp::Multiply && !is_fixed_func {
        let multiplier = get_src_reg(context, src_b, false);
        res = context.fp_multiply(res, multiplier, FP32);
    }

    res = context.fp_saturate_if(res, sat, FP32);
    let dest = context.register(dest, RegisterType::Gpr);
    context.copy_to(dest, res);
    Ok(())
}

fn multiply_by_w(context: &mut EmitterContext, value: OperandId) -> OperandId {
    let three = context.constant(3);
    let w = context.load_io(
        StorageKind::Input,
        IoVariable::FragmentCoord,
        None,
        &[three],
    );
    context.fp_multiply(value, w, FP32)
}

fn offset_coordinate(context: &mut EmitterContext, at: OperandId, shift: i32) -> OperandId {
    let shifted = context.shift_left(at, C(shift));
    let signed = context.shift_right_s32(shifted, C(28));
    let float = context.iconvert_s32_to_fp32(signed);
    context.fp_multiply(float, F(1.0 / 16.0), FP32)
}

pub fn emit_out(context: &mut EmitterContext, emit: bool, cut: bool) {
    if !(emit || cut) {
        context.tc.accessor.log("Invalid OUT encoding.");
    }
    if emit {
        if context.tc.definitions.last_in_vertex_pipeline {
            let old = context.prepare_for_vertex_return_locals();
            context.emit_vertex();
            // Restore the output position from before the transformation.
            for (component, local) in old.into_iter().enumerate() {
                if let Some(local) = local {
                    let c = context.constant(component as i32);
                    let position =
                        context.load_io(StorageKind::Input, IoVariable::Position, None, &[c]);
                    context.copy_to(position, local);
                }
            }
        } else {
            context.emit_vertex();
        }
    }
    if cut {
        context.end_primitive();
    }
}

fn can_load_output(attribute: i32) -> bool {
    !matches!(attribute, attr::TESS_COORD_X | attr::TESS_COORD_Y)
}

/// A float attribute the rasterizer interpolates.
fn is_interpolated_float(attribute: i32) -> bool {
    (attr::POSITION_X..attr::VIEWPORT_MASK).contains(&attribute)
        || (0x3a8..attr::BARY_COORD_X + 12).contains(&attribute)
}

/// (is fixed function, the loaded attribute).
fn try_fixed_func_to_user_attribute_ipa(
    context: &mut EmitterContext,
    attribute: i32,
) -> Result<(bool, OperandId)> {
    let fixed = (attr::FRONT_COLOR_DIFFUSE_R..attr::BACK_COLOR_DIFFUSE_R).contains(&attribute)
        || attribute == attr::FOG_COORD
        || (attr::TEX_COORD_BASE..attr::TEX_COORD_END).contains(&attribute);
    if fixed {
        // TODO (as the C#): two sided colours and fog emulation.
        let offset = fixed_func_to_user_attribute(context, attribute, false);
        return Ok((true, generate_ipa_load(context, offset)?));
    }
    if (attr::BACK_COLOR_DIFFUSE_R..attr::CLIP_DISTANCE0).contains(&attribute) {
        let one = if (attribute >> 2) & 3 == 3 { 1.0 } else { 0.0 };
        return Ok((true, context.const_f(one)));
    }
    Ok((false, generate_ipa_load(context, attribute)?))
}

fn generate_ipa_load(context: &mut EmitterContext, offset: i32) -> Result<OperandId> {
    generate_attribute_load(context, None, offset, false, false)
}

fn fixed_func_to_user_attribute(
    context: &mut EmitterContext,
    mut attribute: i32,
    is_output: bool,
) -> i32 {
    let supports_layer = context
        .tc
        .accessor
        .query_host_supports_layer_vertex_tessellation();
    let start = if supports_layer { 0 } else { 1 };

    if attribute == attr::LAYER && context.tc.stage() != ShaderStage::Geometry && !supports_layer {
        attribute = user_attribute(context, attribute, attr::LAYER, 0, is_output);
        context.tc.set_layer_output_attribute(attribute);
    } else if attribute == attr::FOG_COORD {
        attribute = user_attribute(context, attribute, attr::FOG_COORD, start, is_output);
    } else if (attr::FRONT_COLOR_DIFFUSE_R..attr::CLIP_DISTANCE0).contains(&attribute) {
        let base = attr::FRONT_COLOR_DIFFUSE_R;
        attribute = user_attribute(context, attribute, base, start + 1, is_output);
    } else if (attr::TEX_COORD_BASE..attr::TEX_COORD_END).contains(&attribute) {
        let base = attr::TEX_COORD_BASE;
        attribute = user_attribute(context, attribute, base, start + 5, is_output);
    }
    attribute
}

fn user_attribute(
    context: &mut EmitterContext,
    attribute: i32,
    base_attribute: i32,
    base_index: i32,
    is_output: bool,
) -> i32 {
    let index = (attribute - base_attribute) >> 4;
    let user = context
        .program
        .attribute_usage
        .free_user_attribute(is_output, base_index + index);
    if (user as u32) < constants::MAX_ATTRIBUTES as u32 {
        attr::USER_ATTRIBUTE_BASE + user * 16 + (attribute & 0xf)
    } else {
        context.tc.accessor.log(&format!(
            "No enough user attributes for fixed attribute offset 0x{attribute:X}."
        ));
        attribute
    }
}

/// `TryConvertIdToIndexForVulkan`: the target is always Vulkan.
fn try_convert_id_to_index_for_vulkan(
    context: &mut EmitterContext,
    attribute: i32,
) -> Option<OperandId> {
    if attribute == attr::INSTANCE_ID {
        let index = context.load_io(StorageKind::Input, IoVariable::InstanceIndex, None, &[]);
        let base = context.load_io(StorageKind::Input, IoVariable::BaseInstance, None, &[]);
        Some(context.isubtract(index, base))
    } else if attribute == attr::VERTEX_ID {
        Some(context.load_io(StorageKind::Input, IoVariable::VertexIndex, None, &[]))
    } else {
        None
    }
}
