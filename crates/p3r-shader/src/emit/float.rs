//! Floating point: the float, conversion and packed half emitters of `InstEmitAmpereAlu.cs` and `InstEmitAmpereTensor.cs`
//! (`AHsetp2`), with `EmitF2I`, `EmitI2F` and `WriteFP` of `InstEmitConversion.cs` and `GetFPComparison`.

use super::common::*;
use super::context::{C, EmitterContext, F};
use super::enums::{BoolOp, IDstFmt};
use crate::decode::{AmpereOp, has_uniform_guard};
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{Instruction, RegisterType, ir_consts, register_consts};

const FP32: Instruction = Instruction::FP32;
const FP64: Instruction = Instruction::FP64;

/// `FComp`, the four bits of a float comparison.
mod fcomp {
    pub const F: i32 = 0;
    pub const LT: i32 = 1;
    pub const EQ: i32 = 2;
    pub const LE: i32 = 3;
    pub const GT: i32 = 4;
    pub const NE: i32 = 5;
    pub const GE: i32 = 6;
    pub const NUM: i32 = 7;
    pub const NAN: i32 = 8;
    pub const T: i32 = 15;
}

/// `DstFmt`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DstFmt {
    F16,
    F32,
}

fn a_uniform(context: &EmitterContext) -> bool {
    has_uniform_guard(a_op(context).opcode())
}

/// `APred(context, x, 87, 90)`.
fn a_pred_87(context: &mut EmitterContext, x: AmpereOp) -> OperandId {
    a_pred(context, x, 87, 90, false)
}

fn a_floats(context: &mut EmitterContext, a: ASrc, b: ASrc) -> Result<(OperandId, OperandId)> {
    let a = a_float(context, a, FP32)?;
    let b = a_float(context, b, FP32)?;
    Ok((a, b))
}

/// Saturation by bit 77, then the write of `Rd`.
fn a_set_saturated(context: &mut EmitterContext, x: AmpereOp, res: OperandId) {
    let res = context.fp_saturate_if(res, x.bit(77), FP32);
    a_set(context, x, res, false);
}

pub fn a_fadd(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let (fa, fb) = a_floats(context, a, b)?;
    let res = context.fp_add(fa, fb, FP32);

    a_set_saturated(context, x, res);
    Ok(())
}

pub fn a_fmul(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let (fa, fb) = a_floats(context, a, b)?;
    let product = context.fp_multiply(fa, fb, FP32);
    let zero_product = context.const_f(0.0);
    let mut res = a_fmz(context, x, fa, fb, product, zero_product);

    // Bits 84..86: the product times 2^(v - 4) (4: no scale).
    let scale = x.bits(84, 87);
    if scale == 0 {
        return Err(a_fail(context, "FMUL scale 0"));
    }
    if scale != 4 {
        let factor = if scale > 4 {
            (1 << (scale - 4)) as f32
        } else {
            1.0 / (1 << (4 - scale)) as f32
        };
        res = context.fp_multiply(res, F(factor), FP32);
    }

    a_set_saturated(context, x, res);
    Ok(())
}

pub fn a_ffma(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b, c) = a_alu_srcs(context, x, false, true, true)?;

    let (fa, fb) = a_floats(context, a, b)?;
    let fc = a_float(context, c, FP32)?;
    let fused = context.fp_fused_multiply_add(fa, fb, fc, FP32);
    let res = a_fmz(context, x, fa, fb, fused, fc);

    a_set_saturated(context, x, res);
    Ok(())
}

/// .FMZ (bit 76 of FMUL and FFMA): a product with a zero factor is zero, whatever the other factor.
fn a_fmz(
    context: &mut EmitterContext,
    x: AmpereOp,
    a: OperandId,
    b: OperandId,
    res: OperandId,
    zero_product: OperandId,
) -> OperandId {
    if !x.bit(76) {
        return res;
    }

    let a_is_zero = context.fp_compare_equal(a, F(0.0), FP32);
    let b_is_zero = context.fp_compare_equal(b, F(0.0), FP32);
    let zero = context.bitwise_or(a_is_zero, b_is_zero);

    context.conditional_select(zero, zero_product, res)
}

