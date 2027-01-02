//! `p3r-pack` on the Mac: what a game file holds, hashes to compare with another reader, the enemy table.

use p3r_pack::build::job;
use p3r_pack::input::dump::{Folder, Game};
use p3r_pack::input::pak::Pak;
use p3r_pack::input::src::Tree;
use p3r_pack::input::toc::Toc;
use p3r_pack::input::{Error, Result};
use p3r_pack::profile::Profile;
use p3r_pack::shaders::facts::{self, Facts};
use p3r_pack::shaders::{Shader, pairs, source};
use std::collections::{BTreeMap, BTreeSet};
use p3r_pack::{report, rewrite, sha256};
use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

const USAGE: &str = "usage: p3r-pack info <game.nup>
       p3r-pack compare <game.nup> <folder>    (hashes and member lists: game content, keep the folder private)
       p3r-pack enemies <pack> <game.nup> [<language>]
       p3r-pack map <pack> <game.nup> [<translations>]
       p3r-pack jobs <game.nup> <profile> <folder> [all|seen]    (game content: keep the folder private)
       p3r-pack capture-jobs <captures> <folder>
       p3r-pack rewrite <game.nup> <plan folder> <out folder>
       p3r-pack inputs <profile>    (the shader tables' stamp)
       p3r-pack prepare <game.nup> --profile <dir> --out <pack> [--step all|code|shaders|pack] ...
       p3r-pack live <pack> <captures> <work folder> --profile <dir> ...";
const MODULES: [&str; 3] = ["main", "sdk", "subsdk0"];
const PAKS: &str = "xrd777/Content/Paks";
const SAMPLE: usize = 300;

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn info(game: &Game) -> String {
    let join = |v: Vec<String>| v.join(" ");
    format!(
        "title\t{:016X}\nversion\t{}\nversions\t{}\ndlc\t{}\n",
        game.title_id,
        game.version,
        join(game.versions.iter().map(u32::to_string).collect()),
        join(game.dlc.iter().map(|d| format!("{d:016X}")).collect())
    )
}

/// SHA-256 of what is written to it, and its length.
struct Hashed(sha256::Sha256, u64);

impl Hashed {
    fn new() -> Self {
        Hashed(sha256::Sha256::new(), 0)
    }

    fn line(self) -> String {
        format!("{}\t{}", self.1, hex(&self.0.finish()))
    }
}

impl Write for Hashed {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.update(b);
        self.1 += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every `n`th of `len`, so that at least `SAMPLE` are taken where there are that many.
fn sample(len: usize) -> impl Iterator<Item = usize> {
    (0..len).step_by((len / SAMPLE).max(1))
}

fn save(out: &Path, name: &str, text: &str) -> Result<()> {
    std::fs::write(out.join(name), text).map_err(Error::from)
}

fn compare_pak(romfs: &Folder, keys: &mut p3r_pack::input::dump::Keys, name: &str, out: &Path) -> Result<()> {
    let start = Instant::now();
    let src = romfs.open(&format!("{PAKS}/{name}"))?;
    let key = keys.for_pak(&src, name)?;
    let pak = Pak::open(src, key.as_ref(), name)?;
    let mut members: Vec<&str> = pak.members().collect();
    members.sort_unstable();
    save(out, &format!("{name}.members"), &members.iter().map(|m| format!("{m}\n")).collect::<String>())?;
    let index_time = start.elapsed();
    let mut hashes = String::new();
    for i in sample(members.len()) {
        let mut h = Hashed::new();
        pak.read_to(members[i], &mut h)?;
        let _ = writeln!(hashes, "{}\t{}", members[i], h.line());
    }
    save(out, &format!("{name}.sample"), &hashes)?;
    report::line(&format!("{name}: {} members, {} read, index {index_time:.2?}, all {:.2?}", members.len(), hashes.lines().count(), start.elapsed()));
    Ok(())
}

fn compare_toc(romfs: &Folder, keys: &p3r_pack::input::dump::Keys, name: &str, out: &Path) -> Result<()> {
    let start = Instant::now();
    let toc = Toc::open(romfs, &format!("{PAKS}/{name}"), keys.any().as_ref())?;
    let mut names = toc.names()?;
    names.sort();
    save(out, &format!("{name}.members"), &names.iter().map(|(c, p)| format!("{c}\t{p}\n")).collect::<String>())?;
    let index_time = start.elapsed();
    let mut hashes = String::new();
    for i in sample(toc.len()) {
        let mut h = Hashed::new();
        toc.read_to(i, &mut h)?;
        let _ = writeln!(hashes, "{i}\t{}", h.line());
    }
    save(out, &format!("{name}.sample"), &hashes)?;
    report::line(&format!("{name}: {} chunks, {} named, {} read, index {index_time:.2?}, all {:.2?}", toc.len(), names.len(), hashes.lines().count(), start.elapsed()));
    Ok(())
}

fn compare(spec: &str, out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let start = Instant::now();
    let game = Game::open(spec.as_bytes())?;
    save(out, "info.tsv", &info(&game))?;
    report::line(&format!("opened in {:.2?}", start.elapsed()));
    let mut modules = String::new();
    for name in MODULES {
        let start = Instant::now();
        let m = game.module(name)?;
        report::line(&format!("{name}: {} bytes loaded in {:.2?}", m.image.len(), start.elapsed()));
        let segments = m.segments.iter().map(|(a, b)| format!("{a}:{b}")).collect::<Vec<_>>().join(" ");
        let _ = writeln!(modules, "{name}\t{}\t{segments}\t{}\t{}\t{}", m.image.len(), m.bss, hex(&m.build_id), hex(&sha256::digest(&m.image)));
    }
    save(out, "modules.tsv", &modules)?;
    let romfs = game.romfs()?;
    let mut keys = game.keys();
    let files = romfs.list(PAKS)?;
    for (name, _) in files.iter().filter(|(n, dir)| !dir && n.ends_with(".pak")) {
        compare_pak(&romfs, &mut keys, name, out)?;
    }
    if let Some(key) = keys.any() {
        save(out, "key.sha256", &format!("{}\n", hex(&key.digest())))?;
    }
    for (name, _) in files.iter().filter(|(n, dir)| !dir && n.ends_with(".utoc")) {
        compare_toc(&romfs, &keys, name, out)?;
    }
    report::line(&format!("done in {:.2?}", start.elapsed()));
    Ok(())
}

/// What `jobs` leaves in a folder: `jobs/<key>.json`, `code/<key>.bin` and the shaders' records in
/// `pkg/<package>`, in the layout of the original split's packages.
struct Out {
    folder: std::path::PathBuf,
    packages: BTreeMap<String, std::io::BufWriter<std::fs::File>>,
    count: usize,
}

impl Out {
    fn new(folder: &Path) -> Result<Out> {
        for sub in ["jobs", "code", "pkg"] {
            std::fs::create_dir_all(folder.join(sub))?;
        }
        Ok(Out { folder: folder.to_path_buf(), packages: BTreeMap::new(), count: 0 })
    }

    fn add(&mut self, package: &str, shader: &Shader, facts: Option<&Facts>) -> Result<()> {
        let made = job::make(shader, facts, format!("{}.bin", shader.key))?;
        save(&self.folder.join("jobs"), &format!("{}.json", shader.key), &job::json(&made.job))?;
        std::fs::write(self.folder.join("code").join(&made.job.code), &made.code)?;
        if !self.packages.contains_key(package) {
            let file = std::fs::File::create(self.folder.join("pkg").join(package))?;
            self.packages.insert(package.to_string(), std::io::BufWriter::new(file));
        }
        if let Some(w) = self.packages.get_mut(package) {
            let mut head = [0; 0x38];
            head[..8].copy_from_slice(b"BTCDBTCD");
            head[0x28..0x2c].copy_from_slice(&(shader.ctl.len() as u32).to_le_bytes());
            head[0x2c..0x30].copy_from_slice(&(shader.code.len() as u32).to_le_bytes());
            for part in [&head[..], &shader.code, &shader.ctl] {
                w.write_all(part)?;
            }
        }
        self.count += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<usize> {
        for w in self.packages.values_mut() {
            w.flush()?;
        }
        Ok(self.count)
    }
}

fn jobs(spec: &str, profile: &Path, out: &Path, which: &str) -> Result<()> {
    let start = Instant::now();
    let profile = Profile::load(profile)?;
    let rows = source::load_map(&profile.folder)?;
    let answers = facts::load(&profile.folder)?;
    let keys: BTreeSet<&str> = match which {
        "all" => rows.iter().map(|r| r.key.as_str()).collect(),
        "seen" => {
            let all: BTreeSet<&str> = rows.iter().map(|r| r.key.as_str()).collect();
            let seen = std::fs::read_to_string(profile.folder.join("shader_seen.tsv"))?;
            let want: BTreeSet<&str> = pairs::selection(&seen, &all).into_iter().collect();
            if want.is_empty() {
                return Err("shader_seen.tsv names none of the shaders of shader_map.tsv".into());
            }
            pairs::Pairs::load(&profile.folder)?.build_keys(&want, &all).into_iter().filter_map(|k| all.get(k).copied()).collect()
        }
        _ => return Err(USAGE.into()),
    };
    let game = Game::open(spec.as_bytes())?;
    let mut out = Out::new(out)?;
    let picked = rows.iter().filter(|r| keys.contains(r.key.as_str()));
    let total = keys.len();
    let mut done = 0;
    source::load_each(&game, picked, |row, shader| {
        out.add(&row.package, &shader, answers.get(&shader.key))?;
        done += 1;
        if done % 2000 == 0 {
            report::progress(done, total as u64, None);
        }
        Ok(())
    })?;
    report::line(&format!("{} jobs in {:.2?}", out.finish()?, start.elapsed()));
    Ok(())
}

fn capture_jobs(dir: &Path, out: &Path) -> Result<()> {
    let mut out = Out::new(out)?;
    let mut number = BTreeMap::new();
    for shader in p3r_pack::shaders::load_captures(dir)? {
        let package = format!("{}_other.bin", shader.stage.short());
        *number.entry(package.clone()).or_insert(0) += 1;
        let facts = facts::of_control(&shader)?;
        out.add(&package, &shader, facts.as_ref())?;
    }
    report::line(&format!("{} jobs", out.finish()?));
    Ok(())
}

/// Rewrites the three modules, which are independent: one thread each.
fn rewrite_all(spec: &str, plans: &Path, out: &Path) -> Result<()> {
    let start = Instant::now();
    // every plan is read and checked before any work starts
    let plans = rewrite::MODULES
        .iter()
        .map(|name| {
            let path = plans.join(format!("{name}.plan"));
            let data = std::fs::read(&path).map_err(|e| Error(format!("cannot read {}: {e}", path.display())))?;
            let plan = rewrite::parse(&data)?;
            if plan.name() != *name {
                return Err(Error(format!("{}: the plan is for {}", path.display(), plan.name())));
            }
            Ok(plan)
        })
        .collect::<Result<Vec<_>>>()?;
    let game = Game::open(spec.as_bytes())?;
    let done = std::sync::atomic::AtomicU64::new(0);
    let total = plans.len() as u64;
    report::progress(0, total, Some("code"));
    std::thread::scope(|scope| {
        let work: Vec<_> = plans
            .iter()
            .map(|plan| {
                let (game, done) = (&game, &done);
                scope.spawn(move || -> Result<()> {
                    report::checkpoint()?;
                    let module = game.module(plan.name())?;
                    let s = rewrite::rewrite(&module, plan, out)?;
                    report::line(&format!("{}: {} sites, {} gates, {} cuts, {} spin waits, patch {} bytes", s.module, s.sites, s.gates, s.cuts, s.spins, s.patch_len));
                    report::progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, total, Some("code"));
                    Ok(())
                })
            })
            .collect();
        work.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err("the rewriter stopped".into())))
    })?;
    report::line(&format!("rewritten in {:.2?}", start.elapsed()));
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["info", spec] => {
            report::line(info(&Game::open(spec.as_bytes())?).trim_end());
            Ok(())
        }
        ["compare", spec, out] => compare(spec, Path::new(out)),
        ["inputs", profile] => {
            println!("{}", p3r_pack::build::stamp::inputs(&Profile::load(Path::new(profile))?)?);
            Ok(())
        }
        ["rewrite", spec, plans, out] => rewrite_all(spec, Path::new(plans), Path::new(out)),
        ["jobs", game, profile, out] => jobs(game, Path::new(profile), Path::new(out), "all"),
        ["jobs", game, profile, out, which] => jobs(game, Path::new(profile), Path::new(out), which),
        ["capture-jobs", dir, out] => capture_jobs(Path::new(dir), Path::new(out)),
        _ => Err(USAGE.into()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("prepare" | "live" | "enemies" | "map")) {
        std::process::exit(p3r_pack::cli::run(&args, &p3r_pack::cli::full()));
    }
    if let Err(e) = run(&args) {
        report::red(&e.0);
        std::process::exit(if e.0 == "interrupted" { report::INTERRUPTED } else { 1 });
    }
}
