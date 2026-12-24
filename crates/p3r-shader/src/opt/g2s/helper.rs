//! The helper functions of traced buffers: one buffer (`TryGenerateSingleTargetStorageOp`) or a choice among several at run time
//! (`TryGenerateMultiTargetStorageOp`).

use std::collections::{HashSet, VecDeque};

use super::builder::Builder;
use super::call::{Target, get_function_name};
use super::search::{SearchResult, is_handle_target, unpack_cb_slot_and_offset};
use super::storage::generate_storage_op;
use super::{Gts, utils};
use crate::error::{Result, fail};
use crate::ir::{BlockId, NodeKind, OpId, OperandId};
use crate::types::{Instruction as I, OperandType};

/// The last entry of a multi-target helper's buffers whose misses go through the memory pool table.
pub const RAW_FALLBACK_TAG: u32 = u32::MAX;

/// What `TryGenerateMultiTargetStorageOp` gives: the function, and whether it is a raw one (no traced buffer).
pub struct MultiTarget {
    pub function_id: i32,
    pub raw: bool,
}

/// The number of arguments of a helper after its address arguments' count `address` (1 offset, or 2 words of an address).
pub fn in_arguments_count(inst: I, address: i32) -> i32 {
    if inst == I::AtomicCompareAndSwap {
        address + 2
    } else if inst == I::Store || inst.is_atomic() {
        address + 1
    } else {
        address
    }
}

