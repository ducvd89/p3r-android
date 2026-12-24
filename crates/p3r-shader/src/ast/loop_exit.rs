//! `LoopExitCohort` (nxnative): keep a loop exit's target block in the iteration that left the loop, when that block has subgroup
//! operations. `f = X; if (f) break;` in the loop, `if (!f)` blocks after it and `if (false || f) { f = false; B }` become
//! `if (f) { B; break; }` and a reset after the loop. Only in that exact form (the C# file has the full account).

use super::{Ast, AstId, AstKind};
use crate::error::{Result, fail};
use crate::ir::{Function, Ir, NodeKind};
use crate::types::{AggregateType, AstBlockType, Instruction, OperandType, ir_consts};

/// Which functions run subgroup operations, themselves or in a callee (from the IR, before structuring).
pub fn subgroup_functions(ir: &Ir, functions: &[Function]) -> Result<Vec<bool>> {
    let mut has = vec![false; functions.len()];
    let mut callees: Vec<Vec<i32>> = vec![Vec::new(); functions.len()];

    for (index, function) in functions.iter().enumerate() {
        for &block in &function.blocks {
            let mut node = ir[block].first();
            while let Some(op) = node {
                node = ir[op].next();
                if matches!(ir[op].kind, NodeKind::Phi(_)) {
                    continue;
                }
                let inst = ir[op].inst() & Instruction::Mask;
                if is_subgroup_inst(inst) {
                    has[index] = true;
                } else if inst == Instruction::Call {
                    let target = &ir[ir[op].src(0)?];
                    if target.kind() == OperandType::Constant {
                        callees[index].push(target.value());
                    }
                }
            }
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for index in 0..functions.len() {
            if !has[index] && callees[index].iter().any(|&c| calls(&has, c)) {
                has[index] = true;
                changed = true;
            }
        }
    }
    Ok(has)
}

fn calls(has: &[bool], callee: i32) -> bool {
    usize::try_from(callee)
        .ok()
        .and_then(|c| has.get(c).copied())
        .unwrap_or(false)
}

fn is_subgroup_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::Ballot
            | Instruction::Shuffle
            | Instruction::ShuffleDown
            | Instruction::ShuffleUp
            | Instruction::ShuffleXor
            | Instruction::VoteAll
            | Instruction::VoteAllEqual
            | Instruction::VoteAny
            | Instruction::SubgroupBarrier
    )
}

pub fn apply(ast: &mut Ast, main_block: AstId, subgroup_functions: &[bool]) -> Result<()> {
    let mut loops = Vec::new();
    collect_loops(ast, main_block, &mut loops);

    for loop_block in loops {
        try_move(ast, main_block, loop_block, subgroup_functions)?;
    }
    Ok(())
}

fn collect_loops(ast: &Ast, block: AstId, loops: &mut Vec<AstId>) {
    for node in ast.children(block) {
        if let Some(child) = ast.as_block(node) {
            if child.kind == AstBlockType::DoWhile {
                loops.push(node);
            }
            collect_loops(ast, node, loops);
        }
    }
}

fn local(ast: &Ast, node: AstId) -> Option<AstId> {
    ast.as_operand(node).filter(|o| o.is_local()).map(|_| node)
}

fn operation_of(ast: &Ast, node: AstId, inst: Instruction) -> Option<&[AstId]> {
    ast.as_operation(node)
        .filter(|o| o.inst == inst)
        .map(|o| o.sources())
}

