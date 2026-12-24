//! The parts of `InstEmitMemory` the Ampere emitters call. `EmitLdg` and `EmitStg` are Maxwell's only.

use super::{sign_extend_to_32, zero_extend_to_32};
use crate::emit::context::{C, EmitterContext};
use crate::emit::enums::{AtomOp, AtomSize, LsSize, LsSize2};
use crate::error::Result;
use crate::ir::OperandId;
use crate::types::{
    Instruction, OperandType, Register, RegisterType, StorageKind, register_consts,
};

/// `banks`: the banks a run-time slot can be, when the caller knows them; else the accessor's bound banks.
pub fn emit_load_constant(
    context: &mut EmitterContext,
    slot: OperandId,
    offset: OperandId,
    banks: Option<u32>,
) -> Result<OperandId> {
    let vec_index = context.shift_right_u32(offset, C(2));
    let elem_index = context.bitwise_and(offset, C(3));

    if context.ir[slot].kind() == OperandType::Constant {
        let bank = context.ir[slot].value();
        let binding = context.resources.get_constant_buffer_binding(bank)?;
        return Ok(context.load_binding3(
            StorageKind::ConstantBuffer,
            binding,
            C(0),
            vec_index,
            elem_index,
        ));
    }
    let mut value = context.constant(0);
    let mut use_mask = banks.unwrap_or_else(|| context.tc.accessor.query_constant_buffer_use());
    while use_mask != 0 {
        let index = use_mask.trailing_zeros() as i32;
        let binding = context.resources.get_constant_buffer_binding(index)?;
        let is_current = context.icompare_equal(slot, C(index));
        let current = context.load_binding3(
            StorageKind::ConstantBuffer,
            binding,
            C(0),
            vec_index,
            elem_index,
        );
        value = context.conditional_select(is_current, current, value);
        use_mask &= !(1u32 << index);
    }
    Ok(value)
}

/// A float atomic add as a compare-and-swap loop; the value before the add.
fn emit_atomic_add_f32(
    context: &mut EmitterContext,
    storage_kind: StorageKind,
    e0: OperandId,
    e1: OperandId,
    value: OperandId,
) -> OperandId {
    let retry = context.label();
    context.mark_label(retry);
    let expected = context.load(storage_kind, e0, e1);
    let sum = context.fp_add(expected, value, Instruction::FP32);
    let found = context.atomic_compare_and_swap(storage_kind, e0, e1, expected, sum);
    let failed = context.icompare_not_equal(found, expected);
    context.branch_if_true(retry, failed);
    found
}

#[allow(clippy::too_many_arguments)]
pub fn emit_atomic_op(
    context: &mut EmitterContext,
    storage_kind: StorageKind,
    op: AtomOp,
    kind: AtomSize,
    e0: OperandId,
    e1: OperandId,
    value: OperandId,
) -> OperandId {
    let res = context.constant(0);
    let integer = matches!(kind, AtomSize::S32 | AtomSize::U32);
    let result = match op {
        AtomOp::Add if integer => Some(context.atomic_add(storage_kind, e0, e1, value)),
        AtomOp::Add if kind == AtomSize::F32FtzRn => {
            Some(emit_atomic_add_f32(context, storage_kind, e0, e1, value))
        }
        AtomOp::Min if kind == AtomSize::S32 => {
            Some(context.atomic_min_s32(storage_kind, e0, e1, value))
        }
        AtomOp::Min if kind == AtomSize::U32 => {
            Some(context.atomic_min_u32(storage_kind, e0, e1, value))
        }
        AtomOp::Max if kind == AtomSize::S32 => {
            Some(context.atomic_max_s32(storage_kind, e0, e1, value))
        }
        AtomOp::Max if kind == AtomSize::U32 => {
            Some(context.atomic_max_u32(storage_kind, e0, e1, value))
        }
        AtomOp::And if integer => Some(context.atomic_and(storage_kind, e0, e1, value)),
        AtomOp::Or if integer => Some(context.atomic_or(storage_kind, e0, e1, value)),
        AtomOp::Xor if integer => Some(context.atomic_xor(storage_kind, e0, e1, value)),
        AtomOp::Exch if integer => Some(context.atomic_swap(storage_kind, e0, e1, value)),
        AtomOp::Add
        | AtomOp::Min
        | AtomOp::Max
        | AtomOp::And
        | AtomOp::Or
        | AtomOp::Xor
        | AtomOp::Exch => {
            context
                .tc
                .accessor
                .log(&format!("Invalid reduction type: {kind}."));
            None
        }
        _ => {
            context
                .tc
                .accessor
                .log(&format!("Invalid atomic operation: {op}."));
            None
        }
    };
    result.unwrap_or(res)
}

fn memory_id(context: &EmitterContext, storage_kind: StorageKind) -> i32 {
    if storage_kind == StorageKind::LocalMemory {
        context.resources.local_memory_id()
    } else {
        context.resources.shared_memory_id()
    }
}

