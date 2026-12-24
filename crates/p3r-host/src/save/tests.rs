//! The transaction over a model of the platform layer's tree operations and journal, stopped after every
//! step. The real journal is plat_android.c's.

use super::*;
use crate::nup::testing::TempDir;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};

const STOP: &str = "stopped here";

/// Every change to the storage is one step; a stop unwinds in the middle of the operation that reaches it.
struct Model {
    steps: Cell<u32>,
    stop_at: u32,
    /// Fails (rather than stops) the named operation.
    fail: Cell<&'static str>,
}
// SAFETY: a test uses its model from one thread.
unsafe impl Sync for Model {}

impl Model {
    fn new(stop_at: u32) -> Self {
        Model { steps: Cell::new(0), stop_at, fail: Cell::new("") }
    }
    fn step(&self) {
        let n = self.steps.get() + 1;
        self.steps.set(n);
        if n == self.stop_at {
            std::panic::resume_unwind(Box::new(STOP));
        }
    }
    fn failing(&self, what: &str) -> Result<(), Errno> {
        if self.fail.get() == what { Err(libc::ENOSPC) } else { Ok(()) }
    }
    fn copy(&self, from: &Path, to: &Path) {
        self.step();
        let _ = fs::create_dir(to);
        for e in fs::read_dir(from).unwrap().flatten() {
            let dst = to.join(e.file_name());
            if e.path().is_dir() {
                self.copy(&e.path(), &dst);
            } else {
                // half a file, then the whole: a stop leaves a torn copy
                let data = fs::read(e.path()).unwrap();
                self.step();
                fs::write(&dst, &data[..data.len() / 2]).unwrap();
                self.step();
                fs::write(&dst, data).unwrap();
            }
        }
    }
    fn apply(&self, a: &Path, b: &Path, first: bool) {
        let (m1, m2) = (sibling(b, ".pend1"), sibling(b, ".pend2"));
        if first {
            for e in fs::read_dir(b).unwrap().flatten() {
                if !a.join(e.file_name()).exists() {
                    self.step();
                    if e.path().is_dir() { fs::remove_dir_all(e.path()).unwrap() } else { fs::remove_file(e.path()).unwrap() }
                }
            }
            self.step();
            fs::write(&m2, a.as_os_str().as_encoded_bytes()).unwrap();
            self.step();
            fs::remove_file(&m1).unwrap();
        } else if m1.exists() {
            // a stop between the two markers
            self.step();
            fs::remove_file(&m1).unwrap();
        }
        self.merge(a, b);
        self.step();
        fs::remove_file(&m2).unwrap();
    }
    fn merge(&self, a: &Path, b: &Path) {
        for e in fs::read_dir(a).into_iter().flatten().flatten() {
            let dst = b.join(e.file_name());
            self.step();
            if e.path().is_dir() {
                let _ = fs::create_dir(&dst);
                self.merge(&e.path(), &dst);
            } else {
                fs::rename(e.path(), dst).unwrap();
            }
        }
    }
}

impl Trees for Model {
    fn clone_tree(&self, from: &Path, to: &Path) -> Result<(), Errno> {
        self.failing("clone")?;
        self.copy(from, to);
        Ok(())
    }
    fn clone_changed(&self, from: &Path, _base: &Path, to: &Path) -> Result<(), Errno> {
        self.failing("changed")?;
        self.copy(from, to);
        Ok(())
    }
    fn update_tree(&self, from: &Path, to: &Path) -> Result<(), Errno> {
        self.failing("update")?;
        self.step();
        fs::remove_dir_all(to).unwrap();
        self.copy(from, to);
        Ok(())
    }
    fn rename_swap(&self, a: &Path, b: &Path) -> Result<(), SwapError> {
        self.failing("swap").map_err(|errno| SwapError { errno, keep: false })?;
        self.step();
        fs::write(sibling(b, ".pend1"), a.as_os_str().as_encoded_bytes()).unwrap();
        if self.fail.get() == "swap-late" {
            return Err(SwapError { errno: libc::ENOSPC, keep: true });
        }
        self.apply(a, b, true);
        Ok(())
    }
    fn swap_recover(&self, b: &Path) {
        if self.fail.get() == "swap-late" {
            return;
        }
        for k in [2, 1] {
            let marker = sibling(b, &format!(".pend{k}"));
            let Ok(a) = fs::read(&marker) else { continue };
            if a.is_empty() {
                self.step();
                fs::remove_file(marker).unwrap();
                continue;
            }
            let a = PathBuf::from(OsString::from_vec(a));
            self.apply(&a, b, k == 1);
            self.step();
            let _ = fs::remove_dir_all(a);
            return;
        }
    }
    fn remove_tree(&self, p: &Path) -> Result<(), Errno> {
        self.failing("remove")?;
        // part of it first
        for e in fs::read_dir(p).map_err(|e| errno_of(&e))?.flatten() {
            self.step();
            if e.path().is_dir() { fs::remove_dir_all(e.path()).unwrap() } else { fs::remove_file(e.path()).unwrap() }
        }
        self.step();
        fs::remove_dir(p).map_err(|e| errno_of(&e))
    }
    fn remove_file(&self, p: &Path) {
        if fs::remove_file(p).is_ok() {
            self.step();
        }
    }
    fn make_dir(&self, p: &Path) {
        if fs::create_dir(p).is_ok() {
            self.step();
        }
    }
}

