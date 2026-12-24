//! The functions the game imports from `nn::fs`, and what connects `fs` to the C host and to zstd.
//!
//! All run on the host's big stack: path handling and a commit need more than a guest thread may have.
//! A file handle is the value the game holds shifted left by 4: its code uses the low bits for itself, as
//! it may with a pointer.

use super::{Config, DirectoryEntry, FAILED, Fs, OK, Res, TARGET_NOT_FOUND};
use crate::hle::NnResult;
use crate::hle_force_big;
use crate::nup::Codec;
use crate::save::{Commit, Errno, SwapError, Trees};
use std::ffi::{CStr, CString, OsString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, LazyLock};

unsafe extern "C" {
    // hle_thread.c: a request that blocks in a service on Horizon gives up its core; one to the save
    // also waits for the save threads it woke
    fn dm_thread_service_request();
    fn dm_thread_save_request();
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
    // hle_account.c
    fn dm_account_save_dir(uid: *const c_void, base: *const c_char, out: *mut c_char, cap: usize) -> c_int;
    fn dm_account_users() -> c_int;
    // plat_android.c: the tree operations and the swap journal
    fn plat_clone_tree(from: *const c_char, to: *const c_char) -> c_int;
    fn plat_clone_changed(from: *const c_char, base: *const c_char, to: *const c_char) -> c_int;
    fn plat_update_tree(from: *const c_char, to: *const c_char) -> c_int;
    fn plat_rename_swap(a: *const c_char, b: *const c_char) -> c_int;
    fn plat_swap_recover(b: *const c_char);
}

// third_party/zstd (zstddeclib.c)
#[repr(C)]
struct ZBuffer {
    data: *mut c_void,
    size: usize,
    pos: usize,
}

unsafe extern "C" {
    fn ZSTD_decompress(dst: *mut c_void, cap: usize, src: *const c_void, size: usize) -> usize;
    fn ZSTD_isError(code: usize) -> u32;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
    fn ZSTD_createDStream() -> *mut c_void;
    fn ZSTD_freeDStream(s: *mut c_void) -> usize;
    fn ZSTD_decompressStream(s: *mut c_void, out: *mut ZBuffer, input: *mut ZBuffer) -> usize;
}

fn zstd_check(code: usize) -> Result<usize, String> {
    // SAFETY: both take any value; the name is a static string.
    unsafe { if ZSTD_isError(code) != 0 { Err(format!("zstd: {}", CStr::from_ptr(ZSTD_getErrorName(code)).to_string_lossy())) } else { Ok(code) } }
}

struct Zstd;

impl Codec for Zstd {
    fn decompress(&self, src: &[u8], dst: &mut [u8]) -> Result<(), String> {
        // SAFETY: the two buffers with their own lengths.
        let n = zstd_check(unsafe { ZSTD_decompress(dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len()) })?;
        if n == dst.len() { Ok(()) } else { Err("zstd: short frame".into()) }
    }

    fn stream(&self, src: &mut dyn Read, dst: &mut dyn Write) -> Result<(), String> {
        const CHUNK: usize = 8 << 20;
        struct Stream(*mut c_void);
        impl Drop for Stream {
            fn drop(&mut self) {
                // SAFETY: the stream made below, freed once; NULL is accepted.
                unsafe { ZSTD_freeDStream(self.0) };
            }
        }
        // SAFETY: no arguments.
        let s = Stream(unsafe { ZSTD_createDStream() });
        if s.0.is_null() {
            return Err("zstd: out of memory".into());
        }
        let (mut ib, mut ob) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
        let mut left = 1;
        loop {
            let n = src.read(&mut ib).map_err(|e| e.to_string())?;
            if n == 0 {
                return if left == 0 { Ok(()) } else { Err("zstd: the frame ends early".into()) };
            }
            let mut input = ZBuffer { data: ib.as_mut_ptr().cast(), size: n, pos: 0 };
            // until the input is used and the decoder holds nothing back
            loop {
                let mut out = ZBuffer { data: ob.as_mut_ptr().cast(), size: CHUNK, pos: 0 };
                // SAFETY: both buffers describe live memory of the given size.
                left = zstd_check(unsafe { ZSTD_decompressStream(s.0, &mut out, &mut input) })?;
                dst.write_all(&ob[..out.pos]).map_err(|e| e.to_string())?;
                if input.pos == input.size && out.pos < out.size {
                    break;
                }
            }
        }
    }
}

