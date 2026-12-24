//! What a start does with the save, in order: pick the folder, take its lock, finish what a stop left,
//! and fill an empty folder from where older versions kept the save.

use super::location::{NOT_STARTED, Places, chosen_gone_text, writable};
use super::lock::{self, Lock};
use super::migrate::{Migration, migrate};
use super::{Result, archive, fsx, journal, manifest, pc, sibling, users};
use std::path::{Path, PathBuf};

pub struct Start {
    /// The host's `DM_SAVE`.
    pub save: PathBuf,
    /// For the log: how the save was found, and what was done to it.
    pub how: &'static str,
    pub note: Option<String>,
    /// To store as `save_migrated@<id>`.
    pub migrated_from: Option<String>,
    /// Lines to show the player, in order.
    pub tell: Vec<String>,
}

#[derive(Default)]
struct Found {
    dir: PathBuf,
    note: Option<String>,
    migrated_from: Option<String>,
    tell: Vec<String>,
}

/// The default save, after the one-time copy of the old default's into it.
fn default_save(places: &Places) -> Found {
    let (app, old) = (places.default_save(), places.old_default());
    let mut found = Found {
        dir: app.clone(),
        ..Found::default()
    };
    if places.migrated_from.is_some() {
        return found;
    }
    let into = if fsx::same(&app, &places.app_save()) {
        "the app's storage"
    } else {
        "your saves folder"
    };
    match migrate(&old, &app) {
        Migration::Copied { files, bytes } => {
            let (old, size) = (old.display(), fsx::size_text(bytes));
            found.migrated_from = Some(old.to_string());
            found.note = Some(format!("copied once from {old} ({files} files, {size}, checked); that folder is kept as it was"));
            found
                .tell
                .push(format!("Your save was copied into {into} ({}). The old folder {old} is kept as it was.", app.display()));
        }
        Migration::Failed(why) => {
            let shown = old.display();
            found.note = Some(format!("not copied into {into} ({why}): this start plays the save in {shown}; the next start tries again"));
            found
                .tell
                .push(format!("Your save could not be copied into {into} ({why}). This start plays it where it is, {shown}."));
            found.dir = old;
        }
        Migration::AlreadyThere | Migration::NoOldSave => {}
    }
    found
}

/// A copy into an empty save folder, checked and moved in whole.
fn fill(from: &Path, to: &Path) -> Result<()> {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stage = to.with_file_name(format!(".{name}.copying"));
    fsx::delete_tree(&stage);
    fsx::copy_tree(from, &stage, false)?;
    if let Some(d) = manifest::scan(from)?.diff(&manifest::scan(&stage)?) {
        return Err(format!("the copy of {} does not match it ({d})", from.display()));
    }
    std::fs::remove_dir(to).map_err(|e| format!("{} is in the way: {e}", to.display()))?;
    fsx::rename(&stage, to)
}

/// The folder made ready for the game; says how it was found.
fn ready(places: &Places, dir: &Path) -> Result<&'static str> {
    // a commit was interrupted: the host finishes it at mount, before anything is filled in
    if [".old", ".pend1", ".pend2"].iter().any(|x| fsx::exists(&sibling(dir, x))) {
        return Ok("recovering");
    }
    fsx::make_dirs(dir)?;
    if !writable(dir) {
        return Err(format!("cannot write {}", dir.display()));
    }
    if places.chosen.is_some() {
        return Ok(if fsx::is_empty(dir) { "chosen, new" } else { "chosen" });
    }
    places.note_played(dir);
    if !fsx::is_empty(dir) {
        return Ok("existing");
    }
    for (from, how) in [(places.private_save(), "migrated"), (places.seed(), "seeded")] {
        if !fsx::is_empty(&from) {
            fill(&from, dir)?;
            return Ok(how);
        }
    }
    Ok("new")
}

/// A new lock on `dir`; None when `held` is it already. `held` keeps its lock until the start succeeds.
fn hold(held: Option<&Lock>, dir: &Path) -> Result<Option<Lock>> {
    if held.is_some_and(|l| fsx::same(l.save(), dir)) {
        return Ok(None);
    }
    match lock::try_lock(dir)? {
        Some(l) => Ok(Some(l)),
        None => Err(format!(
            "The save {} is in use: a backup or restore of it is working. Try again when it is done.",
            dir.display()
        )),
    }
}

