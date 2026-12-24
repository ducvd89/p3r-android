//! Verified copies of a save in a backups folder, each a folder with its manifest beside it.

use super::fsx::{self, Context};
use super::journal::{self, pending};
use super::lock::{Lock, lock};
use super::manifest::{self, Manifest};
use super::{BEFORE_UPDATE, DEVICE, MANIFEST, PARTIAL, Result, existing_parts, parts, users};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A stopped backup's leftovers are kept this long.
pub const STALE: Duration = Duration::from_secs(24 * 3600);

pub struct Backup {
    pub dir: PathBuf,
    pub name: String,
    pub manifest: Manifest,
}

impl Backup {
    fn new(dir: PathBuf, manifest: Manifest) -> Backup {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Backup { dir, name, manifest }
    }

    pub fn has_device(&self) -> bool {
        self.manifest.layout >= 2 && self.manifest.entries.contains_key(DEVICE)
    }
}

/// The finished backups, newest first (their names start with the time).
pub fn list(backups: &Path) -> Vec<Backup> {
    let mut out = Vec::new();
    for name in fsx::names(backups).unwrap_or_default().iter().rev() {
        let dir = backups.join(name);
        if name.starts_with('.') || !dir.is_dir() {
            continue;
        }
        if let Ok(m) = manifest::read(&manifest::file_of(&dir)) {
            out.push(Backup::new(dir, m));
        }
    }
    out
}

/// `name`, else `name-2`, `name-3`, …
pub fn free_name(backups: &Path, name: &str) -> String {
    let taken = |n: &str| {
        [n.to_string(), format!("{n}{MANIFEST}"), format!("{PARTIAL}{n}")]
            .iter()
            .any(|f| fsx::exists(&backups.join(f)))
    };
    let mut out = name.to_string();
    let mut k = 2;
    while taken(&out) {
        out = format!("{name}-{k}");
        k += 1;
    }
    out
}

fn stale(p: &Path, now: SystemTime) -> bool {
    let Ok(time) = fs::metadata(p).and_then(|m| m.modified()) else { return false };
    now.duration_since(time).is_ok_and(|age| age >= STALE)
}

/// A backup that was checked and stopped before its rename matches its manifest: it gets its name.
fn finish_checked(backups: &Path, partial: &Path, name: &str) {
    let dir = backups.join(name);
    let Ok(want) = manifest::read(&manifest::file_of(&dir)) else { return };
    if !fsx::exists(&dir) && manifest::scan(partial).is_ok_and(|have| want.diff(&have).is_none()) {
        let _ = fsx::rename(partial, &dir);
    }
}

/// Removes what stopped backups left, once it is old; never a finished backup. The caller holds the
/// save's lock, so none is being made.
pub fn clean_stale(backups: &Path, now: SystemTime) {
    for name in fsx::names(backups).unwrap_or_default() {
        let p = backups.join(&name);
        if let Some(rest) = name.strip_prefix(PARTIAL)
            && p.is_dir()
            && stale(&p, now)
        {
            finish_checked(backups, &p, rest);
        }
    }
    for name in fsx::names(backups).unwrap_or_default() {
        let p = backups.join(&name);
        if !stale(&p, now) {
            continue;
        }
        let partial = name.starts_with(PARTIAL) && p.is_dir();
        let lone_manifest = name.strip_suffix(MANIFEST).is_some_and(|b| !backups.join(b).is_dir());
        if partial || (p.is_file() && (lone_manifest || name.ends_with(".manifest.tsv.tmp"))) {
            fsx::delete_tree(&p);
        }
    }
}

const CHANGED: &str = "the save changed while it was copied";