fn c_path(p: &Path) -> Result<CString, Errno> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| libc::EINVAL)
}

fn errno() -> Errno {
    io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)
}

fn plat2(f: unsafe extern "C" fn(*const c_char, *const c_char) -> c_int, a: &Path, b: &Path) -> Result<(), Errno> {
    let (a, b) = (c_path(a)?, c_path(b)?);
    // SAFETY: two NUL-terminated paths.
    if unsafe { f(a.as_ptr(), b.as_ptr()) } == 0 { Ok(()) } else { Err(errno()) }
}

struct PlatTrees;

impl Trees for PlatTrees {
    fn clone_tree(&self, from: &Path, to: &Path) -> Result<(), Errno> {
        plat2(plat_clone_tree, from, to)
    }
    fn clone_changed(&self, from: &Path, base: &Path, to: &Path) -> Result<(), Errno> {
        let (from, base, to) = (c_path(from)?, c_path(base)?, c_path(to)?);
        // SAFETY: three NUL-terminated paths.
        if unsafe { plat_clone_changed(from.as_ptr(), base.as_ptr(), to.as_ptr()) } == 0 { Ok(()) } else { Err(errno()) }
    }
    fn update_tree(&self, from: &Path, to: &Path) -> Result<(), Errno> {
        plat2(plat_update_tree, from, to)
    }
    fn rename_swap(&self, a: &Path, b: &Path) -> Result<(), SwapError> {
        let before = |errno| SwapError { errno, keep: false };
        let (a, b) = (c_path(a).map_err(before)?, c_path(b).map_err(before)?);
        // SAFETY: two NUL-terminated paths.
        match unsafe { plat_rename_swap(a.as_ptr(), b.as_ptr()) } {
            0 => Ok(()),
            r => Err(SwapError { errno: errno(), keep: r == -2 }),
        }
    }
    fn swap_recover(&self, b: &Path) {
        if let Ok(b) = c_path(b) {
            // SAFETY: a NUL-terminated path.
            unsafe { plat_swap_recover(b.as_ptr()) };
        }
    }
}

static FS: LazyLock<Fs> = LazyLock::new(|| {
    let var = |n| crate::env::non_empty(n).map(OsString::from);
    Fs::new(&PlatTrees, Arc::new(Zstd), Config { romfs: var("DM_ROMFS"), temp: var("DM_TEMP"), aoc: var("DM_AOC_DIR"), added: var("DM_ROMFS_ADD") })
});

/// For the long-frame line: the host's time in `open` and `pread` for the game, in all.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_fs_time(open_ns: *mut u64, read_ns: *mut u64, read_bytes: *mut u64) {
    for (out, v) in [(open_ns, &FS.stats.open_ns), (read_ns, &FS.stats.read_ns), (read_bytes, &FS.stats.read_bytes)] {
        if !out.is_null() {
            // SAFETY: the caller's variable.
            unsafe { *out = v.load(Relaxed) };
        }
    }
}

/// For the add-on list (hle_misc.c).
#[unsafe(no_mangle)]
pub extern "C" fn dm_aoc_usable(index: c_int) -> c_int {
    c_int::from(FS.aoc_usable(index))
}

unsafe fn bytes<'a>(s: *const c_char) -> &'a [u8] {
    // SAFETY: the game's NUL-terminated string, or NULL.
    if s.is_null() { &[] } else { unsafe { CStr::from_ptr(s) }.to_bytes() }
}

