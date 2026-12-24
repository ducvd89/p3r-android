//! Runs the passes over the oracle's translated modules and compares with the Python's results.
//! P3R_ORACLE: the oracle folder. `passes-check corpus|all [key...]`.
//! P3R_XLATE (optional): the C# translator's dll, for the vertex shaders that need a second translation.

use p3r_shader::library::finish::{Built, Context, Job, Outcome, Stats, finish};
use p3r_shader::library::json::{self, Value};
use p3r_shader::library::reflect::Stage;
use p3r_shader::library::write::{Header, Shader, store, write_library};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn load_job(path: &Path) -> Result<(Job, Value), String> {
    let v = json::parse(&read(path)?)?;
    let v = match v {
        Value::Arr(mut a) => a.pop().ok_or("empty job file")?,
        v => v,
    };
    Ok((Job::from_json(&v)?, v))
}

fn to_json(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => out.push_str(&format!("{n}")),
        Value::Str(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' | '\\' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Arr(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                to_json(x, out);
            }
            out.push(']');
        }
        Value::Obj(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                to_json(&Value::Str(k.clone()), out);
                out.push(':');
                to_json(x, out);
            }
            out.push('}');
        }
    }
}

/// The second translation of a vertex shader, its integer inputs declared, in passes-out/retrans/<key>.
fn retranslate(oracle: &Path, key: &str, job: &Value, code: &Path, extra: &[u32]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let dir = oracle.join("passes-out/retrans").join(key);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if !dir.join(format!("{key}.spv")).exists() {
        let xlate = std::env::var("P3R_XLATE").map_err(|_| "needs a second translation: set P3R_XLATE".to_string())?;
        let mut job = job.clone();
        let Value::Obj(o) = &mut job else { return Err("job is not an object".into()) };
        for (k, v) in o.iter_mut() {
            if k == "attr" {
                let Value::Obj(a) = v else { return Err("attr is not an object".into()) };
                a.extend(extra.iter().map(|l| (l.to_string(), Value::Str("uint".into()))));
            }
            if k == "code" {
                *v = Value::Str(code.display().to_string());
            }
        }
        let mut text = String::from("[");
        to_json(&job, &mut text);
        text.push(']');
        let jp = dir.join("job.json");
        std::fs::write(&jp, text).map_err(|e| e.to_string())?;
        let status = std::process::Command::new("/opt/homebrew/bin/dotnet")
            .arg(xlate)
            .arg(&jp)
            .arg(&dir)
            .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
            .output()
            .map_err(|e| e.to_string())?;
        if !status.status.success() {
            return Err("the second translation failed".into());
        }
    }
    Ok((read(&dir.join(format!("{key}.spv")))?, read(&dir.join(format!("{key}.res.json")))?))
}

struct Run {
    built: Built,
    retranslated: bool,
    time: Duration,
}

fn run(oracle: &Path, key: &str, job_path: &Path, code: &Path, spv: &Path, res: &Path, ctx: &Context) -> Result<Run, String> {
    let (mut job, raw) = load_job(job_path)?;
    let (mut module, mut res_json) = (read(spv)?, read(res)?);
    let mut retranslated = false;
    let mut time = Duration::ZERO;
    loop {
        let t = Instant::now();
        let outcome = finish(&job, &module, &res_json, ctx)?;
        time += t.elapsed();
        match outcome {
            Outcome::Built(built) => return Ok(Run { built: *built, retranslated, time }),
            Outcome::Retranslate(extra) => {
                (module, res_json) = retranslate(oracle, key, &raw, code, &extra)?;
                job.attr.extend(extra);
                job.retranslated = true;
                retranslated = true;
            }
        }
    }
}

#[derive(Default)]
struct Report {
    stats: Stats,
    shaders: usize,
    equal: usize,
    modules: usize,
    modules_equal: usize,
    retranslated: usize,
    differences: Vec<String>,
    ps_inputs: HashMap<String, BTreeSet<u32>>,
    time: Duration,
    slowest: (Duration, String),
    bytes: usize,
    shaders_built: Vec<Shader>,
}

fn set_of(v: Option<&Value>) -> BTreeSet<u32> {
    v.map_or(&[][..], Value::arr).iter().filter_map(Value::int).map(|x| x as u32).collect()
}

