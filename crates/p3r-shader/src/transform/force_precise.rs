//! `ForcePreciseEnable`: the bias added against a division by zero must not be rounded away.

use super::TransformContext;
use crate::error::Result;
use crate::ir::{OpId, OperandId};
use crate::types::{Instruction, OperandType};

pub fn run_pass(context: &mut TransformContext, node: OpId) -> Result<OpId> {
    let ir = &mut *context.ir;
    let constant = |id: OperandId| ir[id].kind() == OperandType::Constant;
    if ir[node].inst() != (Instruction::FP32 | Instruction::Divide) {
        return Ok(node);
    }
    let dividend = ir[node].src(0)?;
    if !constant(dividend) || ir[dividend].as_float() != 1.0 {
        return Ok(node);
    }
    let Some(add) = ir[ir[node].src(1)?].asg_op else {
        return Ok(node);
    };
    if !ir[add].is_phi()
        && ir[add].inst() == (Instruction::FP32 | Instruction::Add)
        && constant(ir[add].src(1)?)
    {
        ir[add].force_precise = true;
    }
    Ok(node)
}