fn try_move(
    ast: &mut Ast,
    main_block: AstId,
    loop_block: AstId,
    subgroup_functions: &[bool],
) -> Result<()> {
    if ast[loop_block].parent().is_none() {
        return Ok(());
    }

    // The `if (!f)` blocks after the loop, then the target block.
    let mut flag: Option<AstId> = None;
    let mut node = ast.next(loop_block);

    while let Some(at) = node {
        if ast.block_kind(at) != Some(AstBlockType::If) {
            break;
        }
        let not_flag = ast
            .condition(at)
            .and_then(|c| operation_of(ast, c, Instruction::LogicalNot))
            .and_then(|s| s.first().copied())
            .and_then(|s| local(ast, s));
        let Some(not_flag) = not_flag else { break };
        if flag.is_some_and(|f| f != not_flag) {
            break;
        }
        flag = Some(not_flag);
        node = ast.next(at);
    }

    let Some(target) = node.filter(|&n| ast.block_kind(n) == Some(AstBlockType::If)) else {
        return Ok(());
    };

    let target_flag = ast.condition(target).and_then(|c| {
        if let Some(operand) = local(ast, c) {
            return Some(operand);
        }
        match operation_of(ast, c, Instruction::LogicalOr) {
            Some(&[first, second]) if is_const_false(ast, first) => local(ast, second),
            _ => None,
        }
    });

    let Some(flag) = target_flag.filter(|&t| flag.is_none_or(|f| f == t)) else {
        return Ok(());
    };
    if ast.var_type(flag)? != AggregateType::Bool {
        return Ok(());
    }

    if ast.next(target).is_some_and(|n| {
        matches!(
            ast.block_kind(n),
            Some(AstBlockType::Else | AstBlockType::ElseIf)
        )
    }) {
        return Ok(());
    }

    // The label, and no other mention of the flag in the target.
    let mut label = None;
    for child in ast.children(target) {
        let is_label = label.is_none()
            && ast
                .as_assignment(child)
                .is_some_and(|a| a.destination == flag && is_const_false(ast, a.source()));
        if is_label {
            label = Some(child);
        } else if mentions(ast, child, flag)? {
            return Ok(());
        }
    }

    let Some(label) = label else { return Ok(()) };
    if has_loop_exit(ast, target) || !has_subgroup_ops(ast, target, subgroup_functions)? {
        return Ok(());
    }

    // The flag's assignments in the function: constant false, but for one `f = X; if (f) { break; }` leaving this loop.
    let mut writes = Vec::new();
    if !collect_writes(ast, main_block, flag, &mut writes) {
        return Ok(());
    }

    let mut break_if = None;
    for write in writes {
        let Some(source) = ast.as_assignment(write).map(|a| a.source()) else {
            fail!("not an assignment");
        };
        if is_const_false(ast, source) {
            continue;
        }

        let Some(candidate) = ast.next(write) else {
            return Ok(());
        };
        let fits = break_if.is_none()
            && ast.block_kind(candidate) == Some(AstBlockType::If)
            && ast.count(candidate) == 1
            && ast.condition(candidate) == Some(flag)
            && ast
                .first(candidate)
                .is_some_and(|f| operation_of(ast, f, Instruction::LoopBreak).is_some())
            && enclosing_loop(ast, candidate) == Some(loop_block);
        if !fits {
            return Ok(());
        }
        break_if = Some(candidate);
    }

    let Some(break_if) = break_if else {
        return Ok(());
    };
    if !starts_with_reset(ast, main_block, flag, loop_block)? {
        return Ok(());
    }

    // `if (f) { B; break; }`, and the reset where the target was.
    let Some(loop_break) = ast.first(break_if) else {
        fail!("an empty break");
    };

    let mut child = ast.first(target);
    while let Some(at) = child {
        let next = ast.next(at);
        if at != label {
            ast.remove(target, at)?;
            ast.add_before(break_if, loop_break, at)?;
        }
        child = next;
    }

    // A B that ends the program leaves no path to the break, and a block's last statement is its only terminator.
    if ast.previous(loop_break).is_some_and(|p| {
        operation_of(ast, p, Instruction::Return).is_some()
            || operation_of(ast, p, Instruction::Discard).is_some()
    }) {
        ast.remove(break_if, loop_break)?;
    }

    let Some(parent) = ast[target].parent() else {
        fail!("a target without a parent");
    };
    ast.remove(target, label)?;
    ast.add_before(parent, target, label)?;
    ast.remove(parent, target)?;
    ast.set_condition(target, None)
}

fn is_const_false(ast: &Ast, node: AstId) -> bool {
    ast.as_operand(node)
        .is_some_and(|o| o.kind == OperandType::Constant && o.value == ir_consts::FALSE)
}

fn enclosing_loop(ast: &Ast, node: AstId) -> Option<AstId> {
    let mut block = ast[node].parent();
    while let Some(b) = block {
        if ast.block_kind(b) == Some(AstBlockType::DoWhile) {
            break;
        }
        block = ast[b].parent();
    }
    block
}

