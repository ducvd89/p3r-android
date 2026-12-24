//! `InstEmitHelper` and `InstEmitAluHelper`. Left out, used by Maxwell emitters only: `Extend`, `NegateLong`, `AddWithCarry`.

use crate::emit::context::{C, EmitterContext, F};
use crate::emit::enums::{BoolOp, HalfSwizzle, IDstFmt, ISrcDstFmt, OFmt};
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{Instruction, RegisterType};

pub fn get_zf(context: &mut EmitterContext) -> OperandId {
    context.register(0, RegisterType::Flag)
}

pub fn get_nf(context: &mut EmitterContext) -> OperandId {
    context.register(1, RegisterType::Flag)
}

pub fn get_cf(context: &mut EmitterContext) -> OperandId {
    context.register(2, RegisterType::Flag)
}

pub fn get_vf(context: &mut EmitterContext) -> OperandId {
    context.register(3, RegisterType::Flag)
}

pub fn get_dest(context: &mut EmitterContext, rd: i32) -> OperandId {
    context.register(rd, RegisterType::Gpr)
}

pub fn get_dest2(context: &mut EmitterContext, rd: i32) -> OperandId {
    context.register(rd | 1, RegisterType::Gpr)
}

pub fn get_src_cbuf(
    context: &mut EmitterContext,
    cbuf_slot: i32,
    cbuf_offset: i32,
    is_fp64: bool,
) -> OperandId {
    if is_fp64 {
        let low = context.cbuf(cbuf_slot, cbuf_offset);
        let high = context.cbuf(cbuf_slot, cbuf_offset + 1);
        context.pack_double_2x32(low, high)
    } else {
        context.cbuf(cbuf_slot, cbuf_offset)
    }
}

pub fn get_src_imm(context: &mut EmitterContext, imm: i32, is_fp64: bool) -> OperandId {
    if is_fp64 {
        context.pack_double_2x32(C(0), C(imm))
    } else {
        context.constant(imm)
    }
}

pub fn get_src_reg(context: &mut EmitterContext, reg: i32, is_fp64: bool) -> OperandId {
    if is_fp64 {
        let low = context.register(reg, RegisterType::Gpr);
        let high = context.register(reg | 1, RegisterType::Gpr);
        context.pack_double_2x32(low, high)
    } else {
        context.register(reg, RegisterType::Gpr)
    }
}

pub fn get_half_src_reg(
    context: &mut EmitterContext,
    swizzle: HalfSwizzle,
    ra: i32,
    negate: bool,
    absolute: bool,
) -> Result<[OperandId; 2]> {
    let src = get_src_reg(context, ra, false);
    let operands = get_half_unpacked(context, src, swizzle)?;
    Ok(fp_abs_neg_all(context, operands, absolute, negate))
}

pub fn get_half_src_cbuf(
    context: &mut EmitterContext,
    swizzle: HalfSwizzle,
    cbuf_slot: i32,
    cbuf_offset: i32,
    negate: bool,
    absolute: bool,
) -> Result<[OperandId; 2]> {
    let src = get_src_cbuf(context, cbuf_slot, cbuf_offset, false);
    let operands = get_half_unpacked(context, src, swizzle)?;
    Ok(fp_abs_neg_all(context, operands, absolute, negate))
}

/// .NET's `(float)Half`: a NaN keeps its payload and becomes quiet.
pub fn half_to_f32(half: u16) -> f32 {
    let sign = u32::from(half >> 15) << 31;
    let exponent = u32::from(half >> 10) & 0x1f;
    let mantissa = u32::from(half) & 0x3ff;
    let bits = match exponent {
        0x1f if mantissa != 0 => sign | 0x7fc0_0000 | (mantissa << 13),
        0x1f => sign | 0x7f80_0000,
        // Zero and subnormals: mantissa * 2^-24.
        0 => sign | (mantissa as f32 * f32::from_bits(0x3380_0000)).to_bits(),
        _ => sign | ((exponent + 112) << 23) | (mantissa << 13),
    };
    f32::from_bits(bits)
}

