//! `TryGenerateStorageOp` and the compare-and-swap loop: one access to a traced storage buffer, inside a helper function.

use super::builder::Builder;
use super::search::SearchResult;
use super::{Gts, is_small_int};
use crate::error::{Result, fail};
use crate::helpers::HelperFunctionManager;
use crate::ir::OperandId;
use crate::types::{Instruction as I, StorageKind, TargetLanguage};

const STORAGE: StorageKind = StorageKind::StorageBuffer;

fn small_bit_size(kind: StorageKind) -> i32 {
    match kind {
        StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryU8 => 8,
        StorageKind::GlobalMemoryS16 | StorageKind::GlobalMemoryU16 => 16,
        _ => 32,
    }
}

/// A small integer read out of its loaded word.
pub fn extract_small(
    b: &mut Builder,
    kind: StorageKind,
    value: OperandId,
    bit_offset: OperandId,
) -> OperandId {
    match kind {
        StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryS16 => {
            let shifted = b.value(I::ShiftRightS32, &[value, bit_offset]);
            let zero = b.c(0);
            let bits = b.c(small_bit_size(kind));
            b.value(I::BitfieldExtractS32, &[shifted, zero, bits])
        }
        _ => {
            let shifted = b.value(I::ShiftRightU32, &[value, bit_offset]);
            let mask = b.c(if kind == StorageKind::GlobalMemoryU8 {
                i32::from(u8::MAX)
            } else {
                i32::from(u16::MAX)
            });
            b.value(I::BitwiseAnd, &[shifted, mask])
        }
    }
}

pub fn bit_offset(b: &mut Builder, offset: OperandId) -> OperandId {
    let (ops, result) = HelperFunctionManager::get_bit_offset(b.ir, offset);
    b.push(ops);
    result
}

/// `GenerateAtomicCasLoop`: returns the old value.
fn atomic_cas_loop(
    b: &mut Builder,
    word_offset: OperandId,
    binding: i32,
    op: impl FnOnce(&mut Builder, OperandId) -> OperandId,
) -> OperandId {
    let loop_head = b.label();
    b.mark_label(loop_head);

    let (buffer, zero) = (b.c(binding), b.c(0));
    let old_value = b.value_storage(I::Load, STORAGE, &[buffer, zero, word_offset]);
    let new_value = op(b, old_value);

    let zero = b.c(0);
    let buffer = b.c(binding);
    let cas = b.value_storage(
        I::AtomicCompareAndSwap,
        STORAGE,
        &[buffer, zero, word_offset, old_value, new_value],
    );
    let failed = b.value(I::CompareNotEqual, &[cas, old_value]);
    b.branch_if_true(loop_head, failed);
    old_value
}

impl Gts<'_, '_, '_> {
    /// The parts of the pass `TryGenerateStorageOp` needs, without the arena the builder holds.
    pub(super) fn storage_target(
        &mut self,
        inst: I,
        result: &SearchResult,
    ) -> Option<(i32, TargetLanguage)> {
        let is_store = inst.is_atomic() || inst == I::Store;
        let binding = self.resource_manager.try_get_storage_buffer_binding(
            result.sb_cb_slot,
            result.sb_cb_offset,
            is_store,
        )?;
        Some((binding, self.target_language))
    }
}

/// `TryGenerateStorageOp` after its binding (`Gts::storage_target`): the result value, if the operation has one.
#[allow(clippy::too_many_arguments)] // the C#'s argument list
pub fn generate_storage_op(
    b: &mut Builder,
    (binding, target_language): (i32, TargetLanguage),
    inst: I,
    storage_kind: StorageKind,
    offset: OperandId,
    compare: Option<OperandId>,
    value: Option<OperandId>,
) -> Result<Option<OperandId>> {
    let two = b.c(2);
    let word_offset = b.value(I::ShiftRightU32, &[offset, two]);

    // `Const(binding), Const(0), wordOffset`
    let address = |b: &mut Builder| [b.c(binding), b.c(0), word_offset];

    if inst.is_atomic() {
        if is_small_int(storage_kind) {
            fail!("The method or operation is not implemented.");
        }
        let Some(value) = value else {
            fail!("an atomic without a value");
        };
        let atomic = |b: &mut Builder, inst: I| {
            let [buffer, zero, word] = address(b);
            b.value_storage(inst, STORAGE, &[buffer, zero, word, value])
        };
        let result = match inst {
            I::AtomicAdd
            | I::AtomicAnd
            | I::AtomicMaxU32
            | I::AtomicMinU32
            | I::AtomicOr
            | I::AtomicSwap
            | I::AtomicXor => Some(atomic(b, inst)),
            I::AtomicCompareAndSwap => {
                let Some(compare) = compare else {
                    fail!("a compare and swap without a comparand");
                };
                let [buffer, zero, word] = address(b);
                Some(b.value_storage(inst, STORAGE, &[buffer, zero, word, compare, value]))
            }
            I::AtomicMaxS32 | I::AtomicMinS32 => {
                if target_language == TargetLanguage::Spirv {
                    Some(atomic(b, inst))
                } else {
                    let op = if inst == I::AtomicMaxS32 {
                        I::Maximum
                    } else {
                        I::Minimum
                    };
                    Some(atomic_cas_loop(b, word_offset, binding, |b, memory| {
                        b.value(op, &[memory, value])
                    }))
                }
            }
            _ => None,
        };
        return Ok(result);
    }

    if inst == I::Store {
        let Some(value) = value else {
            fail!("a store without a value");
        };
        let bits = small_bit_size(storage_kind);
        if bits < 32 {
            let shift = bit_offset(b, offset);
            atomic_cas_loop(b, word_offset, binding, |b, memory| {
                let bits = b.c(bits);
                b.value(I::BitfieldInsert, &[memory, value, shift, bits])
            });
        } else {
            let [buffer, zero, word] = address(b);
            b.store(STORAGE, &[buffer, zero, word, value]);
        }
        return Ok(None);
    }

    let sources = address(b);
    let mut loaded = b.value_storage(I::Load, STORAGE, &sources);
    if is_small_int(storage_kind) {
        let shift = bit_offset(b, offset);
        loaded = extract_small(b, storage_kind, loaded, shift);
    }
    Ok(Some(loaded))
}
