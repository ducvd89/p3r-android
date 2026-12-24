//! `b` is brought to `a`'s content in place, file by file, under a roll-forward journal, so that a kill,
//! a crash or a power cut leaves the old save or the new one, never a mix.
//!
//! Not an exchange of the two folders, even where the volume has one: it gives the save a new inode,
//! and a sync app watching it would go on watching the old one. And renaming a folder on shared storage
//! costs over a second.
//!
//! The journal, shared with the launcher's `SaveStore.java` (keep the two in step):
//! 1. `a` is complete and on the storage; the marker `b.pend1` holds `a`'s path.
//! 2. Stage 1 deletes from `b` what `a` lacks (or what `a/.dm-keep` does not list).
//! 3. `b.pend2` replaces `b.pend1`.
//! 4. Stage 2 renames `a`'s files over `b`'s; the marker goes. `a` is left as empty folders.

use super::*;
use std::collections::HashSet;

/// An old file moved aside, beside the one that takes its name.
const ASIDE: &str = ".dm-old-";
/// A marker being written.
const PART: &str = ".part";
/// The siblings of a save that a marker may name: a commit, a work folder's reclone, the launcher's restore.
const SOURCES: [&str; 3] = [".new", ".re", ".restore"];

#[derive(Debug)]
pub struct Failed {
    pub error: io::Error,
    /// The marker is in place: `a` must be kept for the roll-forward.
    pub journaled: bool,
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    s.into()
}

/// The folder part of a path, as written.
fn parent(p: &Path) -> &Path {
    let b = p.as_os_str().as_bytes();
    match b.iter().rposition(|&c| c == b'/') {
        Some(0) => Path::new("/"),
        Some(i) => Path::new(OsStr::from_bytes(&b[..i])),
        None => Path::new("."),
    }
}

/// `fsync`, where the volume has one for this kind of entry.
fn sync_one(p: &Path, dir: bool) -> io::Result<()> {
    let flags = libc::O_CLOEXEC | if dir { libc::O_DIRECTORY } else { 0 };
    let f = OpenOptions::new().read(true).custom_flags(flags).open(p)?;
    // libc's: std's `sync_all` is a much slower full-drive flush on a Mac, where the tests run.
    // SAFETY: an open descriptor.
    match check(unsafe { libc::fsync(f.as_raw_fd()) }) {
        Err(e) if !matches!(errno_of(&e), libc::EINVAL | libc::EROFS | libc::ENOSYS | libc::ENOTSUP) => Err(e),
        _ => Ok(()),
    }
}

/// Puts a tree on the storage, children before their folder. A fresh copy is only in the page cache:
/// without this a reboot seconds after a save can bring back the save's files empty.
fn sync_tree(p: &Path, files: bool) -> io::Result<()> {
    let st = fs::symlink_metadata(p)?;
    if st.is_dir() {
        for n in names(p)? {
            sync_tree(&p.join(n), files)?;
        }
        return sync_one(p, true);
    }
    if files && st.is_file() { sync_one(p, false) } else { Ok(()) }
}

/// A marker's creation or removal is on the storage before the stage it guards runs (FAT, exFAT and
/// shared storage may reorder folder entries).
fn sync_parent(b: &Path) {
    let _ = sync_one(parent(b), true);
}

/// The marker appears under its name only once it is whole and on the storage.
fn write_marker(m: &Path, a: &Path) -> io::Result<()> {
    let part = with_suffix(m, PART);
    let write = || {
        step();
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part)?;
        step();
        f.write_all(a.as_os_str().as_bytes())?;
        // SAFETY: an open descriptor.
        check(unsafe { libc::fsync(f.as_raw_fd()) })?;
        rename(&part, m)
    };
    let r = write();
    if r.is_err() {
        let _ = unlink(&part);
    }
    r
}

