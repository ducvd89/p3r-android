//! `BasicBlock` (its `LinkedList` of nodes is threaded through the arena) and `Function`.
//!
//! A node is in at most one list. As with .NET's `LinkedListNode`, a removed node has no next or previous one: a loop that removes or
//! replaces takes `next` first.

use super::{BlockId, Ir, OpId};
use crate::net_map::NetSet;
use crate::types::Instruction;

pub struct Block {
    pub index: i32,
    next: Option<BlockId>,
    branch: Option<BlockId>,
    pub predecessors: Vec<BlockId>,
    pub dominance_frontiers: NetSet<BlockId>,
    pub immediate_dominator: Option<BlockId>,
    first: Option<OpId>,
    last: Option<OpId>,
    count: usize,
}

impl Block {
    /// `Next`.
    pub fn next(&self) -> Option<BlockId> {
        self.next
    }

    /// `Branch`.
    pub fn branch(&self) -> Option<BlockId> {
        self.branch
    }

    pub fn has_branch(&self) -> bool {
        self.branch.is_some()
    }

    pub fn reachable(&self) -> bool {
        self.index == 0 || !self.predecessors.is_empty()
    }

    /// `Operations.First`.
    pub fn first(&self) -> Option<OpId> {
        self.first
    }

    /// `Operations.Last`, and `GetLastOp`.
    pub fn last(&self) -> Option<OpId> {
        self.last
    }

    /// `Operations.Count`.
    pub fn count(&self) -> usize {
        self.count
    }
}

#[derive(Clone, Debug)]
pub struct Function {
    pub blocks: Vec<BlockId>,
    pub name: String,
    pub returns_value: bool,
    pub in_arguments_count: i32,
    pub out_arguments_count: i32,
}

impl Ir {
    /// `new BasicBlock()` / `new BasicBlock(index)`.
    pub fn new_block(&mut self, index: i32) -> BlockId {
        let id = BlockId::next(self.blocks.len());
        self.blocks.push(Block {
            index,
            next: None,
            branch: None,
            predecessors: Vec::new(),
            dominance_frontiers: NetSet::new(),
            immediate_dominator: None,
            first: None,
            last: None,
            count: 0,
        });
        id
    }

    fn add_successor(&mut self, block: BlockId, old: Option<BlockId>, new: Option<BlockId>) {
        if let Some(old) = old {
            let list = &mut self[old].predecessors;
            if let Some(at) = list.iter().position(|&p| p == block) {
                list.remove(at);
            }
        }
        if let Some(new) = new {
            self[new].predecessors.push(block);
        }
    }

    /// `Next = value`: the predecessor lists follow.
    pub fn set_next(&mut self, block: BlockId, value: Option<BlockId>) {
        let old = self[block].next;
        self.add_successor(block, old, value);
        self[block].next = value;
    }

    /// `Branch = value`.
    pub fn set_branch(&mut self, block: BlockId, value: Option<BlockId>) {
        let old = self[block].branch;
        self.add_successor(block, old, value);
        self[block].branch = value;
    }

    /// The successors as a dump holds them, leaving the predecessor lists alone.
    pub(super) fn set_successors_raw(
        &mut self,
        block: BlockId,
        next: Option<BlockId>,
        branch: Option<BlockId>,
    ) {
        self[block].next = next;
        self[block].branch = branch;
    }

    fn link(&mut self, block: BlockId, prev: Option<OpId>, next: Option<OpId>, op: OpId) {
        debug_assert!(self[op].block.is_none(), "the node is in a list already");
        self[op].block = Some(block);
        self[op].prev = prev;
        self[op].next = next;
        match prev {
            Some(prev) => self[prev].next = Some(op),
            None => self[block].first = Some(op),
        }
        match next {
            Some(next) => self[next].prev = Some(op),
            None => self[block].last = Some(op),
        }
        self[block].count += 1;
    }

    /// `Operations.AddFirst`.
    pub fn add_first(&mut self, block: BlockId, op: OpId) -> OpId {
        let first = self[block].first;
        self.link(block, None, first, op);
        op
    }

    /// `Operations.AddLast`.
    pub fn add_last(&mut self, block: BlockId, op: OpId) -> OpId {
        let last = self[block].last;
        self.link(block, last, None, op);
        op
    }

    /// `node.List.AddBefore(node, op)`; returns `op`, the new node. `node` has to be in a list.
    pub fn add_before(&mut self, node: OpId, op: OpId) -> OpId {
        let Some(block) = self[node].block else {
            debug_assert!(false, "the node is in no list");
            return op;
        };
        let prev = self[node].prev;
        self.link(block, prev, Some(node), op);
        op
    }

    /// `node.List.AddAfter(node, op)`; returns `op`.
    pub fn add_after(&mut self, node: OpId, op: OpId) -> OpId {
        let Some(block) = self[node].block else {
            debug_assert!(false, "the node is in no list");
            return op;
        };
        let next = self[node].next;
        self.link(block, Some(node), next, op);
        op
    }

    /// `node.List.Remove(node)`: the list only; uses and `AsgOp` stay.
    pub fn remove(&mut self, op: OpId) {
        let Some(block) = self[op].block.take() else {
            debug_assert!(false, "the node is in no list");
            return;
        };
        let (prev, next) = (self[op].prev.take(), self[op].next.take());
        match prev {
            Some(prev) => self[prev].next = next,
            None => self[block].first = next,
        }
        match next {
            Some(next) => self[next].prev = prev,
            None => self[block].last = prev,
        }
        self[block].count -= 1;
    }

    /// The block's list as it is now, for a loop that does not follow changes (`foreach` without any).
    pub fn ops(&self, block: BlockId) -> Vec<OpId> {
        let mut out = Vec::with_capacity(self[block].count);
        let mut at = self[block].first;
        while let Some(op) = at {
            out.push(op);
            at = self[op].next;
        }
        out
    }

    /// `BasicBlock.Append`: before a final control flow operation.
    pub fn append(&mut self, block: BlockId, op: OpId) {
        match self[block].last {
            Some(last)
                if !self[last].is_phi()
                    && matches!(
                        self[last].inst(),
                        Instruction::Branch
                            | Instruction::BranchIfFalse
                            | Instruction::BranchIfTrue
                            | Instruction::Discard
                            | Instruction::Return
                    ) =>
            {
                self.add_before(last, op);
            }
            _ => {
                self.add_last(block, op);
            }
        }
    }
}
