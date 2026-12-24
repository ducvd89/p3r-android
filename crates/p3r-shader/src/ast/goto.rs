//! `GotoElimination`: a modified version of the algorithm of "Taming Control Flow: A Structured Approach to Eliminating Goto
//! Statements". Every `InverseCond` is made where the C# makes it, even when the node ends up in no block: it is a use of the flag.

use std::collections::HashSet;

use super::context::GotoStatement;
use super::{Ast, AstId};
use crate::error::{Error, Result, fail};
use crate::types::{AstBlockType, Instruction};

pub fn eliminate(ast: &mut Ast, mut gotos: Vec<GotoStatement>) -> Result<()> {
    for index in (0..gotos.len()).rev() {
        let mut stmt = gotos[index];

        let mut g_block = parent_block(ast, stmt.goto)?;
        let mut l_block = parent_block(ast, stmt.label)?;

        let mut g_level = level(ast, g_block);
        let mut l_level = level(ast, l_block);

        if indirectly_related(ast, g_block, l_block, g_level, l_level) {
            let mut dr_block = g_block;
            let mut dr_level = g_level;

            loop {
                dr_block = parent(ast, dr_block)?;
                dr_level -= 1;
                if directly_related(ast, dr_block, l_block, dr_level, l_level) {
                    break;
                }
            }

            move_outward(ast, &gotos, index, &stmt, g_level, dr_level)?;

            g_block = dr_block;
            g_level = dr_level;

            if let Some(else_block) = ast.previous(stmt.goto)
                && ast.block_kind(else_block) == Some(AstBlockType::Else)
            {
                // The label may have been enclosed in an else block: then the block and level change, and it is a loop when the
                // label is now before the goto because of the new else block.
                l_block = parent_block(ast, stmt.label)?;
                l_level = level(ast, l_block);

                if !indirectly_related(ast, else_block, l_block, g_level + 1, l_level) {
                    stmt.is_loop = true;
                }
            }
        }

        if directly_related(ast, g_block, l_block, g_level, l_level) {
            if g_level > l_level {
                move_outward(ast, &gotos, index, &stmt, g_level, l_level)?;
            } else {
                if stmt.is_loop {
                    lift(ast, &mut stmt)?;
                }
                move_inward(ast, &stmt)?;
            }
        }

        g_block = parent_block(ast, stmt.goto)?;

        if stmt.is_loop {
            enclose_do_while(ast, &stmt, g_block, stmt.label)?;
        } else {
            let cond = condition(ast, &stmt)?;
            let next = ast.next(stmt.goto);
            enclose(
                ast,
                g_block,
                AstBlockType::If,
                Some(cond),
                next,
                Some(stmt.label),
            )?;
        }

        ast.remove(g_block, stmt.goto)?;
        gotos[index] = stmt;
    }
    Ok(())
}

/// `GotoStatement.Condition`.
fn condition(ast: &Ast, stmt: &GotoStatement) -> Result<AstId> {
    ast.as_assignment(stmt.label)
        .map(|a| a.destination)
        .ok_or_else(|| Error("a label that is not an assignment".into()))
}

/// `GotoStatement.IsUnconditional`.
fn is_unconditional(ast: &Ast, stmt: &GotoStatement) -> bool {
    ast.as_operation(stmt.goto)
        .is_some_and(|o| o.inst == Instruction::Branch)
}

fn parent(ast: &Ast, node: AstId) -> Result<AstId> {
    ast[node]
        .parent()
        .ok_or_else(|| Error("a node without a parent".into()))
}

fn indirectly_related(ast: &Ast, l: AstId, r: AstId, l_level: i32, r_level: i32) -> bool {
    !(l == r || directly_related(ast, l, r, l_level, r_level))
}

fn directly_related(ast: &Ast, l: AstId, r: AstId, l_level: i32, r_level: i32) -> bool {
    // With equal levels they are siblings or indirectly related.
    if l_level == r_level {
        return false;
    }

    let (mut block, mut block_level, other, other_level) = if l_level > r_level {
        (Some(l), l_level, r, r_level)
    } else {
        (Some(r), r_level, l, l_level)
    };

    while block_level >= other_level {
        if block == Some(other) {
            return true;
        }
        block = block.and_then(|b| ast[b].parent());
        block_level -= 1;
    }
    false
}

fn lift(ast: &mut Ast, stmt: &mut GotoStatement) -> Result<()> {
    let block = parent_block(ast, stmt.goto)?;
    let label_block = parent_block(ast, stmt.label)?;
    let path = backwards_path(ast, block, label_block)?;

    let Some(&last) = path.last() else {
        fail!("Index was outside the bounds of the array.");
    };
    let mut loop_first_stmt = last;

    if ast.block_kind(loop_first_stmt) == Some(AstBlockType::Else) {
        let previous = ast.previous(loop_first_stmt);
        match previous {
            Some(p) if ast.block_kind(p) == Some(AstBlockType::If) => loop_first_stmt = p,
            _ => fail!("Found an else without a matching if."),
        }
    }

    let Some(new_block) = enclose_do_while(ast, stmt, block, loop_first_stmt)? else {
        fail!("no loop to lift into");
    };

    ast.remove(block, stmt.goto)?;
    ast.add_first(new_block, stmt.goto)?;

    stmt.is_loop = false;
    Ok(())
}

