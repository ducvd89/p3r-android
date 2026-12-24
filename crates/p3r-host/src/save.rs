//! The save transaction.
//!
//! The game writes into a work copy, `<save>.work`; the folder `<save>` holds the last committed version
//! and is only ever changed by a commit, which puts the changed files in `<save>.new` and hands it to the
//! platform layer's journaled swap (`<save>.pend1` / `<save>.pend2`, finished after a stop by
//! `plat_swap_recover`). A stop at any moment therefore leaves the old version or the new one; uncommitted
//! writes are lost. The launcher's SaveStore reads and writes the same names.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::SeqCst};
use std::sync::{PoisonError, RwLock};
use std::time::Instant;

pub type Errno = i32;

/// The swap did not finish. `keep`: it failed after its journal marker, so the folder given to it has to
/// stay for the recovery that finishes it.
#[derive(Debug)]
pub struct SwapError {
    pub errno: Errno,
    pub keep: bool,
}

/// What a transaction does to the storage.
pub trait Trees: Sync {
    /// A copy of a tree, times and attributes with it.
    fn clone_tree(&self, from: &Path, to: &Path) -> Result<(), Errno>;
    /// `to` gets what `from` changes of `base` (and a list of what stays), or all of `from`.
    fn clone_changed(&self, from: &Path, base: &Path, to: &Path) -> Result<(), Errno>;
    /// Makes `to` a copy of `from` in place, copying what differs.
    fn update_tree(&self, from: &Path, to: &Path) -> Result<(), Errno>;
    /// The journaled swap: `b` becomes what `a` says.
    fn rename_swap(&self, a: &Path, b: &Path) -> Result<(), SwapError>;
    /// Finishes a swap a stop interrupted.
    fn swap_recover(&self, b: &Path);

    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
    /// Never follows a symbolic link; `ENOTDIR` for anything but a directory.
    fn remove_tree(&self, p: &Path) -> Result<(), Errno> {
        match std::fs::symlink_metadata(p) {
            Ok(m) if !m.is_dir() => Err(libc::ENOTDIR),
            Ok(_) => std::fs::remove_dir_all(p).map_err(|e| errno_of(&e)),
            Err(e) => Err(errno_of(&e)),
        }
    }
    fn remove_file(&self, p: &Path) {
        let _ = std::fs::remove_file(p);
    }
    fn make_dir(&self, p: &Path) {
        let _ = std::fs::create_dir(p);
    }
}

pub fn errno_of(e: &io::Error) -> Errno {
    e.raw_os_error().unwrap_or(libc::EIO)
}

/// `<p><suffix>`: the siblings of a save folder.
pub fn sibling(p: &Path, suffix: &str) -> PathBuf {
    let mut s = OsString::from(p).into_vec();
    s.extend_from_slice(suffix.as_bytes());
    PathBuf::from(OsString::from_vec(s))
}

fn clear(t: &dyn Trees, p: &Path) -> Result<(), Errno> {
    if t.exists(p) { t.remove_tree(p) } else { Ok(()) }
}

fn has_journal(t: &dyn Trees, dir: &Path) -> bool {
    t.exists(&sibling(dir, ".pend1")) || t.exists(&sibling(dir, ".pend2"))
}

/// The committed folder is mid-update while a commit's journal is pending: recovers it, then says whether a
/// marker remains. A copy taken then would be a mix.
fn journal_pending(t: &dyn Trees, dir: &Path) -> bool {
    t.swap_recover(dir);
    has_journal(t, dir)
}

/// Why a save cannot be written this session.
#[derive(Debug)]
pub struct NoWork {
    pub errno: Errno,
    pub why: &'static str,
}

/// At mount: finishes what a stop left, and makes the work copy of the committed version.
pub fn open(t: &dyn Trees, dir: &Path) -> Result<Txn, NoWork> {
    let (work, new) = (sibling(dir, ".work"), sibling(dir, ".new"));
    t.swap_recover(dir);
    // a stopped reclone's journal goes with the work folder, which is made again here
    t.remove_file(&sibling(&work, ".pend1"));
    t.remove_file(&sibling(&work, ".pend2"));
    let _ = clear(t, &sibling(&work, ".re"));
    // a journal the recovery could not finish (a full disk, an I/O error) still needs its .new
    let pending = has_journal(t, dir);
    t.make_dir(dir);
    let no = |errno, why| Err(NoWork { errno, why });
    if pending {
        return no(libc::EIO, "an earlier commit's journal (.pend1 / .pend2) could not be finished; it and its .new are kept and the next mount finishes it");
    }
    if t.exists(&work) && t.update_tree(dir, &work).is_ok() {
        if let Err(e) = clear(t, &new) {
            return no(e, "cannot clear the .new left over from last time");
        }
    } else {
        if let Err(e) = clear(t, &work) {
            return no(e, "cannot clear the work directory left over from last time");
        }
        if let Err(e) = clear(t, &new) {
            return no(e, "cannot clear the .new left over from last time");
        }
        if let Err(e) = t.clone_tree(dir, &work) {
            return no(e, "cloning the work directory failed");
        }
    }
    Ok(Txn { commit: dir.to_path_buf(), work, lock: RwLock::new(()), poison: AtomicI32::new(0), first_write_ns: AtomicU64::new(0), writes: AtomicU64::new(0) })
}

#[derive(Debug, PartialEq)]
pub enum Commit {
    Done,
    /// The committed version is unchanged, or a journal will finish the change.
    Failed,
    /// A write of this transaction had failed with this errno: what was written is dropped.
    Refused(Errno),
}

