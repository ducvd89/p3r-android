# p3r-shader: the shared types

For the ports that build on `types`, `ir`, `ast` and `helpers`. SPIR-V: `src/spv/README.md`. Names are the C#'s in snake_case.

## C# -> Rust

| C# | Rust |
|---|---|
| enum | `types::X` (`net_enum!`): `X::Member`, `.name()`, `from_name`, `.value()`, `from_value` |
| `[Flags]` enum | newtype (`net_flags!`): `X::Member`, `.has_flag(f)` (all bits), `.intersects(f)` (`& f != 0`), `.0` |
| `Instruction` with `FP32` / `Mask` | `Instruction(u32)`, `inst & Instruction::Mask`, `inst.is_atomic()` |
| extension method | method of the type |
| `TextureHandle`, `AttributeConsts`, `Constants` statics | `types::texture_handle`, `types::constants`, `types::register_consts`, `types::ir_consts` |
| exception | `Err(Error)`; `use crate::error::fail; fail!("...")` |
| `Dictionary` / `HashSet` that is iterated | `NetMap` / `NetSet` |
| `Operand` / `INode` / `BasicBlock` reference | `OperandId` / `OpId` / `BlockId` in one `ir::Ir`; `==` is reference equality; `ir[id]`; `.index()` for side tables |
| `OperandHelper.Local()`, `Const`, `ConstF`, `Label`, `Argument`, `Undef`, `Cbuf`, `Register` | `ir.local()`, `constant`, `const_f`, `label`, `argument`, `undef`, `cbuf`, `register(index, kind)` |
| `operand.Type` / `AsgOp` / `UseOps` | `ir[x].kind()` / `ir[x].asg_op` / `ir.uses(x)` (snapshot), `is_used_by`, `use_count`, `add_use`, `remove_use` |
| `new Operation(...)` | `ir.new_op(inst, dest, &sources)`, `new_op_storage`, `new_op_index`, `new_op_multi` (`Operand[] dests`) |
| `TextureOperation`, `CommentNode`, `PhiNode` | `ir.new_texture_op`, `new_comment`, `new_phi` + `phi_add_source`; `ir[op].kind` (`NodeKind`), `texture()`, `is_phi()` |
| `Dest =`, `SetSource`, `SetDest`, `TurnIntoCopy`, `AppendSources`, `SetBinding`... | `ir.assign_dest`, `set_source`, `set_dest`, `turn_into_copy`, `append_sources`, `set_binding`... |
| `block.Operations` (`LinkedList`) | `ir[b].first()`, `ir[op].next()`; `ir.add_first/add_last(b, op)`, `add_before/add_after(node, op)`, `remove(op)`, `ops(b)` (snapshot) |
| `block.Append(node)`, `Next =`, `Branch =` | `ir.append(b, op)`, `ir.set_next`, `ir.set_branch` (predecessors follow) |
| `ControlFlowGraph.Create` | `ir::ControlFlowGraph::create(&mut ir, &ops)` (dominance, SSA, register usage: not here) |
| `AstNode` and subclasses | `ast::AstId` in one `ast::Ast`; `ast[id].kind` (`AstKind`); `as_block`, `as_operand`, `as_operation` |
| `new AstOperation/AstAssignment/AstBlock/AstOperand` | `ast.op`, `operation`, `operation_indexed`, `texture_operation`, `assignment`, `block`, `new_operand`, `operand_from_ir`, `local`, `constant` |
| `AstBlock.Add...`, `Remove`, `Condition =`, `Source =`, `SetSource` | `ast.add...`, `remove(block, node)`, `set_condition`, `set_assignment_source`, `set_source` |
| `Defs` / `Uses` | `ast.as_operand(x).defs()/uses()`; `ast.add_use/add_def/remove_use/remove_def` |
| `AstBlockVisitor` + events | `ast::AstBlockVisitor::new(main)`, `while let Some(v) = visitor.next(&ast)` (`Entered`, `Left`, `Node`) |
| `InstructionInfo`, `OperandInfo` | `ast::get_dest_var_type`, `get_src_var_type`, `is_unary`, `get_var_type`, `ast.var_type(x)` |
| `PhiFunctions.Remove` | `ast::phi_functions::remove(&mut ir, &blocks)` |
| `ShaderProperties` | `ast::ShaderProperties` (public `NetMap`s; `add_or_update_*`) |
| `HelperFunctionManager` | `helpers::HelperFunctionManager`; `Function` is `ir::Function` |

