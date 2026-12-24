//! `Translation/ControlFlowGraph.cs`.

use std::collections::{HashMap, HashSet};

use super::{BlockId, Ir, OpId};
use crate::error::{Error, Result, fail};
use crate::types::Instruction;

pub struct ControlFlowGraph {
    pub blocks: Vec<BlockId>,
    pub post_order_blocks: Vec<BlockId>,
    /// By block index.
    pub post_order_map: Vec<i32>,
}

impl ControlFlowGraph {
    pub fn new(ir: &Ir, blocks: Vec<BlockId>) -> Result<Self> {
        let Some(&entry) = blocks.first() else {
            fail!("a control flow graph without blocks");
        };
        // Both only looked up.
        let mut visited = HashSet::from([entry]);
        let mut stack = vec![entry];
        let mut post_order_blocks = Vec::with_capacity(blocks.len());
        let mut post_order_map = vec![0; blocks.len()];

        while let Some(block) = stack.pop() {
            let (next, branch) = (ir[block].next(), ir[block].branch());
            if let Some(next) = next.filter(|&n| visited.insert(n)) {
                stack.push(block);
                stack.push(next);
            } else if let Some(branch) = branch.filter(|&b| visited.insert(b)) {
                stack.push(block);
                stack.push(branch);
            } else {
                let slot = usize::try_from(ir[block].index)
                    .ok()
                    .and_then(|i| post_order_map.get_mut(i))
                    .ok_or_else(|| Error("block index out of range".into()))?;
                *slot = post_order_blocks.len() as i32;
                post_order_blocks.push(block);
            }
        }

        Ok(Self {
            blocks,
            post_order_blocks,
            post_order_map,
        })
    }

    /// `Create`: the linear operations of a function cut into blocks; unreachable ones are dropped.
    pub fn create(ir: &mut Ir, operations: &[OpId]) -> Result<Self> {
        let mut builder = Builder {
            labels: HashMap::new(),
            blocks: Vec::new(),
            current: None,
        };
        let mut needs_new_block = true;

        for &operation in operations {
            let inst = ir[operation].inst();
            if inst == Instruction::MarkLabel {
                let Some(label) = ir[operation].dest() else {
                    fail!("a label mark without a label");
                };
                if let Some(&next) = builder.labels.get(&label) {
                    ir[next].index = builder.blocks.len() as i32;
                    builder.blocks.push(next);
                    builder.next_block(ir, next);
                } else {
                    let block = builder.new_next_block(ir);
                    builder.labels.insert(label, block);
                }
            } else {
                let current = match builder.current {
                    Some(current) if !needs_new_block => current,
                    _ if needs_new_block => builder.new_next_block(ir),
                    _ => fail!("an operation outside a block"),
                };
                ir.add_last(current, operation);
            }

            needs_new_block = matches!(
                inst,
                Instruction::Branch | Instruction::BranchIfTrue | Instruction::BranchIfFalse
            );

            if needs_new_block {
                let (Some(label), Some(current)) = (ir[operation].dest(), builder.current) else {
                    fail!("a branch without a label");
                };
                let target = *builder
                    .labels
                    .entry(label)
                    .or_insert_with(|| ir.new_block(0));
                ir.set_branch(current, Some(target));
            }
        }

        // Remove unreachable blocks.
        let mut blocks = builder.blocks;
        loop {
            let mut has_unreachable = false;
            let mut at = 1;
            while at < blocks.len() {
                let block = blocks[at];
                if ir[block].predecessors.is_empty() {
                    ir.set_next(block, None);
                    ir.set_branch(block, None);
                    blocks.remove(at);
                    has_unreachable = true;
                } else {
                    ir[block].index = at as i32;
                    at += 1;
                }
            }
            if !has_unreachable {
                break;
            }
        }

        Self::new(ir, blocks)
    }
}

struct Builder {
    // Only looked up.
    labels: HashMap<super::OperandId, BlockId>,
    blocks: Vec<BlockId>,
    current: Option<BlockId>,
}

impl Builder {
    fn next_block(&mut self, ir: &mut Ir, next: BlockId) {
        if let Some(current) = self.current {
            let ends = ir[current].last().is_some_and(|last| {
                matches!(
                    ir[last].inst(),
                    Instruction::Branch | Instruction::Discard | Instruction::Return
                )
            });
            if !ends {
                ir.set_next(current, Some(next));
            }
        }
        self.current = Some(next);
    }

    fn new_next_block(&mut self, ir: &mut Ir) -> BlockId {
        let block = ir.new_block(self.blocks.len() as i32);
        self.blocks.push(block);
        self.next_block(ir, block);
        block
    }
}
