//! `<save>.lock`: whoever reads or changes a save holds it; a running game keeps it as long as its
//! process lives. A POSIX record lock, as Java's `FileChannel.lock` is.
//!
//! Such a lock belongs to the process and goes when the process closes ANY descriptor of the file. So a
//! lock file is opened once and never closed, and one process must do all its locking here: a lock the
//! Java holds in the same process is not seen.

use super::fsx::{self, Context};
use super::{LOCK_SUFFIX, Result, sibling};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

struct Open {
    file: File,
    held: bool,
}

static FILES: LazyLock<Mutex<HashMap<PathBuf, Open>>> = LazyLock::new(Default::default);

/// The held lock of one save; dropping it releases it.
pub struct Lock {
    key: PathBuf,
    save: PathBuf,
}

impl Lock {
    pub fn save(&self) -> &Path {
        &self.save
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = files.get_mut(&self.key) {
            set(&open.file, libc::F_UNLCK);
            open.held = false;
        }
    }
}

fn set(file: &File, kind: impl Into<i32>) -> bool {
    // SAFETY: a zeroed flock (whole file) and an open descriptor.
    unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = kind.into() as _;
        l.l_whence = libc::SEEK_SET as _;
        libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &l) == 0
    }
}

pub fn file_of(save: &Path) -> PathBuf {
    sibling(&std::path::absolute(save).unwrap_or_else(|_| save.to_path_buf()), LOCK_SUFFIX)
}

/// `None` while another process, or this one, holds it.
pub fn try_lock(save: &Path) -> Result<Option<Lock>> {
    let path = file_of(save);
    let key = fsx::canon(&path);
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    if !files.contains_key(&key) {
        if let Some(dir) = path.parent() {
            fsx::make_dirs(dir)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .at("cannot open", &path)?;
        files.insert(key.clone(), Open { file, held: false });
    }
    let Some(open) = files.get_mut(&key) else { return Ok(None) };
    if open.held || !set(&open.file, libc::F_WRLCK) {
        return Ok(None);
    }
    open.held = true;
    Ok(Some(Lock { key, save: save.to_path_buf() }))
}

pub fn lock(save: &Path) -> Result<Lock> {
    try_lock(save)?.ok_or_else(|| {
        format!(
            "the save {} is in use: its game is running (stop it first) or a backup or restore of it is working",
            save.display()
        )
    })
}

/// Whether the save's game runs, or a backup or restore of it works.
pub fn in_use(save: &Path) -> bool {
    // no folder: nothing can hold a lock in it, and locking would make it again, hiding where the saves went
    if file_of(save).parent().is_some_and(|d| !d.is_dir()) {
        return false;
    }
    matches!(try_lock(save), Ok(None))
}
