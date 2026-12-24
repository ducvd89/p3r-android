//! `AstNode`, `AstOperand`, `AstOperation`, `AstTextureOperation`, `AstAssignment`, `AstComment` and `AstHelper`. The C#'s setters are
//! methods of `Ast`, as they keep the locals' `Defs` and `Uses`.

use std::num::NonZeroU32;

use crate::error::{Error, Result, fail};
use crate::ir::{Ir, OperandId, TextureData};
use crate::net_map::NetSet;
use crate::types::{AggregateType, AstBlockType, Instruction, OperandType, StorageKind};

/// An `IAstNode` reference: equal ids are the same object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AstId(NonZeroU32);

impl AstId {
    /// The position in the arena, from 0 in order of creation.
    pub fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

pub struct AstNode {
    pub(super) parent: Option<AstId>,
    // The `LLNode`: set exactly while the parent's list holds the node.
    pub(super) prev: Option<AstId>,
    pub(super) next: Option<AstId>,
    pub kind: AstKind,
}

pub enum AstKind {
    Block(AstBlock),
    Operand(AstOperand),
    /// `AstOperation`, and `AstTextureOperation` when `texture` is there.
    Operation(AstOperation),
    Assignment(AstAssignment),
    /// The text is `Ast::comment_text`.
    Comment(u32),
}

pub struct AstBlock {
    /// `Type`.
    pub kind: AstBlockType,
    pub(super) condition: Option<AstId>,
    pub(super) first: Option<AstId>,
    pub(super) last: Option<AstId>,
    pub(super) count: usize,
}

#[derive(Default)]
struct DefsUses {
    defs: NetSet<AstId>,
    uses: NetSet<AstId>,
}

pub struct AstOperand {
    /// `Type`.
    pub kind: OperandType,
    pub value: i32,
    pub var_type: AggregateType,
    // Allocated on the first: only locals have any.
    sets: Option<Box<DefsUses>>,
}

impl AstOperand {
    pub fn is_local(&self) -> bool {
        self.kind == OperandType::LocalVariable
    }

    /// `Defs` in the C#'s enumeration order.
    pub fn defs(&self) -> impl Iterator<Item = AstId> + '_ {
        self.sets.iter().flat_map(|s| s.defs.iter().copied())
    }

    /// `Uses` in the C#'s enumeration order.
    pub fn uses(&self) -> impl Iterator<Item = AstId> + '_ {
        self.sets.iter().flat_map(|s| s.uses.iter().copied())
    }

    pub fn defs_count(&self) -> usize {
        self.sets.as_ref().map_or(0, |s| s.defs.len())
    }

    pub fn uses_count(&self) -> usize {
        self.sets.as_ref().map_or(0, |s| s.uses.len())
    }

    pub fn is_defined_by(&self, node: AstId) -> bool {
        self.sets.as_ref().is_some_and(|s| s.defs.contains(&node))
    }

    pub fn is_used_by(&self, node: AstId) -> bool {
        self.sets.as_ref().is_some_and(|s| s.uses.contains(&node))
    }
}

pub struct AstOperation {
    pub inst: Instruction,
    pub storage_kind: StorageKind,
    pub force_precise: bool,
    pub index: i32,
    pub(super) sources: Vec<AstId>,
    pub texture: Option<TextureData>,
}

impl AstOperation {
    pub fn sources(&self) -> &[AstId] {
        &self.sources
    }

    pub fn sources_count(&self) -> usize {
        self.sources.len()
    }

    /// `GetVectorType`.
    pub fn vector_type(&self, scalar: AggregateType) -> AggregateType {
        match self.index.count_ones() {
            2 => scalar | AggregateType::Vector2,
            3 => scalar | AggregateType::Vector3,
            4 => scalar | AggregateType::Vector4,
            _ => scalar,
        }
    }

    /// `AstTextureOperation.IsSeparate`.
    pub fn is_separate(&self) -> bool {
        self.texture.is_some_and(|t| t.sampler_binding >= 0)
    }
}

pub struct AstAssignment {
    pub destination: AstId,
    pub(super) source: AstId,
}

impl AstAssignment {
    pub fn source(&self) -> AstId {
        self.source
    }
}

#[derive(Default)]
pub struct Ast {
    nodes: Vec<AstNode>,
    comments: Vec<String>,
}

impl std::ops::Index<AstId> for Ast {
    type Output = AstNode;
    fn index(&self, id: AstId) -> &AstNode {
        &self.nodes[id.index()]
    }
}

