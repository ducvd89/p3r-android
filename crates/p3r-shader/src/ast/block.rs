//! `AstBlock`: a `LinkedList` of statements threaded through the arena, with the parent of each.

use super::node::{Ast, AstBlock, AstId, AstKind};
use crate::error::{Error, Result, fail};
use crate::types::{AstBlockType, Instruction};

impl Ast {
    /// `new AstBlock(type, condition)`.
    pub fn block(&mut self, kind: AstBlockType, condition: Option<AstId>) -> AstId {
        let id = self.push(AstKind::Block(AstBlock {
            kind,
            condition: None,
            first: None,
            last: None,
            count: 0,
        }));
        if let Some(condition) = condition {
            self.add_use(condition, id);
            if let AstKind::Block(b) = &mut self[id].kind {
                b.condition = Some(condition);
            }
        }
        id
    }

    pub fn block_kind(&self, block: AstId) -> Option<AstBlockType> {
        self.as_block(block).map(|b| b.kind)
    }

    pub fn condition(&self, block: AstId) -> Option<AstId> {
        self.as_block(block)?.condition
    }

    /// `Condition = value`.
    pub fn set_condition(&mut self, block: AstId, value: Option<AstId>) -> Result<()> {
        let old = self.block_ref(block)?.condition;
        if let Some(old) = old {
            self.remove_use(old, block);
        }
        if let Some(value) = value {
            self.add_use(value, block);
        }
        if let AstKind::Block(b) = &mut self[block].kind {
            b.condition = value;
        }
        Ok(())
    }

    pub fn first(&self, block: AstId) -> Option<AstId> {
        self.as_block(block)?.first
    }

    pub fn last(&self, block: AstId) -> Option<AstId> {
        self.as_block(block)?.last
    }

    pub fn count(&self, block: AstId) -> usize {
        self.as_block(block).map_or(0, |b| b.count)
    }

    /// The statements as they are now (`foreach` without changes).
    pub fn children(&self, block: AstId) -> Vec<AstId> {
        let mut out = Vec::with_capacity(self.count(block));
        let mut at = self.first(block);
        while let Some(node) = at {
            out.push(node);
            at = self.next(node);
        }
        out
    }

    fn link(
        &mut self,
        block: AstId,
        prev: Option<AstId>,
        next: Option<AstId>,
        node: AstId,
    ) -> Result<()> {
        self.block_ref(block)?;
        if self[node].parent.is_some() {
            fail!("Node already belongs to a block.");
        }
        self[node].parent = Some(block);
        self[node].prev = prev;
        self[node].next = next;
        if let Some(prev) = prev {
            self[prev].next = Some(node);
        }
        if let Some(next) = next {
            self[next].prev = Some(node);
        }
        if let AstKind::Block(b) = &mut self[block].kind {
            if prev.is_none() {
                b.first = Some(node);
            }
            if next.is_none() {
                b.last = Some(node);
            }
            b.count += 1;
        }
        Ok(())
    }

    /// `Add`.
    pub fn add(&mut self, block: AstId, node: AstId) -> Result<()> {
        let last = self.last(block);
        self.link(block, last, None, node)
    }

    pub fn add_first(&mut self, block: AstId, node: AstId) -> Result<()> {
        let first = self.first(block);
        self.link(block, None, first, node)
    }

    fn check_member(&self, block: AstId, node: AstId) -> Result<()> {
        if self[node].parent != Some(block) {
            fail!("The node is not in the block.");
        }
        Ok(())
    }

    /// `AddBefore(next, node)`.
    pub fn add_before(&mut self, block: AstId, next: AstId, node: AstId) -> Result<()> {
        self.check_member(block, next)?;
        let prev = self[next].prev;
        self.link(block, prev, Some(next), node)
    }

    /// `AddAfter(prev, node)`.
    pub fn add_after(&mut self, block: AstId, prev: AstId, node: AstId) -> Result<()> {
        self.check_member(block, prev)?;
        let next = self[prev].next;
        self.link(block, Some(prev), next, node)
    }

    /// `Remove`.
    pub fn remove(&mut self, block: AstId, node: AstId) -> Result<()> {
        self.check_member(block, node)?;
        let (prev, next) = (self[node].prev.take(), self[node].next.take());
        self[node].parent = None;
        if let Some(prev) = prev {
            self[prev].next = next;
        }
        if let Some(next) = next {
            self[next].prev = prev;
        }
        if let AstKind::Block(b) = &mut self[block].kind {
            if prev.is_none() {
                b.first = next;
            }
            if next.is_none() {
                b.last = prev;
            }
            b.count -= 1;
        }
        Ok(())
    }

    fn combine_condition(&mut self, block: AstId, inst: Instruction, cond: AstId) -> Result<()> {
        let old = self
            .block_ref(block)?
            .condition
            .ok_or_else(|| Error("the block has no condition".into()))?;
        let both = self.op(inst, &[old, cond]);
        self.set_condition(block, Some(both))
    }

    pub fn and_condition(&mut self, block: AstId, cond: AstId) -> Result<()> {
        self.combine_condition(block, Instruction::LogicalAnd, cond)
    }

    pub fn or_condition(&mut self, block: AstId, cond: AstId) -> Result<()> {
        self.combine_condition(block, Instruction::LogicalOr, cond)
    }

    pub fn set_block_kind(&mut self, block: AstId, kind: AstBlockType) -> Result<()> {
        self.block_ref(block)?;
        if let AstKind::Block(b) = &mut self[block].kind {
            b.kind = kind;
        }
        Ok(())
    }

    pub fn turn_into_if(&mut self, block: AstId, cond: AstId) -> Result<()> {
        self.set_condition(block, Some(cond))?;
        self.set_block_kind(block, AstBlockType::If)
    }

    pub fn turn_into_else_if(&mut self, block: AstId) -> Result<()> {
        self.set_block_kind(block, AstBlockType::ElseIf)
    }
}
