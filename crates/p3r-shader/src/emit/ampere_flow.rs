//! Control flow: the "control flow" part of `InstEmitAmpere.cs`.

use super::common::*;
use super::context::{C, EmitterContext};
use crate::decode::{AMPERE_INST_SIZE, AmpereOp, ampere_target, has_uniform_guard, opcodes};
use crate::error::Result;
use crate::ir::OperandId;
use crate::types::{RegisterType, register_consts};

/// BRA [.U] target: taken where the guard (handled here, not by the caller) and the condition predicate (87..90, a uniform one with
/// bit 91) both hold.
pub fn a_bra(context: &mut EmitterContext) -> Result<()> {
    let curr_op = context.curr_op;
    let op = curr_op.ampere();
    let target = ampere_target(curr_op);
    if target == curr_op.address.wrapping_add(AMPERE_INST_SIZE) {
        return Ok(());
    }

    let label = context.get_label(target);
    match a_guard_and_condition(context, op, op.bit(91)) {
        None => context.branch(label),
        Some(cond) => context.branch_if_true(label, cond),
    }
    Ok(())
}

/// The guard (12..15) and the condition predicate (87..90) of a branch-like instruction, ANDed; `None` when both are always true.
fn a_guard_and_condition(
    context: &mut EmitterContext,
    op: AmpereOp,
    uniform_condition: bool,
) -> Option<OperandId> {
    let mut result = None;

    if op.pred() != register_consts::PREDICATE_TRUE_INDEX || op.pred_inv() {
        let g = a_pred_reg(context, op.pred(), has_uniform_guard(op.opcode()));
        result = Some(context.bitwise_not_if(g, op.pred_inv()));
    }

    if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let c = a_pred(context, op, 87, 90, uniform_condition);
        result = Some(match result {
            None => c,
            Some(result) => context.bitwise_and(result, c),
        });
    }

    result
}

/// BRX Ra, imm: to the next instruction + Ra + imm; the decoder found the targets in the c1 jump table. Each target but the last is
/// taken where the address matches; the last one unconditionally.
pub fn a_brx(context: &mut EmitterContext) -> Result<()> {
    let curr_op = context.curr_op;
    let op = curr_op.ampere();
    let block = context.curr_block();
    let start_index = usize::from(block.has_next());

    if block.successors.len() <= start_index {
        return Err(a_fail(
            context,
            "BRX with no target found in the c1 jump table",
        ));
    }

    let next = (curr_op.address as i64)
        .wrapping_add(AMPERE_INST_SIZE as i64)
        .wrapping_add(op.branch_offset());
    let kind = if op.opcode() == opcodes::BRXU {
        RegisterType::Uniform
    } else {
        RegisterType::Gpr
    };
    let ra = context.register(op.ra(), kind);
    let address = context.iadd(ra, C(next as i32));

    let function = &context.program.functions[context.curr_function];
    let mut targets: Vec<u64> = block.successors[start_index..]
        .iter()
        .map(|&id| function.block(id).address)
        .collect();
    targets.sort();

    for (i, &target) in targets.iter().enumerate() {
        let label = context.get_label(target);
        if i == targets.len() - 1 {
            context.branch(label);
        } else {
            let equal = context.icompare_equal(address, C(target as i32));
            context.branch_if_true(label, equal);
        }
    }
    Ok(())
}

pub fn a_exit(context: &mut EmitterContext) -> Result<()> {
    let op = a_op(context);

    if context.is_non_main {
        return Err(a_fail(context, "EXIT inside a called function"));
    }

    let mut lbl_skip = None;
    if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let label = context.label();
        let pred = a_pred(context, op, 87, 90, false);
        context.branch_if_false(label, pred);
        lbl_skip = Some(label);
    }

    if context.prepare_for_return()? {
        context.r#return();
    }

    if let Some(label) = lbl_skip {
        context.mark_label(label);
    }
    Ok(())
}

pub fn a_kill(context: &mut EmitterContext) -> Result<()> {
    let op = a_op(context);

    if op.bits(87, 90) != register_consts::PREDICATE_TRUE_INDEX || op.bit(90) {
        let label = context.label();
        let pred = a_pred(context, op, 87, 90, false);
        context.branch_if_false(label, pred);
        context.discard();
        context.mark_label(label);
    } else {
        context.discard();
    }
    Ok(())
}

/// CALL.REL.NOINC target: a function call; the callee returns to the next instruction.
pub fn a_call(context: &mut EmitterContext) -> Result<()> {
    let target = ampere_target(context.curr_op);
    let Some(function) = context.program.function_by_address(target) else {
        // `IsAmpereJumpCall`: the target never returns, so it was not made a function.
        let label = context.get_label(target);
        context.branch(label);
        return Ok(());
    };
    let id = context.program.functions[function].id;
    context.call(id, false, &[]);
    Ok(())
}

pub fn a_ret(context: &mut EmitterContext) -> Result<()> {
    if !context.is_non_main {
        return Err(a_fail(context, "RET in the main function"));
    }
    context.r#return();
    Ok(())
}