## Example: `Optimizer.PropagateCopy`

```rust
fn propagate_copy(ir: &mut Ir, copy_op: OpId) -> Result<()> {
    let dest = ir[copy_op].dest();
    let src = ir[copy_op].src(0)?;
    let uses = dest.map(|dest| ir.uses(dest)).unwrap_or_default(); // UseOps.ToArray()
    for use_node in uses {
        for index in 0..ir[use_node].sources_count() {
            if ir[use_node].get_source(index) == dest {
                ir.set_source(use_node, index, Some(src))?;
            }
        }
    }
    Ok(())
}
```

## Idioms

- `foreach (x in operand.UseOps)` whose body removes from that set (.NET allows it): `for op in ir.uses(x) { if !ir[x].is_used_by(op) { continue; } ... }`.
- A list walk that removes or replaces: take `let next = ir[op].next();` first, as the C# does (a removed node has no `next`). A walk that
  inserts and has to visit the insertion: read `next` after the body.
- Call setters in the C#'s order. Removing and re-adding a use moves it in the set, and that order reaches the SPIR-V.
- Where the C# puts one `Operand` object in several places, reuse the id; where it calls `Const(..)` again, make a new one.

## Testing from the dumps

`ir::dump::load/save` (dumps B, C), `ast::dump::load/save` (D). `P3R_ORACLE=<oracle> cargo test --offline --release`.

**Sets lose their holes in a dump.** A .NET set that had removals gives the next insert the freed slot; a set read from a dump has none.
Of 498 corpus shaders, 99 get another dump D (and SPIR-V) from hole-free sets than the C# makes in one run. So:

- A port that starts from dump C (phi removal, structurizer) must compare with `<oracle>/dump-contracts/<key>/dump-d.txt` (SPIR-V:
  `<oracle>/out-contracts`), made by a C# that rebuilds every use set right after writing dump C. Not with `corpus/<key>/dump-d.txt`.
- A port that runs the whole pipeline in one arena compares with the corpus, and its holes come out right only if it mutates as the C# does.
- Dumps A/B to C carry the same risk in principle (not measured): no removals are known before dump B.

`dump-contracts` also has `dump-e` (graphs right after `ControlFlowGraph.Create`), `dump-f` (C after phi removal), `dump-g` (visitor walk),
`tables-*.txt` (every enum and `InstructionInfo`) and `helpers-<stage>-<subgroup>.txt`. Its patched C# is `<oracle>/cs-contracts`.

## Choices and their cost

- Arenas never free; a translation's `Ir`/`Ast` is dropped whole. No strings in nodes (comments are indexes).
- A node is in at most one list; list calls on an unlinked node are `debug_assert`s, not errors.
- Use sets are allocated on the first use (`Option<Box<NetSet>>`): one more indirection, most operands have none.
- Dumps do not record that two places hold one constant or register object; the loader makes one per place. Only locals and labels keep identity.
- `get_dest` / `get_source` return `None` for null and past the end; `src(i)` is the erroring form.
- `HelperFunctionManager` owns the function list (`set_function` for the shader's own, `into_functions` at the end) instead of sharing the
  translator's `List<Function>`. `get_bit_offset` returns its two operations for the caller to add.
- Not ported: the double-conversion and HMMA helpers (unreached; asking is an error); Metal bounds and bias tables, mesh layout,
  `ShaderProperties.GetTextureFormat*` (need the accessor); GLSL type names of `SamplerType`.
- `types` is a folder (`types/mod.rs`), not one file.