fn union_of(v: Option<&Value>) -> BTreeSet<u32> {
    match v {
        Some(Value::Obj(o)) => o.iter().flat_map(|(_, x)| set_of(Some(x))).collect(),
        _ => BTreeSet::new(),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// The first differing word of two modules.
fn first_difference(a: &[u8], b: &[u8]) -> String {
    let w = |x: &[u8]| x.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect::<Vec<_>>();
    let (a, b) = (w(a), w(b));
    let at = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    format!("words {}/{}, first difference at {at}: {:?} / {:?}", a.len(), b.len(), a.get(at..(at + 6).min(a.len())), b.get(at..(at + 6).min(b.len())))
}

fn corpus_one(oracle: &Path, key: &str, report: &Mutex<Report>) {
    let dir = oracle.join("corpus").join(key);
    let mut diffs = Vec::new();
    let result = (|| -> Result<Option<(Run, usize, usize)>, String> {
        let facts = json::parse(&read(&dir.join("facts.json"))?)?;
        if facts.get("status").and_then(Value::str) != Some("ok") {
            return Ok(None);
        }
        let ctx = Context { paired_inputs: union_of(facts.get("pair_inputs")), ..Default::default() };
        let r = run(oracle, key, &dir.join("job.json"), &dir.join("code.bin"), &dir.join("out.spv"), &dir.join("res.json"), &ctx)?;
        let mut want = Vec::new();
        for v in 0..5u32 {
            let p = dir.join(format!("final-{v}.spv"));
            if p.exists() {
                want.push((v, read(&p)?));
            }
        }
        let mut same = 0;
        for (v, w) in &want {
            match r.built.modules.iter().find(|m| m.0 == *v) {
                Some(m) if &m.1 == w => same += 1,
                Some(m) => {
                    let out = oracle.join("passes-out");
                    let _ = std::fs::write(out.join(format!("{key}-{v}.spv")), &m.1);
                    diffs.push(format!("{key} module {v}: {}", first_difference(&m.1, w)));
                }
                None => diffs.push(format!("{key}: module {v} missing")),
            }
        }
        if r.built.modules.len() != want.len() {
            diffs.push(format!("{key}: {} modules, {} expected", r.built.modules.len(), want.len()));
        }
        let text = |k: &str| facts.get(k).and_then(Value::str).unwrap_or("");
        let mut zeroed = r.built.entry;
        for o in [20, 24, 44, 56] {
            zeroed[o..o + 4].fill(0);
        }
        if hex(&zeroed) != text("entry") {
            diffs.push(format!("{key} entry: {} / {}", hex(&zeroed), text("entry")));
        }
        if hex(&r.built.binds) != text("binds") {
            diffs.push(format!("{key} binds: {} / {}", hex(&r.built.binds), text("binds")));
        }
        if r.built.hash() != text("entry_hash") {
            diffs.push(format!("{key} hash {} / {}", r.built.hash(), text("entry_hash")));
        }
        if let Some(Value::Arr(_)) = facts.get("ps_inputs") {
            if r.built.ps_inputs.as_ref() != Some(&set_of(facts.get("ps_inputs"))) {
                diffs.push(format!("{key}: ps inputs differ"));
            }
        }
        let n = want.len();
        Ok(Some((r, n, same)))
    })();
    let mut rep = report.lock().unwrap();
    match result {
        Ok(None) => return,
        Ok(Some((r, n, same))) => {
            rep.shaders += 1;
            rep.modules += n;
            rep.modules_equal += same;
            rep.equal += usize::from(diffs.is_empty());
            rep.retranslated += usize::from(r.retranslated);
            rep.stats.add(&r.built.stats);
            rep.time += r.time;
            rep.bytes += r.built.modules.iter().map(|m| m.1.len()).sum::<usize>();
            if r.time > rep.slowest.0 {
                rep.slowest = (r.time, key.to_string());
            }
            let b = r.built;
            rep.shaders_built.push(Shader {
                key: u64::from_str_radix(key, 16).unwrap_or(0),
                entry: b.entry,
                binds: b.binds,
                c1: b.c1,
                modules: b.modules.into_iter().map(|(v, d)| store(v, d, None)).collect(),
            });
        }
        Err(e) => {
            rep.shaders += 1;
            diffs.push(format!("{key}: error {e}"));
        }
    }
    rep.differences.extend(diffs);
}

/// key → the pixel shaders paired with this vertex shader, from the profile's tables
fn pairs(oracle: &Path) -> Result<HashMap<String, Vec<String>>, String> {
    let games = oracle.join("py/dm/games");
    let profile = std::fs::read_dir(&games)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.join("shader_map.tsv").exists())
        .ok_or("no profile")?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for table in ["shader_pairs.tsv", "pso_pairs.tsv"] {
        let Ok(text) = std::fs::read_to_string(profile.join(table)) else { continue };
        for l in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            let mut c = l.split_whitespace();
            if let (Some(v), Some(p)) = (c.next(), c.next()) {
                out.entry(v.to_string()).or_default().push(p.to_string());
            }
        }
    }
    Ok(out)
}

