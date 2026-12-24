//! The shader library: pixel shaders before the vertex shaders they pad, on worker threads, one result file
//! a shader (a killed build goes on from them), then `dmsh_vk.lib`, `inputs.tsv` and `vk_delta.tsv`.

use super::job;
use super::pool::{self, Permits};
use super::results::{self, OK, Record, Stamp, StoredModule};
use super::stamp::{self, ABI, CHAIN, GAME, LIB_FILE, VK_CHAIN};
use super::validate::Check;
use crate::input::{Error, Result};
use crate::report;
use crate::shaders::facts::Facts;
use crate::shaders::pairs::Pairs;
use crate::shaders::{Shader, Stage};
use p3r_shader::library::finish::{self, Built, Context, Outcome, finish};
use p3r_shader::library::json;
use p3r_shader::library::write::{BIND_SIZE, ENTRY_SIZE, store};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Results written before they are brought to storage and named.
const COMMIT: usize = 64;

/// The shader translator: a job and its code to SPIR-V and the resources it used (`res.json`).
pub trait Translator: Sync {
    /// Names the translator, for the results' stamp.
    fn id(&self) -> String;
    fn translate(&self, job: &p3r_shader::job::Job, code: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), String>;
}

pub type Compress<'a> = Option<&'a (dyn Fn(&[u8]) -> Vec<u8> + Sync)>;

pub struct Tools<'a> {
    pub translator: &'a dyn Translator,
    /// A zstd frame of the bytes; `None` stores the modules as they are.
    pub compress: Compress<'a>,
    pub check: &'a dyn Check,
}

/// Where the shaders come from.
pub trait Source {
    /// Every shader of the build.
    fn items(&self) -> Vec<(String, Stage)>;
    /// Hands the shaders of `keys` to `sink`, one at a time. A shader that cannot be read is an `Err` with
    /// its key; the build's own end is the `Result`.
    fn read(&self, keys: &BTreeSet<&str>, sink: &mut dyn FnMut(&str, Result<Shader>) -> Result<()>) -> Result<()>;
    /// What the translator is told about a shader.
    fn facts(&self, shader: &Shader) -> Result<Option<Facts>>;
}

pub struct Options {
    /// The library's folder, `<cache>/v-<V>`.
    pub out: PathBuf,
    pub results: PathBuf,
    pub inputs: String,
    /// Any shader that is missing or does not build ends the build without a library.
    pub require_all: bool,
    /// Shaders that did not build in the reference build either ("-" in the profile's `vk_delta.tsv`).
    pub excused: BTreeSet<String>,
    pub dual_want: BTreeSet<String>,
    pub workers: usize,
    pub xlate: usize,
    /// Where the game's shaders lie, for the words of a missing one.
    pub package: String,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub total: usize,
    pub ok: usize,
    pub resumed: usize,
    /// (key, status, reason)
    pub failed: Vec<(String, String, String)>,
    /// (key, reason): could not be read from the game
    pub missing: Vec<(String, String)>,
}

struct Run<'a> {
    tools: &'a Tools<'a>,
    opts: &'a Options,
    stamp: Stamp,
    gate: Permits,
    pairs: &'a Pairs,
    /// pixel shader → the input locations it reads
    inputs: Mutex<HashMap<String, BTreeSet<u32>>>,
    records: Mutex<BTreeMap<String, Record>>,
    written: Mutex<Vec<(PathBuf, String)>>,
    done: AtomicUsize,
    total: usize,
}

fn panic_text(p: &(dyn Any + Send)) -> String {
    let text = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned());
    format!("panic: {}", text.unwrap_or_default())
}

fn cut(mut s: String) -> String {
    if let Some((at, _)) = s.char_indices().nth(160) {
        s.truncate(at);
    }
    s
}

