//! `ALop3` (with `Lop3Expression`), `APrmt`, `APopc`, `AFlo`, `ABrev` and the predicate instructions `AR2p`, `AP2r`, `APlop3`.

use super::a_uniform;
use crate::emit::common::*;
use crate::emit::context::{C, EmitterContext};
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{OperandType, RegisterType, ir_consts, register_consts};

fn permute_table(imm: u8, bits: [u32; 8]) -> u8 {
    // `bits` is in the C#'s argument order: bit7 first.
    (0..8).fold(0, |result, i| result | (((imm >> i) & 1) << bits[7 - i]))
}

/// `Lop3Expression.GetExpr`: `None` for a table with no expression of its own.
fn get_expr(
    context: &mut EmitterContext,
    imm: u8,
    x: OperandId,
    y: OperandId,
    z: OperandId,
) -> Option<OperandId> {
    Some(match imm {
        0x00 => context.constant(0),
        0xff => context.constant(-1),
        0xf0 => x,
        0xc0 => context.bitwise_and(x, y),
        0xfc => context.bitwise_or(x, y),
        0x3c => context.bitwise_exclusive_or(x, y),
        0x80 => {
            let inner = context.bitwise_and(y, z);
            context.bitwise_and(x, inner)
        }
        0xfe => {
            let inner = context.bitwise_or(y, z);
            context.bitwise_or(x, inner)
        }
        0x60 => {
            let inner = context.bitwise_exclusive_or(y, z);
            context.bitwise_and(x, inner)
        }
        0xf6 => {
            let inner = context.bitwise_exclusive_or(y, z);
            context.bitwise_or(x, inner)
        }
        0xe0 => {
            let inner = context.bitwise_or(y, z);
            context.bitwise_and(x, inner)
        }
        0xf8 => {
            let inner = context.bitwise_and(y, z);
            context.bitwise_or(x, inner)
        }
        // Onehot.
        0x16 => {
            let any = context.bitwise_or(x, y);
            let both = context.bitwise_and(x, y);
            let other = context.bitwise_or(z, both);
            context.bitwise_exclusive_or(any, other)
        }
        // Majority.
        0xe8 => {
            let any = context.bitwise_or(x, y);
            let both = context.bitwise_and(x, y);
            let other = context.bitwise_or(z, both);
            context.bitwise_and(any, other)
        }
        // InverseGamble.
        0x7e => {
            let first = context.bitwise_exclusive_or(x, y);
            let second = context.bitwise_exclusive_or(x, z);
            context.bitwise_or(first, second)
        }
        // Dot.
        0x1a => {
            let first = context.bitwise_exclusive_or(x, z);
            let not = context.bitwise_not(y);
            let second = context.bitwise_or(not, z);
            context.bitwise_and(first, second)
        }
        // Mux.
        0xca => {
            let first = context.bitwise_and(x, y);
            let not = context.bitwise_not(x);
            let second = context.bitwise_and(not, z);
            context.bitwise_or(first, second)
        }
        0x78 => {
            let inner = context.bitwise_and(y, z);
            context.bitwise_exclusive_or(x, inner)
        }
        0x1e => {
            let inner = context.bitwise_or(y, z);
            context.bitwise_exclusive_or(x, inner)
        }
        0x96 => {
            let inner = context.bitwise_exclusive_or(y, z);
            context.bitwise_exclusive_or(x, inner)
        }
        _ => return None,
    })
}

/// `Lop3Expression.GetFromTruthTable`. The `BitwiseNot`s of the permutations that match nothing stay in the block.
fn get_from_truth_table(
    context: &mut EmitterContext,
    a: OperandId,
    b: OperandId,
    c: OperandId,
    imm: i32,
) -> Result<OperandId> {
    for i in 0..0x40 {
        let mut table = imm as u8;
        let (mut x, mut y, mut z) = (a, b, c);

        if i & 0x01 != 0 {
            (x, y) = (y, x);
            table = permute_table(table, [7, 6, 3, 2, 5, 4, 1, 0]);
        }
        if i & 0x02 != 0 {
            (x, z) = (z, x);
            table = permute_table(table, [7, 3, 5, 1, 6, 2, 4, 0]);
        }
        if i & 0x04 != 0 {
            (y, z) = (z, y);
            table = permute_table(table, [7, 5, 6, 4, 3, 1, 2, 0]);
        }
        if i & 0x08 != 0 {
            x = context.bitwise_not(x);
            table = permute_table(table, [3, 2, 1, 0, 7, 6, 5, 4]);
        }
        if i & 0x10 != 0 {
            y = context.bitwise_not(y);
            table = permute_table(table, [5, 4, 7, 6, 1, 0, 3, 2]);
        }
        if i & 0x20 != 0 {
            z = context.bitwise_not(z);
            table = permute_table(table, [6, 7, 4, 5, 2, 3, 0, 1]);
        }

        if let Some(result) = get_expr(context, table, x, y, z) {
            return Ok(result);
        }
        if let Some(result) = get_expr(context, !table, x, y, z) {
            return Ok(context.bitwise_not(result));
        }
    }
    fail!("no expression for the truth table 0x{imm:x}")
}