fn code(r: Res) -> NnResult {
    match r {
        Ok(()) => OK,
        Err(c) => c,
    }
}

unsafe fn give<T>(out: *mut T, r: Res<T>) -> NnResult {
    match r {
        Ok(v) => {
            // SAFETY: the game's result variable.
            unsafe { out.write(v) };
            OK
        }
        Err(c) => c,
    }
}

fn service() {
    // SAFETY: takes nothing; hle_thread.c.
    unsafe { dm_thread_service_request() };
}

fn save_request(wanted: bool) {
    if wanted {
        // SAFETY: as above.
        unsafe { dm_thread_save_request() };
    }
}

/// A request about a path, on a thread that waits for the save threads when it is the save's.
unsafe fn path<'a>(p: *const c_char) -> &'a [u8] {
    service();
    // SAFETY: as the caller.
    let p = unsafe { bytes(p) };
    save_request(FS.is_save(p));
    p
}

fn now_ns() -> u64 {
    // SAFETY: reads a clock.
    unsafe { crate::sys::plat_clock_ns(libc::CLOCK_MONOTONIC) }
}

fn handle(h: u64) -> u64 {
    service();
    let h = h >> 4;
    save_request(FS.handle_is_save(h));
    h
}

fn size_out(out: *mut u64, v: u64) -> NnResult {
    // SAFETY: the game's result variable.
    unsafe { out.write(v) };
    OK
}

fn sizes_256(size: *mut i64, journal: *mut i64) -> NnResult {
    for out in [size, journal] {
        if !out.is_null() {
            // SAFETY: the game's result variable. The host's folders have no size of their own: more than
            // the game asks for.
            unsafe { out.write(256 << 20) };
        }
    }
    OK
}

// ---------------- mounts ----------------

unsafe fn mount_rom(name: *const c_char) -> NnResult {
    service();
    // SAFETY: the game's string.
    code(FS.mount_rom(unsafe { bytes(name) }))
}

hle_force_big!(c"_ZN2nn2fs22QueryMountRomCacheSizeEPm", c"fsp-srv: the RomFS needs no cache here", fn query_rom_cache(out: *mut u64) -> NnResult {
    size_out(out, 0x1000)
});
hle_force_big!(c"_ZN2nn2fs8MountRomEPKcPvm", c"fsp-srv: the RomFS is the game's .nup", fn mount_rom3(name: *const c_char, _cache: *mut c_void, _size: usize) -> NnResult {
    // SAFETY: the game's string.
    unsafe { mount_rom(name) }
});
hle_force_big!(c"_ZN2nn2fs8MountRomEPKc", c"fsp-srv: the RomFS is the game's .nup", fn mount_rom1(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    unsafe { mount_rom(name) }
});
hle_force_big!(c"_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi", c"fsp-srv: the size of the add-on's file table", fn query_aoc_cache(out: *mut u64, index: i32) -> NnResult {
    size_out(out, FS.aoc_cache_size(index))
});
hle_force_big!(c"_ZN2nn2fs17MountAddOnContentEPKciPvm", c"fsp-srv: add-on content from DM_AOC_DIR", fn mount_aoc(name: *const c_char, index: i32, _cache: *mut c_void, _size: usize) -> NnResult {
    // SAFETY: the game's string.
    code(FS.mount_aoc(unsafe { bytes(name) }, index))
});
hle_force_big!(c"_ZN2nn2fs21MountTemporaryStorageEPKc", c"fsp-srv: temporary storage is a host folder", fn mount_temp(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.mount_folder(unsafe { bytes(name) }, &FS.temp_dir()))
});
hle_force_big!(c"_ZN2nn2fs7UnmountEPKc", c"fsp-srv: frees a host mount", fn unmount(name: *const c_char) {
    // SAFETY: the game's string.
    let name = unsafe { bytes(name) };
    save_request(FS.is_save_mount(name));
    // SAFETY: takes nothing; hle_account.c.
    FS.unmount(name, unsafe { dm_account_users() } >= 2);
});
hle_force_big!(c"_ZN2nn2fs13IsPathMountedEPKc", c"fsp-srv: the SDK's C library asks before every path it takes", fn is_path_mounted(p: *const c_char) -> i32 {
    // SAFETY: the game's string.
    i32::from(FS.is_mounted(unsafe { bytes(p) }))
});

