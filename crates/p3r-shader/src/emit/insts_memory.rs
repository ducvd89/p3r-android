//! The memory part of `EmitterContextInsts`: atomics, loads and stores (names as `insts.rs` says).

use super::context::{Arg, EmitterContext};
use crate::ir::OperandId;
use crate::types::{Instruction as I, IoVariable, StorageKind};

impl EmitterContext<'_, '_> {
    pub fn atomic_add(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicAdd, storage_kind, &sources)
    }

    pub fn atomic_add_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicAdd, storage_kind, &sources)
    }

    pub fn atomic_and(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicAnd, storage_kind, &sources)
    }

    pub fn atomic_and_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicAnd, storage_kind, &sources)
    }

    pub fn atomic_compare_and_swap(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
        d: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c), self.arg(d)];
        self.value_storage(I::AtomicCompareAndSwap, storage_kind, &sources)
    }

    pub fn atomic_compare_and_swap_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        compare: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(compare),
            self.arg(value),
        ];
        self.value_storage(I::AtomicCompareAndSwap, storage_kind, &sources)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn atomic_compare_and_swap_binding2(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        compare: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(compare),
            self.arg(value),
        ];
        self.value_storage(I::AtomicCompareAndSwap, storage_kind, &sources)
    }

    pub fn atomic_max_s32(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicMaxS32, storage_kind, &sources)
    }

    pub fn atomic_max_s32_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicMaxS32, storage_kind, &sources)
    }

    pub fn atomic_max_u32(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicMaxU32, storage_kind, &sources)
    }

    pub fn atomic_max_u32_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicMaxU32, storage_kind, &sources)
    }

    pub fn atomic_min_s32(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicMinS32, storage_kind, &sources)
    }

    pub fn atomic_min_s32_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicMinS32, storage_kind, &sources)
    }

    pub fn atomic_min_u32(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicMinU32, storage_kind, &sources)
    }

    pub fn atomic_min_u32_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicMinU32, storage_kind, &sources)
    }

    pub fn atomic_or(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicOr, storage_kind, &sources)
    }

    pub fn atomic_or_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicOr, storage_kind, &sources)
    }

    pub fn atomic_swap(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicSwap, storage_kind, &sources)
    }

    pub fn atomic_swap_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicSwap, storage_kind, &sources)
    }

    pub fn atomic_xor(
        &mut self,
        storage_kind: StorageKind,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value_storage(I::AtomicXor, storage_kind, &sources)
    }

    pub fn atomic_xor_binding(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.value_storage(I::AtomicXor, storage_kind, &sources)
    }

    // ---- loads

    fn load_sources(&mut self, storage_kind: StorageKind, sources: &[OperandId]) -> OperandId {
        self.value_storage(I::Load, storage_kind, sources)
    }

    pub fn load(&mut self, storage_kind: StorageKind, e0: impl Arg, e1: impl Arg) -> OperandId {
        let sources = [self.arg(e0), self.arg(e1)];
        self.load_sources(storage_kind, &sources)
    }

    pub fn load_binding(&mut self, storage_kind: StorageKind, binding: i32) -> OperandId {
        let sources = [self.constant(binding)];
        self.load_sources(storage_kind, &sources)
    }

    pub fn load_binding1(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
    ) -> OperandId {
        let sources = [self.constant(binding), self.arg(e0)];
        self.load_sources(storage_kind, &sources)
    }

    pub fn load_binding2(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
    ) -> OperandId {
        let sources = [self.constant(binding), self.arg(e0), self.arg(e1)];
        self.load_sources(storage_kind, &sources)
    }

    pub fn load_binding3(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        e2: impl Arg,
    ) -> OperandId {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(e2),
        ];
        self.load_sources(storage_kind, &sources)
    }

    /// `Load(storageKind, ioVariable, primVertex, ...)`: `None` for a null `primVertex`; `indices` are the operands after it.
    pub fn load_io(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        prim_vertex: Option<OperandId>,
        indices: &[OperandId],
    ) -> OperandId {
        let mut sources = vec![self.constant(io_variable.value())];
        sources.extend(prim_vertex);
        sources.extend_from_slice(indices);
        self.load_sources(storage_kind, &sources)
    }

    // ---- stores

    fn store_sources(&mut self, storage_kind: StorageKind, sources: &[OperandId]) {
        self.add_storage(I::Store, storage_kind, None, sources);
    }

    pub fn store(
        &mut self,
        storage_kind: StorageKind,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) {
        let sources = [self.arg(e0), self.arg(e1), self.arg(value)];
        self.store_sources(storage_kind, &sources);
    }

    pub fn store_binding(&mut self, storage_kind: StorageKind, binding: i32, value: impl Arg) {
        let sources = [self.constant(binding), self.arg(value)];
        self.store_sources(storage_kind, &sources);
    }

    pub fn store_binding1(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        value: impl Arg,
    ) {
        let sources = [self.constant(binding), self.arg(e0), self.arg(value)];
        self.store_sources(storage_kind, &sources);
    }

    pub fn store_binding2(
        &mut self,
        storage_kind: StorageKind,
        binding: i32,
        e0: impl Arg,
        e1: impl Arg,
        value: impl Arg,
    ) {
        let sources = [
            self.constant(binding),
            self.arg(e0),
            self.arg(e1),
            self.arg(value),
        ];
        self.store_sources(storage_kind, &sources);
    }

    /// `Store(storageKind, ioVariable, invocationId, ..., value)`: `None` for a null `invocationId`; `indices` are the operands between
    /// it and the value.
    pub fn store_io(
        &mut self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        invocation_id: Option<OperandId>,
        indices: &[OperandId],
        value: impl Arg,
    ) {
        let mut sources = vec![self.constant(io_variable.value())];
        sources.extend(invocation_id);
        sources.extend_from_slice(indices);
        sources.push(self.arg(value));
        self.store_sources(storage_kind, &sources);
    }
}