fn word_count(size: LsSize2) -> i32 {
    match size {
        LsSize2::B64 => 2,
        LsSize2::B128 => 4,
        _ => 1,
    }
}

pub fn emit_load(
    context: &mut EmitterContext,
    storage_kind: StorageKind,
    size: LsSize2,
    src_a: OperandId,
    rd: i32,
    offset: i32,
) {
    if size > LsSize2::B128 {
        context
            .tc
            .accessor
            .log(&format!("Invalid load size: {size}."));
        return;
    }
    let id = memory_id(context, storage_kind);
    let is_small_int = size < LsSize2::B32;
    let base_offset = context.copy(src_a);

    for index in 0..word_count(size) {
        let dest = Register::new(rd + index, RegisterType::Gpr);
        if dest.is_rz() {
            break;
        }
        let byte_offset = context.iadd(base_offset, C(offset.wrapping_add(index * 4)));
        let word_offset = context.shift_right_u32(byte_offset, C(2));
        let bit_offset = get_bit_offset(context, byte_offset);
        let mut value = context.load_binding1(storage_kind, id, word_offset);
        if is_small_int {
            value = extract_small_int(context, LsSize(size.0), bit_offset, value);
        }
        context.copy_to(dest, value);
    }
}

pub fn emit_store(
    context: &mut EmitterContext,
    storage_kind: StorageKind,
    size: LsSize2,
    src_a: OperandId,
    rd: i32,
    offset: i32,
) {
    if size > LsSize2::B128 {
        context
            .tc
            .accessor
            .log(&format!("Invalid store size: {size}."));
        return;
    }
    let id = memory_id(context, storage_kind);
    let is_small_int = size < LsSize2::B32;
    let base_offset = context.copy(src_a);

    for index in 0..word_count(size) {
        let is_rz = rd + index >= register_consts::REGISTER_ZERO_INDEX;
        let mut value = context.register(if is_rz { rd } else { rd + index }, RegisterType::Gpr);
        let byte_offset = context.iadd(base_offset, C(offset.wrapping_add(index * 4)));
        let word_offset = context.shift_right_u32(byte_offset, C(2));
        let bit_offset = get_bit_offset(context, byte_offset);

        if is_small_int && storage_kind == StorageKind::LocalMemory {
            let word = context.load_binding1(storage_kind, id, word_offset);
            value = insert_small_int(context, LsSize(size.0), bit_offset, word, value);
        }
        if storage_kind == StorageKind::LocalMemory {
            context.store_binding1(storage_kind, id, word_offset, value);
        } else if storage_kind == StorageKind::SharedMemory {
            match size {
                LsSize2::U8 | LsSize2::S8 => {
                    context.store_binding1(StorageKind::SharedMemory8, id, byte_offset, value)
                }
                LsSize2::U16 | LsSize2::S16 => {
                    context.store_binding1(StorageKind::SharedMemory16, id, byte_offset, value)
                }
                _ => context.store_binding1(storage_kind, id, word_offset, value),
            }
        }
    }
}

pub fn get_storage_kind(size: LsSize) -> StorageKind {
    match size {
        LsSize::U8 => StorageKind::GlobalMemoryU8,
        LsSize::S8 => StorageKind::GlobalMemoryS8,
        LsSize::U16 => StorageKind::GlobalMemoryU16,
        LsSize::S16 => StorageKind::GlobalMemoryS16,
        _ => StorageKind::GlobalMemory,
    }
}

pub fn get_vector_count(size: LsSize) -> i32 {
    match size {
        LsSize::B64 => 2,
        LsSize::B128 | LsSize::UB128 => 4,
        _ => 1,
    }
}

/// The bit offset of a byte address in its word.
pub fn get_bit_offset(context: &mut EmitterContext, base_offset: OperandId) -> OperandId {
    let byte = context.bitwise_and(base_offset, C(3));
    context.shift_left(byte, C(3))
}

pub fn extract_small_int(
    context: &mut EmitterContext,
    size: LsSize,
    bit_offset: OperandId,
    value: OperandId,
) -> OperandId {
    let value = context.shift_right_u32(value, bit_offset);
    match size {
        LsSize::U8 => zero_extend_to_32(context, value, 8),
        LsSize::U16 => zero_extend_to_32(context, value, 16),
        LsSize::S8 => sign_extend_to_32(context, value, 8),
        LsSize::S16 => sign_extend_to_32(context, value, 16),
        _ => value,
    }
}

fn insert_small_int(
    context: &mut EmitterContext,
    size: LsSize,
    bit_offset: OperandId,
    word: OperandId,
    value: OperandId,
) -> OperandId {
    let (mask, bits) = match size {
        LsSize::U8 | LsSize::S8 => (0xff, 8),
        LsSize::U16 | LsSize::S16 => (0xffff, 16),
        _ => return value,
    };
    let value = context.bitwise_and(value, C(mask));
    context.bitfield_insert(word, value, bit_offset, C(bits))
}
