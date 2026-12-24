//! `opt::g2s` alone, against dumps of the C# taken before and after `GlobalToStorage.RunPass` (`<oracle>/cs-o20`, `P3R_O20=<folder>`).
//! Reads `$P3R_ORACLE/all/{jobs,code}` and `$P3R_O20_REC/<key>/<function>.*`; skips without them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use p3r_shader::accessor::Accessor;
use p3r_shader::dump::Dump;
use p3r_shader::helpers::HelperFunctionManager;
use p3r_shader::ir::dump::{Code, load, save};
use p3r_shader::job::Job;
use p3r_shader::opt::g2s;
use p3r_shader::resources::ResourceManager;
use p3r_shader::types::{ShaderStage, TargetLanguage};

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

struct State {
    ampere: bool,
    /// Mutation runs only: GLSL (the compare-and-swap forms of signed atomics), and a host with address banks and aligned buffers.
    glsl: bool,
    host: bool,
    functions: usize,
    own_functions: usize,
    binding: i32,
    raw_vector: i32,
    /// cb slot, cb offset, slot, binding, written
    buffers: Vec<[i32; 5]>,
}

fn state(text: &str) -> Result<State, String> {
    let mut state = State {
        ampere: false,
        glsl: false,
        host: false,
        functions: 0,
        own_functions: 0,
        binding: 0,
        raw_vector: -1,
        buffers: Vec::new(),
    };
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let number = |at: usize| -> Result<i32, String> {
            fields
                .get(at)
                .and_then(|f| f.parse().ok())
                .ok_or_else(|| format!("bad state line {line}"))
        };
        match fields[0] {
            "ampere" => state.ampere = number(1)? != 0,
            "language" => state.glsl = fields.get(1) == Some(&"Glsl"),
            "host" => state.host = number(1)? != 0,
            "functions" => {
                state.functions = number(1)? as usize;
                state.own_functions = number(2)? as usize;
            }
            "binding" => state.binding = number(1)?,
            "rawvec" => state.raw_vector = number(1)?,
            "used" => {}
            "sb" => {
                state
                    .buffers
                    .push([number(1)?, number(2)?, number(3)?, number(4)?, number(5)?])
            }
            _ => return Err(format!("unknown state line {line}")),
        }
    }
    Ok(state)
}

fn stage(name: &str) -> Result<ShaderStage, String> {
    match name {
        "vs" => Ok(ShaderStage::Vertex),
        "gs" => Ok(ShaderStage::Geometry),
        "ps" => Ok(ShaderStage::Fragment),
        "cs" => Ok(ShaderStage::Compute),
        other => Err(format!("stage {other}")),
    }
}

/// Uses up binding numbers until the accessor's next one is `next`.
fn skip_bindings(accessor: &Accessor, at: &mut i32, next: i32) -> Result<(), String> {
    if *at > next {
        return Err(format!("binding {next} is already past"));
    }
    while *at < next {
        accessor.create_constant_buffer_binding(0);
        *at += 1;
    }
    Ok(())
}

fn first_difference(what: &str, got: &str, expected: &str) -> String {
    let line = got
        .lines()
        .zip(expected.lines())
        .take_while(|(a, b)| a == b)
        .count();
    format!(
        "{what} differs at line {}: got {:?}, expected {:?}",
        line + 1,
        got.lines().nth(line),
        expected.lines().nth(line)
    )
}

