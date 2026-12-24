//! The steps of "Prepare" and the pack they make: the modules rewritten (`code`), the shader library in the
//! app's cache (`shaders`), and both put together with `pack.tsv`, which the launcher reads (`pack`).

use crate::build::library::{self, Source, Summary, Tools};
use crate::build::pool;
use crate::build::stamp::{self, LIB_FILE, STAMP_FILE, VK_CHAIN};
use crate::input::dump::Game;
use crate::input::nso::Module;
use crate::input::{Error, Result};
use crate::profile::Profile;
use crate::report;
use crate::sha256;
use crate::shaders::facts::{self, Facts};
use crate::shaders::pairs::{self, Pairs};
use crate::shaders::source::{self, Row};
use crate::shaders::{Shader, Stage};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The version of the rewriter's behaviour, a part of each module's key: raise it when the rewriter makes
/// other bytes from the same plan.
pub const REWRITER_VERSION: u32 = 1;
const PACK_FORMAT: u32 = 1;

/// Rewrites one module by its plan into a folder: `(name, module, plan file, folder)`.
pub type Rewrite<'a> = &'a dyn Fn(&str, &Module, &Path, &Path) -> Result<()>;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".partial");
    let fail = |e: std::io::Error| Error(format!("cannot write {}: {e}", path.display()));
    std::fs::write(&tmp, text).map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)
}

/// What marks a module's rewritten files as this rewriter's: in place of the hash of the Python files.
pub fn module_key(name: &str, plan: &[u8]) -> String {
    let mut h = sha256::Sha256::new();
    h.update(format!("p3r-pack rewrite {REWRITER_VERSION}\0{name}\0").as_bytes());
    h.update(plan);
    hex(&h.finish())
}

fn modules(profile: &Profile) -> Result<Vec<String>> {
    let names: Vec<String> = profile.get("modules").map(|m| m.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
    if names.is_empty() { Err("the profile names no modules".into()) } else { Ok(names) }
}

fn build_id(m: &Module) -> String {
    hex(&m.build_id[..16])
}

/// Every module whose build no `build` row of the profile names is said.
fn check_builds(profile: &Profile, name: &str, id: &str) {
    let prefix = format!("{name}=");
    let known: BTreeSet<&str> = profile.values("build").flatten().filter_map(|c| c.strip_prefix(&prefix)).collect();
    if !known.is_empty() && !known.contains(id) {
        report::red(&format!("{name} build {id} is none of the profile's builds: build-gated cuts do not apply"));
    }
}

/// Rewrites the modules into the pack. A module whose key matches is kept. Each is rewritten into a folder
/// of its own and moved in when complete, its key last: a module without its key is unfinished.
pub fn code(game: &Game, profile: &Profile, out: &Path, plans: &Path, rewrite: Rewrite) -> Result<()> {
    std::fs::create_dir_all(out).map_err(|e| Error(format!("cannot make {}: {e}", out.display())))?;
    let names = modules(profile)?;
    for (i, name) in names.iter().enumerate() {
        report::checkpoint()?;
        report::progress(i as u64, names.len() as u64, Some("code"));
        let plan_file = plans.join(format!("{name}.plan"));
        let plan = std::fs::read(&plan_file).map_err(|e| Error(format!("cannot read {}: {e}", plan_file.display())))?;
        let key = module_key(name, &plan);
        let key_file = out.join(format!("{name}.android.key"));
        if out.join(format!("{name}.patched.bin")).is_file() && std::fs::read_to_string(&key_file).is_ok_and(|k| k.trim() == key) {
            report::line(&format!("{name}: up to date"));
            continue;
        }
        report::stage(&format!("converting the game's code: {name}"));
        let module = game.module(name)?;
        check_builds(profile, name, &build_id(&module));
        let staging = out.join(format!(".rewrite-{name}"));
        let fail = |e: std::io::Error| Error(format!("cannot write the pack's {name}: {e}"));
        if staging.exists() {
            std::fs::remove_dir_all(&staging).map_err(fail)?;
        }
        std::fs::create_dir(&staging).map_err(fail)?;
        match std::fs::remove_file(&key_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fail(e)),
            _ => {}
        }
        rewrite(name, &module, &plan_file, &staging)?;
        if !staging.join(format!("{name}.patched.bin")).is_file() {
            return Err(Error(format!("the rewriter made no {name}.patched.bin")));
        }
        for entry in std::fs::read_dir(&staging).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            std::fs::rename(entry.path(), out.join(entry.file_name())).map_err(fail)?;
        }
        std::fs::remove_dir(&staging).map_err(fail)?;
        write_atomic(&key_file, &format!("{key}\n"))?;
    }
    report::progress(names.len() as u64, names.len() as u64, Some("code"));
    Ok(())
}