fn all_one(oracle: &Path, key: &str, pairs: &HashMap<String, Vec<String>>, want: &str, report: &Mutex<Report>) {
    let all = oracle.join("all");
    let job_path = all.join("jobs").join(format!("{key}.json"));
    let result = (|| -> Result<(Run, Stage), String> {
        let stage = load_job(&job_path)?.0.stage;
        let mut ctx = Context::default();
        if stage == Stage::Vs {
            let rep = report.lock().unwrap();
            for p in pairs.get(key).into_iter().flatten() {
                if let Some(s) = rep.ps_inputs.get(p) {
                    ctx.paired_inputs.extend(s);
                }
            }
        }
        let r = run(
            oracle,
            key,
            &job_path,
            &all.join("code").join(format!("{key}.bin")),
            &all.join("out").join(format!("{key}.spv")),
            &all.join("out").join(format!("{key}.res.json")),
            &ctx,
        )?;
        Ok((r, stage))
    })();
    let mut rep = report.lock().unwrap();
    rep.shaders += 1;
    match result {
        Ok((r, _)) => {
            let hash = r.built.hash();
            if hash == want {
                rep.equal += 1;
                rep.modules_equal += r.built.modules.len();
            } else {
                rep.differences.push(format!("{key}: hash {hash} / {want}"));
            }
            rep.modules += r.built.modules.len();
            rep.retranslated += usize::from(r.retranslated);
            rep.stats.add(&r.built.stats);
            rep.time += r.time;
            rep.bytes += r.built.modules.iter().map(|m| m.1.len()).sum::<usize>();
            if r.time > rep.slowest.0 {
                rep.slowest = (r.time, key.to_string());
            }
            if let Some(p) = r.built.ps_inputs {
                rep.ps_inputs.insert(key.to_string(), p);
            }
        }
        Err(e) => rep.differences.push(format!("{key}: error {e}")),
    }
}

fn parallel(keys: &[String], threads: usize, f: impl Fn(&str) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(k) = keys.get(next.fetch_add(1, Ordering::Relaxed)) {
                    f(k);
                }
            });
        }
    });
}

/// Damaged modules must give an error or a module, never a panic or an endless run.
fn fuzz(oracle: &Path, rounds: u64) -> Result<(), String> {
    let keys: Vec<String> =
        std::fs::read_to_string(oracle.join("corpus.keys")).map_err(|e| e.to_string())?.lines().map(str::to_owned).collect();
    let panics: Mutex<HashMap<String, (usize, String)>> = Mutex::new(HashMap::new());
    let done = AtomicUsize::new(0);
    std::panic::set_hook(Box::new(|info| {
        LAST.with(|l| *l.borrow_mut() = info.location().map(|p| format!("{}:{}", p.file(), p.line())).unwrap_or_default());
    }));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    parallel(&keys, threads, |key| {
        let dir = oracle.join("corpus").join(key);
        let (Ok((mut job, _)), Ok(spv), Ok(res)) =
            (load_job(&dir.join("job.json")), read(&dir.join("out.spv")), read(&dir.join("res.json")))
        else {
            return;
        };
        job.retranslated = true;
        let mut seed = job.key | 1;
        let mut random = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as usize
        };
        let words = spv.len() / 4;
        for round in 0..rounds {
            let mut bad = spv.clone();
            for _ in 0..1 + random(4) {
                let at = 5 + random(words - 5);
                let v: u32 = match random(5) {
                    0 => random(64) as u32,
                    1 => random(words) as u32,
                    2 => u32::MAX,
                    3 => {
                        let other = 5 + random(words - 5);
                        u32::from_le_bytes(spv[4 * other..4 * other + 4].try_into().unwrap())
                    }
                    _ => u32::from_le_bytes(spv[4 * at..4 * at + 4].try_into().unwrap()) ^ (1 << random(32)),
                };
                bad[4 * at..4 * at + 4].copy_from_slice(&v.to_le_bytes());
            }
            if round % 16 == 15 {
                bad.truncate(4 * random(words));
            }
            done.fetch_add(1, Ordering::Relaxed);
            let r = std::panic::catch_unwind(|| finish(&job, &bad, &res, &Context::default()).map(|_| ()));
            if r.is_err() {
                let at = LAST.with(|l| l.borrow().clone());
                let mut p = panics.lock().unwrap();
                p.entry(at).or_insert((0, format!("{key} round {round}"))).0 += 1;
            }
        }
    });
    println!("{} damaged modules", done.load(Ordering::Relaxed));
    for (at, (n, first)) in panics.into_inner().unwrap() {
        println!("panic {n} times at {at} (first {first})");
    }
    Ok(())
}

