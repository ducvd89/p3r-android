//! A folder of the player's that holds the same saves as the app. The game always saves in the app; what it saved is then put into the
//! folder, and at a start what changed in the folder is taken over. The folder is reached through Android's folder picker alone, so
//! there are no paths: `Tree` is what can be done with it. Both sides changed: the player says which one counts, and the other is
//! kept as a backup.

use super::location::Places;
use super::manifest::{self, Entry};
use super::{DEVICE, DEVICE_SUFFIX, MAIN, Result, archive, backup, device, fsx, journal, lock, parts, pc, restore};
use crate::wire;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Which folder, and what was in it when the two sides were last the same.
const STATE: &str = "save-folder";
/// A file on its way into the folder. Names that begin with a dot are no saves.
const NEW: &str = ".p3r-new";
const FROM_FOLDER: &str = "-from-folder";
const WORK: &str = "save-folder-work";
const QUIET: Duration = Duration::from_millis(400);

pub struct Item {
    pub name: String,
    /// Size and time of a file; None for a folder.
    pub file: Option<(u64, i64)>,
}

/// The picked folder. Paths are names joined by `/`.
pub trait Tree {
    /// None: there is no such folder.
    fn list(&mut self, dir: &str) -> Result<Option<Vec<Item>>>;
    fn read(&mut self, path: &str) -> Result<Vec<u8>>;
    /// Into an existing folder; over a file of that name.
    fn write(&mut self, path: &str, data: &[u8]) -> Result<()>;
    fn make_dir(&mut self, path: &str) -> Result<()>;
    fn remove(&mut self, path: &str) -> Result<()>;
    fn rename(&mut self, path: &str, name: &str) -> Result<()>;
}

/// SHA-256 and size of each file, by its path: `main/…`, `device/…`. Empty folders do not count.
type Files = BTreeMap<String, (String, u64)>;

#[derive(Default)]
struct State {
    uri: String,
    /// The folder's name, for the player.
    label: String,
    /// In the folder when it was last the same as the app; None before the first time.
    agreed: Option<Files>,
    /// The times of those files there: with the size they say whether a file has to be read again.
    times: BTreeMap<String, i64>,
    /// What was being put there: a stop leaves some files of this and some of `agreed`.
    pushing: Option<Files>,
}

impl State {
    fn read(app_root: &Path) -> Option<State> {
        let mut s = State::default();
        for r in fsx::read_text(&app_root.join(STATE)).ok()?.lines().map(wire::fields) {
            match &r.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["folder", uri, label] => (s.uri, s.label) = (uri.to_string(), label.to_string()),
                ["agreed"] => s.agreed = Some(Files::new()),
                ["pushing"] => s.pushing = Some(Files::new()),
                ["a", path, sha, size, time] => {
                    s.agreed.get_or_insert_default().insert(path.to_string(), (sha.to_string(), size.parse().ok()?));
                    s.times.insert(path.to_string(), time.parse().ok()?);
                }
                ["p", path, sha, size] => {
                    s.pushing.get_or_insert_default().insert(path.to_string(), (sha.to_string(), size.parse().ok()?));
                }
                _ => {}
            }
        }
        (!s.uri.is_empty()).then_some(s)
    }

    fn write(&self, app_root: &Path) -> Result<()> {
        let mut lines = vec![wire::record(&["folder", &self.uri, &self.label])];
        if let Some(files) = &self.agreed {
            lines.push("agreed".into());
            let time = |p| self.times.get(p).copied().unwrap_or(-1).to_string();
            lines.extend(files.iter().map(|(p, (sha, size))| wire::record(&["a", p, sha, &size.to_string(), &time(p)])));
        }
        if let Some(files) = &self.pushing {
            lines.push("pushing".into());
            lines.extend(files.iter().map(|(p, (sha, size))| wire::record(&["p", p, sha, &size.to_string()])));
        }
        fsx::write_whole(&app_root.join(STATE), ".tmp", lines.join("\n").as_bytes())
    }

    fn same_now(&mut self, there: There) {
        (self.agreed, self.times, self.pushing) = (Some(there.files), there.times, None);
    }

    /// Whether the folder holds only what this app put there, a stopped push included.
    fn untouched(&self, there: &Files) -> bool {
        let Some(agreed) = &self.agreed else { return false };
        let Some(pushing) = &self.pushing else { return there == agreed };
        there.iter().all(|(p, f)| agreed.get(p) == Some(f) || pushing.get(p) == Some(f))
            && agreed.iter().all(|(p, f)| there.contains_key(p) || pushing.get(p) != Some(f))
    }
}

