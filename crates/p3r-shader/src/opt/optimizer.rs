//! `Optimizer.cs`, and the two helpers of `Utils.cs` it uses.

use std::collections::VecDeque;

use super::{branch_elimination, constant_folding, simplification};
use crate::error::{Error, Result};
use crate::ir::{BlockId, Ir, OpId, OperandId};
use crate::types::{Instruction, IoVariable, OperandType, StorageKind};

/// `RunOptimizationPasses`: until nothing changes. `cbuf_slot` is `ResourceManager.TryGetConstantBufferSlot`.
pub fn run_optimization_passes(
    ir: &mut Ir,
    blocks: &[BlockId],
    cbuf_slot: &dyn Fn(i32) -> Option<i32>,
) -> Result<()> {
    loop {
        let mut modified = false;

        for &block in blocks {
            let mut node = ir[block].first();
            while let Some(op) = node {
                let next = ir[op].next();
                let mut is_unused = is_unused(ir, op);

                if ir[op].is_phi() || is_unused {
                    if ir[op].is_phi() && !is_unused {
                        is_unused = propagate_phi(ir, op)?;
                    }
                    if is_unused {
                        remove_node(ir, op)?;
                        modified = true;
                    }
                    node = next;
                    continue;
                }

                constant_folding::run_pass(ir, cbuf_slot, op)?;
                simplification::run_pass(ir, op)?;

                if dest_is_local_var(ir, op) {
                    let inst = ir[op].inst();
                    if inst == Instruction::Copy {
                        propagate_copy(ir, op)?;
                        remove_node(ir, op)?;
                        modified = true;
                    } else if (inst == Instruction::PackHalf2x16 && propagate_pack(ir, op)?)
                        || (inst == Instruction::ShuffleXor && match_ddx_or_ddy(ir, op)?)
                    {
                        if dest_has_no_uses(ir, op) {
                            remove_node(ir, op)?;
                        }
                        modified = true;
                    }
                }

                node = next;
            }

            if branch_elimination::run_pass(ir, block)? {
                let Some(last) = ir[block].last() else {
                    return Err(Error("no branch to remove".into()));
                };
                remove_node(ir, last)?;
                modified = true;
            }
        }

        if !modified {
            return Ok(());
        }
    }
}

fn replace_uses(ir: &mut Ir, dest: Option<OperandId>, with: Option<OperandId>) -> Result<()> {
    let Some(dest) = dest else {
        return Err(Error("no destination to replace".into()));
    };
    // `UseOps.ToArray()`.
    for use_node in ir.uses(dest) {
        for index in 0..ir[use_node].sources_count() {
            if ir[use_node].get_source(index) == Some(dest) {
                ir.set_source(use_node, index, with)?;
            }
        }
    }
    Ok(())
}

fn propagate_copy(ir: &mut Ir, copy_op: OpId) -> Result<()> {
    let dest = ir[copy_op].dest();
    let src = ir[copy_op].src(0)?;
    replace_uses(ir, dest, Some(src))
}

/// `Utils.IsSameOperand`.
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

/// A phi whose sources are all the same is replaced by that source.
fn propagate_phi(ir: &mut Ir, phi: OpId) -> Result<bool> {
    let first = ir[phi].src(0)?;
    for index in 1..ir[phi].sources_count() {
        let source = ir[phi].src(index)?;
        if !is_same_operand(ir, first, source) {
            return Ok(false);
        }
    }
    let dest = ir[phi].dest();
    replace_uses(ir, dest, Some(first))?;
    Ok(true)
}

/// The unpacks of a pack take its sources.
fn propagate_pack(ir: &mut Ir, pack_op: OpId) -> Result<bool> {
    let mut modified = false;
    let Some(dest) = ir[pack_op].dest() else {
        return Err(Error("a pack without a destination".into()));
    };
    let src0 = ir[pack_op].src(0)?;
    let src1 = ir[pack_op].src(1)?;

    for use_node in ir.uses(dest) {
        if ir[use_node].is_phi() || ir[use_node].inst() != Instruction::UnpackHalf2x16 {
            continue;
        }
        if ir[use_node].get_source(0) == Some(dest) {
            let source = if ir[use_node].index == 1 { src1 } else { src0 };
            ir.turn_into_copy(use_node, source);
            modified = true;
        }
    }
    Ok(modified)
}

/// A shuffle and `FSWZADD` that make a derivative.
fn match_ddx_or_ddy(ir: &mut Ir, operation: OpId) -> Result<bool> {
    let mut modified = false;
    let src2 = ir[operation].src(1)?;
    let src3 = ir[operation].src(2)?;

    if ir[src2].kind() != OperandType::Constant || (ir[src2].value() != 1 && ir[src2].value() != 2)
    {
        return Ok(false);
    }
    if ir[src3].kind() != OperandType::Constant || ir[src3].value() != 0x1c03 {
        return Ok(false);
    }

    let is_ddy = ir[src2].value() == 2;
    let is_ddx = !is_ddy;

    let Some(dest) = ir[operation].dest() else {
        return Err(Error("a shuffle without a destination".into()));
    };
    for use_op in ir.uses(dest) {
        if ir[use_op].is_phi() || ir[use_op].inst() != Instruction::SwizzleAdd {
            continue;
        }
        let fswzadd_src1 = ir[use_op].src(0)?;
        let fswzadd_src2 = ir[use_op].src(1)?;
        let fswzadd_src3 = ir[use_op].src(2)?;

        if Some(fswzadd_src1) != ir[operation].dest() {
            continue;
        }
        if Some(fswzadd_src2) != ir[operation].get_source(0) {
            continue;
        }
        if ir[fswzadd_src3].kind() != OperandType::Constant {
            continue;
        }
        let mask = ir[fswzadd_src3].value();
        if (is_ddx && mask != 0b1001_1001) || (is_ddy && mask != 0b1010_0101) {
            continue;
        }
        let inst = if is_ddx {
            Instruction::Ddx
        } else {
            Instruction::Ddy
        };
        ir.turn_into(use_op, inst, fswzadd_src2);
        modified = true;
    }
    Ok(modified)
}

