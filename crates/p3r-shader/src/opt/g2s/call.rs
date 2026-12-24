//! The replacement of one global memory operation (`ReplaceGlobalMemoryWithStorage`): inline, or a call to a helper, and the
//! cache of helpers.

use super::helper::RAW_FALLBACK_TAG;
use super::search::{SearchResult, is_handle_target, unpack_cb_slot_and_offset};
use super::{Gts, utils};
use crate::error::{Result, fail};
use crate::ir::{BlockId, Function, OpId, OperandId};
use crate::types::{Instruction as I, StorageKind, TargetLanguage};

/// What a helper is cached by, besides its buffers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target {
    inst: I,
    storage_kind: StorageKind,
    is_multi_target: bool,
}

impl Target {
    pub fn new(inst: I, storage_kind: StorageKind, is_multi_target: bool) -> Self {
        Self {
            inst,
            storage_kind,
            is_multi_target,
        }
    }
}

pub struct Entry {
    function_id: i32,
    target: Target,
    target_cbs: Vec<u32>,
}

pub fn get_function_name(
    inst: I,
    storage_kind: StorageKind,
    is_multi_target: bool,
    target_cbs: &[u32],
) -> String {
    let mut name = inst.dump_name();
    name.push_str(match storage_kind {
        StorageKind::GlobalMemoryS8 => "S8",
        StorageKind::GlobalMemoryS16 => "S16",
        StorageKind::GlobalMemoryU8 => "U8",
        StorageKind::GlobalMemoryU16 => "U16",
        _ => "",
    });
    if is_multi_target {
        name.push_str("Multi");
    }
    for &target_cb in target_cbs {
        if target_cb == RAW_FALLBACK_TAG {
            name.push_str("_raw");
            continue;
        }
        let (slot, offset) = unpack_cb_slot_and_offset(target_cb);
        let handle = if is_handle_target(target_cb) { "h" } else { "" };
        name.push_str(&format!("_c{slot}o{offset}{handle}"));
    }
    name
}