type Tree = BTreeMap<String, String>;

fn tree(dir: &Path) -> Tree {
    fn walk(root: &Path, p: &Path, out: &mut Tree) {
        for e in fs::read_dir(p).into_iter().flatten().flatten() {
            let name = e.path().strip_prefix(root).unwrap().display().to_string();
            if e.path().is_dir() {
                out.insert(name + "/", String::new());
                walk(root, &e.path(), out);
            } else {
                out.insert(name, fs::read_to_string(e.path()).unwrap());
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, dir, &mut out);
    out
}

fn fill(dir: &Path, files: &[(&str, &str)]) {
    for (p, c) in files {
        let p = dir.join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }
}

const OLD: &[(&str, &str)] = &[("Data01/save.dat", "old one"), ("Data02/save.dat", "old two"), ("system.dat", "old system")];

/// What the game does between two commits.
fn play(work: &Path) {
    fill(work, &[("Data01/save.dat", "new one, longer"), ("Data03/save.dat", "new three"), ("system.dat", "new system")]);
    fs::remove_dir_all(work.join("Data02")).unwrap();
}

fn new_tree(t: &TempDir) -> Tree {
    let d = t.0.join("expected");
    fill(&d, OLD);
    play(&d);
    tree(&d)
}

fn old_tree(t: &TempDir) -> Tree {
    let d = t.0.join("before");
    fill(&d, OLD);
    tree(&d)
}

fn stopped<T>(f: impl FnOnce() -> T) -> bool {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(_) => false,
        Err(e) => {
            assert_eq!(e.downcast_ref::<&str>(), Some(&STOP), "a real failure");
            true
        }
    }
}

/// A save with OLD committed, mounted, and played on.
fn played(t: &TempDir) -> (PathBuf, Txn) {
    let dir = t.0.join("save");
    let _ = fs::remove_dir_all(&t.0);
    fill(&dir, OLD);
    let txn = open(&Model::new(0), &dir).unwrap();
    assert_eq!(tree(&txn.work), tree(&dir));
    play(&txn.work);
    (dir, txn)
}

/// Mounts after a stop, stopping the recovery itself at every step, and returns the save.
fn recover(dir: &Path) -> Tree {
    for stop in 1.. {
        let m = Model::new(stop);
        let mut got = None;
        if !stopped(|| got = Some(open(&m, dir).unwrap())) {
            let txn = got.unwrap();
            let committed = tree(dir);
            assert_eq!(tree(&txn.work), committed, "the work copy is the committed version");
            for s in [".new", ".pend1", ".pend2", ".work.re"] {
                assert!(!sibling(dir, s).exists(), "{s} left");
            }
            return committed;
        }
    }
    unreachable!()
}

#[test]
fn a_commit_changes_the_save_and_nothing_else_does() {
    let t = TempDir::new("save");
    let (dir, txn) = played(&t);
    assert_eq!(tree(&dir), {
        let d = t.0.join("before");
        fill(&d, OLD);
        tree(&d)
    });
    let m = Model::new(0);
    assert_eq!(txn.commit(&m, 0, 0), Commit::Done);
    assert_eq!(tree(&dir), new_tree(&t));
    assert!(!sibling(&dir, ".new").exists());
    // uncommitted writes go at the next mount
    fill(&txn.work, &[("system.dat", "never committed")]);
    assert_eq!(recover(&dir), new_tree(&t));
}

#[test]
fn a_stop_after_any_step_of_a_commit_leaves_the_old_or_the_new_save() {
    let t = TempDir::new("savestop");
    let (old, new) = (old_tree(&t), new_tree(&t));
    let keep = TempDir::new("savestop-run");
    let (mut saw_old, mut saw_new) = (0, 0);
    for stop in 1.. {
        let (dir, txn) = played(&keep);
        let m = Model::new(stop);
        let was_stopped = stopped(|| assert_eq!(txn.commit(&m, 0, 0), Commit::Done));
        let got = recover(&dir);
        if got == old {
            saw_old += 1;
        } else {
            assert_eq!(got, new, "stop {stop}: neither version");
            saw_new += 1;
        }
        if !was_stopped {
            break;
        }
    }
    assert!(saw_old > 5 && saw_new > 5, "{saw_old} {saw_new}");
}

#[test]
fn a_stop_after_any_step_of_a_mount_keeps_the_save() {
    let t = TempDir::new("savemount");
    for stop in 1.. {
        let _ = fs::remove_dir_all(&t.0);
        let dir = t.0.join("save");
        fill(&dir, OLD);
        let old = tree(&dir);
        // leftovers of an earlier run
        fill(&sibling(&dir, ".work"), &[("junk", "x")]);
        fill(&sibling(&dir, ".new"), &[("junk", "y")]);
        fill(&sibling(&dir, ".work.re"), &[("junk", "z")]);
        let m = Model::new(stop);
        let was_stopped = stopped(|| drop(open(&m, &dir)));
        assert_eq!(recover(&dir), old, "stop {stop}");
        if !was_stopped {
            break;
        }
    }
}

#[test]
fn a_failed_write_refuses_the_commit_and_drops_what_was_written() {
    let t = TempDir::new("savepoison");
    let run = TempDir::new("savepoison-run");
    let (old, new) = (old_tree(&t), new_tree(&t));
    let (dir, txn) = played(&run);
    fill(&txn.work, &[("Data01/save.dat", "")]);
    assert_eq!(empty_files(&txn.work), ["Data01/save.dat"]);
    txn.poison(libc::ENOSPC);
    txn.poison(libc::EIO);
    let m = Model::new(0);
    // a reclone that fails leaves the work folder, still tainted
    for what in ["clone", "swap", "remove"] {
        fill(&sibling(&txn.work, ".re"), &[("junk", "x")]);
        m.fail.set(what);
        assert_eq!(txn.commit(&m, 0, 0), Commit::Refused(libc::ENOSPC), "{what}");
        assert_eq!(tree(&dir), old);
        assert_ne!(tree(&txn.work), old);
    }
    m.fail.set("");
    assert_eq!(txn.commit(&m, 0, 1), Commit::Refused(libc::ENOSPC));
    assert_eq!(tree(&txn.work), old);
    assert_eq!(tree(&dir), old);
    assert!(!sibling(&txn.work, ".re").exists());
    // and the next commit is an ordinary one
    play(&txn.work);
    assert_eq!(txn.commit(&m, 0, 0), Commit::Done);
    assert_eq!(tree(&dir), new);

    // a stop anywhere in a refused commit keeps the committed version
    for stop in 1.. {
        let (dir, txn) = played(&run);
        txn.poison(libc::EIO);
        let m = Model::new(stop);
        let was_stopped = stopped(|| assert_eq!(txn.commit(&m, 0, 0), Commit::Refused(libc::EIO)));
        assert_eq!(recover(&dir), old, "stop {stop}");
        if !was_stopped {
            break;
        }
    }
}

#[test]
fn failures_leave_the_committed_version_or_a_journal_that_finishes_it() {
    let t = TempDir::new("savefail");
    let run = TempDir::new("savefail-run");
    let (old, new) = (old_tree(&t), new_tree(&t));
    for what in ["changed", "swap"] {
        let (dir, txn) = played(&run);
        let m = Model::new(0);
        m.fail.set(what);
        assert_eq!(txn.commit(&m, 0, 0), Commit::Failed, "{what}");
        assert_eq!(tree(&dir), old);
        assert!(!sibling(&dir, ".new").exists());
        m.fail.set("");
        assert_eq!(txn.commit(&m, 0, 0), Commit::Done);
        assert_eq!(tree(&dir), new);
    }
    // failed after the marker: .new stays, later commits wait for the journal, a mount keeps both
    let (dir, txn) = played(&run);
    let m = Model::new(0);
    m.fail.set("swap-late");
    assert_eq!(txn.commit(&m, 0, 0), Commit::Failed);
    assert!(sibling(&dir, ".new").exists() && sibling(&dir, ".pend1").exists());
    assert_eq!(txn.commit(&m, 0, 0), Commit::Failed);
    assert_eq!(open(&m, &dir).err().unwrap().errno, libc::EIO);
    assert!(sibling(&dir, ".new").exists() && sibling(&dir, ".pend1").exists());
    assert_eq!(recover(&dir), new);
}

#[test]
fn a_work_folder_that_cannot_be_made_is_reported() {
    let t = TempDir::new("savenowork");
    let dir = t.0.join("save");
    fill(&dir, OLD);
    let m = Model::new(0);
    m.fail.set("clone");
    assert_eq!(open(&m, &dir).err().unwrap().errno, libc::ENOSPC);
    fill(&sibling(&dir, ".work"), &[("junk", "x")]);
    m.fail.set("remove");
    fill(&sibling(&dir, ".new"), &[("junk", "x")]);
    assert_eq!(open(&m, &dir).err().unwrap().errno, libc::ENOSPC);
    // an update that fails falls back to a fresh copy
    m.fail.set("update");
    let txn = open(&m, &dir).unwrap();
    assert_eq!(tree(&txn.work), tree(&dir));
}