impl std::ops::IndexMut<AstId> for Ast {
    fn index_mut(&mut self, id: AstId) -> &mut AstNode {
        &mut self.nodes[id.index()]
    }
}

impl AstNode {
    pub fn parent(&self) -> Option<AstId> {
        self.parent
    }
}

impl Ast {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// A node that registers nothing anywhere.
    pub(super) fn push(&mut self, kind: AstKind) -> AstId {
        // A shader makes far fewer than 2^32 nodes.
        let id = AstId(
            NonZeroU32::new((self.nodes.len() as u32).wrapping_add(1)).unwrap_or(NonZeroU32::MIN),
        );
        self.nodes.push(AstNode {
            parent: None,
            prev: None,
            next: None,
            kind,
        });
        id
    }

    // ---- as_*

    pub fn as_block(&self, id: AstId) -> Option<&AstBlock> {
        match &self[id].kind {
            AstKind::Block(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_operand(&self, id: AstId) -> Option<&AstOperand> {
        match &self[id].kind {
            AstKind::Operand(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_operand_mut(&mut self, id: AstId) -> Option<&mut AstOperand> {
        match &mut self[id].kind {
            AstKind::Operand(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_operation(&self, id: AstId) -> Option<&AstOperation> {
        match &self[id].kind {
            AstKind::Operation(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_operation_mut(&mut self, id: AstId) -> Option<&mut AstOperation> {
        match &mut self[id].kind {
            AstKind::Operation(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_assignment(&self, id: AstId) -> Option<&AstAssignment> {
        match &self[id].kind {
            AstKind::Assignment(a) => Some(a),
            _ => None,
        }
    }

    pub fn comment_text(&self, id: AstId) -> Option<&str> {
        match self[id].kind {
            AstKind::Comment(text) => self.comments.get(text as usize).map(String::as_str),
            _ => None,
        }
    }

    pub(super) fn block_ref(&self, id: AstId) -> Result<&AstBlock> {
        self.as_block(id).ok_or_else(|| Error("not a block".into()))
    }

    // ---- constructors

    pub fn new_operand(&mut self, kind: OperandType, value: i32) -> AstId {
        self.push(AstKind::Operand(AstOperand {
            kind,
            value,
            var_type: AggregateType::S32,
            sets: None,
        }))
    }

    /// `new AstOperand(operand)`.
    pub fn operand_from_ir(&mut self, ir: &Ir, operand: OperandId) -> AstId {
        self.new_operand(ir[operand].kind(), ir[operand].value())
    }

    /// `AstHelper.Const`.
    pub fn constant(&mut self, value: i32) -> AstId {
        self.new_operand(OperandType::Constant, value)
    }

    /// `AstHelper.Local`.
    pub fn local(&mut self, var_type: AggregateType) -> AstId {
        let local = self.new_operand(OperandType::LocalVariable, 0);
        if let AstKind::Operand(o) = &mut self[local].kind {
            o.var_type = var_type;
        }
        local
    }

    fn push_operation(&mut self, operation: AstOperation, sources_count: usize) -> AstId {
        let sources = operation.sources.clone();
        let id = self.push(AstKind::Operation(operation));
        for (index, &source) in sources.iter().enumerate() {
            if index < sources_count {
                self.add_use(source, id);
            } else {
                self.add_def(source, id);
            }
        }
        id
    }

    /// `new AstOperation(inst, storageKind, forcePrecise, sources, sourcesCount)`: the sources past `sources_count` are definitions.
    pub fn operation(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        force_precise: bool,
        sources: Vec<AstId>,
        sources_count: usize,
    ) -> AstId {
        let operation = AstOperation {
            inst,
            storage_kind,
            force_precise,
            index: 0,
            sources,
            texture: None,
        };
        self.push_operation(operation, sources_count)
    }

    /// The same with an `index`.
    pub fn operation_indexed(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        force_precise: bool,
        index: i32,
        sources: Vec<AstId>,
        sources_count: usize,
    ) -> AstId {
        let id = self.operation(inst, storage_kind, force_precise, sources, sources_count);
        if let AstKind::Operation(o) = &mut self[id].kind {
            o.index = index;
        }
        id
    }

    /// `new AstOperation(inst, params sources)`.
    pub fn op(&mut self, inst: Instruction, sources: &[AstId]) -> AstId {
        self.operation(
            inst,
            StorageKind::None,
            false,
            sources.to_vec(),
            sources.len(),
        )
    }

    /// `new AstTextureOperation(...)`.
    pub fn texture_operation(
        &mut self,
        inst: Instruction,
        data: TextureData,
        index: i32,
        sources: Vec<AstId>,
    ) -> AstId {
        let count = sources.len();
        let operation = AstOperation {
            inst,
            storage_kind: StorageKind::None,
            force_precise: false,
            index,
            sources,
            texture: Some(data),
        };
        self.push_operation(operation, count)
    }

    /// `new AstAssignment(destination, source)`.
    pub fn assignment(&mut self, destination: AstId, source: AstId) -> AstId {
        let id = self.push(AstKind::Assignment(AstAssignment {
            destination,
            source,
        }));
        self.add_use(source, id);
        self.add_def(destination, id);
        id
    }

    /// `new AstComment(comment)`.
    pub fn comment(&mut self, comment: impl Into<String>) -> AstId {
        let text = self.comments.len() as u32;
        self.comments.push(comment.into());
        self.push(AstKind::Comment(text))
    }

    // ---- AstHelper

    fn sets(&mut self, node: AstId) -> Option<&mut DefsUses> {
        match &mut self[node].kind {
            AstKind::Operand(o) if o.is_local() => {
                Some(o.sets.get_or_insert_with(Default::default))
            }
            _ => None,
        }
    }

    /// Nothing unless `node` is a local variable; so are the other three.
    pub fn add_use(&mut self, node: AstId, parent: AstId) {
        if let Some(sets) = self.sets(node) {
            sets.uses.insert(parent);
        }
    }

    pub fn add_def(&mut self, node: AstId, parent: AstId) {
        if let Some(sets) = self.sets(node) {
            sets.defs.insert(parent);
        }
    }

    pub fn remove_use(&mut self, node: AstId, parent: AstId) {
        if let Some(sets) = self.sets(node) {
            sets.uses.remove(&parent);
        }
    }

    pub fn remove_def(&mut self, node: AstId, parent: AstId) {
        if let Some(sets) = self.sets(node) {
            sets.defs.remove(&parent);
        }
    }

    /// The sets as a dump lists them, whatever the operand.
    pub(super) fn set_defs_uses(&mut self, operand: AstId, defs: &[AstId], uses: &[AstId]) {
        if let AstKind::Operand(o) = &mut self[operand].kind {
            let sets = o.sets.get_or_insert_with(Default::default);
            sets.defs.extend(defs.iter().copied());
            sets.uses.extend(uses.iter().copied());
        }
    }

    pub fn inverse_cond(&mut self, cond: AstId) -> AstId {
        self.op(Instruction::LogicalNot, &[cond])
    }

    /// `AstHelper.Next`.
    pub fn next(&self, node: AstId) -> Option<AstId> {
        self[node].next
    }

    pub fn previous(&self, node: AstId) -> Option<AstId> {
        self[node].prev
    }

    /// `OperandInfo.GetVarType(AstOperand)`.
    pub fn var_type(&self, operand: AstId) -> Result<AggregateType> {
        let Some(o) = self.as_operand(operand) else {
            fail!("not an operand");
        };
        if o.is_local() {
            Ok(o.var_type)
        } else {
            super::get_var_type(o.kind)
        }
    }

    // ---- setters

    /// `AstOperation.GetSource`.
    pub fn source(&self, operation: AstId, index: usize) -> Result<AstId> {
        self.as_operation(operation)
            .and_then(|o| o.sources.get(index).copied())
            .ok_or_else(|| Error(format!("no source {index}")))
    }

    /// `AstOperation.SetSource`.
    pub fn set_source(&mut self, operation: AstId, index: usize, source: AstId) -> Result<()> {
        let old = self.source(operation, index)?;
        self.remove_use(old, operation);
        self.add_use(source, operation);
        if let AstKind::Operation(o) = &mut self[operation].kind {
            o.sources[index] = source;
        }
        Ok(())
    }

    /// `AstAssignment.Source = value`.
    pub fn set_assignment_source(&mut self, assignment: AstId, source: AstId) -> Result<()> {
        let Some(old) = self.as_assignment(assignment).map(|a| a.source) else {
            fail!("not an assignment");
        };
        self.remove_use(old, assignment);
        self.add_use(source, assignment);
        if let AstKind::Assignment(a) = &mut self[assignment].kind {
            a.source = source;
        }
        Ok(())
    }
}
