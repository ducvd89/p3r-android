//! `AstOptimizer.RemoveEmptyBlocks` for SPIR-V (no else-if). The rest of the optimizer is off in `DebugMode`, which this game's
//! translations always have.

use std::collections::VecDeque;

use super::{Ast, AstId};
use crate::error::{Result, fail};
use crate::types::AstBlockType;

pub fn remove_empty_blocks(ast: &mut Ast, main_block: AstId) -> Result<()> {
    let mut pending = VecDeque::from([main_block]);

    while let Some(block) = pending.pop_front() {
        for node in ast.children(block) {
            if ast.as_block(node).is_some() {
                pending.push_back(node);
            }
        }

        // The main block, or one already removed.
        let Some(parent) = ast[block].parent() else {
            continue;
        };

        if ast.count(block) != 0 {
            continue;
        }

        match ast.block_kind(block) {
            Some(AstBlockType::If) => {
                if let Some(next) = ast.next(block)
                    && ast.block_kind(next) == Some(AstBlockType::Else)
                {
                    let Some(condition) = ast.condition(block) else {
                        fail!("an if without a condition");
                    };
                    let inverse = ast.inverse_cond(condition);
                    ast.turn_into_if(next, inverse)?;
                }
                ast.remove(parent, block)?;
            }
            Some(AstBlockType::Else) => ast.remove(parent, block)?,
            _ => {}
        }
    }
    Ok(())
}
