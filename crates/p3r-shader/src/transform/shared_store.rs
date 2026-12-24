//! `SharedStoreSmallIntCas`.

use super::TransformContext;
use crate::error::Result;
use crate::ir::OpId;
use crate::opt::bindless::utils::delete_node;
use crate::types::{HelperFunctionName, Instruction, StorageKind};

pub fn run_pass(context: &mut TransformContext, node: OpId) -> Result<OpId> {
    let ir = &mut *context.ir;
    let name = match ir[node].storage_kind {
        StorageKind::SharedMemory8 => HelperFunctionName::SharedStore8,
        StorageKind::SharedMemory16 => HelperFunctionName::SharedStore16,
        _ => return Ok(node),
    };
    if ir[node].inst() != Instruction::Store {
        return Ok(node);
    }
    let memory_id = ir[node].src(0)?;
    let byte_offset = ir[node].src(1)?;
    let value = ir[node].src(2)?;
    let memory_id = ir[memory_id].value();
    let function_id = context
        .hfm
        .get_or_create_memory_function_id(ir, name, memory_id)?;
    let id = ir.constant(function_id);
    let call = ir.new_op(Instruction::Call, None, &[id, byte_offset, value]);
    ir.add_before(node, call);
    delete_node(ir, node)?;
    Ok(call)
}
