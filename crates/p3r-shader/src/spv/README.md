# `spv`: the SPIR-V builder, and the C# call each Rust call replaces

The original is `Spv.Generator` as used by `CodeGen/Spirv`. The same calls in the same order give the same words.

## Model
- `Module::new(VERSION_1_3 | VERSION_1_4)`, then `finish() -> Vec<u32>` (C# `Generate()`; `to_le_bytes` gives its bytes).
- Every `Instruction` a C# caller keeps is an `Id`: a `Copy` handle, comparable and hashable (a C# `HashSet<SpvInstruction>` of types is
  a `HashSet<Id>`; never iterate a std `HashMap`/`HashSet` where the order reaches the output). Instructions without a result return `()`.
- Argument evaluation order is part of the output: C# evaluates arguments left to right and each `Type…`/`Constant` call may take an id.
  Write them as `let` statements in the same order (Rust also evaluates left to right, but `m.f(m.g())` does not borrow-check).

## Rules kept from the original
- Ids are taken at the call: types and constants when first declared, values when made, labels when placed, functions when made.
  `variable` takes one and `add_*_variable` another (the first stays unused; the header's bound counts it).
- Types are shared by opcode and operands. `…_unique` (`forceIdAllocation: true`) declares a new one, which later requests then get.
- Constants are shared by opcode, operands, literal **kind** and the *content* of the result type. `3` (`i32`) and `3u32` are two
  constants, as are `0.0` and `-0.0`, and NaNs with different bits. Pick the kind from the C# static type: `int` -> `i32`,
  `uint` -> `u32`, `float` -> `f32`, `double` -> `f64`, an enum (`Scope`, `MemorySemantics`) -> pass the value itself (becomes `i32`).
  `(double)someFloat` in C# quiets a signalling NaN; do the conversion the same way (`as f64` on the same CPU).
- The C#'s hashes only choose dictionary buckets; nothing is written in hash order, so no hash is ported.

## Calls
| C# | Rust |
|---|---|
| `AddCapability(Capability.X)`, `AddExtension(s)` | `add_capability(Capability::X)`, `add_extension(s)` (repeats are written again) |
| `SetMemoryModel(a, m)` | `set_memory_model(AddressingModel::…, MemoryModel::GLSL450)` |
| `AddExtInstImport(s)` | `ext_inst_import(s)` (the `glsl_*` calls import on first use themselves) |
| `AddEntryPoint(model, f, "main", ifs)` | `add_entry_point(ExecutionModel::X, f, "main", &ifs)` |
| `AddExecutionMode(f, mode, x, y, z)` | `add_execution_mode(f, ExecutionMode::X, &[x, y, z])` |
| `Name`, `MemberName(t, i, s)` | `name`, `member_name(t, i, s)` |
| `Decorate(t, d[, (LiteralInteger)x])` | `decorate(t, Decoration::X, &[x])` (`&[]` for none) |
| `MemberDecorate(t, i, d[, x])` | `member_decorate(t, i, d, &[x])` |
| `TypeVoid/Bool/Sampler()` | `type_void/bool/sampler()` |
| `TypeInt(w, signed)`, `TypeFloat(w)`; `TypeS32/U32/FP32/FP64()` | `type_int`, `type_float`; `type_s32/u32/f32/f64()` |
| `TypeVector(t, n)`, `TypeRuntimeArray(t)`, `TypeSampledImage(t)` | same names in snake case |
| `TypeImage(t, dim, depth, arrayed, ms, sampled, format)` | `type_image(t, Dim::…, depth, arrayed, ms, sampled, ImageFormat::…)`; `AccessQualifier.ReadWrite` in that place is `sampled = 2` |
| `TypeArray(t, len[, forceIdAllocation: true])` | `type_array(t, len)` / `type_array_unique(t, len)` |
| `TypeStruct(force, members)` | `type_struct(force, &members)` |
| `TypePointer(sc, t)`, `TypeFunction(ret, false, args)` | `type_pointer(StorageClass::X, t)`, `type_function(ret, &args)` |
| `Constant(t, v)`, `ConstantTrue/False/Null(t)` | `constant(t, v)`, `constant_true/false/null(t)` |
| `ConstantComposite(t, parts…)` | `constant_composite(t, &parts)` |
| `Variable(pt, sc[, init])` | `variable(pt, StorageClass::X, None | Some(init))` |
| `AddGlobalVariable(v)`, `AddLocalVariable(v)` | `add_global_variable(v)`, `add_local_variable(v)` |
| `Label()`, `AddLabel(l)` | `label()`, `add_label(l)`; branches, merges and phis may name a label before it is placed |
| `Function(rt, FunctionControlMask.MaskNone, ft)`, `AddFunction(f)`, `FunctionEnd()` | `function(rt, FunctionControl::NONE, ft)`, `add_function(f)`, `function_end()` |
| `FunctionParameter`, `FunctionCall(rt, f, args)` | `function_parameter`, `function_call(rt, f, &args)` |
| `Load(t, p)` / with `MemoryAccessMask.Aligned` then `AddOperand(4)` | `load(t, p)` / `load_aligned(t, p, 4)` |
| `Store(p, v)` / aligned likewise | `store(p, v)` / `store_aligned(p, v, 4)` |
| `AccessChain(t, base, i0, …)` | `access_chain(t, base, &[i0, …])` |
| `ArrayLength(t, s, n)`, `CompositeExtract(t, c, i…)`, `VectorShuffle(t, a, b, i…)` | indexes are `u32`: `array_length(t, s, n)`, `composite_extract(t, c, &[i])`, `vector_shuffle(t, a, b, &[…])` |
| `CompositeConstruct(t, parts…)`, `Phi(t, v0, l0, …)` | `composite_construct(t, &parts)`, `phi(t, &[v0, l0, …])` |
| `ImageSample*/Fetch/Gather/DrefGather/Read(t, …, mask, ids…)` | `image_…(t, …, ImageOperands::…, &ids)`; the mask word is written even when `NONE` |
| `ImageWrite(img, c, texel, mask, ids…)` | `image_write(img, c, texel, mask, &ids)` |
| `Branch`, `BranchConditional`, `SelectionMerge`, `LoopMerge` | `branch`, `branch_conditional(c, t, f)`, `selection_merge(l, SelectionControl::NONE)`, `loop_merge(m, c, LoopControl::NONE)` |
| `Return()`, `ReturnValue(v)`, `Kill()` | `ret()`, `return_value(v)`, `kill()` |
| `ControlBarrier`, `MemoryBarrier` | `control_barrier`, `memory_barrier` (all operands are constant ids) |
| `Begin/EndInvocationInterlockEXT()` | `begin_invocation_interlock()`, `end_invocation_interlock()` |
| `Glsl*(t, …)` | `glsl_*`: `GlslFAbs` -> `glsl_f_abs`, `GlslFindUMsb` -> `glsl_find_u_msb` |
| `IAdd`, `FOrdLessThan`, `UGreaterThan`, `DPdx`, `AtomicSMin`, `GroupNonUniformAll`… | snake case, one letter prefixes joined: `iadd`, `ford_less_than`, `ugreater_than`, `dpdx`, `atomic_smin`, `group_non_uniform_all` |

`SpirvDelegates` entries are these methods: `Module::iadd` is a `fn(&mut Module, Id, Id, Id) -> Id`.

Not ported (only the mesh path, which this game never takes, uses them): `SetMeshOutputsEXT`, `EmitMeshTasksEXT`,
`DeclareSpecConstantFalse`. `OpenClPrintf` has no caller.

## Tests
- `tests/spv_script`: call scripts with the words the C# library wrote for them (`tests/data`; `rule_*` name the rule each holds).
  `P3R_SPV_SCRIPTS=<folder>` adds more pairs. The C# runner and script generator are kept with the translator oracle.
- `tests/oracle.rs`: replays the C# translator's modules call by call. `P3R_ORACLE=<oracle folder or a folder of .spv>`; skipped without it.
  Game content: it stays outside the repository.
