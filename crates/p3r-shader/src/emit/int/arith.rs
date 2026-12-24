//! `AIsetp`, `AIadd3`, the `IMAD` forms, `ALea`, `AImnmx`, `AIabs`, `AShf` and `AFswzadd`.

use super::a_uniform;
use crate::decode::AmpereOp;
use crate::emit::common::*;
use crate::emit::context::{C, EmitterContext};
use crate::emit::enums::BoolOp;
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{Instruction, ir_consts, register_consts};

/// `IComp`.
const COMP_F: i32 = 0;
const COMP_LT: i32 = 1;
const COMP_EQ: i32 = 2;
const COMP_LE: i32 = 3;
const COMP_GT: i32 = 4;
const COMP_NE: i32 = 5;
const COMP_GE: i32 = 6;
const COMP_T: i32 = 7;

fn get_int_comparison(
    context: &mut EmitterContext,
    cond: i32,
    a: OperandId,
    b: OperandId,
    signed: bool,
) -> Result<OperandId> {
    let inst = match cond {
        COMP_T => return Ok(context.constant(ir_consts::TRUE)),
        COMP_F => return Ok(context.constant(ir_consts::FALSE)),
        COMP_LT if signed => Instruction::CompareLess,
        COMP_LT => Instruction::CompareLessU32,
        COMP_EQ => Instruction::CompareEqual,
        COMP_LE if signed => Instruction::CompareLessOrEqual,
        COMP_LE => Instruction::CompareLessOrEqualU32,
        COMP_GT if signed => Instruction::CompareGreater,
        COMP_GT => Instruction::CompareGreaterU32,
        COMP_NE => Instruction::CompareNotEqual,
        COMP_GE if signed => Instruction::CompareGreaterOrEqual,
        COMP_GE => Instruction::CompareGreaterOrEqualU32,
        _ => fail!("Unexpected condition \"{cond}\"."),
    };
    Ok(context.value(inst, &[a, b]))
}

pub fn a_isetp(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let cmp_op = x.bits(76, 79);
    let signed = x.bit(73);
    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;

    // .EX: the high words of a 64-bit comparison, whose low words' result is the predicate at 68..71.
    let cmp = if x.bit(72) {
        let low = a_pred(context, x, 68, 71, u);
        let eq = context.icompare_equal(src_a, src_b);
        match cmp_op {
            COMP_F => context.constant(ir_consts::FALSE),
            COMP_T => context.constant(ir_consts::TRUE),
            COMP_EQ => context.bitwise_and(eq, low),
            COMP_NE => {
                let ne = context.icompare_not_equal(src_a, src_b);
                context.bitwise_or(ne, low)
            }
            _ => {
                let strict = if matches!(cmp_op, COMP_LT | COMP_LE) {
                    COMP_LT
                } else {
                    COMP_GT
                };
                let high = get_int_comparison(context, strict, src_a, src_b, signed)?;
                let tie = context.bitwise_and(eq, low);
                context.bitwise_or(high, tie)
            }
        }
    } else {
        get_int_comparison(context, cmp_op, src_a, src_b, signed)?
    };

    let p = a_pred(context, x, 87, 90, u);
    let bop = BoolOp(x.bits(74, 76));

    // Both results are computed before either predicate is written.
    let r0 = get_pred_logical_op(context, bop, cmp, p);
    let not = context.bitwise_not(cmp);
    let r1 = get_pred_logical_op(context, bop, not, p);
    a_set_pred(context, x.bits(81, 84), r0, u);
    a_set_pred(context, x.bits(84, 87), r1, u);
    Ok(())
}

/// `ConditionalSelect(a < b (unsigned), 1, 0)`.
fn carry_bit(context: &mut EmitterContext, a: OperandId, b: OperandId) -> OperandId {
    let below = context.icompare_less_unsigned(a, b);
    context.conditional_select(below, C(1), C(0))
}

/// A predicate that is `!PT` adds nothing.
fn is_never(x: AmpereOp, lo: u32, not_bit: u32) -> bool {
    x.bits(lo, lo + 3) == register_consts::PREDICATE_TRUE_INDEX && x.bit(not_bit)
}