// ---------------- the limits the SDK's C library checks ----------------

hle_force_big!(c"_ZN2nn2fs16GetPathLengthMaxEPmPKc", c"fsp-srv: Horizon's limit", fn path_max(out: *mut u64, _path: *const c_char) -> NnResult {
    size_out(out, 0x300)
});
hle_force_big!(c"_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc", c"fsp-srv: Horizon's limit", fn name_max(out: *mut u64, _path: *const c_char) -> NnResult {
    size_out(out, 0x300)
});
hle_force_big!(c"_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc", c"fsp-srv: no UTF-16 limit", fn utf16_path_max(limited: *mut u8, out: *mut u64, _path: *const c_char) -> NnResult {
    // SAFETY: the game's result variable.
    unsafe { limited.write(0) };
    size_out(out, 0x300)
});
hle_force_big!(c"_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc", c"fsp-srv: no UTF-16 limit", fn utf16_name_max(limited: *mut u8, out: *mut u64, _path: *const c_char) -> NnResult {
    // SAFETY: the game's result variable.
    unsafe { limited.write(0) };
    size_out(out, 0x300)
});

// ---------------- cache storage and sizes ----------------

hle_force_big!(c"_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE", c"fsp-srv: the list reports none", fn open_cache_list(_handle: *mut c_void) -> NnResult {
    OK
});
hle_force_big!(c"_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi", c"fsp-srv: the list reports none", fn read_cache_list(n: *mut i32, _info: *mut c_void, _handle: u64, _max: i32) -> NnResult {
    // SAFETY: the game's result variable.
    unsafe { n.write(0) };
    OK
});
hle_force_big!(c"_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE", c"fsp-srv: the list reports none", fn close_cache_list(_handle: u64) {});
hle_force_big!(c"_ZN2nn2fs18CreateCacheStorageEill", c"fsp-srv: cache storage is a host folder", fn create_cache(index: i32, _size: i64, _journal: i64) -> NnResult {
    let _ = std::fs::create_dir(FS.cache_dir(index));
    OK
});
hle_force_big!(c"_ZN2nn2fs17MountCacheStorageEPKci", c"fsp-srv: cache storage is a host folder", fn mount_cache(name: *const c_char, index: i32) -> NnResult {
    // SAFETY: the game's string.
    code(FS.mount_folder(unsafe { bytes(name) }, &FS.cache_dir(index)))
});
hle_force_big!(c"_ZN2nn2fs17MountCacheStorageEPKc", c"fsp-srv: cache storage 0 is a host folder", fn mount_cache0(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.mount_folder(unsafe { bytes(name) }, &FS.cache_dir(0)))
});
hle_force_big!(c"_ZN2nn2fs18DeleteCacheStorageEi", c"fsp-srv: deletes the host folder", fn delete_cache(index: i32) -> NnResult {
    FS.delete_cache(index);
    OK
});
hle_force_big!(c"_ZN2nn2fs19GetCacheStorageSizeEPlS1_i", c"fsp-srv: no limit here", fn cache_size(size: *mut i64, journal: *mut i64, _index: i32) -> NnResult {
    sizes_256(size, journal)
});
hle_force_big!(c"_ZN2nn2fs16GetFreeSpaceSizeEPlPKc", c"fsp-srv: no limit here", fn free_space(out: *mut i64, _path: *const c_char) -> NnResult {
    sizes_256(out, std::ptr::null_mut())
});
hle_force_big!(c"_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll", c"fsp-srv: the save folder has no size limit", fn extend_save(_uid: *const c_void, _size: i64, _journal: i64) -> NnResult {
    OK
});