/// Another user's save with a stopped restore is finished too: the game may switch to any user. One that
/// cannot be finished stops no start.
fn recover_users(dir: &Path) -> Option<String> {
    let (mut done, mut left) = (Vec::new(), Vec::new());
    for other in users::others(dir) {
        if !journal::pending(&other) {
            continue;
        }
        let name = other.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match journal::recover_save(&other) {
            Ok(true) => done.push(name),
            Ok(false) => {}
            Err(e) => left.push(format!("{name} ({e})")),
        }
    }
    let mut parts = Vec::new();
    if !done.is_empty() {
        parts.push(format!("a stopped restore into another user's save was finished first: {}", done.join(", ")));
    }
    if !left.is_empty() {
        parts.push(format!("left as it is, its restore cannot be finished: {}", left.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn add_note(note: &mut Option<String>, more: String) {
    *note = Some(match note.take() {
        Some(n) => format!("{n}; {more}"),
        None => more,
    });
}

/// `held`: the lock this process already has, when its screen starts again; the lock of the save the start
/// picks is in it afterwards, and a start that fails leaves it as it was. `test_save`: `DM_SAVE` from
/// the game's env file. `stamp`: now, `yyyyMMdd-HHmmss`.
pub fn start(places: &Places, held: &mut Option<Lock>, test_save: Option<&Path>, name: &str, stamp: &str) -> Result<Start> {
    let first = held.is_none();
    if test_save.is_none()
        && places.chosen.is_none()
        && let Some(problem) = places.problem(name)
    {
        return Err(format!("{} {NOT_STARTED}", problem.text()));
    }
    let mut found = match (test_save, &places.chosen) {
        (Some(dir), _) => Found {
            dir: dir.to_path_buf(),
            ..Found::default()
        },
        (None, Some(dir)) if !dir.is_dir() => {
            return Err(chosen_gone_text(&dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        (None, Some(dir)) => Found {
            dir: dir.clone(),
            ..Found::default()
        },
        (None, None) => default_save(places),
    };
    let dir = found.dir.clone();
    // before the game's lock: the restore takes it itself
    if test_save.is_none() && first && archive::import_waits(&places.app_root) {
        let imported = archive::apply_import(&places.app_root, &dir, &places.backups(), stamp);
        found.tell.extend(imported.tell);
        add_note(&mut found.note, imported.note);
    }
    if test_save.is_none() && first && !pc::waiting(&places.app_root).is_empty() {
        let put = pc::apply(&places.app_root, &dir, &places.backups(), stamp);
        found.tell.extend(put.tell);
        add_note(&mut found.note, put.note);
    }
    let mut fresh = hold(held.as_ref(), &dir)?;
    let lock = fresh.as_ref().or(held.as_ref()).ok_or("no lock")?;
    match journal::recover(lock) {
        Ok(true) => add_note(&mut found.note, "a save restore or swap that was stopped was finished first".into()),
        Ok(false) => {}
        Err(e) => return Err(format!("The save folder has an unfinished restore that cannot be finished: {e}")),
    }
    if let Some(more) = recover_users(&dir) {
        add_note(&mut found.note, more);
    }
    let mut save = dir.clone();
    let how = if test_save.is_some() {
        fsx::make_dirs(&dir).map_err(|e| format!("cannot create the test save folder: {e}"))?;
        "DM_SAVE from the env file"
    } else {
        match ready(places, &dir) {
            Ok(how) => how,
            Err(e) => {
                // another folder in its place would be another save, played without the player knowing
                let in_saves_root = places.saves_root.as_deref().is_some_and(|r| !r.is_empty() && fsx::inside(&dir, Path::new(r)));
                if places.chosen.is_none() && in_saves_root {
                    return Err(format!("The save folder {} in the saves folder cannot be used ({e}). {NOT_STARTED}", dir.display()));
                }
                add_note(&mut found.note, format!("save folder {} unusable ({e}), using the app's private folder", dir.display()));
                save = places.private_save();
                let how = if fsx::is_empty(&save) { "new" } else { "existing" };
                fsx::make_dirs(&save)?;
                // the lock goes where the game now plays, so backups work on that folder
                fresh = hold(held.as_ref(), &save)?;
                how
            }
        }
    };
    if fresh.is_some() {
        *held = fresh;
    }
    Ok(Start {
        save,
        how,
        note: found.note,
        migrated_from: found.migrated_from,
        tell: found.tell,
    })
}
