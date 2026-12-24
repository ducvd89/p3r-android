//! The dumps through the arenas and back, byte for byte, and the helper functions built here against the C#'s in dump C. Over the
//! oracle's corpus (`P3R_ORACLE`); skipped without it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use p3r_shader::ast::{self, AstKind, Visit};
use p3r_shader::dump::Dump;
use p3r_shader::helpers::HelperFunctionManager;
use p3r_shader::ir::dump::{Code, load, save};
use p3r_shader::ir::{ControlFlowGraph, Function, Ir};
use p3r_shader::types::*;

fn shaders() -> Vec<PathBuf> {
    let Some(root) = std::env::var_os("P3R_ORACLE") else {
        eprintln!("P3R_ORACLE is unset: skipped");
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(PathBuf::from(root).join("corpus")) else {
        eprintln!("no corpus folder: skipped");
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "the corpus folder is empty");
    dirs
}

fn same(written: &str, read: &str, file: &Path) {
    if written != read {
        let line = written.lines().zip(read.lines()).position(|(a, b)| a != b);
        let at = line.unwrap_or_else(|| written.lines().count().min(read.lines().count()));
        panic!("{}: differs at line {}", file.display(), at + 1);
    }
}

fn read(file: &Path) -> Option<(String, Dump)> {
    let text = std::fs::read_to_string(file).ok()?;
    let dump = Dump::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    Some((text, dump))
}

#[test]
fn ir_and_ast_round_trip() {
    let mut seen = [0usize; 3];
    let dirs = shaders();
    for dir in &dirs {
        for which in ['b', 'c'] {
            let file = dir.join(format!("dump-{which}.txt"));
            let Some((text, dump)) = read(&file) else {
                continue;
            };
            let (ir, blocks) = match &dump {
                Dump::Emitted(ir) => (ir, false),
                Dump::Transformed(ir) => (ir, true),
                _ => panic!("{}: not an IR dump", file.display()),
            };
            let l = load(ir).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let out = save(
                &l.ir,
                &l.code,
                l.used_features,
                l.clip_distances_written,
                &l.properties,
            );
            let out = if blocks {
                Dump::Transformed(out)
            } else {
                Dump::Emitted(out)
            };
            same(&out.write(), &text, &file);
            seen[usize::from(blocks)] += 1;
        }
        let file = dir.join("dump-d.txt");
        let Some((text, Dump::Structured(d))) = read(&file) else {
            continue;
        };
        let l = ast::dump::load(&d).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let out = ast::dump::save(
            &l.ast,
            &l.info,
            l.used_features,
            l.clip_distances_written,
            &l.properties,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        same(&Dump::Structured(out).write(), &text, &file);
        seen[2] += 1;
    }
    if !dirs.is_empty() {
        eprintln!("b, c, d: {seen:?} of {}", dirs.len());
        assert!(seen.iter().all(|&n| n > dirs.len() / 2), "dumps missing");
    }
}

fn helper(
    hfm: &mut HelperFunctionManager,
    ir: &mut Ir,
    name: &str,
) -> Option<p3r_shader::Result<i32>> {
    use HelperFunctionName as N;
    let kind = match name {
        "dmsh_tg_fence" => N::SharedFence,
        _ => N::from_name(name)?,
    };
    Some(match kind {
        N::Shuffle | N::ShuffleDown | N::ShuffleUp | N::ShuffleXor => {
            // The job's subgroup size.
            hfm.get_or_create_shuffle_function_id(ir, kind, 64)
        }
        _ => hfm.get_or_create_function_id(ir, kind),
    })
}

/// Every helper function of a dump C is replaced by the one built here; the dump written from that has to be unchanged, down to the order
/// of the helpers' use lists.
#[test]
fn helper_functions_match() {
    let mut built: BTreeMap<String, usize> = BTreeMap::new();
    for dir in shaders() {
        let file = dir.join("dump-c.txt");
        let Some((text, Dump::Transformed(d))) = read(&file) else {
            continue;
        };
        if d.functions.len() < 2 {
            continue;
        }
        let stage = stage_of(&dir);
        let mut l = load(&d).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let Code::Functions(functions) = &mut l.code else {
            panic!("dump C without graphs");
        };
        let mut replaced = false;
        for f in functions.iter_mut() {
            let mut hfm = HelperFunctionManager::new(0, stage);
            let Some(id) = helper(&mut hfm, &mut l.ir, &f.name) else {
                continue;
            };
            let id = id.unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let made: Function = hfm.get_function(id).unwrap().clone();
            *built.entry(f.name.clone()).or_default() += 1;
            *f = made;
            replaced = true;
        }
        if replaced {
            let out = save(
                &l.ir,
                &l.code,
                l.used_features,
                l.clip_distances_written,
                &l.properties,
            );
            same(&Dump::Transformed(out).write(), &text, &file);
        }
    }
    eprintln!("helpers built: {built:?}");
}

fn stage_of(dir: &Path) -> ShaderStage {
    let text = std::fs::read_to_string(dir.join("job.json")).unwrap();
    let jobs = p3r_shader::job::Job::parse_file(&text).unwrap();
    match jobs[0].stage.as_str() {
        "vs" => ShaderStage::Vertex,
        "gs" => ShaderStage::Geometry,
        "ps" => ShaderStage::Fragment,
        _ => ShaderStage::Compute,
    }
}

/// A dump of the extra stages of the C# (`dump-contracts/<key>`, written by the patched build in `cs-contracts`): `e` is the control flow
/// graphs straight after `ControlFlowGraph.Create`, `f` dump C after `PhiFunctions.Remove`, `g` the walk of `AstBlockVisitor`.
fn extra(dir: &Path, which: char) -> Option<String> {
    let oracle = dir.parent()?.parent()?;
    let file = oracle
        .join("dump-contracts")
        .join(dir.file_name()?)
        .join(format!("dump-{which}.txt"));
    std::fs::read_to_string(file).ok()
}

#[test]
fn control_flow_graphs_match() {
    let mut seen = 0;
    for dir in shaders() {
        let (Some(expected), Some((_, Dump::Emitted(b)))) =
            (extra(&dir, 'e'), read(&dir.join("dump-b.txt")))
        else {
            continue;
        };
        let mut l = load(&b).unwrap();
        let Code::Linear(linear) = &l.code else {
            panic!("dump B without lists");
        };
        let functions = linear
            .iter()
            .enumerate()
            .map(|(i, ops)| Function {
                blocks: ControlFlowGraph::create(&mut l.ir, ops).unwrap().blocks,
                name: format!("fun{i}"),
                returns_value: false,
                in_arguments_count: 0,
                out_arguments_count: 0,
            })
            .collect();
        let out = save(
            &l.ir,
            &Code::Functions(functions),
            l.used_features,
            l.clip_distances_written,
            &l.properties,
        );
        same(&Dump::Transformed(out).write(), &expected, &dir);
        seen += 1;
    }
    eprintln!("control flow graphs: {seen} shaders");
}

#[test]
fn phi_removal_matches() {
    let mut seen = 0;
    for dir in shaders() {
        let (Some(expected), Some((_, Dump::Transformed(c)))) =
            (extra(&dir, 'f'), read(&dir.join("dump-c.txt")))
        else {
            continue;
        };
        let mut l = load(&c).unwrap();
        let Code::Functions(functions) = &l.code else {
            panic!("dump C without graphs");
        };
        for f in functions {
            ast::phi_functions::remove(&mut l.ir, &f.blocks).unwrap();
        }
        let out = save(
            &l.ir,
            &l.code,
            l.used_features,
            l.clip_distances_written,
            &l.properties,
        );
        same(&Dump::Transformed(out).write(), &expected, &dir);
        seen += 1;
    }
    eprintln!("phi removal: {seen} shaders");
}

#[test]
fn block_visits_match() {
    let mut seen = 0;
    for dir in shaders() {
        let (Some(expected), Some((_, Dump::Structured(d)))) =
            (extra(&dir, 'g'), read(&dir.join("dump-d.txt")))
        else {
            continue;
        };
        let l = ast::dump::load(&d).unwrap();
        let kind = |block| l.ast.block_kind(block).unwrap().name();
        let mut out = String::new();
        for f in &l.info.functions {
            let mut visitor = ast::AstBlockVisitor::new(f.main_block);
            while let Some(event) = visitor.next(&l.ast) {
                match event {
                    Visit::Entered(b) => out += &format!("in {}\n", kind(b)),
                    Visit::Left(b) => out += &format!("out {}\n", kind(b)),
                    Visit::Node(n) => {
                        let name = match &l.ast[n].kind {
                            AstKind::Block(_) => "AstBlock",
                            AstKind::Operand(_) => "AstOperand",
                            AstKind::Operation(o) if o.texture.is_some() => "AstTextureOperation",
                            AstKind::Operation(_) => "AstOperation",
                            AstKind::Assignment(_) => "AstAssignment",
                            AstKind::Comment(_) => "AstComment",
                        };
                        out += &format!("node {name}\n");
                    }
                }
            }
            out += "end\n";
        }
        same(&out, &expected, &dir);
        seen += 1;
    }
    eprintln!("block visits: {seen} shaders");
}

/// The enums' numbers and names, and `InstructionInfo` over every instruction, as the C# reports them.
#[test]
fn enums_and_instruction_info_match() {
    let Some(root) = std::env::var_os("P3R_ORACLE") else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(PathBuf::from(root).join("dump-contracts")) else {
        eprintln!("no dump-contracts folder: skipped");
        return;
    };
    let Some(file) = entries.map(|e| e.unwrap().path()).find(|p| {
        let name = p.file_name().and_then(|n| n.to_str());
        p.is_file() && name.is_some_and(|n| n.starts_with("tables-"))
    }) else {
        return;
    };
    let text = std::fs::read_to_string(file).unwrap();
    let (mut members, mut infos) = (0, 0);
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[0] {
            "enum" => {
                check_member(fields[1], fields[2], fields[3].parse().unwrap());
                members += 1;
            }
            "info" => {
                let inst = Instruction(fields[1].parse().unwrap());
                let ty = |r: p3r_shader::Result<AggregateType>| {
                    r.map_or("!".into(), |t| t.0.to_string())
                };
                let mut ours = vec![
                    ty(ast::get_dest_var_type(inst)),
                    ast::is_unary(inst).map_or("!".into(), |u| u8::from(u).to_string()),
                ];
                ours.extend((0..5).map(|i| ty(ast::get_src_var_type(inst, i))));
                assert_eq!(ours, fields[2..], "{inst:?}");
                infos += 1;
            }
            _ => panic!("unknown line {line}"),
        }
    }
    assert!(members > 300);
    assert_eq!(infos, 3 * (Instruction::Count - 1));
    eprintln!("{members} enum members, {infos} instructions");
}

/// Every helper body, reached by this game or not, as the C# builds it for each stage and subgroup size.
#[test]
fn every_helper_matches() {
    use HelperFunctionName as N;
    let Some(root) = std::env::var_os("P3R_ORACLE") else {
        return;
    };
    let folder = PathBuf::from(root).join("dump-contracts");
    let mut seen = 0;
    for stage in [
        ShaderStage::Vertex,
        ShaderStage::Fragment,
        ShaderStage::Compute,
    ] {
        for size in [32, 64] {
            let file = folder.join(format!("helpers-{}-{size}.txt", stage.value()));
            let Ok(expected) = std::fs::read_to_string(&file) else {
                continue;
            };
            let mut ir = Ir::new();
            let mut hfm = HelperFunctionManager::new(0, stage);
            for name in [N::SharedFence, N::TexelFetchScale, N::TextureSizeUnscale] {
                hfm.get_or_create_function_id(&mut ir, name).unwrap();
            }
            for name in [
                N::SharedAtomicMaxS32,
                N::SharedAtomicMinS32,
                N::SharedStore8,
                N::SharedStore16,
            ] {
                hfm.get_or_create_memory_function_id(&mut ir, name, 3)
                    .unwrap();
            }
            for name in [N::Shuffle, N::ShuffleDown, N::ShuffleUp, N::ShuffleXor] {
                hfm.get_or_create_shuffle_function_id(&mut ir, name, size)
                    .unwrap();
            }
            let code = Code::Functions(hfm.into_functions().unwrap());
            let out = save(&ir, &code, FeatureFlags::None, 0, &Default::default());
            same(&Dump::Transformed(out).write(), &expected, &file);
            seen += 1;
        }
    }
    eprintln!("helper sets: {seen}");
}

fn check_member(name: &str, member: &str, value: i64) {
    macro_rules! plain {
        ($t:ty) => {{
            let m = <$t>::from_name(member).unwrap_or_else(|| panic!("{name}.{member}"));
            assert_eq!(i64::from(m.value()), value, "{name}.{member}");
        }};
    }
    macro_rules! flags {
        ($t:ident, $($m:ident)*) => {{
            let found = match member {
                $(stringify!($m) => $t::$m,)*
                _ => panic!("{name}.{member}"),
            };
            assert_eq!(i64::from(found.0), value, "{name}.{member}");
        }};
    }
    match name {
        "Instruction" => match member {
            "Count" => assert_eq!(Instruction::Count as i64, value),
            "FP32" => assert_eq!(i64::from(Instruction::FP32.0), value),
            "FP64" => assert_eq!(i64::from(Instruction::FP64.0), value),
            "Mask" => assert_eq!(i64::from(Instruction::Mask.0), value),
            _ => assert_eq!(
                Instruction::from_dump_name(member).map(|i| i64::from(i.0)),
                Some(value),
                "{member}"
            ),
        },
        "StorageKind" => plain!(StorageKind),
        "IoVariable" => plain!(IoVariable),
        "OperandType" => plain!(OperandType),
        "TextureFormat" => plain!(TextureFormat),
        "ShaderStage" => plain!(ShaderStage),
        "InputTopology" => plain!(InputTopology),
        "OutputTopology" => assert_eq!(
            OutputTopology(value as u8).to_csharp_string(),
            member
        ),
        "TargetApi" => plain!(TargetApi),
        "TargetLanguage" => plain!(TargetLanguage),
        "TessPatchType" => plain!(TessPatchType),
        "TessSpacing" => plain!(TessSpacing),
        "AlphaTestOp" => plain!(AlphaTestOp),
        "BufferLayout" => plain!(BufferLayout),
        "AstBlockType" => plain!(AstBlockType),
        "FunctionType" => plain!(FunctionType),
        "RegisterType" => plain!(RegisterType),
        "HelperFunctionName" => plain!(HelperFunctionName),
        "SupportBufferField" => plain!(SupportBufferField),
        "TextureHandleType" => plain!(TextureHandleType),
        "TextureFlags" => {
            flags!(TextureFlags, None Bindless Gather Derivatives IntCoords LodBias LodLevel Offset Offsets Coherent
            AtomicBoundsMask AtomicDiscardResult AtomicMetal AtomicPredicateResult AtomicMask Add Minimum Maximum Increment Decrement
            BitwiseAnd BitwiseOr BitwiseXor Swap CAS)
        }
        "AggregateType" => match member {
            "ElementCountShift" => assert_eq!(i64::from(AggregateType::ElementCountShift), value),
            _ => {
                flags!(AggregateType, Invalid Void Bool FP32 FP64 S32 U32 ElementTypeMask ElementCountMask Scalar Vector2 Vector3
                Vector4 Array)
            }
        },
        "SamplerType" => {
            flags!(SamplerType, None Texture1D TextureBuffer Texture2D Texture3D TextureCube Mask Array Multisample Shadow)
        }
        "FeatureFlags" => {
            flags!(FeatureFlags, None FragCoordXY Bindless InstanceId DrawParameters RtLayer Shuffle ViewportIndex
            ViewportMask FixedFuncAttr LocalMemory SharedMemory Store VtgAsCompute DirectCbe)
        }
        "TranslationFlags" => {
            flags!(TranslationFlags, None VertexA Compute DebugMode MetalImageAtomics Ampere TaskShader MeshShader
            MetalUniformBounds MetalBufferImageBias MetalStorageBounds)
        }
        "HelperFunctionsMask" => {
            flags!(HelperFunctionsMask, MultiplyHighS32 MultiplyHighU32 SwizzleAdd FSI)
        }
        "BufferUsageFlags" => flags!(BufferUsageFlags, None Write Bounded),
        "AttributeType" => {
            flags!(AttributeType, Float Sint Uint Sscaled Uscaled Packed PackedRgb10A2Signed AnyPacked)
        }
        "TextureUsageFlags" => {
            flags!(TextureUsageFlags, None ResScaleUnsupported NeedsScaleValue ImageStore ImageCoherent)
        }
        _ => panic!("unknown enum {name}"),
    }
}