pub fn a_fmnmx(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let (src_a, src_b) = a_floats(context, a, b)?;

    // The predicate (87..90) picks the minimum where it holds.
    let pred = a_pred_87(context, x);
    let min = context.fp_minimum(src_a, src_b, FP32);
    let max = context.fp_maximum(src_a, src_b, FP32);
    let res = context.conditional_select(pred, min, max);

    a_set(context, x, res, false);
    Ok(())
}

/// FSET Rd, a, b: 1.0 where (a cmp b) bop P (87..90) holds, else 0.0.
pub fn a_fset(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let (fa, fb) = a_floats(context, a, b)?;
    let cmp = get_fp_comparison(context, x.bits(76, 80), fa, fb)?;
    let pred = a_pred_87(context, x);
    let res = get_pred_logical_op(context, BoolOp(x.bits(74, 76)), cmp, pred);

    let value = context.conditional_select(res, F(1.0), C(0));
    a_set(context, x, value, false);
    Ok(())
}

/// FSETP Pd0, Pd1, a, b, P: Pd0 = (a cmp b) bop P, Pd1 = !(a cmp b) bop P.
pub fn a_fsetp(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let (fa, fb) = a_floats(context, a, b)?;
    let cmp = get_fp_comparison(context, x.bits(76, 80), fa, fb)?;
    let p = a_pred_87(context, x);
    let bop = BoolOp(x.bits(74, 76));

    let r0 = get_pred_logical_op(context, bop, cmp, p);
    let not_cmp = context.bitwise_not(cmp);
    let r1 = get_pred_logical_op(context, bop, not_cmp, p);
    a_set_pred_pair(context, x, r0, r1);
    Ok(())
}

/// The two predicate results of a SETP: Pd0 (81..84) and Pd1 (84..87), both computed before either is written.
fn a_set_pred_pair(context: &mut EmitterContext, x: AmpereOp, r0: OperandId, r1: OperandId) {
    a_set_pred(context, x.bits(81, 84), r0, false);
    a_set_pred(context, x.bits(84, 87), r1, false);
}

fn get_fp_comparison(
    context: &mut EmitterContext,
    cond: i32,
    src_a: OperandId,
    src_b: OperandId,
) -> Result<OperandId> {
    Ok(match cond {
        fcomp::T => context.constant(ir_consts::TRUE),
        fcomp::F => context.constant(ir_consts::FALSE),
        fcomp::NAN | fcomp::NUM => {
            let a = context.is_nan(src_a, FP32);
            let b = context.is_nan(src_b, FP32);
            let res = context.bitwise_or(a, b);
            context.bitwise_not_if(res, cond == fcomp::NUM)
        }
        _ => {
            let inst = match cond & !fcomp::NAN {
                fcomp::LT => Instruction::CompareLess,
                fcomp::EQ => Instruction::CompareEqual,
                fcomp::LE => Instruction::CompareLessOrEqual,
                fcomp::GT => Instruction::CompareGreater,
                fcomp::NE => Instruction::CompareNotEqual,
                fcomp::GE => Instruction::CompareGreaterOrEqual,
                _ => fail!("Unexpected condition \"{cond}\"."),
            };
            let mut res = context.value(inst | FP32, &[src_a, src_b]);
            if cond & fcomp::NAN != 0 {
                let a = context.is_nan(src_a, FP32);
                res = context.bitwise_or(res, a);
                let b = context.is_nan(src_b, FP32);
                res = context.bitwise_or(res, b);
            }
            res
        }
    })
}