fn move_outward(
    ast: &mut Ast,
    gotos: &[GotoStatement],
    index: usize,
    stmt: &GotoStatement,
    mut g_level: i32,
    l_level: i32,
) -> Result<()> {
    let origin = parent_block(ast, stmt.goto)?;
    let mut block = origin;

    // A loop around the goto, below the block that is directly related to the label, needs a break.
    let mut loop_block = origin;
    let mut loop_level = g_level;

    while loop_level > l_level {
        let child = loop_block;
        loop_block = parent(ast, loop_block)?;
        loop_level -= 1;

        if ast.block_kind(child) == Some(AstBlockType::DoWhile) {
            enclose_single_inst(ast, stmt, Instruction::LoopBreak)?;
            ast.remove(block, stmt.goto)?;
            ast.add_after(loop_block, child, stmt.goto)?;
            block = loop_block;
            g_level = loop_level;
        }
    }

    // Ifs to skip the parts that the goto must not execute.
    let try_insert_else =
        is_unconditional(ast, stmt) && ast.block_kind(origin) == Some(AstBlockType::If);

    while g_level > l_level {
        let cond = condition(ast, stmt)?;
        let next = ast.next(stmt.goto);
        enclose(ast, block, AstBlockType::If, Some(cond), next, None)?;

        ast.remove(block, stmt.goto)?;

        let mut child = block;

        // The goto cannot go between an if and its else: it goes after the else.
        if let Some(else_block) = ast.next(child)
            && ast.block_kind(else_block) == Some(AstBlockType::Else)
        {
            child = else_block;
        }

        block = parent(ast, block)?;
        ast.add_after(block, child, stmt.goto)?;
        g_level -= 1;

        if try_insert_else && child == origin {
            let l_block = parent_block(ast, stmt.label)?;
            let last = (block == l_block && !stmt.is_loop).then_some(stmt.label);

            // Without the else, what follows goes in an if (above), which a goto can jump into. Into an else it can only with a
            // loop around the if and the else.
            let next = ast.next(stmt.goto);
            let new_block = if has_goto_into(ast, gotos, index, child, block, next, last) {
                None
            } else {
                let next = ast.next(stmt.goto);
                enclose(ast, block, AstBlockType::Else, None, next, last)?
            };

            if let Some(new_block) = new_block {
                ast.remove(block, stmt.goto)?;
                ast.add_after(block, new_block, stmt.goto)?;
            }
        }
    }
    Ok(())
}

/// Whether the goto at `index`, or one not yet eliminated inside `source`, has its label among `block`'s statements from `first` up to
/// `last`.
fn has_goto_into(
    ast: &Ast,
    gotos: &[GotoStatement],
    index: usize,
    source: AstId,
    block: AstId,
    first: Option<AstId>,
    last: Option<AstId>,
) -> bool {
    // Only looked up.
    let mut range = HashSet::new();
    let mut node = first;
    while node != last {
        let Some(at) = node else { break };
        range.insert(at);
        node = ast.next(at);
    }

    // Gotos are in program order, and those not yet eliminated have not moved: the ones inside `source` come right before this one.
    let mut other = Some(index);
    while let Some(o) = other {
        if o != index && !is_inside(ast, gotos[o].goto, source) {
            break;
        }

        let mut label = Some(gotos[o].label);
        while let Some(l) = label {
            if ast[l].parent() == Some(block) {
                break;
            }
            label = ast[l].parent();
        }

        if label.is_some_and(|l| range.contains(&l)) {
            return true;
        }
        other = o.checked_sub(1);
    }
    false
}

fn is_inside(ast: &Ast, node: AstId, block: AstId) -> bool {
    let mut node = Some(node);
    while let Some(n) = node {
        if n == block {
            return true;
        }
        node = ast[n].parent();
    }
    false
}

fn move_inward(ast: &mut Ast, stmt: &GotoStatement) -> Result<()> {
    let mut block = parent_block(ast, stmt.goto)?;
    let label_block = parent_block(ast, stmt.label)?;
    let path = backwards_path(ast, block, label_block)?;

    for &child in path.iter().rev() {
        let mut last = child;

        if ast.block_kind(child) == Some(AstBlockType::If) {
            // The condition is changed so that the goto can enter.
            let cond = condition(ast, stmt)?;
            if !contains_cond_comb(ast, ast.condition(child), Instruction::LogicalOr, cond) {
                ast.or_condition(child, cond)?;
            }
        } else if ast.block_kind(child) == Some(AstBlockType::Else) {
            // The matching if's condition is changed so that the else is entered.
            let if_block = match ast.previous(child) {
                Some(p) if ast.block_kind(p) == Some(AstBlockType::If) => p,
                _ => fail!("Found an else without a matching if."),
            };

            let cond = condition(ast, stmt)?;
            let cond = ast.inverse_cond(cond);

            if !contains_cond_comb(ast, ast.condition(if_block), Instruction::LogicalAnd, cond) {
                ast.and_condition(if_block, cond)?;
            }

            last = if_block;
        }

        let cond = condition(ast, stmt)?;
        let next = ast.next(stmt.goto);
        enclose(ast, block, AstBlockType::If, Some(cond), next, Some(last))?;

        ast.remove(block, stmt.goto)?;
        ast.add_first(child, stmt.goto)?;
        block = child;
    }
    Ok(())
}

