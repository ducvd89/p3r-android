//! The part of `Utils.cs` this pass uses.

use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir, NodeKind, OpId, OperandId};
use crate::types::{Instruction, OperandType};

// The C# recurses; a chain this long would be its stack overflow.
const MAX_PHI_DEPTH: u32 = 4096;

/// The operation that defines the operand, when it is not a phi (`AsgOp as Operation`).
pub fn defining_operation(ir: &Ir, operand: OperandId) -> Option<OpId> {
    ir[operand].asg_op.filter(|&op| !ir[op].is_phi())
}

pub fn defining_phi(ir: &Ir, operand: OperandId) -> Option<OpId> {
    ir[operand].asg_op.filter(|&op| ir[op].is_phi())
}

fn is_same_operand(ir: &Ir, x: Option<OperandId>, y: Option<OperandId>) -> Result<bool> {
    let (Some(x), Some(y)) = (x, y) else {
        fail!("a null operand in a branch condition");
    };
    let (a, b) = (&ir[x], &ir[y]);
    if a.kind() != b.kind() || a.value() != b.value() {
        return Ok(false);
    }
    Ok(x == y
        || matches!(
            a.kind(),
            OperandType::Constant | OperandType::ConstantBuffer
        ))
}

fn are_all_sources_equal(ir: &Ir, node: OpId, other: OpId) -> Result<bool> {
    if ir[node].sources_count() != ir[other].sources_count() {
        return Ok(false);
    }
    for index in 0..ir[node].sources_count() {
        if !is_same_operand(ir, ir[node].get_source(index), ir[other].get_source(index))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn find_branch_source(ir: &Ir, block: BlockId) -> Option<OpId> {
    ir[block].predecessors.iter().find_map(|&source| {
        let last = ir[source].last()?;
        let conditional = !ir[last].is_phi()
            && matches!(
                ir[last].inst(),
                Instruction::BranchIfFalse | Instruction::BranchIfTrue
            );
        (conditional && ir[source].next() == Some(block)).then_some(last)
    })
}

/// Whether the branch into the query block is the branch into the current one (only the top-most condition).
fn block_conditions_match(ir: &Ir, current: BlockId, query: BlockId) -> Result<bool> {
    let (Some(current), Some(query)) = (
        find_branch_source(ir, current),
        find_branch_source(ir, query),
    ) else {
        return Ok(false);
    };
    if ir[current].inst() != ir[query].inst() {
        return Ok(false);
    }
    let (a, b) = (ir[current].src(0)?, ir[query].src(0)?);
    if a == b {
        return Ok(true);
    }
    let (Some(a), Some(b)) = (defining_operation(ir, a), defining_operation(ir, b)) else {
        return Ok(false);
    };
    Ok(ir[a].inst() == ir[b].inst() && are_all_sources_equal(ir, a, b)?)
}

pub fn find_last_operation(ir: &Ir, source: OperandId, block: BlockId) -> Result<OperandId> {
    find_last(ir, source, block, true, 0)
}

fn find_last(
    ir: &Ir,
    source: OperandId,
    block: BlockId,
    recurse: bool,
    depth: u32,
) -> Result<OperandId> {
    let Some(phi) = defining_phi(ir, source) else {
        return Ok(source);
    };
    if depth > MAX_PHI_DEPTH {
        fail!("phi nodes too deep");
    }
    let NodeKind::Phi(blocks) = &ir[phi].kind else {
        return Ok(source);
    };
    // The latest source whose block has the same condition as this one.
    let count = ir[phi].sources_count();
    let mut undefined = 0;
    for index in (0..count).rev() {
        let (Some(&phi_block), phi_source) = (blocks.get(index), ir[phi].src(index)?) else {
            fail!("a phi source without a block");
        };
        if block_conditions_match(ir, block, phi_block)? {
            return Ok(phi_source);
        } else if recurse && defining_phi(ir, phi_source).is_some() {
            let matched = find_last(ir, phi_source, block, false, depth + 1)?;
            if matched != phi_source {
                return Ok(matched);
            }
        } else if ir[phi_source].kind() == OperandType::Undefined {
            undefined += 1;
        }
    }
    // All sources but one undefined (of this phi alone): that one is it.
    if recurse && undefined + 1 == count {
        for index in (0..count).rev() {
            let phi_source = ir[phi].src(index)?;
            if ir[phi_source].kind() != OperandType::Undefined {
                return find_last(ir, phi_source, block, true, depth + 1);
            }
        }
    }
    Ok(source)
}

/// `DeleteNode`: out of the list, then every use and the destination.
pub fn delete_node(ir: &mut Ir, node: OpId) -> Result<()> {
    ir.remove(node);
    for index in 0..ir[node].sources_count() {
        ir.set_source(node, index, None)?;
    }
    ir.assign_dest(node, None);
    Ok(())
}
