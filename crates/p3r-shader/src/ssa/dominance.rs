//! `Translation/Dominance.cs` (Cooper, Harvey and Kennedy).

use crate::error::{Error, Result, fail};
use crate::ir::{BlockId, ControlFlowGraph, Ir};

fn post_order(ir: &Ir, cfg: &ControlFlowGraph, block: BlockId) -> Result<i32> {
    usize::try_from(ir[block].index)
        .ok()
        .and_then(|i| cfg.post_order_map.get(i))
        .copied()
        .ok_or_else(|| Error("block index out of range".into()))
}

fn idom(ir: &Ir, block: BlockId) -> Result<BlockId> {
    ir[block]
        .immediate_dominator
        .ok_or_else(|| Error("block without an immediate dominator".into()))
}

fn intersect(
    ir: &Ir,
    cfg: &ControlFlowGraph,
    mut block1: BlockId,
    mut block2: BlockId,
) -> Result<BlockId> {
    // A block that is its own dominator and is not the other one would loop for ever (the C# would too).
    let mut steps = 0usize;
    while block1 != block2 {
        while post_order(ir, cfg, block1)? < post_order(ir, cfg, block2)? {
            block1 = idom(ir, block1)?;
            steps += 1;
            if steps > 4 * cfg.blocks.len() + 4 {
                fail!("dominator walk does not end");
            }
        }
        while post_order(ir, cfg, block2)? < post_order(ir, cfg, block1)? {
            block2 = idom(ir, block2)?;
            steps += 1;
            if steps > 4 * cfg.blocks.len() + 4 {
                fail!("dominator walk does not end");
            }
        }
        steps += 1;
        if steps > 8 * cfg.blocks.len() + 8 {
            fail!("dominator walk does not end");
        }
    }
    Ok(block1)
}

pub fn find_dominators(ir: &mut Ir, cfg: &ControlFlowGraph) -> Result<()> {
    let Some(&entry) = cfg.blocks.first() else {
        fail!("a control flow graph without blocks");
    };
    ir[entry].immediate_dominator = Some(entry);

    loop {
        let mut modified = false;
        // All but the last in post order, which is the entry.
        for index in (0..cfg.post_order_blocks.len().saturating_sub(1)).rev() {
            let block = cfg.post_order_blocks[index];
            let mut new_idom = None;
            for p in 0..ir[block].predecessors.len() {
                let predecessor = ir[block].predecessors[p];
                if ir[predecessor].immediate_dominator.is_some() {
                    new_idom = Some(match new_idom {
                        Some(new_idom) => intersect(ir, cfg, predecessor, new_idom)?,
                        None => predecessor,
                    });
                }
            }
            if ir[block].immediate_dominator != new_idom {
                ir[block].immediate_dominator = new_idom;
                modified = true;
            }
        }
        if !modified {
            return Ok(());
        }
    }
}

pub fn find_dominance_frontiers(ir: &mut Ir, blocks: &[BlockId]) -> Result<()> {
    for &block in blocks {
        if ir[block].predecessors.len() < 2 {
            continue;
        }
        for p in 0..ir[block].predecessors.len() {
            let mut current = Some(ir[block].predecessors[p]);
            let mut steps = 0usize;
            while current != ir[block].immediate_dominator {
                let Some(at) = current else {
                    fail!("block without an immediate dominator");
                };
                ir[at].dominance_frontiers.insert(block);
                current = ir[at].immediate_dominator;
                steps += 1;
                if steps > blocks.len() + 1 {
                    fail!("dominator walk does not end");
                }
            }
        }
    }
    Ok(())
}
