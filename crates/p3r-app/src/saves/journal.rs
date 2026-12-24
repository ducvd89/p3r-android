//! A swap or a restore that a stop interrupted. The swap itself is the host's (`files::swap`); this adds
//! the restore's set file, which ties the two parts of a save together.

use super::{DEVICE_SUFFIX, RESTORE_SUFFIX, Result, SET_SUFFIX, device, fsx, lock::Lock, sibling};
use crate::files::swap;
use std::path::{Path, PathBuf};

const SOURCES: [&str; 3] = [".new", ".re", RESTORE_SUFFIX];

pub fn marker(b: &Path, stage: u8) -> PathBuf {
    sibling(b, if stage == 1 { ".pend1" } else { ".pend2" })
}

pub fn set_file(save: &Path) -> PathBuf {
    sibling(save, SET_SUFFIX)
}

/// Whether a swap or restore into the save is unfinished.
pub fn pending(save: &Path) -> bool {
    [save.to_path_buf(), device(save)].iter().any(|b| fsx::exists(&marker(b, 1)) || fsx::exists(&marker(b, 2))) || fsx::exists(&set_file(save))
}

/// Markers, the set file, or what an earlier scheme left (`.old`).
pub fn unfinished(save: &Path) -> bool {
    pending(save) || [save.to_path_buf(), device(save)].iter().any(|b| fsx::exists(&sibling(b, ".old")))
}

/// A marker is whole on the storage before anything it starts.
pub fn write_marker(b: &Path, stage: u8, a: &Path) -> Result<()> {
    fsx::write_whole(&marker(b, stage), ".part", a.as_os_str().as_encoded_bytes())
}

/// Whether a marker of `b` may name `a`: only `b`'s own siblings.
fn may_name(a: &Path, b: &Path) -> bool {
    let (Some(na), Some(nb)) = (a.file_name(), b.file_name()) else { return false };
    let named = SOURCES.iter().any(|s| sibling(Path::new(nb), s).as_os_str() == na);
    named && matches!((a.parent(), b.parent()), (Some(x), Some(y)) if fsx::same(x, y))
}

/// What a marker names; `None` when there is none or it cannot be read.
fn named_by(m: &Path) -> Option<PathBuf> {
    let text = fsx::read_text(m).ok()?;
    Some(PathBuf::from(text.trim()))
}

/// A restore stopped after its set file: every pair it names gets its marker. No swap starts while the
/// set file is there, so every copy is complete.
fn finish_set(save: &Path) -> Result<bool> {
    let set = set_file(save);
    if !set.is_file() {
        return Ok(false);
    }
    for line in fsx::read_text(&set)?.lines() {
        let Some((b, a)) = line.split_once('\t') else { continue };
        let (b, a) = (Path::new(b), Path::new(a));
        let ours = fsx::same(b, save) || fsx::same(b, &device(save));
        if !ours || a.file_name() != sibling(b, RESTORE_SUFFIX).file_name() || !may_name(a, b) {
            return Err(format!(
                "{} names {}, not this save's parts: the save is left as it is; move that file away to use the save",
                set.display(),
                line.replace('\t', " ")
            ));
        }
        let marked = named_by(&marker(b, 1)).is_some_and(|x| may_name(&x, b) && fsx::same(&x, a));
        if a.is_dir() && !fsx::exists(&marker(b, 2)) && !marked {
            write_marker(b, 1, a)?;
        }
    }
    fsx::remove_file(&set)?;
    Ok(true)
}

fn part_touched(b: &Path) -> bool {
    fsx::exists(&marker(b, 1)) || fsx::exists(&marker(b, 2)) || fsx::exists(&sibling(b, ".old"))
}

fn recover_part(b: &Path) -> Result<bool> {
    let touched = part_touched(b);
    // a save folder that was deleted is made again before its own copy is moved into it
    let has_copy = [1, 2].iter().filter_map(|&k| named_by(&marker(b, k))).any(|a| may_name(&a, b) && a.is_dir());
    if has_copy && !fsx::exists(&sibling(b, ".old")) {
        fsx::make_dirs(b)?;
    }
    fsx::step();
    swap::recover(b);
    for k in [2, 1] {
        let m = marker(b, k);
        if !fsx::exists(&m) {
            continue;
        }
        let a = named_by(&m).unwrap_or_default();
        if may_name(&a, b) && a.is_dir() {
            return Err(format!(
                "the stopped swap of {} could not be finished (is the storage full?); it is tried again at the next start",
                b.display()
            ));
        }
        return Err(format!(
            "{} names {}, and that swap cannot be finished: the save is left as it is; move that marker away to use the save",
            m.display(),
            a.display()
        ));
    }
    Ok(touched)
}

/// Finishes what a stop left of a swap or a restore into the save. True when there was something.
pub fn recover(lock: &Lock) -> Result<bool> {
    recover_save(lock.save())
}

/// `recover` for a save that another lock covers: another user's, under the game's.
pub(super) fn recover_save(save: &Path) -> Result<bool> {
    let mut did = finish_set(save)?;
    for b in [save.to_path_buf(), sibling(save, DEVICE_SUFFIX)] {
        did |= recover_part(&b)?;
    }
    Ok(did)
}
