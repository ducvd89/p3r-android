//! Files: whole-tree copies for the save transactions, the in-place swap that commits them ([`swap`]),
//! and extended attributes (a save entry's guest name is one). The C ABI is `plat/plat.h`'s.
//!
//! The player's saves go through here. Every failure is reported; nothing is skipped in silence.

pub mod swap;
#[cfg(test)]
mod tests;

use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};

/// What a delta copy keeps of the old tree: NUL-terminated relative paths, folders with a trailing `/`.
const KEEP: &str = ".dm-keep";

/// Called before each change to a tree that a commit or recovery makes. In tests it can stop there, as
/// a killed process would.
fn step() {
    #[cfg(test)]
    tests::stop_here();
}

fn errno_of(e: &io::Error) -> c_int {
    e.raw_os_error().unwrap_or(libc::EIO)
}

fn set_errno(v: c_int) {
    // SAFETY: the address of this thread's errno.
    unsafe {
        #[cfg(target_os = "android")]
        let p = libc::__errno();
        #[cfg(target_vendor = "apple")]
        let p = libc::__error();
        #[cfg(all(not(target_os = "android"), not(target_vendor = "apple")))]
        let p = libc::__errno_location();
        *p = v;
    }
}

fn cpath(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

fn check(r: c_int) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// The names in a folder. A read error is an error: a partial list would let a commit delete files.
fn names(dir: &Path) -> io::Result<Vec<OsString>> {
    fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect()
}

/// `lstat`, with "not there" told apart from "could not look".
fn look(p: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if matches!(errno_of(&e), libc::ENOENT | libc::ENOTDIR) => Ok(None),
        Err(e) => Err(e),
    }
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn is_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn rename(a: &Path, b: &Path) -> io::Result<()> {
    step();
    fs::rename(a, b)
}

fn unlink(p: &Path) -> io::Result<()> {
    step();
    fs::remove_file(p)
}

/// Removes a file, a link or a whole folder. Links are not followed.
fn rm_tree(p: &Path) -> io::Result<()> {
    step();
    if fs::symlink_metadata(p)?.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }
}

fn mkdir(p: &Path, mode: u32) -> io::Result<()> {
    step();
    DirBuilder::new().mode(mode & 0o7777).create(p)
}

// ---- extended attributes, of the path itself (never followed) ----

unsafe fn lget(path: *const c_char, name: *const c_char, buf: *mut u8, n: usize) -> isize {
    #[cfg(target_vendor = "apple")]
    return libc::getxattr(path, name, buf.cast(), n, 0, libc::XATTR_NOFOLLOW);
    #[cfg(not(target_vendor = "apple"))]
    return libc::lgetxattr(path, name, buf.cast(), n);
}

unsafe fn lset(path: *const c_char, name: *const c_char, v: *const u8, n: usize) -> c_int {
    #[cfg(target_vendor = "apple")]
    return libc::setxattr(path, name, v.cast(), n, 0, libc::XATTR_NOFOLLOW);
    #[cfg(not(target_vendor = "apple"))]
    return libc::lsetxattr(path, name, v.cast(), n, 0);
}

unsafe fn lremove(path: *const c_char, name: *const c_char) -> c_int {
    #[cfg(target_vendor = "apple")]
    return libc::removexattr(path, name, libc::XATTR_NOFOLLOW);
    #[cfg(not(target_vendor = "apple"))]
    return libc::lremovexattr(path, name);
}

unsafe fn llist(path: *const c_char, buf: *mut u8, n: usize) -> isize {
    #[cfg(target_vendor = "apple")]
    return libc::listxattr(path, buf.cast(), n, libc::XATTR_NOFOLLOW);
    #[cfg(not(target_vendor = "apple"))]
    return libc::llistxattr(path, buf.cast(), n);
}

/// The attribute names, as the system lists them. None where the volume has no attributes.
fn xattr_names(p: &Path) -> Vec<CString> {
    let Ok(c) = cpath(p) else { return Vec::new() };
    let mut buf = vec![0u8; 4096];
    // SAFETY: a NUL-terminated path and a buffer of the length given.
    let n = unsafe { llist(c.as_ptr(), buf.as_mut_ptr(), buf.len()) };
    let Ok(n) = usize::try_from(n) else { return Vec::new() };
    buf[..n].split(|&b| b == 0).filter(|s| !s.is_empty()).filter_map(|s| CString::new(s).ok()).collect()
}