pub fn a_fsel(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_second(context, x, false, true, true)?;

    let pred = a_pred_87(context, x);
    let (fa, fb) = a_floats(context, a, b)?;
    let value = context.conditional_select(pred, fa, fb);
    a_set(context, x, value, false);
    Ok(())
}

pub fn a_mufu(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);

    // .F16 (73): the source is the half 60..62 selects, and the result lands in the low 16 bits.
    let half = x.bit(73);
    let s = a_one(context, x, false, true, true)?;
    let mut res = if half {
        a_half_lanes(context, s, if x.bits(60, 62) & 1 != 0 { 3 } else { 2 })?[0]
    } else {
        a_float(context, s, FP32)?
    };

    if half && matches!(x.bits(74, 80), 6 | 7) {
        return Err(a_fail(context, "MUFU.F16 RCP64H / RSQ64H"));
    }

    res = match x.bits(74, 80) {
        0 => {
            let radians = a_turns_to_radians(context, res);
            context.fp_cosine(radians)
        }
        1 => {
            let radians = a_turns_to_radians(context, res);
            context.fp_sine(radians)
        }
        2 => context.fp_exponent_b2(res),
        3 => context.fp_logarithm_b2(res),
        4 => context.fp_reciprocal(res, FP32),
        5 => context.fp_reciprocal_square_root(res, FP32),
        6 => {
            let wide = context.pack_double_2x32(C(0), res);
            let reciprocal = context.fp_reciprocal(wide, FP64);
            context.unpack_double_2x32_high(reciprocal)
        }
        7 => {
            let wide = context.pack_double_2x32(C(0), res);
            let reciprocal = context.fp_reciprocal_square_root(wide, FP64);
            context.unpack_double_2x32_high(reciprocal)
        }
        8 => context.fp_square_root(res),
        op => return Err(a_fail(context, format_args!("MUFU op {op}"))),
    };

    let value = if half {
        context.pack_half_2x16(res, F(0.0))
    } else {
        res
    };
    a_set(context, x, value, false);
    Ok(())
}

/// MUFU.SIN / COS take turns and use only their fraction.
fn a_turns_to_radians(context: &mut EmitterContext, turns: OperandId) -> OperandId {
    let rounded = context.fp_round(turns, FP32);
    let fraction = context.fp_subtract(turns, rounded, FP32);
    context.fp_multiply(fraction, F(2.0 * std::f32::consts::PI), FP32)
}

/// F2I: destination signed (72) and size (75..77, log2 bytes), rounding (78..80), source size (84..86).
pub fn a_f2i(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let s = a_one(context, x, false, true, true)?;

    let src_size = x.bits(84, 86);
    if !matches!(src_size, 1 | 2) {
        return Err(a_fail(
            context,
            "F2I from a float that is neither 16-bit nor 32-bit",
        ));
    }

    let size = x.bits(75, 77);
    let signed = x.bit(72);
    if size > 2 {
        return Err(a_fail(
            context,
            format_args!("F2I to a {}-bit integer", 8 << size),
        ));
    }

    let dst = IDstFmt((if signed { 4 } else { 0 }) | size.max(1));

    let mut src = a_get(context, s)?;
    if src_size == 1 {
        src = a_unpack_selected_half(context, x, src);
    }

    emit_f2i(context, dst, x.bits(78, 80), src, x.rd(), s.abs, s.neg)?;

    if size == 0 && x.rd() != register_consts::REGISTER_ZERO_INDEX {
        // 8 bits: the 16-bit conversion's result saturated to the byte's range.
        let r = context.register(x.rd(), RegisterType::Gpr);
        let clamped = if signed {
            context.iclamp_s32(r, C(-128), C(127))
        } else {
            context.iclamp_u32(r, C(0), C(255))
        };
        context.copy_to(r, clamped);
    }
    Ok(())
}