impl Gts<'_, '_, '_> {
    pub(super) fn try_get_function_id(&self, target: &Target, target_cbs: &[u32]) -> Option<i32> {
        self.entries
            .iter()
            .find(|e| e.target == *target && e.target_cbs == target_cbs)
            .map(|e| e.function_id)
    }

    pub(super) fn add_function(
        &mut self,
        target: Target,
        target_cbs: &[u32],
        function: Function,
    ) -> i32 {
        let function_id = self.hfm.add_function(function);
        self.entries.push(Entry {
            function_id,
            target,
            target_cbs: target_cbs.to_vec(),
        });
        function_id
    }

    /// `None` when no storage buffer could be had; else the node the pass's walk goes on from.
    pub(super) fn replace_global_memory_with_storage(
        &mut self,
        block: BlockId,
        node: OpId,
    ) -> Result<Option<OpId>> {
        let global_address = self.ir[node].src(0)?;
        let result = self.find_unique_base_address_cb(block, global_address, true)?;

        if !result.found() {
            // Look for every buffer the address may be in: a helper checks them.
            let Some(multi) = self.try_generate_multi_target_storage_op(block, node)? else {
                return Ok(None);
            };
            let operation = &self.ir[node];
            if multi.raw
                && operation.inst() == I::Load
                && operation.storage_kind == StorageKind::GlobalMemory
                && operation.global_vector_count > 1
                && operation.global_vector_word == 0
                && let Some(vector) = self.try_get_raw_vector_function(node)?
            {
                return self.generate_raw_vector_load(node, vector).map(Some);
            }
            return self
                .generate_call_storage_op(node, None, multi.function_id)
                .map(Some);
        }

        let Some(mut offset) = result.offset else {
            fail!("a traced access without an offset");
        };
        if self.gpu_accessor.query_has_unaligned_storage_buffer() {
            let base_address = self.ir.cbuf(result.sb_cb_slot, result.sb_cb_offset);
            let masked = self.ir.local();
            let host_offset = self.ir.local();
            let alignment = self
                .gpu_accessor
                .query_host_storage_buffer_offset_alignment();
            let mask = self.ir.constant(alignment.wrapping_neg());
            let mask_op = self
                .ir
                .new_op(I::BitwiseAnd, Some(masked), &[base_address, mask]);
            let sub_op = self
                .ir
                .new_op(I::Subtract, Some(host_offset), &[global_address, masked]);
            self.ir.add_before(node, mask_op);
            self.ir.add_before(node, sub_op);
            offset = host_offset;
        } else if result.const_offset != 0 {
            let new_offset = self.ir.local();
            let constant = self.ir.constant(result.const_offset);
            let add_op = self
                .ir
                .new_op(I::Add, Some(new_offset), &[offset, constant]);
            self.ir.add_before(node, add_op);
            offset = new_offset;
        }

        if self.can_use_inline_storage_op(node) {
            self.generate_inline_storage_op(node, offset, &result)
        } else {
            let Some(function_id) = self.try_generate_single_target_storage_op(node, &result)?
            else {
                return Ok(None);
            };
            self.generate_call_storage_op(node, Some(offset), function_id)
                .map(Some)
        }
    }

    fn can_use_inline_storage_op(&self, node: OpId) -> bool {
        let operation = &self.ir[node];
        operation.storage_kind == StorageKind::GlobalMemory
            && (!matches!(operation.inst(), I::AtomicMaxS32 | I::AtomicMinS32)
                || self.target_language == TargetLanguage::Spirv)
    }

    fn generate_inline_storage_op(
        &mut self,
        node: OpId,
        offset: OperandId,
        result: &SearchResult,
    ) -> Result<Option<OpId>> {
        let inst = self.ir[node].inst();
        let is_store = inst == I::Store || inst.is_atomic();
        let Some(binding) = self.resource_manager.try_get_storage_buffer_binding(
            result.sb_cb_slot,
            result.sb_cb_offset,
            is_store,
        ) else {
            return Ok(None);
        };

        let word_offset = self.ir.local();
        let count = self.ir[node].sources_count();
        let mut sources = vec![self.ir.constant(binding), self.ir.constant(0), word_offset];
        if inst == I::AtomicCompareAndSwap {
            sources.push(self.ir[node].src(count.wrapping_sub(2))?);
            sources.push(self.ir[node].src(count.wrapping_sub(1))?);
        } else if is_store {
            sources.push(self.ir[node].src(count.wrapping_sub(1))?);
        }

        let two = self.ir.constant(2);
        let shift_op = self
            .ir
            .new_op(I::ShiftRightU32, Some(word_offset), &[offset, two]);
        let dest = self.ir[node].dest();
        let storage_op = self
            .ir
            .new_op_storage(inst, StorageKind::StorageBuffer, dest, &sources);

        self.ir.add_before(node, shift_op);
        self.ir.add_before(node, storage_op);
        utils::delete_node(self.ir, node)?;
        Ok(Some(storage_op))
    }

    /// The call takes the given offset in place of the address, or the address's two words.
    fn generate_call_storage_op(
        &mut self,
        node: OpId,
        offset: Option<OperandId>,
        function_id: i32,
    ) -> Result<OpId> {
        let mut sources = vec![self.ir.constant(function_id)];
        let first = match offset {
            Some(offset) => {
                sources.push(offset);
                2
            }
            None => 0,
        };
        for index in first..self.ir[node].sources_count() {
            sources.push(self.ir[node].src(index)?);
        }

        let return_value = self.ir[node].dest().is_some().then(|| self.ir.local());
        let call_op = self.ir.new_op(I::Call, return_value, &sources);
        self.ir.add_before(node, call_op);

        match return_value {
            Some(value) => {
                self.ir.turn_into_copy(node, value);
                Ok(node)
            }
            None => {
                utils::delete_node(self.ir, node)?;
                Ok(call_op)
            }
        }
    }

    fn try_get_raw_vector_function(&mut self, node: OpId) -> Result<Option<i32>> {
        let count = self.ir[node].global_vector_count;
        if let Some(&function_id) = self.raw_vector_functions.get(&count) {
            return Ok(Some(function_id));
        }
        self.try_generate_raw_storage_op(node, count)
    }

    /// The first word's load calls the vector helper; the loads of the other words that follow read them from `gmem_vec`.
    fn generate_raw_vector_load(&mut self, node: OpId, function_id: i32) -> Result<OpId> {
        let count = self.ir[node].global_vector_count;
        let group = self.ir[node].global_vector_group;
        let vector_memory_id = self.resource_manager.get_raw_vector_memory();

        let node = self.generate_call_storage_op(node, None, function_id)?;

        let mut insert_after = node;
        let mut next = self.ir[node].next();
        while let Some(current) = next {
            next = self.ir[current].next();
            let follower = &self.ir[current];
            if follower.is_phi() {
                continue;
            }

            if follower.inst() == I::Load
                && follower.storage_kind == StorageKind::GlobalMemory
                && follower.global_vector_count == count
                && follower.global_vector_group == group
                && follower.global_vector_word > 0
            {
                let word_index = follower.global_vector_word;
                let dest = follower.dest();

                let word = self.ir.local();
                let memory = self.ir.constant(vector_memory_id);
                let element = self.ir.constant(word_index - 1);
                let load = self.ir.new_op_storage(
                    I::Load,
                    StorageKind::LocalMemory,
                    Some(word),
                    &[memory, element],
                );
                insert_after = self.ir.add_after(insert_after, load);

                // A plain copy in its place: the old node keeps the global storage kind, and the walk would take it for an access.
                self.ir.turn_into_copy(current, word);
                self.ir.remove_use(word, current);
                self.ir.assign_dest(current, None);
                let copy = self.ir.new_op(I::Copy, dest, &[word]);
                self.ir.add_before(current, copy);
                self.ir.remove(current);
                next = self.ir[copy].next();

                if word_index == count - 1 {
                    break;
                }
                continue;
            }

            if follower.global_vector_count != 0
                || follower.storage_kind != StorageKind::None
                || matches!(follower.inst(), I::Call | I::Barrier | I::MemoryBarrier)
                || follower.inst().is_atomic()
            {
                break;
            }
        }

        Ok(node)
    }
}
