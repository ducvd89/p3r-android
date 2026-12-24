//! `Simplification.cs`.

use crate::error::Result;
use crate::ir::{Ir, OpId, OperandId};
use crate::types::{Instruction, OperandType};

const ALL_ONES: i32 = !0;

pub fn run_pass(ir: &mut Ir, operation: OpId) -> Result<()> {
    match ir[operation].inst() {
        Instruction::Add => try_eliminate_binary_op_commutative(ir, operation, 0),
        Instruction::BitwiseAnd => try_eliminate_bitwise_and(ir, operation),
        Instruction::BitwiseExclusiveOr => {
            if try_eliminate_xor_swap(ir, operation)? {
                Ok(())
            } else {
                try_eliminate_binary_op_commutative(ir, operation, 0)
            }
        }
        Instruction::BitwiseOr => try_eliminate_bitwise_or(ir, operation),
        Instruction::CompareNotEqual => try_eliminate_compare_not_equal(ir, operation),
        Instruction::ConditionalSelect => try_eliminate_conditional_select(ir, operation),
        Instruction::Divide => try_eliminate_binary_op_y(ir, operation, 1),
        Instruction::Multiply => try_eliminate_binary_op_commutative(ir, operation, 1),
        Instruction::ShiftLeft
        | Instruction::ShiftRightS32
        | Instruction::ShiftRightU32
        | Instruction::Subtract => try_eliminate_binary_op_y(ir, operation, 0),
        _ => Ok(()),
    }
}

fn is_const_equal(ir: &Ir, operand: OperandId, comparand: i32) -> bool {
    ir[operand].kind() == OperandType::Constant && ir[operand].value() == comparand
}

fn pair(ir: &Ir, operation: OpId) -> Result<(OperandId, OperandId)> {
    Ok((ir[operation].src(0)?, ir[operation].src(1)?))
}

fn try_eliminate_bitwise_and(ir: &mut Ir, operation: OpId) -> Result<()> {
    let (x, y) = pair(ir, operation)?;
    if is_const_equal(ir, x, ALL_ONES) {
        ir.turn_into_copy(operation, y);
    } else if is_const_equal(ir, y, ALL_ONES) {
        ir.turn_into_copy(operation, x);
    } else if is_const_equal(ir, x, 0) || is_const_equal(ir, y, 0) {
        let zero = ir.constant(0);
        ir.turn_into_copy(operation, zero);
    }
    Ok(())
}

/// `x ^= y; y ^= x; x ^= y` in SSA form becomes three copies.
fn try_eliminate_xor_swap(ir: &mut Ir, x_copy_op: OpId) -> Result<bool> {
    let (x, y) = pair(ir, x_copy_op)?;
    let xor = |ir: &Ir, operand: OperandId| {
        ir[operand]
            .asg_op
            .filter(|&op| !ir[op].is_phi() && ir[op].inst() == Instruction::BitwiseExclusiveOr)
    };
    let (Some(t_copy_op), Some(y_copy_op)) = (xor(ir, x), xor(ir, y)) else {
        return Ok(false);
    };
    if t_copy_op == y_copy_op {
        return Ok(false);
    }
    if ir[y_copy_op].src(0)? != x
        || ir[y_copy_op].src(1)? != ir[t_copy_op].src(1)?
        || ir[x].use_count() != 2
    {
        return Ok(false);
    }

    let (x, y) = pair(ir, t_copy_op)?;
    ir.turn_into_copy(t_copy_op, y); // Temp = Y
    ir.turn_into_copy(y_copy_op, x); // Y = X
    let Some(temp) = ir[t_copy_op].dest() else {
        crate::error::fail!("an exclusive or without a destination");
    };
    ir.turn_into_copy(x_copy_op, temp); // X = Temp
    Ok(true)
}

fn try_eliminate_bitwise_or(ir: &mut Ir, operation: OpId) -> Result<()> {
    let (x, y) = pair(ir, operation)?;
    if is_const_equal(ir, x, 0) {
        ir.turn_into_copy(operation, y);
    } else if is_const_equal(ir, y, 0) {
        ir.turn_into_copy(operation, x);
    } else if is_const_equal(ir, x, ALL_ONES) || is_const_equal(ir, y, ALL_ONES) {
        let ones = ir.constant(ALL_ONES);
        ir.turn_into_copy(operation, ones);
    }
    Ok(())
}

fn try_eliminate_binary_op_y(ir: &mut Ir, operation: OpId, comparand: i32) -> Result<()> {
    let (x, y) = pair(ir, operation)?;
    if is_const_equal(ir, y, comparand) {
        ir.turn_into_copy(operation, x);
    }
    Ok(())
}

fn try_eliminate_binary_op_commutative(ir: &mut Ir, operation: OpId, comparand: i32) -> Result<()> {
    let (x, y) = pair(ir, operation)?;
    if is_const_equal(ir, x, comparand) {
        ir.turn_into_copy(operation, y);
    } else if is_const_equal(ir, y, comparand) {
        ir.turn_into_copy(operation, x);
    }
    Ok(())
}

/// A comparison's result (0 or -1) compared with zero again is itself.
fn try_eliminate_compare_not_equal(ir: &mut Ir, operation: OpId) -> Result<()> {
    let (mut lhs, mut rhs) = pair(ir, operation)?;
    if ir[lhs].kind() == OperandType::Constant {
        std::mem::swap(&mut lhs, &mut rhs);
    }
    if ir[rhs].kind() != OperandType::Constant || ir[rhs].value() != 0 {
        return Ok(());
    }
    let comparison = ir[lhs]
        .asg_op
        .is_some_and(|op| !ir[op].is_phi() && is_comparison(ir[op].inst()));
    if comparison {
        ir.turn_into_copy(operation, lhs);
    }
    Ok(())
}

fn try_eliminate_conditional_select(ir: &mut Ir, operation: OpId) -> Result<()> {
    let cond = ir[operation].src(0)?;
    if ir[cond].kind() != OperandType::Constant {
        return Ok(());
    }
    let index = if ir[cond].value() != 0 { 1 } else { 2 };
    let source = ir[operation].src(index)?;
    ir.turn_into_copy(operation, source);
    Ok(())
}

/// `Instruction.IsComparison`.
fn is_comparison(inst: Instruction) -> bool {
    matches!(
        inst & Instruction::Mask,
        Instruction::CompareEqual
            | Instruction::CompareGreater
            | Instruction::CompareGreaterOrEqual
            | Instruction::CompareGreaterOrEqualU32
            | Instruction::CompareGreaterU32
            | Instruction::CompareLess
            | Instruction::CompareLessOrEqual
            | Instruction::CompareLessOrEqualU32
            | Instruction::CompareLessU32
            | Instruction::CompareNotEqual
    )
}
