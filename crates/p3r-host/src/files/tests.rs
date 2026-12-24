//! The save swap stopped before each change it makes, in the commit and again in the recovery: the save
//! must come out as the old version or the new one, whole.

use super::swap::{recover, rename_swap};
use super::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

thread_local! {
    static LEFT: Cell<u32> = const { Cell::new(u32::MAX) };
}

struct Stopped;

/// A panic runs no clean-up of the code under test, which is what a killed process leaves behind.
pub fn stop_here() {
    LEFT.with(|c| match c.get() {
        u32::MAX => {}
        0 => {
            c.set(u32::MAX);
            std::panic::resume_unwind(Box::new(Stopped));
        }
        n => c.set(n - 1),
    });
}

/// Runs `f`, stopping before its change number `at` (from 0). True when it stopped.
fn stopped_at(at: u32, f: impl FnOnce()) -> bool {
    LEFT.set(at);
    let r = catch_unwind(AssertUnwindSafe(f));
    LEFT.set(u32::MAX);
    match r {
        Ok(()) => false,
        Err(e) if e.is::<Stopped>() => true,
        Err(e) => std::panic::resume_unwind(e),
    }
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("p3r-files-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
    fn join(&self, s: &str) -> PathBuf {
        self.0.join(s)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GUEST_NAME: &CStr = c"user.dm.name";

fn put(root: &Path, rel: &str, data: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

fn name_it(p: &Path, v: &str) {
    let c = cpath(p).unwrap();
    // SAFETY: NUL-terminated strings and `v`'s own length.
    let r = unsafe { lset(c.as_ptr(), GUEST_NAME.as_ptr(), v.as_ptr(), v.len()) };
    assert_eq!(r, 0, "this volume keeps no attributes: {}", io::Error::last_os_error());
}

fn old_save(root: &Path) {
    put(root, "same", "unchanged");
    put(root, "changed", "old data");
    put(root, "gone", "x");
    put(root, "gonedir/f", "x");
    put(root, "becomes_dir", "was a file");
    put(root, "becomes_file/inner", "was a folder");
    put(root, "sub/deep/changed", "old");
    put(root, "sub/deep/same", "same");
    put(root, "keptdir/same", "same");
    name_it(&root.join("keptdir"), "old name");
    name_it(&root.join("changed"), "Changed");
}

fn new_save(root: &Path) {
    put(root, "same", "unchanged");
    put(root, "changed", "new data, longer");
    put(root, "added", "a");
    put(root, "addeddir/inner/f", "a");
    put(root, "becomes_dir/inner", "now a folder");
    put(root, "becomes_file", "now a file");
    put(root, "sub/deep/changed", "new");
    put(root, "sub/deep/same", "same");
    put(root, "keptdir/same", "same");
    fs::create_dir_all(root.join("empty")).unwrap();
    name_it(&root.join("keptdir"), "new name");
    name_it(&root.join("changed"), "Changed");
}

type Tree = BTreeMap<PathBuf, (Vec<u8>, Option<Vec<u8>>)>;

/// Every entry: its bytes (a folder's and a link's marked apart) and its guest name.
fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, rel: &Path, out: &mut Tree) {
        for n in names(&root.join(rel)).unwrap() {
            let r = rel.join(n);
            let p = root.join(&r);
            let m = fs::symlink_metadata(&p).unwrap();
            let data = if m.is_dir() {
                b"<dir>".to_vec()
            } else if m.is_symlink() {
                fs::read_link(&p).unwrap().into_os_string().into_vec()
            } else {
                fs::read(&p).unwrap()
            };
            out.insert(r.clone(), (data, xattr_value(&p, GUEST_NAME)));
            if m.is_dir() {
                walk(root, &r, out);
            }
        }
    }
    let mut out = Tree::new();
    walk(root, Path::new(""), &mut out);
    out
}

fn expected() -> (Tree, Tree) {
    let t = Temp::new();
    old_save(&t.join("old"));
    new_save(&t.join("new"));
    (tree(&t.join("old")), tree(&t.join("new")))
}

/// The save folder `save` with the old content, and `save.new` as a commit makes it.
fn setup(delta: bool) -> (Temp, PathBuf, PathBuf) {
    let t = Temp::new();
    let (b, a, work) = (t.join("save"), t.join("save.new"), t.join("save.work"));
    old_save(&b);
    if delta {
        new_save(&work);
        fs::create_dir(&a).unwrap();
        clone_delta(&work, &b, &a).unwrap();
    } else {
        new_save(&a);
    }
    (t, a, b)
}

fn no_journal(t: &Temp, b: &Path) {
    for s in ["save.pend1", "save.pend2"] {
        assert!(!exists(&t.join(s)), "{s} left");
    }
    assert!(tree(b).keys().all(|p| !p.to_string_lossy().contains(".dm-")), "working files left in the save");
}

#[test]
fn swap_brings_the_save_to_the_new_version() {
    let (old, new) = expected();
    assert_ne!(old, new);
    for delta in [false, true] {
        let (t, a, b) = setup(delta);
        rename_swap(&a, &b).unwrap();
        assert_eq!(tree(&b), new, "delta {delta}");
        no_journal(&t, &b);
        assert!(!holds_files(&a), "delta {delta}: files left behind");
    }
}

/// Whether `a` still holds anything but the delta's list and empty folders.
fn holds_files(a: &Path) -> bool {
    tree(a).iter().any(|(p, (d, _))| d != b"<dir>" && p != Path::new(KEEP))
}

#[test]
fn delta_holds_only_what_changed() {
    let (_t, a, _b) = setup(true);
    let t = tree(&a);
    for p in ["changed", "added", "addeddir/inner/f", "becomes_dir/inner", "becomes_file", "sub/deep/changed"] {
        assert!(t.contains_key(Path::new(p)), "{p}");
    }
    for p in ["same", "sub/deep/same", "keptdir/same", "gone"] {
        assert!(!t.contains_key(Path::new(p)), "{p}");
    }
    let keep = fs::read(a.join(KEEP)).unwrap();
    let listed: Vec<&[u8]> = keep.split(|&c| c == 0).collect();
    assert!(listed.contains(&&b"same"[..]) && listed.contains(&&b"sub/deep/"[..]) && !listed.contains(&&b"gone"[..]));
}

#[test]
fn a_stop_anywhere_leaves_the_old_save_or_the_new_one() {
    let (old, new) = expected();
    for delta in [false, true] {
        let mut committed = false;
        for at in 0.. {
            let (t, a, b) = setup(delta);
            let stopped = stopped_at(at, || rename_swap(&a, &b).unwrap());
            if !stopped {
                assert!(at > 20, "only {at} stop points");
                assert_eq!(tree(&b), new);
                break;
            }
            recover(&b);
            let got = tree(&b);
            assert!(got == old || got == new, "delta {delta}, stop {at}: a mix {got:?}");
            // Once a stop leaves enough to finish the commit, every later stop does too.
            assert!(!committed || got == new, "delta {delta}, stop {at}: back to the old save");
            committed = got == new;
            no_journal(&t, &b);
        }
        assert!(committed);
    }
}

#[test]
fn a_stop_in_the_recovery_too() {
    let (old, new) = expected();
    for delta in [false, true] {
        for at in 0.. {
            let mut any = false;
            for again in 0.. {
                let (t, a, b) = setup(delta);
                any = stopped_at(at, || rename_swap(&a, &b).unwrap());
                if !any {
                    break;
                }
                let stopped = stopped_at(again, || recover(&b));
                if stopped {
                    recover(&b);
                }
                let got = tree(&b);
                assert!(got == old || got == new, "delta {delta}, stops {at} then {again}: a mix {got:?}");
                no_journal(&t, &b);
                if !stopped {
                    break;
                }
            }
            if !any {
                break;
            }
        }
    }
}

#[test]
fn journals_that_must_not_run() {
    let (old, _) = expected();
    let t = Temp::new();
    let b = t.join("save");
    old_save(&b);
    // A folder that is not one of the save's own siblings.
    let other = t.join("other");
    put(&other, "x", "x");
    for m in ["save.pend1", "save.pend2"] {
        fs::write(t.join(m), other.as_os_str().as_bytes()).unwrap();
        recover(&b);
        assert_eq!(tree(&b), old);
        assert!(exists(&t.join(m)), "{m} is left for a look");
        fs::remove_file(t.join(m)).unwrap();
    }
    // Stage 1 against a folder that is gone would empty the save.
    let a = t.join("save.new");
    fs::write(t.join("save.pend1"), a.as_os_str().as_bytes()).unwrap();
    recover(&b);
    assert_eq!(tree(&b), old);
    assert!(exists(&t.join("save.pend1")));
    // ... and against one that holds no file: marker and folder go.
    fs::create_dir_all(a.join("sub")).unwrap();
    recover(&b);
    assert_eq!(tree(&b), old);
    assert!(!exists(&t.join("save.pend1")) && !exists(&a));
    // An empty marker means nothing had started.
    fs::write(t.join("save.pend1"), b"").unwrap();
    recover(&b);
    assert_eq!(tree(&b), old);
    assert!(!exists(&t.join("save.pend1")));
}

/// A journal as the launcher's `SaveStore.java` writes it, with a trailing newline, for a restore.
#[test]
fn a_marker_cut_short_is_a_stage_that_never_began() {
    let (old, new) = expected();
    for cut in [0, 1, 5] {
        // stage 1 had not begun: the old save stays, and the next commit works
        let (t, a, b) = setup(false);
        let whole = a.as_os_str().as_bytes().to_vec();
        fs::write(t.join("save.pend1"), &whole[..whole.len() - 1 - cut]).unwrap();
        recover(&b);
        no_journal(&t, &b);
        assert_eq!(tree(&b), old);
        rename_swap(&a, &b).unwrap();
        assert_eq!(tree(&b), new);
        // stage 2 had not begun: stage 1's marker is there, and the swap goes on to the new save
        let (t, a, b) = setup(false);
        fs::write(t.join("save.pend1"), a.as_os_str().as_bytes()).unwrap();
        fs::write(t.join("save.pend2"), &whole[..cut]).unwrap();
        recover(&b);
        no_journal(&t, &b);
        assert_eq!(tree(&b), new);
    }
    // as many bytes as it should have, but never written: a file system can leave zeros
    let (t, a, b) = setup(false);
    fs::write(t.join("save.pend1"), vec![0; a.as_os_str().len()]).unwrap();
    recover(&b);
    no_journal(&t, &b);
    assert_eq!(tree(&b), old);
}

#[test]
fn recovers_a_restore_journal() {
    let (_, new) = expected();
    let t = Temp::new();
    let (b, a) = (t.join("save"), t.join("save.restore"));
    old_save(&b);
    new_save(&a);
    let mut line = a.clone().into_os_string().into_vec();
    line.push(b'\n');
    fs::write(t.join("save.pend1"), line).unwrap();
    recover(&b);
    assert_eq!(tree(&b), new);
    assert!(!exists(&a));
}

#[test]
fn a_missing_save_comes_back_from_old_and_from_aside() {
    let (old, _) = expected();
    let t = Temp::new();
    let b = t.join("save");
    old_save(&t.join("save.old"));
    recover(&b);
    assert_eq!(tree(&b), old);
    fs::rename(b.join("sub/deep/changed"), b.join("sub/deep/.dm-old-changed")).unwrap();
    put(&b, ".dm-old-same", "stale");
    recover(&b);
    assert_eq!(tree(&b), old);
}

#[test]
fn a_swap_that_cannot_start_leaves_the_save() {
    let (old, _) = expected();
    let t = Temp::new();
    let b = t.join("save");
    old_save(&b);
    let e = rename_swap(&t.join("save.new"), &b).unwrap_err();
    assert!(!e.journaled);
    assert_eq!(e.error.raw_os_error(), Some(libc::ENOENT));
    assert_eq!(tree(&b), old);
}

#[test]
fn copy_and_update_trees() {
    let (old, new) = expected();
    let t = Temp::new();
    let (from, to, up) = (t.join("from"), t.join("to"), t.join("up"));
    new_save(&from);
    symlink("same", from.join("link")).unwrap();
    old_save(&up);
    let when = fs::metadata(from.join("same")).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    clone_tree(&from, &to).unwrap();
    let mut with_link = new.clone();
    with_link.insert("link".into(), (b"same".to_vec(), None));
    assert_eq!(tree(&to), with_link);
    assert_eq!(fs::metadata(to.join("same")).unwrap().modified().unwrap(), when, "times are kept");
    assert_eq!(clone_tree(&from, &to).unwrap_err().kind(), io::ErrorKind::AlreadyExists);

    assert_eq!(tree(&up), old);
    update_tree(&from, &up).unwrap();
    assert_eq!(tree(&up), with_link);
    assert_eq!(update_tree(&from, &t.join("none")).unwrap_err().raw_os_error(), Some(libc::ENOENT));

    // A commit's full copy: an unchanged file keeps its time, a changed one gets the time of the copy.
    let (base, full) = (t.join("base"), t.join("full"));
    clone_tree(&from, &base).unwrap();
    fs::write(from.join("changed"), "again").unwrap();
    let stale = fs::metadata(base.join("changed")).unwrap().modified().unwrap();
    File::options().write(true).open(from.join("changed")).unwrap().set_modified(stale).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    clone_from(&from, Some(&base), &full).unwrap();
    assert_eq!(fs::metadata(full.join("same")).unwrap().modified().unwrap(), when);
    assert!(fs::metadata(full.join("changed")).unwrap().modified().unwrap() > stale);
}

#[test]
fn c_abi_reports_errno() {
    let t = Temp::new();
    let p = cpath(&t.join("missing")).unwrap();
    let q = cpath(&t.join("copy")).unwrap();
    // SAFETY: NUL-terminated paths.
    unsafe {
        assert_eq!(plat_clone_tree(p.as_ptr(), q.as_ptr()), -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ENOENT));
        let d = cpath(&t.0).unwrap();
        let mut buf = [0u8; 16];
        assert_eq!(plat_setxattr(d.as_ptr(), c"dm.name".as_ptr(), b"Save".as_ptr(), 4), 0);
        assert_eq!(plat_getxattr(d.as_ptr(), c"dm.name".as_ptr(), buf.as_mut_ptr(), 16), 4);
        assert_eq!(&buf[..4], b"Save");
        assert_eq!(plat_removexattr(d.as_ptr(), c"dm.name".as_ptr()), 0);
        assert_eq!(plat_getxattr(d.as_ptr(), c"dm.name".as_ptr(), buf.as_mut_ptr(), 16), -1);
    }
}