/// The half 60..62 selects.
fn a_unpack_selected_half(context: &mut EmitterContext, x: AmpereOp, src: OperandId) -> OperandId {
    if matches!(x.bits(60, 62), 1 | 3) {
        context.unpack_half_2x16_high(src)
    } else {
        context.unpack_half_2x16_low(src)
    }
}

/// `EmitF2I` with an F32 source, the only one the Ampere emitter has; `rounding` is `RoundMode2`.
fn emit_f2i(
    context: &mut EmitterContext,
    dst_type: IDstFmt,
    rounding: i32,
    src: OperandId,
    rd: i32,
    absolute: bool,
    negate: bool,
) -> Result<()> {
    let is_signed_int = matches!(dst_type, IDstFmt::S16 | IDstFmt::S32 | IDstFmt::S64);
    let is_small_int = matches!(dst_type, IDstFmt::U16 | IDstFmt::S16);

    let mut src_b = context.fp_abs_neg(src, absolute, negate, FP32);
    src_b = match rounding {
        0 => context.fp_round(src_b, FP32),
        1 => context.fp_floor(src_b, FP32),
        2 => context.fp_ceiling(src_b, FP32),
        3 => context.fp_truncate(src_b, FP32),
        _ => src_b,
    };

    if !is_signed_int {
        // Negative float to uint cast is undefined: clamp before the conversion.
        let zero = context.const_f(0.0);
        src_b = context.fp_maximum(src_b, zero, FP32);
    }

    src_b = if is_signed_int {
        context.fp32_convert_to_s32(src_b)
    } else {
        context.fp32_convert_to_u32(src_b)
    };

    if is_small_int {
        let min = get_int_min_idst(dst_type)? as i32;
        let max = get_int_max_idst(dst_type)? as i32;
        src_b = if is_signed_int {
            context.iclamp_s32(src_b, C(min), C(max))
        } else {
            context.iclamp_u32(src_b, C(min), C(max))
        };
    }

    let dest = get_dest(context, rd);
    context.copy_to(dest, src_b);
    Ok(())
}

/// I2F: source signed (74) and size (84..86), destination size (75..77), byte / half select of a narrow source (60..62).
pub fn a_i2f(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let src_size = x.bits(84, 86);
    let dst_size = x.bits(75, 77);

    if src_size > 2 || !matches!(dst_size, 1 | 2) {
        return Err(a_fail(context, "I2F size"));
    }

    // An immediate (form 4) fills 32..63, so it has no select.
    let select = if x.form() == 4 { 0 } else { x.bits(60, 62) };
    if select != 0 && src_size == 2 {
        return Err(a_fail(context, "I2F byte select of a 32-bit source"));
    }

    let src = (if x.bit(74) { 4 } else { 0 }) | src_size;
    let rnd = x.bits(78, 80);

    // A 32-bit integer to a float with .RM / .RP / .RZ.
    if src_size == 2 && dst_size == 2 && rnd != 0 {
        let signed = x.bit(74);
        let s = a_one(context, x, false, false, false)?;
        let v = a_get(context, s)?;
        let f = if signed {
            context.iconvert_s32_to_fp32(v)
        } else {
            context.iconvert_u32_to_fp32(v)
        };
        // f is an integer value, exact back in 32 bits unless it rounded up to 2^31 (signed) or 2^32.
        let limit = context.const_f(if signed {
            2_147_483_648.0
        } else {
            4_294_967_296.0
        });
        let below = context.fp_compare_less(f, limit, FP32);
        let big = context.bitwise_not(below);
        let back = if signed {
            context.fp32_convert_to_s32(f)
        } else {
            context.fp32_convert_to_u32(f)
        };
        let above = if signed {
            context.icompare_greater(back, v)
        } else {
            context.icompare_greater_unsigned(back, v)
        };
        let gt = context.bitwise_or(big, above);
        let not_big = context.bitwise_not(big);
        let under = if signed {
            context.icompare_less(back, v)
        } else {
            context.icompare_less_unsigned(back, v)
        };
        let lt = context.bitwise_and(not_big, under);
        let negative = signed.then(|| context.icompare_less(v, C(0)));
        let res = a_directed(context, rnd, f, gt, lt, negative);
        a_set(context, x, res, false);
        return Ok(());
    }

    let s = a_one(context, x, false, false, false)?;
    let value = a_get(context, s)?;
    let dst_type = if dst_size == 1 {
        DstFmt::F16
    } else {
        DstFmt::F32
    };
    let byte_selection = select * if src_size == 1 { 2 } else { 1 };
    emit_i2f(context, src, dst_type, value, byte_selection, x.rd());
    Ok(())
}

