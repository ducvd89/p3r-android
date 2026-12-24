//! `TryGenerateRawStorageOp`: the helper for an address traced to no storage buffer. It finds the host's pool holding the address
//! in the memory pool table, moves the address by that pool's delta and goes through a physical storage buffer pointer. An address
//! in no pool is dropped.

use super::builder::Builder;
use super::call::{Target, get_function_name};
use super::helper::in_arguments_count;
use super::storage::{bit_offset, extract_small};
use super::{GMEM_LOG_CB_OFFSET, GMEM_MAP_CB_SLOT, Gts, is_small_int};
use crate::error::Result;
use crate::ir::{OpId, OperandId};
use crate::types::{Instruction as I, StorageKind};

const GMEM_MAP_LOG2: u32 = 13;
const GMEM_MAP_ENTRY_WORDS: i32 = 8;
const GMEM_HINT_SHIFT: u32 = 21;

const STORAGE: StorageKind = StorageKind::StorageBuffer;
const GLOBAL: StorageKind = StorageKind::GlobalMemory;

/// The table and the address the helper looks up.
struct Lookup {
    map_binding: i32,
    address_low: OperandId,
    address_high: OperandId,
}

impl Lookup {
    fn map_word(&self, b: &mut Builder, entry: OperandId, word: i32) -> OperandId {
        let zero = b.c(0);
        let word = b.c(word);
        let index = b.value(I::Add, &[entry, word]);
        let buffer = b.c(self.map_binding);
        b.value_storage(I::Load, STORAGE, &[buffer, zero, index])
    }

    /// The address is at or above the entry's {low, high} at words `low` and `low + 1`.
    fn at_or_below(&self, b: &mut Builder, entry: OperandId, low: i32) -> OperandId {
        let high = self.map_word(b, entry, low + 1);
        let low = self.map_word(b, entry, low);
        let above = b.value(I::CompareLessU32, &[high, self.address_high]);
        let equal = b.value(I::CompareEqual, &[high, self.address_high]);
        let at = b.value(I::CompareLessOrEqualU32, &[low, self.address_low]);
        let both = b.value(I::BitwiseAnd, &[equal, at]);
        b.value(I::BitwiseOr, &[above, both])
    }

    /// The address is below the entry's {low, high} at words `low` and `low + 1`.
    fn below(&self, b: &mut Builder, entry: OperandId, low: i32) -> OperandId {
        let high = self.map_word(b, entry, low + 1);
        let low = self.map_word(b, entry, low);
        let under = b.value(I::CompareLessU32, &[self.address_high, high]);
        let equal = b.value(I::CompareEqual, &[self.address_high, high]);
        let at = b.value(I::CompareLessU32, &[self.address_low, low]);
        let both = b.value(I::BitwiseAnd, &[equal, at]);
        b.value(I::BitwiseOr, &[under, both])
    }
}