pub fn a_iadd3(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, true, false)?;
    let ex = x.bit(74);

    let mut terms = Vec::with_capacity(5);
    let mut plus_one = 0;

    for s in [a, b, c] {
        let mut v = a_get(context, s)?;
        if s.neg {
            v = context.bitwise_not(v);
            if !ex {
                plus_one += 1;
            }
        }
        terms.push(v);
    }

    if ex {
        for (lo, not_bit) in [(87, 90), (77, 80)] {
            if is_never(x, lo, not_bit) {
                continue;
            }
            let p = a_pred(context, x, lo, not_bit, u);
            terms.push(context.conditional_select(p, C(1), C(0)));
        }
    }

    if plus_one != 0 {
        terms.push(context.constant(plus_one));
    }

    let o0 = x.bits(81, 84);
    let o1 = x.bits(84, 87);
    let carries =
        o0 != register_consts::PREDICATE_TRUE_INDEX || o1 != register_consts::PREDICATE_TRUE_INDEX;

    let mut sum = terms[0];
    let mut carry_count = context.constant(0);

    for &term in &terms[1..] {
        let next = context.iadd(sum, term);
        if carries {
            let bit = carry_bit(context, next, sum);
            carry_count = context.iadd(carry_count, bit);
        }
        sum = next;
    }

    a_set(context, x, sum, u);

    if carries {
        // The first predicate is sum >= 2^32, the second sum >= 2 * 2^32.
        let any = context.icompare_not_equal(carry_count, C(0));
        a_set_pred(context, o0, any, u);
        let two = context.icompare_less_unsigned(C(1), carry_count);
        a_set_pred(context, o1, two, u);
    }
    Ok(())
}

/// The carry in of `IMAD.X` (bit 74), 1 or 0.
fn a_imad_carry_in(context: &mut EmitterContext, x: AmpereOp, u: bool) -> Option<OperandId> {
    if !x.bit(74) || is_never(x, 87, 90) {
        return None;
    }
    let p = a_pred(context, x, 87, 90, u);
    Some(context.conditional_select(p, C(1), C(0)))
}

/// Only C has a negation.
fn a_imad_srcs(context: &EmitterContext, x: AmpereOp, u: bool) -> Result<(ASrc, ASrc, ASrc)> {
    let (mut a, mut b, c) = a_alu_srcs(context, x, u, true, false)?;
    a.neg = false;
    b.neg = false;
    Ok((a, b, c))
}

fn is_zero_reg(s: ASrc) -> bool {
    (s.kind == AKind::Reg && s.value == register_consts::REGISTER_ZERO_INDEX)
        || (s.kind == AKind::UReg && s.value == register_consts::UNIFORM_ZERO_INDEX)
}

pub fn a_imad(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_imad_srcs(context, x, u)?;

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX {
        return Err(a_fail(context, "IMAD predicate output"));
    }

    let src_a = a_get(context, a)?;
    let src_b = a_int(context, b)?;
    let mut res = context.imultiply(src_a, src_b);

    if x.bit(74) && c.neg {
        let v = a_get(context, c)?;
        let not = context.bitwise_not(v);
        res = context.iadd(res, not);
    } else if !is_zero_reg(c) {
        let v = a_int(context, c)?;
        res = context.iadd(res, v);
    }

    if let Some(carry_in) = a_imad_carry_in(context, x, u) {
        res = context.iadd(res, carry_in);
    }

    a_set(context, x, res, u);
    Ok(())
}

/// The pair `{c + 1:c}` and the carry in added to the product `hi:lo`: (lo, hi, carry out).
fn a_imad_add(
    context: &mut EmitterContext,
    lo: OperandId,
    hi: OperandId,
    c: ASrc,
    carry_in: Option<OperandId>,
) -> Result<(OperandId, OperandId, OperandId)> {
    let c_lo = a_get(context, c)?;
    let mut sum = context.iadd(lo, c_lo);
    let mut carry = carry_bit(context, sum, lo);

    if let Some(carry_in) = carry_in {
        let next = context.iadd(sum, carry_in);
        let bit = carry_bit(context, next, sum);
        carry = context.bitwise_or(carry, bit);
        sum = next;
    }

    let c_hi = a_get_high(context, c);
    let hi1 = context.iadd(hi, c_hi);
    let hi2 = context.iadd(hi1, carry);

    let first = carry_bit(context, hi1, hi);
    let second = carry_bit(context, hi2, hi1);
    let carry_out = context.bitwise_or(first, second);
    Ok((sum, hi2, carry_out))
}

