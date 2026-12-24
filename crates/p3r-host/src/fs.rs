//! `nn::fs` over host folders and the game's `.nup` file.
//!
//! Guest paths are `<mount>:/<path>`. The mounts are the game's RomFS and its add-on content (read-only
//! packages of a `.nup`, see `nup`), the save (a transaction, see `save`), and temporary and cache storage
//! (plain folders). `hle` exports the functions the game imports.
//!
//! One lock, over the mount table, covers name resolution and everything that changes or lists a folder,
//! a commit included. Reading and writing open files does not take it.

pub mod names;

// a test binary has none of the C host to link with
#[cfg(all(target_os = "android", not(test)))]
pub mod hle;

use crate::nup::{self, Codec, Image, Limits, Node, Source};
use crate::save::{self, Errno, Trees, Txn, errno_of, sibling};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Instant;

pub const OK: u32 = 0;
pub const PATH_NOT_FOUND: u32 = 0x202;
pub const PATH_ALREADY_EXISTS: u32 = 0x402;
pub const MOUNT_NAME_ALREADY_EXISTS: u32 = 0x7802;
pub const TARGET_NOT_FOUND: u32 = 0x7D402;
pub const FAILED: u32 = 0x2A2;

pub const MODE_READ: u32 = 1;
pub const MODE_WRITE: u32 = 2;
pub const MODE_APPEND: u32 = 4;
const DIRMODE_DIR: u32 = 1;
const DIRMODE_FILE: u32 = 2;
pub const ENTRY_DIR: u8 = 0;
pub const ENTRY_FILE: u8 = 1;

/// A handle of a file in an image; a host file's handle is its descriptor.
const IMAGE_HANDLE: u64 = 1 << 58;
/// Mount names are cut to this, as the game's are 16 at most.
const MOUNT_NAME_MAX: usize = 63;

pub type Res<T = ()> = Result<T, u32>;

/// `nn::fs::DirectoryEntry`.
#[repr(C)]
pub struct DirectoryEntry {
    pub name: [u8; 0x301],
    pub pad: [u8; 3],
    pub kind: u8,
    pub pad2: [u8; 3],
    pub size: i64,
}
const _: () = assert!(size_of::<DirectoryEntry>() == 0x310);

/// Where the launcher put things.
#[derive(Default, Clone)]
pub struct Config {
    /// `<file>.nup[:<package>[/romfs]]`.
    pub romfs: Option<OsString>,
    pub temp: Option<OsString>,
    /// Holds `<index>.nup`, a link per add-on.
    pub aoc: Option<OsString>,
    /// `<folder in the RomFS>=<host folder>`: the host folder's files appear in the RomFS's folder.
    pub added: Option<OsString>,
}

/// Files shown in a folder of the RomFS beside its own: an extra set of containers for the engine.
struct Added {
    folder: Vec<u8>,
    dir: PathBuf,
}

impl Added {
    fn of(spec: &OsStr) -> Option<Added> {
        let b = spec.as_bytes();
        let cut = b.iter().position(|&c| c == b'=')?;
        Some(Added { folder: names::normalize(&b[..cut]).ok()?, dir: PathBuf::from(OsStr::from_bytes(&b[cut + 1..])) })
    }

    /// The host file of a normalized path in the RomFS.
    fn file(&self, path: &[u8]) -> Option<PathBuf> {
        let name = path.strip_prefix(&self.folder[..])?.strip_prefix(b"/")?;
        let file = self.dir.join(OsStr::from_bytes(name));
        (!name.is_empty() && !name.contains(&b'/') && file.is_file()).then_some(file)
    }

    fn list(&self) -> Vec<(Vec<u8>, u8, i64)> {
        let entry = |e: fs::DirEntry| {
            let meta = fs::metadata(e.path()).ok()?;
            meta.is_file().then(|| (e.file_name().into_vec(), ENTRY_FILE, meta.len() as i64))
        };
        let mut list: Vec<_> = fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(entry).collect();
        list.sort();
        list
    }
}

enum Backing {
    Folder { dir: PathBuf, read_only: bool },
    Image { image: Arc<Image>, spec: OsString, added: Option<Arc<Added>> },
}

struct Mount {
    name: Vec<u8>,
    backing: Backing,
    /// A save mount: kept by Unmount, and its callers wait for the save threads.
    save: bool,
    txn: Option<Arc<Txn>>,
    refs: u32,
}

impl Mount {
    /// What two mounts of one name have to agree on.
    fn target(&self) -> &OsStr {
        match &self.backing {
            Backing::Folder { dir, .. } => dir.as_os_str(),
            Backing::Image { spec, .. } => spec,
        }
    }
}

struct HostFile {
    file: File,
    txn: Option<Arc<Txn>>,
}

struct ImageFile {
    image: Arc<Image>,
    source: Option<Source>,
}