/// The game's shaders at the places of the profile's map.
struct GameSource<'a> {
    game: &'a Game,
    rows: Vec<Row>,
    facts: HashMap<String, Facts>,
}

impl Source for GameSource<'_> {
    fn items(&self) -> Vec<(String, Stage)> {
        self.rows.iter().map(|r| (r.key.clone(), r.stage)).collect()
    }

    fn read(&self, keys: &BTreeSet<&str>, sink: &mut dyn FnMut(&str, Result<Shader>) -> Result<()>) -> Result<()> {
        let rows = self.rows.iter().filter(|r| keys.contains(r.key.as_str()));
        source::load_each_row(self.game, rows, |row, shader| sink(&row.key, shader))
    }

    fn facts(&self, shader: &Shader) -> Result<Option<Facts>> {
        Ok(self.facts.get(&shader.key).copied())
    }
}

/// The map's rows a build takes: the selected set and its pixel shaders, or with `all` (or no
/// `shader_seen.tsv`) every row.
pub fn selected(profile: &Profile, pairs: &Pairs, all: bool) -> Result<Vec<Row>> {
    let rows = source::load_map(&profile.folder)?;
    let file = profile.folder.join("shader_seen.tsv");
    let seen = match std::fs::read_to_string(&file) {
        Ok(s) if !all => s,
        Ok(_) => return Ok(rows),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(rows),
        Err(e) => return Err(Error(format!("cannot read {}: {e}", file.display()))),
    };
    let map: BTreeSet<&str> = rows.iter().map(|r| r.key.as_str()).collect();
    let want: BTreeSet<&str> = pairs::selection(&seen, &map).into_iter().collect();
    if want.is_empty() {
        return Err("the profile's shader_seen.tsv names none of the shaders of its shader_map.tsv".into());
    }
    let keys: BTreeSet<String> = pairs.build_keys(&want, &map).into_iter().map(str::to_string).collect();
    Ok(rows.into_iter().filter(|r| keys.contains(&r.key)).collect())
}

pub struct ShaderOptions {
    /// Every shader of the map, not the selected set.
    pub all: bool,
    /// "Try anyway": a library without the shaders that are missing or do not build.
    pub try_anyway: bool,
    pub results: Option<PathBuf>,
    pub workers: usize,
    pub xlate: usize,
}

/// The profile's pixel shaders blended with output 1 as the second source.
fn dual_want(profile: &Profile) -> BTreeSet<String> {
    let text = std::fs::read_to_string(profile.folder.join("dual_want.tsv")).unwrap_or_default();
    crate::profile::rows(&text).filter_map(|c| c[0].split_whitespace().next()).map(str::to_string).collect()
}

/// Builds the library of this version into `<cache>/v-<V>/`.
pub fn shaders(game: &Game, profile: &Profile, cache: &Path, tools: &Tools, o: &ShaderOptions) -> Result<Summary> {
    let pairs = Pairs::load(&profile.folder)?;
    report::stage("reading the game's shaders");
    let source = GameSource { game, rows: selected(profile, &pairs, o.all)?, facts: facts::load(&profile.folder)? };
    let out = cache.join(stamp::lib_dir_name());
    let excused = std::fs::read_to_string(profile.folder.join("vk_delta.tsv")).map(|t| library::not_built(&t)).unwrap_or_default();
    let options = library::Options {
        results: o.results.clone().unwrap_or_else(|| out.join("results")),
        inputs: stamp::inputs(profile)?,
        require_all: !o.try_anyway,
        excused,
        dual_want: dual_want(profile),
        workers: o.workers,
        xlate: o.xlate,
        package: "of the game file".into(),
        out,
    };
    library::build(&source, &pairs, tools, &options)
}