/// `running`: the game runs in this process, so a marker is its own commit at work, not a stopped one.
fn copy(save: &Path, backups: &Path, name: &str, running: bool) -> Result<Backup> {
    if running && pending(save) {
        return Err(format!("{CHANGED} (the game is saving it)"));
    }
    let parts = existing_parts(save)?;
    fsx::make_dirs(backups)?;
    for (_, part) in &parts {
        if fsx::inside(backups, part) || fsx::inside(part, backups) {
            return Err(format!("the backups folder {} and the save folder {} overlap", backups.display(), part.display()));
        }
    }
    clean_stale(backups, SystemTime::now());
    let name = free_name(backups, name);
    let (tmp, dir) = (backups.join(format!("{PARTIAL}{name}")), backups.join(&name));
    let mut want = manifest::scan_parts(&parts)?;
    want.layout = 2;
    want.source = std::path::absolute(save).at("cannot find", save)?.display().to_string();
    want.user = users::user_of(save);
    let done = (|| {
        fsx::make_dirs(&tmp)?;
        for (part, from) in &parts {
            fsx::copy_tree(from, &tmp.join(part), false)?;
        }
        if let Some(d) = want.diff(&manifest::scan(&tmp)?) {
            if running && want.diff(&manifest::scan_parts(&parts)?).is_some() {
                return Err(format!("{CHANGED} ({d})"));
            }
            return Err(format!("the copy does not match the save ({d})"));
        }
        if let Some(d) = want.diff(&manifest::scan_parts(&parts)?) {
            return Err(format!("{CHANGED} ({d}): is the game running?"));
        }
        if running && pending(save) {
            return Err(format!("{CHANGED} (the game started saving it)"));
        }
        let file = manifest::file_of(&dir);
        manifest::write(&want, &file)?;
        fsx::rename(&tmp, &dir).inspect_err(|_| {
            let _ = fs::remove_file(&file);
        })?;
        fsx::sync_dir(backups);
        Ok(())
    })();
    if fsx::exists(&tmp) {
        fsx::delete_tree(&tmp);
    }
    done?;
    Ok(Backup::new(dir, want))
}

/// Backs up a save that no game runs on: a stopped swap is finished first.
pub fn backup(lock: &Lock, backups: &Path, name: &str) -> Result<Backup> {
    journal::recover(lock)?;
    copy(lock.save(), backups, name, false)
}

/// The save of the game running in this process, under the lock its start took. The journal is not
/// touched: a second swap beside the host's would delete what the host has just moved in.
pub fn backup_running(save: &Path, backups: &Path, name: &str) -> Result<Backup> {
    copy(save, backups, name, true)
}

/// `backup_running` until it succeeds or three tries have met the game saving.
pub fn backup_running_retrying(save: &Path, backups: &Path, name: &str) -> Result<Backup> {
    let mut last = backup_running(save, backups, name);
    for _ in 1..3 {
        match &last {
            Err(e) if !e.contains("no save folder") => std::thread::sleep(Duration::from_millis(400)),
            _ => break,
        }
        last = backup_running(save, backups, name);
    }
    last
}

/// Whether the newest backup made from this save holds what it holds now.
fn same_as_newest(save: &Path, backups: &Path) -> Result<bool> {
    let source = std::path::absolute(save).at("cannot find", save)?.display().to_string();
    let Some(newest) = list(backups).into_iter().find(|b| b.manifest.source == source) else {
        return Ok(false);
    };
    Ok(newest.manifest.layout >= 2 && manifest::scan_parts(&parts(save))?.diff(&newest.manifest).is_none())
}

fn holds_files(save: &Path) -> bool {
    fsx::has_files(save) || fsx::has_files(&super::device(save))
}

/// A backup before the first start of another build, pack or save folder. `start` describes this start,
/// `stamp` is the file that keeps the last one's; `held` is the game's own lock. The stamp is written
/// only when every backup was made, so a failed one is tried again.
pub fn before_start(held: &Lock, others: &[PathBuf], backups: &Path, name: &str, stamp: &Path, start: &str) -> Result<Vec<Backup>> {
    let start = start.trim();
    let mut made = Vec::new();
    if fsx::read_text(stamp).is_ok_and(|last| last.trim() == start) {
        return Ok(made);
    }
    let name = format!("{name}{BEFORE_UPDATE}");
    if holds_files(held.save()) && !same_as_newest(held.save(), backups)? {
        made.push(backup(held, backups, &name)?);
    }
    for other in others {
        if fsx::has_files(other) && !same_as_newest(other, backups)? {
            made.push(backup(&lock(other)?, backups, &name)?);
        }
    }
    if let Some(dir) = stamp.parent() {
        fsx::make_dirs(dir)?;
    }
    fsx::write_whole(stamp, ".tmp", format!("{start}\n").as_bytes())?;
    Ok(made)
}
