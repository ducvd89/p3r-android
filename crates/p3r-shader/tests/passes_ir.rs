//! `BindlessElimination`, `BindlessToArray`, the transform passes and `SharedMemoryFence`, each alone: the C#'s state before the
//! pass (made by the oracle's `cs-o19`), the Rust pass, and the C#'s state after it. `P3R_ORACLE` = the oracle folder,
//! `P3R_PASS_REC` = the folder of `.pass` files; skipped when either is unset.

use p3r_shader::accessor::Accessor;
use p3r_shader::defs::IoUsage;
use p3r_shader::dump::Dump;
use p3r_shader::helpers::HelperFunctionManager;
use p3r_shader::ir::dump::{Code, load, save};
use p3r_shader::job::Job;
use p3r_shader::opt::bindless;
use p3r_shader::resources::{ResourceManager, ResourceReservations};
use p3r_shader::transform::{self, TransformContext, texture, to_array};
use p3r_shader::types::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Case {
    pass: String,
    function: usize,
    block: i32,
    types: String,
    own: usize,
    helpers: Vec<String>,
    history: Vec<String>,
    before: String,
    after: String,
    notes: Vec<String>,
}

fn cases(text: &str) -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    let mut section = "";
    for line in text.split_inclusive('\n') {
        let bare = line.strip_suffix('\n').unwrap_or(line);
        if let Some(rest) = bare.strip_prefix("=case ") {
            let w: Vec<&str> = rest.split(' ').collect();
            out.push(Case {
                pass: w[0].into(),
                function: w[1].parse().unwrap(),
                block: w[2].parse().unwrap(),
                ..Case::default()
            });
            continue;
        }
        let Some(case) = out.last_mut() else { continue };
        if let Some(types) = bare.strip_prefix("=types ") {
            case.types = types.into();
        } else if let Some(own) = bare.strip_prefix("=hfm ") {
            case.own = own.parse().unwrap();
            section = "hfm";
        } else if bare.starts_with('=') {
            section = match bare {
                "=rm" => "rm",
                "=before" => "before",
                "=after" => "after",
                "=notes" => "notes",
                _ => "",
            };
        } else {
            match section {
                "hfm" => case.helpers.push(bare.into()),
                "rm" => case.history.push(bare.into()),
                "before" => case.before.push_str(line),
                "after" => case.after.push_str(line),
                "notes" => case.notes.push(bare.into()),
                _ => {}
            }
        }
    }
    out
}

fn int(s: &str) -> i32 {
    s.parse::<i64>().unwrap_or_else(|_| panic!("number {s:?}")) as i32
}

fn types(word: &str) -> Option<HashMap<i32, SamplerType>> {
    let list = &word[2..];
    (list != "-").then(|| {
        list.split(',')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (h, t) = p.split_once(':').unwrap();
                (int(h), SamplerType(int(t) as u32))
            })
            .collect()
    })
}

fn io(s: &str) -> Option<IoUsage> {
    if s == "-" {
        return None;
    }
    let v: Vec<i32> = s.split(',').map(int).collect();
    let mut features = FeatureFlags::None;
    for (on, f) in [
        (v[0], FeatureFlags::RtLayer),
        (v[1], FeatureFlags::ViewportIndex),
        (v[2], FeatureFlags::ViewportMask),
    ] {
        if on != 0 {
            features |= f;
        }
    }
    Some(IoUsage::new(features, v[3] as u8, v[4]))
}

