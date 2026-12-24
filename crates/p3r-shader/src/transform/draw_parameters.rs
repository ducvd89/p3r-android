//! `DrawParametersReplace`.

use super::TransformContext;
use crate::error::Result;
use crate::ir::OpId;
use crate::types::{FeatureFlags, Instruction, IoVariable, OperandType, StorageKind, constants};

pub fn run_pass(context: &mut TransformContext, node: OpId) -> Result<OpId> {
    if context.accessor.query_has_constant_buffer_draw_parameters() {
        if replace_constant_buffer_with_draw_parameters(context, node)? {
            *context.used_features |= FeatureFlags::DrawParameters;
        }
    } else if has_constant_buffer_draw_parameters(context, node) {
        *context.used_features |= FeatureFlags::DrawParameters;
    }
    Ok(node)
}

/// The word offset in `c[0]` a source reads.
fn c0_word(context: &TransformContext, node: OpId, index: usize) -> Option<i32> {
    let operand = &context.ir[context.ir[node].get_source(index)?];
    (operand.kind() == OperandType::ConstantBuffer && operand.cbuf_slot() == 0)
        .then(|| operand.cbuf_offset())
}

fn replace_constant_buffer_with_draw_parameters(
    context: &mut TransformContext,
    node: OpId,
) -> Result<bool> {
    let mut modified = false;
    for index in 0..context.ir[node].sources_count() {
        // Only the base instance; the base vertex and the draw index stay in c0.
        if c0_word(context, node, index) == Some(constants::NVN_BASE_INSTANCE_BYTE_OFFSET / 4) {
            let ir = &mut *context.ir;
            let value = ir.local();
            let variable = ir.constant(IoVariable::BaseInstance.value());
            let load = ir.new_op_storage(
                Instruction::Load,
                StorageKind::Input,
                Some(value),
                &[variable],
            );
            ir.add_before(node, load);
            ir.set_source(node, index, Some(value))?;
            modified = true;
        }
    }
    Ok(modified)
}

fn has_constant_buffer_draw_parameters(context: &TransformContext, node: OpId) -> bool {
    (0..context.ir[node].sources_count()).any(|index| {
        c0_word(context, node, index).is_some_and(|word| {
            [
                constants::NVN_BASE_VERTEX_BYTE_OFFSET / 4,
                constants::NVN_BASE_INSTANCE_BYTE_OFFSET / 4,
                constants::NVN_DRAW_INDEX_BYTE_OFFSET / 4,
            ]
            .contains(&word)
        })
    })
}
