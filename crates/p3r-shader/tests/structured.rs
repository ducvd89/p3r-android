//! The structurizer against dump D of a C# that rebuilt its use sets after writing dump C (`<oracle>/dump-contracts`), and its tree
//! through the code generator against that C#'s SPIR-V (`<oracle>/out-contracts`). Skipped without `P3R_ORACLE`. `P3R_STRUCT` names a
//! folder of more shaders: `<folder>/dump/<key>/dump-{c,d}.txt` and `<folder>/out/<key>.{spv,res.json}` of the same C#.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use p3r_shader::accessor::{Accessor, translation_flags};
use p3r_shader::ast;
use p3r_shader::ast::build::make_structured_program;
use p3r_shader::decode::decode_shader;
use p3r_shader::defs::HostCapabilities;
use p3r_shader::dump::Dump;
use p3r_shader::ir::dump::Code;
use p3r_shader::job::{Job, Resources};
use p3r_shader::resources::ResourceManager;
use p3r_shader::spirv::{CodeGenParameters, generate};
use p3r_shader::types::TargetApi;

struct Shader {
    key: String,
    job: PathBuf,
    code_dir: PathBuf,
    dump_c: PathBuf,
    dump_d: PathBuf,
    spirv: PathBuf,
    res: PathBuf,
}

/// A manager as the passes leave it: the constant buffers already bound (by their names `_c<slot>`) and the next free binding after
/// every resource of dump C.
fn resources_of<'a>(
    accessor: &'a Accessor<'a>,
    stage: p3r_shader::types::ShaderStage,
    properties: ast::ShaderProperties,
) -> Result<ResourceManager<'a>, String> {
    let mut manager = ResourceManager::new(stage, accessor, None);

    let advance_to = |binding: i32| {
        while accessor.create_texture_binding(0, false).binding < binding {
            accessor.create_texture_binding(1, false);
        }
    };

    let mut buffers: Vec<_> = properties
        .constant_buffers
        .values()
        .filter(|b| b.name != "support_buffer")
        .map(|b| {
            let slot = b.name.rsplit("_c").next().unwrap().parse::<i32>().unwrap();
            (b.binding, slot)
        })
        .collect();
    buffers.sort();
    for (binding, slot) in buffers {
        advance_to(binding);
        let got = manager.get_constant_buffer_binding(slot).map_err(|e| e.0)?;
        assert_eq!(got, binding);
    }

    let end = properties
        .storage_buffers
        .values()
        .map(|b| b.binding + 1)
        .chain(
            properties
                .textures
                .values()
                .chain(properties.images.values())
                .map(|t| t.binding + t.array_length.max(1)),
        )
        .max()
        .unwrap_or(0);
    advance_to(end);

    manager.properties = properties;
    Ok(manager)
}

fn first_difference(a: &str, b: &str) -> String {
    let line = a.lines().zip(b.lines()).position(|(a, b)| a != b);
    let n = line.unwrap_or_else(|| a.lines().count().min(b.lines().count()));
    format!("line {}", n + 1)
}