/// The resource manager as the calls so far left it (`tests/resources.rs` checks the answers; here only the state matters).
fn replay<'a>(
    accessor: &'a Accessor<'a>,
    history: &[String],
) -> Result<ResourceManager<'a>, String> {
    let mut manager: Option<ResourceManager<'a>> = None;
    let mut pending = None;
    let flag = |s: &str| s == "1";
    for line in history {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "resv" => {
                pending = Some(ResourceReservations::new(
                    accessor,
                    flag(f[1]),
                    flag(f[2]),
                    io(f[3]),
                    io(f[4]).unwrap(),
                ));
                continue;
            }
            "new" => {
                let stage = ShaderStage::from_value(int(f[1])).unwrap();
                manager = Some(ResourceManager::new(stage, accessor, pending.take()));
                continue;
            }
            "R" | "u" | "v" | "end" => continue,
            _ => {}
        }
        let m = manager.as_mut().ok_or("no manager")?;
        let e = |e: p3r_shader::Error| e.to_string();
        match f[0] {
            "lmem" => m.set_current_local_memory(int(f[1]), flag(f[2])),
            "smem" => m.set_current_shared_memory(int(f[1]), flag(f[2])),
            "rawlast" => {
                m.add_raw_last_entry_memory();
            }
            "rawvec" => {
                m.get_raw_vector_memory();
            }
            "cbb" => {
                m.get_constant_buffer_binding(int(f[1])).map_err(e)?;
            }
            "sbb" => {
                m.try_get_storage_buffer_binding(int(f[1]), int(f[2]), flag(f[3]));
            }
            "tex" => {
                m.get_texture_or_image_binding(
                    Instruction(int(f[1]) as u32),
                    SamplerType(int(f[2]) as u32),
                    TextureFormat::from_value(int(f[3])).unwrap(),
                    TextureFlags(int(f[4]) as u32),
                    int(f[5]),
                    int(f[6]),
                    int(f[7]),
                    flag(f[8]),
                )
                .map_err(e)?;
            }
            "usage" => m
                .set_usage_flags_for_texture_query(int(f[1]), SamplerType(int(f[2]) as u32))
                .map_err(e)?,
            "used" => m.set_used_constant_buffer_binding(int(f[1])),
            "cbs" | "ttypes" | "cbd" | "sbd" | "txd" | "imd" | "cbh" | "fti" | "fii" | "arr"
            | "nur" | "nbr" => {}
            // The Metal-only flags, always off here.
            "set" if f[2] == "0" => {}
            other => return Err(format!("a record the replay does not know: {other}")),
        }
    }
    manager.ok_or_else(|| "no manager".into())
}

fn first_difference(got: &str, want: &str) -> String {
    let at = got
        .lines()
        .zip(want.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| got.lines().count().min(want.lines().count()));
    format!(
        "line {}: got {:?} want {:?}",
        at + 1,
        got.lines().nth(at),
        want.lines().nth(at)
    )
}