pub fn a_imad_wide(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_imad_srcs(context, x, u)?;

    if c.neg {
        return Err(a_fail(context, "IMAD.WIDE negation"));
    }

    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;
    let signed = x.bit(73);

    let mut lo = context.imultiply(src_a, src_b);
    let mut hi = if signed {
        context.multiply_high_s32(src_a, src_b)
    } else {
        context.multiply_high_u32(src_a, src_b)
    };
    let mut carry_out = context.constant(0);
    let carry_in = a_imad_carry_in(context, x, u);

    if !is_zero_reg(c) || carry_in.is_some() {
        (lo, hi, carry_out) = a_imad_add(context, lo, hi, c, carry_in)?;
    }

    // Written with a plain predicate on the uniform datapath too.
    let out = context.icompare_not_equal(carry_out, C(0));
    a_set_pred(context, x.bits(81, 84), out, false);

    let rd = a_rd(x, u);
    let zero = if u {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };

    if rd < zero {
        let dest = a_dest_reg(context, rd, u);
        context.copy_to(dest, lo);
        if rd + 1 < zero {
            let dest = a_dest_reg(context, rd + 1, u);
            context.copy_to(dest, hi);
        }
    }
    Ok(())
}

pub fn a_imad_hi(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b, c) = a_imad_srcs(context, x, false)?;

    if c.neg {
        return Err(a_fail(context, "IMAD.HI negation"));
    }

    let src_a = a_get(context, a)?;
    let src_b = a_int(context, b)?;
    let mut res = if x.bit(73) {
        context.multiply_high_s32(src_a, src_b)
    } else {
        context.multiply_high_u32(src_a, src_b)
    };
    let mut carry_out = context.constant(0);
    let carry_in = a_imad_carry_in(context, x, false);

    if !is_zero_reg(c) || carry_in.is_some() {
        let lo = context.imultiply(src_a, src_b);
        (_, res, carry_out) = a_imad_add(context, lo, res, c, carry_in)?;
    }

    let out = context.icompare_not_equal(carry_out, C(0));
    a_set_pred(context, x.bits(81, 84), out, false);
    a_set(context, x, res, false);
    Ok(())
}

pub fn a_lea(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let shift = x.bits(75, 80);
    let high = x.bit(80);
    let ex = x.bit(74);
    let neg_inter = x.bit(72);
    let mut src_b = a_get(context, b)?;
    // B's negation exists where B is a register, uniform register or constant.
    let neg_b = matches!(x.form(), 1 | 5 | 6) && x.bit(63);

    if neg_b {
        src_b = context.bitwise_not(src_b);
    }

    let lo = a_get(context, a)?;
    let mut t = if !high {
        context.shift_left(lo, C(shift))
    } else {
        // .SX32: the high word is a's sign extension.
        let hi = if x.bit(73) {
            context.shift_right_s32(lo, C(31))
        } else {
            a_get(context, c)?
        };
        if shift == 0 {
            hi
        } else {
            let upper = context.shift_left(hi, C(shift));
            let lower = context.shift_right_u32(lo, C(32 - shift));
            context.bitwise_or(upper, lower)
        }
    };

    let mut plus_one = i32::from(neg_b && !ex);

    if neg_inter {
        t = context.bitwise_not(t);
        if !ex {
            plus_one += 1;
        }
    }

    let mut sum = context.iadd(t, src_b);
    let mut carry = context.icompare_less_unsigned(sum, t);

    for _ in 0..plus_one {
        let next = context.iadd(sum, C(1));
        let below = context.icompare_less_unsigned(next, sum);
        carry = context.bitwise_or(carry, below);
        sum = next;
    }

    if ex && !is_never(x, 87, 90) {
        let p = a_pred(context, x, 87, 90, u);
        let carry_in = context.conditional_select(p, C(1), C(0));
        let next = context.iadd(sum, carry_in);
        let below = context.icompare_less_unsigned(next, sum);
        carry = context.bitwise_or(carry, below);
        sum = next;
    }

    a_set(context, x, sum, u);
    a_set_pred(context, x.bits(81, 84), carry, u);
    Ok(())
}

