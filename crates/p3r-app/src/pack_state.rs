//! Whether a pack folder is ready to play a game file, and if not, why. Runs at every start.

use crate::game;
use crate::game_file;
use p3r_pack::build::library;
use p3r_pack::build::stamp::{self, LIB_FILE};
use p3r_pack::profile::Profile;
use p3r_pack::shaders::pairs::Pairs;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    NoPack,
    OldCode,
    Shaders,
    OtherBuild,
    /// Prepare cannot fix it.
    BadGame,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::NoPack => "no_pack",
            Why::OldCode => "old_code",
            Why::Shaders => "shaders",
            Why::OtherBuild => "other_build",
            Why::BadGame => "bad_game",
        }
    }
}

type Problem = (Why, String);

const NO_PACK: &str = "The game has not been prepared yet.";

/// The rows of `pack.tsv`, when it describes a whole pack of this game.
struct Pack {
    modules: Vec<String>,
    /// (module, build ID as hex)
    builds: Vec<(String, String)>,
}

fn read_pack(dir: &Path) -> Option<Pack> {
    let text = std::fs::read_to_string(dir.join("pack.tsv")).ok()?;
    let rows: Vec<(&str, &str)> = text.lines().filter_map(|l| l.split_once('\t')).collect();
    let one = |key: &str| rows.iter().find(|r| r.0 == key).map(|r| r.1.trim());
    let whole = one("format") == Some("1") && one("target") == Some("android") && ["name", "version", "romfs"].iter().all(|k| one(k).is_some());
    let modules: Vec<String> = one("modules")?.split_whitespace().map(String::from).collect();
    let present = modules.iter().all(|m| dir.join(format!("{m}.patched.bin")).is_file());
    if !whole || !present || modules.is_empty() || !one("title_id")?.eq_ignore_ascii_case(game::TITLE_ID) {
        return None;
    }
    let builds = rows
        .iter()
        .filter(|r| r.0 == "build")
        .filter_map(|r| r.1.trim().split_once('='))
        .map(|(m, id)| (m.to_string(), id.to_ascii_lowercase()))
        .collect();
    Some(Pack { modules, builds })
}

/// Whether every module of the app's plans was rewritten by this app's rewriter and plan.
fn current_code(dir: &Path, pack: &Pack, plans: &Path) -> bool {
    let Some(keys) = crate::tools::pack_keys(plans) else { return false };
    let keys: HashMap<&str, &str> = keys.lines().filter_map(|l| l.split_once('\t')).collect();
    keys.keys().all(|m| pack.modules.iter().any(|x| x == m))
        && pack.modules.iter().all(|m| {
            let made = std::fs::read_to_string(dir.join(format!("{m}.android.key"))).unwrap_or_default();
            keys.get(m.as_str()) == Some(&made.trim())
        })
}

/// The pack's build rows against the game file, then the game's build against the app's.
fn builds(pack: &Pack, name: &str, fd: i32) -> Result<(), Problem> {
    let bad = |r: game_file::Refused| (Why::BadGame, r.text());
    let file = game_file::open(name, fd).map_err(bad)?;
    for (module, want) in &pack.builds {
        let have = file.build_id(module).map(|id| id.iter().map(|b| format!("{b:02x}")).collect::<String>());
        if !have.is_ok_and(|h| h.starts_with(want.as_str())) {
            return Err((Why::OtherBuild, "The game was prepared from another version of this game file. Prepare it again.".into()));
        }
    }
    if game_file::main_build(&file).map_err(bad)? != game::BUILD_ID {
        return Err(bad(game_file::Refused::Version));
    }
    Ok(())
}

/// The keys a library of this app has: what a build takes, less what is known not to build.
fn expected(profile: &Profile) -> Result<BTreeSet<String>, String> {
    let pairs = Pairs::load(&profile.folder).map_err(|e| e.0)?;
    let rows = p3r_pack::pack::selected(profile, &pairs, false).map_err(|e| e.0)?;
    let excused = std::fs::read_to_string(profile.folder.join("vk_delta.tsv"))
        .map(|t| library::not_built(&t))
        .unwrap_or_default();
    Ok(rows.into_iter().map(|r| r.key).filter(|k| !excused.contains(k)).collect())
}