fn check(job: &Job, case: &Case) -> Result<bool, String> {
    let mut words = case.types.split(' ');
    let accessor = Accessor::with_types(
        job,
        &[],
        types(words.next().unwrap()),
        types(words.next().unwrap()),
    );
    let Ok(Dump::Transformed(dump)) = Dump::parse(&case.before) else {
        return Err("the dump before does not parse".into());
    };
    let mut loaded = load(&dump).map_err(|e| e.to_string())?;
    let mut rm = replay(&accessor, &case.history)?;
    // What callers write straight into the properties.
    rm.properties.shared_spill = loaded.properties.shared_spill;
    rm.properties.uses_physical_pointers = loaded.properties.uses_physical_pointers;
    let Code::Functions(mut functions) =
        std::mem::replace(&mut loaded.code, Code::Linear(Vec::new()))
    else {
        return Err("not a graph dump".into());
    };
    let ir = &mut loaded.ir;
    let replayed = save(
        ir,
        &Code::Functions(functions.clone()),
        loaded.used_features,
        0,
        &rm.properties,
    )
    .resources;
    if replayed != dump.resources {
        return Err("the replayed resources differ from the dump's before the pass".into());
    }
    let stage = match job.stage.as_str() {
        "cs" => ShaderStage::Compute,
        "vs" => ShaderStage::Vertex,
        "gs" => ShaderStage::Geometry,
        _ => ShaderStage::Fragment,
    };
    let mut hfm = HelperFunctionManager::new(case.own, stage);
    let notes_before = accessor.notes().len();
    let mut used = loaded.used_features;
    let err = |e: p3r_shader::Error| e.to_string();

    if case.pass == "fence" {
        for (i, f) in functions.iter().enumerate() {
            if i < case.own {
                hfm.set_function(i, f.clone()).map_err(err)?;
            } else {
                hfm.add_function(f.clone());
            }
        }
        transform::shared_memory_fence(ir, &mut hfm, stage, used).map_err(err)?;
    } else {
        // Every creation writes "add", a creation by name its line after it; only `GlobalToStorage`'s have none.
        for (at, line) in case.helpers.iter().enumerate() {
            if line != "add" {
                continue;
            }
            let next = case.helpers.get(at + 1).map_or("add", String::as_str);
            let w: Vec<&str> = next.split(' ').collect();
            let name = |s: &str| HelperFunctionName::from_value(int(s)).unwrap();
            match w[0] {
                "get" => {
                    hfm.get_or_create_function_id(ir, name(w[1])).map_err(err)?;
                }
                "getm" => {
                    hfm.get_or_create_memory_function_id(ir, name(w[1]), int(w[2]))
                        .map_err(err)?;
                }
                "shuffle" => {
                    hfm.get_or_create_shuffle_function_id(ir, name(w[1]), int(w[2]))
                        .map_err(err)?;
                }
                _ => {
                    hfm.add_function(functions[0].clone());
                }
            }
        }
        let blocks = functions[0].blocks.clone();
        let block = |b: i32| blocks[b as usize];
        match case.pass.as_str() {
            "flh" => bindless::forward_local_handles(ir, &blocks, &rm, &hfm, &accessor),
            "toarray" => to_array::run_pass(ir, block(case.block), &mut rm, &accessor),
            "elim-defer" => bindless::run_pass(ir, block(case.block), &mut rm, &accessor, true),
            "elim" => bindless::run_pass(ir, block(case.block), &mut rm, &accessor, false),
            pass => {
                let pass = match pass {
                    "DrawParametersReplace" => {
                        Some(transform::draw_parameters::run_pass as transform::Pass)
                    }
                    "ForcePreciseEnable" => {
                        Some(transform::force_precise::run_pass as transform::Pass)
                    }
                    "TexturePass" => Some(texture::run_pass as transform::Pass),
                    "SharedStoreSmallIntCas" => {
                        Some(transform::shared_store::run_pass as transform::Pass)
                    }
                    "ShufflePass" => Some(transform::shuffle::run_pass as transform::Pass),
                    // Not ported: the game has no matrix instructions, and it must have nothing to do.
                    "TensorPass" => None,
                    other => return Err(format!("unknown pass {other}")),
                };
                match pass {
                    Some(pass) => transform::run(
                        &mut TransformContext {
                            ir,
                            hfm: &mut hfm,
                            blocks: &blocks,
                            resource_manager: &mut rm,
                            accessor: &accessor,
                            stage,
                            used_features: &mut used,
                        },
                        pass,
                    ),
                    None => Ok(()),
                }
            }
        }
        .map_err(err)?;
    }

    if case.pass == "fence" {
        functions = hfm.functions().iter().filter_map(|f| f.clone()).collect();
    }
    let got = Dump::Transformed(save(
        ir,
        &Code::Functions(functions),
        used,
        0,
        &rm.properties,
    ))
    .write();
    if got != case.after {
        return Err(first_difference(&got, &case.after));
    }
    let notes = accessor.notes().split_off(notes_before);
    if notes != case.notes {
        return Err(format!("notes {notes:?} want {:?}", case.notes));
    }
    Ok(got != case.before || !notes.is_empty())
}

fn shader(oracle: &Path, file: &Path, stats: &mut BTreeMap<String, (usize, usize)>) -> Vec<String> {
    let key = file.file_stem().unwrap().to_str().unwrap().to_string();
    let job = std::fs::read_to_string(oracle.join("all/jobs").join(format!("{key}.json"))).unwrap();
    let job = &Job::parse_file(&job).unwrap()[0];
    let text = std::fs::read_to_string(file).unwrap();
    let mut bad = Vec::new();
    for case in cases(&text) {
        let entry = stats.entry(case.pass.clone()).or_default();
        entry.0 += 1;
        match check(job, &case) {
            Ok(changed) => entry.1 += usize::from(changed),
            Err(e) => bad.push(format!(
                "{key} {} function {} block {}: {e}",
                case.pass, case.function, case.block
            )),
        }
    }
    bad
}

#[test]
fn passes_match() {
    let (Some(oracle), Some(rec)) = (
        std::env::var_os("P3R_ORACLE"),
        std::env::var_os("P3R_PASS_REC"),
    ) else {
        eprintln!("P3R_ORACLE or P3R_PASS_REC is unset: skipped");
        return;
    };
    let oracle = PathBuf::from(oracle);
    let mut files: Vec<PathBuf> = std::fs::read_dir(rec)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "pass"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .pass files");
    let mut stats = BTreeMap::new();
    let mut bad = Vec::new();
    for file in &files {
        bad.extend(shader(&oracle, file, &mut stats));
    }
    eprintln!(
        "{} shaders; per pass (cases, changed by it): {stats:?}",
        files.len()
    );
    assert!(
        bad.is_empty(),
        "{} cases differ, first: {:#?}",
        bad.len(),
        &bad[..bad.len().min(8)]
    );
}
