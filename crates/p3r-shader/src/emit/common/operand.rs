//! The operand helpers of `InstEmitAmpere.cs`, and the small ones other Ampere files share: `AGpr`, `AShuffle` (InstEmitAmpereTensor)
//! and `EmitBallot` (InstEmitWarp). The C#'s `AMapC0`, `ACbufOperand`, ... are `a_map_c0`, `a_cbuf_operand`, ...

use crate::decode::AmpereOp;
use crate::emit::context::{C, EmitterContext};
use crate::error::{Error, Result, fail};
use crate::ir::OperandId;
use crate::types::{
    Instruction, IoVariable, RegisterType, StorageKind, ir_consts, register_consts,
};

/// `new AmpereOp(context.CurrOp)`.
pub fn a_op(context: &EmitterContext) -> AmpereOp {
    context.curr_op.ampere()
}

/// `AFail`'s exception.
pub fn a_fail(context: &EmitterContext, what: impl std::fmt::Display) -> Error {
    let x = a_op(context);
    Error(format!(
        "Ampere {:03x} at 0x{:x}: {what} ({:016x}{:016x})",
        x.opcode(),
        context.curr_op.address,
        x.hi,
        x.lo
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AKind {
    Reg,
    UReg,
    Imm,
    Cbuf,
    /// `cx[URb][offset]`: `bank` holds URb.
    BindlessCbuf,
}

#[derive(Clone, Copy, Debug)]
pub struct ASrc {
    pub kind: AKind,
    /// Register number, immediate, or constant buffer byte offset.
    pub value: i32,
    pub bank: i32,
    pub neg: bool,
    pub abs: bool,
}

impl ASrc {
    pub fn new(kind: AKind, value: i32) -> Self {
        Self {
            kind,
            value,
            bank: 0,
            neg: false,
            abs: false,
        }
    }
}

/// `AAluSrcs`; the C#'s defaults are `uniform: false, neg: true, abs: true`.
pub fn a_alu_srcs(
    context: &EmitterContext,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> Result<(ASrc, ASrc, ASrc)> {
    let rk = if uniform { AKind::UReg } else { AKind::Reg };
    let rbits = if uniform { 6 } else { 8 };
    let reg = |lo: u32, neg_bit: u32, abs_bit: u32| ASrc {
        kind: rk,
        value: x.bits(lo, lo + rbits),
        bank: 0,
        neg: neg && x.bit(neg_bit),
        abs: abs && x.bit(abs_bit),
    };
    let a = reg(24, 72, 73);
    let c64 = reg(64, 75, 74);

    let slot1 = |kind: AKind| -> Result<ASrc> {
        Ok(match kind {
            AKind::Reg => reg(32, 63, 62),
            AKind::Imm => ASrc::new(AKind::Imm, x.imm32() as i32),
            AKind::Cbuf => a_cbuf_operand(context, x, neg && x.bit(63), abs && x.bit(62))?,
            _ => ASrc {
                kind: AKind::UReg,
                value: x.bits(32, 38),
                bank: 0,
                neg: neg && x.bit(63),
                abs: abs && x.bit(62),
            },
        })
    };

    let form = x.form();
    if uniform {
        return Ok(match form {
            1 => (a, slot1(AKind::Reg)?, c64),
            2 => (a, c64, slot1(AKind::Imm)?),
            4 => (a, slot1(AKind::Imm)?, c64),
            _ => return Err(a_fail(context, format_args!("uniform ALU form {form}"))),
        });
    }
    Ok(match form {
        1 => (a, slot1(AKind::Reg)?, c64),
        2 => (a, c64, slot1(AKind::Imm)?),
        3 => (a, c64, slot1(AKind::Cbuf)?),
        4 => (a, slot1(AKind::Imm)?, c64),
        5 => (a, slot1(AKind::Cbuf)?, c64),
        6 => (a, slot1(AKind::UReg)?, c64),
        7 => (a, c64, slot1(AKind::UReg)?),
        _ => return Err(a_fail(context, format_args!("ALU form {form}"))),
    })
}

/// The second source of a two-source ALU operation: B in forms 1, 4, 5, 6; C in forms 2, 3, 7.
pub fn a_second(
    context: &EmitterContext,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> Result<(ASrc, ASrc)> {
    let (a, b, c) = a_alu_srcs(context, x, uniform, neg, abs)?;
    Ok((
        a,
        if matches!(x.form(), 1 | 4 | 5 | 6) {
            b
        } else {
            c
        },
    ))
}

/// The only source of a one-source operation: the B slot.
pub fn a_one(
    context: &EmitterContext,
    x: AmpereOp,
    uniform: bool,
    neg: bool,
    abs: bool,
) -> Result<ASrc> {
    Ok(a_alu_srcs(context, x, uniform, neg, abs)?.1)
}

pub fn a_cbuf_operand(context: &EmitterContext, x: AmpereOp, neg: bool, abs: bool) -> Result<ASrc> {
    let offset = x.bits(38, 54);
    if x.bit(91) {
        return Ok(ASrc {
            kind: AKind::BindlessCbuf,
            value: offset,
            bank: x.bits(32, 38),
            neg,
            abs,
        });
    }
    let (bank, offset) = a_map_c0(context, x.bits(54, 59), offset)?;
    Ok(ASrc {
        kind: AKind::Cbuf,
        value: offset,
        bank,
        neg,
        abs,
    })
}

/// `AMapC0`: where a compute shader's driver constants, or a stage's buffer bank, lie for the host. (bank, byte offset).
pub fn a_map_c0(context: &EmitterContext, bank: i32, offset: i32) -> Result<(i32, i32)> {
    if bank > 24 {
        if !(0..0x100).contains(&offset) {
            return Err(a_fail(
                context,
                format_args!(
                    "stage buffer bank c[{bank}] read at 0x{offset:x}, past its push block"
                ),
            ));
        }
        return Ok((24, a_stage_block(context, bank)? * 0x100 + offset));
    }

    let layout = if bank == 0 {
        context.tc.accessor.query_ampere_compute_c0_layout()
    } else {
        None
    };
    let Some(layout) = layout else {
        return Ok((bank, offset));
    };
    let [
        ubos,
        ssbos,
        textures,
        size,
        push_words,
        separate_textures,
        separate_samplers,
    ] = layout;
    let push = (push_words + 0xf) & !0xf;
    // The job's layout has seven words, so the C#'s push block 1 (an eighth) is empty.
    let pushed = 0;
    let pb = 0x10 + push;
    let ub = pb + pushed;
    let sb = ub + 0x10 * ubos;
    let hb = sb + 0x10 * ssbos;
    let sep_textures = hb + 8 * textures;
    let sep_samplers = sep_textures + 8 * separate_textures;
    let ib = sep_samplers + 8 * separate_samplers;

    Ok(if offset >= 0x10 && offset < pb {
        (24, offset - 0x10)
    } else if offset >= ub && offset < sb {
        // The host's table holds 16 uniform slots; past them lies the storage buffer table.
        if offset - ub >= 0x100 {
            let slot = (offset - ub) >> 4;
            return Err(a_fail(
                context,
                format_args!("compute uniform slot {slot}, past the host's 16"),
            ));
        }
        (0, 0x210 + (offset - ub))
    } else if offset >= pb && offset < ub {
        (24, 0x100 + (offset - pb))
    } else if offset >= sb && offset < hb {
        (0, 0x310 + (offset - sb))
    } else if offset >= hb && offset < sep_textures {
        (2, 0x20 + (offset - hb))
    } else if offset >= sep_textures && offset < sep_samplers {
        (2, 0x168 + (offset - sep_textures))
    } else if offset >= sep_samplers && offset < ib {
        (2, 0x568 + (offset - sep_samplers))
    } else if offset >= ib && offset < size {
        (2, 0x120 + (offset - ib))
    } else {
        (bank, offset)
    })
}

fn a_stage_block(context: &EmitterContext, bank: i32) -> Result<i32> {
    if bank != context.tc.accessor.query_ampere_stage_bank() {
        return Err(a_fail(
            context,
            format_args!("constant bank c[{bank}], which is not this stage's buffer bank"),
        ));
    }
    Ok(bank - 24)
}

/// The operand's 32-bit value, modifiers not applied.
pub fn a_get(context: &mut EmitterContext, s: ASrc) -> Result<OperandId> {
    Ok(match s.kind {
        AKind::Reg => context.register(s.value, RegisterType::Gpr),
        AKind::UReg => context.register(s.value, RegisterType::Uniform),
        AKind::Imm => context.constant(s.value),
        AKind::BindlessCbuf => {
            let zero = context.constant(0);
            a_bindless_constant(context, s.bank, zero, s.value)
        }
        AKind::Cbuf => {
            if s.value & 3 != 0 {
                return Err(a_fail(context, "unaligned constant buffer operand"));
            }
            context.cbuf(s.bank, s.value >> 2)
        }
    })
}

/// The upper word of a 64-bit operand pair.
pub fn a_get_high(context: &mut EmitterContext, s: ASrc) -> OperandId {
    match s.kind {
        AKind::Reg if s.value == register_consts::REGISTER_ZERO_INDEX => context.constant(0),
        AKind::Reg => context.register(s.value + 1, RegisterType::Gpr),
        AKind::UReg if s.value == register_consts::UNIFORM_ZERO_INDEX => context.constant(0),
        AKind::UReg => context.register(s.value + 1, RegisterType::Uniform),
        AKind::Imm => context.constant(if s.value < 0 { -1 } else { 0 }),
        AKind::BindlessCbuf => {
            let zero = context.constant(0);
            a_bindless_constant(context, s.bank, zero, s.value + 4)
        }
        AKind::Cbuf => context.cbuf(s.bank, (s.value >> 2) + 1),
    }
}

/// A bindless constant buffer read, `cx[URb][index + offset]`: URb and URb + 1 hold the buffer's handle (bits 0..44 the address >> 4).
pub fn a_bindless_constant(
    context: &mut EmitterContext,
    ur: i32,
    index: OperandId,
    offset: i32,
) -> OperandId {
    if ur == register_consts::UNIFORM_ZERO_INDEX {
        return context.constant(0);
    }
    let lo = context.register(ur, RegisterType::Uniform);
    let hi = context.register(ur + 1, RegisterType::Uniform);

    // The address, 49 bits: (handle & (2^45 - 1)) << 4.
    let base_lo = context.shift_left(lo, C(4));
    let shifted_hi = context.shift_left(hi, C(4));
    let carried = context.shift_right_u32(lo, C(28));
    let merged = context.bitwise_or(shifted_hi, carried);
    let base_hi = context.bitwise_and(merged, C(0x1ffff));

    let add = context.iadd(index, C(offset));
    let sum = context.iadd(base_lo, add);
    let below = context.icompare_less_unsigned(sum, base_lo);
    let carry = context.conditional_select(below, C(1), C(0));

    let high = context.iadd(base_hi, carry);
    context.load(StorageKind::GlobalMemory, sum, high)
}

/// `AFloat`; the C#'s default type is FP32.
pub fn a_float(context: &mut EmitterContext, s: ASrc, fp_type: Instruction) -> Result<OperandId> {
    let value = a_get(context, s)?;
    Ok(context.fp_abs_neg(value, s.abs, s.neg, fp_type))
}

pub fn a_int(context: &mut EmitterContext, s: ASrc) -> Result<OperandId> {
    if s.abs {
        return Err(a_fail(context, "integer absolute value modifier"));
    }
    let v = a_get(context, s)?;
    Ok(context.inegate_if(v, s.neg))
}

pub fn a_dest_reg(context: &mut EmitterContext, rd: i32, uniform: bool) -> OperandId {
    let kind = if uniform {
        RegisterType::Uniform
    } else {
        RegisterType::Gpr
    };
    context.register(rd, kind)
}

/// The destination register field: 16..24, or 16..22 on the uniform datapath.
pub fn a_rd(x: AmpereOp, uniform: bool) -> i32 {
    if uniform { x.bits(16, 22) } else { x.rd() }
}

pub fn a_set(context: &mut EmitterContext, x: AmpereOp, value: OperandId, uniform: bool) {
    let dest = a_dest_reg(context, a_rd(x, uniform), uniform);
    context.copy_to(dest, value);
}

pub fn a_pred_reg(context: &mut EmitterContext, index: i32, uniform: bool) -> OperandId {
    let kind = if uniform {
        RegisterType::UniformPredicate
    } else {
        RegisterType::Predicate
    };
    context.register(index, kind)
}

/// A predicate source: 3 bits at `lo`, the not bit at `not_bit`.
pub fn a_pred(
    context: &mut EmitterContext,
    x: AmpereOp,
    lo: u32,
    not_bit: u32,
    uniform: bool,
) -> OperandId {
    let p = a_pred_reg(context, x.bits(lo, lo + 3), uniform);
    context.bitwise_not_if(p, x.bit(not_bit))
}

pub fn a_set_pred(context: &mut EmitterContext, index: i32, value: OperandId, uniform: bool) {
    if index != register_consts::PREDICATE_TRUE_INDEX {
        let dest = a_pred_reg(context, index, uniform);
        context.copy_to(dest, value);
    }
}

pub fn a_gpr(context: &mut EmitterContext, r: i32) -> OperandId {
    if r >= register_consts::REGISTER_ZERO_INDEX {
        context.constant(0)
    } else {
        context.register(r, RegisterType::Gpr)
    }
}

/// A value of lane `index` (0..31) of this lane's own warp.
pub fn a_shuffle(
    context: &mut EmitterContext,
    value: OperandId,
    mut index: OperandId,
) -> OperandId {
    if context.tc.accessor.query_host_subgroup_size() > 32 {
        let lane = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None, &[]);
        let segment = context.bitwise_and(lane, C(!31));
        index = context.bitwise_or(segment, index);
    }
    context.shuffle(value, index)
}

/// `InstEmitWarp.EmitBallot`.
pub fn emit_ballot(context: &mut EmitterContext, pred: OperandId) -> Result<OperandId> {
    let subgroup_size = context.tc.accessor.query_host_subgroup_size();
    if subgroup_size <= 32 {
        return Ok(context.ballot(pred, 0));
    }
    if !(subgroup_size == 64 || subgroup_size == 128) {
        fail!("unsupported host subgroup size {subgroup_size}");
    }
    let lane_id = context.load_io(StorageKind::Input, IoVariable::SubgroupLaneId, None, &[]);
    if subgroup_size == 64 {
        let low = context.ballot(pred, 0);
        let high = context.ballot(pred, 1);
        let upper = context.bitwise_and(lane_id, C(32));
        return Ok(context.conditional_select(upper, high, low));
    }
    let element = context.shift_right_u32(lane_id, C(5));
    let mut res = context.ballot(pred, 0);
    for i in 1..4 {
        let equal = context.icompare_equal(element, C(i));
        let ballot = context.ballot(pred, i);
        res = context.conditional_select(equal, ballot, res);
    }
    Ok(res)
}

/// `Const(IrConsts.True)`.
pub const A_TRUE: C = C(ir_consts::TRUE);
