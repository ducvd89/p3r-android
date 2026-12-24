//! The whole translator against the C#'s two files: the corpus under `P3R_ORACLE`, and every shader of the game under
//! `<oracle>/all` when `P3R_ALL` is set too. `P3R_THREADS` (at most 6). Skipped without `P3R_ORACLE`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use p3r_shader::job::{Job, Json};
use p3r_shader::translate::translate;

struct Shader {
    key: String,
    job: PathBuf,
    code_dir: PathBuf,
    spirv: PathBuf,
    res: PathBuf,
    /// The C# throws on it.
    fails: bool,
}

#[derive(Default)]
struct Totals {
    equal: usize,
    failed_as_expected: usize,
    time: Duration,
    slowest: (Duration, String),
    differ: Vec<(String, String)>,
}

fn job_of(path: &Path) -> Job {
    let text = std::fs::read_to_string(path).unwrap();
    let text = if text.trim_start().starts_with('[') {
        text
    } else {
        format!("[{text}]")
    };
    Job::parse_file(&text).unwrap().remove(0)
}

/// Returns the time the translation took and what differs.
fn check(shader: &Shader) -> (Duration, Result<(), String>) {
    let job = job_of(&shader.job);
    let name = Path::new(&job.code).file_name().unwrap();
    let code = std::fs::read(shader.code_dir.join(name)).unwrap();
    let start = Instant::now();
    let result = translate(&job, &code);
    let time = start.elapsed();
    let result = match result {
        Err(e) if shader.fails && e.0.contains("is not implemented") && e.0.contains("f9b") => Ok(()),
        Err(e) => Err(format!("error: {}", e.0)),
        Ok(_) if shader.fails => Err("translated, but the C# fails".into()),
        Ok((spirv, res)) => {
            let spirv_equal = spirv == std::fs::read(&shader.spirv).unwrap();
            let res_equal = res == std::fs::read(&shader.res).unwrap();
            match (spirv_equal, res_equal) {
                (true, true) => Ok(()),
                (false, true) => Err("SPIR-V differs".into()),
                (true, false) => Err("res.json differs".into()),
                (false, false) => Err("both differ".into()),
            }
        }
    };
    (time, result)
}

fn run(name: &str, shaders: &[Shader]) {
    assert!(!shaders.is_empty(), "{name}: no shaders");
    let threads = std::env::var("P3R_THREADS")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(4usize)
        .clamp(1, 6);
    let next = AtomicUsize::new(0);
    let totals = Mutex::new(Totals::default());
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            std::thread::Builder::new()
                .stack_size(16 << 20)
                .spawn_scoped(scope, || {
                    while let Some(shader) = shaders.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let (time, result) = check(shader);
                        let mut t = totals.lock().unwrap();
                        t.time += time;
                        if time > t.slowest.0 {
                            t.slowest = (time, shader.key.clone());
                        }
                        match result {
                            Ok(()) if shader.fails => t.failed_as_expected += 1,
                            Ok(()) => t.equal += 1,
                            Err(e) => t.differ.push((shader.key.clone(), e)),
                        }
                    }
                })
                .unwrap();
        }
    });
    let mut t = totals.into_inner().unwrap();
    t.differ.sort();
    println!(
        "{name}: {} shaders, {} equal, {} fail as in the C#, {} differ; {:.1} ms a shader, slowest {:.0} ms ({}), {:.0} s on {threads} threads",
        shaders.len(),
        t.equal,
        t.failed_as_expected,
        t.differ.len(),
        t.time.as_secs_f64() * 1000.0 / shaders.len() as f64,
        t.slowest.0.as_secs_f64() * 1000.0,
        t.slowest.1,
        start.elapsed().as_secs_f64(),
    );
    for (key, what) in t.differ.iter().take(12) {
        println!("  {key}: {}", what.chars().take(200).collect::<String>());
    }
    assert!(t.differ.is_empty(), "{name}: {} differ", t.differ.len());
}

fn oracle() -> Option<PathBuf> {
    std::env::var_os("P3R_ORACLE").map(PathBuf::from)
}

#[test]
fn corpus() {
    let Some(root) = oracle() else { return };
    let shaders: Vec<_> = std::fs::read_dir(root.join("corpus"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|dir| dir.join("job.json").is_file())
        .map(|dir| Shader {
            key: dir.file_name().unwrap().to_string_lossy().into_owned(),
            job: dir.join("job.json"),
            spirv: dir.join("out.spv"),
            res: dir.join("res.json"),
            fails: !dir.join("out.spv").is_file(),
            code_dir: dir,
        })
        .collect();
    run("corpus", &shaders);
}

#[test]
fn all_shaders() {
    let Some(root) = oracle() else { return };
    if std::env::var_os("P3R_ALL").is_none() {
        return;
    }
    let all = root.join("all");
    let errors = std::fs::read_to_string(all.join("out/_errors.json")).unwrap();
    let Json::Object(errors) = Json::parse(&errors).unwrap() else {
        panic!("_errors.json is no object");
    };
    let errors: BTreeSet<_> = errors.into_iter().map(|(key, _)| key).collect();
    let shaders: Vec<_> = std::fs::read_dir(all.join("jobs"))
        .unwrap()
        .filter_map(|e| {
            let job = e.unwrap().path();
            let key = job.file_name()?.to_str()?.strip_suffix(".json")?.to_string();
            Some(Shader {
                code_dir: all.join("code"),
                spirv: all.join("out").join(format!("{key}.spv")),
                res: all.join("out").join(format!("{key}.res.json")),
                fails: errors.contains(&key),
                job,
                key,
            })
        })
        .collect();
    run("all", &shaders);
}
