//! The emitters that need no row of their own: `ANop`, `ARedux` (InstEmitAmpereTensor), `AStageMemory` (InstEmitAmpereMesh) with the
//! `AIsberd` it falls back to outside task and mesh programs.

use super::{A_TRUE, a_fail, a_gpr, a_op, a_shuffle, emit_ballot};
use crate::emit::context::{C, EmitterContext};
use crate::emit::unsupported;
use crate::error::{Result, fail};
use crate::types::{Instruction, RegisterType, TranslationFlags, register_consts};

const A_STAGE_LOAD: u16 = 0x923;

pub fn a_nop(_context: &mut EmitterContext) -> Result<()> {
    Ok(())
}

pub fn a_redux(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let op = x.bits(78, 81);
    let signed = x.bit(73);

    if op > 5 {
        return Err(a_fail(context, format_args!("REDUX operation {op}")));
    }

    let src = a_gpr(context, x.ra());
    let pred = context.arg(A_TRUE);
    let active = emit_ballot(context, pred)?;
    let mut acc = None;

    for lane in 0..32 {
        let index = context.constant(lane);
        let v = a_shuffle(context, src, index);
        let combined = match acc {
            None => v,
            Some(acc) => {
                let inst = match op {
                    0 => Instruction::BitwiseAnd,
                    1 => Instruction::BitwiseOr,
                    2 => Instruction::BitwiseExclusiveOr,
                    3 => Instruction::Add,
                    4 if signed => Instruction::Minimum,
                    4 => Instruction::MinimumU32,
                    _ if signed => Instruction::Maximum,
                    _ => Instruction::MaximumU32,
                };
                context.value(inst, &[acc, v])
            }
        };
        let shifted = context.shift_right_u32(active, C(lane));
        let bit = context.bitwise_and(shifted, C(1));
        let on = context.icompare_not_equal(bit, C(0));

        // The first active lane starts the reduction; lanes that are not active leave it as it is.
        acc = Some(match acc {
            None => {
                let identity = match op {
                    0 => -1,
                    4 if signed => i32::MAX,
                    4 => -1,
                    5 if signed => i32::MIN,
                    _ => 0,
                };
                context.conditional_select(on, v, C(identity))
            }
            Some(acc) => context.conditional_select(on, combined, acc),
        });
    }

    if let Some(acc) = acc
        && x.rd() != register_consts::UNIFORM_ZERO_INDEX
    {
        let dest = context.register(x.rd(), RegisterType::Uniform);
        context.copy_to(dest, acc);
    }
    Ok(())
}

/// 0x923 is ISBERD in the geometry and tessellation stages. The stage memories of task and mesh programs are not ported: the game has
/// none.
pub fn a_stage_memory(context: &mut EmitterContext) -> Result<()> {
    if context
        .tc
        .flags
        .intersects(TranslationFlags::TaskShader | TranslationFlags::MeshShader)
    {
        return unsupported("AStageMemory in a task or mesh program");
    }
    if a_op(context).opcode() != A_STAGE_LOAD {
        fail!(
            "{}",
            a_fail(
                context,
                "stage memory store outside a task / mesh program (job stage ts / ms)"
            )
        );
    }
    a_isberd(context)
}

pub fn a_isberd(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    if context.tc.accessor.query_ampere_stage_memory().is_some() {
        return unsupported("AIsberd with stage memory");
    }
    if x.rd() < register_consts::REGISTER_ZERO_INDEX {
        let dest = context.register(x.rd(), RegisterType::Gpr);
        let value = a_gpr(context, x.ra());
        context.copy_to(dest, value);
    }
    Ok(())
}