// ---------------- save data ----------------

/// The user's save folder, and whether it is the first user's: that one is `DM_SAVE`, another's is beside it.
unsafe fn user_save_dir(uid: *const c_void) -> (PathBuf, bool) {
    let Some(mut base) = crate::env::non_empty("DM_SAVE").map(String::into_bytes) else {
        die!("DM_SAVE is not set: point it at the save folder")
    };
    // .work and .new go beside the folder
    while base.len() > 1 && base.ends_with(b"/") {
        base.pop();
    }
    let base = CString::new(base).unwrap_or_default();
    let mut out = vec![0u8; 1024];
    // SAFETY: the game's Uid, a NUL-terminated base, and the buffer's own length.
    let first = unsafe { dm_account_save_dir(uid, base.as_ptr(), out.as_mut_ptr().cast(), out.len()) } != 0;
    out.truncate(out.iter().position(|&c| c == 0).unwrap_or(0));
    (PathBuf::from(OsString::from_vec(out)), first)
}

/// The first user's save always exists for the game (it is made at mount), another's once it was made.
unsafe fn save_exists(uid: *const c_void) -> bool {
    // SAFETY: the game's Uid.
    let (dir, first) = unsafe { user_save_dir(uid) };
    first || dir.is_dir()
}

hle_force_big!(c"_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", c"fsp-srv: the save is a host folder, written as a transaction", fn mount_save(name: *const c_char, uid: *const c_void) -> NnResult {
    service();
    save_request(true);
    // SAFETY: the game's Uid and string.
    let ((dir, _), name) = unsafe { (user_save_dir(uid), bytes(name)) };
    code(FS.mount_save(name, &dir).map(drop))
});
hle_force_big!(c"_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", c"fsp-srv: makes another user's save folder", fn ensure_save(uid: *const c_void) -> NnResult {
    // SAFETY: the game's Uid.
    let (dir, first) = unsafe { user_save_dir(uid) };
    if !first && std::fs::create_dir(&dir).is_ok() {
        log!("fs save data of another user made: {}", dir.display());
    }
    OK
});
hle_force_big!(c"_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE", c"fsp-srv: this game's save", fn save_existing(uid: *const c_void) -> u32 {
    // SAFETY: the game's Uid.
    u32::from(unsafe { save_exists(uid) })
});
hle_force_big!(c"_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE", c"fsp-srv: only this game's saves exist", fn save_existing_app(app: u64, uid: *const c_void) -> i32 {
    // SAFETY: the game's Uid.
    i32::from(app == crate::profile::PROGRAM_ID && unsafe { save_exists(uid) })
});
hle_force_big!(c"_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE", c"fsp-srv: there is no other program's save", fn mount_save_ro(_name: *const c_char, app: u64, _uid: *const c_void) -> NnResult {
    log!("[RED] fs read-only mount of another program's save data: program {app:016x}, the host has none");
    TARGET_NOT_FOUND
});

unsafe fn commit(name: *const c_char) -> NnResult {
    service();
    save_request(true);
    // SAFETY: the game's string.
    match FS.commit(unsafe { bytes(name) }, now_ns()) {
        Commit::Done => OK,
        Commit::Failed | Commit::Refused(_) => FAILED,
    }
}

hle_force_big!(c"_ZN2nn2fs6CommitEPKc", c"fsp-srv: commits the save's work folder", fn commit_one(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    unsafe { commit(name) }
});
hle_force_big!(c"_ZN2nn2fs14CommitSaveDataEPKc", c"fsp-srv: the old name of Commit", fn commit_save(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    unsafe { commit(name) }
});

// ---------------- files ----------------

hle_force_big!(c"_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", c"fsp-srv: opens a host file or a .nup entry", fn open_file(out: *mut u64, name: *const c_char, mode: u32) -> NnResult {
    // SAFETY: the game's string and result variable.
    unsafe { give(out, FS.open(path(name), mode).map(|h| h << 4)) }
});