/// The folder's address and name, when the player chose one.
pub fn chosen(app_root: &Path) -> Option<(String, String)> {
    State::read(app_root).map(|s| (s.uri, s.label))
}

/// The folder keeps what is in it.
pub fn forget(app_root: &Path) {
    let _ = std::fs::remove_file(app_root.join(STATE));
}

/// Where a file of the manifest lies in the picked folder.
fn place(id: &str, path: &str) -> String {
    let (part, rest) = path.split_once('/').unwrap_or((path, ""));
    let top = if part == DEVICE { format!("{id}{DEVICE_SUFFIX}") } else { id.to_string() };
    if rest.is_empty() { top } else { format!("{top}/{rest}") }
}

fn here(save: &Path) -> Result<Files> {
    if !fsx::exists(save) {
        return Ok(Files::new());
    }
    let all = manifest::scan_parts(&parts(save))?.entries;
    Ok(all.into_iter().filter_map(|(p, e)| if let Entry::File { sha, size } = e { Some((p, (sha, size))) } else { None }).collect())
}

#[derive(Default)]
struct There {
    files: Files,
    times: BTreeMap<String, i64>,
}

fn there(tree: &mut dyn Tree, id: &str, state: &State) -> Result<There> {
    // a folder that cannot be reached is not an empty one
    tree.list("")?.ok_or("the folder is gone")?;
    let mut out = There::default();
    for part in [MAIN, DEVICE] {
        there_in(tree, id, part, state, &mut out)?;
    }
    Ok(out)
}

fn there_in(tree: &mut dyn Tree, id: &str, dir: &str, state: &State, out: &mut There) -> Result<()> {
    for item in tree.list(&place(id, dir))?.unwrap_or_default() {
        if item.name.starts_with('.') {
            continue;
        }
        archive::safe_name(&item.name)?;
        let path = format!("{dir}/{}", item.name);
        let Some((size, time)) = item.file else {
            there_in(tree, id, &path, state, out)?;
            continue;
        };
        let known = state.agreed.as_ref().and_then(|a| a.get(&path)).filter(|f| f.1 == size && time > 0 && state.times.get(&path) == Some(&time));
        let file = match known {
            Some(f) => f.clone(),
            None => hash(&tree.read(&place(id, &path))?)?,
        };
        out.files.insert(path.clone(), file);
        out.times.insert(path, time);
    }
    Ok(())
}