/// A result r rounded to nearest, moved to the directed rounding .RM (1), .RP (2) or .RZ (3) asks for: gt (r is above the exact
/// value), lt (below it), neg (the value is negative; `None`: never).
fn a_directed(
    context: &mut EmitterContext,
    rnd: i32,
    mut r: OperandId,
    gt: OperandId,
    lt: OperandId,
    neg: Option<OperandId>,
) -> OperandId {
    let pos = neg.map(|neg| context.bitwise_not(neg));
    let and = |context: &mut EmitterContext, a: OperandId, b: Option<OperandId>| {
        b.map(|b| context.bitwise_and(a, b))
    };

    let (away, toward) = match rnd {
        // RP: below the value, step up.
        2 => {
            let away = if neg.is_none() {
                Some(lt)
            } else {
                and(context, lt, pos)
            };
            (away, and(context, lt, neg))
        }
        // RM: above the value, step down.
        1 => {
            let away = and(context, gt, neg);
            let toward = if neg.is_none() {
                Some(gt)
            } else {
                and(context, gt, pos)
            };
            (away, toward)
        }
        // RZ: larger in magnitude, step toward zero.
        _ => {
            let toward = match (neg, pos) {
                (Some(neg), Some(pos)) => {
                    let positive = context.bitwise_and(gt, pos);
                    let negative = context.bitwise_and(lt, neg);
                    context.bitwise_or(positive, negative)
                }
                _ => gt,
            };
            (None, Some(toward))
        }
    };

    if let Some(away) = away {
        let stepped = context.iadd(r, C(1));
        r = context.conditional_select(away, stepped, r);
    }
    if let Some(toward) = toward {
        let stepped = context.iadd(r, C(-1));
        r = context.conditional_select(toward, stepped, r);
    }
    r
}

/// `EmitI2F` to F16 or F32 without modifiers, as the Ampere emitter calls it; `src_type` is `ISrcFmt`.
fn emit_i2f(
    context: &mut EmitterContext,
    src_type: i32,
    dst_type: DstFmt,
    src: OperandId,
    byte_selection: i32,
    rd: i32,
) {
    // ISrcFmt: U8 0, U16 1, U32 2, U64 3, S8 4, S16 5, S32 6, S64 7.
    let is_signed_int = src_type >= 4;
    let is_small_int = matches!(src_type, 0 | 1 | 4 | 5);

    let mut src_b = src;
    if is_small_int {
        let size = if matches!(src_type, 1 | 5) { 16 } else { 8 };
        src_b = if is_signed_int {
            context.bitfield_extract_s32(src_b, C(byte_selection * 8), C(size))
        } else {
            context.bitfield_extract_u32(src_b, C(byte_selection * 8), C(size))
        };
    }

    src_b = if is_signed_int {
        context.iconvert_s32_to_fp32(src_b)
    } else {
        context.iconvert_u32_to_fp32(src_b)
    };

    write_fp(context, dst_type, src_b, rd);
}

fn write_fp(context: &mut EmitterContext, kind: DstFmt, src_b: OperandId, rd: i32) {
    let dest = get_dest(context, rd);
    if kind == DstFmt::F32 {
        context.copy_to(dest, src_b);
    } else {
        let packed = context.pack_half_2x16(src_b, F(0.0));
        context.copy_to(dest, packed);
    }
}