pub fn plan_for(kills: u32) -> pool::Plan {
    pool::here(kills)
}

/// Copies under a temporary name, then renames, keeping the source's time; nothing when the two have the
/// same size and time.
fn copy(from: &Path, to: &Path, what: &str) -> Result<()> {
    let fail = |e: std::io::Error| Error(format!("cannot copy {} into the pack: {e}", from.display()));
    let meta = std::fs::metadata(from).map_err(fail)?;
    let time = meta.modified().map_err(fail)?;
    if std::fs::metadata(to).is_ok_and(|m| m.len() == meta.len() && m.modified().is_ok_and(|t| t == time)) {
        return Ok(());
    }
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(".partial");
    let mut src = std::fs::File::open(from).map_err(fail)?;
    let mut dst = std::fs::File::create(&tmp).map_err(fail)?;
    let mut block = vec![0; 1 << 20];
    let (mut done, mut said) = (0u64, Instant::now());
    loop {
        let n = src.read(&mut block).map_err(fail)?;
        if n == 0 {
            break;
        }
        dst.write_all(&block[..n]).map_err(fail)?;
        done += n as u64;
        if said.elapsed() > Duration::from_millis(500) {
            said = Instant::now();
            report::checkpoint()?;
            report::stage(&format!("{what}: {} of {} MB", done >> 20, meta.len() >> 20));
        }
    }
    // a card that cannot set a file's time only copies again next time
    let _ = dst.set_modified(time);
    dst.sync_all().map_err(fail)?;
    std::fs::rename(&tmp, to).map_err(fail)
}

/// What `pack.tsv` says.
pub struct Facts2Pack<'a> {
    pub title_id: u64,
    pub name: &'a str,
    pub version: u32,
    /// (module, build ID, key)
    pub modules: &'a [(String, String, String)],
    /// The game file's name, with its extension.
    pub file: &'a str,
    pub selector: &'a str,
    /// (add-on title ID, index)
    pub addons: &'a [(u64, i64)],
    pub packer: &'a str,
    pub made_by: Option<&'a str>,
}

/// The rows the launcher reads (`Pack`), with paths relative to the folder of the game file.
pub fn pack_tsv(p: &Facts2Pack) -> String {
    let mut rows: Vec<(&str, String)> = vec![
        ("format", PACK_FORMAT.to_string()),
        ("title_id", format!("{:016X}", p.title_id)),
        ("name", p.name.to_string()),
        ("version", p.version.to_string()),
        ("target", "android".to_string()),
        ("modules", p.modules.iter().map(|m| m.0.as_str()).collect::<Vec<_>>().join(" ")),
    ];
    rows.extend(p.modules.iter().map(|m| ("build", format!("{}={}", m.0, m.1))));
    rows.push(("romfs", format!("{}:{}/romfs", p.file, p.selector)));
    rows.extend(p.addons.iter().map(|&(id, index)| ("aoc", format!("{index}\t{}:addon/{id:016x}/romfs", p.file))));
    rows.push(("shaders", format!("shaders/{}/{LIB_FILE}", stamp::lib_dir_name())));
    rows.push(("packer", p.packer.to_string()));
    rows.extend(p.made_by.map(|m| ("made_by", m.to_string())));
    rows.extend(p.modules.iter().map(|m| ("rewrite_key", format!("{}\t{}", m.0, m.2))));
    rows.push(("chain", VK_CHAIN.to_string()));
    rows.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect()
}