/// `GetHalfSrc(context, immH0, immH1)`.
pub fn get_half_src_imm(context: &mut EmitterContext, imm_h0: i32, imm_h1: i32) -> [OperandId; 2] {
    let low = (imm_h0 << 6) as u16;
    let high = (imm_h1 << 6) as u16;
    [
        context.const_f(half_to_f32(low)),
        context.const_f(half_to_f32(high)),
    ]
}

/// `GetHalfSrc(context, imm32)`.
pub fn get_half_src_imm32(context: &mut EmitterContext, imm32: i32) -> [OperandId; 2] {
    let low = imm32 as u16;
    let high = (imm32 >> 16) as u16;
    [
        context.const_f(half_to_f32(low)),
        context.const_f(half_to_f32(high)),
    ]
}

pub fn fp_abs_neg_all(
    context: &mut EmitterContext,
    operands: [OperandId; 2],
    abs: bool,
    neg: bool,
) -> [OperandId; 2] {
    operands.map(|o| context.fp_abs_neg(o, abs, neg, Instruction::FP32))
}

pub fn get_half_unpacked(
    context: &mut EmitterContext,
    src: OperandId,
    swizzle: HalfSwizzle,
) -> Result<[OperandId; 2]> {
    Ok(match swizzle {
        HalfSwizzle::F16 => [
            context.unpack_half_2x16_low(src),
            context.unpack_half_2x16_high(src),
        ],
        HalfSwizzle::F32 => [src, src],
        HalfSwizzle::H0H0 => [
            context.unpack_half_2x16_low(src),
            context.unpack_half_2x16_low(src),
        ],
        HalfSwizzle::H1H1 => [
            context.unpack_half_2x16_high(src),
            context.unpack_half_2x16_high(src),
        ],
        _ => fail!("Invalid swizzle \"{swizzle}\"."),
    })
}

pub fn get_half_packed(
    context: &mut EmitterContext,
    swizzle: OFmt,
    results: [OperandId; 2],
    rd: i32,
) -> Result<OperandId> {
    Ok(match swizzle {
        OFmt::F16 => context.pack_half_2x16(results[0], results[1]),
        OFmt::F32 => results[0],
        OFmt::MrgH0 => {
            let h1 = get_half_dest(context, rd, true);
            context.pack_half_2x16(results[0], h1)
        }
        OFmt::MrgH1 => {
            let h0 = get_half_dest(context, rd, false);
            context.pack_half_2x16(h0, results[1])
        }
        _ => fail!("Invalid swizzle \"{swizzle}\"."),
    })
}

pub fn get_half_dest(context: &mut EmitterContext, rd: i32, is_high: bool) -> OperandId {
    let dest = get_dest(context, rd);
    if is_high {
        context.unpack_half_2x16_high(dest)
    } else {
        context.unpack_half_2x16_low(dest)
    }
}

pub fn get_predicate(context: &mut EmitterContext, pred: i32, not: bool) -> OperandId {
    let local = context.register(pred, RegisterType::Predicate);
    context.bitwise_not_if(local, not)
}

pub fn set_dest(context: &mut EmitterContext, value: OperandId, rd: i32, is_fp64: bool) {
    if is_fp64 {
        let dest = get_dest(context, rd);
        let low = context.unpack_double_2x32_low(value);
        context.copy_to(dest, low);
        let dest = get_dest2(context, rd);
        let high = context.unpack_double_2x32_high(value);
        context.copy_to(dest, high);
    } else {
        let dest = get_dest(context, rd);
        context.copy_to(dest, value);
    }
}

pub fn imm16_to_sint(imm16: i32) -> i32 {
    i32::from(imm16 as i16)
}

pub fn imm20_to_float(imm20: i32) -> i32 {
    imm20 << 12
}

pub fn imm20_to_sint(imm20: i32) -> i32 {
    (imm20 << 12) >> 12
}

pub fn imm24_to_sint(imm24: i32) -> i32 {
    (imm24 << 8) >> 8
}

pub fn sign_extend_to_32(context: &mut EmitterContext, src: OperandId, src_bits: i32) -> OperandId {
    context.bitfield_extract_s32(src, C(0), C(src_bits))
}

