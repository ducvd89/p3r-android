//! `ConstantFolding.cs`. Integer arithmetic wraps and shift counts are taken modulo 32, floats are IEEE `binary32`; where the C#
//! throws (`Math.Clamp` with min over max, `int.MinValue / -1`) this is an error.

use crate::error::{Result, fail};
use crate::ir::{Ir, OpId};
use crate::types::{Instruction, OperandType, StorageKind, ir_consts};

fn all_sources_constant(ir: &Ir, operation: OpId) -> Result<bool> {
    for index in 0..ir[operation].sources_count() {
        let source = ir[operation].src(index)?;
        if ir[source].kind() != OperandType::Constant {
            return Ok(false);
        }
    }
    Ok(true)
}

fn value(ir: &Ir, operation: OpId, index: usize) -> Result<i32> {
    Ok(ir[ir[operation].src(index)?].value())
}

fn float(ir: &Ir, operation: OpId, index: usize) -> Result<f32> {
    Ok(ir[ir[operation].src(index)?].as_float())
}

fn copy_int(ir: &mut Ir, operation: OpId, result: i32) {
    let constant = ir.constant(result);
    ir.turn_into_copy(operation, constant);
}

fn copy_float(ir: &mut Ir, operation: OpId, result: f32) {
    let constant = ir.const_f(result);
    ir.turn_into_copy(operation, constant);
}

fn copy_bool(ir: &mut Ir, operation: OpId, result: bool) {
    let value = if result {
        ir_consts::TRUE
    } else {
        ir_consts::FALSE
    };
    copy_int(ir, operation, value);
}

fn unary(ir: &mut Ir, op: OpId, f: impl Fn(i32) -> i32) -> Result<()> {
    let x = value(ir, op, 0)?;
    copy_int(ir, op, f(x));
    Ok(())
}

fn binary(ir: &mut Ir, op: OpId, f: impl Fn(i32, i32) -> i32) -> Result<()> {
    let (x, y) = (value(ir, op, 0)?, value(ir, op, 1)?);
    copy_int(ir, op, f(x, y));
    Ok(())
}

fn compare(ir: &mut Ir, op: OpId, f: impl Fn(i32, i32) -> bool) -> Result<()> {
    let (x, y) = (value(ir, op, 0)?, value(ir, op, 1)?);
    copy_bool(ir, op, f(x, y));
    Ok(())
}

fn fp_binary(ir: &mut Ir, op: OpId, f: impl Fn(f32, f32) -> f32) -> Result<()> {
    let (x, y) = (float(ir, op, 0)?, float(ir, op, 1)?);
    copy_float(ir, op, f(x, y));
    Ok(())
}

fn fp_compare(ir: &mut Ir, op: OpId, f: impl Fn(f32, f32) -> bool) -> Result<()> {
    let (x, y) = (float(ir, op, 0)?, float(ir, op, 1)?);
    copy_bool(ir, op, f(x, y));
    Ok(())
}

fn ternary(ir: &Ir, op: OpId) -> Result<(i32, i32, i32)> {
    Ok((value(ir, op, 0)?, value(ir, op, 1)?, value(ir, op, 2)?))
}

/// `Math.Clamp`.
fn clamp<T: PartialOrd>(value: T, min: T, max: T) -> Result<T> {
    if min > max {
        fail!("Math.Clamp: min is greater than max");
    }
    Ok(if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    })
}

/// `value.Extract(lsb, length)`: a logical shift, and a mask that for a length of 0 or 32 keeps everything.
fn extract(value: i32, lsb: i32, length: i32) -> i32 {
    let mask = u32::MAX.wrapping_shr(32i32.wrapping_sub(length) as u32);
    ((value as u32).wrapping_shr(lsb as u32) & mask) as i32
}