pub struct PackOptions<'a> {
    pub packer: &'a str,
    pub made_by: Option<&'a str>,
}

/// Puts the pack together: `game.tsv`, the library from the cache, and `pack.tsv` last. The modules must be
/// there with their keys. `file` is the game file's path as the app knows it.
pub fn assemble(game: &Game, profile: &Profile, out: &Path, cache: &Path, file: &Path, o: &PackOptions) -> Result<()> {
    report::stage("checking the converted code");
    let names = modules(profile)?;
    let gaps: Vec<&str> = names.iter().filter(|m| !out.join(format!("{m}.patched.bin")).is_file() || !out.join(format!("{m}.android.key")).is_file()).map(String::as_str).collect();
    if !gaps.is_empty() {
        return Err(Error(format!("the rewrite step has not finished for {} in {}: run the rewrite step again", gaps.join(", "), out.display())));
    }
    let lib = cache.join(stamp::lib_dir_name());
    let inputs = stamp::inputs(profile)?;
    if !stamp::current(&lib, &inputs) {
        return Err(Error(format!("no current shader library in {}: run the shaders step", lib.display())));
    }
    let mut built = Vec::new();
    for name in &names {
        let key = std::fs::read_to_string(out.join(format!("{name}.android.key")))?;
        let id = build_id(&game.module(name)?);
        check_builds(profile, name, &id);
        built.push((name.clone(), id, key.trim().to_string()));
    }
    copy(&profile.folder.join("game.tsv"), &out.join("game.tsv"), "copying the profile")?;
    let dest = out.join("shaders").join(stamp::lib_dir_name());
    std::fs::create_dir_all(&dest).map_err(|e| Error(format!("cannot make {}: {e}", dest.display())))?;
    for f in [LIB_FILE, STAMP_FILE] {
        copy(&lib.join(f), &dest.join(f), "copying the shaders into the build")?;
    }
    report::stage("listing the build's files");
    let name = profile.get("name").unwrap_or_default();
    let file = file.file_name().and_then(|f| f.to_str()).ok_or_else(|| Error("the game file has no usable name".into()))?;
    let text = pack_tsv(&Facts2Pack {
        title_id: game.title_id,
        name: &name,
        version: game.version,
        modules: &built,
        file,
        selector: &game.romfs_selector(),
        addons: &game.addons(),
        packer: o.packer,
        made_by: o.made_by,
    });
    write_atomic(&out.join("pack.tsv"), &text)?;
    report::line(&format!("done: {}", out.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_rows_in_the_originals_order() {
        let modules = [("main".to_string(), "aa".to_string(), "k1".to_string()), ("sdk".to_string(), "bb".to_string(), "k2".to_string())];
        let text = pack_tsv(&Facts2Pack {
            title_id: 0x0400_0000_0000_0000,
            name: "Game",
            version: 262144,
            modules: &modules,
            file: "g.nup",
            selector: "update/262144",
            addons: &[(0x0400_0000_0000_1001, 1)],
            packer: "abc",
            made_by: Some("app 1"),
        });
        assert_eq!(
            text,
            "format\t1\ntitle_id\t0400000000000000\nname\tGame\nversion\t262144\ntarget\tandroid\nmodules\tmain sdk\nbuild\tmain=aa\nbuild\tsdk=bb\n\
             romfs\tg.nup:update/262144/romfs\naoc\t1\tg.nup:addon/0400000000001001/romfs\nshaders\tshaders/v-b0bfb3a2e3ba/dmsh_vk.lib\n\
             packer\tabc\nmade_by\tapp 1\nrewrite_key\tmain\tk1\nrewrite_key\tsdk\tk2\nchain\tb0bfb3a2e3ba\n"
        );
    }

    #[test]
    fn a_module_key_follows_the_name_and_the_plan() {
        assert_eq!(module_key("main", b"x").len(), 64);
        assert_ne!(module_key("main", b"x"), module_key("sdk", b"x"));
        assert_ne!(module_key("main", b"x"), module_key("main", b"y"));
    }
}