/// `ReadFile`: the bytes read, up to the end of the file.
unsafe fn read(h: u64, off: i64, buf: *mut u8, len: usize) -> Res<usize> {
    // SAFETY: dm_guest_write_prepare only changes the protection of the pages it is given, and the buffer
    // is the game's.
    unsafe { FS.read(handle(h), off, buf, len, &|p, n| dm_guest_write_prepare(p.cast(), n)) }
}

unsafe fn read_some(out: *mut u64, h: u64, off: i64, buf: *mut u8, len: usize) -> NnResult {
    // SAFETY: the game's buffer and result variable.
    unsafe {
        out.write(0);
        give(out, read(h, off, buf, len).map(|n| n as u64))
    }
}

/// The form without a count: a short read is a failure.
unsafe fn read_all(h: u64, off: i64, buf: *mut u8, len: usize) -> NnResult {
    // SAFETY: the game's buffer.
    code(unsafe { read(h, off, buf, len) }.and_then(|got| {
        if got == len {
            return Ok(());
        }
        log!("fs ReadFile short read: offset {off}, wanted {len}, got {got}");
        Err(FAILED)
    }))
}

hle_force_big!(c"_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", c"fsp-srv: pread", fn read_file(out: *mut u64, h: u64, off: i64, buf: *mut u8, len: usize) -> NnResult {
    // SAFETY: the game's buffers.
    unsafe { read_some(out, h, off, buf, len) }
});
hle_force_big!(c"_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE", c"fsp-srv: pread", fn read_file_option(out: *mut u64, h: u64, off: i64, buf: *mut u8, len: usize, _option: *const c_void) -> NnResult {
    // SAFETY: the game's buffers.
    unsafe { read_some(out, h, off, buf, len) }
});
hle_force_big!(c"_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", c"fsp-srv: pread, all of it", fn read_file_all(h: u64, off: i64, buf: *mut u8, len: usize) -> NnResult {
    // SAFETY: the game's buffer.
    unsafe { read_all(h, off, buf, len) }
});
hle_force_big!(c"_ZN2nn2fs8ReadFileENS0_10FileHandleElPvmRKNS0_10ReadOptionE", c"fsp-srv: pread, all of it", fn read_file_all_option(h: u64, off: i64, buf: *mut u8, len: usize, _option: *const c_void) -> NnResult {
    // SAFETY: the game's buffer.
    unsafe { read_all(h, off, buf, len) }
});
hle_force_big!(c"_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", c"fsp-srv: pwrite", fn write_file(h: u64, off: i64, buf: *const u8, len: usize, _option: *const c_void) -> NnResult {
    // SAFETY: the game's buffer of `len` bytes.
    let data = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buf, len) } };
    code(FS.write(handle(h), off, data, now_ns()))
});
hle_force_big!(c"_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", c"fsp-srv: fstat", fn get_file_size(out: *mut i64, h: u64) -> NnResult {
    // SAFETY: the game's result variable.
    unsafe { give(out, FS.file_size(handle(h))) }
});
hle_force_big!(c"_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", c"fsp-srv: ftruncate", fn set_file_size(h: u64, size: i64) -> NnResult {
    code(FS.set_file_size(handle(h), size))
});
hle_force_big!(c"_ZN2nn2fs9FlushFileENS0_10FileHandleE", c"fsp-srv: writes are in the page cache already", fn flush_file(h: u64) -> NnResult {
    handle(h);
    OK
});
hle_force_big!(c"_ZN2nn2fs9CloseFileENS0_10FileHandleE", c"fsp-srv: close", fn close_file(h: u64) {
    FS.close(handle(h));
});

// ---------------- names and directories ----------------