/// `(float)BitConverter.UInt16BitsToHalf(bits)`.
fn half_to_float(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from(bits >> 10) & 0x1f;
    let fraction = u32::from(bits) & 0x3ff;
    let word = match exponent {
        0x1f if fraction != 0 => sign | 0x7fc0_0000 | (fraction << 13),
        0x1f => sign | 0x7f80_0000,
        0 if fraction == 0 => sign,
        0 => {
            // A subnormal: shift until the leading one is the implicit one.
            let shift = fraction.leading_zeros() - 21;
            let exponent = 113 - shift;
            sign | (exponent << 23) | (((fraction << shift) & 0x3ff) << 13)
        }
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(word)
}

/// `cbuf_slot` is `ResourceManager.TryGetConstantBufferSlot`.
pub fn run_pass(
    ir: &mut Ir,
    cbuf_slot: &dyn Fn(i32) -> Option<i32>,
    operation: OpId,
) -> Result<()> {
    if !all_sources_constant(ir, operation)? {
        return Ok(());
    }

    let op = operation;
    let inst = ir[op].inst();
    let fp = |i: Instruction| Instruction::FP32 | i;

    if inst == fp(Instruction::Add) {
        return fp_binary(ir, op, |x, y| x + y);
    }
    if inst == fp(Instruction::Clamp) {
        let (x, y, z) = (float(ir, op, 0)?, float(ir, op, 1)?, float(ir, op, 2)?);
        let result = clamp(x, y, z)?;
        copy_float(ir, op, result);
        return Ok(());
    }
    if inst == fp(Instruction::CompareEqual) {
        return fp_compare(ir, op, |x, y| x == y);
    }
    if inst == fp(Instruction::CompareGreater) {
        return fp_compare(ir, op, |x, y| x > y);
    }
    if inst == fp(Instruction::CompareGreaterOrEqual) {
        return fp_compare(ir, op, |x, y| x >= y);
    }
    if inst == fp(Instruction::CompareLess) {
        return fp_compare(ir, op, |x, y| x < y);
    }
    if inst == fp(Instruction::CompareLessOrEqual) {
        return fp_compare(ir, op, |x, y| x <= y);
    }
    if inst == fp(Instruction::CompareNotEqual) {
        return fp_compare(ir, op, |x, y| x != y);
    }
    if inst == fp(Instruction::Divide) {
        return fp_binary(ir, op, |x, y| x / y);
    }
    if inst == fp(Instruction::Multiply) {
        return fp_binary(ir, op, |x, y| x * y);
    }
    if inst == fp(Instruction::Negate) {
        let x = float(ir, op, 0)?;
        copy_float(ir, op, -x);
        return Ok(());
    }
    if inst == fp(Instruction::Subtract) {
        return fp_binary(ir, op, |x, y| x - y);
    }

    match inst {
        Instruction::Add => binary(ir, op, i32::wrapping_add),
        Instruction::BitCount => unary(ir, op, |x| x.count_ones() as i32),
        Instruction::BitwiseAnd => binary(ir, op, |x, y| x & y),
        Instruction::BitwiseExclusiveOr => binary(ir, op, |x, y| x ^ y),
        Instruction::BitwiseNot => unary(ir, op, |x| !x),
        Instruction::BitwiseOr => binary(ir, op, |x, y| x | y),
        Instruction::BitfieldExtractS32 => {
            let (x, lsb, length) = ternary(ir, op)?;
            let value = extract(x, lsb, length);
            let shift = 32i32.wrapping_sub(length) as u32;
            copy_int(ir, op, value.wrapping_shl(shift).wrapping_shr(shift));
            Ok(())
        }
        Instruction::BitfieldExtractU32 => {
            let (x, lsb, length) = ternary(ir, op)?;
            copy_int(ir, op, extract(x, lsb, length));
            Ok(())
        }
        Instruction::Clamp => {
            let (x, y, z) = ternary(ir, op)?;
            let result = clamp(x, y, z)?;
            copy_int(ir, op, result);
            Ok(())
        }
        Instruction::ClampU32 => {
            let (x, y, z) = ternary(ir, op)?;
            let result = clamp(x as u32, y as u32, z as u32)?;
            copy_int(ir, op, result as i32);
            Ok(())
        }
        Instruction::CompareEqual => compare(ir, op, |x, y| x == y),
        Instruction::CompareGreater => compare(ir, op, |x, y| x > y),
        Instruction::CompareGreaterOrEqual => compare(ir, op, |x, y| x >= y),
        Instruction::CompareGreaterOrEqualU32 => compare(ir, op, |x, y| x as u32 >= y as u32),
        Instruction::CompareGreaterU32 => compare(ir, op, |x, y| x as u32 > y as u32),
        Instruction::CompareLess => compare(ir, op, |x, y| x < y),
        Instruction::CompareLessOrEqual => compare(ir, op, |x, y| x <= y),
        Instruction::CompareLessOrEqualU32 => compare(ir, op, |x, y| x as u32 <= y as u32),
        Instruction::CompareLessU32 => compare(ir, op, |x, y| (x as u32) < y as u32),
        Instruction::CompareNotEqual => compare(ir, op, |x, y| x != y),
        Instruction::Divide => {
            let (x, y) = (value(ir, op, 0)?, value(ir, op, 1)?);
            let result = if y == 0 {
                0
            } else {
                match x.checked_div(y) {
                    Some(result) => result,
                    None => fail!("Arithmetic operation resulted in an overflow"),
                }
            };
            copy_int(ir, op, result);
            Ok(())
        }
        Instruction::IsNan => {
            let x = float(ir, op, 0)?;
            copy_bool(ir, op, x.is_nan());
            Ok(())
        }
        Instruction::Load => {
            if ir[op].storage_kind == StorageKind::ConstantBuffer && ir[op].sources_count() == 4 {
                let binding = value(ir, op, 0)?;
                let field_index = value(ir, op, 1)?;
                if let Some(slot) = cbuf_slot(binding)
                    && field_index == 0
                {
                    let vec_index = value(ir, op, 2)?;
                    let elem_index = value(ir, op, 3)?;
                    let offset = vec_index.wrapping_mul(4).wrapping_add(elem_index);
                    let cbuf = ir.cbuf(slot, offset);
                    ir.turn_into_copy(op, cbuf);
                }
            }
            Ok(())
        }
        Instruction::Maximum => binary(ir, op, i32::max),
        Instruction::MaximumU32 => binary(ir, op, |x, y| (x as u32).max(y as u32) as i32),
        Instruction::Minimum => binary(ir, op, i32::min),
        Instruction::MinimumU32 => binary(ir, op, |x, y| (x as u32).min(y as u32) as i32),
        Instruction::Multiply => binary(ir, op, i32::wrapping_mul),
        Instruction::Negate => unary(ir, op, i32::wrapping_neg),
        Instruction::ShiftLeft => binary(ir, op, |x, y| x.wrapping_shl(y as u32)),
        Instruction::ShiftRightS32 => binary(ir, op, |x, y| x.wrapping_shr(y as u32)),
        Instruction::ShiftRightU32 => {
            binary(ir, op, |x, y| (x as u32).wrapping_shr(y as u32) as i32)
        }
        Instruction::Subtract => binary(ir, op, i32::wrapping_sub),
        Instruction::UnpackHalf2x16 => {
            let x = value(ir, op, 0)?;
            let shift = ir[op].index.wrapping_mul(16) as u32;
            let half = (x.wrapping_shr(shift) & 0xffff) as u16;
            copy_float(ir, op, half_to_float(half));
            Ok(())
        }
        _ => Ok(()),
    }
}