impl Drop for ImageFile {
    fn drop(&mut self) {
        self.source = None;
        self.image.trim();
    }
}

#[derive(Default)]
struct Files {
    host: HashMap<RawFd, Arc<HostFile>>,
    image: HashMap<u64, Arc<ImageFile>>,
    opened: u64,
}

enum Listing {
    /// A folder of the image: (name, kind, size).
    Image(Vec<(Vec<u8>, u8, i64)>, usize),
    Folder(PathBuf, fs::ReadDir),
}

struct Dir {
    mode: u32,
    listing: Listing,
}

/// The host's time in `open` and `pread` for the game, for the long-frame line.
#[derive(Default)]
pub struct Stats {
    pub open_ns: AtomicU64,
    pub read_ns: AtomicU64,
    pub read_bytes: AtomicU64,
}

/// Where a path leads.
enum Target {
    /// An entry of an image, or the errno of looking for it.
    Image(Arc<Image>, Result<u32, Errno>),
    Host { path: PathBuf, read_only: bool, txn: Option<Arc<Txn>> },
}

pub struct Fs {
    trees: &'static dyn Trees,
    codec: Arc<dyn Codec>,
    config: Config,
    mounts: Mutex<Vec<Mount>>,
    files: RwLock<Files>,
    dirs: Mutex<(HashMap<u64, Dir>, u64)>,
    pub stats: Stats,
}

/// The result for a failed file operation.
fn fail(op: &str, path: &dyn std::fmt::Debug, errno: Errno) -> u32 {
    match errno {
        // the game often probes for what is not there
        libc::ENOENT | libc::ENOTDIR => PATH_NOT_FOUND,
        libc::EEXIST => PATH_ALREADY_EXISTS,
        _ => {
            log!("fs {op} {path:?} failed errno={errno}");
            FAILED
        }
    }
}

fn io_fail(op: &str, path: &dyn std::fmt::Debug, e: &io::Error) -> u32 {
    fail(op, path, errno_of(e))
}

/// Refuses a write to a read-only mount.
fn writable(path: &Path, read_only: bool) -> Res {
    if read_only {
        log!("fs write to a read-only mount: {path:?}");
        return Err(FAILED);
    }
    Ok(())
}

/// As `writable` for creating: "already exists" is the only failure of creating that the game understands;
/// with another it goes on with a null handle.
fn creatable(path: &Path, read_only: bool) -> Res {
    if read_only && path.exists() {
        return Err(PATH_ALREADY_EXISTS);
    }
    writable(path, read_only)
}