fn xattr_value(p: &Path, name: &CStr) -> Option<Vec<u8>> {
    let c = cpath(p).ok()?;
    let mut buf = vec![0u8; 4096];
    // SAFETY: NUL-terminated strings and a buffer of the length given.
    let n = unsafe { lget(c.as_ptr(), name.as_ptr(), buf.as_mut_ptr(), buf.len()) };
    buf.truncate(usize::try_from(n).ok()?);
    Some(buf)
}

/// Best effort: shared storage keeps no attributes.
fn copy_xattrs(from: &Path, to: &Path) {
    let Ok(t) = cpath(to) else { return };
    for name in xattr_names(from) {
        if let Some(v) = xattr_value(from, &name) {
            // SAFETY: NUL-terminated strings and `v`'s own length.
            unsafe { lset(t.as_ptr(), name.as_ptr(), v.as_ptr(), v.len()) };
        }
    }
}

fn xattrs_same(x: &Path, y: &Path) -> bool {
    let (a, b) = (xattr_names(x), xattr_names(y));
    a == b && a.iter().all(|n| xattr_value(x, n) == xattr_value(y, n))
}

// ---- comparing and copying ----

/// Fills `buf` as far as the file goes.
fn fill(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// False when either cannot be read.
fn content_same(x: &Path, y: &Path) -> bool {
    let (Ok(mut x), Ok(mut y)) = (File::open(x), File::open(y)) else { return false };
    let (mut a, mut b) = (vec![0u8; 1 << 18], vec![0u8; 1 << 18]);
    loop {
        let (Ok(k), Ok(l)) = (fill(&mut x, &mut a), fill(&mut y, &mut b)) else { return false };
        if a[..k] != b[..l] {
            return false;
        }
        if k == 0 {
            return true;
        }
    }
}

/// Same kind, and for a file the same size, mode, attributes and bytes. Times are not compared.
fn file_same(x: &Path, sx: &Metadata, y: &Path) -> bool {
    let Ok(sy) = fs::symlink_metadata(y) else { return false };
    if sx.file_type() != sy.file_type() {
        return false;
    }
    if sx.file_type().is_symlink() {
        return matches!((fs::read_link(x), fs::read_link(y)), (Ok(a), Ok(b)) if a == b);
    }
    sx.len() == sy.len() && sx.mode() & 0o7777 == sy.mode() & 0o7777 && xattrs_same(x, y) && content_same(x, y)
}

fn times_of(m: &Metadata) -> [libc::timespec; 2] {
    let t = |s: i64, n: i64| libc::timespec { tv_sec: s as libc::time_t, tv_nsec: n as _ };
    [t(m.atime(), m.atime_nsec()), t(m.mtime(), m.mtime_nsec())]
}

/// Copies one file to a path that must not exist, with the source's mode and, with `times`, its times.
fn copy_file(from: &Path, to: &Path, st: &Metadata, times: bool) -> io::Result<()> {
    let mut input = File::open(from)?;
    step();
    let mut out = OpenOptions::new().write(true).create_new(true).mode(st.mode() & 0o7777).open(to)?;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = fill(&mut input, &mut buf)?;
        if n == 0 {
            break;
        }
        step();
        out.write_all(&buf[..n])?;
    }
    if times {
        // SAFETY: an open descriptor and two timespecs. A volume that keeps no times is no failure.
        unsafe { libc::futimens(out.as_raw_fd(), times_of(st).as_ptr()) };
    }
    Ok(())
}

fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    step();
    symlink(target, to)
}

/// Copies a tree to a path that must not exist, with attributes and times. With `base` (the full copy
/// a commit makes of its work folder), a file that differs from `base`'s gets the time of this write:
/// a write through Android's shared storage can leave the old time, and a sync app would see no change.
fn clone_from(from: &Path, base: Option<&Path>, to: &Path) -> io::Result<()> {
    let st = fs::symlink_metadata(from)?;
    if st.file_type().is_symlink() {
        return copy_link(from, to);
    }
    if !st.is_dir() {
        let same = base.is_none_or(|b| file_same(from, &st, b));
        copy_file(from, to, &st, same)?;
        copy_xattrs(from, to);
        return Ok(());
    }
    mkdir(to, st.mode())?;
    let r = names(from).and_then(|list| {
        list.iter().try_for_each(|n| clone_from(&from.join(n), base.map(|b| b.join(n)).as_deref(), &to.join(n)))
    });
    copy_xattrs(from, to);
    if let Ok(c) = cpath(to) {
        // SAFETY: a NUL-terminated path and two timespecs; best effort, as for files.
        unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times_of(&st).as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    }
    r
}