/// One save's transaction, shared by every name it is mounted under.
pub struct Txn {
    /// The committed folder.
    pub commit: PathBuf,
    /// Where the game reads and writes.
    pub work: PathBuf,
    /// A write holds it shared, a commit alone, so that a commit never copies half a write.
    pub lock: RwLock<()>,
    /// The errno of a write that failed since the last commit; 0: none.
    poison: AtomicI32,
    first_write_ns: AtomicU64,
    writes: AtomicU64,
}

impl Txn {
    /// The first failure is kept.
    pub fn poison(&self, errno: Errno) {
        let _ = self.poison.compare_exchange(0, if errno != 0 { errno } else { libc::EIO }, SeqCst, SeqCst);
    }

    pub fn note_write(&self, now_ns: u64) {
        self.writes.fetch_add(1, SeqCst);
        let _ = self.first_write_ns.compare_exchange(0, now_ns, SeqCst, SeqCst);
    }

    /// `open_files`: how many of the game's save files are open, for the log.
    pub fn commit(&self, t: &dyn Trees, now_ns: u64, open_files: usize) -> Commit {
        let waited = Instant::now();
        let _alone = self.lock.write().unwrap_or_else(PoisonError::into_inner);
        if waited.elapsed().as_millis() >= 500 {
            log!("save commit: waited {} ms for a save write in progress", waited.elapsed().as_millis());
        }
        let started = Instant::now();
        let first_write = self.first_write_ns.swap(0, SeqCst);
        let poisoned = self.poison.swap(0, SeqCst);
        if poisoned != 0 {
            self.refuse(t, poisoned, open_files);
            return Commit::Refused(poisoned);
        }
        let new = sibling(&self.commit, ".new");
        if journal_pending(t, &self.commit) {
            log!("[RED] save commit: an earlier commit's journal ({}.pend1 / .pend2) could not be finished; this commit is refused (it is finished at the next mount)", self.commit.display());
            return Commit::Failed;
        }
        if let Err(e) = clear(t, &new) {
            log!("[RED] save commit: cannot clear the {} left over errno={e} (committed version unchanged)", new.display());
            return Commit::Failed;
        }
        if let Err(e) = t.clone_changed(&self.work, &self.commit, &new) {
            log!("[RED] save commit: copying into {} failed errno={e} (committed version unchanged)", new.display());
            return Commit::Failed;
        }
        if let Err(e) = t.rename_swap(&new, &self.commit) {
            let what = if e.keep { "the in-place update failed after its journal marker (it is finished at the next commit or mount)" } else { "the swap failed (committed version unchanged)" };
            log!("[RED] save commit: {what} errno={}", e.errno);
            if !e.keep {
                let _ = t.remove_tree(&new);
            }
            return Commit::Failed;
        }
        let _ = t.remove_tree(&new);
        let since = if first_write != 0 { now_ns.saturating_sub(first_write) / 1000 } else { 0 };
        log!(
            "save commit: {} committed into {} ({} save writes so far; {} us, {since} us since the first write)",
            self.work.display(),
            self.commit.display(),
            self.writes.load(SeqCst),
            started.elapsed().as_micros()
        );
        Commit::Done
    }

    /// Makes the work folder again from the committed version. The work folder is replaced only once the
    /// copy exists; when any step fails it stays as it is, poisoned, and the next commit tries again.
    fn refuse(&self, t: &dyn Trees, poisoned: Errno, open_files: usize) {
        let torn = empty_files(&self.work);
        let re = sibling(&self.work, ".re");
        let recloned = clear(t, &re).and_then(|()| {
            if journal_pending(t, &self.commit) {
                return Err(libc::EIO);
            }
            t.clone_tree(&self.commit, &re).inspect_err(|_| {
                let _ = t.remove_tree(&re);
            })?;
            let swapped = t.rename_swap(&re, &self.work);
            if !matches!(swapped, Err(SwapError { keep: true, .. })) {
                let _ = t.remove_tree(&re);
            }
            swapped.map_err(|e| e.errno)
        });
        if let Err(e) = recloned {
            self.poison(poisoned);
            log!("[RED] save transaction: recloning the work directory failed errno={e} -- it is left as it is and stays tainted (the next commit is refused and tries again), the committed version is unchanged");
        }
        log!(
            "[RED] save commit refused: a save write failed in this transaction errno={poisoned} (0-byte files in the work directory: {}); the committed version is unchanged, the work directory {}{}",
            if torn.is_empty() { "none".to_string() } else { torn.join(" ") },
            if recloned.is_ok() { "was recloned from it" } else { "could not be recloned (see the line above)" },
            if open_files != 0 { "; [RED] save files are still open" } else { "" }
        );
    }
}

/// Record files cut to 0 bytes: the damage that would enter the save if it were committed as usual.
fn empty_files(work: &Path) -> Vec<String> {
    let list = |p: &Path| {
        let mut v: Vec<_> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.file_name()).filter(|n| !n.as_encoded_bytes().starts_with(b".")).collect();
        v.sort();
        v
    };
    let mut out = Vec::new();
    for sub in list(work) {
        for f in list(&work.join(&sub)) {
            if out.len() < 16 && std::fs::metadata(work.join(&sub).join(&f)).is_ok_and(|m| m.is_file() && m.len() == 0) {
                out.push(format!("{}/{}", sub.to_string_lossy(), f.to_string_lossy()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
