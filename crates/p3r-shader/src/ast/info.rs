//! `InstructionInfo` and `OperandInfo`.

use crate::error::{Error, Result, fail};
use crate::types::{AggregateType as T, Instruction as I, OperandType};

/// The destination's and the sources' types of a masked instruction; `None` for one not in the C#'s table.
fn info(inst: I) -> Option<(T, &'static [T])> {
    const S: T = T::Scalar;
    const B: T = T::Bool;
    const S32: T = T::S32;
    const U32: T = T::U32;
    const F: T = T::FP32;
    const D: T = T::FP64;
    const V: T = T::Void;
    Some(match inst & I::Mask {
        I::AtomicAdd | I::AtomicAnd | I::AtomicOr | I::AtomicSwap | I::AtomicXor => {
            (U32, &[S32, S32, U32])
        }
        I::AtomicCompareAndSwap => (U32, &[S32, S32, U32, U32]),
        I::AtomicMaxS32 | I::AtomicMinS32 => (S32, &[S32, S32, S32]),
        I::AtomicMaxU32 | I::AtomicMinU32 => (U32, &[S32, S32, U32]),
        I::Absolute => (S, &[S]),
        I::Add => (S, &[S, S]),
        I::Ballot => (U32, &[B]),
        I::BitCount => (S32, &[S32]),
        I::BitfieldExtractS32 => (S32, &[S32, S32, S32]),
        I::BitfieldExtractU32 => (U32, &[U32, S32, S32]),
        I::BitfieldInsert => (S32, &[S32, S32, S32, S32]),
        I::BitfieldReverse => (S32, &[S32]),
        I::BitwiseAnd | I::BitwiseExclusiveOr | I::BitwiseOr => (S32, &[S32, S32]),
        I::BitwiseNot => (S32, &[S32]),
        I::BranchIfTrue | I::BranchIfFalse => (V, &[B]),
        I::Call => (S, &[]),
        I::Ceiling => (S, &[S, S]),
        I::Clamp => (S, &[S, S, S]),
        I::ClampU32 => (U32, &[U32, U32, U32]),
        I::CompareEqual
        | I::CompareGreater
        | I::CompareGreaterOrEqual
        | I::CompareLess
        | I::CompareLessOrEqual
        | I::CompareNotEqual => (B, &[S, S]),
        I::CompareGreaterOrEqualU32
        | I::CompareGreaterU32
        | I::CompareLessOrEqualU32
        | I::CompareLessU32 => (B, &[U32, U32]),
        I::ConditionalSelect => (S, &[B, S, S]),
        I::ConvertFP32ToFP64 => (D, &[F]),
        I::ConvertFP64ToFP32 => (F, &[D]),
        I::ConvertFP32ToS32 => (S32, &[F]),
        I::ConvertFP32ToU32 => (U32, &[F]),
        I::ConvertFP64ToS32 => (S32, &[D]),
        I::ConvertFP64ToU32 => (U32, &[D]),
        I::ConvertS32ToFP32 => (F, &[S32]),
        I::ConvertS32ToFP64 => (D, &[S32]),
        I::ConvertU32ToFP32 => (F, &[U32]),
        I::ConvertU32ToFP64 => (D, &[U32]),
        I::Cosine => (S, &[S]),
        I::Ddx | I::Ddy => (F, &[F]),
        I::Divide => (S, &[S, S]),
        I::ExponentB2 => (S, &[S]),
        I::FindLSB | I::FindMSBS32 => (S32, &[S32]),
        I::FindMSBU32 => (S32, &[U32]),
        I::Floor => (S, &[S]),
        I::FusedMultiplyAdd => (S, &[S, S, S]),
        I::ImageLoad => (F, &[]),
        I::ImageStore => (V, &[]),
        I::ImageAtomic => (S32, &[]),
        I::IsNan => (B, &[S]),
        I::Load | I::Lod => (F, &[]),
        I::LogarithmB2 => (S, &[S]),
        I::LogicalAnd | I::LogicalExclusiveOr | I::LogicalOr => (B, &[B, B]),
        I::LogicalNot => (B, &[B]),
        I::Maximum | I::Minimum | I::Modulo | I::Multiply => (S, &[S, S]),
        I::MaximumU32 | I::MinimumU32 => (U32, &[U32, U32]),
        I::MultiplyHighS32 => (S32, &[S32, S32]),
        I::MultiplyHighU32 => (U32, &[U32, U32]),
        I::Negate => (S, &[S]),
        I::PackDouble2x32 => (D, &[U32, U32]),
        I::PackHalf2x16 => (U32, &[F, F]),
        I::ReciprocalSquareRoot => (S, &[S]),
        I::Return => (V, &[U32]),
        I::Round => (S, &[S]),
        I::ShiftLeft | I::ShiftRightS32 => (S32, &[S32, S32]),
        I::ShiftRightU32 => (U32, &[U32, S32]),
        I::Shuffle | I::ShuffleDown | I::ShuffleUp | I::ShuffleXor => (F, &[F, U32]),
        I::Sine | I::SquareRoot => (S, &[S]),
        I::Store => (V, &[]),
        I::Subtract => (S, &[S, S]),
        I::SwizzleAdd => (F, &[F, F, S32]),
        I::TextureSample => (F, &[]),
        I::TextureQuerySamples => (S32, &[S32]),
        I::TextureQuerySize => (S32, &[S32, S32]),
        I::Truncate => (S, &[S]),
        I::UnpackDouble2x32 => (U32, &[D]),
        I::UnpackHalf2x16 => (F, &[U32]),
        I::VectorExtract => (S, &[T::Vector4, S32]),
        I::VoteAll | I::VoteAllEqual | I::VoteAny => (B, &[B]),
        _ => return None,
    })
}

