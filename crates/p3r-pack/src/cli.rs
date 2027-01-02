//! The commands the app (and the Mac) runs: `prepare` and `live`. Exit 0, 1 (the last `[RED]` line says
//! why) or 130 (interrupted).

use crate::build::library::{Compress, Tools, Translator};
use crate::build::validate::{Check, SpirvTools, Unchecked};
use crate::input::dump::Game;
use crate::input::{Error, Result};
use crate::pack::{self, PackOptions, Rewrite, ShaderOptions};
use crate::profile::Profile;
use crate::input::nso::Module;
use crate::{live, report, rewrite};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

/// The parts written elsewhere, plugged in by the program that has them.
#[derive(Default)]
pub struct Parts<'a> {
    pub translator: Option<&'a dyn Translator>,
    pub rewrite: Option<Rewrite<'a>>,
    pub compress: Compress<'a>,
}

const FLAGS: [&str; 1] = ["--try-anyway"];
const OPTIONS: [&str; 15] =
    ["--fd", "--packer", "--step", "--profile", "--out", "--cache", "--results", "--plans", "--made-by", "--keys", "--kills", "--workers", "--xlate", "--oracle", "--spirv-tools"];

struct Args<'a> {
    plain: Vec<&'a str>,
    options: BTreeMap<&'a str, &'a str>,
}

impl<'a> Args<'a> {
    fn parse(args: &'a [String]) -> Result<Args<'a>> {
        let mut out = Args { plain: Vec::new(), options: BTreeMap::new() };
        let mut it = args.iter().map(String::as_str);
        while let Some(a) = it.next() {
            if FLAGS.contains(&a) {
                out.options.insert(a, "");
            } else if OPTIONS.contains(&a) {
                out.options.insert(a, it.next().ok_or_else(|| Error(format!("{a} needs a value")))?);
            } else if a.starts_with("--") {
                return Err(Error(format!("unknown option {a}")));
            } else {
                out.plain.push(a);
            }
        }
        Ok(out)
    }

    fn need(&self, name: &str) -> Result<&'a str> {
        self.options.get(name).copied().ok_or_else(|| Error(format!("{name} is missing")))
    }

    fn number(&self, name: &str, env: &str) -> Option<usize> {
        let from_env = std::env::var(env).ok();
        self.options.get(name).copied().or(from_env.as_deref()).and_then(|s| s.trim().parse().ok())
    }
}

/// How the game file is opened: the app has a picked file only as a descriptor (`--fd N`), read through it and named by its path.
fn game_spec(a: &Args, path: &str) -> Result<String> {
    let Some(fd) = a.options.get("--fd") else { return Ok(path.to_string()) };
    let name = Path::new(path).file_name().and_then(|n| n.to_str()).ok_or("the game file has no name")?;
    let fd: u32 = fd.parse().map_err(|_| Error(format!("--fd {fd}: not a descriptor")))?;
    Ok(format!("fd:{fd}/{name}"))
}

/// `enemies <pack> <game.nup> [<language>]`: the battle guide's table.
fn enemies(a: &Args) -> Result<()> {
    let (pack, game, lang) = match a.plain[..] {
        [p, g] => (p, g, "en"),
        [p, g, l] => (p, g, l),
        _ => return Err("usage: enemies <pack> <game.nup> [<language>]".into()),
    };
    crate::enemy::make(Path::new(pack), &game_spec(a, game)?, lang).map(drop)
}

/// `map <pack> <game.nup> [<translations>]`: the second screen's map.
fn map(a: &Args) -> Result<()> {
    let [pack, game, others @ ..] = &a.plain[..] else { return Err("usage: map <pack> <game.nup> [<translations>]".into()) };
    crate::map::make(Path::new(pack), &game_spec(a, game)?, others.first().map(Path::new)).map(drop)
}

/// One module by its plan, for the pack's code step.
fn rewrite_one(name: &str, module: &Module, plan: &Path, out: &Path) -> Result<()> {
    let data = std::fs::read(plan).map_err(|e| Error(format!("cannot read {}: {e}", plan.display())))?;
    let parsed = rewrite::parse(&data)?;
    if parsed.name() != name {
        return Err(Error(format!("{}: the plan is for {}", plan.display(), parsed.name())));
    }
    rewrite::rewrite(module, &parsed, out).map(drop)
}

/// The library's compressor: its tables (700 KB) are kept per worker thread.
fn compress(data: &[u8]) -> Vec<u8> {
    use p3r_shader::library::zstd::Compressor;
    thread_local!(static COMPRESSOR: std::cell::RefCell<Compressor> = std::cell::RefCell::new(Compressor::new()));
    COMPRESSOR.with_borrow_mut(|c| c.compress(data))
}

/// Every part this workspace has: the translator, the rewriter and the compressor.
pub fn full() -> Parts<'static> {
    Parts { translator: Some(&crate::build::xlate::Xlate), rewrite: Some(&rewrite_one), compress: Some(&compress) }
}

