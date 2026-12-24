//! SSA (`ssa`) and the optimizer (`opt`) against the oracle's per-function dumps (`<oracle>/s16-rec`, its README). `P3R_ORACLE` names
//! the oracle; `P3R_S16` another folder of per-function dumps, `P3R_S16B` another folder with `<key>/dump-b.txt`. Skipped without them.

use p3r_shader::ast::ShaderProperties;
use p3r_shader::dump::Dump;
use p3r_shader::ir::dump::{Code, Loaded, load, save};
use p3r_shader::ir::{ControlFlowGraph, Function, OpId};
use p3r_shader::{opt, ssa};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn folders() -> Option<(PathBuf, PathBuf)> {
    let oracle = PathBuf::from(std::env::var_os("P3R_ORACLE")?);
    let points =
        std::env::var_os("P3R_S16").map_or_else(|| oracle.join("s16-rec/dump"), PathBuf::from);
    let emitted = std::env::var_os("P3R_S16B").map_or_else(|| oracle.join("corpus"), PathBuf::from);
    points.is_dir().then_some((points, emitted))
}

fn keys(points: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(points)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn read(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok()
}

fn loaded(file: &Path, text: &str) -> Loaded {
    let dump = Dump::parse(text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let (Dump::Transformed(d) | Dump::Emitted(d)) = dump else {
        panic!("{}: not an IR dump", file.display());
    };
    load(&d).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

#[track_caller]
fn same(made: &str, expected: &str, what: &str) {
    if made != expected {
        let line = made.lines().zip(expected.lines()).position(|(a, b)| a != b);
        let at = line.unwrap_or_else(|| made.lines().count().min(expected.lines().count()));
        panic!(
            "{what}: differs at line {}\n  made {:?}\n  C#   {:?}",
            at + 1,
            made.lines().nth(at),
            expected.lines().nth(at)
        );
    }
}

/// The lines that do not describe resources or features: those change with the passes of earlier functions.
fn code_lines(text: &str) -> String {
    const OTHER: [&str; 9] = [
        "feat ", "cbuf ", "sbuf ", "texdef ", "imgdef ", "lmem ", "smem ", "spill ", "phys ",
    ];
    text.lines()
        .filter(|l| !OTHER.iter().any(|tag| l.starts_with(tag)))
        .map(|l| format!("{l}\n"))
        .collect()
}

#[test]
fn ssa_from_dump_b() {
    let Some((points, emitted)) = folders() else {
        eprintln!("no oracle or dumps: skipped");
        return;
    };
    let (mut shaders, mut functions, mut extra) = (0, 0, 0);
    for dir in keys(&points) {
        let key = dir.file_name().unwrap().to_owned();
        let file = emitted.join(&key).join("dump-b.txt");
        let Some(text) = read(&file) else { continue };
        if read(&dir.join("f0-b2.txt")).is_none() {
            continue;
        }
        let mut l = loaded(&file, &text);
        let Code::Linear(code) = &l.code else {
            panic!("{}: not dump B", file.display());
        };
        let code: Vec<Vec<OpId>> = code.clone();
        let what = |i: usize| format!("{} function {i}", key.to_string_lossy());

        let cfgs: Vec<ControlFlowGraph> = code
            .iter()
            .enumerate()
            .map(|(i, f)| {
                ControlFlowGraph::create(&mut l.ir, f)
                    .unwrap_or_else(|e| panic!("{}: {e}", what(i)))
            })
            .collect();
        let frus: Vec<_> = cfgs
            .iter()
            .enumerate()
            .map(|(i, cfg)| {
                (i != 0).then(|| {
                    ssa::register_usage::run_pass(&mut l.ir, cfg)
                        .unwrap_or_else(|e| panic!("{}: {e}", what(i)))
                })
            })
            .collect();
        for (i, cfg) in cfgs.iter().enumerate() {
            ssa::prepare(&mut l.ir, cfg, &frus).unwrap_or_else(|e| panic!("{}: {e}", what(i)));
            let function = Function {
                blocks: cfg.blocks.clone(),
                name: format!("fun{i}"),
                returns_value: false,
                in_arguments_count: frus[i].as_ref().map_or(0, |f| f.in_arguments.len() as i32),
                out_arguments_count: frus[i].as_ref().map_or(0, |f| f.out_arguments.len() as i32),
            };
            let out = save(
                &l.ir,
                &Code::Functions(vec![function]),
                l.used_features,
                l.clip_distances_written,
                &l.properties,
            );
            let file = dir.join(format!("f{i}-b2.txt"));
            let expected = read(&file).unwrap_or_else(|| panic!("{}: missing", file.display()));
            same(
                &code_lines(&Dump::Transformed(out).write()),
                &code_lines(&expected),
                &what(i),
            );
            functions += 1;
            extra += usize::from(i != 0);
        }
        shaders += 1;
    }
    eprintln!("b -> b2: {shaders} shaders, {functions} functions ({extra} called ones) equal");
}

/// `ResourceManager.TryGetConstantBufferSlot` as far as the dump tells: the buffers are named `<stage>_c<slot>`.
fn cbuf_slots(properties: &ShaderProperties) -> HashMap<i32, i32> {
    let mut slots: HashMap<i32, i32> = HashMap::new();
    for buffer in properties.constant_buffers.values() {
        let slot = buffer
            .name
            .rsplit_once("_c")
            .and_then(|(_, n)| n.parse::<i32>().ok());
        if let Some(slot) = slot {
            let entry = slots.entry(buffer.binding).or_insert(slot);
            *entry = (*entry).min(slot);
        }
    }
    slots
}

/// Loads `f<i>-<from>.txt`, runs `pass` on each function's graph and compares with `f<i>-<to>.txt`.
fn pass_between(from: &str, to: &str) -> usize {
    let Some((points, _)) = folders() else {
        eprintln!("no oracle or dumps: skipped");
        return 0;
    };
    let mut done = 0;
    for dir in keys(&points) {
        for i in 0.. {
            let file = dir.join(format!("f{i}-{from}.txt"));
            let Some(text) = read(&file) else { break };
            let Some(expected) = read(&dir.join(format!("f{i}-{to}.txt"))) else {
                continue;
            };
            let what = format!("{} {from}->{to} function {i}", dir.display());
            let mut l = loaded(&file, &text);
            let Code::Functions(functions) = &l.code else {
                panic!("{what}: no graphs");
            };
            let blocks = functions[0].blocks.clone();
            let slots = cbuf_slots(&l.properties);
            opt::run_optimization_passes(&mut l.ir, &blocks, &|b| slots.get(&b).copied())
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            let out = save(
                &l.ir,
                &l.code,
                l.used_features,
                l.clip_distances_written,
                &l.properties,
            );
            same(&Dump::Transformed(out).write(), &expected, &what);
            done += 1;
        }
    }
    eprintln!("{from} -> {to}: {done} functions equal");
    done
}

#[test]
fn first_optimization_passes() {
    pass_between("b2", "o1");
}

#[test]
fn last_optimization_passes() {
    pass_between("be2", "o2");
}

/// The graphs and register usage of a dump B; `Err` is the function the C# would fail at.
fn graphs(
    l: &mut Loaded,
    code: &[Vec<OpId>],
) -> p3r_shader::Result<(
    Vec<ControlFlowGraph>,
    Vec<Option<ssa::FunctionRegisterUsage>>,
)> {
    let cfgs = code
        .iter()
        .map(|f| ControlFlowGraph::create(&mut l.ir, f))
        .collect::<p3r_shader::Result<Vec<_>>>()?;
    let frus = cfgs
        .iter()
        .enumerate()
        .map(|(i, cfg)| {
            (i != 0)
                .then(|| ssa::register_usage::run_pass(&mut l.ir, cfg))
                .transpose()
        })
        .collect::<p3r_shader::Result<Vec<_>>>()?;
    Ok((cfgs, frus))
}

/// One step of the fuzzer's C# (`NxFuzz16.cs`), from the file before it.
fn step(file: &Path, name: &str) -> p3r_shader::Result<String> {
    let mut l = loaded(file, &read(file).unwrap());
    let Code::Functions(functions) = &l.code else {
        panic!("{}: no graphs", file.display());
    };
    let blocks = functions[0].blocks.clone();
    let slots = cbuf_slots(&l.properties);
    if name == "ew" {
        for &b in &blocks {
            opt::eliminate_multiply_by_fragment_coord_w(&mut l.ir, b)?;
        }
    } else {
        opt::run_optimization_passes(&mut l.ir, &blocks, &|b| slots.get(&b).copied())?;
    }
    let out = save(
        &l.ir,
        &l.code,
        l.used_features,
        l.clip_distances_written,
        &l.properties,
    );
    Ok(Dump::Transformed(out).write())
}

/// Random programs (`P3R_S16_FUZZ`, default `<oracle>/s16-rec/fuzz`): every step equal, and an error where the C# throws.
#[test]
fn random_programs() {
    let folder = std::env::var_os("P3R_S16_FUZZ")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("P3R_ORACLE").map(|o| PathBuf::from(o).join("s16-rec/fuzz")));
    let Some(folder) = folder.filter(|f| f.is_dir()) else {
        eprintln!("no fuzz folder: skipped");
        return;
    };
    let (mut steps, mut errors) = (0, 0);
    let mut changed = [0usize; 4];
    for dir in keys(&folder) {
        let file = dir.join("dump-b.txt");
        let Some(text) = read(&file) else { continue };
        let failed = read(&dir.join("error")).map(|e| e.lines().next().unwrap().to_string());
        let what = dir.display().to_string();
        let mut l = loaded(&file, &text);
        let Code::Linear(code) = &l.code else {
            panic!("{what}: not dump B");
        };
        let code = code.clone();
        let (cfgs, frus) = match graphs(&mut l, &code) {
            Ok(made) => made,
            Err(e) => {
                assert_eq!(failed.as_deref(), Some("cfg"), "{what}: {e}");
                errors += 1;
                continue;
            }
        };
        assert_ne!(failed.as_deref(), Some("cfg"), "{what}: the C# failed");
        'functions: for (i, cfg) in cfgs.iter().enumerate() {
            let prepared = ssa::prepare(&mut l.ir, cfg, &frus);
            if let Err(e) = &prepared {
                assert_eq!(failed, Some(format!("ssa {i}")), "{what}: {e}");
                errors += 1;
                break;
            }
            assert_ne!(failed, Some(format!("ssa {i}")), "{what}: the C# failed");
            let function = Function {
                blocks: cfg.blocks.clone(),
                name: format!("fun{i}"),
                returns_value: false,
                in_arguments_count: frus[i].as_ref().map_or(0, |f| f.in_arguments.len() as i32),
                out_arguments_count: frus[i].as_ref().map_or(0, |f| f.out_arguments.len() as i32),
            };
            let out = save(
                &l.ir,
                &Code::Functions(vec![function]),
                l.used_features,
                l.clip_distances_written,
                &l.properties,
            );
            let b2 = dir.join(format!("f{i}-b2.txt"));
            let expected = read(&b2).unwrap();
            same(
                &code_lines(&Dump::Transformed(out).write()),
                &code_lines(&expected),
                &format!("{what} b2 {i}"),
            );
            steps += 1;
            let mut from = b2;
            for (n, name) in ["o1", "ew", "o2"].into_iter().enumerate() {
                let to = dir.join(format!("f{i}-{name}.txt"));
                match step(&from, name) {
                    Ok(made) => {
                        let expected = read(&to).unwrap_or_else(|| {
                            panic!("{what} {name} {i}: the C# failed: {failed:?}")
                        });
                        same(&made, &expected, &format!("{what} {name} {i}"));
                        changed[n] += usize::from(Some(made) != read(&from));
                    }
                    Err(e) => {
                        assert_eq!(failed, Some(format!("{name} {i}")), "{what}: {e}");
                        errors += 1;
                        break 'functions;
                    }
                }
                steps += 1;
                from = to;
            }
        }
    }
    eprintln!(
        "random programs: {steps} steps equal, {errors} errors where the C# throws; changed by o1/ew/o2: {changed:?}"
    );
}