pub fn zero_extend_to_32(context: &mut EmitterContext, src: OperandId, src_bits: i32) -> OperandId {
    let mask = (u32::MAX >> (32 - src_bits)) as i32;
    context.bitwise_and(src, C(mask))
}

// ---- InstEmitAluHelper

pub fn get_int_min_idst(kind: IDstFmt) -> Result<i64> {
    Ok(match kind {
        IDstFmt::U16 | IDstFmt::U32 => 0,
        IDstFmt::S16 => i16::MIN.into(),
        IDstFmt::S32 => i32::MIN.into(),
        _ => fail!("The type \"{kind}\" is not a supported integer type."),
    })
}

pub fn get_int_max_idst(kind: IDstFmt) -> Result<i64> {
    Ok(match kind {
        IDstFmt::U16 => u16::MAX.into(),
        IDstFmt::S16 => i16::MAX.into(),
        IDstFmt::U32 => u32::MAX.into(),
        IDstFmt::S32 => i32::MAX.into(),
        _ => fail!("The type \"{kind}\" is not a supported integer type."),
    })
}

pub fn get_int_min(kind: ISrcDstFmt) -> Result<i64> {
    Ok(match kind {
        ISrcDstFmt::U8 | ISrcDstFmt::U16 | ISrcDstFmt::U32 => 0,
        ISrcDstFmt::S8 => i8::MIN.into(),
        ISrcDstFmt::S16 => i16::MIN.into(),
        ISrcDstFmt::S32 => i32::MIN.into(),
        _ => fail!("The type \"{kind}\" is not a supported integer type."),
    })
}

pub fn get_int_max(kind: ISrcDstFmt) -> Result<i64> {
    Ok(match kind {
        ISrcDstFmt::U8 => u8::MAX.into(),
        ISrcDstFmt::S8 => i8::MAX.into(),
        ISrcDstFmt::U16 => u16::MAX.into(),
        ISrcDstFmt::S16 => i16::MAX.into(),
        ISrcDstFmt::U32 => u32::MAX.into(),
        ISrcDstFmt::S32 => i32::MAX.into(),
        _ => fail!("The type \"{kind}\" is not a supported integer type."),
    })
}

pub fn get_pred_logical_op(
    context: &mut EmitterContext,
    logic_op: BoolOp,
    input: OperandId,
    pred: OperandId,
) -> OperandId {
    match logic_op {
        BoolOp::And => context.bitwise_and(input, pred),
        BoolOp::Or => context.bitwise_or(input, pred),
        BoolOp::Xor => context.bitwise_exclusive_or(input, pred),
        _ => input,
    }
}

pub fn set_zn_flags(context: &mut EmitterContext, dest: OperandId, set_cc: bool, extended: bool) {
    if !set_cc {
        return;
    }
    if extended {
        // The zero flag of a long word: all words have to be zero.
        let old_zf = get_zf(context);
        let is_zero = context.icompare_equal(dest, C(0));
        let res = context.bitwise_and(is_zero, old_zf);
        let zf = get_zf(context);
        context.copy_to(zf, res);
    } else {
        let zf = get_zf(context);
        let is_zero = context.icompare_equal(dest, C(0));
        context.copy_to(zf, is_zero);
    }
    let nf = get_nf(context);
    let is_negative = context.icompare_less(dest, C(0));
    context.copy_to(nf, is_negative);
}

pub fn set_fp_zn_flags(
    context: &mut EmitterContext,
    dest: OperandId,
    set_cc: bool,
    fp_type: Instruction,
) {
    if !set_cc {
        return;
    }
    let mut zero = context.arg(F(0.0));
    if fp_type == Instruction::FP64 {
        zero = context.fp32_convert_to_fp64(zero);
    }
    let zf = get_zf(context);
    let equal = context.fp_compare_equal(dest, zero, fp_type);
    context.copy_to(zf, equal);
    let nf = get_nf(context);
    let less = context.fp_compare_less(dest, zero, fp_type);
    context.copy_to(nf, less);
}
