//! The code generator against the oracle's corpus (`P3R_ORACLE`, game content outside the repository; skipped without it): dump D to
//! SPIR-V, byte for byte the C#'s `out.spv` for every shader whose instructions are all ported. The rest are listed by the first
//! instruction that stops them. With `P3R_DUMP_D` naming a folder of `<key>/dump-d.txt` of more shaders, those are compared too
//! (with `<oracle>/all`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use p3r_shader::accessor::{Accessor, translation_flags};
use p3r_shader::ast;
use p3r_shader::decode::decode_shader;
use p3r_shader::defs::HostCapabilities;
use p3r_shader::dump::Dump;
use p3r_shader::job::Job;
use p3r_shader::spirv::{CodeGenParameters, generate};
use p3r_shader::types::TargetApi;

struct Shader {
    key: String,
    job: PathBuf,
    code_dir: PathBuf,
    dump: PathBuf,
    spirv: PathBuf,
}

/// The module's bytes, or why there are none.
fn translate(shader: &Shader, job: &Job) -> Result<Vec<u8>, String> {
    let code = std::fs::read(shader.code_dir.join(&job.code)).unwrap();
    let text = std::fs::read_to_string(&shader.dump).unwrap();
    let Dump::Structured(d) = Dump::parse(&text).unwrap() else {
        panic!("not a D dump");
    };
    let loaded = ast::dump::load(&d).unwrap();

    let accessor = Accessor::new(job, &code);
    let flags = translation_flags(job);
    let shader = decode_shader(&accessor, flags).map_err(|e| e.0)?;
    let parameters = CodeGenParameters {
        attribute_usage: &shader.program.attribute_usage,
        definitions: &shader.definitions,
        properties: &loaded.properties,
        host_capabilities: HostCapabilities::new(&accessor, flags),
        target_api: TargetApi::Vulkan,
    };
    let words = generate(&loaded.ast, &loaded.info, parameters).map_err(|e| e.0)?;
    Ok(words.iter().flat_map(|w| w.to_le_bytes()).collect())
}

fn corpus(root: &Path) -> Vec<Shader> {
    std::fs::read_dir(root.join("corpus"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("out.spv").is_file())
        .map(|dir| Shader {
            key: dir.file_name().unwrap().to_string_lossy().into_owned(),
            job: dir.join("job.json"),
            dump: dir.join("dump-d.txt"),
            spirv: dir.join("out.spv"),
            code_dir: dir,
        })
        .collect()
}

fn dumped(root: &Path, dumps: &Path) -> Vec<Shader> {
    let all = root.join("all");
    std::fs::read_dir(dumps)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter_map(|dir| {
            let key = dir.file_name()?.to_string_lossy().into_owned();
            let spirv = all.join("out").join(format!("{key}.spv"));
            let dump = dir.join("dump-d.txt");
            (spirv.is_file() && dump.is_file()).then(|| Shader {
                job: all.join("jobs").join(format!("{key}.json")),
                code_dir: all.join("code"),
                dump,
                spirv,
                key,
            })
        })
        .collect()
}

#[derive(Default)]
struct Outcome {
    equal: BTreeMap<String, usize>,
    different: Vec<String>,
    blocked: BTreeMap<String, usize>,
}

fn compare(shaders: &[Shader]) -> Outcome {
    let mut outcome = Outcome::default();
    for shader in shaders {
        let text = std::fs::read_to_string(&shader.job).unwrap();
        // The jobs of `all` are single objects, those of the corpus one-element arrays.
        let text = if text.trim_start().starts_with('[') {
            text
        } else {
            format!("[{text}]")
        };
        let job = Job::parse_file(&text).unwrap().remove(0);
        let expected = std::fs::read(&shader.spirv).unwrap();
        match translate(shader, &job) {
            Ok(bytes) if bytes == expected => *outcome.equal.entry(job.stage).or_default() += 1,
            Ok(bytes) => {
                let at = bytes
                    .chunks(4)
                    .zip(expected.chunks(4))
                    .position(|(a, b)| a != b);
                outcome.different.push(format!(
                    "{}: word {at:?} differs, {} bytes for {}",
                    shader.key,
                    bytes.len(),
                    expected.len()
                ));
            }
            Err(e) => *outcome.blocked.entry(e).or_default() += 1,
        }
    }
    outcome
}

fn check(mut shaders: Vec<Shader>) {
    shaders.sort_by(|a, b| a.key.cmp(&b.key));
    assert!(!shaders.is_empty());
    let size = shaders.len().div_ceil(3);
    let mut total = Outcome::default();
    std::thread::scope(|scope| {
        let threads: Vec<_> = shaders
            .chunks(size)
            .map(|chunk| scope.spawn(move || compare(chunk)))
            .collect();
        for thread in threads {
            let part = thread.join().expect("the generator panicked");
            for (stage, n) in part.equal {
                *total.equal.entry(stage).or_default() += n;
            }
            for (reason, n) in part.blocked {
                *total.blocked.entry(reason).or_default() += n;
            }
            total.different.extend(part.different);
        }
    });

    let mut table: Vec<_> = total.blocked.into_iter().collect();
    table.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    eprintln!(
        "{} shaders: {} equal {:?}, {} differ, {} stopped:",
        shaders.len(),
        total.equal.values().sum::<usize>(),
        total.equal,
        total.different.len(),
        table.iter().map(|(_, n)| n).sum::<usize>()
    );
    for (reason, count) in &table {
        eprintln!("  {count:6}  {reason}");
    }
    assert!(
        total.different.is_empty(),
        "{}",
        total.different[..total.different.len().min(20)].join("\n")
    );
    let unexpected: Vec<_> = table
        .iter()
        .filter(|(reason, _)| !reason.starts_with("unsupported instruction"))
        .collect();
    assert!(unexpected.is_empty(), "{unexpected:?}");
}

#[test]
fn corpus_spirv_equals_the_oracles() {
    let Some(root) = std::env::var_os("P3R_ORACLE").map(PathBuf::from) else {
        eprintln!("P3R_ORACLE is unset: skipped");
        return;
    };
    check(corpus(&root));
    if let Some(dumps) = std::env::var_os("P3R_DUMP_D").map(PathBuf::from) {
        check(dumped(&root, &dumps));
    }
}
