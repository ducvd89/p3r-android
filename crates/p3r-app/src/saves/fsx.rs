//! The few file operations the save code is built from. Links are never followed into a save.

use super::Result;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// A test stops the work here, as a killed process would, fills the disk, or has it write wrong bytes.
#[cfg(test)]
pub mod faults {
    use std::cell::Cell;
    thread_local! {
        pub static STEPS: Cell<u32> = const { Cell::new(u32::MAX) };
        pub static SPACE: Cell<u64> = const { Cell::new(u64::MAX) };
        pub static SPOIL: Cell<bool> = const { Cell::new(false) };
    }
    pub struct Stopped;
}

/// Called before each change to the storage.
pub fn step() {
    #[cfg(test)]
    faults::STEPS.with(|c| match c.get() {
        u32::MAX => {}
        0 => {
            c.set(u32::MAX);
            std::panic::resume_unwind(Box::new(faults::Stopped));
        }
        n => c.set(n - 1),
    });
}

/// Every byte written into a file passes here.
pub struct Sink<'a>(pub &'a File);

impl Write for Sink<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        step();
        #[cfg(test)]
        {
            let left = faults::SPACE.get();
            if left != u64::MAX {
                if (data.len() as u64) > left {
                    return Err(io::Error::from_raw_os_error(libc::ENOSPC));
                }
                faults::SPACE.set(left - data.len() as u64);
            }
            if faults::SPOIL.get() {
                return self.0.write(&vec![b'?'; data.len()]);
            }
        }
        self.0.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub trait Context<T> {
    /// `<what> <path>: <reason>`
    fn at(self, what: &str, path: &Path) -> Result<T>;
}

impl<T> Context<T> for io::Result<T> {
    fn at(self, what: &str, path: &Path) -> Result<T> {
        self.map_err(|e| format!("{what} {}: {e}", path.display()))
    }
}

/// Anything, a dangling link included.
pub fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// A folder itself, not a link to one.
pub fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// The names in a folder, sorted. A name the app cannot write down is an error, never skipped.
pub fn names(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).at("cannot list", dir)? {
        let name = entry.at("cannot list", dir)?.file_name();
        out.push(name.into_string().map_err(|n| format!("the name {} in {} cannot be read", n.display(), dir.display()))?);
    }
    out.sort();
    Ok(out)
}

/// Whether there is a file anywhere below; folders alone do not count.
pub fn has_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        let p = e.path();
        !is_real_dir(&p) || has_files(&p)
    })
}

/// No entry at all, or not a folder that can be listed.
pub fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).map_or(true, |mut d| d.next().is_none())
}

pub fn make_dirs(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    step();
    fs::create_dir_all(dir).at("cannot create", dir)
}

pub fn rename(from: &Path, to: &Path) -> Result<()> {
    step();
    fs::rename(from, to).map_err(|e| format!("cannot move {} to {}: {e}", from.display(), to.display()))
}

pub fn remove_file(p: &Path) -> Result<()> {
    step();
    match fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e).at("cannot remove", p),
        _ => Ok(()),
    }
}

/// As much of the tree as can go; links are removed, not followed.
pub fn delete_tree(p: &Path) {
    step();
    if is_real_dir(p) {
        for entry in fs::read_dir(p).into_iter().flatten().flatten() {
            delete_tree(&entry.path());
        }
        let _ = fs::remove_dir(p);
    } else {
        let _ = fs::remove_file(p);
    }
}

/// A folder's entries onto the storage. Not every file system takes it.
pub fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        // SAFETY: an open descriptor.
        unsafe { libc::fsync(std::os::fd::AsRawFd::as_raw_fd(&f)) };
    }
}

fn sync_file(f: &File, p: &Path) -> Result<()> {
    // libc's: std's `sync_all` is a much slower full-drive flush on a Mac, where the tests run.
    // SAFETY: an open descriptor.
    match unsafe { libc::fsync(std::os::fd::AsRawFd::as_raw_fd(f)) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()).at("cannot save", p),
    }
}

/// Opens a file for reading without following a link.
pub fn open_file(p: &Path) -> Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(p).at("cannot read", p)
}

pub fn read_text(p: &Path) -> Result<String> {
    fs::read_to_string(p).at("cannot read", p)
}

/// The file written in place and on the storage.
pub fn write_synced(p: &Path, data: &[u8]) -> Result<()> {
    step();
    let f = File::create(p).at("cannot write", p)?;
    Sink(&f).write_all(data).at("cannot write", p)?;
    sync_file(&f, p)
}

/// The file appears under its name only once it is whole: `<p><part>` is written, then renamed.
pub fn write_whole(p: &Path, part: &str, data: &[u8]) -> Result<()> {
    let tmp = super::sibling(p, part);
    let done = write_synced(&tmp, data).and_then(|()| rename(&tmp, p));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done?;
    if let Some(dir) = p.parent() {
        sync_dir(dir);
    }
    Ok(())
}

pub fn copy_stream(from: &mut dyn Read, to: &mut dyn Write) -> io::Result<u64> {
    let mut buf = vec![0; 1 << 16];
    let mut total = 0;
    loop {
        match from.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                to.write_all(&buf[..n])?;
                total += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Copies files and folders, each file synced; shared storage keeps no attributes. `keep_time`: a file
/// keeps its modification time (a file system that refuses keeps the copy's).
pub fn copy_tree(from: &Path, to: &Path, keep_time: bool) -> Result<()> {
    let kind = fs::symlink_metadata(from).at("cannot read", from)?;
    if kind.is_symlink() {
        return Err(format!("{} is a link", from.display()));
    }
    if kind.is_dir() {
        make_dirs(to)?;
        for name in names(from)? {
            copy_tree(&from.join(&name), &to.join(&name), keep_time)?;
        }
        sync_dir(to);
        return Ok(());
    }
    if !kind.is_file() {
        return Err(format!("{} is neither a file nor a folder", from.display()));
    }
    let mut input = open_file(from)?;
    step();
    let out = File::create(to).at("cannot write", to)?;
    copy_stream(&mut input, &mut Sink(&out)).at("cannot copy to", to)?;
    if let (true, Ok(time)) = (keep_time, kind.modified()) {
        let _ = out.set_modified(time);
    }
    sync_file(&out, to)
}

/// The path with `..`, `.` and the links of its existing part resolved (`/sdcard` and
/// `/storage/emulated/0` come out alike).
pub fn canon(p: &Path) -> PathBuf {
    let absolute = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => {
                out.push(part);
                if let Ok(real) = fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
}

pub fn same(a: &Path, b: &Path) -> bool {
    canon(a) == canon(b)
}

/// Whether `p` is `dir` or inside it.
pub fn inside(p: &Path, dir: &Path) -> bool {
    canon(p).starts_with(canon(dir))
}

/// Free bytes where `dir` is or would be made. `None`: unknown.
pub fn free_space(dir: &Path) -> Option<u64> {
    let there = dir.ancestors().find(|d| d.is_dir())?;
    let path = std::ffi::CString::new(there.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: a NUL-terminated path and a zeroed struct of the right type to fill.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

/// "1.2 MB"
pub fn size_text(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        0x400..0x10_0000 => format!("{:.1} KB", b / 1024.0),
        0x10_0000..0x4000_0000 => format!("{:.1} MB", b / 1048576.0),
        _ => format!("{:.2} GB", b / 1073741824.0),
    }
}
