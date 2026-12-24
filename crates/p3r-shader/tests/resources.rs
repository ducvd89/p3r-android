//! Replays recordings of every call to the C#'s `ResourceManager` (made by the oracle's `cs-t17`) and compares every answer, the final
//! `ShaderProperties` and `res.json`. `P3R_ORACLE` = the oracle folder, `P3R_REC` = the recordings; skipped when either is unset.

use p3r_shader::accessor::Accessor;
use p3r_shader::ast::ShaderProperties;
use p3r_shader::defs::{IoUsage, ShaderDefinitions};
use p3r_shader::dump::{self, Dump};
use p3r_shader::ir::{Function, Ir};
use p3r_shader::job::{Job, Resources};
use p3r_shader::resources::*;
use p3r_shader::types::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn int(s: &str) -> i32 {
    s.parse::<i64>().unwrap_or_else(|_| panic!("number {s:?}")) as i32
}

fn flag(s: &str) -> bool {
    s == "1"
}

fn stage(s: &str) -> ShaderStage {
    ShaderStage::from_value(int(s)).unwrap()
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

fn bufs(a: &[BufferDescriptor]) -> String {
    a.iter()
        .map(|b| {
            format!(
                "{},{},{},{},{},{},{}",
                b.set, b.binding, b.slot, b.sb_cb_slot, b.sb_cb_offset, b.flags.0, b.fixed_size
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn texs(a: &[TextureDescriptor]) -> String {
    a.iter()
        .map(|t| {
            format!(
                "{},{},{},{},{},{},{},{},{},{}",
                t.set,
                t.binding,
                t.kind.0,
                t.format.value(),
                t.cbuf_slot,
                t.handle_index,
                t.array_length,
                i32::from(t.separate),
                t.flags.0,
                t.buffer_bias
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn option(v: Option<i32>) -> String {
    v.map_or("-".into(), |v| v.to_string())
}

/// The resource lines of a dump, as the C#'s `NxDump.Resources` writes them.
fn resource_lines(properties: &ShaderProperties) -> Vec<String> {
    let text = Dump::Transformed(dump::Ir {
        used_features: 0,
        clip_distances_written: 0,
        functions: Vec::new(),
        locals: Vec::new(),
        resources: properties.to_dump(),
    })
    .write();
    text.lines()
        .skip(2)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

const RESOURCE_TAGS: [&str; 8] = [
    "cbuf", "sbuf", "texdef", "imgdef", "lmem", "smem", "spill", "phys",
];

fn dump_resource_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| {
            l.split(' ')
                .next()
                .is_some_and(|tag| RESOURCE_TAGS.contains(&tag))
        })
        .map(String::from)
        .collect()
}

/// What the callers write straight into the properties (`SpillSharedMemory`, `GlobalToStorage`), taken from the recording's end.
fn direct_writes(m: &mut ResourceManager, text: &str) {
    for r in text.lines().filter_map(|l| l.strip_prefix("R\t")) {
        let w: Vec<&str> = r.split(' ').collect();
        if w[0] == "phys" {
            m.properties.uses_physical_pointers = w[1] == "1";
        } else if w[0] == "spill" {
            m.properties.shared_spill = Some(p3r_shader::ast::SharedSpillInfo {
                memory_id: int(w[1]),
                binding: int(w[2]),
                words: int(w[3]),
            });
        }
    }
}

struct UnifyOp {
    inst: u32,
    kind: u32,
    flags: u32,
    set: i32,
    binding: i32,
    sources: Vec<String>,
}

fn unify_op(f: &[&str]) -> UnifyOp {
    UnifyOp {
        inst: int(f[1]) as u32,
        kind: int(f[2]) as u32,
        flags: int(f[3]) as u32,
        set: int(f[4]),
        binding: int(f[5]),
        sources: f[6]
            .split(',')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
    }
}

/// Returns how many sessions and calls were replayed, and whether `UnifyArrayTypes` changed an op.
fn replay(
    oracle: &Path,
    rec: &Path,
    stats: &mut BTreeMap<String, usize>,
) -> std::result::Result<(), String> {
    let key = rec.file_stem().unwrap().to_str().unwrap().to_string();
    // `cs-t17`'s `--fuzz` recordings (random calls) belong to no shader: any job gives the accessor, and there is no res.json.
    let fuzz = key.starts_with("fuzz-");
    let job_key = if fuzz {
        let keys = std::fs::read_to_string(oracle.join("all/keys")).map_err(|e| e.to_string())?;
        keys.lines().next().ok_or("no keys")?.to_string()
    } else {
        key.clone()
    };
    let job_text = std::fs::read_to_string(oracle.join("all/jobs").join(format!("{job_key}.json")))
        .map_err(|e| e.to_string())?;
    let job = &Job::parse_file(&job_text).map_err(|e| e.to_string())?[0];
    let text = std::fs::read_to_string(rec).map_err(|e| e.to_string())?;

    let accessors: Vec<Accessor> = text
        .lines()
        .filter(|l| l.starts_with("new\t"))
        .map(|_| Accessor::new(job, &[]))
        .collect();
    let mut sessions = accessors.iter();
    let mut manager: Option<ResourceManager> = None;
    let mut accessor: Option<&Accessor> = None;
    let mut pending: Option<ResourceReservations> = None;
    let mut before: Vec<UnifyOp> = Vec::new();
    let mut after: Vec<UnifyOp> = Vec::new();
    let mut info: Option<ShaderProgramInfo> = None;
    let mut expected_lines: Vec<String> = Vec::new();

    for (number, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let fail = |what: &str, got: String| {
            Err(format!("{key} line {}: {} {what}: {got}", number + 1, f[0]))
        };
        macro_rules! check {
            ($got:expr, $want:expr) => {{
                let got = $got.to_string();
                if got != $want {
                    return fail("answer", format!("{got} want {}", $want));
                }
            }};
        }
        *stats.entry(f[0].to_string()).or_default() += 1;
        match f[0] {
            "resv" => {
                let a = accessor.unwrap_or_else(|| sessions.clone().next().unwrap());
                let r = ResourceReservations::new(
                    a,
                    flag(f[1]),
                    flag(f[2]),
                    io(f[3]),
                    io(f[4]).unwrap(),
                );
                check!(r.reserved_constant_buffers, f[5]);
                check!(r.reserved_storage_buffers, f[6]);
                check!(r.reserved_textures, f[7]);
                check!(r.reserved_images, f[8]);
                check!(r.input_size_per_invocation, f[9]);
                check!(r.output_size_per_invocation, f[10]);
                let offsets: Vec<String> = r
                    .offsets()
                    .iter()
                    .map(|(d, v)| {
                        format!(
                            "{},{},{},{},{v}",
                            d.storage_kind.value(),
                            d.io_variable.value(),
                            d.location,
                            d.component
                        )
                    })
                    .collect();
                check!(offsets.join(";"), f[11]);
                pending = Some(r);
            }
            "new" => {
                accessor = sessions.next();
                let reservations = pending.take();
                check!(u8::from(reservations.is_some()), f[2]);
                manager = Some(ResourceManager::new(
                    stage(f[1]),
                    accessor.unwrap(),
                    reservations,
                ));
            }
            "R" => expected_lines.push(f[1..].join("\t")),
            "u" => before.push(unify_op(&f)),
            "v" => after.push(unify_op(&f)),
            _ => {
                let m = manager.as_mut().ok_or("no manager")?;
                match f[0] {
                    "set" => {
                        let v = flag(f[2]);
                        match f[1] {
                            "UniformBounds" => m.set_uniform_bounds(v),
                            "BufferImageBias" => m.set_buffer_image_bias(v),
                            _ => m.set_storage_bounds(v),
                        }
                        .map_err(|e| e.to_string())?;
                    }
                    "lmem" => {
                        m.set_current_local_memory(int(f[1]), flag(f[2]));
                        check!(m.local_memory_id, f[3]);
                    }
                    "smem" => {
                        m.set_current_shared_memory(int(f[1]), flag(f[2]));
                        check!(m.shared_memory_id, f[3]);
                    }
                    "hmma" => check!(m.get_hmma_scratch_memory_id(int(f[1])), f[2]),
                    "vac" => {
                        let topology = InputTopology::from_value(int(f[2])).unwrap();
                        m.set_vertex_as_compute_local_memories(stage(f[1]), topology)
                            .map_err(|e| e.to_string())?;
                        check!(m.local_vertex_data_memory_id, f[3]);
                    }
                    "rawlast" => check!(m.add_raw_last_entry_memory(), f[1]),
                    "rawvec" => check!(m.get_raw_vector_memory(), f[1]),
                    "cbb" => check!(
                        m.get_constant_buffer_binding(int(f[1]))
                            .map_err(|e| e.to_string())?,
                        f[2]
                    ),
                    "nur" => m.note_uniform_read(int(f[1]), flag(f[2]), int(f[3])),
                    "nbr" => m.note_buffer_resource(flag(f[1]), int(f[2]), int(f[3])),
                    "sbb" => check!(
                        option(m.try_get_storage_buffer_binding(int(f[1]), int(f[2]), flag(f[3]))),
                        f[4]
                    ),
                    "cbs" => check!(option(m.try_get_constant_buffer_slot(int(f[1]))), f[2]),
                    "tex" => {
                        let pair = m
                            .get_texture_or_image_binding(
                                Instruction(int(f[1]) as u32),
                                SamplerType(int(f[2]) as u32),
                                TextureFormat::from_value(int(f[3])).unwrap(),
                                TextureFlags(int(f[4]) as u32),
                                int(f[5]),
                                int(f[6]),
                                int(f[7]),
                                flag(f[8]),
                            )
                            .map_err(|e| e.to_string())?;
                        check!(pair.set_index, f[9]);
                        check!(pair.binding, f[10]);
                    }
                    "ttypes" => {
                        let types: Vec<String> = m
                            .get_texture_types(int(f[1]), int(f[2]), flag(f[3]))
                            .iter()
                            .map(|t| t.0.to_string())
                            .collect();
                        check!(types.join(","), f[4]);
                    }
                    "unify" => {
                        let mut ir = Ir::default();
                        let block = ir.new_block(0);
                        let mut ids = Vec::new();
                        for o in &before {
                            let sources: Vec<_> = o
                                .sources
                                .iter()
                                .map(|s| ir.constant(if s == "v" { 1 } else { int(s) }))
                                .collect();
                            let op = ir.new_texture_op(
                                Instruction(o.inst),
                                SamplerType(o.kind),
                                TextureFormat::Unknown,
                                TextureFlags(o.flags),
                                o.set,
                                o.binding,
                                0,
                                &[],
                                &sources,
                            );
                            ir.add_last(block, op);
                            ids.push(op);
                        }
                        let funcs = [Function {
                            blocks: vec![block],
                            name: String::new(),
                            returns_value: false,
                            in_arguments_count: 0,
                            out_arguments_count: 0,
                        }];
                        m.unify_array_types(&mut ir, &funcs)
                            .map_err(|e| e.to_string())?;
                        check!(ids.len(), after.len().to_string());
                        for (&op, (o, w)) in ids.iter().zip(before.iter().zip(&after)) {
                            check!(ir[op].texture().unwrap().sampler_type.0, w.kind.to_string());
                            let sources: Vec<String> = ir[op]
                                .sources()
                                .iter()
                                .map(|s| s.map_or(String::new(), |s| ir[s].value().to_string()))
                                .collect();
                            let wanted: Vec<String> = w
                                .sources
                                .iter()
                                .map(|s| if s == "v" { "1".into() } else { s.clone() })
                                .collect();
                            check!(sources.join(","), wanted.join(","));
                            if o.kind != w.kind {
                                *stats.entry("unify-changed".into()).or_default() += 1;
                            }
                        }
                        before.clear();
                        after.clear();
                        // Dump C is written right after this call.
                        let path = oracle.join(format!("corpus/{key}/dump-c.txt"));
                        if let Ok(dump) = std::fs::read_to_string(path) {
                            direct_writes(m, &text);
                            if dump_resource_lines(&dump) != resource_lines(&m.properties) {
                                return fail("properties", "differ from dump C".into());
                            }
                            *stats.entry("dump-c-equal".into()).or_default() += 1;
                        }
                    }
                    "usage" => m
                        .set_usage_flags_for_texture_query(int(f[1]), SamplerType(int(f[2]) as u32))
                        .map_err(|e| e.to_string())?,
                    "used" => m.set_used_constant_buffer_binding(int(f[1])),
                    "cbd" => check!(bufs(&m.get_constant_buffer_descriptors()), f[1]),
                    "sbd" => check!(bufs(&m.get_storage_buffer_descriptors()), f[1]),
                    "txd" => check!(texs(&m.get_texture_descriptors(flag(f[1]))), f[2]),
                    "imd" => check!(texs(&m.get_image_descriptors(flag(f[1]))), f[2]),
                    "cbh" => check!(
                        m.try_get_cbuf_slot_and_handle_for_texture(int(f[1]))
                            .map_or("-".into(), |(s, h)| format!("{s},{h}")),
                        f[2]
                    ),
                    "fti" => check!(m.find_texture_descriptor_index(int(f[1])), f[2]),
                    "fii" => check!(m.find_image_descriptor_index(int(f[1])), f[2]),
                    "arr" => check!(
                        u8::from(m.is_array_of_textures_or_images(int(f[1]), flag(f[2]))),
                        f[3]
                    ),
                    "end" => {
                        direct_writes(m, &text);
                        let kind = stage(f[3]);
                        let mut defs = ShaderDefinitions::compute(kind, 0, 0, 0);
                        defs.output_topology = OutputTopology(int(f[4]) as u8);
                        defs.max_output_vertices = int(f[5]);
                        defs.threads_per_input_primitive = int(f[6]);
                        defs.omap_targets = int(f[7]);
                        let i = ShaderProgramInfo::new(
                            m,
                            &defs,
                            &defs,
                            FeatureFlags(int(f[1]) as u32),
                            int(f[2]) as u8,
                        );
                        check!(i.geometry_vertices_per_primitive, f[8]);
                        check!(u8::from(i.uses_frag_coord), f[9]);
                        check!(u8::from(i.uses_instance_id), f[10]);
                        check!(u8::from(i.uses_draw_parameters), f[11]);
                        check!(u8::from(i.uses_rt_layer), f[12]);
                        check!(i.clip_distances_written, f[13]);
                        check!(i.fragment_output_map, f[14]);
                        check!(i.stage.value(), f[15]);
                        check!(i.geometry_max_output_vertices, f[16]);
                        check!(i.threads_per_input_primitive, f[17]);
                        info = Some(i);
                    }
                    other => return Err(format!("{key}: unknown record {other}")),
                }
            }
        }
    }

    // The final properties, when the translation got that far (the failures stop earlier).
    let Some(info) = info else {
        *stats.entry("unfinished".into()).or_default() += 1;
        return Ok(());
    };
    let manager = manager.ok_or("no manager")?;
    let lines = resource_lines(&manager.properties);
    if lines != expected_lines {
        return Err(format!("{key}: ShaderProperties differ from the C#'s"));
    }
    if let Ok(dump) = std::fs::read_to_string(oracle.join(format!("corpus/{key}/dump-d.txt"))) {
        if dump_resource_lines(&dump) != lines {
            return Err(format!("{key}: ShaderProperties differ from dump D"));
        }
        *stats.entry("dump-d-equal".into()).or_default() += 1;
    }

    if fuzz {
        return Ok(());
    }
    let res_dir = std::env::var_os("P3R_RES").map_or_else(|| oracle.join("all/out"), PathBuf::from);
    let want = std::fs::read_to_string(res_dir.join(format!("{key}.res.json")))
        .map_err(|e| format!("{key}: res.json: {e}"))?;
    let parsed = Resources::parse(&want).map_err(|e| e.to_string())?;
    let mut got = program_resources(&key, &job.stage, &info, accessor.ok_or("no accessor")?, 0);
    // The accessor's own answers, made by queries this replay does not repeat.
    got.notes = parsed.notes;
    got.shared_spill = parsed.shared_spill;
    got.fetch1d = parsed.fetch1d;
    if got.write() != want {
        return Err(format!("{key}: res.json differs"));
    }
    *stats.entry("res.json".into()).or_default() += 1;
    Ok(())
}

#[test]
fn replay_recordings() {
    let (Some(oracle), Some(rec)) = (std::env::var_os("P3R_ORACLE"), std::env::var_os("P3R_REC"))
    else {
        eprintln!("P3R_ORACLE or P3R_REC is unset: skipped");
        return;
    };
    let oracle = PathBuf::from(oracle);
    let mut files: Vec<PathBuf> = std::fs::read_dir(rec)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rec"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no recordings");
    let mut stats = BTreeMap::new();
    let mut bad = Vec::new();
    for file in &files {
        if let Err(e) = replay(&oracle, file, &mut stats) {
            bad.push(e);
        }
    }
    eprintln!("{} shaders: {stats:?}", files.len());
    assert!(
        bad.is_empty(),
        "{} shaders differ, first: {:#?}",
        bad.len(),
        &bad[..bad.len().min(5)]
    );
}