pub fn a_imnmx(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let src_a = a_get(context, a)?;
    let src_b = a_get(context, b)?;
    let signed = x.bit(73);

    let min = if signed {
        context.iminimum_s32(src_a, src_b)
    } else {
        context.iminimum_u32(src_a, src_b)
    };
    let max = if signed {
        context.imaximum_s32(src_a, src_b)
    } else {
        context.imaximum_u32(src_a, src_b)
    };

    let p = a_pred(context, x, 87, 90, u);
    let res = context.conditional_select(p, min, max);
    a_set(context, x, res, u);
    Ok(())
}

pub fn a_iabs(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let src = a_one(context, x, false, false, false)?;
    let value = a_get(context, src)?;
    let res = context.iabsolute(value);
    a_set(context, x, res, false);
    Ok(())
}

/// `ConditionalSelect(a < b (unsigned), then, 0)`.
fn zero_unless_below(
    context: &mut EmitterContext,
    a: OperandId,
    b: i32,
    then: OperandId,
) -> OperandId {
    let below = context.icompare_less_unsigned(a, C(b));
    context.conditional_select(below, then, C(0))
}

/// A funnel shift of `{hi:lo}`.
pub fn a_shf(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b, c) = a_alu_srcs(context, x, u, false, false)?;

    let kind = x.bits(73, 75);
    let wide = kind <= 1;
    let signed = kind == 0 || kind == 2;
    let wrap = x.bit(75);
    let right = x.bit(76);
    let high = x.bit(80);
    let max = if wide { 64 } else { 32 };

    let lo = a_get(context, a)?;
    let mut sh = a_get(context, b)?;
    let hi = a_get(context, c)?;

    sh = if wrap {
        context.bitwise_and(sh, C(max - 1))
    } else {
        context.iminimum_u32(sh, C(max))
    };

    let res = if !right && !high {
        // The low word of {hi:lo} << sh.
        let below = context.icompare_less_unsigned(sh, C(32));
        let shifted = context.shift_left(lo, sh);
        context.conditional_select(below, shifted, C(0))
    } else if right && high {
        // The high word of {hi:lo} >> sh.
        if signed {
            let limited = context.iminimum_u32(sh, C(31));
            context.shift_right_s32(hi, limited)
        } else {
            let shr = context.shift_right_u32(hi, sh);
            zero_unless_below(context, sh, 32, shr)
        }
    } else {
        // The other word of the funnel: left .HI, or right low.
        let inner = context.icompare_equal(sh, C(0));
        let under_32 = context.icompare_less_unsigned(sh, C(32));
        let back = context.isubtract(C(32), sh);
        let over = context.isubtract(sh, C(32));

        if !right {
            let upper = context.shift_left(hi, sh);
            let lower = context.shift_right_u32(lo, back);
            let v = context.bitwise_or(upper, lower);
            let v = context.conditional_select(inner, hi, v);
            let below = context.icompare_less_unsigned(over, C(32));
            let shifted = context.shift_left(lo, over);
            let big = context.conditional_select(below, shifted, C(0));
            context.conditional_select(under_32, v, big)
        } else {
            let lower = context.shift_right_u32(lo, sh);
            let upper = context.shift_left(hi, back);
            let v = context.bitwise_or(lower, upper);
            let v = context.conditional_select(inner, lo, v);
            let shifted_hi = if signed {
                let limited = context.iminimum_u32(over, C(31));
                context.shift_right_s32(hi, limited)
            } else {
                context.shift_right_u32(hi, over)
            };
            let big = if signed {
                shifted_hi
            } else {
                zero_unless_below(context, over, 32, shifted_hi)
            };
            context.conditional_select(under_32, v, big)
        }
    };

    a_set(context, x, res, u);
    Ok(())
}

pub fn a_fswzadd(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let a = context.register(x.ra(), crate::types::RegisterType::Gpr);
    let b = context.register(x.rc(), crate::types::RegisterType::Gpr);
    let res = context.fp_swizzle_add(a, b, x.bits(32, 40));
    a_set(context, x, res, false);
    Ok(())
}