pub fn a_lop3(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let a = a_get(context, a)?;
    let b = a_get(context, b)?;
    let c = a_get(context, c)?;
    let res = get_from_truth_table(context, a, b, c, x.bits(72, 80))?;

    a_set(context, x, res, u);

    let pd = x.bits(81, 84);
    if pd != register_consts::PREDICATE_TRUE_INDEX {
        let nz = context.icompare_not_equal(res, C(0));
        let q = a_pred(context, x, 87, 90, u);
        let value = if x.bit(80) {
            context.bitwise_and(nz, q)
        } else {
            context.bitwise_or(nz, q)
        };
        a_set_pred(context, pd, value, u);
    }
    Ok(())
}

/// The sign of a byte, repeated.
fn byte_sign(context: &mut EmitterContext, byte: OperandId) -> OperandId {
    let top = context.shift_left(byte, C(24));
    context.shift_right_s32(top, C(31))
}

pub fn a_prmt(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let mode = x.bits(72, 75);
    if mode != 0 {
        return Err(a_fail(context, format_args!("PRMT mode {mode}")));
    }

    let src_a = a_get(context, a)?;
    let sel = a_get(context, b)?;
    let src_c = a_get(context, c)?;
    let mut res = context.constant(0);

    for i in 0..4 {
        let byte_value = if context.ir[sel].kind() == OperandType::Constant {
            let s = (context.ir[sel].value() >> (i * 4)) & 0xf;
            let src = if s & 4 != 0 { src_c } else { src_a };
            let mut byte = context.bitfield_extract_u32(src, C((s & 3) * 8), C(8));
            if s & 8 != 0 {
                byte = byte_sign(context, byte);
            }
            byte
        } else {
            let s = context.bitfield_extract_u32(sel, C(i * 4), C(4));
            let from_c = context.bitwise_and(s, C(4));
            let from_c = context.icompare_not_equal(from_c, C(0));
            let src = context.conditional_select(from_c, src_c, src_a);
            let index = context.bitwise_and(s, C(3));
            let offset = context.shift_left(index, C(3));
            let byte = context.bitfield_extract_u32(src, offset, C(8));
            let sign = byte_sign(context, byte);
            let signed = context.bitwise_and(s, C(8));
            let signed = context.icompare_not_equal(signed, C(0));
            context.conditional_select(signed, sign, byte)
        };

        let masked = context.bitwise_and(byte_value, C(0xff));
        let shifted = context.shift_left(masked, C(i * 8));
        res = context.bitwise_or(res, shifted);
    }

    a_set(context, x, res, u);
    Ok(())
}

pub fn a_popc(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let src = a_one(context, x, u, false, false)?;
    let mut src = a_get(context, src)?;

    // In the immediate form bit 63 is the immediate's top bit.
    if x.bit(63) && matches!(x.form(), 1 | 5 | 6) {
        src = context.bitwise_not(src);
    }

    let res = context.bit_count(src);
    a_set(context, x, res, u);
    Ok(())
}

pub fn a_flo(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX {
        return Err(a_fail(context, "FLO predicate output"));
    }

    let src = a_one(context, x, u, false, false)?;
    let mut src = a_get(context, src)?;

    if x.bit(63) && matches!(x.form(), 1 | 5 | 6) {
        src = context.bitwise_not(src);
    }

    let mut res = if x.bit(73) {
        context.find_msb_s32(src)
    } else {
        context.find_msb_u32(src)
    };

    if x.bit(74) {
        let is_valid = context.icompare_not_equal(res, C(-1));
        let flipped = context.bitwise_exclusive_or(res, C(31));
        res = context.conditional_select(is_valid, flipped, res);
    }

    a_set(context, x, res, u);
    Ok(())
}

