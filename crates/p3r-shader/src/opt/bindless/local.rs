//! `ForwardLocalHandles`: a handle spilled to local memory takes the `c[2]` word every store to that word writes.

use std::collections::HashMap;

use super::utils::asg_operation;
use super::{constant, is_c2_word, table::phi_leaves};
use crate::accessor::Accessor;
use crate::error::Result;
use crate::helpers::HelperFunctionManager;
use crate::ir::{BlockId, Ir, OperandId};
use crate::resources::ResourceManager;
use crate::types::{Instruction, OperandType, StorageKind, TextureFlags};

/// Only looked up.
type Stored = HashMap<i32, Vec<OperandId>>;

pub fn forward_local_handles(
    ir: &mut Ir,
    blocks: &[BlockId],
    resource_manager: &ResourceManager,
    hfm: &HelperFunctionManager,
    accessor: &Accessor,
) -> Result<()> {
    let lmem = resource_manager.local_memory_id;
    if lmem < 0 {
        return Ok(());
    }
    let mut stored = Stored::new();
    for &block in blocks {
        for op in ir.ops(block) {
            let node = &ir[op];
            if node.is_phi() {
                continue;
            }
            // A subroutine of the shader's own may store to l[].
            if node.inst() == Instruction::Call
                && node.sources_count() > 0
                && constant(ir, node.src(0)?)
                    .is_some_and(|id| (id as i64) < hfm.own_function_count() as i64)
            {
                return Ok(());
            }
            if node.inst() == Instruction::Store
                && node.storage_kind == StorageKind::LocalMemory
                && constant(ir, node.src(0)?) == Some(lmem)
            {
                if node.sources_count() != 3 {
                    return Ok(());
                }
                // A store at a computed address may write any word.
                let Some(offset) = constant(ir, node.src(1)?) else {
                    return Ok(());
                };
                stored.entry(offset).or_default().push(node.src(2)?);
            }
        }
    }
    if stored.is_empty() {
        return Ok(());
    }

    let mut forwarded = 0;
    for &block in blocks {
        for op in ir.ops(block) {
            let Some(tex) = ir[op].texture() else {
                continue;
            };
            if !tex.flags.intersects(TextureFlags::Bindless) {
                continue;
            }
            let source = ir[op].src(0)?;
            if asg_operation(ir, source).is_none() {
                continue;
            }
            if let Some(handle) = local_handle(ir, source, &stored, lmem, 0)? {
                ir.set_source(op, 0, Some(handle))?;
                forwarded += 1;
            }
        }
    }
    if forwarded != 0 {
        accessor.log(&format!(
            "Bindless handles taken through local memory: {forwarded}."
        ));
    }
    Ok(())
}

fn local_handle(
    ir: &Ir,
    operand: OperandId,
    stored: &Stored,
    lmem: i32,
    depth: i32,
) -> Result<Option<OperandId>> {
    if is_c2_word(ir, operand) {
        return Ok(Some(operand));
    }
    let Some(op) = asg_operation(ir, operand).filter(|_| depth <= 4) else {
        return Ok(None);
    };
    let node = &ir[op];
    if node.inst() != Instruction::Load
        || node.storage_kind != StorageKind::LocalMemory
        || node.sources_count() != 2
        || constant(ir, node.src(0)?) != Some(lmem)
    {
        return Ok(None);
    }
    let Some(values) = constant(ir, node.src(1)?).and_then(|offset| stored.get(&offset)) else {
        return Ok(None);
    };
    let mut one: Option<OperandId> = None;
    for &value in values {
        for leaf in phi_leaves(ir, value)? {
            if ir[leaf].kind() == OperandType::Undefined {
                continue;
            }
            let Some(word) = local_handle(ir, leaf, stored, lmem, depth + 1)? else {
                return Ok(None);
            };
            if one.is_some_and(|one| ir[one].value() != ir[word].value()) {
                return Ok(None);
            }
            one = Some(word);
        }
    }
    Ok(one)
}