/// I2FP.F32.S32 / .U32: signed at 74.
pub fn a_i2fp(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let s = a_one(context, x, false, false, false)?;
    let src = a_get(context, s)?;

    let value = if x.bit(74) {
        context.iconvert_s32_to_fp32(src)
    } else {
        context.iconvert_u32_to_fp32(src)
    };
    a_set(context, x, value, false);
    Ok(())
}

/// FRND: a float rounded to an integer value (78..80: nearest even, floor, ceiling, truncation).
pub fn a_frnd(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let size = x.bits(84, 86);

    if !matches!(size, 1 | 2) || x.bits(75, 77) != size {
        return Err(a_fail(
            context,
            "FRND of a float that is neither 16-bit nor 32-bit, or to another size",
        ));
    }

    let s = a_one(context, x, false, true, true)?;
    let src = if size == 1 {
        let src = a_get(context, s)?;
        let half = a_unpack_selected_half(context, x, src);
        context.fp_abs_neg(half, s.abs, s.neg, FP32)
    } else {
        a_float(context, s, FP32)?
    };

    let res = match x.bits(78, 80) {
        0 => context.fp_round(src, FP32),
        1 => context.fp_floor(src, FP32),
        2 => context.fp_ceiling(src, FP32),
        _ => context.fp_truncate(src, FP32),
    };

    let value = if size == 1 {
        context.pack_half_2x16(res, F(0.0))
    } else {
        res
    };
    a_set(context, x, value, false);
    Ok(())
}

/// F2FP.F16.F32.PACK_AB Rd, a, b: a to the high half, b to the low one. .MERGE_C (78): a is not read; b to the low half, the low
/// half of c to the high one.
pub fn a_f2fp(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);

    if x.bit(72) {
        return Err(a_fail(context, "F2FP bit 72"));
    }

    let (a, b) = a_second(context, x, false, true, false)?;

    let value = if x.bit(78) {
        let b = a_float(context, b, FP32)?;
        let low = context.pack_half_2x16(b, F(0.0));
        let c = context.register(x.rc(), RegisterType::Gpr);
        let high = context.shift_left(c, C(16));
        context.bitwise_or(high, low)
    } else {
        let (b, a) = a_floats(context, b, a)?;
        context.pack_half_2x16(b, a)
    };
    let uniform = a_uniform(context);
    a_set(context, x, value, uniform);
    Ok(())
}

// ---- packed halves

/// A half-pair operand's two lanes after its swizzle (0 as is, 1 .F32, 2 low twice, 3 high twice), abs / neg applied.
fn a_half_lanes(context: &mut EmitterContext, s: ASrc, swizzle: i32) -> Result<[OperandId; 2]> {
    let v = a_get(context, s)?;

    let (lo, hi) = if s.kind == AKind::Imm || swizzle == 0 {
        let lo = context.unpack_half_2x16_low(v);
        (lo, context.unpack_half_2x16_high(v))
    } else if swizzle == 1 {
        (v, v)
    } else {
        let half = if swizzle == 3 {
            context.unpack_half_2x16_high(v)
        } else {
            context.unpack_half_2x16_low(v)
        };
        (half, half)
    };

    Ok(fp_abs_neg_all(context, [lo, hi], s.abs, s.neg))
}

type Lanes = [OperandId; 2];