thread_local!(static LAST: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });

fn main() -> Result<(), String> {
    let oracle = PathBuf::from(std::env::var("P3R_ORACLE").map_err(|_| "set P3R_ORACLE")?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("corpus");
    let only: Vec<String> = args.iter().skip(1).cloned().collect();
    let threads: usize = std::env::var("J").ok().and_then(|j| j.parse().ok()).unwrap_or_else(|| {
        std::thread::available_parallelism().map_or(4, |n| n.get())
    });
    std::fs::create_dir_all(oracle.join("passes-out")).map_err(|e| e.to_string())?;
    if mode == "fuzz" {
        return fuzz(&oracle, only.first().and_then(|n| n.parse().ok()).unwrap_or(200));
    }
    let report = Mutex::new(Report::default());
    let start = Instant::now();
    if mode == "corpus" {
        let keys = if only.is_empty() {
            std::fs::read_to_string(oracle.join("corpus.keys")).map_err(|e| e.to_string())?.lines().map(str::to_owned).collect()
        } else {
            only
        };
        parallel(&keys, threads, |k| corpus_one(&oracle, k, &report));
    } else {
        let delta = oracle.parent().ok_or("no parent")?.join("shlib-full/v-b0bfb3a2e3ba/vk_delta.tsv");
        let want: HashMap<String, String> = std::fs::read_to_string(delta)
            .map_err(|e| e.to_string())?
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .filter(|(k, v)| k.len() == 16 && *v != "-")
            .map(|(k, v)| (k.to_string(), v.trim().to_string()))
            .collect();
        let pairs = pairs(&oracle)?;
        let mut keys: Vec<String> =
            if only.is_empty() { want.keys().cloned().collect() } else { only };
        keys.sort();
        // Pixel shaders first: their inputs pad their vertex shaders' outputs.
        let is_vs = |k: &String| {
            load_job(&oracle.join("all/jobs").join(format!("{k}.json"))).is_ok_and(|j| j.0.stage == Stage::Vs)
        };
        let (vs, rest): (Vec<_>, Vec<_>) = keys.into_iter().partition(is_vs);
        for phase in [rest, vs] {
            parallel(&phase, threads, |k| all_one(&oracle, k, &pairs, want.get(k).map_or("", String::as_str), &report));
        }
    }
    let mut rep = report.into_inner().unwrap();
    rep.differences.sort();
    // The library of the corpus against the Python's writer (uncompressed), its header's names taken over.
    if let Ok(py) = std::fs::read(oracle.join("passes-out/py-corpus.lib")) {
        if mode == "corpus" && py.len() >= 128 {
            let text = |a: usize, n: usize| String::from_utf8_lossy(&py[a..a + n]).trim_end_matches('\0').to_string();
            let (chain, vk_chain, game, inputs, abi) = (text(8, 16), text(24, 16), text(40, 16), text(56, 16), text(116, 12));
            let header = Header { chain: &chain, vk_chain: &vk_chain, game: &game, inputs: &inputs, abi: &abi };
            let mut mine = Vec::new();
            write_library(&mut mine, &header, &mut rep.shaders_built).map_err(|e| e.to_string())?;
            println!("library of {} shaders: {} bytes, Python {}, equal {}", rep.shaders_built.len(), mine.len(), py.len(), mine == py);
        }
    }
    println!("shaders {} equal {}; modules {} equal {}; retranslated {}", rep.shaders, rep.equal, rep.modules, rep.modules_equal, rep.retranslated);
    println!("differences: {}", rep.differences.len());
    for d in rep.differences.iter().take(25) {
        println!("  {d}");
    }
    for (k, v) in &rep.stats.counts {
        println!("fired {v:6} {k}");
    }
    println!(
        "passes: {:.1} ms per shader (sum {:.1} s), slowest {:.0} ms ({}), {} MB of modules; wall {:.1} s on {threads} threads",
        rep.time.as_secs_f64() * 1000.0 / rep.shaders.max(1) as f64,
        rep.time.as_secs_f64(),
        rep.slowest.0.as_secs_f64() * 1000.0,
        rep.slowest.1,
        rep.bytes >> 20,
        start.elapsed().as_secs_f64()
    );
    std::fs::write(oracle.join("passes-out").join(format!("{mode}-differences.txt")), rep.differences.join("\n"))
        .map_err(|e| e.to_string())?;
    Ok(())
}