fn check(job: &Job, code: &[u8], dir: &Path, function: &str) -> Result<(), String> {
    let file = |suffix: &str| read(&dir.join(format!("{function}.{suffix}")));
    let before = state(&file("state")?)?;
    // No "after": the C# threw in the pass (mutation runs), and so must the port fail.
    let threw = !dir.join(format!("{function}.after")).exists();

    let Dump::Transformed(dump) = Dump::parse(&file("before")?).map_err(|e| e.to_string())? else {
        return Err("not a C dump".into());
    };
    let mut loaded = load(&dump).map_err(|e| e.to_string())?;
    let Code::Functions(mut functions) = loaded.code else {
        return Err("no graphs".into());
    };
    let main = functions.pop().ok_or("no function")?;

    let mut job = job.clone();
    if before.host {
        job.ssbo_align = None;
    }
    let accessor = Accessor::new(&job, code);
    let stage = stage(&job.stage)?;
    let mut rm = ResourceManager::new(stage, &accessor, None);
    // The state before the pass, made through the manager's own calls; the properties are the dump's.
    for _ in 0..before.raw_vector.max(0) {
        rm.add_raw_last_entry_memory();
    }
    if before.raw_vector >= 0 {
        rm.get_raw_vector_memory();
    }
    let mut buffers = before.buffers.clone();
    buffers.sort_by_key(|b| b[2]);
    let mut at = 1;
    for [cb_slot, cb_offset, _, binding, written] in buffers {
        skip_bindings(&accessor, &mut at, binding)?;
        rm.try_get_storage_buffer_binding(cb_slot, cb_offset, written != 0)
            .ok_or("no storage binding")?;
        at += 1;
    }
    skip_bindings(&accessor, &mut at, before.binding)?;
    rm.properties = loaded.properties;

    let mut hfm = HelperFunctionManager::new(before.own_functions, stage);
    for _ in before.own_functions..before.functions {
        hfm.add_function(main.clone());
    }

    let ran = g2s::run_pass(
        &mut loaded.ir,
        &mut hfm,
        &main.blocks,
        &mut rm,
        &accessor,
        if before.glsl {
            TargetLanguage::Glsl
        } else {
            TargetLanguage::Spirv
        },
        before.ampere,
    );
    if threw {
        return match ran {
            Err(_) => Ok(()),
            Ok(()) => Err("the C# threw, the port did not".into()),
        };
    }
    ran.map_err(|e| e.to_string())?;
    let after = state(&file("after-state")?)?;

    let mut out = vec![main];
    for f in &hfm.functions()[before.functions..] {
        out.push(f.clone().ok_or("an empty helper")?);
    }
    let got = Dump::Transformed(save(
        &loaded.ir,
        &Code::Functions(out),
        loaded.used_features,
        loaded.clip_distances_written,
        &rm.properties,
    ))
    .write();
    let expected = file("after")?;
    if got != expected {
        return Err(first_difference("IR", &got, &expected));
    }

    let notes: String = accessor.notes().iter().map(|n| format!("{n}\n")).collect();
    if notes != file("notes")? {
        return Err(first_difference("notes", &notes, &file("notes")?));
    }

    let mut got: Vec<[i32; 4]> = rm
        .get_storage_buffer_descriptors()
        .iter()
        .map(|d| {
            [
                i32::from(d.sb_cb_slot),
                i32::from(d.sb_cb_offset),
                d.binding,
                i32::from(d.flags.0 != 0),
            ]
        })
        .collect();
    let mut expected: Vec<[i32; 4]> = after
        .buffers
        .iter()
        .map(|b| [b[0], b[1], b[3], b[4]])
        .collect();
    got.sort_unstable();
    expected.sort_unstable();
    if got != expected {
        return Err(format!("buffers {got:?}, expected {expected:?}"));
    }
    let next = accessor.create_constant_buffer_binding(0).binding;
    if next != after.binding {
        return Err(format!("next binding {next}, expected {}", after.binding));
    }
    Ok(())
}

#[test]
fn global_to_storage_matches_the_oracle() {
    let (Some(oracle), Some(records)) = (
        std::env::var_os("P3R_ORACLE").map(PathBuf::from),
        std::env::var_os("P3R_O20_REC").map(PathBuf::from),
    ) else {
        eprintln!("P3R_ORACLE or P3R_O20_REC not set: skipped");
        return;
    };
    let mut keys: Vec<PathBuf> = std::fs::read_dir(&records)
        .expect("records")
        .map(|e| e.expect("entry").path())
        .collect();
    keys.sort();
    assert!(!keys.is_empty());

    let next = AtomicUsize::new(0);
    let functions = AtomicUsize::new(0);
    let helpers = AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while let Some(dir) = keys.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let key = dir.file_name().unwrap_or_default().to_string_lossy();
                    let run = || -> Result<(), String> {
                        let job = read(&oracle.join(format!("all/jobs/{key}.json")))?;
                        let job = Job::parse_file(&format!("[{job}]"))
                            .map_err(|e| format!("{e:?}"))?
                            .remove(0);
                        let code = std::fs::read(oracle.join(format!("all/code/{key}.bin")))
                            .map_err(|e| e.to_string())?;
                        for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
                            let path = entry.map_err(|e| e.to_string())?.path();
                            if path.extension().is_some_and(|e| e == "state") {
                                let function =
                                    path.file_stem().unwrap_or_default().to_string_lossy();
                                check(&job, &code, dir, &function)?;
                                functions.fetch_add(1, Ordering::Relaxed);
                                let after = read(&dir.join(format!("{function}.after")))
                                    .unwrap_or_default();
                                let count =
                                    after.lines().filter(|l| l.starts_with("func ")).count();
                                helpers.fetch_add(count.saturating_sub(1), Ordering::Relaxed);
                            }
                        }
                        Ok(())
                    };
                    if let Err(e) = run() {
                        failures.lock().expect("lock").push(format!("{key}: {e}"));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().expect("lock");
    eprintln!(
        "{} shaders, {} functions, {} helpers, {} failures",
        keys.len(),
        functions.load(Ordering::Relaxed),
        helpers.load(Ordering::Relaxed),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{:#?}",
        &failures[..failures.len().min(20)]
    );
}