/// The swizzle fields: A 74..76, B (in the 32 slot) 60..62, C (in the 64 slot) 81..83.
fn a_half_srcs(context: &mut EmitterContext, x: AmpereOp) -> Result<(Lanes, Lanes, Lanes)> {
    let (mut a, b, c) = a_alu_srcs(context, x, false, false, false)?;

    a.neg = x.bit(72);
    a.abs = x.bit(73);
    let b_in_32 = matches!(x.form(), 1 | 4 | 5 | 6);
    let (mut slot32, mut slot64) = if b_in_32 { (b, c) } else { (c, b) };
    // An immediate has no modifiers: bits 62 and 63 are its own.
    if slot32.kind != AKind::Imm {
        slot32.neg = x.bit(63);
        slot32.abs = x.bit(62);
    }
    slot64.neg = x.bit(84);
    slot64.abs = x.bit(83);

    let ha = a_half_lanes(context, a, x.bits(74, 76))?;
    let h32 = a_half_lanes(context, slot32, x.bits(60, 62))?;
    let h64 = a_half_lanes(context, slot64, x.bits(81, 83))?;

    Ok(if b_in_32 {
        (ha, h32, h64)
    } else {
        (ha, h64, h32)
    })
}

/// The sources of a two-source half-pair operation, as `a_second`.
fn a_half_second(context: &mut EmitterContext, x: AmpereOp) -> Result<(Lanes, Lanes)> {
    let (a, b, c) = a_half_srcs(context, x)?;
    Ok((
        a,
        if matches!(x.form(), 1 | 4 | 5 | 6) {
            b
        } else {
            c
        },
    ))
}

/// The result: two halves packed, or with .F32 (78) the low lane as one float.
fn a_half_result(
    context: &mut EmitterContext,
    x: AmpereOp,
    mut lo: OperandId,
    mut hi: OperandId,
) -> Result<()> {
    let sat = x.bit(77);

    if x.bit(85) {
        return Err(a_fail(context, "BF16 half pair"));
    }

    if x.bit(79) && matches!(x.opcode() & 0x1ff, 0x031 | 0x032) {
        lo = context.fp_maximum(lo, F(0.0), FP32);
        hi = context.fp_maximum(hi, F(0.0), FP32);
    }

    let value = if x.bit(78) {
        context.fp_saturate_if(lo, sat, FP32)
    } else {
        let lo = context.fp_saturate_if(lo, sat, FP32);
        let hi = context.fp_saturate_if(hi, sat, FP32);
        context.pack_half_2x16(lo, hi)
    };
    a_set(context, x, value, false);
    Ok(())
}

pub fn a_hadd2(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_half_second(context, x)?;

    let lo = context.fp_add(a[0], b[0], FP32);
    let hi = context.fp_add(a[1], b[1], FP32);
    a_half_result(context, x, lo, hi)
}

/// .FTZ (80) of HSETP2: a subnormal half compares as zero.
fn a_half_ftz(context: &mut EmitterContext, x: AmpereOp, src: Lanes) -> Lanes {
    if !x.bit(80) {
        return src;
    }

    src.map(|l| {
        let abs = context.fp_absolute(l, FP32);
        let small = context.fp_compare_less(abs, F(6.103_515_6e-5), FP32);
        context.conditional_select(small, F(0.0), l)
    })
}

/// HSETP2 Pd0, Pd1, a, b, P: each half's comparison (76..80) combined with P (87..90) by the operation at 69..71; with .H_AND (71)
/// the two halves' results ANDed into Pd0 and its negation into Pd1.
pub fn a_hsetp2(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (a, b) = a_half_second(context, x)?;
    let a = a_half_ftz(context, x, a);
    let b = a_half_ftz(context, x, b);

    let mut lo = get_fp_comparison(context, x.bits(76, 80), a[0], b[0])?;
    let mut hi = get_fp_comparison(context, x.bits(76, 80), a[1], b[1])?;

    if x.bit(71) {
        lo = context.bitwise_and(lo, hi);
        hi = context.bitwise_not(lo);
    }

    let p = a_pred_87(context, x);
    let bop = BoolOp(x.bits(69, 71));

    let r0 = get_pred_logical_op(context, bop, lo, p);
    a_set_pred(context, x.bits(81, 84), r0, false);
    let r1 = get_pred_logical_op(context, bop, hi, p);
    a_set_pred(context, x.bits(84, 87), r1, false);
    Ok(())
}