hle_force_big!(c"_ZN2nn2fs10CreateFileEPKcl", c"fsp-srv: a new host file", fn create_file(name: *const c_char, size: i64) -> NnResult {
    // SAFETY: the game's string.
    code(FS.create_file(unsafe { path(name) }, size))
});
hle_force_big!(c"_ZN2nn2fs10DeleteFileEPKc", c"fsp-srv: unlink", fn delete_file(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.delete_file(unsafe { path(name) }))
});
hle_force_big!(c"_ZN2nn2fs15CreateDirectoryEPKc", c"fsp-srv: mkdir", fn create_directory(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.create_dir(unsafe { path(name) }))
});
hle_force_big!(c"_ZN2nn2fs15DeleteDirectoryEPKc", c"fsp-srv: rmdir", fn delete_directory(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.delete_dir(unsafe { path(name) }))
});
hle_force_big!(c"_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc", c"fsp-srv: recursive delete", fn delete_directory_all(name: *const c_char) -> NnResult {
    // SAFETY: the game's string.
    code(FS.delete_dir_recursively(unsafe { path(name) }))
});

unsafe fn rename(from: *const c_char, to: *const c_char) -> NnResult {
    service();
    // SAFETY: the game's strings.
    let (from, to) = unsafe { (bytes(from), bytes(to)) };
    save_request(FS.is_save(from) || FS.is_save(to));
    code(FS.rename(from, to))
}

hle_force_big!(c"_ZN2nn2fs10RenameFileEPKcS2_", c"fsp-srv: rename", fn rename_file(from: *const c_char, to: *const c_char) -> NnResult {
    // SAFETY: the game's strings.
    unsafe { rename(from, to) }
});
hle_force_big!(c"_ZN2nn2fs15RenameDirectoryEPKcS2_", c"fsp-srv: rename", fn rename_directory(from: *const c_char, to: *const c_char) -> NnResult {
    // SAFETY: the game's strings.
    unsafe { rename(from, to) }
});
hle_force_big!(c"_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", c"fsp-srv: stat", fn entry_type(out: *mut i32, name: *const c_char) -> NnResult {
    // SAFETY: the game's string and result variable.
    unsafe { give(out, FS.entry_type(path(name)).map(i32::from)) }
});
hle_force_big!(c"_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", c"fsp-srv: a host or .nup directory", fn open_directory(out: *mut u64, name: *const c_char, mode: u32) -> NnResult {
    // SAFETY: the game's string and result variable.
    unsafe { give(out, FS.open_dir(path(name), mode)) }
});
hle_force_big!(c"_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl", c"fsp-srv: the next entries", fn read_directory(count: *mut i64, entries: *mut MaybeUninit<DirectoryEntry>, h: u64, max: i64) -> NnResult {
    service();
    let max = usize::try_from(max).unwrap_or(0);
    // SAFETY: the game's array of `max` entries.
    let out = if max == 0 { &mut [][..] } else { unsafe { std::slice::from_raw_parts_mut(entries, max) } };
    // SAFETY: the game's result variable.
    unsafe {
        count.write(0);
        give(count, FS.read_dir(h, out).map(|n| n as i64))
    }
});
hle_force_big!(c"_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE", c"fsp-srv: counts the entries", fn directory_count(out: *mut i64, h: u64) -> NnResult {
    service();
    // SAFETY: the game's result variable.
    unsafe { give(out, FS.dir_count(h)) }
});
hle_force_big!(c"_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", c"fsp-srv: closedir", fn close_directory(h: u64) {
    service();
    FS.close_dir(h);
});

// ---------------- settings of the fs service the host has no use for ----------------

hle_force_big!(c"_ZN2nn2fs25EnableGlobalFileDataCacheEPvm", c"fsp-srv: reads go through the page cache", fn enable_cache(_buf: *mut c_void, _size: usize) {});
hle_force_big!(c"_ZN2nn2fs6detail18IsEnabledAccessLogEj", c"fsp-srv: no access log", fn access_log_mask(_mask: u32) -> u32 {
    0
});
hle_force_big!(c"_ZN2nn2fs6detail18IsEnabledAccessLogEv", c"fsp-srv: no access log", fn access_log() -> u32 {
    0
});

