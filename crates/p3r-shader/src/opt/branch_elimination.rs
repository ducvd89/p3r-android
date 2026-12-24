//! `BranchElimination.cs`.

use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir};
use crate::types::Instruction;

/// A branch to where the next block, which is only a jump, goes anyway is taken off the block; the caller removes its operation.
pub fn run_pass(ir: &mut Ir, block: BlockId) -> Result<bool> {
    if !ir[block].has_branch() {
        return Ok(false);
    }
    let current = ir[block].last();
    if current.is_some_and(|c| ir[c].is_phi()) {
        fail!("a branch block that ends with a phi");
    }

    let next_block = next(ir, block)?;
    let Some(next) = next_block.and_then(|b| ir[b].first()) else {
        return Ok(false);
    };
    if ir[next].is_phi() || ir[next].inst() != Instruction::Branch {
        return Ok(false);
    }
    let Some(current) = current else {
        fail!("an empty block with a branch");
    };
    if ir[current].dest() != ir[next].dest() {
        return Ok(false);
    }
    ir.set_branch(block, None);
    Ok(true)
}

/// The next block that is not empty.
fn next(ir: &Ir, block: BlockId) -> Result<Option<BlockId>> {
    let mut block = ir[block].next();
    let mut steps = 0usize;
    while let Some(b) = block.filter(|&b| ir[b].count() == 0) {
        if ir[b].has_branch() {
            fail!("Found a bogus empty block that \"ends with a branch\".");
        }
        block = ir[b].next();
        steps += 1;
        if steps > ir.block_count() {
            fail!("empty blocks in a ring");
        }
    }
    Ok(block)
}