/// The list a delta copy keeps; `None` for a full copy.
fn load_keep(a: &Path) -> io::Result<Option<HashSet<Vec<u8>>>> {
    match fs::read(a.join(KEEP)) {
        Ok(v) => Ok(Some(v.split(|&c| c == 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec).collect())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Removes from `b` what `a` does not have.
fn stage1(a: &Path, b: &Path, keep: Option<&HashSet<Vec<u8>>>, rel: &Path) -> io::Result<()> {
    let list = match names(b) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    for name in list {
        let (pa, pb, rr) = (a.join(&name), b.join(&name), rel.join(&name));
        let Some(sb) = look(&pb)? else { continue };
        match keep {
            Some(k) => {
                let mut listed = rr.as_os_str().as_bytes().to_vec();
                if sb.is_dir() {
                    listed.push(b'/');
                }
                if !k.contains(&listed) {
                    rm_tree(&pb)?;
                } else if sb.is_dir() {
                    stage1(&pa, &pb, keep, &rr)?;
                }
            }
            None => match look(&pa)? {
                None => rm_tree(&pb)?,
                Some(sa) if sa.is_dir() && sb.is_dir() => stage1(&pa, &pb, keep, &rr)?,
                Some(sa) if sa.is_dir() != sb.is_dir() => rm_tree(&pb)?,
                Some(_) => {}
            },
        }
    }
    Ok(())
}

/// A file over a file in two renames, the old one aside first. Android's shared storage gives a file
/// renamed over another that one's time seconds later, so a new save would look as old as the one it
/// replaced; a rename onto a free name keeps the new file's time. A stop between the two renames leaves
/// `.pend2`, and stage 2 runs again.
fn replace(pa: &Path, pb: &Path, b: &Path, name: &OsStr) -> io::Result<()> {
    if !fs::symlink_metadata(pb).is_ok_and(|m| m.is_file()) {
        return rename(pa, pb);
    }
    let mut old = OsString::from(ASIDE);
    old.push(name);
    let old = b.join(old);
    rename(pb, &old)?;
    rename(pa, pb)?;
    let _ = unlink(&old);
    Ok(())
}

/// Gives folder `b` the attributes (its guest name) of `a`: those `a` lacks are removed.
fn dir_meta(a: &Path, b: &Path) {
    let has = xattr_names(a);
    if let Ok(c) = cpath(b) {
        for n in xattr_names(b).iter().filter(|n| !has.contains(n)) {
            // SAFETY: NUL-terminated strings.
            unsafe { lremove(c.as_ptr(), n.as_ptr()) };
        }
    }
    copy_xattrs(a, b);
}

/// Moves `a`'s files over `b`'s. Run again after a stop, it moves what is still in `a`.
fn stage2(a: &Path, b: &Path, top: bool) -> io::Result<()> {
    let list = match names(a) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    for name in list {
        if top && name == KEEP {
            continue;
        }
        let (pa, pb) = (a.join(&name), b.join(&name));
        let Some(sa) = look(&pa)? else { continue };
        let sb = look(&pb)?;
        if sa.is_dir() {
            if sb.is_some_and(|s| !s.is_dir()) {
                rm_tree(&pb)?;
            }
            match mkdir(&pb, sa.mode()) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
            let _ = fs::set_permissions(&pb, sa.permissions());
            dir_meta(&pa, &pb);
            stage2(&pa, &pb, false)?;
            step();
            let _ = fs::remove_dir(&pa);
        } else {
            if sb.is_some_and(|s| s.is_dir()) {
                rm_tree(&pb)?;
            }
            replace(&pa, &pb, b, &name)?;
        }
    }
    Ok(())
}

/// Clears what a stop left aside: the old file goes once its name holds the new one, and comes back
/// when its name is empty.
fn settle_dir(d: &Path) {
    for name in names(d).unwrap_or_default() {
        let p = d.join(&name);
        let Ok(st) = fs::symlink_metadata(&p) else { continue };
        if st.is_dir() {
            settle_dir(&p);
            continue;
        }
        let Some(rest) = name.as_bytes().strip_prefix(ASIDE.as_bytes()) else { continue };
        if rest.is_empty() || !st.is_file() {
            continue;
        }
        let q = d.join(OsStr::from_bytes(rest));
        match fs::symlink_metadata(&q) {
            Err(_) => match rename(&p, &q) {
                Ok(()) => log!("save swap: {} back to its name (its new version was missing)", p.display()),
                Err(e) => log!("[RED] save swap: {} could not go back to {} ({e})", p.display(), q.display()),
            },
            Ok(m) if m.is_file() => {
                let _ = unlink(&p);
            }
            Ok(_) => {}
        }
    }
}

/// Only with no journal left, so never before a recovery.
fn settle(b: &Path) {
    if !exists(&with_suffix(b, ".pend1")) && !exists(&with_suffix(b, ".pend2")) {
        settle_dir(b);
    }
}

/// Stage 2 runs only with `.pend1` gone from the storage: a `.pend1` left beside a stage 2 that has
/// emptied `a` would run stage 1 against the empty `a` at the next recovery and delete all of `b`.
fn apply(a: &Path, b: &Path, from_stage1: bool) -> io::Result<()> {
    let (m1, m2) = (with_suffix(b, ".pend1"), with_suffix(b, ".pend2"));
    if from_stage1 {
        let keep = load_keep(a)?;
        stage1(a, b, keep.as_ref(), Path::new(""))?;
        write_marker(&m2, a)?;
        sync_parent(b);
        unlink(&m1)?;
    } else {
        // A stop between writing .pend2 and removing .pend1 leaves both.
        match unlink(&m1) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    sync_parent(b);
    stage2(a, b, true)?;
    let _ = sync_tree(b, false);
    let _ = unlink(&m2);
    sync_parent(b);
    settle(b);
    Ok(())
}

pub fn rename_swap(a: &Path, b: &Path) -> Result<(), Failed> {
    let unchanged = |error| Failed { error, journaled: false };
    // `a`'s files are on the storage before anything points at them.
    sync_tree(a, true).map_err(unchanged)?;
    let m1 = with_suffix(b, ".pend1");
    if let Err(error) = write_marker(&m1, a) {
        // A marker that could not be written (a full disk) goes; if it stays, so must `a`.
        let journaled = matches!(unlink(&m1), Err(ref e) if e.kind() != io::ErrorKind::NotFound);
        return Err(Failed { error, journaled });
    }
    // From here on the commit is rolled forward, also after a crash.
    sync_parent(b);
    apply(a, b, true).map_err(|error| Failed { error, journaled: true })
}

/// Whether a marker of `b` may name `a`: only `b`'s own siblings `b.new` (a commit), `b.re` (a work
/// folder's reclone) and `b.restore` (the launcher's restore). The swap deletes from `b` what `a` lacks
/// and then deletes `a`, so a damaged marker naming another folder must never run.
fn marker_may_name(a: &Path, b: &Path) -> bool {
    let name = |p: &Path| p.as_os_str().as_bytes().rsplit(|&c| c == b'/').next().unwrap_or_default().to_vec();
    let (na, nb) = (name(a), name(b));
    let Some(ext) = na.strip_prefix(nb.as_slice()) else { return false };
    if !SOURCES.iter().any(|s| s.as_bytes() == ext) {
        return false;
    }
    matches!((fs::canonicalize(parent(a)), fs::canonicalize(parent(b))), (Ok(x), Ok(y)) if x == y)
}

/// Whether the text is a marker cut short: the start of one, but not all of it. A marker is whole on the
/// storage before its stage begins, so the stage of such a one never did. (Versions up to 1.1.5, and the
/// launcher, write a marker in place, where a power cut can leave this.)
fn cut_short(text: &[u8], b: &Path) -> bool {
    SOURCES.iter().any(|s| {
        let whole = with_suffix(b, s);
        whole.as_os_str().len() > text.len() && whole.as_os_str().as_bytes().starts_with(text)
    })
}

/// Whether there is a file anywhere below; what cannot be looked at counts as one.
fn has_files(a: &Path) -> bool {
    let Ok(dir) = fs::read_dir(a) else { return false };
    for e in dir {
        let Ok(e) = e else { return true };
        match fs::symlink_metadata(e.path()) {
            Ok(m) if m.is_dir() => {
                if has_files(&e.path()) {
                    return true;
                }
            }
            _ => return true,
        }
    }
    false
}

/// Before the save folder `b` is used: finishes a swap that was stopped. The rules are those of
/// `SaveStore.recover`. A refused journal leaves `b` and the marker as they are.
pub fn recover(b: &Path) {
    // `b.old` is what an earlier commit scheme left: back to `b` when `b` is missing, else dropped.
    let old = with_suffix(b, ".old");
    if exists(&old) {
        if exists(b) {
            let _ = rm_tree(&old);
        } else {
            let _ = rename(&old, b);
        }
    }
    for k in [2, 1] {
        let m = with_suffix(b, if k == 2 { ".pend2" } else { ".pend1" });
        let part = with_suffix(&m, PART);
        if exists(&part) {
            let _ = unlink(&part);
        }
        let Ok(f) = File::open(&m) else { continue };
        let mut text = Vec::new();
        if f.take(4095).read_to_end(&mut text).is_err() || text.is_empty() {
            // Written but empty: that stage had not started; the other marker may still hold the swap.
            let _ = unlink(&m);
            continue;
        }
        while text.last().is_some_and(|c| matches!(c, b'\n' | b'\r' | b' ')) {
            text.pop();
        }
        if let Some(n) = text.iter().position(|&c| c == 0) {
            text.truncate(n);
        }
        let a = PathBuf::from(OsString::from_vec(text));
        let (shown, save) = (m.display(), b.display());
        if !marker_may_name(&a, b) && cut_short(a.as_os_str().as_bytes(), b) {
            // As an empty one: the other marker may still hold the swap.
            log!("save swap journal {shown} is cut short: its stage had not started");
            let _ = unlink(&m);
            sync_parent(b);
            continue;
        }
        if !marker_may_name(&a, b) {
            log!("[RED] save swap journal {shown} names {}, not {save}.new / .re / .restore: refused, the save is left as it is", a.display());
            return;
        }
        if k == 1 && !is_dir(&a) {
            log!("[RED] save swap journal {shown} names {}, which is gone: stage 1 refused (it would empty the save), the save is left as it is", a.display());
            return;
        }
        if k == 1 && !has_files(&a) && has_files(b) {
            log!("[RED] save swap journal {shown} names {}, which holds no files while {save} does: stage 1 refused (it would empty the save); the marker and the empty folder go, the save stays", a.display());
            let _ = unlink(&m);
            sync_parent(b);
            let _ = rm_tree(&a);
            return;
        }
        match apply(&a, b, k == 1) {
            Ok(()) => {
                let _ = rm_tree(&a);
            }
            Err(e) => log!("[RED] save swap journal {shown} could not be finished ({e}); it is tried again"),
        }
        return;
    }
    settle(b);
}