/// Calls `with` with the tools this run has: the parts given, or for the Mac's proofs the oracle.
fn with_tools<T>(a: &Args, parts: &Parts, with: impl FnOnce(&Tools) -> Result<T>) -> Result<T> {
    let library = a.options.get("--spirv-tools").map(|s| s.to_string()).or_else(|| std::env::var("SPIRV_VAL").ok().filter(|s| !s.is_empty()));
    let validator: Box<dyn Check> = match &library {
        Some(l) => Box::new(SpirvTools::open(l)?),
        None => Box::new(Unchecked),
    };
    #[cfg(not(target_os = "android"))]
    if let Some(folder) = a.options.get("--oracle") {
        let damage = std::env::var("P3R_ORACLE_DAMAGE").unwrap_or_default();
        let oracle = crate::build::oracle::Oracle::new(PathBuf::from(folder), &damage);
        return with(&Tools { translator: &oracle, compress: parts.compress, check: validator.as_ref() });
    }
    let translator = parts.translator.ok_or("this program has no shader translator")?;
    with(&Tools { translator, compress: parts.compress, check: validator.as_ref() })
}

fn prepare(a: &Args, parts: &Parts) -> Result<()> {
    let [path] = a.plain[..] else { return Err("usage: prepare <game.nup> --profile <dir> --out <pack> [--step all|code|shaders|pack]".into()) };
    let step = a.options.get("--step").copied().unwrap_or("all");
    if !["all", "code", "shaders", "pack"].contains(&step) {
        return Err(Error(format!("unknown step {step}")));
    }
    let runs = |s: &str| step == "all" || step == s;
    let profile = Profile::load(Path::new(a.need("--profile")?))?;
    let out = PathBuf::from(a.need("--out")?);
    let cache = a.options.get("--cache").map(PathBuf::from).unwrap_or_else(|| out.join(".cache"));
    let kills = a.number("--kills", "PN_KILLS").unwrap_or(0) as u32;
    let plan = pack::plan_for(kills);
    let game = Game::open(game_spec(a, path)?.as_bytes())?;
    if runs("code") {
        let rewrite = parts.rewrite.ok_or("this program has no rewriter")?;
        pack::code(&game, &profile, &out, Path::new(a.need("--plans")?), rewrite)?;
    }
    if runs("shaders") {
        let options = ShaderOptions {
            all: a.options.get("--keys") == Some(&"all"),
            try_anyway: a.options.contains_key("--try-anyway") || std::env::var("DMSH_VK_REQUIRE_ALL").is_ok_and(|v| v == "0"),
            results: a.options.get("--results").map(PathBuf::from).or_else(|| std::env::var_os("DMSH_VK_RESULTS").filter(|v| !v.is_empty()).map(PathBuf::from)),
            workers: a.number("--workers", "DMSH_VK_PROCS").unwrap_or(plan.workers),
            xlate: a.number("--xlate", "DMSH_VK_XLATE_J").unwrap_or(plan.xlate),
        };
        with_tools(a, parts, |tools| pack::shaders(&game, &profile, &cache, tools, &options))?;
    }
    if runs("pack") {
        let packer = a.options.get("--packer").copied().unwrap_or("unknown");
        let options = PackOptions { packer, made_by: a.options.get("--made-by").copied() };
        pack::assemble(&game, &profile, &out, &cache, Path::new(path), &options)?;
    }
    Ok(())
}

fn live_step(a: &Args, parts: &Parts) -> Result<()> {
    // a fourth argument, the game file, is taken for the app's sake: the captures hold all that is needed
    let (pack, captures, work) = match a.plain[..] {
        [p, c, w] | [p, c, w, _] => (p, c, w),
        _ => return Err("usage: live <pack> <captures> <work folder> --profile <dir>".into()),
    };
    let profile = Profile::load(Path::new(a.need("--profile")?))?;
    let fold_at = std::env::var("DM_LIVE_FOLD_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(live::FOLD_AT);
    let workers = a.number("--workers", "DMSH_VK_PROCS").unwrap_or(2);
    with_tools(a, parts, |tools| live::run(Path::new(pack), Path::new(captures), Path::new(work), &profile, tools, fold_at, workers))
}

/// Runs the command in `args` (the program's arguments without its name) and returns the exit code.
pub fn run(args: &[String], parts: &Parts) -> i32 {
    let done = catch_unwind(AssertUnwindSafe(|| {
        let Some((command, rest)) = args.split_first() else { return Err("usage: prepare | live | enemies | map".into()) };
        let a = Args::parse(rest)?;
        match command.as_str() {
            "prepare" => prepare(&a, parts),
            "live" => live_step(&a, parts),
            "enemies" => enemies(&a),
            "map" => map(&a),
            other => Err(Error(format!("unknown command {other}"))),
        }
    }))
    .unwrap_or_else(|_| Err("the program failed (see the log)".into()));
    match done {
        Ok(()) => 0,
        Err(e) if e.0 == "interrupted" => report::INTERRUPTED,
        Err(e) => {
            report::red(&e.0);
            1
        }
    }
}
