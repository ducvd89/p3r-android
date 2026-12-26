//! The player's saves: where they are, how they are backed up, restored, exported and imported.
//!
//! Paths and values come in, what the caller has to store comes back. Every path and file name is one an
//! installed app already uses.
//!
//! A save is the folder the host gets as `DM_SAVE` together with its device save `<save>_device`; both are
//! backed up and restored as one. Other users' saves lie beside it as `<save>_user_<uid>`.

pub mod archive;
pub mod backup;
pub mod folder;
pub mod fsx;
pub mod guard;
pub mod journal;
pub mod location;
pub mod lock;
pub mod manifest;
pub mod migrate;
pub mod pc;
pub mod restore;
pub mod start;
pub mod users;
pub mod zip;

#[cfg(test)]
pub(crate) mod tests;

use std::path::{Path, PathBuf};

/// What went wrong, as a sentence for the player or the log.
pub type Result<T> = std::result::Result<T, String>;

pub const MANIFEST: &str = ".manifest.tsv";
pub const PARTIAL: &str = ".partial-";
pub const BEFORE_RESTORE: &str = "-before-restore";
pub const BEFORE_UPDATE: &str = "-before-update";
pub const GUARD: &str = "-guard";
pub const RESTORE_SUFFIX: &str = ".restore";
pub const DEVICE_SUFFIX: &str = "_device";
pub const SET_SUFFIX: &str = ".restore-set";
pub const LOCK_SUFFIX: &str = ".lock";
pub const USER_SUFFIX: &str = "_user_";
/// A part's folder inside a backup.
pub const MAIN: &str = "main";
pub const DEVICE: &str = "device";

/// `<p><suffix>`: the siblings of a save folder.
pub fn sibling(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    s.into()
}

pub fn device(save: &Path) -> PathBuf {
    sibling(save, DEVICE_SUFFIX)
}

/// The parts of a save: main, and the device save when it exists.
pub fn parts(save: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out = vec![(MAIN, save.to_path_buf())];
    let device = device(save);
    if device.is_dir() {
        out.push((DEVICE, device));
    }
    out
}

/// The parts that are there to copy. An error when there is none.
fn existing_parts(save: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    let mut out = parts(save);
    if !save.is_dir() {
        out.retain(|(name, _)| *name != MAIN);
    }
    if out.is_empty() {
        Err(format!("there is no save folder at {}", save.display()))
    } else {
        Ok(out)
    }
}
