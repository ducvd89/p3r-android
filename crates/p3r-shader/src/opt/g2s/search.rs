//! Tracing a global address to the constant buffer words that hold its buffer (`FindUniqueBaseAddressCb` and what it calls).

use super::{Gts, utils};
use crate::error::Result;
use crate::ir::{BlockId, OpId, OperandId};
use crate::types::{Instruction, OperandType, StorageKind};

const DRIVER_RESERVED_CB: i32 = 0;
/// NVN2 push constants.
const PUSH_CB: i32 = 24;
/// Marks a target whose words hold a bindless constant buffer handle.
const HANDLE_BIT: u32 = 0x8000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LsMemoryType {
    Local,
    Shared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LsKey {
    pub base_offset: Option<OperandId>,
    pub const_offset: i32,
    pub kind: LsMemoryType,
}

#[derive(Clone, Copy, Debug)]
pub struct SearchResult {
    pub sb_cb_slot: i32,
    pub sb_cb_offset: i32,
    pub offset: Option<OperandId>,
    pub const_offset: i32,
    pub handle: bool,
}

impl SearchResult {
    pub const NOT_FOUND: Self = Self::new(-1, 0, false);

    pub const fn new(sb_cb_slot: i32, sb_cb_offset: i32, handle: bool) -> Self {
        Self {
            sb_cb_slot,
            sb_cb_offset,
            offset: None,
            const_offset: 0,
            handle,
        }
    }

    pub fn found(&self) -> bool {
        self.sb_cb_slot != -1
    }

    pub fn target_cb(&self) -> u32 {
        pack_cb_slot_and_offset(self.sb_cb_slot, self.sb_cb_offset, self.handle)
    }
}

pub fn pack_cb_slot_and_offset(cb_slot: i32, cb_offset: i32, handle: bool) -> u32 {
    let slot = cb_slot as u32 | if handle { HANDLE_BIT } else { 0 };
    u32::from(slot as u16) | (u32::from(cb_offset as u16) << 16)
}

pub fn unpack_cb_slot_and_offset(packed: u32) -> (i32, i32) {
    (
        (u32::from(packed as u16) & (HANDLE_BIT - 1)) as i32,
        i32::from((packed >> 16) as u16),
    )
}

pub fn is_handle_target(packed: u32) -> bool {
    packed & HANDLE_BIT != 0
}

impl Gts<'_, '_, '_> {
    fn is_address_cb(&self, slot: i32) -> bool {
        slot == DRIVER_RESERVED_CB || (slot == PUSH_CB && self.host_address_banks)
    }

    pub(super) fn find_unique_base_address_cb(
        &mut self,
        block: BlockId,
        global_address: OperandId,
        needs_offset: bool,
    ) -> Result<SearchResult> {
        let global_address = utils::find_last_operation(self.ir, global_address, block)?;

        if let Some(handle_cb) = self.try_unwrap_handle(global_address, block)? {
            let zero = self.ir.constant(0);
            return Ok(self.get_base_address_cb_with_offset(handle_cb, zero, 0, true));
        }
        if self.ir[global_address].kind() == OperandType::ConstantBuffer {
            let zero = self.ir.constant(0);
            return Ok(self.get_base_address_cb_with_offset(global_address, zero, 0, false));
        }

        let mut operation = utils::defining_operation(self.ir, global_address);
        let Some(mut add) = operation.filter(|&op| self.ir[op].inst() == Instruction::Add) else {
            return self.find_base_address_cb_from_memory(operation, 0, needs_offset);
        };

        let (src1, src2) = (self.ir[add].src(0)?, self.ir[add].src(1)?);
        let (kind1, kind2) = (self.ir[src1].kind(), self.ir[src2].kind());
        let mut const_offset = 0;

        let local_constant = kind1 == OperandType::LocalVariable && kind2 == OperandType::Constant;
        let constant_local = kind2 == OperandType::LocalVariable && kind1 == OperandType::Constant;
        if local_constant || constant_local {
            let (local, offset) = if kind1 == OperandType::LocalVariable {
                (src1, src2)
            } else {
                (src2, src1)
            };
            let base_addr = utils::find_last_operation(self.ir, local, block)?;
            let result = match self.try_unwrap_handle(base_addr, block)? {
                Some(handle_cb) => self.get_base_address_cb_with_offset(handle_cb, offset, 0, true),
                None => self.get_base_address_cb_with_offset(base_addr, offset, 0, false),
            };
            if result.found() {
                return Ok(result);
            }
            const_offset = self.ir[offset].value();
            operation = utils::defining_operation(self.ir, base_addr);
            let Some(next) = operation.filter(|&op| self.ir[op].inst() == Instruction::Add) else {
                return self.find_base_address_cb_from_memory(
                    operation,
                    const_offset,
                    needs_offset,
                );
            };
            add = next;
        }

        let (src1, src2) = (self.ir[add].src(0)?, self.ir[add].src(1)?);

        // A handle's address stands for the handle's words as a base only, not as the offset.
        let last1 = utils::find_last_operation(self.ir, src1, block)?;
        let handle_cb1 = self.try_unwrap_handle(last1, block)?;
        let last2 = utils::find_last_operation(self.ir, src2, block)?;
        let handle_cb2 = self.try_unwrap_handle(last2, block)?;
        let (handle1, handle2) = (handle_cb1.is_some(), handle_cb2.is_some());
        let base1 = handle_cb1.unwrap_or(src1);
        let base2 = handle_cb2.unwrap_or(src2);

        // Of two constant buffers the driver's (or the push constants) is the base, else the second.
        let cbuf1 = self.ir[base1].kind() == OperandType::ConstantBuffer;
        let cbuf2 = self.ir[base2].kind() == OperandType::ConstantBuffer;
        let address1 = cbuf1 && self.is_address_cb(self.ir[base1].cbuf_slot());
        let address2 = cbuf2 && self.is_address_cb(self.ir[base2].cbuf_slot());

        if cbuf1 && cbuf2 && address1 && !address2 {
            return Ok(self.get_base_address_cb_with_offset(base1, src2, const_offset, handle1));
        }
        if !cbuf1 || cbuf2 || address2 {
            return Ok(self.get_base_address_cb_with_offset(base2, src1, const_offset, handle2));
        }
        Ok(self.get_base_address_cb_with_offset(base1, src2, const_offset, handle1))
    }

    /// A bindless constant buffer read's address is the handle << 4: the handle's constant buffer word.
    fn try_unwrap_handle(&self, value: OperandId, block: BlockId) -> Result<Option<OperandId>> {
        if !(self.ampere && self.host_address_banks) {
            return Ok(None);
        }
        let Some(shift) = utils::defining_operation(self.ir, value) else {
            return Ok(None);
        };
        if self.ir[shift].inst() != Instruction::ShiftLeft {
            return Ok(None);
        }
        let by = self.ir[shift].src(1)?;
        if self.ir[by].kind() != OperandType::Constant || self.ir[by].value() != 4 {
            return Ok(None);
        }
        let source = utils::find_last_operation(self.ir, self.ir[shift].src(0)?, block)?;
        Ok((self.ir[source].kind() == OperandType::ConstantBuffer).then_some(source))
    }

    fn find_base_address_cb_from_memory(
        &mut self,
        operation: Option<OpId>,
        const_offset: i32,
        needs_offset: bool,
    ) -> Result<SearchResult> {
        if let Some(operation) = operation
            && let Some((kind, base_offset, offset)) = self.try_get_memory_offsets(operation)?
            && let Some(mut result) = self.try_get_memory_target_cb(kind, base_offset, offset)
            && (result.offset.is_some() || !needs_offset)
        {
            result.const_offset = result.const_offset.wrapping_add(const_offset);
            return Ok(result);
        }
        Ok(SearchResult::NOT_FOUND)
    }

    fn get_base_address_cb_with_offset(
        &self,
        base_address: OperandId,
        offset: OperandId,
        const_offset: i32,
        handle: bool,
    ) -> SearchResult {
        let base = &self.ir[base_address];
        // The address is 64 bits: its offset has to be even.
        if base.kind() == OperandType::ConstantBuffer && base.cbuf_offset() & 1 == 0 {
            return SearchResult {
                offset: Some(offset),
                const_offset,
                ..SearchResult::new(base.cbuf_slot(), base.cbuf_offset(), handle)
            };
        }
        SearchResult::NOT_FOUND
    }

    /// Where a shared or local memory access is, as far as two accesses can be matched.
    pub(super) fn try_get_memory_offsets(
        &self,
        operation: OpId,
    ) -> Result<Option<(LsMemoryType, Option<OperandId>, i32)>> {
        let node = &self.ir[operation];
        if !matches!(node.inst(), Instruction::Load | Instruction::Store) {
            return Ok(None);
        }
        match node.storage_kind {
            StorageKind::SharedMemory => Ok(self
                .try_get_shared_memory_offsets(operation)?
                .map(|(base, constant)| (LsMemoryType::Shared, Some(base), constant))),
            StorageKind::LocalMemory => {
                let offset = &self.ir[node.src(1)?];
                Ok((offset.kind() == OperandType::Constant)
                    .then(|| (LsMemoryType::Local, None, offset.value())))
            }
            _ => Ok(None),
        }
    }

    fn try_get_shared_memory_offsets(&self, operation: OpId) -> Result<Option<(OperandId, i32)>> {
        let ir = &*self.ir;
        let mut base_offset = None;
        let mut const_offset = 0;

        // The word offset is the byte offset >> 2: match on the byte offset.
        let word = ir[operation].src(1)?;
        if let Some(shift) = utils::defining_operation(ir, word)
            && ir[shift].inst() == Instruction::ShiftRightU32
        {
            let by = &ir[ir[shift].src(1)?];
            if by.kind() == OperandType::Constant && by.value() == 2 {
                base_offset = Some(ir[shift].src(0)?);
            }
        }

        if let Some(base) = base_offset
            && let Some(add) = utils::defining_operation(ir, base)
            && ir[add].inst() == Instruction::Add
        {
            let (src1, src2) = (ir[add].src(0)?, ir[add].src(1)?);
            let (kind1, kind2) = (ir[src1].kind(), ir[src2].kind());
            if kind1 == OperandType::Constant && kind2 == OperandType::LocalVariable {
                const_offset = ir[src1].value();
                base_offset = Some(src2);
            } else if kind1 == OperandType::LocalVariable && kind2 == OperandType::Constant {
                base_offset = Some(src1);
                const_offset = ir[src2].value();
            }
        }

        Ok(base_offset
            .filter(|&base| ir[base].is_local())
            .map(|base| (base, const_offset)))
    }
}
