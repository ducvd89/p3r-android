//! `Optimizations/Utils.cs`.

use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir, OpId, OperandId};
use crate::types::{Instruction, IoVariable, OperandType, StorageKind};

/// `operand.AsgOp is Operation`: a phi is not one.
pub fn asg_operation(ir: &Ir, operand: OperandId) -> Option<OpId> {
    ir[operand].asg_op.filter(|&op| !ir[op].is_phi())
}

pub fn is_input_load(ir: &Ir, node: OpId) -> bool {
    !ir[node].is_phi()
        && ir[node].inst() == Instruction::Load
        && ir[node].storage_kind == StorageKind::Input
}

pub fn is_input_load_of(ir: &Ir, node: OpId, variable: IoVariable, element: i32) -> bool {
    if !is_input_load(ir, node) || ir[node].sources_count() != 2 {
        return false;
    }
    let constant = |index: usize| {
        ir[node]
            .get_source(index)
            .filter(|&s| ir[s].kind() == OperandType::Constant)
            .map(|s| ir[s].value())
    };
    constant(0) == Some(variable.value()) && constant(1) == Some(element)
}

fn is_same_operand(ir: &Ir, x: OperandId, y: OperandId) -> bool {
    if ir[x].kind() != ir[y].kind() || ir[x].value() != ir[y].value() {
        return false;
    }
    x == y
        || matches!(
            ir[x].kind(),
            OperandType::Constant | OperandType::ConstantBuffer
        )
}

fn are_all_sources_equal(ir: &Ir, node: OpId, other: OpId) -> Result<bool> {
    if ir[node].sources_count() != ir[other].sources_count() {
        return Ok(false);
    }
    for index in 0..ir[node].sources_count() {
        if !is_same_operand(ir, ir[node].src(index)?, ir[other].src(index)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn are_all_sources_the_same_operand(ir: &Ir, node: OpId) -> Result<bool> {
    let first = ir[node].src(0)?;
    for index in 1..ir[node].sources_count() {
        if !is_same_operand(ir, first, ir[node].src(index)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The conditional branch of the first predecessor that falls through into `block`.
fn find_branch_source(ir: &Ir, block: BlockId) -> Option<OpId> {
    ir[block].predecessors.iter().find_map(|&source| {
        ir[source].last().filter(|&last| {
            !ir[last].is_phi()
                && matches!(
                    ir[last].inst(),
                    Instruction::BranchIfFalse | Instruction::BranchIfTrue
                )
                && ir[source].next() == Some(block)
        })
    })
}

fn is_same_condition(ir: &Ir, current: OperandId, query: OperandId) -> Result<bool> {
    if current == query {
        return Ok(true);
    }
    Ok(
        match (asg_operation(ir, current), asg_operation(ir, query)) {
            (Some(a), Some(b)) => ir[a].inst() == ir[b].inst() && are_all_sources_equal(ir, a, b)?,
            _ => false,
        },
    )
}

/// Only the top-most conditional is checked.
fn block_conditions_match(ir: &Ir, current: BlockId, query: BlockId) -> Result<bool> {
    let (Some(a), Some(b)) = (
        find_branch_source(ir, current),
        find_branch_source(ir, query),
    ) else {
        return Ok(false);
    };
    Ok(ir[a].inst() == ir[b].inst() && is_same_condition(ir, ir[a].src(0)?, ir[b].src(0)?)?)
}

pub fn find_last_operation(
    ir: &Ir,
    source: OperandId,
    block: BlockId,
    recurse: bool,
) -> Result<OperandId> {
    find_at_depth(ir, source, block, recurse, 0)
}

/// Far past any real chain of phis: phis that only reach each other never end in the C# (a stack overflow).
const MAX_PHI_DEPTH: u32 = 1000;

fn find_at_depth(
    ir: &Ir,
    source: OperandId,
    block: BlockId,
    recurse: bool,
    depth: u32,
) -> Result<OperandId> {
    let Some(phi) = ir[source].asg_op.filter(|&op| ir[op].is_phi()) else {
        return Ok(source);
    };
    if depth > MAX_PHI_DEPTH {
        fail!("phis that only reach each other");
    }
    let count = ir[phi].sources_count();
    let mut undefined = 0;
    for index in (0..count).rev() {
        let Some(phi_block) = ir[phi].phi_block(index) else {
            fail!("a phi source with no block");
        };
        let phi_source = ir[phi].src(index)?;
        if block_conditions_match(ir, block, phi_block)? {
            return Ok(phi_source);
        } else if recurse && ir[phi_source].asg_op.is_some_and(|op| ir[op].is_phi()) {
            let found = find_at_depth(ir, phi_source, block, false, depth + 1)?;
            if found != phi_source {
                return Ok(found);
            }
        } else if ir[phi_source].kind() == OperandType::Undefined {
            undefined += 1;
        }
    }
    // All sources but one undefined: that one (of this phi alone).
    if recurse && undefined + 1 == count {
        for index in (0..count).rev() {
            let phi_source = ir[phi].src(index)?;
            if ir[phi_source].kind() != OperandType::Undefined {
                return find_at_depth(ir, phi_source, block, true, depth + 1);
            }
        }
    }
    Ok(source)
}

/// `DeleteNode`: out of the list, without sources and destinations.
pub fn delete_node(ir: &mut Ir, node: OpId) -> Result<()> {
    ir.remove(node);
    for index in 0..ir[node].sources_count() {
        ir.set_source(node, index, None)?;
    }
    ir.assign_dest(node, None);
    Ok(())
}