fn hash(mut data: &[u8]) -> Result<(String, u64)> {
    manifest::hash(&mut data).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Next {
    Same,
    Push,
    Pull,
    Ask,
}

fn next(state: &State, here: &Files, there: &Files) -> Next {
    if here == there {
        Next::Same
    } else if there.is_empty() || state.untouched(there) {
        Next::Push
    } else if here.is_empty() || state.pushing.is_none() && state.agreed.as_ref() == Some(here) {
        Next::Pull
    } else {
        Next::Ask
    }
}

// ---- choosing a folder, while the game runs

/// Whether there are saves in the picked folder.
pub fn look(tree: &mut dyn Tree, id: &str) -> Result<bool> {
    Ok(!there(tree, id, &State::default())?.files.is_empty())
}

/// Makes it the save folder. `mine`: the app's saves go there with the next push, and what is there is backed up; else its saves are
/// taken at the next start.
pub fn choose(places: &Places, save: &Path, tree: &mut dyn Tree, (uri, label): (&str, &str), mine: bool, stamp: &str) -> Result<()> {
    let mut state = State {
        uri: uri.into(),
        label: label.into(),
        ..State::default()
    };
    if mine {
        let now = there(tree, &places.id, &state)?;
        keep(places, tree, &now, stamp)?;
        state.same_now(now);
    } else {
        state.agreed = Some(here(save)?);
    }
    state.write(&places.app_root)
}

// ---- at a start, before the game's lock

#[derive(PartialEq, Debug)]
pub enum Start {
    /// Nothing to say: no folder, no change, or changes that the next push brings there.
    Go,
    /// The folder's saves are the app's now.
    Taken,
    /// Both changed: when each was last saved, in milliseconds since 1970.
    Ask { here: i64, there: i64 },
}

pub fn start(places: &Places, tree: &mut dyn Tree, stamp: &str) -> Result<Start> {
    let Some(mut state) = State::read(&places.app_root) else { return Ok(Start::Go) };
    // of a start that was stopped
    fsx::delete_tree(&places.app_root.join(WORK));
    let save = places.current();
    recover(&save)?;
    let (mine, theirs) = (here(&save)?, there(tree, &places.id, &state)?);
    match next(&state, &mine, &theirs.files) {
        Next::Same => {
            state.same_now(theirs);
            state.write(&places.app_root)?;
            Ok(Start::Go)
        }
        Next::Push => Ok(Start::Go),
        // the slot an import goes into was chosen by what the app's saves held
        Next::Pull if !mine.is_empty() && import_waits(places) => Ok(ask(&save, &mine, &theirs)),
        Next::Pull => take(places, &save, tree, state, theirs, stamp),
        Next::Ask => Ok(ask(&save, &mine, &theirs)),
    }
}

fn import_waits(places: &Places) -> bool {
    archive::import_waits(&places.app_root) || !pc::waiting(&places.app_root).is_empty()
}

fn ask(save: &Path, mine: &Files, theirs: &There) -> Start {
    let time = |p: &String| in_save(save, p).metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64);
    Start::Ask {
        here: mine.keys().filter_map(time).max().unwrap_or(0),
        there: theirs.times.values().copied().max().unwrap_or(0),
    }
}

/// The player's answer. `mine`: the app's saves count, and the next push brings them there.
pub fn answer(places: &Places, tree: &mut dyn Tree, mine: bool, stamp: &str) -> Result<()> {
    let mut state = State::read(&places.app_root).ok_or("there is no save folder")?;
    let theirs = there(tree, &places.id, &state)?;
    if mine {
        keep(places, tree, &theirs, stamp)?;
        state.same_now(theirs);
        state.write(&places.app_root)
    } else {
        take(places, &places.current(), tree, state, theirs, stamp).map(drop)
    }
}

fn recover(save: &Path) -> Result<()> {
    if fsx::exists(save) { journal::recover(&lock::lock(save)?).map(drop) } else { Ok(()) }
}

fn take(places: &Places, save: &Path, tree: &mut dyn Tree, mut state: State, theirs: There, stamp: &str) -> Result<Start> {
    if theirs.files.is_empty() {
        return Err("there are no saves in the folder".into());
    }
    with_copy(places, tree, &theirs, |copy| restore::restore(copy, save, &places.backups(), stamp).map(drop))?;
    state.same_now(theirs);
    state.write(&places.app_root)?;
    Ok(Start::Taken)
}

/// A backup of what is in the folder, before the app's saves replace it.
fn keep(places: &Places, tree: &mut dyn Tree, theirs: &There, stamp: &str) -> Result<()> {
    if theirs.files.is_empty() {
        return Ok(());
    }
    with_copy(places, tree, theirs, |copy| backup::backup(&lock::lock(copy)?, &places.backups(), &format!("{stamp}{FROM_FOLDER}")).map(drop))
}

/// The folder's saves in the app's storage for the time of `run`, checked.
fn with_copy(places: &Places, tree: &mut dyn Tree, theirs: &There, run: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let work = places.app_root.join(WORK);
    fsx::delete_tree(&work);
    let copy = work.join(&places.id);
    let done = (|| {
        fsx::make_dirs(&copy)?;
        if fsx::exists(&device(&places.current())) {
            // a restore wants one for the one it replaces; it may be empty
            fsx::make_dirs(&device(&copy))?;
        }
        for (path, file) in &theirs.files {
            let data = tree.read(&place(&places.id, path))?;
            if hash(&data)? != *file {
                return Err("the folder changed while it was read".to_string());
            }
            let to = in_save(&copy, path);
            to.parent().map_or(Ok(()), fsx::make_dirs)?;
            fsx::write_synced(&to, &data)?;
        }
        run(&copy)
    })();
    fsx::delete_tree(&work);
    done
}

