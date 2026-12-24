//! The shaders a game met while it runs: built from what it saved of them into a library of their own in the
//! pack's `shaders/live/`, which the running game takes by itself.

use crate::build::library::{self, Source, Tools};
use crate::build::stamp::{self, ABI, LIB_FILE, VK_CHAIN};
use crate::input::{Error, Result};
use crate::profile::Profile;
use crate::report;
use crate::shaders::facts::{self, Facts};
use crate::shaders::pairs::Pairs;
use crate::shaders::{Shader, Stage, load_captures};
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Live libraries at which the next build folds them into one.
pub const FOLD_AT: usize = 24;
const ENTRY: u64 = 64;

/// A library's version, ABI and keys.
pub struct LibKeys {
    pub version: String,
    pub abi: String,
    pub keys: BTreeSet<String>,
}

pub fn lib_keys(path: &Path) -> Result<LibKeys> {
    let bad = |why: &str| Error(format!("{}: {why}", path.display()));
    let [_, version, _, _, abi] = stamp::header(path).ok_or_else(|| bad("not a shader library"))?;
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let mut head = [0u8; 80];
    f.read_exact(&mut head)?;
    let word = |at: usize| u64::from(u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]));
    let (count, at) = (word(72), word(76));
    if count > size / ENTRY || at + count * ENTRY > size {
        return Err(bad("its entry table is out of the file"));
    }
    f.seek(SeekFrom::Start(at))?;
    let mut table = vec![0; (count * ENTRY) as usize];
    f.read_exact(&mut table)?;
    let keys = table.chunks_exact(ENTRY as usize).filter_map(|e| e.first_chunk().map(|k| format!("{:016x}", u64::from_le_bytes(*k)))).collect();
    Ok(LibKeys { version, abi, keys })
}

/// The pack's main library the game reads: this version's, else the newest.
fn game_library(pack: &Path) -> Option<PathBuf> {
    let shaders = pack.join("shaders");
    let own = shaders.join(stamp::lib_dir_name()).join(LIB_FILE);
    if own.is_file() {
        return Some(own);
    }
    std::fs::read_dir(shaders)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("v-"))
        .map(|e| e.path().join(LIB_FILE))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .max()
        .map(|p| p.1)
}

struct Captured(Vec<Shader>);

impl Source for Captured {
    fn items(&self) -> Vec<(String, Stage)> {
        self.0.iter().map(|s| (s.key.clone(), s.stage)).collect()
    }

    fn read(&self, keys: &BTreeSet<&str>, sink: &mut dyn FnMut(&str, Result<Shader>) -> Result<()>) -> Result<()> {
        self.0.iter().filter(|s| keys.contains(s.key.as_str())).try_for_each(|s| sink(&s.key, Ok(s.clone())))
    }

    fn facts(&self, shader: &Shader) -> Result<Option<Facts>> {
        facts::of_control(shader)
    }
}

/// "YYYYMMDD-HHMMSS" of a Unix time, UTC.
fn timestamp(unix: u64) -> String {
    let (days, secs) = (unix / 86400, unix % 86400);
    // days since 1970-01-01 to a date (Howard Hinnant's civil_from_days)
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// Captured `.ctl` files that name a key.
fn caught(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_str().is_some_and(|n| n.len() == 20 && n.ends_with(".ctl"))).count())
}

/// Builds the captured shaders that no library the game takes holds. The last line printed says what
/// happened; the app shows it.
pub fn run(pack: &Path, captures: &Path, work: &Path, profile: &Profile, tools: &Tools, fold_at: usize, workers: usize) -> Result<()> {
    let mut lives: Vec<PathBuf> =
        std::fs::read_dir(pack.join("shaders/live")).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "lib")).collect()).unwrap_or_default();
    lives.sort();
    let (mut have, mut own, mut live_keys) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for lib in game_library(pack).into_iter().chain(lives.iter().cloned()) {
        let is_live = lives.contains(&lib);
        match lib_keys(&lib) {
            Ok(k) => {
                if is_live {
                    // one the game does not take goes in a fold too when the new library holds its keys
                    live_keys.push((lib.clone(), k.keys.clone()));
                    if k.version != VK_CHAIN && k.abi != ABI {
                        report::line(&format!("live shaders: {} is not for this version: its keys are built again", lib.display()));
                        continue;
                    }
                } else {
                    own.extend(k.keys.iter().cloned());
                }
                have.extend(k.keys);
            }
            Err(e) => report::line(&format!("live shaders: {e}: its keys are built again")),
        }
    }
    let shaders = load_captures(captures)?;
    let fold = lives.len() >= fold_at;
    let held = if fold { &own } else { &have };
    let new: Vec<Shader> = shaders.into_iter().filter(|s| !held.contains(&s.key)).collect();
    if new.is_empty() {
        report::line("live shaders: none new");
        return Ok(());
    }
    let count = new.len();
    if fold {
        report::line(&format!("live shaders: folding {} live libraries: {count} captured keys the game's library lacks into one", lives.len()));
    } else {
        report::line(&format!("live shaders: {count} new of {} captured ({} in the pack's libraries)", caught(captures), have.len()));
    }
    let out = work.join("out");
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    let options = library::Options {
        results: out.join("results"),
        inputs: stamp::inputs(profile)?,
        require_all: false,
        excused: BTreeSet::new(),
        dual_want: BTreeSet::new(),
        workers,
        xlate: 1,
        package: "of the captures".into(),
        out: out.join(stamp::lib_dir_name()),
    };
    let summary = library::build(&Captured(new), &Pairs::default(), tools, &options)?;
    let live = pack.join("shaders/live");
    std::fs::create_dir_all(&live)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let name = format!("lib-{}.lib", timestamp(now));
    let (tmp, last) = (live.join(format!(".{name}.tmp")), live.join(&name));
    std::fs::copy(options.out.join(LIB_FILE), &tmp)?;
    std::fs::rename(&tmp, &last)?;
    report::line(&format!("live shaders: {} built → {}", summary.ok, last.display()));
    if fold {
        // the new library is in place first: a live library goes only when it holds nothing the new one lacks
        let made = lib_keys(&last)?.keys;
        let mut gone = 0;
        for (lib, keys) in &live_keys {
            if *lib != last && keys.is_subset(&made) {
                match std::fs::remove_file(lib) {
                    Ok(()) => gone += 1,
                    Err(e) => report::line(&format!("live shaders: {} not removed ({e})", lib.display())),
                }
            }
        }
        report::line(&format!("live shaders: folded, {gone} of {} live libraries removed", live_keys.len()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_as_the_names_have_them() {
        assert_eq!(timestamp(0), "19700101-000000");
        assert_eq!(timestamp(951_827_696), "20000229-123456");
        assert_eq!(timestamp(1_798_761_599), "20261231-235959");
    }
}
