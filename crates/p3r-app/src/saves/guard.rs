//! Save guard: a backup after each time the game saves, the newest few kept. Off unless an older
//! version's switch is on for the game.

use super::backup::{Backup, backup_running_retrying, list};
use super::{GUARD, Result, fsx, manifest, parts};
use std::fs;
use std::path::Path;

pub const KEEP: usize = 10;
/// The save has to be quiet this long.
pub const QUIET_MS: u64 = 3000;
/// For a game that saves every few seconds.
pub const MIN_GAP_MS: u64 = 60_000;
const SPARE_BYTES: u64 = 256 << 20;

/// Whether a change of `name` in the save's parent folder is the game saving.
pub fn is_save_change(save: &Path, name: &str) -> bool {
    save.file_name().and_then(|n| n.to_str()).is_some_and(|s| name.starts_with(s))
}

/// How long after a change to back up. `since_last_ms`: since the last try, `None` before the first.
pub fn wait_ms(since_last_ms: Option<u64>) -> u64 {
    since_last_ms.map_or(QUIET_MS, |since| QUIET_MS.max(MIN_GAP_MS.saturating_sub(since)))
}

fn size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match fs::symlink_metadata(e.path()) {
            Ok(m) if m.is_dir() => size(&e.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}

/// Removes guard backups beyond the newest [`KEEP`]; no other backup is touched.
pub fn prune(backups: &Path) {
    for old in list(backups).iter().filter(|b| b.name.ends_with(GUARD)).skip(KEEP) {
        fsx::delete_tree(&old.dir);
        let _ = fs::remove_file(manifest::file_of(&old.dir));
    }
}

/// One guard backup of the running game's save. Never fills the storage the game saves to.
pub fn run(save: &Path, backups: &Path, stamp: &str) -> Result<Backup> {
    let need = parts(save).iter().map(|(_, p)| size(p)).sum::<u64>() * 2 + SPARE_BYTES;
    if fsx::free_space(backups).is_some_and(|free| free < need) {
        return Err("there is not enough free space for a copy of the save".into());
    }
    let made = backup_running_retrying(save, backups, &format!("{stamp}{GUARD}"))?;
    prune(backups);
    Ok(made)
}