fn final_type(kind: T, inst: I) -> Result<T> {
    if kind == T::Scalar {
        Ok(if inst.intersects(I::FP32) {
            T::FP32
        } else if inst.intersects(I::FP64) {
            T::FP64
        } else {
            T::S32
        })
    } else if kind == T::Void {
        fail!("Invalid operand for instruction {inst:?}.")
    } else {
        Ok(kind)
    }
}

fn entry(inst: I) -> Result<(T, &'static [T])> {
    // An instruction the C#'s table lacks has the default entry: type `Invalid` and no source array.
    info(inst).ok_or_else(|| Error(format!("no information about {inst:?}")))
}

pub fn get_dest_var_type(inst: I) -> Result<T> {
    let kind = info(inst).map_or(T::Invalid, |(dest, _)| dest);
    final_type(kind, inst)
}

pub fn get_src_var_type(inst: I, index: usize) -> Result<T> {
    // On the whole value, flags and all, as in the C#.
    if matches!(
        inst,
        I::ImageLoad | I::ImageStore | I::ImageAtomic | I::Lod | I::TextureSample
    ) {
        return Ok(T::FP32);
    }
    if matches!(inst, I::Call | I::Load | I::Store) || inst.is_atomic() {
        return Ok(T::S32);
    }
    let sources = entry(inst)?.1;
    let Some(&kind) = sources.get(index) else {
        fail!("{inst:?} has no source {index}");
    };
    final_type(kind, inst)
}

pub fn is_unary(inst: I) -> Result<bool> {
    Ok(match inst {
        I::Copy => true,
        I::TextureSample => false,
        _ => entry(inst)?.1.len() == 1,
    })
}

/// `OperandInfo.GetVarType(OperandType)`; a local's is its own (`Ast::var_type`).
pub fn get_var_type(kind: OperandType) -> Result<T> {
    match kind {
        OperandType::Argument | OperandType::Constant | OperandType::Undefined => Ok(T::S32),
        _ => fail!("Invalid operand type {}.", kind.name()),
    }
}
