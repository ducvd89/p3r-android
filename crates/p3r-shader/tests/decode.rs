//! The decoder and the accessor against the oracle (`P3R_ORACLE`, game content outside the repository; skipped without it).

use std::path::{Path, PathBuf};

use p3r_shader::accessor::{Accessor, Bindings, translate_job, translation_flags};
use p3r_shader::decode::{DecodedShader, decode_shader};
use p3r_shader::dump::Dump;
use p3r_shader::job::{Job, Resources, Texture};
use p3r_shader::types::SamplerType;

fn oracle() -> Option<PathBuf> {
    let root = std::env::var_os("P3R_ORACLE").map(PathBuf::from);
    if root.is_none() {
        eprintln!("P3R_ORACLE is unset: skipped");
    }
    root
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    all.sort();
    assert!(!all.is_empty());
    all
}

fn load(job_file: &Path, code_dir: &Path) -> (Job, Vec<u8>) {
    let text = std::fs::read_to_string(job_file).unwrap();
    let job = Job::parse_file(&text).unwrap().remove(0);
    let code = std::fs::read(code_dir.join(&job.code)).unwrap();
    (job, code)
}

fn decode(job: &Job, code: &[u8]) -> Result<DecodedShader, String> {
    let accessor = Accessor::new(job, code);
    decode_shader(&accessor, translation_flags(job)).map_err(|e| e.0)
}

#[test]
fn dump_a_equals_the_oracles() {
    let Some(root) = oracle() else { return };
    let mut bad = Vec::new();
    let dirs = entries(&root.join("corpus"));
    let mut count = 0;
    for dir in dirs.iter().filter(|d| d.is_dir()) {
        let (job, code) = load(&dir.join("job.json"), dir);
        let expected = std::fs::read_to_string(dir.join("dump-a.txt")).unwrap();
        count += 1;
        let written = match decode(&job, &code) {
            Ok(shader) => Dump::Decoded(shader.dump()).write(),
            Err(e) => {
                bad.push(format!("{}: {e}", job.key));
                continue;
            }
        };
        if written != expected {
            let line = written
                .lines()
                .zip(expected.lines())
                .position(|(a, b)| a != b);
            bad.push(format!("{}: differs at line {line:?}", job.key));
        }
    }
    eprintln!("dump A: {count} shaders, {} mismatches", bad.len());
    assert!(bad.is_empty(), "{}", bad[..bad.len().min(20)].join("\n"));
}

/// With `P3R_DUMP_A` naming a folder of `<key>/dump-a.txt` for all shaders, each is compared too.
#[test]
fn every_shader_decodes() {
    let Some(root) = oracle() else { return };
    let dumps = std::env::var_os("P3R_DUMP_A").map(PathBuf::from);
    let jobs = entries(&root.join("all/jobs"));
    let code_dir = root.join("all/code");
    let failures: Vec<String> = std::thread::scope(|s| {
        let threads: Vec<_> = jobs
            .chunks(jobs.len().div_ceil(4))
            .map(|chunk| {
                let (code_dir, dumps) = (&code_dir, &dumps);
                s.spawn(move || {
                    let mut bad = Vec::new();
                    for file in chunk {
                        let (job, code) = load(file, code_dir);
                        match decode(&job, &code) {
                            Ok(shader) => {
                                let Some(dumps) = dumps else { continue };
                                let file = dumps.join(&job.key).join("dump-a.txt");
                                let expected = std::fs::read_to_string(file).unwrap();
                                if Dump::Decoded(shader.dump()).write() != expected {
                                    bad.push(format!("{}: dump A differs", job.key));
                                }
                            }
                            Err(e) => bad.push(format!("{}: {e}", job.key)),
                        }
                    }
                    bad
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().expect("the decoder panicked"))
            .collect()
    });
    eprintln!(
        "decoded {} shaders{}, {} failed",
        jobs.len(),
        if dumps.is_some() {
            " against dump A"
        } else {
            ""
        },
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{}",
        failures[..failures.len().min(20)].join("\n")
    );
}

/// Every "has no type" note of `res.json` is one `QuerySamplerType` call: asked again, it must write the same note (the slot
/// numbering and the text).
#[test]
fn sampler_type_notes_are_reproduced() {
    let Some(root) = oracle() else { return };
    let jobs = root.join("all/jobs");
    let code_dir = root.join("all/code");
    let mut checked = 0;
    for file in entries(&root.join("all/out")) {
        if !file.to_string_lossy().ends_with(".res.json") {
            continue;
        }
        let res = Resources::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let notes: Vec<&String> = res
            .notes
            .iter()
            .filter(|n| n.contains("has no type in the answer table"))
            .collect();
        if notes.is_empty() {
            continue;
        }
        let (job, code) = load(&jobs.join(format!("{}.json", res.key)), &code_dir);
        let accessor = Accessor::new(&job, &code);
        for note in &notes {
            let rest = note.strip_prefix("texture handle ").unwrap();
            let (handle, rest) = rest.split_once(" (constant buffer ").unwrap();
            let (cbuf, _) = rest.split_once(',').unwrap();
            let handle = u32::from_str_radix(handle, 16).unwrap() as i32;
            accessor.query_sampler_type(handle, cbuf.parse().unwrap());
        }
        let written = accessor.notes();
        assert!(written.iter().eq(notes.iter().copied()), "{}", res.key);
        checked += notes.len();
    }
    eprintln!("{checked} sampler type notes reproduced");
}

/// The retry has no effect on this game's shaders, so it is checked on a made-up job: a query on a texture word that no table types,
/// and another instruction that typed the same slot as a volume.
#[test]
fn a_guessed_type_is_translated_again() {
    struct Out(Vec<Texture>, SamplerType);
    impl Bindings for Out {
        fn textures(&self) -> &[Texture] {
            &self.0
        }
        fn images(&self) -> &[Texture] {
            &[]
        }
    }
    let job = Job::parse_file(
        r#"{"key":"k","stage":"ps","code":"c","tex":{},"img":{},"attr":{},"fout":{},"c1":"","debug":true,"reduced":true}"#,
    )
    .unwrap()
    .remove(0);
    let texture = |handle: i32, kind: SamplerType| Texture {
        binding: 1,
        kind: kind.0 as i32,
        format: "Unknown".into(),
        cbuf_slot: -1,
        handle,
        array: 1,
        separate: false,
        flags: 0,
        tbx: None,
    };
    // Slot 0 (byte 0x20) queried; the same texture word with a sampler word is typed by another instruction.
    let queried = 0x20 / 4;
    let other = queried | (0x568 / 4) << 14 | 1 << 28;
    let mut passes = 0;
    let (out, accessor) = translate_job(&job, &[], |a| {
        passes += 1;
        let guess = a.query_sampler_type(queried, -1);
        let textures = vec![
            texture(queried, guess),
            texture(other, SamplerType::Texture3D),
        ];
        Ok::<_, ()>(Out(textures, guess))
    })
    .unwrap();
    assert_eq!((passes, out.1), (2, SamplerType::Texture3D));
    assert_eq!(
        accessor.notes(),
        ["texture handle 8 is texture slot 0: type Texture3D from the shader's other instructions"]
    );
}