fn contains_cond_comb(
    ast: &Ast,
    mut node: Option<AstId>,
    inst: Instruction,
    new_cond: AstId,
) -> bool {
    while let Some(operation) = node.and_then(|n| ast.as_operation(n)) {
        let [first, second] = operation.sources()[..] else {
            break;
        };
        if operation.inst == inst && is_same_cond(ast, Some(second), Some(new_cond)) {
            return true;
        }
        node = Some(first);
    }
    false
}

fn enclose_do_while(
    ast: &mut Ast,
    stmt: &GotoStatement,
    block: AstId,
    first: AstId,
) -> Result<Option<AstId>> {
    if ast.block_kind(block) == Some(AstBlockType::DoWhile) && Some(first) == ast.first(block) {
        let cond = condition(ast, stmt)?;

        // The continue is needed unless this is the loop's end with the loop's own condition.
        if ast.next(stmt.goto).is_some() || ast.condition(block) != Some(cond) {
            enclose_single_inst(ast, stmt, Instruction::LoopContinue)?;
        }

        if !contains_cond_comb(ast, ast.condition(block), Instruction::LogicalOr, cond) {
            ast.or_condition(block, cond)?;
        }

        return Ok(Some(block));
    }

    let cond = condition(ast, stmt)?;
    enclose(
        ast,
        block,
        AstBlockType::DoWhile,
        Some(cond),
        Some(first),
        Some(stmt.goto),
    )
}

fn enclose_single_inst(ast: &mut Ast, stmt: &GotoStatement, inst: Instruction) -> Result<()> {
    let block = parent_block(ast, stmt.goto)?;
    let cond = condition(ast, stmt)?;
    let new_block = ast.block(AstBlockType::If, Some(cond));
    ast.add_after(block, stmt.goto, new_block)?;
    let operation = ast.op(inst, &[]);
    ast.add_first(new_block, operation)
}

fn enclose(
    ast: &mut Ast,
    block: AstId,
    kind: AstBlockType,
    mut cond: Option<AstId>,
    first: Option<AstId>,
    last: Option<AstId>,
) -> Result<Option<AstId>> {
    if first == last {
        return Ok(None);
    }

    if kind == AstBlockType::If {
        let Some(c) = cond else {
            fail!("an if without a condition");
        };
        cond = Some(ast.inverse_cond(c));
    }

    let Some(mut node) = first else {
        fail!("enclosing from a null node");
    };

    // A single block of the type and condition that would be made is returned instead.
    if ast.next(node) == last && block_matches(ast, node, kind, cond) {
        return Ok(Some(node));
    }

    let new_block = ast.block(kind, cond);
    ast.add_before(block, node, new_block)?;

    loop {
        let next = ast.next(node);
        ast.remove(block, node)?;
        ast.add(new_block, node)?;

        if next == last {
            break;
        }
        let Some(next) = next else {
            fail!("the last node is not after the first");
        };
        node = next;
    }

    Ok(Some(new_block))
}

fn block_matches(ast: &Ast, node: AstId, kind: AstBlockType, cond: Option<AstId>) -> bool {
    ast.as_block(node)
        .is_some_and(|b| b.kind == kind && is_same_cond(ast, ast.condition(node), cond))
}

/// The same object, or `LogicalNot` of the same object.
fn is_same_cond(ast: &Ast, mut l: Option<AstId>, mut r: Option<AstId>) -> bool {
    if let Some(l_op) = l.and_then(|n| ast.as_operation(n))
        && l_op.inst == Instruction::LogicalNot
    {
        let Some(r_op) = r.and_then(|n| ast.as_operation(n)) else {
            return false;
        };
        if r_op.inst != l_op.inst {
            return false;
        }
        l = l_op.sources().first().copied();
        r = r_op.sources().first().copied();
    }
    l == r
}

/// A block's parent, or the block a node is in.
fn parent_block(ast: &Ast, node: AstId) -> Result<AstId> {
    let mut at = parent(ast, node)?;
    if ast.as_block(node).is_some() {
        return Ok(at);
    }
    while ast.as_block(at).is_none() {
        at = parent(ast, at)?;
    }
    Ok(at)
}

fn backwards_path(ast: &Ast, top: AstId, bottom: AstId) -> Result<Vec<AstId>> {
    let mut block = bottom;
    let mut path = Vec::new();
    while block != top {
        path.push(block);
        block = parent(ast, block)?;
    }
    Ok(path)
}

fn level(ast: &Ast, node: AstId) -> i32 {
    let mut level = 0;
    let mut node = Some(node);
    while let Some(n) = node {
        level += 1;
        node = ast[n].parent();
    }
    level
}
