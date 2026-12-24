//! The C#'s mutation rules on made-up operations, where no dump shows them.

use p3r_shader::Result;
use p3r_shader::ast::{Ast, AstBlockVisitor, Visit};
use p3r_shader::ir::{Ir, OpId};
use p3r_shader::types::{AggregateType, AstBlockType, Instruction};

#[test]
fn use_sets_reuse_freed_slots() {
    let mut ir = Ir::new();
    let x = ir.local();
    let ops: Vec<_> = (0..3)
        .map(|_| {
            let dest = ir.local();
            ir.new_op(Instruction::Copy, Some(dest), &[x])
        })
        .collect();
    let other = ir.local();
    // The first use leaves; the next new user takes its slot.
    ir.set_source(ops[0], 0, Some(other)).unwrap();
    let dest = ir.local();
    let late = ir.new_op(Instruction::Copy, Some(dest), &[x]);
    assert_eq!(ir.uses(x), [late, ops[1], ops[2]]);
    ir.turn_into_copy(late, other);
    assert_eq!(ir.uses(x), [ops[1], ops[2]]);
    assert_eq!(ir.uses(other), [ops[0], late]);
}

#[test]
fn lists_and_successors() {
    let mut ir = Ir::new();
    let (a, b) = (ir.new_block(0), ir.new_block(1));
    let value = ir.constant(1);
    let ret = ir.new_op(Instruction::Return, None, &[]);
    let copy = {
        let dest = ir.local();
        ir.new_op(Instruction::Copy, Some(dest), &[value])
    };
    ir.append(a, ret);
    ir.append(a, copy);
    assert_eq!(ir.ops(a), [copy, ret]);
    ir.remove(copy);
    assert_eq!((ir[copy].next(), ir[a].count()), (None, 1));
    ir.add_after(ret, copy);
    assert_eq!(ir.ops(a), [ret, copy]);

    ir.set_next(a, Some(b));
    ir.set_branch(a, Some(b));
    assert_eq!(ir[b].predecessors, [a, a]);
    ir.set_branch(a, None);
    assert_eq!(ir[b].predecessors, [a]);
}

#[test]
fn ast_blocks_and_the_visitor() {
    let mut ast = Ast::new();
    let main = ast.block(AstBlockType::Main, None);
    let local = ast.local(AggregateType::Bool);
    let branch = ast.block(AstBlockType::If, Some(local));
    let comment = ast.comment("made up");
    let source = ast.constant(1);
    let assignment = ast.assignment(local, source);
    ast.add(main, branch).unwrap();
    ast.add(main, assignment).unwrap();
    ast.add_first(branch, comment).unwrap();
    assert!(ast.add(main, comment).is_err());
    let operand = ast.as_operand(local).unwrap();
    assert_eq!(operand.uses().collect::<Vec<_>>(), [branch]);
    assert_eq!(operand.defs().collect::<Vec<_>>(), [assignment]);

    let mut visitor = AstBlockVisitor::new(main);
    let mut seen = Vec::new();
    while let Some(event) = visitor.next(&ast) {
        // Removing the statement in hand does not stop the walk.
        if event == Visit::Node(comment) {
            ast.remove(branch, comment).unwrap();
        }
        seen.push(event);
    }
    assert_eq!(
        seen,
        [
            Visit::Entered(branch),
            Visit::Node(comment),
            Visit::Left(branch),
            Visit::Node(assignment),
        ]
    );
}

/// The README's example port (`Optimizer.PropagateCopy`).
fn propagate_copy(ir: &mut Ir, copy_op: OpId) -> Result<()> {
    let dest = ir[copy_op].dest();
    let src = ir[copy_op].src(0)?;
    let uses = dest.map(|dest| ir.uses(dest)).unwrap_or_default();
    for use_node in uses {
        for index in 0..ir[use_node].sources_count() {
            if ir[use_node].get_source(index) == dest {
                ir.set_source(use_node, index, Some(src))?;
            }
        }
    }
    Ok(())
}

#[test]
fn readme_example() {
    let mut ir = Ir::new();
    let (value, copy) = (ir.local(), ir.local());
    let copy_op = ir.new_op(Instruction::Copy, Some(copy), &[value]);
    let dest = ir.local();
    let add = ir.new_op(Instruction::Add, Some(dest), &[copy, copy]);
    propagate_copy(&mut ir, copy_op).unwrap();
    assert_eq!(ir[add].sources(), [Some(value), Some(value)]);
    assert_eq!(ir.uses(value), [copy_op, add]);
    assert!(ir.uses(copy).is_empty());
}