impl Gts<'_, '_, '_> {
    pub(super) fn try_generate_raw_storage_op(
        &mut self,
        operation: OpId,
        vector_count: i32,
    ) -> Result<Option<i32>> {
        let inst = self.ir[operation].inst();
        let storage_kind = self.ir[operation].storage_kind;
        let is_small = is_small_int(storage_kind);

        if is_small && inst.is_atomic() {
            self.gpu_accessor.log(&format!(
                "Global memory operation \"{}\" on a small integer traced to no storage buffer: not implemented.",
                inst.dump_name()
            ));
            return Ok(None);
        }

        let Some(map_binding) =
            self.resource_manager
                .try_get_storage_buffer_binding(GMEM_MAP_CB_SLOT, 0, false)
        else {
            return Ok(None);
        };

        let writes = inst == I::Store || inst.is_atomic();
        let mut log_binding = 0;
        if writes {
            let Some(binding) = self.resource_manager.try_get_storage_buffer_binding(
                GMEM_MAP_CB_SLOT,
                GMEM_LOG_CB_OFFSET,
                true,
            ) else {
                return Ok(None);
            };
            log_binding = binding;
        }

        self.resource_manager.properties.uses_physical_pointers = true;

        let in_arguments = in_arguments_count(inst, 2);
        let returns_value = self.ir[operation].dest().is_some();
        // The last entry's memory, before the vector words' (`GetRawVectorMemory`).
        let last_binding = self.resource_manager.add_raw_last_entry_memory();

        let mut b = Builder::new(self.ir);
        let lookup = Lookup {
            map_binding,
            address_low: b.arg(0),
            address_high: b.arg(1),
        };
        let (address_low, address_high) = (lookup.address_low, lookup.address_high);

        let selected = b.local();
        let found_label = b.label();
        let chosen_label = b.label();

        // The entry this helper chose last in this invocation, if it holds the address.
        let memory = b.c(last_binding);
        let last = b.value_storage(I::Load, StorageKind::LocalMemory, &[memory]);
        let words = b.c(GMEM_MAP_ENTRY_WORDS);
        let last_entry = b.value(I::Multiply, &[last, words]);
        let starts = lookup.at_or_below(&mut b, last_entry, 0);
        let ends = lookup.below(&mut b, last_entry, 2);
        let last_holds = b.value(I::BitwiseAnd, &[starts, ends]);
        b.copy_to(selected, last);
        b.branch_if_true(chosen_label, last_holds);

        // The hint of the address's 2 MiB chunk names an entry holding the whole chunk.
        let count = b.c(32 - GMEM_HINT_SHIFT as i32);
        let high = b.value(I::ShiftLeft, &[address_high, count]);
        let count = b.c(GMEM_HINT_SHIFT as i32);
        let low = b.value(I::ShiftRightU32, &[address_low, count]);
        let chunk = b.value(I::BitwiseOr, &[high, low]);
        let index_mask = b.c((1 << GMEM_MAP_LOG2) - 1);
        let masked = b.value(I::BitwiseAnd, &[chunk, index_mask]);
        let words = b.c(GMEM_MAP_ENTRY_WORDS);
        let entry = b.value(I::Multiply, &[masked, words]);
        let hint = lookup.map_word(&mut b, entry, 6);
        let hint_index = b.value(I::BitwiseAnd, &[hint, index_mask]);
        let zero = b.c(0);
        let not_empty = b.value(I::CompareNotEqual, &[hint_index, zero]);
        let count = b.c(GMEM_MAP_LOG2 as i32);
        let tag = b.value(I::ShiftRightU32, &[hint, count]);
        let tag_matches = b.value(I::CompareEqual, &[tag, chunk]);
        let named = b.value(I::BitwiseAnd, &[not_empty, tag_matches]);
        let limit = b.c(1 << (GMEM_HINT_SHIFT - GMEM_MAP_LOG2));
        let low_enough = b.value(I::CompareLessU32, &[address_high, limit]);
        let hint_fits = b.value(I::BitwiseAnd, &[named, low_enough]);
        b.copy_to(selected, hint_index);
        b.branch_if_true(found_label, hint_fits);

        // The last entry whose start is at or below the address (entry 0 starts at 0, so there always is one).
        let mut index = b.c(0);
        let mut step: i32 = 1 << (GMEM_MAP_LOG2 - 1);
        while step != 0 {
            let by = b.c(step);
            let candidate = b.value(I::Add, &[index, by]);
            let words = b.c(GMEM_MAP_ENTRY_WORDS);
            let entry = b.value(I::Multiply, &[candidate, words]);
            let holds = lookup.at_or_below(&mut b, entry, 0);
            index = b.value(I::ConditionalSelect, &[holds, candidate, index]);
            step >>= 1;
        }

        b.copy_to(selected, index);
        b.mark_label(found_label);
        let memory = b.c(last_binding);
        b.store(StorageKind::LocalMemory, &[memory, selected]);
        let words = b.c(GMEM_MAP_ENTRY_WORDS);
        let found = b.value(I::Multiply, &[selected, words]);
        let skip_label = b.label();
        // An address in no pool: the entry below it ends below it.
        let inside = lookup.below(&mut b, found, 2);
        b.branch_if_false(skip_label, inside);

        // The last entry's range held it, or the hint's or the search's entry does.
        b.mark_label(chosen_label);
        let words = b.c(GMEM_MAP_ENTRY_WORDS);
        let found = b.value(I::Multiply, &[selected, words]);

        if writes {
            let five = b.c(5);
            let word = b.value(I::ShiftRightU32, &[selected, five]);
            let one = b.c(1);
            let low_bits = b.c(31);
            let shift = b.value(I::BitwiseAnd, &[selected, low_bits]);
            let bit = b.value(I::ShiftLeft, &[one, shift]);
            let logged_label = b.label();

            let buffer = b.c(log_binding);
            let zero = b.c(0);
            let logged = b.value_storage(I::Load, STORAGE, &[buffer, zero, word]);
            let set = b.value(I::BitwiseAnd, &[logged, bit]);
            let zero = b.c(0);
            let already = b.value(I::CompareNotEqual, &[set, zero]);
            b.branch_if_true(logged_label, already);
            let zero = b.c(0);
            let buffer = b.c(log_binding);
            b.value_storage(I::AtomicOr, STORAGE, &[buffer, zero, word, bit]);
            b.mark_label(logged_label);
        }

        // A small integer is read or written in its 32-bit word.
        let word_low = if is_small {
            let mask = b.c(!3);
            b.value(I::BitwiseAnd, &[address_low, mask])
        } else {
            address_low
        };
        let delta_low = lookup.map_word(&mut b, found, 4);
        let host_low = b.value(I::Add, &[word_low, delta_low]);
        let carried = b.value(I::CompareLessU32, &[host_low, word_low]);
        let (one, zero) = (b.c(1), b.c(0));
        let carry = b.value(I::ConditionalSelect, &[carried, one, zero]);
        let delta_high = lookup.map_word(&mut b, found, 5);
        let high = b.value(I::Add, &[address_high, delta_high]);
        let host_high = b.value(I::Add, &[high, carry]);

        let mut result_value = None;

        if inst == I::Load && vector_count > 1 {
            // All the words in one vector load: word 0 returned, the others left in gmem_vec.
            let count = b.c(vector_count);
            let memory = b.c(self.resource_manager.get_raw_vector_memory());
            result_value = Some(b.value_storage(
                I::Load,
                StorageKind::GlobalMemoryVector,
                &[host_low, host_high, count, memory],
            ));
        } else if inst == I::Load {
            let mut value = b.value_storage(I::Load, GLOBAL, &[host_low, host_high]);
            if is_small {
                let shift = bit_offset(&mut b, address_low);
                value = extract_small(&mut b, storage_kind, value, shift);
            }
            result_value = Some(value);
        } else if inst == I::Store {
            let value = b.arg(2);
            if is_small {
                let bit_size = if matches!(
                    storage_kind,
                    StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryU8
                ) {
                    8
                } else {
                    16
                };
                let shift = bit_offset(&mut b, address_low);

                let loop_head = b.label();
                b.mark_label(loop_head);

                let old_value = b.value_storage(I::Load, GLOBAL, &[host_low, host_high]);
                let size = b.c(bit_size);
                let new_value = b.value(I::BitfieldInsert, &[old_value, value, shift, size]);
                let cas = b.value_storage(
                    I::AtomicCompareAndSwap,
                    GLOBAL,
                    &[host_low, host_high, old_value, new_value],
                );
                let failed = b.value(I::CompareNotEqual, &[cas, old_value]);
                b.branch_if_true(loop_head, failed);
            } else {
                b.store(GLOBAL, &[host_low, host_high, value]);
            }
        } else if inst == I::AtomicCompareAndSwap {
            let (compare, value) = (b.arg(2), b.arg(3));
            result_value = Some(b.value_storage(
                I::AtomicCompareAndSwap,
                GLOBAL,
                &[host_low, host_high, compare, value],
            ));
        } else {
            let value = b.arg(2);
            result_value = Some(b.value_storage(inst, GLOBAL, &[host_low, host_high, value]));
        }

        b.return_maybe(result_value);
        b.mark_label(skip_label);

        if returns_value {
            // A miss reads 0 in every word of a vector load.
            for k in 0..vector_count.wrapping_sub(1) {
                let memory = b.c(self.resource_manager.get_raw_vector_memory());
                let element = b.c(k);
                let zero = b.c(0);
                b.store(StorageKind::LocalMemory, &[memory, element, zero]);
            }
            let zero = b.c(0);
            b.return_value(zero);
        } else {
            b.return_void();
        }

        let suffix = if vector_count > 1 {
            format!("RawV{vector_count}")
        } else {
            "Raw".to_string()
        };
        let name = get_function_name(inst, storage_kind, true, &[]) + &suffix;
        let function = b.finish(name, returns_value, in_arguments)?;

        Ok(Some(if vector_count > 1 {
            let function_id = self.hfm.add_function(function);
            self.raw_vector_functions.insert(vector_count, function_id);
            function_id
        } else {
            let target = Target::new(inst, storage_kind, true);
            self.add_function(target, &[], function)
        }))
    }
}