/// `Err` says what differs.
fn run(shader: &Shader) -> Result<(), String> {
    let text = std::fs::read_to_string(&shader.job).unwrap();
    let text = if text.trim_start().starts_with('[') {
        text
    } else {
        format!("[{text}]")
    };
    let job = Job::parse_file(&text).unwrap().remove(0);
    let code = std::fs::read(shader.code_dir.join(&job.code)).unwrap();
    let accessor = Accessor::new(&job, &code);
    let flags = translation_flags(&job);
    let decoded = decode_shader(&accessor, flags).map_err(|e| e.0)?;

    let dump_c = std::fs::read_to_string(&shader.dump_c).unwrap();
    let Dump::Transformed(c) = Dump::parse(&dump_c).unwrap() else {
        panic!("not a C dump");
    };
    let mut loaded = p3r_shader::ir::dump::load(&c).map_err(|e| e.0)?;
    let Code::Functions(functions) = &loaded.code else {
        panic!("not a C dump");
    };
    let mut manager = resources_of(&accessor, decoded.definitions.stage, loaded.properties)?;

    let (tree, info) = make_structured_program(
        &mut loaded.ir,
        functions,
        &decoded.program.attribute_usage,
        &decoded.definitions,
        &mut manager,
    )
    .map_err(|e| e.0)?;

    let saved = ast::dump::save(
        &tree,
        &info,
        loaded.used_features,
        loaded.clip_distances_written,
        &manager.properties,
    )
    .map_err(|e| e.0)?;
    let written = Dump::Structured(saved).write();
    let expected = std::fs::read_to_string(&shader.dump_d).unwrap();
    if written != expected {
        return Err(format!(
            "dump D differs at {}",
            first_difference(&written, &expected)
        ));
    }

    // The buffers marked used decide what the C# lists.
    let res = Resources::parse(&std::fs::read_to_string(&shader.res).unwrap()).unwrap();
    let ours: Vec<_> = manager
        .get_constant_buffer_descriptors()
        .iter()
        .map(|d| (d.binding, i32::from(d.slot)))
        .collect();
    let theirs: Vec<_> = res.cbufs.iter().map(|b| (b.binding, b.slot)).collect();
    if ours != theirs {
        return Err(format!("constant buffers {ours:?} for {theirs:?}"));
    }

    let parameters = CodeGenParameters {
        attribute_usage: &decoded.program.attribute_usage,
        definitions: &decoded.definitions,
        properties: &manager.properties,
        host_capabilities: HostCapabilities::new(&accessor, flags),
        target_api: TargetApi::Vulkan,
    };
    let words = generate(&tree, &info, parameters).map_err(|e| format!("generate: {}", e.0))?;
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    if bytes != std::fs::read(&shader.spirv).unwrap() {
        return Err("SPIR-V differs".into());
    }
    Ok(())
}

fn corpus(root: &Path) -> Vec<Shader> {
    std::fs::read_dir(root.join("corpus"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter_map(|dir| {
            let key = dir.file_name()?.to_string_lossy().into_owned();
            let dump_d = root.join("dump-contracts").join(&key).join("dump-d.txt");
            dump_d.is_file().then(|| Shader {
                job: dir.join("job.json"),
                dump_c: dir.join("dump-c.txt"),
                dump_d,
                spirv: root.join("out-contracts").join(format!("{key}.spv")),
                res: root.join("out-contracts").join(format!("{key}.res.json")),
                code_dir: dir,
                key,
            })
        })
        .collect()
}

fn folder(root: &Path, more: &Path) -> Vec<Shader> {
    let all = root.join("all");
    std::fs::read_dir(more.join("dump"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter_map(|dir| {
            let key = dir.file_name()?.to_string_lossy().into_owned();
            let dump_d = dir.join("dump-d.txt");
            dump_d.is_file().then(|| Shader {
                job: all.join("jobs").join(format!("{key}.json")),
                code_dir: all.join("code"),
                dump_c: dir.join("dump-c.txt"),
                dump_d,
                spirv: more.join("out").join(format!("{key}.spv")),
                res: more.join("out").join(format!("{key}.res.json")),
                key,
            })
        })
        .filter(|s| s.spirv.is_file())
        .collect()
}

fn check(mut shaders: Vec<Shader>) {
    shaders.sort_by(|a, b| a.key.cmp(&b.key));
    assert!(!shaders.is_empty());
    let size = shaders.len().div_ceil(3);
    let failures: Vec<(String, String)> = std::thread::scope(|scope| {
        let threads: Vec<_> = shaders
            .chunks(size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|s| run(s).err().map(|e| (s.key.clone(), e)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().expect("panicked"))
            .collect()
    });
    let mut reasons = BTreeMap::<&str, (usize, &str)>::new();
    for (key, reason) in &failures {
        reasons.entry(reason).or_insert((0, key)).0 += 1;
    }
    eprintln!("{} shaders, {} differ", shaders.len(), failures.len());
    for (reason, (n, key)) in reasons.iter().take(30) {
        eprintln!("  {n:6}  {reason}  (e.g. {key})");
    }
    assert!(failures.is_empty());
}

#[test]
fn structured_program_equals_the_oracles() {
    let Some(root) = std::env::var_os("P3R_ORACLE").map(PathBuf::from) else {
        eprintln!("P3R_ORACLE is unset: skipped");
        return;
    };
    check(corpus(&root));
    if let Some(more) = std::env::var_os("P3R_STRUCT").map(PathBuf::from) {
        check(folder(&root, &more));
    }
}