fn mount_of(path: &[u8]) -> Option<(&[u8], &[u8])> {
    let c = path.iter().position(|&c| c == b':')?;
    Some((&path[..c], &path[c + 1..]))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fs {
    pub fn new(trees: &'static dyn Trees, codec: Arc<dyn Codec>, config: Config) -> Self {
        Fs { trees, codec, config, mounts: Mutex::default(), files: RwLock::default(), dirs: Mutex::default(), stats: Stats::default() }
    }

    // ---------------- paths ----------------

    fn resolve_in(mounts: &[Mount], path: &[u8], create: bool) -> Result<Target, Errno> {
        let slashed = names::forward_slashes(path);
        let (name, rest) = mount_of(&slashed).ok_or(libc::ENOENT)?;
        let m = mounts.iter().find(|m| m.name == name).ok_or(libc::ENOENT)?;
        let rest = names::normalize(rest);
        match &m.backing {
            Backing::Image { image, added, .. } => {
                let found = rest.and_then(|r| match (image.find(&r), added) {
                    (Err(e), Some(a)) => a.file(&r).map(Err).ok_or(e),
                    (found, _) => found.map(Ok),
                });
                Ok(match found {
                    Ok(Err(path)) => Target::Host { path, read_only: true, txn: None },
                    Ok(Ok(k)) => Target::Image(image.clone(), Ok(k)),
                    Err(e) => Target::Image(image.clone(), Err(e)),
                })
            }
            Backing::Folder { dir, read_only } => Ok(Target::Host { path: names::host_path(dir, &rest?, create)?, read_only: *read_only, txn: m.txn.clone() }),
        }
    }

    /// The files added to this folder of an image.
    fn added_to(mounts: &[Mount], path: &[u8]) -> Vec<(Vec<u8>, u8, i64)> {
        let slashed = names::forward_slashes(path);
        let Some((name, rest)) = mount_of(&slashed) else { return Vec::new() };
        match mounts.iter().find(|m| m.name == name).map(|m| &m.backing) {
            Some(Backing::Image { added: Some(a), .. }) if names::normalize(rest).is_ok_and(|r| r == a.folder) => a.list(),
            _ => Vec::new(),
        }
    }

    /// Whether the path is on a save mount.
    pub fn is_save(&self, path: &[u8]) -> bool {
        mount_of(path).is_some_and(|(name, _)| self.is_save_mount(name))
    }

    pub fn is_save_mount(&self, name: &[u8]) -> bool {
        lock(&self.mounts).iter().any(|m| m.save && m.name == name)
    }

    pub fn is_mounted(&self, path: &[u8]) -> bool {
        mount_of(path).is_some_and(|(name, _)| lock(&self.mounts).iter().any(|m| m.name == name))
    }

    // ---------------- mounts ----------------

    fn cut(name: &[u8]) -> &[u8] {
        &name[..name.len().min(MOUNT_NAME_MAX)]
    }

    /// Another mount of a name: the same target counts up, another is refused. A name that holds a save
    /// keeps it, and the mount reports success.
    fn again(m: &mut Mount, target: &OsStr) -> Res {
        if m.save {
            return Ok(());
        }
        if m.target() == target {
            m.refs += 1;
            return Ok(());
        }
        log!("[RED] fs mount {}: already mounted at {:?}, not {:?}", String::from_utf8_lossy(&m.name), m.target(), target);
        Err(MOUNT_NAME_ALREADY_EXISTS)
    }

    fn add(mounts: &mut Vec<Mount>, name: &[u8], backing: Backing, save: bool, txn: Option<Arc<Txn>>) {
        mounts.push(Mount { name: name.to_vec(), backing, save, txn, refs: 1 });
    }

    /// A plain writable folder.
    pub fn mount_folder(&self, name: &[u8], dir: &Path) -> Res {
        let name = Self::cut(name);
        let mut mounts = lock(&self.mounts);
        if let Some(m) = mounts.iter_mut().find(|m| m.name == name) {
            Self::again(m, dir.as_os_str())?;
        } else {
            self.trees.make_dir(dir);
            Self::add(&mut mounts, name, Backing::Folder { dir: dir.to_path_buf(), read_only: false }, false, None);
            log!("fs mount {}: → {}", String::from_utf8_lossy(name), dir.display());
        }
        Ok(())
    }

    fn open_image(&self, spec: &OsStr) -> Result<Image, nup::OpenError> {
        let tmp = crate::env::non_empty("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        Image::open(spec.as_bytes(), self.codec.clone(), Limits::app(tmp))
    }

    fn mount_image(&self, name: &[u8], spec: &OsStr, added: Option<Added>) -> Result<(), Result<u32, nup::OpenError>> {
        let name = Self::cut(name);
        let mut mounts = lock(&self.mounts);
        if let Some(m) = mounts.iter_mut().find(|m| m.name == name) {
            return Self::again(m, spec).map_err(Ok);
        }
        let image = self.open_image(spec).map_err(Err)?;
        let shown = String::from_utf8_lossy(name);
        log!("fs mount {shown}: → {} (read-only; {} entries, {} compressed)", spec.display(), image.len(), image.compressed());
        Self::add(&mut mounts, name, Backing::Image { image: Arc::new(image), spec: spec.to_os_string(), added: added.map(Arc::new) }, false, None);
        Ok(())
    }

    /// The game cannot run without its RomFS: ends the process when it does not open.
    pub fn mount_rom(&self, name: &[u8]) -> Res {
        let Some(spec) = self.config.romfs.clone() else { die!("DM_ROMFS is not set: the game's .nup file") };
        let added = self.config.added.as_deref().and_then(Added::of);
        if let Some(a) = &added {
            log!("fs: {} files of {} added to {}", a.list().len(), a.dir.display(), String::from_utf8_lossy(&a.folder));
        }
        match self.mount_image(name, &spec, added) {
            Ok(()) => Ok(()),
            Err(Ok(r)) => Err(r),
            Err(Err(e)) => die!("the game files {} cannot be used: {} (errno={})", spec.display(), e.why, e.errno),
        }
    }

    /// `<DM_AOC_DIR>/<index>.nup`: a container, or a link to one, holding the add-on as a package. A link
    /// whose target is `fd:<n>/<name>` names the launcher's descriptor; nothing is at that target.
    fn aoc_spec(&self, index: i32) -> Option<OsString> {
        let base = self.config.aoc.as_ref()?;
        let path = Path::new(base).join(format!("{index}.nup"));
        let file = if fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            path.into_os_string()
        } else {
            let target = fs::read_link(&path).ok()?.into_os_string();
            nup::fd_spec(target.as_bytes())?.ok()?;
            target
        };
        let mut spec = file.into_vec();
        spec.extend_from_slice(format!(":aoc/{index}").as_bytes());
        Some(OsString::from_vec(spec))
    }

    /// Whether add-on content `index` can be mounted: only such are reported as owned.
    pub fn aoc_usable(&self, index: i32) -> bool {
        let Some(spec) = self.aoc_spec(index) else {
            log!("[RED] aoc: add-on content {index} has no .nup in DM_AOC_DIR={:?}: the game runs without it", self.config.aoc);
            return false;
        };
        match self.open_image(&spec) {
            Ok(_) => true,
            Err(e) => {
                log!("[RED] aoc: add-on content {index} ({}) cannot be read ({}): the game runs without it", spec.display(), e.why);
                false
            }
        }
    }

    pub fn mount_aoc(&self, name: &[u8], index: i32) -> Res {
        let Some(spec) = self.aoc_spec(index) else {
            log!("fs mount add-on content {}: index {index} does not exist", String::from_utf8_lossy(name));
            return Err(TARGET_NOT_FOUND);
        };
        match self.mount_image(name, &spec, None) {
            Ok(()) => Ok(()),
            Err(Ok(r)) => Err(r),
            Err(Err(e)) => {
                log!("[RED] fs mount {}: {} cannot be used ({}): answered \"target not found\"", String::from_utf8_lossy(name), spec.display(), e.why);
                Err(TARGET_NOT_FOUND)
            }
        }
    }

    /// The working memory the SDK would need for an add-on's file table. The host needs none, but the game
    /// takes it from a heap sized for the real answer.
    pub fn aoc_cache_size(&self, index: i32) -> u64 {
        self.aoc_spec(index).and_then(|s| self.open_image(&s).ok()).map_or(0x1000, |i| romfs_work_size(&i))
    }

    pub fn temp_dir(&self) -> PathBuf {
        let Some(t) = &self.config.temp else { die!("DM_TEMP is not set: the folder for temporary storage") };
        PathBuf::from(t)
    }

    pub fn cache_dir(&self, index: i32) -> PathBuf {
        sibling(&self.temp_dir(), &format!("_cache{index}"))
    }

    /// The save in `dir`, as a transaction. When the work folder cannot be made the committed folder is
    /// mounted read-only: saves still load, writes fail, commits do nothing. Returns whether it is writable.
    pub fn mount_save(&self, name: &[u8], dir: &Path) -> Res<bool> {
        let name = Self::cut(name);
        let shown = String::from_utf8_lossy(name);
        let mut mounts = lock(&self.mounts);
        if let Some(m) = mounts.iter().find(|m| m.name == name) {
            if !m.save {
                log!("[RED] fs mount {shown}: the name is mounted, not as a save");
                return Err(MOUNT_NAME_ALREADY_EXISTS);
            }
            // on Horizon the mount fails when the name holds another save; here the name keeps the one it has
            if m.txn.as_ref().is_some_and(|t| t.commit != dir) {
                log!("[RED] fs mount {shown}: the name still holds another save, not {} (no Unmount before it)", dir.display());
            }
            return Ok(m.txn.is_some());
        }
        // a second name for a mounted save shares its transaction, whose writes a new copy would drop
        let shared = mounts.iter().find_map(|m| m.txn.clone().filter(|t| t.commit == dir));
        let txn = match shared {
            Some(t) => Ok(t),
            None => save::open(self.trees, dir).map(Arc::new),
        };
        match txn {
            Ok(t) => {
                log!("fs mount {shown}: → {} (a transaction: the work folder, committed into {})", t.work.display(), dir.display());
                Self::add(&mut mounts, name, Backing::Folder { dir: t.work.clone(), read_only: false }, true, Some(t));
                Ok(true)
            }
            Err(e) => {
                log!("[RED] save transaction: {} (errno={}) -- {} is mounted read-only instead: saves cannot be written this session, the committed version is unchanged", e.why, e.errno, dir.display());
                Self::add(&mut mounts, name, Backing::Folder { dir: dir.to_path_buf(), read_only: true }, true, None);
                Ok(false)
            }
        }
    }

    /// A folder or image goes when its last mount does; files open on it stay usable. A save stays mounted
    /// unless the console has more than one user, and then its uncommitted writes are dropped.
    pub fn unmount(&self, name: &[u8], many_users: bool) {
        let mut mounts = lock(&self.mounts);
        let Some(i) = mounts.iter().position(|m| m.name == name) else { return };
        let m = &mut mounts[i];
        if m.save {
            if !many_users {
                return;
            }
        } else {
            m.refs -= 1;
            if m.refs > 0 {
                return;
            }
        }
        log!("fs unmount {} ({:?})", String::from_utf8_lossy(name), m.target());
        mounts.remove(i);
    }

    pub fn commit(&self, name: &[u8], now_ns: u64) -> save::Commit {
        let mounts = lock(&self.mounts);
        let Some(txn) = mounts.iter().find(|m| m.name == name).and_then(|m| m.txn.clone()) else {
            return save::Commit::Done;
        };
        let open = self.files.read().unwrap_or_else(PoisonError::into_inner).host.values().filter(|f| f.txn.as_ref().is_some_and(|t| Arc::ptr_eq(t, &txn))).count();
        txn.commit(self.trees, now_ns, open)
    }

    // ---------------- files ----------------

    fn host_file(&self, h: u64) -> Option<Arc<HostFile>> {
        let fd = RawFd::try_from(h).ok()?;
        self.files.read().unwrap_or_else(PoisonError::into_inner).host.get(&fd).cloned()
    }

    fn image_file(&self, h: u64) -> Option<Arc<ImageFile>> {
        self.files.read().unwrap_or_else(PoisonError::into_inner).image.get(&h).cloned()
    }

    /// Whether the handle is of a file in a save transaction.
    pub fn handle_is_save(&self, h: u64) -> bool {
        h & IMAGE_HANDLE == 0 && self.host_file(h).is_some_and(|f| f.txn.is_some())
    }

    pub fn open(&self, path: &[u8], mode: u32) -> Res<u64> {
        let started = Instant::now();
        let shown = String::from_utf8_lossy(path);
        let write = mode & (MODE_WRITE | MODE_APPEND) != 0;
        let mounts = lock(&self.mounts);
        match Self::resolve_in(&mounts, path, false).map_err(|e| fail("open", &shown, e))? {
            Target::Image(image, k) => {
                let k = k.map_err(|e| fail("open", &shown, e))?;
                if matches!(image.node(k), Node::Dir { .. }) {
                    return Err(PATH_NOT_FOUND);
                }
                if write {
                    log!("fs write to a read-only mount: {shown}");
                    return Err(FAILED);
                }
                drop(mounts);
                // a compressed file is decompressed now and held until it is closed
                let source = image.source(k).map_err(|why| {
                    log!("[RED] fs {shown}: cannot decompress it: {why}");
                    FAILED
                })?;
                let mut files = self.files.write().unwrap_or_else(PoisonError::into_inner);
                files.opened += 1;
                let h = IMAGE_HANDLE | files.opened;
                files.image.insert(h, Arc::new(ImageFile { image, source: Some(source) }));
                Ok(h)
            }
            Target::Host { path: hp, read_only, txn } => {
                if write {
                    writable(&hp, read_only)?;
                }
                let file = OpenOptions::new().read(!write || mode & MODE_READ != 0).write(write).open(&hp).map_err(|e| io_fail("open", &hp, &e))?;
                if file.metadata().is_ok_and(|m| m.is_dir()) {
                    return Err(PATH_NOT_FOUND);
                }
                let fd = file.as_raw_fd();
                self.files.write().unwrap_or_else(PoisonError::into_inner).host.insert(fd, Arc::new(HostFile { file, txn }));
                self.stats.open_ns.fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
                Ok(fd as u64)
            }
        }
    }

    /// Reads up to `len` bytes at `off` into guest memory at `out`, and says how many.
    ///
    /// `prepare` makes a part of the destination writable: graphics write-protects the pages it tracks, and
    /// a system call that meets one fails with `EFAULT` instead of faulting. It can protect a page again
    /// while the read runs, so it is called again then.
    ///
    /// # Safety
    /// `out` is the game's buffer of `len` bytes, which `prepare` makes writable.
    pub unsafe fn read(&self, h: u64, off: i64, out: *mut u8, len: usize, prepare: &dyn Fn(*mut u8, usize)) -> Res<usize> {
        let started = Instant::now();
        let got = if h & IMAGE_HANDLE != 0 {
            let f = self.image_file(h).ok_or(FAILED)?;
            let size = match &f.source {
                Some(Source::Extent { len, .. }) => *len,
                Some(Source::Memory(m)) => m.len() as u64,
                None => 0,
            };
            // never past the file's end: the next one follows in the container
            let n = if off < 0 || off as u64 >= size { 0 } else { len.min((size - off as u64) as usize) };
            prepare(out, n);
            match &f.source {
                // SAFETY: `n` bytes of the file from `off`, into `n` writable bytes of the caller's.
                Some(Source::Memory(m)) if n != 0 => unsafe { std::ptr::copy_nonoverlapping(m.as_ptr().add(off as usize), out, n) },
                // SAFETY: as the caller promises.
                Some(Source::Extent { off: at, .. }) if n != 0 => return self.finish_read(started, unsafe { pread_all(f.image.file.as_raw_fd(), at + off as u64, out, n, prepare) }),
                _ => {}
            }
            Ok(n)
        } else {
            let f = self.host_file(h).ok_or(FAILED)?;
            prepare(out, len);
            // SAFETY: as the caller promises.
            unsafe { pread_all(f.file.as_raw_fd(), off as u64, out, len, prepare) }
        };
        self.finish_read(started, got)
    }

    fn finish_read(&self, started: Instant, got: Result<usize, Errno>) -> Res<usize> {
        let got = got.map_err(|e| fail("read", &"file", e))?;
        self.stats.read_ns.fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
        self.stats.read_bytes.fetch_add(got as u64, Relaxed);
        Ok(got)
    }

    pub fn write(&self, h: u64, off: i64, data: &[u8], now_ns: u64) -> Res {
        let f = self.host_file(h).ok_or(FAILED)?;
        let txn = f.txn.as_deref();
        let _writing = txn.map(|t| t.lock.read().unwrap_or_else(PoisonError::into_inner));
        if let Some(t) = txn {
            t.note_write(now_ns);
        }
        let mut put = 0;
        while put < data.len() {
            let errno = match f.file.write_at(&data[put..], (off as u64).wrapping_add(put as u64)) {
                // a full disk can answer 0 for ever
                Ok(0) => libc::ENOSPC,
                Ok(n) => {
                    put += n;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => errno_of(&e),
            };
            // the game commits without looking at this result: the commit has to be refused
            if let Some(t) = txn {
                t.poison(errno);
            }
            return Err(fail("write", &"file", errno));
        }
        Ok(())
    }

    pub fn file_size(&self, h: u64) -> Res<i64> {
        if h & IMAGE_HANDLE != 0 {
            let f = self.image_file(h).ok_or(FAILED)?;
            return Ok(match &f.source {
                Some(Source::Extent { len, .. }) => *len as i64,
                Some(Source::Memory(m)) => m.len() as i64,
                None => 0,
            });
        }
        let f = self.host_file(h).ok_or(FAILED)?;
        f.file.metadata().map(|m| m.len() as i64).map_err(|e| io_fail("stat", &"file", &e))
    }

    pub fn set_file_size(&self, h: u64, size: i64) -> Res {
        let f = self.host_file(h).ok_or(FAILED)?;
        let txn = f.txn.as_deref();
        let _writing = txn.map(|t| t.lock.read().unwrap_or_else(PoisonError::into_inner));
        let r = match u64::try_from(size) {
            Ok(n) => f.file.set_len(n).map_err(|e| errno_of(&e)),
            Err(_) => Err(libc::EINVAL),
        };
        r.map_err(|errno| {
            if let Some(t) = txn {
                t.poison(errno);
            }
            fail("set size", &"file", errno)
        })
    }

    pub fn close(&self, h: u64) {
        let mut files = self.files.write().unwrap_or_else(PoisonError::into_inner);
        let image = files.image.remove(&h);
        let host = RawFd::try_from(h).ok().and_then(|fd| files.host.remove(&fd));
        // closing, and trimming the cache, happen with the table free
        drop(files);
        drop((image, host));
    }

    // ---------------- names ----------------

    pub fn create_file(&self, path: &[u8], size: i64) -> Res {
        let shown = String::from_utf8_lossy(path);
        let mounts = lock(&self.mounts);
        match Self::resolve_in(&mounts, path, true).map_err(|e| fail("create", &shown, e))? {
            Target::Image(_, k) => Err(if k.is_ok() { PATH_ALREADY_EXISTS } else { FAILED }),
            Target::Host { path: hp, read_only, .. } => {
                creatable(&hp, read_only)?;
                let file = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&hp).map_err(|e| io_fail("create", &hp, &e))?;
                let done = u64::try_from(size)
                    .map_err(|_| libc::EINVAL)
                    .and_then(|n| file.set_len(n).map_err(|e| errno_of(&e)))
                    .and_then(|()| names::set_guest_name(&hp, path));
                done.map_err(|e| {
                    let _ = fs::remove_file(&hp);
                    fail("create", &hp, e)
                })
            }
        }
    }

    pub fn create_dir(&self, path: &[u8]) -> Res {
        let shown = String::from_utf8_lossy(path);
        let mounts = lock(&self.mounts);
        match Self::resolve_in(&mounts, path, true).map_err(|e| fail("mkdir", &shown, e))? {
            Target::Image(_, k) => Err(if k.is_ok() { PATH_ALREADY_EXISTS } else { FAILED }),
            Target::Host { path: hp, read_only, .. } => {
                creatable(&hp, read_only)?;
                fs::create_dir(&hp).map_err(|e| io_fail("mkdir", &hp, &e))?;
                names::set_guest_name(&hp, path).map_err(|e| {
                    let _ = fs::remove_dir(&hp);
                    fail("mkdir name", &hp, e)
                })
            }
        }
    }

    /// Runs `change` on an existing entry of a writable folder mount, the path lock held.
    fn change(&self, op: &str, path: &[u8], change: impl FnOnce(&Path) -> Result<(), Errno>) -> Res {
        let shown = String::from_utf8_lossy(path);
        let mounts = lock(&self.mounts);
        match Self::resolve_in(&mounts, path, false).map_err(|e| fail(op, &shown, e))? {
            Target::Image(..) => {
                log!("fs write to a read-only mount: {shown}");
                Err(FAILED)
            }
            Target::Host { path: hp, read_only, .. } => {
                writable(&hp, read_only)?;
                change(&hp).map_err(|e| fail(op, &hp, e))
            }
        }
    }

    pub fn delete_file(&self, path: &[u8]) -> Res {
        self.change("delete", path, |p| fs::remove_file(p).map_err(|e| errno_of(&e)))
    }

    pub fn delete_dir(&self, path: &[u8]) -> Res {
        self.change("rmdir", path, |p| fs::remove_dir(p).map_err(|e| errno_of(&e)))
    }

    pub fn delete_dir_recursively(&self, path: &[u8]) -> Res {
        self.change("delete tree", path, |p| self.trees.remove_tree(p))
    }

    pub fn delete_cache(&self, index: i32) {
        let _ = self.trees.remove_tree(&self.cache_dir(index));
    }

    pub fn rename(&self, from: &[u8], to: &[u8]) -> Res {
        let (shown_from, shown_to) = (String::from_utf8_lossy(from), String::from_utf8_lossy(to));
        let mounts = lock(&self.mounts);
        let Target::Host { path: a, read_only, txn: from_txn } = Self::resolve_in(&mounts, from, false).map_err(|e| fail("rename", &shown_from, e))? else {
            return Err(FAILED);
        };
        writable(&a, read_only)?;
        let Target::Host { path: b, read_only, txn: to_txn } = Self::resolve_in(&mounts, to, true).map_err(|e| fail("rename", &shown_to, e))? else {
            return Err(FAILED);
        };
        writable(&b, read_only)?;
        if b.exists() {
            return Err(PATH_ALREADY_EXISTS);
        }
        fs::rename(&a, &b).map_err(|e| io_fail("rename", &a, &e))?;
        names::set_guest_name(&b, to).map_err(|e| {
            if fs::rename(&b, &a).is_err() {
                log!("[RED] fs rename: writing the name failed (errno={e}) and so did moving it back: {} stays at the new path, and the save's commit is refused", b.display());
                for t in [from_txn, to_txn].iter().flatten() {
                    t.poison(e);
                }
            }
            fail("rename name", &b, e)
        })
    }

    pub fn entry_type(&self, path: &[u8]) -> Res<u8> {
        let shown = String::from_utf8_lossy(path);
        let mounts = lock(&self.mounts);
        match Self::resolve_in(&mounts, path, false).map_err(|e| fail("stat", &shown, e))? {
            Target::Image(image, k) => {
                let k = k.map_err(|e| fail("stat", &shown, e))?;
                Ok(if matches!(image.node(k), Node::Dir { .. }) { ENTRY_DIR } else { ENTRY_FILE })
            }
            Target::Host { path: hp, .. } => {
                fs::metadata(&hp).map(|m| if m.is_dir() { ENTRY_DIR } else { ENTRY_FILE }).map_err(|e| io_fail("stat", &hp, &e))
            }
        }
    }

    // ---------------- directories ----------------

    pub fn open_dir(&self, path: &[u8], mode: u32) -> Res<u64> {
        let shown = String::from_utf8_lossy(path);
        let mounts = lock(&self.mounts);
        let listing = match Self::resolve_in(&mounts, path, false).map_err(|e| fail("opendir", &shown, e))? {
            Target::Image(image, k) => {
                let k = k.map_err(|e| fail("opendir", &shown, e))?;
                let Node::Dir { first, count } = image.node(k) else { return Err(PATH_NOT_FOUND) };
                let entry = |c: u32| {
                    let (kind, size) = match image.node(c) {
                        Node::Dir { .. } => (ENTRY_DIR, 0),
                        Node::File { size, .. } | Node::Zstd { size, .. } => (ENTRY_FILE, size as i64),
                    };
                    (image.name(c).to_vec(), kind, size)
                };
                let mut list: Vec<_> = (first..first + count).map(entry).collect();
                for e in Self::added_to(&mounts, path) {
                    // the game's own file is the one that opens
                    if !list.iter().any(|(name, ..)| *name == e.0) {
                        list.push(e);
                    }
                }
                Listing::Image(list, 0)
            }
            Target::Host { path: hp, .. } => {
                let read = fs::read_dir(&hp).map_err(|e| io_fail("opendir", &hp, &e))?;
                Listing::Folder(hp, read)
            }
        };
        let mut dirs = lock(&self.dirs);
        dirs.1 += 1;
        let h = dirs.1 << 4;
        dirs.0.insert(h, Dir { mode, listing });
        Ok(h)
    }

    /// Fills `out` with the next entries and returns how many.
    pub fn read_dir(&self, h: u64, out: &mut [std::mem::MaybeUninit<DirectoryEntry>]) -> Res<usize> {
        let _paths = lock(&self.mounts);
        let mut dirs = lock(&self.dirs);
        let dir = dirs.0.get_mut(&h).ok_or(FAILED)?;
        let cap = out.len();
        let mut n = 0;
        let mut put = |name: &[u8], kind: u8, size: i64, n: &mut usize| {
            let mut e = DirectoryEntry { name: [0; 0x301], pad: [0; 3], kind, pad2: [0; 3], size };
            let len = name.len().min(0x300);
            e.name[..len].copy_from_slice(&name[..len]);
            out[*n].write(e);
            *n += 1;
        };
        let mode = dir.mode;
        match &mut dir.listing {
            Listing::Image(list, at) => {
                while n < cap && *at < list.len() {
                    let (name, kind, size) = &list[*at];
                    *at += 1;
                    if wanted(mode, *kind) {
                        put(name, *kind, *size, &mut n);
                    }
                }
            }
            Listing::Folder(path, read) => {
                while n < cap {
                    let Some(e) = read.next() else { break };
                    let Ok(e) = e else { break };
                    // follows links, as stat does
                    let Ok(meta) = fs::metadata(e.path()) else { continue };
                    let (kind, size) = if meta.is_dir() { (ENTRY_DIR, 0) } else { (ENTRY_FILE, meta.len() as i64) };
                    if wanted(mode, kind) {
                        let name = names::guest_name(path, &e.file_name()).map_err(|errno| fail("directory name", &e.path(), errno))?;
                        put(&name, kind, size, &mut n);
                    }
                }
            }
        }
        Ok(n)
    }

    /// Entries of the kinds the directory was opened for; the read position is left alone.
    pub fn dir_count(&self, h: u64) -> Res<i64> {
        let _paths = lock(&self.mounts);
        let dirs = lock(&self.dirs);
        let dir = dirs.0.get(&h).ok_or(FAILED)?;
        let n = match &dir.listing {
            Listing::Image(list, _) => list.iter().filter(|e| wanted(dir.mode, e.1)).count(),
            Listing::Folder(path, _) => fs::read_dir(path)
                .map_err(|e| io_fail("opendir", path, &e))?
                .flatten()
                .filter_map(|e| fs::metadata(e.path()).ok())
                .filter(|m| wanted(dir.mode, if m.is_dir() { ENTRY_DIR } else { ENTRY_FILE }))
                .count(),
        };
        Ok(n as i64)
    }

    pub fn close_dir(&self, h: u64) {
        lock(&self.dirs).0.remove(&h);
    }
}

fn wanted(mode: u32, kind: u8) -> bool {
    mode & if kind == ENTRY_DIR { DIRMODE_DIR } else { DIRMODE_FILE } != 0
}

/// `pread` until `len` bytes or the end of the file.
///
/// # Safety
/// `out` has `len` bytes, writable after `prepare`.
unsafe fn pread_all(fd: RawFd, at: u64, out: *mut u8, len: usize, prepare: &dyn Fn(*mut u8, usize)) -> Result<usize, Errno> {
    let (mut got, mut again) = (0, 0);
    while got < len {
        // SAFETY: within the caller's buffer.
        let p = unsafe { out.add(got) };
        // SAFETY: `len - got` bytes of it follow.
        let r = unsafe { libc::pread(fd, p.cast(), len - got, (at as libc::off_t).wrapping_add(got as libc::off_t)) };
        match r {
            0 => break,
            1.. => {
                got += r as usize;
                // the limit is on tries without progress, not on a large read's in all
                again = 0;
            }
            _ => {
                let e = errno_of(&io::Error::last_os_error());
                if e == libc::EINTR {
                    continue;
                }
                if e == libc::EFAULT && again < 8 {
                    again += 1;
                    prepare(p, len - got);
                    continue;
                }
                if e == libc::EFAULT {
                    log!("[RED] fs ReadFile into {out:p}+{len:#x} failed at +{got:#x}: the destination is not writable");
                }
                return Err(e);
            }
        }
    }
    Ok(got)
}

/// The size of a RomFS file table as `RomFsFileSystem::GetRequiredWorkingMemorySize` gives it: a hash
/// table of 4 bytes a bucket and the entries (0x18 a directory, 0x20 a file, plus the name padded to 4),
/// for directories and for files.
fn romfs_work_size(image: &Image) -> u64 {
    // the root has an entry with an empty name
    let (mut ndir, mut dir_bytes, mut nfile, mut file_bytes) = (1u64, 0x18u64, 0u64, 0u64);
    for k in 1..image.len() as u32 {
        let name = (image.name(k).len() as u64 + 3) & !3;
        if matches!(image.node(k), Node::Dir { .. }) {
            ndir += 1;
            dir_bytes += 0x18 + name;
        } else {
            nfile += 1;
            file_bytes += 0x20 + name;
        }
    }
    4 * buckets(ndir) + dir_bytes + 4 * buckets(nfile) + file_bytes
}

/// 3 below 3 entries, odd below 19, else the next number with no prime factor up to 17.
fn buckets(mut n: u64) -> u64 {
    if n < 3 {
        return 3;
    }
    if n < 19 {
        return n | 1;
    }
    while [2, 3, 5, 7, 11, 13, 17].iter().any(|&p| n.is_multiple_of(p)) {
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests;