impl Gts<'_, '_, '_> {
    pub(super) fn try_generate_single_target_storage_op(
        &mut self,
        operation: OpId,
        result: &SearchResult,
    ) -> Result<Option<i32>> {
        let inst = self.ir[operation].inst();
        let storage_kind = self.ir[operation].storage_kind;
        let target_cbs = [result.target_cb()];
        let target = Target::new(inst, storage_kind, false);

        if let Some(id) = self.try_get_function_id(&target, &target_cbs) {
            return Ok(Some(id));
        }

        let in_arguments = in_arguments_count(inst, 1);
        let offset = self.ir.argument(0);
        let compare = (in_arguments == 3).then(|| self.ir.argument(1));
        let value = (in_arguments > 1).then(|| self.ir.argument(in_arguments - 1));
        let Some(binding) = self.storage_target(inst, result) else {
            return Ok(None);
        };
        let mut b = Builder::new(self.ir);
        let result_value =
            generate_storage_op(&mut b, binding, inst, storage_kind, offset, compare, value)?;
        b.return_maybe(result_value);

        let name = get_function_name(inst, storage_kind, false, &target_cbs);
        let function = b.finish(name, result_value.is_some(), in_arguments)?;
        Ok(Some(self.add_function(target, &target_cbs, function)))
    }

    /// The buffers the address may be in, through the phi nodes it comes from, sorted; and whether a source traced to none.
    fn find_target_cbs(&mut self, block: BlockId, operation: OpId) -> Result<(Vec<u32>, bool)> {
        let mut phis = VecDeque::new();
        // Only looked up.
        let mut visited = HashSet::new();
        let mut target_cbs = Vec::new();
        let mut untraced = false;

        let source = self.ir[operation].src(0)?;
        let mut global_address = source;
        if let Some(add) = utils::defining_operation(self.ir, global_address)
            && self.ir[add].inst() == I::Add
        {
            let (src1, src2) = (self.ir[add].src(0)?, self.ir[add].src(1)?);
            let (kind1, kind2) = (self.ir[src1].kind(), self.ir[src2].kind());
            if kind1 == OperandType::Constant && kind2 == OperandType::LocalVariable {
                global_address = src2;
            } else if kind1 == OperandType::LocalVariable && kind2 == OperandType::Constant {
                global_address = src1;
            }
        }

        if let Some(phi) = utils::defining_phi(self.ir, global_address) {
            visited.insert(phi);
            phis.push_back(phi);
        } else {
            let result = self.find_unique_base_address_cb(block, source, false)?;
            if result.found() {
                target_cbs.push(result.target_cb());
            }
        }

        while let Some(phi) = phis.pop_front() {
            for index in 0..self.ir[phi].sources_count() {
                let NodeKind::Phi(blocks) = &self.ir[phi].kind else {
                    break;
                };
                let Some(&phi_block) = blocks.get(index) else {
                    fail!("a phi source without a block");
                };
                let phi_source: OperandId = self.ir[phi].src(index)?;
                let result = self.find_unique_base_address_cb(phi_block, phi_source, false)?;
                if result.found() {
                    let target_cb = result.target_cb();
                    if !target_cbs.contains(&target_cb) {
                        target_cbs.push(target_cb);
                    }
                } else if let Some(phi2) = utils::defining_phi(self.ir, phi_source) {
                    if visited.insert(phi2) {
                        phis.push_back(phi2);
                    }
                } else {
                    untraced = true;
                }
            }
        }

        target_cbs.sort_unstable();
        Ok((target_cbs, untraced))
    }

    pub(super) fn try_generate_multi_target_storage_op(
        &mut self,
        block: BlockId,
        operation: OpId,
    ) -> Result<Option<MultiTarget>> {
        let (mut target_cbs, untraced) = self.find_target_cbs(block, operation)?;
        let inst = self.ir[operation].inst();
        let storage_kind = self.ir[operation].storage_kind;
        let target = Target::new(inst, storage_kind, true);

        // An address traced on some paths only: the others go through the pool table.
        let mut raw_fallback = None;
        if untraced && !target_cbs.is_empty() {
            raw_fallback = match self.try_get_function_id(&target, &[]) {
                Some(id) => Some(id),
                None => self.try_generate_raw_storage_op(operation, 1)?,
            };
            if raw_fallback.is_some() {
                self.gpu_accessor.log(&format!(
                    "Global memory operation \"{}\" traced to a storage buffer on some paths only: the others go through the memory pool table.",
                    inst.dump_name()
                ));
                target_cbs.push(RAW_FALLBACK_TAG);
            }
        }

        if target_cbs.is_empty() {
            self.gpu_accessor.log(&format!(
                "Global memory operation \"{}\" traced to no storage buffer: it goes through the memory pool table.",
                inst.dump_name()
            ));
        }

        let raw = target_cbs.is_empty();
        let found = |function_id| Some(MultiTarget { function_id, raw });

        if let Some(id) = self.try_get_function_id(&target, &target_cbs) {
            return Ok(found(id));
        }
        if raw {
            return Ok(self
                .try_generate_raw_storage_op(operation, 1)?
                .and_then(found));
        }

        let in_arguments = in_arguments_count(inst, 2);
        let mut b = Builder::new(self.ir);
        let address_low = b.arg(0);
        let address_high = b.arg(1);

        for &target_cb in &target_cbs {
            if target_cb == RAW_FALLBACK_TAG {
                continue;
            }
            let (slot, offset) = unpack_cb_slot_and_offset(target_cb);
            let handle = is_handle_target(target_cb);

            let mut base_low = b.ir.cbuf(slot, offset);
            let mut base_high = b.ir.cbuf(slot, offset + 1);
            let mut size = b.ir.cbuf(slot, offset + 2);

            if handle {
                // A bindless handle: address (handle & (2^45 - 1)) << 4, size (handle >> 45) << 4.
                let handle_low = base_low;
                let four = b.c(4);
                base_low = b.value(I::ShiftLeft, &[handle_low, four]);
                let four = b.c(4);
                let high = b.value(I::ShiftLeft, &[base_high, four]);
                let count = b.c(28);
                let low = b.value(I::ShiftRightU32, &[handle_low, count]);
                let both = b.value(I::BitwiseOr, &[high, low]);
                let mask = b.c(0x1ffff);
                base_high = b.value(I::BitwiseAnd, &[both, mask]);
                let word = b.ir.cbuf(slot, offset + 1);
                let count = b.c(13);
                let shifted = b.value(I::ShiftRightU32, &[word, count]);
                let four = b.c(4);
                size = b.value(I::ShiftLeft, &[shifted, four]);
            }

            let offset_value = b.value(I::Subtract, &[address_low, base_low]);
            let borrow = b.value(I::CompareLessU32, &[address_low, base_low]);
            let in_range_low = b.value(I::CompareLessU32, &[offset_value, size]);
            let high_borrowed = b.value(I::Add, &[address_high, borrow]);
            let in_range_high = b.value(I::CompareEqual, &[high_borrowed, base_high]);
            let in_range = b.value(I::BitwiseAnd, &[in_range_low, in_range_high]);

            let skip = b.label();
            b.branch_if_false(skip, in_range);

            let compare = (in_arguments == 4).then(|| b.arg(2));
            let value = (in_arguments > 2).then(|| b.arg(in_arguments - 1));

            let alignment = self
                .gpu_accessor
                .query_host_storage_buffer_offset_alignment();
            let mask = b.c(alignment.wrapping_neg());
            let masked = b.value(I::BitwiseAnd, &[base_low, mask]);
            let host_offset = b.value(I::Subtract, &[address_low, masked]);

            let is_store = inst.is_atomic() || inst == I::Store;
            let Some(binding) = self
                .resource_manager
                .try_get_storage_buffer_binding(slot, offset, is_store)
            else {
                return Ok(None);
            };
            let binding = (binding, self.target_language);
            let result_value = generate_storage_op(
                &mut b,
                binding,
                inst,
                storage_kind,
                host_offset,
                compare,
                value,
            )?;
            b.return_maybe(result_value);
            b.mark_label(skip);
        }

        let returns_value = b.ir[operation].dest().is_some();
        if let Some(fallback) = raw_fallback {
            let args: Vec<OperandId> = (0..in_arguments).map(|index| b.arg(index)).collect();
            let raw_result = b.call(fallback, returns_value, &args);
            b.return_maybe(raw_result);
        } else if returns_value {
            let zero = b.c(0);
            b.return_value(zero);
        } else {
            b.return_void();
        }

        let name = get_function_name(inst, storage_kind, true, &target_cbs);
        let function = b.finish(name, returns_value, in_arguments)?;
        Ok(found(self.add_function(target, &target_cbs, function)))
    }
}
