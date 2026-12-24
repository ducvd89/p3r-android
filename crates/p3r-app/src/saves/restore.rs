//! Replaces a save with a backup's, or with a folder's: the current save is backed up first, the new one
//! is copied beside it and checked, then moved in under the journal. A stop leaves the old save or, once
//! the next recovery has run, the new one.

use super::backup::{Backup, backup};
use super::fsx::{self, Context};
use super::journal::{self, set_file, write_marker};
use super::lock::{self, Lock};
use super::manifest::{self, Manifest};
use super::{BEFORE_RESTORE, DEVICE, MAIN, RESTORE_SUFFIX, Result, device, parts, sibling, users};
use crate::files::swap;
use std::path::{Path, PathBuf};

/// Folders beside a save that are no save to restore from.
const WORKING: [&str; 5] = [".new", ".re", ".work", ".old", RESTORE_SUFFIX];

/// What to restore from: its parts and what they must hold.
pub struct Source {
    pub parts: Vec<(&'static str, PathBuf)>,
    pub manifest: Manifest,
}

/// A backup (checked against its manifest), else a folder, with its `<folder>_device` when there is one.
pub fn source(from: &Path) -> Result<Source> {
    let file = manifest::file_of(from);
    if !file.is_file() {
        let parts = parts(from);
        let manifest = manifest::scan_parts(&parts)?;
        return Ok(Source { parts, manifest });
    }
    let want = manifest::read(&file)?;
    if let Some(d) = want.diff(&manifest::scan(from)?) {
        return Err(format!(
            "the backup {} does not match its manifest ({d}): it is damaged, so it is not restored",
            from.display()
        ));
    }
    if want.layout < 2 {
        let mut manifest = Manifest::default();
        manifest.add(MAIN, want);
        return Ok(Source {
            parts: vec![(MAIN, from.to_path_buf())],
            manifest,
        });
    }
    let parts = [MAIN, DEVICE].into_iter().filter(|p| want.entries.contains_key(*p)).map(|p| (p, from.join(p))).collect();
    Ok(Source { parts, manifest: want })
}

/// Why `from` may not be restored into this save; `None` when it may.
pub fn refuse(from: &Path, save: &Path) -> Option<String> {
    for target in [save.to_path_buf(), device(save)] {
        if fsx::inside(from, &target) || fsx::inside(&target, from) {
            return Some(format!(
                "the folder to restore from ({}) and the save folder ({}) overlap",
                from.display(),
                target.display()
            ));
        }
        if let Some(x) = WORKING.iter().find(|x| fsx::same(from, &sibling(&target, x))) {
            return Some(format!("{} is a working folder of the save ({x}), not a save to restore", from.display()));
        }
    }
    None
}

pub struct Restored {
    /// The backup of the save that was replaced; `None` when it was empty.
    pub before: Option<Backup>,
    pub now: Manifest,
}

/// The source's parts that go into this save. Another user's save takes no device save (that one is the
/// game's); the first user's keeps its own when the source is another user's account save.
fn fitting(from: &Path, save: &Path) -> Result<Source> {
    let mut src = source(from)?;
    if users::account_only(save) {
        src.parts.retain(|(p, _)| *p != DEVICE);
    }
    if src.parts.is_empty() {
        return Err(format!(
            "{} holds only a device save, which is every user's: nothing of this user's save to restore",
            from.display()
        ));
    }
    let from_user = users::account_only(from) || src.manifest.owner() != users::FIRST;
    if !src.parts.iter().any(|(p, _)| *p == DEVICE) && fsx::has_files(&device(save)) && !from_user {
        return Err(format!(
            "{} has no device save, but {} has one: restoring only the main save would pair it with another device save, so it is not restored. A backup made by this app holds both",
            from.display(),
            device(save).display()
        ));
    }
    Ok(src)
}

/// Each part copied to `<target>.restore` and checked.
fn stage(src: &Source, save: &Path, pairs: &mut Vec<(&'static str, PathBuf, PathBuf)>) -> Result<()> {
    for (part, from) in &src.parts {
        let target = if *part == MAIN { save.to_path_buf() } else { device(save) };
        let target = std::path::absolute(&target).at("cannot find", &target)?;
        let copy = sibling(&target, RESTORE_SUFFIX);
        if fsx::exists(&copy) {
            fsx::delete_tree(&copy);
        }
        if fsx::exists(&copy) {
            return Err(format!("cannot clear {}", copy.display()));
        }
        pairs.push((part, target.clone(), copy.clone()));
        fsx::copy_tree(from, &copy, false)?;
        if let Some(d) = src.manifest.sub(part).diff(&manifest::scan(&copy)?) {
            return Err(format!("the copy beside the save does not match the backup ({d}): the save was not changed"));
        }
        fsx::make_dirs(&target)?;
    }
    Ok(())
}

/// From the set file on, the restore is rolled forward, also after a stop.
fn commit(save: &Path, pairs: &[(&str, PathBuf, PathBuf)]) -> Result<()> {
    let set = set_file(save);
    let lines: String = pairs.iter().map(|(_, b, a)| format!("{}\t{}\n", b.display(), a.display())).collect();
    fsx::write_whole(&set, ".part", lines.as_bytes())?;
    for (_, target, copy) in pairs {
        write_marker(target, 1, copy)?;
    }
    fsx::remove_file(&set)?;
    for (_, target, copy) in pairs {
        fsx::step();
        swap::rename_swap(copy, target).map_err(|f| format!("the restore stopped ({}) and is finished at the next start", f.error))?;
        fsx::delete_tree(copy);
    }
    Ok(())
}

fn check(src: &Source, save: &Path) -> Result<Manifest> {
    let now: Vec<_> = src.parts.iter().map(|(p, _)| (*p, if *p == MAIN { save.to_path_buf() } else { device(save) })).collect();
    let now = manifest::scan_parts(&now)?;
    let mut want = Manifest::default();
    for (part, _) in &src.parts {
        want.add(part, src.manifest.sub(part));
    }
    match want.diff_ignoring_case(&now) {
        Some(d) => Err(format!("the save does not match the backup after the restore ({d})")),
        None => Ok(now),
    }
}

/// `restore` under a lock already held.
pub fn restore_locked(held: &Lock, from: &Path, backups: &Path, stamp: &str) -> Result<Restored> {
    let save = held.save();
    journal::recover(held)?;
    let src = fitting(from, save)?;
    let mut before = None;
    for (_, part) in parts(save) {
        // a folder that cannot be listed ends it here: it is not an empty one
        if before.is_none() && fsx::exists(&part) && !fsx::names(&part)?.is_empty() {
            before = Some(backup(held, backups, &format!("{stamp}{BEFORE_RESTORE}"))?);
        }
    }
    let mut pairs = Vec::new();
    if let Err(e) = stage(&src, save, &mut pairs) {
        pairs.iter().for_each(|(_, _, copy)| fsx::delete_tree(copy));
        return Err(e);
    }
    commit(save, &pairs)?;
    match check(&src, save) {
        Ok(now) => Ok(Restored { before, now }),
        Err(e) => Err(match &before {
            Some(b) => format!("{e}; the old save is in {}", b.dir.display()),
            None => e,
        }),
    }
}

/// Takes the save's lock: refused while its game runs.
pub fn restore(from: &Path, save: &Path, backups: &Path, stamp: &str) -> Result<Restored> {
    if let Some(why) = refuse(from, save) {
        return Err(why);
    }
    restore_locked(&lock::lock(save)?, from, backups, stamp)
}