/// A direct child `f = false` of the function's block before the statement that holds the loop.
fn starts_with_reset(ast: &Ast, main_block: AstId, flag: AstId, loop_block: AstId) -> Result<bool> {
    let mut top = loop_block;
    while ast[top].parent() != Some(main_block) {
        let Some(parent) = ast[top].parent() else {
            fail!("a loop outside the function");
        };
        top = parent;
    }

    let mut node = ast.first(main_block);
    while let Some(at) = node.filter(|&n| n != top) {
        if ast
            .as_assignment(at)
            .is_some_and(|a| a.destination == flag && is_const_false(ast, a.source()))
        {
            return Ok(true);
        }
        node = ast.next(at);
    }
    Ok(false)
}

/// False when an operation writes the flag (an out argument): not the goto form.
fn collect_writes(ast: &Ast, block: AstId, flag: AstId, writes: &mut Vec<AstId>) -> bool {
    for node in ast.children(block) {
        match &ast[node].kind {
            AstKind::Block(_) => {
                if !collect_writes(ast, node, flag, writes) {
                    return false;
                }
            }
            AstKind::Assignment(a) if a.destination == flag => writes.push(node),
            AstKind::Operation(_) if writes_operand(ast, node, flag) => return false,
            _ => {}
        }
    }
    true
}

fn writes_operand(ast: &Ast, operation: AstId, flag: AstId) -> bool {
    ast.as_operand(flag)
        .is_some_and(|f| f.is_defined_by(operation))
}

fn mentions(ast: &Ast, node: AstId, flag: AstId) -> Result<bool> {
    Ok(match &ast[node].kind {
        AstKind::Operand(_) => node == flag,
        AstKind::Assignment(a) => {
            mentions(ast, a.destination, flag)? || mentions(ast, a.source(), flag)?
        }
        AstKind::Operation(o) => {
            for &source in o.sources() {
                if mentions(ast, source, flag)? {
                    return Ok(true);
                }
            }
            writes_operand(ast, node, flag)
        }
        AstKind::Block(_) => {
            if let Some(condition) = ast.condition(node)
                && mentions(ast, condition, flag)?
            {
                return Ok(true);
            }
            for child in ast.children(node) {
                if mentions(ast, child, flag)? {
                    return Ok(true);
                }
            }
            false
        }
        AstKind::Comment(_) => false,
    })
}

/// A break or continue that would leave the block's enclosing loop (not one inside the block).
fn has_loop_exit(ast: &Ast, block: AstId) -> bool {
    ast.children(block).into_iter().any(|node| {
        operation_of(ast, node, Instruction::LoopBreak).is_some()
            || operation_of(ast, node, Instruction::LoopContinue).is_some()
            || (ast
                .block_kind(node)
                .is_some_and(|k| k != AstBlockType::DoWhile)
                && has_loop_exit(ast, node))
    })
}

fn has_subgroup_ops(ast: &Ast, node: AstId, functions: &[bool]) -> Result<bool> {
    Ok(match &ast[node].kind {
        AstKind::Assignment(a) => has_subgroup_ops(ast, a.source(), functions)?,
        AstKind::Operation(o) => {
            let inst = o.inst & Instruction::Mask;
            if is_subgroup_inst(inst) {
                return Ok(true);
            }
            if inst == Instruction::Call {
                let target = ast.source(node, 0)?;
                if ast
                    .as_operand(target)
                    .is_some_and(|c| c.kind == OperandType::Constant && calls(functions, c.value))
                {
                    return Ok(true);
                }
            }
            for &source in o.sources() {
                if has_subgroup_ops(ast, source, functions)? {
                    return Ok(true);
                }
            }
            false
        }
        AstKind::Block(_) => {
            if let Some(condition) = ast.condition(node)
                && has_subgroup_ops(ast, condition, functions)?
            {
                return Ok(true);
            }
            for child in ast.children(node) {
                if has_subgroup_ops(ast, child, functions)? {
                    return Ok(true);
                }
            }
            false
        }
        AstKind::Operand(_) | AstKind::Comment(_) => false,
    })
}