pub fn clone_tree(from: &Path, to: &Path) -> io::Result<()> {
    clone_from(from, None, to)
}

/// One entry of any kind to a path that does not exist, without its old time.
fn copy_entry(from: &Path, st: &Metadata, to: &Path) -> io::Result<()> {
    if st.is_dir() {
        return clone_tree(from, to);
    }
    if st.file_type().is_symlink() {
        return copy_link(from, to);
    }
    copy_file(from, to, st, false)?;
    copy_xattrs(from, to);
    Ok(())
}

/// Makes the folders of `rel` under `to`, with the mode and attributes of those under `from`.
fn mkdirs_like(from: &Path, to: &Path, rel: &Path) -> io::Result<()> {
    let mut sofar = PathBuf::new();
    for part in rel {
        sofar.push(part);
        let (f, t) = (from.join(&sofar), to.join(&sofar));
        let st = fs::symlink_metadata(&f)?;
        match mkdir(&t, st.mode()) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => copy_xattrs(&f, &t),
        }
    }
    Ok(())
}

fn keep_add(keep: &mut Vec<u8>, rel: &Path, dir: bool) {
    keep.extend_from_slice(rel.as_os_str().as_bytes());
    if dir {
        keep.push(b'/');
    }
    keep.push(0);
}

/// Copies to `to` what differs between `from/rel` and `base/rel`, listing in `keep` all that `from` has.
fn copy_changed(from: &Path, base: &Path, to: &Path, rel: &Path, keep: &mut Vec<u8>) -> io::Result<()> {
    for name in names(&from.join(rel))? {
        let rr = rel.join(name);
        let (f, b, t) = (from.join(&rr), base.join(&rr), to.join(&rr));
        let st = fs::symlink_metadata(&f)?;
        if st.is_dir() {
            keep_add(keep, &rr, true);
            // A folder whose mode or guest name changed goes too: the swap gives the old one those.
            let same = fs::symlink_metadata(&b)
                .is_ok_and(|s| s.is_dir() && s.mode() & 0o7777 == st.mode() & 0o7777 && xattrs_same(&f, &b));
            if !same {
                mkdirs_like(from, to, &rr)?;
            }
            copy_changed(from, base, to, &rr, keep)?;
        } else {
            keep_add(keep, &rr, false);
            if file_same(&f, &st, &b) {
                continue;
            }
            mkdirs_like(from, to, rel)?;
            copy_entry(&f, &st, &t)?;
        }
    }
    Ok(())
}

/// Whether the volume holding `dir` folds case (shared storage, SD cards). A folder that cannot be
/// probed counts as folding.
fn folds_case(dir: &Path) -> bool {
    let upper = dir.join(".DmCase");
    if OpenOptions::new().write(true).create_new(true).mode(0o600).open(&upper).is_err() {
        return true;
    }
    let found = exists(&dir.join(".dmcase"));
    let _ = fs::remove_file(&upper);
    found
}

/// A commit's delta copy of `from` into the new folder `to`: the changed entries and the list of all
/// that stays, for [`swap::rename_swap`].
fn clone_delta(from: &Path, base: &Path, to: &Path) -> io::Result<()> {
    let mut keep = Vec::new();
    copy_changed(from, base, to, Path::new(""), &mut keep)?;
    step();
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to.join(KEEP))?;
    step();
    f.write_all(&keep)
}

/// `from` as it should be committed over `base`, into the new folder `to`: a delta where that is safe,
/// a full copy otherwise.
pub fn clone_changed(from: &Path, base: &Path, to: &Path) -> io::Result<()> {
    if !is_dir(base) || exists(&from.join(KEEP)) {
        return clone_tree(from, to);
    }
    mkdir(to, fs::symlink_metadata(from)?.mode())?;
    // A delta compares names exactly. On a volume that folds case a renamed "save.dat" -> "SAVE.DAT"
    // would find the old file, be listed as kept, and the swap would delete it.
    if folds_case(to) {
        fs::remove_dir(to)?;
        return clone_from(from, Some(base), to);
    }
    clone_delta(from, base, to)
}

