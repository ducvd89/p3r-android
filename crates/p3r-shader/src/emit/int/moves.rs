//! Moves and selects, system values (`EmitSReg` of InstEmitMove.cs), covered pixels, votes and shuffles.

use super::a_uniform;
use crate::emit::common::*;
use crate::emit::context::{C, EmitterContext};
use crate::error::Result;
use crate::ir::OperandId;
use crate::types::{
    Instruction, IoVariable, RegisterType, ShaderStage, StorageKind, ir_consts, register_consts,
};

pub fn a_mov(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let src = a_one(context, x, false, false, false)?;
    let value = a_get(context, src)?;
    a_set(context, x, value, false);
    Ok(())
}

pub fn a_umov(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let src = if x.form() == 4 {
        context.constant(x.imm32() as i32)
    } else {
        context.register(x.bits(32, 38), RegisterType::Uniform)
    };
    a_set(context, x, src, true);
    Ok(())
}

pub fn a_r2ur(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let src = context.register(x.ra(), RegisterType::Gpr);
    a_set(context, x, src, true);
    Ok(())
}

pub fn a_sel(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let u = a_uniform(context);
    let (a, b) = a_second(context, x, u, false, false)?;

    let p = a_pred(context, x, 87, 90, u);
    let a = a_get(context, a)?;
    let b = a_get(context, b)?;
    let res = context.conditional_select(p, a, b);
    a_set(context, x, res, u);
    Ok(())
}

pub fn a_cs2r(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let sr = x.bits(72, 80);
    let count = if x.bit(80) { 2 } else { 1 };

    for k in 0..count {
        if x.rd() + k >= register_consts::REGISTER_ZERO_INDEX {
            break;
        }
        let dest = context.register(x.rd() + k, RegisterType::Gpr);
        let value = if sr == 255 {
            context.constant(0)
        } else {
            emit_sreg(context, sr + k)
        };
        context.copy_to(dest, value);
    }
    Ok(())
}

pub fn a_s2r(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let value = emit_sreg(context, x.bits(72, 80));
    let u = a_uniform(context);
    a_set(context, x, value, u);
    Ok(())
}

fn load(context: &mut EmitterContext, io_variable: IoVariable) -> OperandId {
    context.load_io(StorageKind::Input, io_variable, None, &[])
}

fn load_element(context: &mut EmitterContext, io_variable: IoVariable, element: i32) -> OperandId {
    let element = context.constant(element);
    context.load_io(StorageKind::Input, io_variable, None, &[element])
}

/// The `SReg` numbers: `EmitSReg`.
fn emit_sreg(context: &mut EmitterContext, sreg: i32) -> OperandId {
    let stage = context.tc.stage();
    match sreg {
        // LaneId
        0 => emit_load_subgroup_lane_id(context),
        // InvocationId
        17 => load(context, IoVariable::InvocationId),
        // YDirection
        18 => context.const_f(1.0),
        // VariableRate: a fragment of 1 x 1 pixels.
        132 => context.constant(0x0001_0100),
        // DirectCbeWriteAddressLow, High
        21 | 22 => {
            if !context.uses_direct_cbe() {
                context.constant(0)
            } else if sreg == 21 {
                load(context, IoVariable::DirectCbeAddressLow)
            } else {
                load(context, IoVariable::DirectCbeAddressHigh)
            }
        }
        // ThreadKill
        19 => {
            if stage == ShaderStage::Fragment {
                load(context, IoVariable::ThreadKill)
            } else {
                context.constant(0)
            }
        }
        // InvocationInfo
        29 => match stage {
            ShaderStage::Compute | ShaderStage::Fragment => context.constant(0),
            ShaderStage::TessellationControl | ShaderStage::TessellationEvaluation => {
                let vertices = load(context, IoVariable::PatchVertices);
                context.shift_left(vertices, C(16))
            }
            _ => {
                let count = context.tc.definitions.input_topology().input_vertex_count();
                context.constant(count << 16)
            }
        },
        // TId
        32 => {
            let x = load_element(context, IoVariable::ThreadId, 0);
            let y = load_element(context, IoVariable::ThreadId, 1);
            let z = load_element(context, IoVariable::ThreadId, 2);
            let y = context.shift_left(y, C(16));
            let z = context.shift_left(z, C(26));
            let upper = context.bitwise_or(y, z);
            context.bitwise_or(x, upper)
        }
        // TIdX, Y, Z
        33..=35 => load_element(context, IoVariable::ThreadId, sreg - 33),
        // CtaIdX, Y, Z
        37..=39 => load_element(context, IoVariable::CtaId, sreg - 37),
        56 => emit_load_subgroup_mask(context, IoVariable::SubgroupEqMask),
        57 => emit_load_subgroup_mask(context, IoVariable::SubgroupLtMask),
        58 => emit_load_subgroup_mask(context, IoVariable::SubgroupLeMask),
        59 => emit_load_subgroup_mask(context, IoVariable::SubgroupGtMask),
        60 => emit_load_subgroup_mask(context, IoVariable::SubgroupGeMask),
        _ => context.constant(0),
    }
}

