//! Constant loads: `AUldc` and `ALdc`.

use std::fmt::Display;

use crate::decode::{AmpereOp, reads_constant_bank};
use crate::emit::common::*;
use crate::emit::context::{C, EmitterContext};
use crate::emit::enums::LsSize;
use crate::error::Result;
use crate::ir::OperandId;
use crate::types::{RegisterType, register_consts};

fn signed_offset(x: AmpereOp) -> i32 {
    x.signed_field(38, 54) as i32
}

fn bad_size(context: &EmitterContext, size: impl Display) -> crate::error::Error {
    a_fail(context, format_args!("constant load size {size}"))
}

pub fn a_uldc(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);

    if x.opcode() == 0xab9 && x.bit(91) {
        // ULDC URd, cx[URa][offset]: URa holds a bindless constant buffer's handle.
        let size = x.bits(73, 76);
        if size > 5 {
            return Err(bad_size(context, size));
        }

        let offset = signed_offset(x);
        let rd = a_rd(x, true);
        let count = if size == 5 { 2 } else { 1 };

        for k in 0..count {
            if rd + k >= register_consts::UNIFORM_ZERO_INDEX {
                break;
            }
            let zero = context.constant(0);
            let mut value =
                a_bindless_constant(context, x.bits(24, 30), zero, (offset & !3) + 4 * k);

            if size < 4 {
                let bit_offset = context.constant((offset & 3) * 8);
                value = extract_small_int(context, LsSize(size), bit_offset, value);
            }

            let dest = a_dest_reg(context, rd + k, true);
            context.copy_to(dest, value);
        }
        return Ok(());
    }

    if x.opcode() == 0xabb {
        let (bank, offset) = a_indexed_bank(context, x.bits(54, 59), signed_offset(x))?;
        let index = context.register(x.bits(24, 30), RegisterType::Uniform);
        load_from_bank(context, x, bank, index, offset, true)
    } else {
        let (bank, offset) = a_map_c0(context, x.bits(54, 59), signed_offset(x))?;
        let index = context.constant(0);
        load_from_bank(context, x, bank, index, offset, true)
    }
}

pub fn a_ldc(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let mode = x.bits(78, 80);

    if x.bit(91) || mode == 1 {
        return Err(a_fail(
            context,
            "LDC with a bindless bank or the .IL address mode",
        ));
    }

    if mode != 0 {
        // .IS / .ISL: the bank is the instruction's plus Ra's upper half, the offset Ra's lower half plus the instruction's.
        let ra = context.register(x.ra(), RegisterType::Gpr);
        let upper = context.shift_right_u32(ra, C(16));
        let slot = context.iadd(C(x.bits(54, 59)), upper);
        let index = context.bitwise_and(ra, C(0xffff));
        let banks = a_runtime_banks(context, x.bits(54, 59))?;
        return a_load_constant(
            context,
            x,
            slot,
            index,
            signed_offset(x),
            false,
            Some(banks),
        );
    }

    if x.ra() == register_consts::REGISTER_ZERO_INDEX {
        let (bank, offset) = a_map_c0(context, x.bits(54, 59), signed_offset(x))?;
        let index = context.constant(0);
        load_from_bank(context, x, bank, index, offset, false)
    } else {
        let (bank, offset) = a_indexed_bank(context, x.bits(54, 59), signed_offset(x))?;
        let index = context.register(x.ra(), RegisterType::Gpr);
        load_from_bank(context, x, bank, index, offset, false)
    }
}

/// An indexed constant read's bank and immediate offset.
fn a_indexed_bank(context: &EmitterContext, bank: i32, offset: i32) -> Result<(i32, i32)> {
    if bank <= 24 {
        return Ok((bank, offset));
    }
    if bank != context.tc.accessor.query_ampere_stage_bank() {
        return Err(a_fail(
            context,
            format_args!("constant bank c[{bank}], which is not this stage's buffer bank"),
        ));
    }
    Ok((24, (bank - 24) * 0x100 + offset))
}

fn load_from_bank(
    context: &mut EmitterContext,
    x: AmpereOp,
    bank: i32,
    index: OperandId,
    offset: i32,
    uniform: bool,
) -> Result<()> {
    let slot = context.constant(bank);
    a_load_constant(context, x, slot, index, offset, uniform, None)
}

/// The banks a run-time bank of `LDC .IS` can be: c1, the instruction's and those the shader's other constant reads name; c0 not.
fn a_runtime_banks(context: &EmitterContext, bank: i32) -> Result<u32> {
    let mut banks = (1u32 << 1) | 1u32.wrapping_shl(bank as u32);

    for function in &context.program.functions {
        for block in &function.blocks {
            for op in &block.op_codes {
                let y = AmpereOp::new(op.lo, op.hi);
                if reads_constant_bank(y) && !y.bit(91) {
                    let (mapped, _) = a_map_c0(context, y.bits(54, 59), signed_offset(y))?;
                    banks |= 1u32.wrapping_shl(mapped as u32);
                }
            }
        }
    }

    Ok(banks & !1)
}

/// `ALoadConstant`; `slot` is a constant bank, or one chosen at run time among `banks`.
fn a_load_constant(
    context: &mut EmitterContext,
    x: AmpereOp,
    slot: OperandId,
    index: OperandId,
    offset: i32,
    uniform: bool,
    banks: Option<u32>,
) -> Result<()> {
    let size = x.bits(73, 76);
    if size > 5 {
        return Err(bad_size(context, size));
    }

    let addr = context.iadd(index, C(offset));
    let word_offset = context.shift_right_u32(addr, C(2));
    let rd = a_rd(x, uniform);
    let zero = if uniform {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };
    let count = if size == 5 { 2 } else { 1 };

    for k in 0..count {
        if rd + k >= zero {
            break;
        }
        let word = context.iadd(word_offset, C(k));
        let mut value = emit_load_constant(context, slot, word, banks)?;

        if size < 4 {
            let bit_offset = get_bit_offset(context, addr);
            value = extract_small_int(context, LsSize(size), bit_offset, value);
        }

        let dest = a_dest_reg(context, rd + k, uniform);
        context.copy_to(dest, value);
    }
    Ok(())
}
