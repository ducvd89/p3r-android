//! `INode`: `Operation`, `TextureOperation`, `CommentNode` and `PhiNode`. The C#'s setters are methods of `Ir`, as they change the
//! operands' `AsgOp` and `UseOps` too.

use super::{BlockId, Ir, OpId, OperandId};
use crate::error::{Error, Result, fail};
use crate::types::{
    Instruction, SamplerType, SetBindingPair, StorageKind, TextureFlags, TextureFormat,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureData {
    pub sampler_type: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureFlags,
    pub set: i32,
    pub binding: i32,
    pub sampler_set: i32,
    pub sampler_binding: i32,
}

#[derive(Debug)]
pub enum NodeKind {
    Operation,
    /// `CommentNode`; the text is `Ir::comment_text`.
    Comment(u32),
    Texture(TextureData),
    /// `PhiNode`: the block of each source, in the order of the sources.
    Phi(Vec<BlockId>),
}

pub struct Node {
    inst: Instruction,
    pub storage_kind: StorageKind,
    pub force_precise: bool,
    /// `Index`.
    pub index: i32,
    pub global_vector_count: i32,
    pub global_vector_word: i32,
    pub global_vector_group: i32,
    pub kind: NodeKind,
    pub(super) dests: Vec<Option<OperandId>>,
    // A source is only null between `SetSource(i, null)` and the removal of the node or the source.
    pub(super) sources: Vec<Option<OperandId>>,
    // The list the node is in: a `LinkedListNode`.
    pub(super) block: Option<BlockId>,
    pub(super) prev: Option<OpId>,
    pub(super) next: Option<OpId>,
}

impl Node {
    /// `Inst`. A phi has none (`Instruction(0)`).
    pub fn inst(&self) -> Instruction {
        self.inst
    }

    pub fn dests_count(&self) -> usize {
        self.dests.len()
    }

    pub fn sources_count(&self) -> usize {
        self.sources.len()
    }

    /// `Dest`: the first one, or null.
    pub fn dest(&self) -> Option<OperandId> {
        self.dests.first().copied().flatten()
    }

    /// `GetDest`; also `None` past the end.
    pub fn get_dest(&self, index: usize) -> Option<OperandId> {
        self.dests.get(index).copied().flatten()
    }

    /// `GetSource`; also `None` past the end.
    pub fn get_source(&self, index: usize) -> Option<OperandId> {
        self.sources.get(index).copied().flatten()
    }

    /// `GetSource` where the C# goes on to use the operand: its exception is the error.
    pub fn src(&self, index: usize) -> Result<OperandId> {
        self.get_source(index)
            .ok_or_else(|| Error(format!("{:?} has no source {index}", self.inst)))
    }

    pub fn dests(&self) -> &[Option<OperandId>] {
        &self.dests
    }

    pub fn sources(&self) -> &[Option<OperandId>] {
        &self.sources
    }

    /// `node.Value is PhiNode`; everything else is `is Operation`.
    pub fn is_phi(&self) -> bool {
        matches!(self.kind, NodeKind::Phi(_))
    }

    pub fn texture(&self) -> Option<&TextureData> {
        match &self.kind {
            NodeKind::Texture(t) => Some(t),
            _ => None,
        }
    }

    pub fn texture_mut(&mut self) -> Option<&mut TextureData> {
        match &mut self.kind {
            NodeKind::Texture(t) => Some(t),
            _ => None,
        }
    }

    /// The block of a phi's source.
    pub fn phi_block(&self, index: usize) -> Option<BlockId> {
        match &self.kind {
            NodeKind::Phi(blocks) => blocks.get(index).copied(),
            _ => None,
        }
    }

    /// `node.Next` of the `LinkedListNode`; `None` outside a list.
    pub fn next(&self) -> Option<OpId> {
        self.next
    }

    pub fn previous(&self) -> Option<OpId> {
        self.prev
    }

    /// `node.List`'s block.
    pub fn block(&self) -> Option<BlockId> {
        self.block
    }
}

impl Ir {
    /// A node with nothing registered at its operands: for the constructors and for reading a dump.
    pub(super) fn push_node(
        &mut self,
        inst: Instruction,
        kind: NodeKind,
        dests: Vec<Option<OperandId>>,
        sources: Vec<Option<OperandId>>,
    ) -> OpId {
        let id = OpId::next(self.nodes.len());
        self.nodes.push(Node {
            inst,
            storage_kind: StorageKind::None,
            force_precise: false,
            index: 0,
            global_vector_count: 0,
            global_vector_word: 0,
            global_vector_group: 0,
            kind,
            dests,
            sources,
            block: None,
            prev: None,
            next: None,
        });
        id
    }

    /// The private constructor every other one starts with: it registers the uses.
    fn with_sources(&mut self, inst: Instruction, sources: &[OperandId]) -> OpId {
        let list = sources.iter().map(|&s| Some(s)).collect();
        let op = self.push_node(inst, NodeKind::Operation, Vec::new(), list);
        for &source in sources {
            self.add_use_if_local(source, op);
        }
        op
    }

    /// `new Operation(inst, dest, sources)`: `AsgOp` is set on `dest` whatever its type.
    pub fn new_op(
        &mut self,
        inst: Instruction,
        dest: Option<OperandId>,
        sources: &[OperandId],
    ) -> OpId {
        let op = self.with_sources(inst, sources);
        if let Some(dest) = dest {
            self[dest].asg_op = Some(op);
            self[op].dests = vec![Some(dest)];
        }
        op
    }

    /// `new Operation(inst, storageKind, dest, sources)`.
    pub fn new_op_storage(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        dest: Option<OperandId>,
        sources: &[OperandId],
    ) -> OpId {
        let op = self.new_op(inst, dest, sources);
        self[op].storage_kind = storage_kind;
        op
    }

    /// `new Operation(inst, index, dest, sources)` with one destination.
    pub fn new_op_index(
        &mut self,
        inst: Instruction,
        index: i32,
        dest: Option<OperandId>,
        sources: &[OperandId],
    ) -> OpId {
        let op = self.new_op(inst, dest, sources);
        self[op].index = index;
        op
    }

    /// `new Operation(inst, index, Operand[] dests, sources)`: `AsgOp` is set on locals only.
    pub fn new_op_multi(
        &mut self,
        inst: Instruction,
        index: i32,
        dests: &[Option<OperandId>],
        sources: &[OperandId],
    ) -> OpId {
        let op = self.with_sources(inst, sources);
        self[op].index = index;
        self[op].dests = dests.to_vec();
        for &dest in dests.iter().flatten() {
            self.set_asg_op_if_local(dest, Some(op));
        }
        op
    }

    /// `new TextureOperation(...)`: the sampler set and binding start at -1.
    #[allow(clippy::too_many_arguments)]
    pub fn new_texture_op(
        &mut self,
        inst: Instruction,
        sampler_type: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set: i32,
        binding: i32,
        comp_index: i32,
        dests: &[Option<OperandId>],
        sources: &[OperandId],
    ) -> OpId {
        let op = self.new_op_multi(inst, comp_index, dests, sources);
        self[op].kind = NodeKind::Texture(TextureData {
            sampler_type,
            format,
            flags,
            set,
            binding,
            sampler_set: -1,
            sampler_binding: -1,
        });
        op
    }

    /// `new CommentNode(comment)`.
    pub fn new_comment(&mut self, comment: impl Into<String>) -> OpId {
        let text = self.comments.len() as u32;
        self.comments.push(comment.into());
        self.push_node(
            Instruction::Comment,
            NodeKind::Comment(text),
            Vec::new(),
            Vec::new(),
        )
    }

    pub fn comment_text(&self, op: OpId) -> Option<&str> {
        match self[op].kind {
            NodeKind::Comment(text) => self.comments.get(text as usize).map(String::as_str),
            _ => None,
        }
    }

    /// `new PhiNode(dest)`.
    pub fn new_phi(&mut self, dest: OperandId) -> OpId {
        let op = self.push_node(
            Instruction(0),
            NodeKind::Phi(Vec::new()),
            vec![Some(dest)],
            Vec::new(),
        );
        self[dest].asg_op = Some(op);
        op
    }

    /// `PhiNode.AddSource`: a block already there is ignored.
    pub fn phi_add_source(&mut self, phi: OpId, block: BlockId, operand: OperandId) -> Result<()> {
        let NodeKind::Phi(blocks) = &mut self[phi].kind else {
            fail!("not a phi node");
        };
        if !blocks.contains(&block) {
            blocks.push(block);
            self.add_use_if_local(operand, phi);
            self[phi].sources.push(Some(operand));
        }
        Ok(())
    }

    /// `Dest = value`: replaces the whole destination array (of a phi: its destination); the old destination keeps its `AsgOp`.
    pub fn assign_dest(&mut self, op: OpId, value: Option<OperandId>) {
        if let Some(value) = value {
            self.set_asg_op_if_local(value, Some(op));
        }
        self[op].dests = match value {
            Some(value) => vec![Some(value)],
            // A phi's `DestsCount` is 0 with a null destination, like an operation's.
            None => Vec::new(),
        };
    }

    /// `SetDest`.
    pub fn set_dest(&mut self, op: OpId, index: usize, dest: Option<OperandId>) -> Result<()> {
        let Some(&old) = self[op].dests.get(index) else {
            fail!("no destination {index}");
        };
        if let Some(old) = old {
            self.set_asg_op_if_local(old, None);
        }
        if let Some(dest) = dest {
            self.set_asg_op_if_local(dest, Some(op));
        }
        self[op].dests[index] = dest;
        Ok(())
    }

    /// `SetSource`, of an operation or a phi: the old use is removed, then the new one added, even when both are the same operand (which
    /// can move it in the set).
    pub fn set_source(&mut self, op: OpId, index: usize, source: Option<OperandId>) -> Result<()> {
        let Some(&old) = self[op].sources.get(index) else {
            fail!("no source {index}");
        };
        if let Some(old) = old {
            self.remove_use_if_local(old, op);
        }
        if let Some(source) = source {
            self.add_use_if_local(source, op);
        }
        self[op].sources[index] = source;
        Ok(())
    }

    /// `AppendDests`.
    pub fn append_dests(&mut self, op: OpId, operands: &[Option<OperandId>]) {
        for &dest in operands {
            if let Some(dest) = dest {
                self.set_asg_op_if_local(dest, Some(op));
            }
            self[op].dests.push(dest);
        }
    }

    /// `AppendSources`.
    pub fn append_sources(&mut self, op: OpId, operands: &[OperandId]) {
        for &source in operands {
            self.add_use_if_local(source, op);
            self[op].sources.push(Some(source));
        }
    }

    /// `InsertSource`.
    pub fn insert_source(
        &mut self,
        op: OpId,
        index: usize,
        source: Option<OperandId>,
    ) -> Result<()> {
        if index > self[op].sources.len() {
            fail!("cannot insert source {index}");
        }
        if let Some(source) = source {
            self.add_use_if_local(source, op);
        }
        self[op].sources.insert(index, source);
        Ok(())
    }

    /// `RemoveSource`.
    pub fn remove_source(&mut self, op: OpId, index: usize) -> Result<()> {
        self.set_source(op, index, None)?;
        self[op].sources.remove(index);
        Ok(())
    }

    pub fn turn_into_copy(&mut self, op: OpId, source: OperandId) {
        self.turn_into(op, Instruction::Copy, source);
    }

    /// `TurnInto`: every old use goes first, then the new one comes.
    pub fn turn_into(&mut self, op: OpId, inst: Instruction, source: OperandId) {
        self[op].inst = inst;
        for index in 0..self[op].sources.len() {
            if let Some(old) = self[op].sources[index] {
                self.remove_use_if_local(old, op);
            }
        }
        self.add_use_if_local(source, op);
        self[op].sources = vec![Some(source)];
    }

    pub fn turn_double_into_float(&mut self, op: OpId) {
        let inst = self[op].inst;
        self[op].inst = if inst & !Instruction::Mask == Instruction::FP64 {
            (inst & Instruction::Mask) | Instruction::FP32
        } else {
            match inst {
                Instruction::ConvertFP32ToFP64 | Instruction::ConvertFP64ToFP32 => {
                    Instruction::Copy
                }
                Instruction::ConvertFP64ToS32 => Instruction::ConvertFP32ToS32,
                Instruction::ConvertFP64ToU32 => Instruction::ConvertFP32ToU32,
                Instruction::ConvertS32ToFP64 => Instruction::ConvertS32ToFP32,
                Instruction::ConvertU32ToFP64 => Instruction::ConvertU32ToFP32,
                other => other,
            }
        };
    }

    fn texture_data(&mut self, op: OpId) -> Result<&mut TextureData> {
        match &mut self[op].kind {
            NodeKind::Texture(t) => Ok(t),
            _ => fail!("not a texture operation"),
        }
    }

    /// `TurnIntoArray` (both overloads).
    pub fn turn_into_array(
        &mut self,
        op: OpId,
        texture: SetBindingPair,
        sampler: Option<SetBindingPair>,
    ) -> Result<()> {
        let data = self.texture_data(op)?;
        data.flags &= !TextureFlags::Bindless;
        data.set = texture.set_index;
        data.binding = texture.binding;
        if let Some(sampler) = sampler {
            data.sampler_set = sampler.set_index;
            data.sampler_binding = sampler.binding;
        }
        Ok(())
    }

    /// `SetBinding`: a bindless operation loses its handle source.
    pub fn set_binding(&mut self, op: OpId, pair: SetBindingPair) -> Result<()> {
        if self
            .texture_data(op)?
            .flags
            .intersects(TextureFlags::Bindless)
        {
            self.texture_data(op)?.flags &= !TextureFlags::Bindless;
            self.remove_source(op, 0)?;
        }
        let data = self.texture_data(op)?;
        data.set = pair.set_index;
        data.binding = pair.binding;
        Ok(())
    }

    pub fn set_lod_level_flag(&mut self, op: OpId) -> Result<()> {
        self.texture_data(op)?.flags |= TextureFlags::LodLevel;
        Ok(())
    }
}
