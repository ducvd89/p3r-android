//! `Translation/Optimizations/GlobalToStorage.cs`: global memory accesses to storage buffer accesses, inline or through helper
//! functions. The address is traced to the constant buffer words holding a buffer's address (`search`); an address traced to none
//! goes through the host's memory pool table with a physical pointer (`raw`).

mod builder;
mod call;
mod helper;
mod raw;
mod search;
mod storage;
mod utils;

use std::collections::HashMap;

use self::search::{LsMemoryType, SearchResult};
use crate::accessor::Accessor;
use crate::error::Result;
use crate::helpers::HelperFunctionManager;
use crate::ir::{BlockId, Ir, NodeKind, OpId, OperandId};
use crate::resources::ResourceManager;
use crate::types::{Instruction, StorageKind, TargetLanguage};

/// The memory pool table's storage buffer is reserved under this sentinel constant buffer slot, at offset 0.
pub const GMEM_MAP_CB_SLOT: i32 = 0xff;
/// The write log, under the same slot.
const GMEM_LOG_CB_OFFSET: i32 = 1;
/// The shared memory spill buffer, under the same slot (`TranslatorContext.SpillSharedMemory`).
pub const SHARED_SPILL_CB_OFFSET: i32 = 2;

/// The part of `GtsContext` that outlives one block, and the pass's other arguments.
struct Gts<'a, 'r, 'g> {
    ir: &'a mut Ir,
    hfm: &'a mut HelperFunctionManager,
    resource_manager: &'a mut ResourceManager<'r>,
    gpu_accessor: &'a Accessor<'g>,
    target_language: TargetLanguage,
    ampere: bool,
    /// The host binds storage buffers from bindless constant buffer handles and from the push constants.
    host_address_banks: bool,
    entries: Vec<call::Entry>,
    // Both only looked up. The inner list is a `Dictionary` of which only a count of 1 and its one value are read.
    shared_entries: HashMap<search::LsKey, Vec<(u32, SearchResult)>>,
    raw_vector_functions: HashMap<i32, i32>,
}

/// `GlobalToStorage.RunPass`, over one function's blocks (a new `GtsContext` for each call).
pub fn run_pass(
    ir: &mut Ir,
    hfm: &mut HelperFunctionManager,
    blocks: &[BlockId],
    resource_manager: &mut ResourceManager<'_>,
    gpu_accessor: &Accessor<'_>,
    target_language: TargetLanguage,
    ampere: bool,
) -> Result<()> {
    let mut gts = Gts {
        ir,
        hfm,
        resource_manager,
        gpu_accessor,
        target_language,
        ampere,
        host_address_banks: gpu_accessor.query_host_storage_handles(),
        entries: Vec::new(),
        shared_entries: HashMap::new(),
        raw_vector_functions: HashMap::new(),
    };
    for &block in blocks {
        let mut node = gts.ir[block].first();
        while let Some(current) = node {
            let current = gts.visit(block, current)?;
            node = gts.ir[current].next();
        }
    }
    Ok(())
}

fn is_global_memory(kind: StorageKind) -> bool {
    kind == StorageKind::GlobalMemory || is_small_int(kind)
}

fn is_small_int(kind: StorageKind) -> bool {
    matches!(
        kind,
        StorageKind::GlobalMemoryS8
            | StorageKind::GlobalMemoryS16
            | StorageKind::GlobalMemoryU8
            | StorageKind::GlobalMemoryU16
    )
}

impl Gts<'_, '_, '_> {
    /// One node of the pass's walk: returns the node the walk goes on from.
    fn visit(&mut self, block: BlockId, node: OpId) -> Result<OpId> {
        if matches!(self.ir[node].kind, NodeKind::Phi(_)) {
            return Ok(node);
        }
        let (inst, storage_kind) = (self.ir[node].inst(), self.ir[node].storage_kind);
        if is_global_memory(storage_kind) {
            match self.replace_global_memory_with_storage(block, node)? {
                Some(next) => return Ok(next),
                None => {
                    // Loads read 0 and stores do nothing.
                    self.gpu_accessor.log(&format!(
                        "Failed to reserve storage buffer for global memory operation \"{}\".",
                        inst.dump_name()
                    ));
                    if self.ir[node].dest().is_some() {
                        let zero = self.ir.constant(0);
                        self.ir.turn_into_copy(node, zero);
                    } else {
                        utils::delete_node(self.ir, node)?;
                    }
                }
            }
        } else if inst == Instruction::Store
            && matches!(
                storage_kind,
                StorageKind::SharedMemory | StorageKind::LocalMemory
            )
        {
            self.note_memory_store(block, node)?;
        }
        Ok(node)
    }

    /// Addresses the shader parked in shared or local memory.
    fn note_memory_store(&mut self, block: BlockId, node: OpId) -> Result<()> {
        let Some((kind, base_offset, const_offset)) = self.try_get_memory_offsets(node)? else {
            return Ok(());
        };
        let count = self.ir[node].sources_count();
        let value = self.ir[node].src(count.wrapping_sub(1))?;
        let result = self.find_unique_base_address_cb(block, value, false)?;
        if result.found() {
            let key = search::LsKey {
                base_offset,
                const_offset,
                kind,
            };
            self.add_memory_target_cb(key, result.target_cb(), result);
        }
        Ok(())
    }

    fn add_memory_target_cb(&mut self, key: search::LsKey, target_cb: u32, result: SearchResult) {
        let target_cbs = self.shared_entries.entry(key).or_default();
        match target_cbs.iter_mut().find(|(cb, _)| *cb == target_cb) {
            Some((_, existing)) => {
                // Another offset for the same buffer: keep the buffer, drop the offset.
                if existing.offset.is_some()
                    && (existing.offset != result.offset
                        || existing.const_offset != result.const_offset)
                {
                    *existing =
                        SearchResult::new(result.sb_cb_slot, result.sb_cb_offset, result.handle);
                }
            }
            None => target_cbs.push((target_cb, result)),
        }
    }

    fn try_get_memory_target_cb(
        &self,
        kind: LsMemoryType,
        base_offset: Option<OperandId>,
        const_offset: i32,
    ) -> Option<SearchResult> {
        let key = search::LsKey {
            base_offset,
            const_offset,
            kind,
        };
        match self.shared_entries.get(&key).map(Vec::as_slice) {
            Some([(_, candidate)]) if candidate.found() => Some(*candidate),
            _ => None,
        }
    }
}