pub fn a_brev(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let src = a_one(context, x, u, false, false)?;
    let value = a_get(context, src)?;
    let res = context.bitfield_reverse(value);
    a_set(context, x, res, u);
    Ok(())
}

/// R2P, as Maxwell's `EmitR2p` with predicates.
pub fn a_r2p(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let mask = if x.opcode() == 0x804 {
        context.constant(x.imm32() as i32)
    } else {
        context.register(x.rb(), RegisterType::Gpr)
    };
    let value = context.register(x.ra(), RegisterType::Gpr);
    let shift = x.bits(76, 78) * 8;

    for bit in 0..register_consts::PREDS_COUNT {
        let flag = context.register(bit, RegisterType::Predicate);
        let test = |context: &mut EmitterContext, value: OperandId, bit: i32| {
            let masked = context.bitwise_and(value, C(1 << bit));
            context.icompare_not_equal(masked, C(0))
        };
        let selected = test(context, mask, bit);
        let taken = test(context, value, bit + shift);
        let res = context.conditional_select(selected, taken, flag);
        context.copy_to(flag, res);
    }
    Ok(())
}

/// P2R, as Maxwell's `EmitP2r` with predicates.
pub fn a_p2r(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let mask = if x.opcode() == 0x803 {
        context.constant(x.imm32() as i32)
    } else {
        context.register(x.rb(), RegisterType::Gpr)
    };
    let src_a = context.register(x.ra(), RegisterType::Gpr);
    let dest = context.register(x.rd(), RegisterType::Gpr);
    let shift = x.bits(76, 78) * 8;
    let mask = context.bitwise_and(mask, C(0xff));

    let mut insert = context.constant(0);
    for i in 0..register_consts::PREDS_COUNT {
        let condition = context.register(i, RegisterType::Predicate);
        let bit = context.conditional_select(condition, C(1 << (i + shift)), C(0));
        insert = context.bitwise_or(insert, bit);
    }

    let mask_shifted = context.shift_left(mask, C(shift));
    let not = context.bitwise_not(mask_shifted);
    let masked = context.bitwise_and(src_a, not);
    let inserted = context.bitwise_and(insert, mask_shifted);
    let res = context.bitwise_or(masked, inserted);

    context.copy_to(dest, res);
    Ok(())
}

/// A three-input boolean function by its truth table (a = 0xf0, b = 0xcc, c = 0xaa).
fn a_pred_lut(
    context: &mut EmitterContext,
    a: OperandId,
    b: OperandId,
    c: OperandId,
    lut: i32,
) -> OperandId {
    let lut = lut & 0xff;
    if lut == 0 {
        return context.constant(ir_consts::FALSE);
    }
    if lut == 0xff {
        return context.constant(ir_consts::TRUE);
    }

    let mut res = None;
    for m in 0..8 {
        let bit = (if m & 4 != 0 { 0xf0 } else { 0x0f })
            & (if m & 2 != 0 { 0xcc } else { 0x33 })
            & (if m & 1 != 0 { 0xaa } else { 0x55 });
        if lut & bit == 0 {
            continue;
        }
        let first = context.bitwise_not_if(a, m & 4 == 0);
        let second = context.bitwise_not_if(b, m & 2 == 0);
        let both = context.bitwise_and(first, second);
        let third = context.bitwise_not_if(c, m & 1 == 0);
        let term = context.bitwise_and(both, third);
        res = Some(match res {
            None => term,
            Some(res) => context.bitwise_or(res, term),
        });
    }
    // Every table but 0 has a term.
    res.unwrap_or_else(|| context.constant(ir_consts::FALSE))
}

pub fn a_plop3(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);

    let a = a_pred(context, x, 87, 90, u);
    let b = a_pred(context, x, 77, 80, u);
    let c = a_pred(context, x, 68, 71, u || x.bit(67));

    let lut0 = x.bits(64, 67) | (x.bits(72, 77) << 3);
    let lut1 = x.bits(16, 24);

    // Both results from the sources as they were.
    let r0 = a_pred_lut(context, a, b, c, lut0);
    let r1 = a_pred_lut(context, a, b, c, lut1);
    a_set_pred(context, x.bits(81, 84), r0, u);
    a_set_pred(context, x.bits(84, 87), r1, u);
    Ok(())
}