/// The definition of `operand` when it is an `Operation` (not a phi).
fn defining_operation(ir: &Ir, operand: OperandId) -> Option<OpId> {
    ir[operand].asg_op.filter(|&op| !ir[op].is_phi())
}

/// `Utils.IsInputLoad(node)`.
fn is_input_load(ir: &Ir, node: Option<OpId>) -> bool {
    node.is_some_and(|op| {
        !ir[op].is_phi()
            && ir[op].inst() == Instruction::Load
            && ir[op].storage_kind == StorageKind::Input
    })
}

/// `Utils.IsInputLoad(node, IoVariable.FragmentCoord, 3)`.
fn is_fragment_coord_w(ir: &Ir, node: Option<OpId>) -> bool {
    let Some(op) = node else { return false };
    if !is_input_load(ir, node) || ir[op].sources_count() != 2 {
        return false;
    }
    let constant = |index: usize, value: i32| {
        ir[op]
            .get_source(index)
            .is_some_and(|s| ir[s].kind() == OperandType::Constant && ir[s].value() == value)
    };
    constant(0, IoVariable::FragmentCoord.value()) && constant(1, 3)
}

/// `y = x * gl_FragCoord.w; v = y * (1.0 / gl_FragCoord.w)` becomes `v = x` (perspective correction).
pub fn eliminate_multiply_by_fragment_coord_w(ir: &mut Ir, block: BlockId) -> Result<()> {
    let multiply = Instruction::FP32 | Instruction::Multiply;
    let divide = Instruction::FP32 | Instruction::Divide;

    for operation in ir.ops(block) {
        if ir[operation].is_phi() || ir[operation].inst() != multiply {
            continue;
        }
        let lhs = ir[operation].src(0)?;
        let rhs = ir[operation].src(1)?;

        let Some(attr_mul_op) = defining_operation(ir, lhs) else {
            continue;
        };
        if ir[attr_mul_op].inst() != multiply {
            continue;
        }
        let attr_mul_lhs = ir[attr_mul_op].src(0)?;
        let attr_mul_rhs = ir[attr_mul_op].src(1)?;

        if !is_input_load(ir, ir[attr_mul_lhs].asg_op)
            || !is_fragment_coord_w(ir, ir[attr_mul_rhs].asg_op)
        {
            continue;
        }

        let Some(reciprocal_op) = defining_operation(ir, rhs) else {
            continue;
        };
        if ir[reciprocal_op].inst() != divide {
            continue;
        }
        let reciprocal_lhs = ir[reciprocal_op].src(0)?;
        let reciprocal_rhs = ir[reciprocal_op].src(1)?;

        if ir[reciprocal_lhs].kind() != OperandType::Constant
            || ir[reciprocal_lhs].as_float() != 1.0
        {
            continue;
        }
        if !is_fragment_coord_w(ir, ir[reciprocal_rhs].asg_op) {
            continue;
        }

        ir.turn_into_copy(operation, attr_mul_lhs);
    }
    Ok(())
}

/// `RemoveNode`: out of the list and of its sources' uses, and so for the producers that nothing uses any more.
pub fn remove_node(ir: &mut Ir, node: OpId) -> Result<()> {
    if ir[node].block().is_none() {
        return Err(Error("the node is in no list".into()));
    }
    ir.remove(node);

    let mut nodes = VecDeque::from([node]);
    while let Some(node) = nodes.pop_front() {
        for index in 0..ir[node].sources_count() {
            let src = ir[node].src(index)?;
            if !ir[src].is_local() {
                continue;
            }
            if ir.remove_use(src, node) && ir[src].use_count() == 0 {
                let Some(asg_op) = ir[src].asg_op else {
                    return Err(Error("a used local without a definition".into()));
                };
                // Only into a producer that is removed itself: one with side effects, or with another destination in use, stays.
                if !has_side_effects(ir, asg_op) && dest_has_no_uses(ir, asg_op) {
                    nodes.push_back(asg_op);
                }
            }
        }
    }
    Ok(())
}

fn is_unused(ir: &Ir, node: OpId) -> bool {
    !has_side_effects(ir, node) && dest_is_local_var(ir, node) && dest_has_no_uses(ir, node)
}

fn has_side_effects(ir: &Ir, node: OpId) -> bool {
    !ir[node].is_phi()
        && matches!(
            ir[node].inst() & Instruction::Mask,
            Instruction::AtomicAdd
                | Instruction::AtomicAnd
                | Instruction::AtomicCompareAndSwap
                | Instruction::AtomicMaxS32
                | Instruction::AtomicMaxU32
                | Instruction::AtomicMinS32
                | Instruction::AtomicMinU32
                | Instruction::AtomicOr
                | Instruction::AtomicSwap
                | Instruction::AtomicXor
                | Instruction::Call
                | Instruction::ImageAtomic
        )
}

fn dest_is_local_var(ir: &Ir, node: OpId) -> bool {
    ir[node].dests_count() != 0 && ir[node].dests().iter().flatten().all(|&d| ir[d].is_local())
}

fn dest_has_no_uses(ir: &Ir, node: OpId) -> bool {
    ir[node]
        .dests()
        .iter()
        .flatten()
        .all(|&d| ir[d].use_count() == 0)
}
