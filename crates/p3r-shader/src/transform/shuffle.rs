//! `ShufflePass`.

use super::TransformContext;
use crate::error::Result;
use crate::ir::OpId;
use crate::opt::bindless::utils::delete_node;
use crate::types::{HelperFunctionName, Instruction};

pub fn run_pass(context: &mut TransformContext, node: OpId) -> Result<OpId> {
    let ir = &mut *context.ir;
    let name = match ir[node].inst() {
        Instruction::Shuffle => HelperFunctionName::Shuffle,
        Instruction::ShuffleDown => HelperFunctionName::ShuffleDown,
        Instruction::ShuffleUp => HelperFunctionName::ShuffleUp,
        Instruction::ShuffleXor => HelperFunctionName::ShuffleXor,
        _ => return Ok(node),
    };
    if ir[node].sources_count() != 3 || ir[node].dests_count() != 2 {
        return Ok(node);
    }
    let subgroup_size = context.accessor.query_host_subgroup_size();
    let function_id = context
        .hfm
        .get_or_create_shuffle_function_id(ir, name, subgroup_size)?;

    let result = ir[node].get_dest(0);
    let valid = ir[node].get_dest(1);
    let value = ir[node].src(0)?;
    let index = ir[node].src(1)?;
    let mask = ir[node].src(2)?;
    ir.assign_dest(node, None);

    let id = ir.constant(function_id);
    let mut arguments = vec![id, value, index, mask];
    arguments.extend(valid);
    let call = ir.new_op(Instruction::Call, result, &arguments);
    ir.add_before(node, call);
    delete_node(ir, node)?;
    Ok(call)
}