fn in_save(save: &Path, path: &str) -> PathBuf {
    let (part, rest) = path.split_once('/').unwrap_or((path, ""));
    if part == DEVICE { device(save).join(rest) } else { save.join(rest) }
}

// ---- after a save of the game, and once after each start

#[derive(PartialEq, Debug)]
pub enum Push {
    /// How many files were written or removed.
    Done(usize),
    /// Something else changed the folder: the next start asks.
    Changed,
}

/// Brings the folder to what the running game's save holds. Safe to stop anywhere: the folder never has part of a file, and the next
/// push goes on.
pub fn push(app_root: &Path, id: &str, save: &Path, tree: &mut dyn Tree) -> Result<Push> {
    let mut last = Err("the game is saving".into());
    for n in 0..4 {
        if n > 0 {
            std::thread::sleep(QUIET);
        }
        if journal::pending(save) {
            continue;
        }
        last = push_once(app_root, id, save, tree)?;
        if last.is_ok() {
            break;
        }
    }
    last
}

/// The inner error: the game saved meanwhile.
fn push_once(app_root: &Path, id: &str, save: &Path, tree: &mut dyn Tree) -> Result<Result<Push>> {
    let Some(mut state) = State::read(app_root) else { return Ok(Ok(Push::Done(0))) };
    let (want, theirs) = (here(save)?, there(tree, id, &state)?);
    match next(&state, &want, &theirs.files) {
        Next::Same if state.pushing.is_none() && state.agreed.as_ref() == Some(&want) => return Ok(Ok(Push::Done(0))),
        Next::Same | Next::Push => {}
        Next::Pull | Next::Ask => return Ok(Ok(Push::Changed)),
    }
    if want.is_empty() {
        return Ok(Ok(Push::Done(0)));
    }
    // all of it is this app's, so a stop from here on leaves some of this and some of `want`
    (state.agreed, state.times) = (Some(theirs.files.clone()), theirs.times.clone());
    state.pushing = Some(want.clone());
    state.write(app_root)?;
    let mut changes = 0;
    for (path, file) in want.iter().filter(|(p, f)| theirs.files.get(*p) != Some(f)) {
        let data = std::fs::read(in_save(save, path)).unwrap_or_default();
        if hash(&data)? != *file {
            return Ok(Err("the game saved meanwhile".into()));
        }
        put(tree, &place(id, path), &data, theirs.files.contains_key(path))?;
        changes += 1;
    }
    for path in theirs.files.keys().filter(|p| !want.contains_key(*p)) {
        fsx::step();
        tree.remove(&place(id, path))?;
        changes += 1;
    }
    let now = there(tree, id, &state)?;
    if now.files != want {
        return Err("the folder does not hold what was written".into());
    }
    state.same_now(now);
    state.write(app_root)?;
    Ok(Ok(Push::Done(changes)))
}

/// Beside the old file first, read back, then in its place.
fn put(tree: &mut dyn Tree, path: &str, data: &[u8], replaces: bool) -> Result<()> {
    let (dir, name) = path.rsplit_once('/').ok_or("no folder")?;
    let mut made = String::new();
    for part in dir.split('/') {
        made = if made.is_empty() { part.to_string() } else { format!("{made}/{part}") };
        if tree.list(&made)?.is_none() {
            fsx::step();
            tree.make_dir(&made)?;
        }
    }
    let new = format!("{dir}/{NEW}");
    fsx::step();
    tree.write(&new, data)?;
    if tree.read(&new)? != data {
        return Err("the folder does not hold what was written".into());
    }
    if replaces {
        fsx::step();
        tree.remove(path)?;
    }
    fsx::step();
    tree.rename(&new, name)
}
