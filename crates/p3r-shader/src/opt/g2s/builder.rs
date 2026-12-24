//! The part of `EmitterContext` and `EmitterContextInsts` the helper functions are written with: a list of new operations. As in
//! the C#, arguments are made before the operation that takes them, left to right.

use crate::error::Result;
use crate::ir::{ControlFlowGraph, Function, Ir, OpId, OperandId};
use crate::types::{Instruction as I, StorageKind};

pub struct Builder<'a> {
    pub ir: &'a mut Ir,
    ops: Vec<OpId>,
}

impl<'a> Builder<'a> {
    pub fn new(ir: &'a mut Ir) -> Self {
        Self {
            ir,
            ops: Vec::new(),
        }
    }

    pub fn push(&mut self, ops: impl IntoIterator<Item = OpId>) {
        self.ops.extend(ops);
    }

    pub fn add(&mut self, inst: I, dest: Option<OperandId>, sources: &[OperandId]) {
        let op = self.ir.new_op(inst, dest, sources);
        self.ops.push(op);
    }

    /// An operation with a new local as its result.
    pub fn value(&mut self, inst: I, sources: &[OperandId]) -> OperandId {
        let dest = self.ir.local();
        self.add(inst, Some(dest), sources);
        dest
    }

    pub fn value_storage(
        &mut self,
        inst: I,
        storage_kind: StorageKind,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.ir.local();
        let op = self
            .ir
            .new_op_storage(inst, storage_kind, Some(dest), sources);
        self.ops.push(op);
        dest
    }

    pub fn store(&mut self, storage_kind: StorageKind, sources: &[OperandId]) {
        let op = self
            .ir
            .new_op_storage(I::Store, storage_kind, None, sources);
        self.ops.push(op);
    }

    pub fn c(&mut self, value: i32) -> OperandId {
        self.ir.constant(value)
    }

    pub fn arg(&mut self, index: i32) -> OperandId {
        self.ir.argument(index)
    }

    pub fn local(&mut self) -> OperandId {
        self.ir.local()
    }

    pub fn label(&mut self) -> OperandId {
        self.ir.label()
    }

    pub fn mark_label(&mut self, label: OperandId) {
        self.add(I::MarkLabel, Some(label), &[]);
    }

    pub fn branch_if_true(&mut self, label: OperandId, condition: OperandId) {
        self.add(I::BranchIfTrue, Some(label), &[condition]);
    }

    pub fn branch_if_false(&mut self, label: OperandId, condition: OperandId) {
        self.add(I::BranchIfFalse, Some(label), &[condition]);
    }

    /// `Copy(d, a)`: a constant destination (a zero register) takes nothing.
    pub fn copy_to(&mut self, dest: OperandId, a: OperandId) {
        self.add(I::Copy, Some(dest), &[a]);
    }

    pub fn return_void(&mut self) {
        self.add(I::Return, None, &[]);
    }

    pub fn return_value(&mut self, value: OperandId) {
        self.add(I::Return, None, &[value]);
    }

    /// `Return()` or `Return(value)`, by whether there is one.
    pub fn return_maybe(&mut self, value: Option<OperandId>) {
        match value {
            Some(value) => self.return_value(value),
            None => self.return_void(),
        }
    }

    pub fn call(
        &mut self,
        function_id: i32,
        returns: bool,
        args: &[OperandId],
    ) -> Option<OperandId> {
        let mut sources = vec![self.c(function_id)];
        sources.extend_from_slice(args);
        let dest = returns.then(|| self.ir.local());
        self.add(I::Call, dest, &sources);
        dest
    }

    pub fn finish(
        self,
        name: String,
        returns_value: bool,
        in_arguments_count: i32,
    ) -> Result<Function> {
        let cfg = ControlFlowGraph::create(self.ir, &self.ops)?;
        Ok(Function {
            blocks: cfg.blocks,
            name,
            returns_value,
            in_arguments_count,
            out_arguments_count: 0,
        })
    }
}
