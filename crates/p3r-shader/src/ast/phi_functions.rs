//! `PhiFunctions.Remove`: every phi becomes a copy to a temporary at the end of each source block and one from it where the phi was.

use crate::error::{Error, Result};
use crate::ir::{BlockId, Ir};
use crate::types::Instruction;

pub fn remove(ir: &mut Ir, blocks: &[BlockId]) -> Result<()> {
    for &block in blocks {
        let mut node = ir[block].first();
        while let Some(phi) = node {
            let next = ir[phi].next();
            if !ir[phi].is_phi() {
                node = next;
                continue;
            }
            let temp = ir.local();
            for index in 0..ir[phi].sources_count() {
                let src = ir[phi].src(index)?;
                let src_block = ir[phi]
                    .phi_block(index)
                    .ok_or_else(|| Error("a phi source without a block".into()))?;
                let copy = ir.new_op(Instruction::Copy, Some(temp), &[src]);
                ir.append(src_block, copy);
            }
            let dest = ir[phi].dest();
            let copy = ir.new_op(Instruction::Copy, dest, &[temp]);
            ir.add_after(phi, copy);
            node = ir[copy].next();
            ir.remove(phi);
        }
    }
    Ok(())
}