fn emit_load_subgroup_lane_id(context: &mut EmitterContext) -> OperandId {
    if context.tc.accessor.query_host_subgroup_size() <= 32 {
        return load(context, IoVariable::SubgroupLaneId);
    }
    let lane = load(context, IoVariable::SubgroupLaneId);
    context.bitwise_and(lane, C(0x1f))
}

fn emit_load_subgroup_mask(context: &mut EmitterContext, io_variable: IoVariable) -> OperandId {
    let subgroup_size = context.tc.accessor.query_host_subgroup_size();

    if subgroup_size <= 32 {
        load_element(context, io_variable, 0)
    } else if subgroup_size == 64 {
        let lane = load(context, IoVariable::SubgroupLaneId);
        let low = load_element(context, io_variable, 0);
        let high = load_element(context, io_variable, 1);
        let upper = context.bitwise_and(lane, C(32));
        context.conditional_select(upper, high, low)
    } else {
        let lane = load(context, IoVariable::SubgroupLaneId);
        let element = context.shift_right_u32(lane, C(5));
        let mut res = load_element(context, io_variable, 0);
        for i in 1..4 {
            let equal = context.icompare_equal(element, C(i));
            let mask = load_element(context, io_variable, i);
            res = context.conditional_select(equal, mask, res);
        }
        res
    }
}

/// 0x925: 1 for a covered pixel, 0 for a helper invocation; form 3 is the sample's index.
pub fn a_pixel_covered(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let form = x.bits(78, 81);

    if (form != 1 && form != 3)
        || x.bits(81, 84) != 7
        || x.bits(24, 32) != 0
        || x.bits(32, 48) != 0
        || context.tc.stage() != ShaderStage::Fragment
    {
        return Err(a_fail(
            context,
            format_args!(
                "0x925 form {form} outside a covered pixel's or sample index read in a pixel shader"
            ),
        ));
    }

    if form == 3 {
        let sample = load(context, IoVariable::SampleId);
        a_set(context, x, sample, false);
        return Ok(());
    }

    let helper = load(context, IoVariable::HelperInvocation);
    let res = context.conditional_select(helper, C(0), C(1));
    a_set(context, x, res, false);
    Ok(())
}

/// `InstEmitWarp.EmitVote`: `None` for a mode that is not one.
fn emit_vote(
    context: &mut EmitterContext,
    mode: i32,
    pred: OperandId,
) -> Result<Option<OperandId>> {
    if context.tc.accessor.query_host_subgroup_size() <= 32 {
        return Ok(match mode {
            0 => Some(context.vote_all(pred)),
            1 => Some(context.vote_any(pred)),
            2 => Some(context.vote_all_equal(pred)),
            _ => None,
        });
    }

    // With more than 32 lanes: votes from ballot masks.
    let ballot = emit_ballot(context, pred)?;
    let all_true = |context: &mut EmitterContext| -> Result<OperandId> {
        let pred = context.constant(ir_consts::TRUE);
        let every = emit_ballot(context, pred)?;
        Ok(context.icompare_equal(ballot, every))
    };

    Ok(match mode {
        0 => Some(all_true(context)?),
        1 => Some(context.icompare_not_equal(ballot, C(0))),
        2 => {
            let all = all_true(context)?;
            let none = context.icompare_equal(ballot, C(0));
            Some(context.bitwise_or(all, none))
        }
        _ => None,
    })
}

pub fn a_vote(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let to_uniform = x.opcode() == 0x886;
    let pred = a_pred(context, x, 87, 90, false);

    if let Some(vote) = emit_vote(context, x.bits(72, 74), pred)? {
        a_set_pred(context, x.bits(81, 84), vote, to_uniform);
    }

    let rd = a_rd(x, to_uniform);
    let zero = if to_uniform {
        register_consts::UNIFORM_ZERO_INDEX
    } else {
        register_consts::REGISTER_ZERO_INDEX
    };

    if rd != zero {
        let dest = a_dest_reg(context, rd, to_uniform);
        let ballot = emit_ballot(context, pred)?;
        context.copy_to(dest, ballot);
    }
    Ok(())
}

pub fn a_shfl(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let lane_imm = matches!(x.opcode(), 0x989 | 0xf89);
    let c_imm = matches!(x.opcode(), 0x589 | 0xf89);

    let src_a = context.register(x.ra(), RegisterType::Gpr);
    let lane = if lane_imm {
        context.constant(x.bits(53, 58))
    } else {
        context.register(x.rb(), RegisterType::Gpr)
    };
    let c = if c_imm {
        context.constant(x.bits(40, 53))
    } else {
        context.register(x.rc(), RegisterType::Gpr)
    };

    let inst = match x.bits(58, 60) {
        0 => Instruction::Shuffle,
        1 => Instruction::ShuffleUp,
        2 => Instruction::ShuffleDown,
        _ => Instruction::ShuffleXor,
    };
    let res = context.local();
    let valid = context.local();
    let op = context
        .ir
        .new_op_multi(inst, 0, &[Some(res), Some(valid)], &[src_a, lane, c]);
    context.add_op(op);

    a_set(context, x, res, false);
    a_set_pred(context, x.bits(81, 84), valid, false);
    Ok(())
}