fn libraries(dir: &Path, main: &Path) -> BTreeSet<String> {
    let live = std::fs::read_dir(dir.join("shaders/live")).into_iter().flatten().flatten().map(|e| e.path());
    let all = std::iter::once(main.to_path_buf()).chain(live.filter(|p| p.extension().is_some_and(|e| e == "lib")));
    // a live library being written or broken gives nothing
    all.filter_map(|p| p3r_pack::live::lib_keys(&p).ok()).flat_map(|l| l.keys).collect()
}

/// `coverage.tsv`: a library made again for the same set and still short of it is taken as it is, else a
/// shader that cannot be made would ask for Prepare at every start.
fn taken(lib: &Path, want: &BTreeSet<String>, missing: usize) -> bool {
    let mut h = p3r_pack::sha256::Sha256::new();
    want.iter().for_each(|k| h.update(format!("{k}\n").as_bytes()));
    let set: String = h.finish()[..8].iter().map(|b| format!("{b:02x}")).collect();
    let Ok(meta) = lib.metadata() else { return false };
    let time = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
    let library = format!("{}:{time}", meta.len());
    let mark: PathBuf = lib.with_file_name("coverage.tsv");
    let old = std::fs::read_to_string(&mark).unwrap_or_default();
    let old: HashMap<&str, &str> = old.lines().filter_map(|l| l.split_once('\t')).collect();
    let same_set = old.get("set") == Some(&set.as_str());
    let same_library = old.get("library") == Some(&library.as_str());
    let state = match (same_set, old.get("state").copied()) {
        (true, Some("taken")) if same_library => return true,
        (true, Some("asked")) if !same_library => "taken",
        (true, Some("asked")) => return false,
        _ => "asked",
    };
    let text = format!("# which library was checked against which shader list\nset\t{set}\nlibrary\t{library}\nstate\t{state}\nmissing\t{missing}\n");
    // a read-only pack is asked about again
    let _ = std::fs::write(&mark, text);
    state == "taken"
}

fn shaders(dir: &Path, profile: &Profile) -> Result<(), Problem> {
    let again = |text: &str| (Why::Shaders, format!("{text} Prepare makes them again."));
    let folder = dir.join("shaders").join(stamp::lib_dir_name());
    let main = folder.join(LIB_FILE);
    if !main.is_file() {
        return Err(again("The game's shaders are missing."));
    }
    let inputs = stamp::inputs(profile).map_err(|e| (Why::BadGame, damaged(&e.0)))?;
    if !stamp::current(&folder, &inputs) {
        return Err(again("The game's shaders are from another app version."));
    }
    let want = expected(profile).map_err(|e| (Why::BadGame, damaged(&e)))?;
    let have = libraries(dir, &main);
    let missing = want.difference(&have).count();
    if missing > 0 && !taken(&main, &want, missing) {
        return Err(again(&format!("The game's shaders lack {missing} this app version needs.")));
    }
    Ok(())
}

fn damaged(why: &str) -> String {
    log!("pack check: {why}");
    "The app's files are damaged. Install the app again.".into()
}

/// None when the pack is ready.
pub fn state(dir: &Path, name: &str, fd: i32, plans: &Path, profile: &Path) -> Option<(Why, String)> {
    let check = || -> Result<(), Problem> {
        let pack = read_pack(dir).ok_or((Why::NoPack, NO_PACK.into()))?;
        if !current_code(dir, &pack, plans) {
            return Err((Why::OldCode, "The game has to be prepared again for this app version.".into()));
        }
        builds(&pack, name, fd)?;
        let profile = Profile::load(profile).map_err(|e| (Why::BadGame, damaged(&e.to_string())))?;
        shaders(dir, &profile)
    };
    check().err()
}

/// `ready`, or the word and the reason.
pub fn encode(state: Option<(Why, String)>) -> String {
    match state {
        None => "ready".into(),
        Some((why, reason)) => crate::wire::record(&[why.word(), &reason]),
    }
}