/// (status, reason)
type Failed = (&'static str, String);

impl Run<'_> {
    fn translate(&self, job: &p3r_shader::job::Job, code: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), Failed> {
        let _permit = self.gate.take();
        self.tools.translator.translate(job, code).map_err(|e| ("translation failed", e))
    }

    fn build_one(&self, shader: &Shader, facts: Option<&Facts>) -> std::result::Result<Built, Failed> {
        let other = |e: Error| ("translation failed", e.0);
        let reflection = |e: String| ("reflection failed", e);
        let mut made = job::make(shader, facts, format!("{}.bin", shader.key)).map_err(other)?;
        let value = json::parse(job::json(&made.job).as_bytes()).map_err(reflection)?;
        let mut wanted = finish::Job::from_json(&value).map_err(reflection)?;
        let mut context = Context { dual_want: self.opts.dual_want.contains(&shader.key), ..Default::default() };
        if shader.stage == Stage::Vertex {
            context.paired_inputs = self.pairs.read_by_pixels(&shader.key, &self.inputs.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let (mut spirv, mut res) = self.translate(&made.job, &made.code)?;
        loop {
            match finish(&wanted, &spirv, &res, &context).map_err(reflection)? {
                Outcome::Built(built) => return Ok(*built),
                // inputs used only as integer bits: translated once more, declared uint
                Outcome::Retranslate(extra) => {
                    if wanted.retranslated {
                        return Err(reflection("asks for a third translation".into()));
                    }
                    made.job.attr.extend(extra.iter().map(|&l| (l, "uint".to_string())));
                    wanted.attr.extend(extra);
                    wanted.retranslated = true;
                    (spirv, res) = self.translate(&made.job, &made.code)?;
                }
            }
        }
    }

    /// The record of one shader and its modules' bytes. Nothing one shader does ends the build.
    fn shader(&self, shader: &Shader, facts: Option<&Facts>) -> (Record, Vec<Vec<u8>>) {
        let mut record = Record { key: shader.key.clone(), stage: shader.stage.short().to_string(), ..Default::default() };
        let built = catch_unwind(AssertUnwindSafe(|| {
            let built = self.build_one(shader, facts)?;
            for (variant, spirv) in &built.modules {
                if let Some(why) = self.tools.check.check(spirv) {
                    return Err(("spirv-val failed", format!("module {variant}: {why}")));
                }
            }
            let hash = built.hash();
            let compress = self.tools.compress.map(|c| move |d: &[u8]| Some(c(d)));
            let stored: Vec<_> = built.modules.into_iter().map(|(v, d)| store(v, d, compress.as_ref().map(|c| c as &dyn Fn(&[u8]) -> Option<Vec<u8>>))).collect();
            Ok((hash, built.entry, built.binds, built.c1, built.ps_inputs, stored))
        }))
        .unwrap_or_else(|p| Err(("translation failed", panic_text(p.as_ref()))));
        match built {
            Ok((hash, entry, binds, c1, ps_inputs, stored)) => {
                record.st = OK.to_string();
                record.hash = hash;
                record.entry = entry.to_vec();
                record.binds = binds;
                record.c1 = c1;
                record.ps_inputs = ps_inputs;
                record.modules = stored.iter().map(|m| StoredModule { variant: m.variant, size: m.size, stored: m.data.len() as u32, codec: m.codec }).collect();
                (record, stored.into_iter().map(|m| m.data).collect())
            }
            Err((st, why)) => {
                record.st = st.to_string();
                record.err = cut(why);
                (record, Vec::new())
            }
        }
    }

    fn keep(&self, record: Record) {
        if let Some(p) = &record.ps_inputs {
            self.inputs.lock().unwrap_or_else(|e| e.into_inner()).insert(record.key.clone(), p.clone());
        }
        self.records.lock().unwrap_or_else(|e| e.into_inner()).insert(record.key.clone(), record);
    }

    fn flush(&self, at_least: usize) -> Result<()> {
        let mut written = self.written.lock().unwrap_or_else(|e| e.into_inner());
        if written.len() >= at_least {
            results::commit(&self.opts.results, &written)?;
            written.clear();
        }
        Ok(())
    }

    fn work(&self, shader: Shader, facts: Option<Facts>) -> Result<()> {
        report::checkpoint()?;
        let (record, data) = self.shader(&shader, facts.as_ref());
        let tmp = results::write_tmp(&self.opts.results, &record, &self.stamp, &data)?;
        self.written.lock().unwrap_or_else(|e| e.into_inner()).push((tmp, record.key.clone()));
        self.keep(record);
        self.flush(COMMIT)?;
        report::progress(self.done.fetch_add(1, Relaxed) as u64 + 1, self.total as u64, Some("translate"));
        Ok(())
    }
}

/// Builds the library of the source's shaders into `opts.out`.
pub fn build(source: &dyn Source, pairs: &Pairs, tools: &Tools, opts: &Options) -> Result<Summary> {
    let items = source.items();
    if items.is_empty() {
        return Err("no shader to build: the profile names none".into());
    }
    std::fs::create_dir_all(&opts.out).map_err(|e| Error(format!("cannot make {}: {e}", opts.out.display())))?;
    std::fs::create_dir_all(&opts.results).map_err(|e| Error(format!("cannot make {}: {e}", opts.results.display())))?;
    results::drop_unfinished(&opts.results);
    let run = Run {
        tools,
        opts,
        stamp: Stamp { vk: VK_CHAIN.into(), inputs: opts.inputs.clone(), translator: tools.translator.id(), raw: tools.compress.is_none(), validator: tools.check.id() },
        gate: Permits::new(opts.xlate),
        pairs,
        inputs: Mutex::default(),
        records: Mutex::default(),
        written: Mutex::default(),
        done: AtomicUsize::new(0),
        total: items.len(),
    };
    let mut summary = Summary { total: items.len(), ..Default::default() };
    // pixel shaders (and the rest) first: their inputs pad their vertex shaders' outputs
    let mut fresh: BTreeSet<&str> = BTreeSet::new();
    let mut phases: [Vec<&str>; 2] = Default::default();
    for (key, stage) in &items {
        phases[usize::from(*stage == Stage::Vertex)].push(key);
    }
    report::line(&format!("translating {} shaders ({} workers, {} translator calls at once)", items.len(), opts.workers, opts.xlate));
    for (phase, keys) in phases.iter().enumerate() {
        if phase == 1 && !keys.is_empty() {
            report::stage("checking which shaders work together");
        }
        let mut todo = BTreeSet::new();
        for &key in keys {
            // a kept failure is tried again; a vertex shader whose pixel shader was made just now too
            let stale = phase == 1 && pairs.of(key).any(|ps| fresh.contains(ps));
            match results::read(&opts.results, key, &run.stamp) {
                Some((r, _)) if r.ok() && !stale => {
                    run.keep(r);
                    summary.resumed += 1;
                    run.done.fetch_add(1, Relaxed);
                }
                _ => {
                    todo.insert(key);
                }
            }
        }
        report::progress(run.done.load(Relaxed) as u64, run.total as u64, Some("translate"));
        if todo.is_empty() {
            continue;
        }
        let missing = Mutex::new(Vec::new());
        let done = pool::run(
            opts.workers,
            |send| {
                source.read(&todo, &mut |key, shader| match shader.and_then(|s| source.facts(&s).map(|f| (s, f))) {
                    Ok(work) => send(work),
                    Err(e) => {
                        report::checkpoint()?;
                        missing.lock().unwrap_or_else(|p| p.into_inner()).push((key.to_string(), e.0));
                        Ok(())
                    }
                })
            },
            |(shader, facts)| run.work(shader, facts),
        );
        // what was made is kept whatever ended the phase
        run.flush(1)?;
        report::checkpoint()?;
        done?;
        summary.missing.append(&mut missing.into_inner().unwrap_or_else(|p| p.into_inner()));
        fresh.extend(todo);
    }
    let records = run.records.into_inner().unwrap_or_else(|p| p.into_inner());
    for (key, _) in &items {
        match records.get(key) {
            Some(r) if r.ok() => summary.ok += 1,
            Some(r) => summary.failed.push((key.clone(), r.st.clone(), r.err.clone())),
            None if summary.missing.iter().any(|m| m.0 == *key) => {}
            None => return Err(Error(format!("shader {key} has no result: run again"))),
        }
    }
    judge(&summary, opts)?;
    report::progress(run.total as u64, run.total as u64, Some("library"));
    let ok: Vec<&Record> = records.values().filter(|r| r.ok()).collect();
    write_library(&opts.out.join(LIB_FILE), &ok, &opts.results, &run.stamp)?;
    stamp::write(&opts.out, &opts.inputs)?;
    write_manifest(&opts.out, &opts.inputs, &items, &records)?;
    report::progress(run.total as u64, run.total as u64, Some("done"));
    let count = |st: &str| summary.failed.iter().filter(|f| f.1 == st).count();
    let others: Vec<String> = ["translation failed", "reflection failed", "spirv-val failed"]
        .iter()
        .filter(|s| **s == "translation failed" || count(s) > 0)
        .map(|s| format!("{s} {}", count(s)))
        .collect();
    // the app counts the failures from this line's first two numbers
    report::line(&format!("shaders {}: ok {}, {}", summary.total - summary.missing.len(), summary.ok, others.join(", ")));
    Ok(summary)
}

/// Says what is missing or failed, and ends the build where all are required. The app reads these words
/// (`PrepareText`).
fn judge(s: &Summary, opts: &Options) -> Result<()> {
    if !s.missing.is_empty() {
        let examples: Vec<String> = s.missing.iter().take(5).map(|(k, why)| format!("{k}: {why}")).collect();
        let head = format!("{} of the {} shaders to build are not in the package {}", s.missing.len(), s.total, opts.package);
        if opts.require_all {
            return Err(Error(format!("{head}: it is not the game version this app was made for. {}", examples.join("; "))));
        }
        report::red(&format!("{head} (a game version the profile was not made from): the library is written without them. {}", examples.join("; ")));
    }
    let bad: Vec<_> = s.failed.iter().filter(|f| !opts.excused.contains(&f.0)).collect();
    if opts.require_all && !bad.is_empty() {
        for st in ["translation failed", "reflection failed", "spirv-val failed"] {
            if let Some(first) = bad.iter().find(|f| f.1 == st) {
                report::red(&format!("{st}: {} shaders, e.g. {}: {}", bad.iter().filter(|f| f.1 == st).count(), first.0, first.2));
            }
        }
        return Err(Error(format!("{} of {} shaders did not build: no library written (DMSH_VK_REQUIRE_ALL)", bad.len(), s.total)));
    }
    if s.ok == 0 {
        return Err(Error(format!("none of the {} shaders did build", s.total)));
    }
    Ok(())
}

/// The library's bytes, as `p3r_shader::library::write::write_library` lays them out, with each module read
/// from its result file as it is written: the whole game's modules are never in memory at once.
fn write_library(path: &Path, records: &[&Record], results_dir: &Path, stamp: &Stamp) -> Result<()> {
    enum Piece<'a> {
        Bytes(&'a [u8]),
        File(&'a str, u64, u32),
    }
    let (mut entries, mut binds, mut mods) = (Vec::new(), Vec::new(), Vec::new());
    let mut pieces: Vec<(u64, Piece)> = Vec::new();
    let mut len = 0u64;
    let (mut nb, mut nm) = (0u32, 0u32);
    for r in records {
        let mut put = |piece, n: u64| {
            len = len.next_multiple_of(16);
            let off = len;
            pieces.push((off, piece));
            len += n;
            off
        };
        let c1_off = if r.c1.is_empty() { 0 } else { put(Piece::Bytes(&r.c1), r.c1.len() as u64) };
        let (b0, m0) = (nb, nm);
        let mut at = results::read(results_dir, &r.key, stamp).ok_or_else(|| Error(format!("the result of shader {} is gone: run again", r.key)))?.1;
        for m in &r.modules {
            let off = put(Piece::File(&r.key, at, m.stored), m.stored.into());
            at += u64::from(m.stored);
            mods.extend((off as u32).to_le_bytes());
            mods.extend(m.size.to_le_bytes());
            mods.extend(m.stored.to_le_bytes());
            mods.push(m.variant as u8);
            mods.push(m.codec);
            mods.extend(((off >> 32) as u16).to_le_bytes());
            nm += 1;
        }
        binds.extend_from_slice(&r.binds);
        nb += (r.binds.len() / BIND_SIZE) as u32;
        let mut e: [u8; ENTRY_SIZE] = r.entry.as_slice().try_into().map_err(|_| Error(format!("shader {}: a bad entry", r.key)))?;
        for (o, v) in [20, 24, 44, 56].into_iter().zip([m0, b0, c1_off as u32, (c1_off >> 32) as u32]) {
            e[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        entries.extend(e);
    }
    let eo = 128;
    let bo = eo + entries.len();
    let mo = bo + binds.len();
    let tables_end = mo + mods.len();
    let blob_off = tables_end.next_multiple_of(16);
    let pad = |s: &str, n: usize| {
        let mut v = s.as_bytes().to_vec();
        v.resize(n, 0);
        v
    };
    let mut head = Vec::with_capacity(128);
    head.extend(0x4B56_534Du32.to_le_bytes());
    head.extend(1u32.to_le_bytes());
    for s in [CHAIN, VK_CHAIN, GAME, &stamp.inputs] {
        head.extend(pad(s, 16));
    }
    for v in [records.len(), eo, nb as usize, bo, nm as usize, mo] {
        head.extend((v as u32).to_le_bytes());
    }
    head.extend((blob_off as u64).to_le_bytes());
    head.extend(len.to_le_bytes());
    head.extend((job::SUBGROUP_SIZE as u16).to_le_bytes());
    head.extend((job::SSBO_ALIGN as u16).to_le_bytes());
    head.extend(pad(ABI, 12));

    let tmp = path.with_extension("lib.tmp");
    let fail = |e: std::io::Error| Error(format!("cannot write the shader library: {e}"));
    let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp).map_err(fail)?);
    for part in [&head, &entries, &binds, &mods] {
        w.write_all(part).map_err(fail)?;
    }
    w.write_all(&[0; 16][..blob_off - tables_end]).map_err(fail)?;
    let mut pos = 0u64;
    let mut open: Option<(&str, std::fs::File)> = None;
    let mut buffer = Vec::new();
    let mut said = Instant::now();
    report::stage(&format!("saving the shaders: 0 of {} MB", len >> 20));
    for (off, piece) in pieces {
        w.write_all(&[0; 16][..(off - pos) as usize]).map_err(fail)?;
        let n = match piece {
            Piece::Bytes(b) => {
                w.write_all(b).map_err(fail)?;
                b.len() as u64
            }
            Piece::File(key, at, n) => {
                if open.as_ref().is_none_or(|o| o.0 != key) {
                    open = Some((key, std::fs::File::open(results::path(results_dir, key)).map_err(fail)?));
                }
                buffer.resize(n as usize, 0);
                if let Some((_, f)) = &mut open {
                    f.seek(SeekFrom::Start(at)).map_err(fail)?;
                    f.read_exact(&mut buffer).map_err(fail)?;
                }
                w.write_all(&buffer).map_err(fail)?;
                n.into()
            }
        };
        pos = off + n;
        if said.elapsed() > Duration::from_millis(500) {
            said = Instant::now();
            report::checkpoint()?;
            report::stage(&format!("saving the shaders: {} of {} MB", pos >> 20, len >> 20));
        }
    }
    report::stage("writing the shaders to the phone's storage");
    let f = w.into_inner().map_err(|e| fail(e.into_error()))?;
    // whole on storage before it takes the library's name
    f.sync_all().map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)?;
    Ok(())
}

fn write_manifest(out: &Path, inputs: &str, items: &[(String, Stage)], records: &BTreeMap<String, Record>) -> Result<()> {
    let rows: BTreeMap<&str, &str> = items.iter().map(|(k, _)| (k.as_str(), records.get(k).filter(|r| r.ok()).map_or("-", |r| r.hash.as_str()))).collect();
    let mut text = format!(
        "# The Android shader library delta manifest (dm/gfx/tools/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader's library entry in\n\
         # the version below, from a full Mac build; \"-\" for a shader that did not build. Hashes only. \"from\" rows: shaders a phone with that older library translates\n\
         version\t{VK_CHAIN}\ngame\t{GAME}\ninputs\t{inputs}\n"
    );
    for (key, hash) in rows {
        text.push_str(&format!("{key}\t{hash}\n"));
    }
    let tmp = out.join("vk_delta.tsv.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, out.join("vk_delta.tsv"))?;
    Ok(())
}

/// The keys a manifest marks "-".
pub fn not_built(manifest: &str) -> BTreeSet<String> {
    manifest.lines().filter_map(|l| l.strip_suffix("\t-")).map(str::to_string).collect()
}

#[cfg(test)]
mod tests;