/// Makes the existing folder `to` equal to `from`, changing only what differs.
pub fn update_tree(from: &Path, to: &Path) -> io::Result<()> {
    if !is_dir(to) {
        return Err(io::Error::from_raw_os_error(libc::ENOENT));
    }
    update_dir(from, to)
}

fn update_dir(from: &Path, to: &Path) -> io::Result<()> {
    for name in names(to)? {
        let (f, t) = (from.join(&name), to.join(&name));
        let Ok(st) = fs::symlink_metadata(&t) else { continue };
        let stale = look(&f)?.is_none_or(|sf| sf.is_dir() != st.is_dir() || (st.is_dir() && !xattrs_same(&f, &t)));
        if stale {
            rm_tree(&t)?;
        }
    }
    for name in names(from)? {
        let (f, t) = (from.join(&name), to.join(&name));
        let sf = fs::symlink_metadata(&f)?;
        if sf.is_dir() {
            match fs::symlink_metadata(&t) {
                Err(_) => clone_tree(&f, &t)?,
                Ok(_) => {
                    let _ = fs::set_permissions(&t, sf.permissions());
                    update_dir(&f, &t)?;
                }
            }
        } else if !file_same(&f, &sf, &t) {
            match unlink(&t) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => copy_entry(&f, &sf, &t)?,
            }
        }
    }
    Ok(())
}

// ---- the C ABI ----

/// # Safety
/// `p` must be a NUL-terminated string that outlives the result.
unsafe fn path<'a>(p: *const c_char) -> &'a Path {
    Path::new(OsStr::from_bytes(CStr::from_ptr(p).to_bytes()))
}

fn c_result(r: io::Result<()>) -> c_int {
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_errno(errno_of(&e));
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_clone_tree(from: *const c_char, to: *const c_char) -> c_int {
    c_result(clone_tree(path(from), path(to)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_clone_changed(from: *const c_char, base: *const c_char, to: *const c_char) -> c_int {
    c_result(clone_changed(path(from), path(base), path(to)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_update_tree(from: *const c_char, to: *const c_char) -> c_int {
    c_result(update_tree(path(from), path(to)))
}

/// Brings `b` to `a`'s content. -1: `b` is unchanged. -2: failed after the journal marker; the caller
/// keeps `a`, and the next recovery finishes the swap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_rename_swap(a: *const c_char, b: *const c_char) -> c_int {
    match swap::rename_swap(path(a), path(b)) {
        Ok(()) => 0,
        Err(f) => {
            set_errno(errno_of(&f.error));
            if f.journaled { -2 } else { -1 }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_swap_recover(b: *const c_char) {
    swap::recover(path(b));
}

/// Linux keeps an app's attributes in the `user.` namespace.
unsafe fn user_name(name: *const c_char) -> CString {
    let mut v = b"user.".to_vec();
    v.extend_from_slice(CStr::from_ptr(name).to_bytes());
    CString::from_vec_unchecked(v)
}

/// Shared storage keeps no `user.` attributes and answers EOPNOTSUPP: there no attribute can be
/// present, so reading or removing one says it is absent (`PLAT_ENOATTR`). Without this every create
/// on a save there fails, and the game's save spins for ever.
fn absent<T: PartialOrd + Default>(r: T) -> T {
    if r < T::default() && io::Error::last_os_error().raw_os_error() == Some(libc::EOPNOTSUPP) {
        set_errno(libc::ENODATA);
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_getxattr(path: *const c_char, name: *const c_char, buf: *mut u8, n: usize) -> isize {
    absent(lget(path, user_name(name).as_ptr(), buf, n))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_setxattr(path: *const c_char, name: *const c_char, buf: *const u8, n: usize) -> c_int {
    lset(path, user_name(name).as_ptr(), buf, n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_removexattr(path: *const c_char, name: *const c_char) -> c_int {
    absent(lremove(path, user_name(name).as_ptr()))
}
