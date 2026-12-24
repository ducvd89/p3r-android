//! The driver's pipeline cache, its file, its stamp and the saver (`vka_pso.c`, "The pipeline cache").
//!
//! `DM_VK_PCACHE` (restart) names the file: unset, the default name in `DM_TEMP` (or `HOME`) with the
//! driver's tag and the cache's generation; a path, that file; `0`, no file at all, so the run starts
//! empty and keeps nothing. The file is kept for one shader library at a time: its stamp `<file>.lib`
//! names the library it was saved with and lists the shaders whose pipelines it holds, and a file of
//! another library is read only when its shaders are mostly byte for byte the same in this one.
//!
//! [`choose`], [`list_path`], [`ours`], [`due`] and [`write_atomic`] are the rules, free of Vulkan and
//! tested; [`open`], [`save_now`] and [`save`] are the driver and the files around them.

use std::path::{Path, PathBuf};

/// `VKA_PCACHE_GEN` (`vka_fpenv.h`): a change in how pipelines are compiled that the cache's header
/// cannot show takes a new one, so the files of the old one are not read again.
pub const GEN: &str = "-fp0";
/// `DM_VK_PCACHE_KEEP`'s default: the most of the live shaders a file of another library may hold that
/// are stale. 0: a file of another library is never read.
pub const KEEP: i32 = 50;
/// A save is due this many seconds after the last one when pipelines were made since.
const SAVE_S: u64 = 20;
/// ... and this many for a pipeline that took over a second on the frame path.
const SAVE_SLOW_S: u64 = 3;
/// A cache over this many MiB with fewer than [`FEW`] new pipelines waits [`SAVE_BIG_S`].
const BIG_MB: usize = 32;
const FEW: u64 = 32;
const SAVE_BIG_S: u64 = 150;
/// The header of a cache file: a length, a version, a vendor, a device and the driver's UUID.
const HEADER: usize = 33;

/// `vka_pcache_name` (`vka_fpenv.h`): `vk_pipelines[-<driver tag>]<gen>.bin` in `dir`.
pub fn pcache_name(dir: &str, tag: Option<&str>, generation: &str) -> String {
    let t = tag.map(|t| format!("-{t}")).unwrap_or_default();
    format!("{dir}/vk_pipelines{t}{generation}.bin")
}

/// The pipeline cache's file: none for `DM_VK_PCACHE=0`; an empty value counts as unset, so the
/// default name, and none with no `DM_TEMP` and no `HOME`.
pub fn choose(pcache: Option<&str>, temp: Option<&str>, home: Option<&str>, tag: Option<&str>) -> Option<PathBuf> {
    match pcache {
        // "0" was taken as a file named 0 in the working folder before, so a second "cold" run read
        // the first one's pipelines back.
        Some("0") => None,
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => Some(PathBuf::from(pcache_name(dir(temp, home)?, tag, GEN))),
    }
}

/// Whether the default name is the one used, so that the generation before's files are removed.
pub fn is_default(pcache: Option<&str>) -> bool {
    pcache.map_or(true, |p| p.is_empty())
}

/// The prewarm list's file: the pipeline cache's name with `.keys` when `DM_VK_PCACHE` names one, and
/// the default name's beside it otherwise. Whatever the driver (a key names shaders and state, not
/// driver code).
pub fn list_path(pcache: Option<&str>, temp: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    match pcache {
        Some(e) if !e.is_empty() && e != "0" => Some(PathBuf::from(format!("{e}.keys"))),
        _ => Some(PathBuf::from(format!("{}/vk_pipelines.keys", dir(temp, home)?))),
    }
}

fn dir<'a>(temp: Option<&'a str>, home: Option<&'a str>) -> Option<&'a str> {
    match (non_empty(temp), non_empty(home)) {
        (Some(t), _) => Some(t),
        (None, Some(h)) => Some(h),
        _ => None,
    }
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// Whether a cache file is this device's: its header names the vendor, the device and the driver's
/// pipeline cache UUID. Under [`HEADER`] bytes it is no cache.
pub fn ours(d: &[u8], vendor: u32, device: u32, uuid: &[u8]) -> bool {
    if d.len() < HEADER {
        return false;
    }
    let hl = u32::from_le_bytes(d[0..4].try_into().unwrap());
    let ver = u32::from_le_bytes(d[4..8].try_into().unwrap());
    let v = u32::from_le_bytes(d[8..12].try_into().unwrap());
    let dev = u32::from_le_bytes(d[12..16].try_into().unwrap());
    hl >= 32
        && ver == crate::gfx::vk::VK_PIPELINE_CACHE_HEADER_VERSION_ONE as u32
        && v == vendor
        && dev == device
        && d[16..16 + uuid.len()] == *uuid
}

/// How many bytes of a file of this device's the driver starts with: all of them or none. The stamp is
/// asked only when the shader library is known; it says no when stale, off or not there.
pub fn initial(len: usize, lib: u64, stamp: impl FnOnce() -> bool) -> usize {
    if len == 0 || (lib != 0 && !stamp()) { 0 } else { len }
}

/// Whether a save is due. `force` 1: now, on the caller's thread. 2: a pipeline that took over a
/// second, due [`SAVE_SLOW_S`] after the last save.
pub fn due(now: u64, last: u64, made: u64, saved_at: u64, bytes: usize, force: i32, parts_due: bool, learned_dirty: bool) -> bool {
    if force != 1 {
        // Nothing to save: no new pipeline, and neither the shader parts' cache nor the learned list.
        if made == saved_at && !parts_due && !learned_dirty {
            return false;
        }
        let mut s = if force == 2 { SAVE_SLOW_S } else { SAVE_S };
        // A large cache with fewer than FEW new pipelines waits longer: a save copies and writes the
        // whole cache, and a 72 MB one took 4.5 s on a phone short of memory.
        if force != 2 && made != saved_at && made.wrapping_sub(saved_at) < FEW && bytes > BIG_MB << 20 && SAVE_BIG_S > s {
            s = SAVE_BIG_S;
        }
        if now.wrapping_sub(last) < s * 1_000_000_000 {
            return false;
        }
    }
    true
}

/// `data` to `path` whole or not at all: `<path>.tmp`, then a rename. Whatever fails, the tmp is
/// unlinked and the old file stays.
pub fn write_atomic(path: &Path, data: &[u8]) -> bool {
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    if std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path)).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    use super::{choose, dir, due, initial, is_default, list_path, ours, pcache_name, write_atomic, GEN, HEADER, KEEP};
    use crate::gfx::pso::builds::now_ns;
    use crate::gfx::pso::keep::{self, Ent, Stamp, What};
    use crate::gfx::pso::{ahead::live as ahead, learned, stats};
    use crate::gfx::shader::shaders;
    use crate::gfx::shader::types::PckEnt;
    use crate::gfx::vk::*;
    use crate::gfx::vka::{self, v};
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
    use std::sync::{Condvar, Mutex, MutexGuard, Once, OnceLock, PoisonError};

    /// The driver's pipeline cache.
    static PC: AtomicU64 = AtomicU64::new(0);
    /// The cache file's name; empty when the run keeps none.
    static PATH: OnceLock<Vec<u8>> = OnceLock::new();
    /// The prewarm list's name.
    static PW: OnceLock<Vec<u8>> = OnceLock::new();
    /// The library this run's cache file is stamped with; 0: none known, and no stamp written.
    static LIB: AtomicU64 = AtomicU64::new(0);
    /// The shaders the file was read with that this library has the same, and the stale estimate.
    static PCK: OnceLock<Mutex<Stamp>> = OnceLock::new();

    fn pck() -> MutexGuard<'static, Stamp> {
        PCK.get_or_init(|| Mutex::new(Stamp::default())).lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The count of pipelines made at the last good save (`g_saved_at`); the count itself is [`stats::MADE`].
    static SAVED_AT: AtomicU64 = AtomicU64::new(0);
    static SAVE_NS: AtomicU64 = AtomicU64::new(0);
    /// The cache file's size at its last read or save.
    static BYTES: AtomicU64 = AtomicU64::new(0);
    /// One save at a time (the saver thread, a forced save).
    static SAVE_MU: Mutex<()> = Mutex::new(());
    static SV: Mutex<bool> = Mutex::new(false);
    static SV_CV: Condvar = Condvar::new();
    static SV_UP: AtomicBool = AtomicBool::new(false);
    /// The shader parts' cache has something to save (`g_pcl_due`).
    pub static PCL_DUE: AtomicBool = AtomicBool::new(false);

    /// `pc_open`: once per process, in the C's order.
    pub fn open() {
        static ONCE: Once = Once::new();
        ONCE.call_once(open_once);
    }

    fn open_once() {
        let pcache = crate::env::get("DM_VK_PCACHE");
        let temp = crate::env::get("DM_TEMP");
        let home = crate::env::get("HOME");
        let tag = driver_tag();
        let path = choose(pcache.as_deref(), temp.as_deref(), home.as_deref(), tag.as_deref());
        let bytes = path.as_ref().map(|p| p.as_os_str().as_bytes().to_vec()).unwrap_or_default();
        let _ = PATH.set(bytes.clone());
        super::super::builds::Heavy::set_cache(&bytes);
        if let Some(p) = list_path(pcache.as_deref(), temp.as_deref(), home.as_deref()) {
            let _ = PW.set(p.as_os_str().as_bytes().to_vec());
        }
        // A custom driver (DM_VK_DRIVER) keeps its own file, so switching drivers leaves the system
        // driver's cache alone. The generation before's files go with their stamps, and only when the
        // default name is the one taken.
        if is_default(pcache.as_deref()) {
            if let Some(d) = dir(temp.as_deref(), home.as_deref()) {
                let old = PathBuf::from(pcache_name(d, tag.as_deref(), ""));
                if std::fs::remove_file(&old).is_ok() {
                    pvlog!("pipeline cache {} of the generation before {GEN} (compiled with the game's FPCR) removed", old.display());
                }
                let _ = std::fs::remove_file(format!("{}.lib", old.display()));
            }
        }
        let mut data: Vec<u8> = Vec::new();
        if !bytes.is_empty() {
            // The header names the device: a cache of another driver is dropped here (the driver would
            // ignore it too). A file of no header at all is not a cache, and is not complained of.
            if let Ok(d) = std::fs::read(Path::new(OsStr::from_bytes(&bytes))) {
                if d.len() >= HEADER {
                    if ours(&d, vendor(), device(), &uuid()) {
                        data = d;
                    } else {
                        pvlog!("pipeline cache {} is another driver's: started empty", String::from_utf8_lossy(&bytes));
                    }
                }
            }
        }
        let lib = if bytes.is_empty() { 0 } else { unsafe { crate::gfx::shader::capi::vka_shader_lib_id() } };
        LIB.store(lib, Relaxed);
        let mut n = initial(data.len(), lib, || stamp(&bytes, lib, data.len()));
        // SAFETY: the device is up.
        let v = unsafe { v() };
        let mut pc = VkPipelineCache::NULL;
        let mut ci = VkPipelineCacheCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
            pNext: std::ptr::null(),
            flags: 0,
            initialDataSize: n,
            pInitialData: if n != 0 { data.as_ptr().cast() } else { std::ptr::null() },
        };
        // SAFETY: the create info and its data outlive the call.
        let mut r = unsafe { vka::vkCreatePipelineCache(v.dev, &ci, std::ptr::null(), &mut pc) };
        if r != VK_SUCCESS && n != 0 {
            ci.initialDataSize = 0;
            ci.pInitialData = std::ptr::null();
            // SAFETY: as above.
            r = unsafe { vka::vkCreatePipelineCache(v.dev, &ci, std::ptr::null(), &mut pc) };
            *pck() = Stamp::default();
            n = 0;
        }
        if r == VK_SUCCESS {
            PC.store(pc.0, Relaxed);
            BYTES.store(n as u64, Relaxed);
            let g = pck();
            pvlog!(
                "pipeline cache {}: {} bytes read (its stamp lists {} shaders, {} stale)",
                where_read(pcache.as_deref()),
                n,
                g.ent.len(),
                g.dead
            );
        } else {
            pvred!("vkCreatePipelineCache {}: pipelines are built without a cache", r);
        }
        crate::gfx::pso::prepare::open();
        ahead::load();
        learned::load();
        if let Ok(th) = std::thread::Builder::new().name("vk-pcache".into()).spawn(saver) {
            drop(th);
            SV_UP.store(true, Relaxed);
        }
        // The start waits for the whole list only with a cold cache that can be saved.
        ahead::start(learned::STARTUP.load(SeqCst) && n == 0 && !handle().is_null() && !bytes.is_empty());
        // The list is read and ordered.
        learned::OPEN.store(true, Release);
        ahead::compute_start();
    }

    /// One save at a time (`g_save_mu`): held around [`crate::gfx::pso::prepare::save`] outside of [`save_now`].
    pub fn saving() -> MutexGuard<'static, ()> {
        SAVE_MU.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The saver thread: waits for a save to be asked for, then takes [`SAVE_MU`].
    fn saver() {
        // SAFETY: the host's floating-point environment, as every host thread sets it.
        unsafe { vka_fp_host(c"vk-pcache".as_ptr()) };
        loop {
            let mut g = SV.lock().unwrap_or_else(PoisonError::into_inner);
            while !*g {
                g = SV_CV.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
            *g = false;
            drop(g);
            let _s = SAVE_MU.lock().unwrap_or_else(PoisonError::into_inner);
            save_now();
        }
    }

    unsafe extern "C" {
        // vka_fpenv.h: the host's floating-point environment on this thread.
        fn vka_fp_host(who: *const std::ffi::c_char) -> u64;
    }

    /// The stamp of the file that was read: the library it was saved with and the shaders it holds.
    /// False when the run starts empty whatever the file holds.
    fn stamp(path: &[u8], lib: u64, bytes: usize) -> bool {
        let sp = format!("{}.lib", String::from_utf8_lossy(path));
        // A stamp of 64 MiB or more, or an empty one, counts as none.
        let old = std::fs::read(&sp).ok().filter(|t| !t.is_empty() && t.len() < (64 << 20)).map(|t| Stamp::parse(&t)).unwrap_or_default();
        let t0 = now_ns();
        let d = keep::decide(&old, lib, KEEP, |k| shaders::content(k));
        let ms = (now_ns().wrapping_sub(t0)) as f64 / 1e6;
        let p = String::from_utf8_lossy(path);
        match d.what {
            What::Carried => {
                pvlog!(
                    "pipeline cache {p} ({bytes} bytes) is of another shader library: kept, {} of the {} shaders it lists are byte for byte the same in this one ({} changed or dropped: their pipelines are made again), {} stale shaders in the file in all, at most {KEEP}% of the kept ones allowed (DM_VK_PCACHE_KEEP; {ms:.0} ms)",
                    d.live, old.ent.len(), d.changed, d.dead
                );
            }
            What::Unverified => pvlog!(
                "pipeline cache {p} ({bytes} bytes) is of another shader library: kept, its stamp (an older host's) names one library but lists no shaders; they are counted from this run on"
            ),
            What::Stale => {
                pvlog!(
                    "pipeline cache {p} ({bytes} bytes) is of another shader library: started empty, {} of the {} shaders it lists are the same in this one, {} stale (changed or dropped by this and earlier updates), over DM_VK_PCACHE_KEEP={KEEP}% of them; the next save replaces it ({ms:.0} ms)",
                    d.live, old.ent.len(), old.dead + d.changed as u64
                );
                return false;
            }
            What::Off => {
                pvlog!("pipeline cache {p} ({bytes} bytes) is of another shader library: started empty (DM_VK_PCACHE_KEEP=0; the next save replaces it)");
                return false;
            }
            What::NoStamp => {
                pvlog!(
                    "pipeline cache {p} ({bytes} bytes) is not stamped with its shader library: started empty (it may hold every library's shaders, which would all be loaded; the next save replaces it)"
                );
                return false;
            }
            What::Same => {}
        }
        if !d.what.reads() {
            return false;
        }
        *pck() = d.out;
        true
    }

    fn where_read(pcache: Option<&str>) -> String {
        match PATH.get().filter(|p| !p.is_empty()) {
            Some(p) => String::from_utf8_lossy(p).into_owned(),
            None if pcache == Some("0") => "(none: DM_VK_PCACHE=0)".into(),
            None => "(not kept: no DM_TEMP or HOME)".into(),
        }
    }

    fn vendor() -> u32 {
        // SAFETY: the device is up.
        unsafe { v().props.vendorID }
    }

    fn device() -> u32 {
        // SAFETY: the device is up.
        unsafe { v().props.deviceID }
    }

    fn uuid() -> [u8; VK_UUID_SIZE as usize] {
        // SAFETY: the device is up, and its UUID is that long.
        unsafe { std::slice::from_raw_parts(v().props.pipelineCacheUUID.as_ptr().cast(), VK_UUID_SIZE as usize) }
            .try_into()
            .unwrap()
    }

    pub fn driver_tag() -> Option<String> {
        // SAFETY: the device is up.
        let t = unsafe { vka_driver_tag() };
        if t.is_null() {
            None
        } else {
            // SAFETY: the C's string, kept for the process.
            Some(unsafe { CStr::from_ptr(t) }.to_string_lossy().into_owned())
        }
    }

    unsafe extern "C" {
        // vka_dev.c: a file-name-safe name of the custom driver in use, null for the system's.
        fn vka_driver_tag() -> *const std::ffi::c_char;
    }

    /// The driver's pipeline cache.
    pub fn handle() -> VkPipelineCache {
        VkPipelineCache(PC.load(Relaxed))
    }

    /// The cache file's name; empty when the run keeps none.
    pub fn path() -> &'static [u8] {
        PATH.get().map(|p| p.as_slice()).unwrap_or_default()
    }

    /// The prewarm list's name.
    pub fn list() -> &'static [u8] {
        PW.get().map(|p| p.as_slice()).unwrap_or_default()
    }

    /// The library this run's cache file is stamped with.
    pub fn library() -> u64 {
        LIB.load(Relaxed)
    }

    /// The cache and the prewarm list to their files. `vkGetPipelineCacheData` runs without `g_mu`: the
    /// cache is internally synchronized, and holding it there kept the replay thread's pipeline lookups
    /// waiting for a 17 MB copy once a minute.
    pub fn save_now() {
        let t = now_ns();
        let made = stats::made();
        let mut n = 0usize;
        let path = path();
        if !handle().is_null() && !path.is_empty() && made != SAVED_AT.load(Relaxed) {
            // The cache grows between the size query and the copy while prewarm and optimizer threads add
            // pipelines: the copy then answers VK_INCOMPLETE with a partial blob. Tried up to 3 times with
            // a quarter more room; only a complete copy is written.
            // SAFETY: the device is up.
            let v = unsafe { v() };
            let mut gr = VK_INCOMPLETE;
            let mut buf: Vec<u8> = Vec::new();
            for _ in 0..3 {
                let mut q = 0usize;
                // SAFETY: a size query with no data.
                if unsafe { vka::vkGetPipelineCacheData(v.dev, handle(), &mut q, std::ptr::null_mut()) } != VK_SUCCESS || q == 0 {
                    gr = VK_ERROR_UNKNOWN;
                    break;
                }
                buf = Vec::new();
                if buf.try_reserve_exact(q + q / 4).is_err() {
                    gr = VK_ERROR_OUT_OF_HOST_MEMORY;
                    break;
                }
                buf.resize(q + q / 4, 0);
                n = buf.len();
                // SAFETY: the buffer is as long as the size asked for.
                gr = unsafe { vka::vkGetPipelineCacheData(v.dev, handle(), &mut n, buf.as_mut_ptr().cast()) };
                if gr != VK_INCOMPLETE {
                    break;
                }
            }
            if gr != VK_SUCCESS {
                static SAID: AtomicUsize = AtomicUsize::new(0);
                if SAID.fetch_add(1, Relaxed) < 4 {
                    pvred!("pipeline cache not saved: vkGetPipelineCacheData {} after 3 tries (pipelines being added meanwhile); the next save tries again", gr);
                }
                buf.clear();
                n = 0;
            } else {
                // The driver says how many bytes it wrote: only those go to the file, not the quarter
                // more that was asked for.
                buf.truncate(n);
            }
            if !buf.is_empty() {
                if write_atomic(Path::new(OsStr::from_bytes(path)), &buf) {
                    SAVED_AT.store(made, Relaxed);
                    BYTES.store(n as u64, Relaxed);
                    // Its stamp after it: the shaders it was read with that this library keeps, and those
                    // this run made. Written whole or not at all, and with no library known there is no
                    // text, so the write fails and the old stamp goes with the new cache.
                    let sp = PathBuf::from(format!("{}.lib", String::from_utf8_lossy(path)));
                    let lib = library();
                    let txt = if lib != 0 {
                        let mut nr = 0usize;
                        // SAFETY: the array is the C's malloc's, and is freed below.
                        let run = shaders::made(&mut nr);
                        let run: Vec<Ent> = if run.is_null() {
                            Vec::new()
                        } else {
                            // SAFETY: nr entries of PckEnt, read one by one.
                            let v: Vec<Ent> = (0..nr)
                                .map(|i| {
                                    let e = unsafe { &*run.cast::<PckEnt>().add(i) };
                                    Ent { key: e.key, hash: e.hash }
                                })
                                .collect();
                            // SAFETY: it came from malloc.
                            unsafe { libc::free(run.cast()) };
                            v
                        };
                        let g = pck();
                        let txt = keep::format(lib, g.dead, &g.ent, &run);
                        drop(g);
                        Some(txt)
                    } else {
                        None
                    };
                    // A stamp that cannot be written is removed, and the next run starts empty.
                    if !txt.is_some_and(|t| write_atomic(&sp, t.as_bytes())) {
                        let _ = std::fs::remove_file(&sp);
                    }
                } else {
                    static SAID: AtomicUsize = AtomicUsize::new(0);
                    if SAID.fetch_add(1, Relaxed) < 2 {
                        pvred!("pipeline cache not written to {}", String::from_utf8_lossy(path));
                    }
                    buf.clear();
                    n = 0;
                }
            }
        }
        let keys = ahead::save();
        learned::save();
        // The learned programs, and the shader parts' cache when due: `save(1)` sets PCL_DUE before this.
        let due = PCL_DUE.swap(false, Relaxed);
        crate::gfx::pso::prepare::save(due);
        let dt = now_ns().wrapping_sub(t);
        stats::SAVE_NS.fetch_add(dt, Relaxed);
        if n != 0 || keys > 0 {
            let where_to = if path.is_empty() { "(none)".to_string() } else { String::from_utf8_lossy(path).into_owned() };
            pvlog!(
                "pipeline cache: {n} bytes written to {where_to} ({made} pipelines made this run), prewarm list {keys} keys, {:.0} ms (on the saver thread)",
                dt as f64 / 1e6
            );
        }
    }

    /// `vka_pso_save`: a save is due [`super::SAVE_S`] after the last one when pipelines were made
    /// since, and runs on the saver thread. `force` 1: now, on the caller's thread.
    pub fn save(force: i32) {
        if handle().is_null() {
            return;
        }
        let t = now_ns();
        if force != 1 {
            let made = stats::made();
            if !due(t, SAVE_NS.load(Relaxed), made, SAVED_AT.load(Relaxed), BYTES.load(Relaxed) as usize, force, PCL_DUE.load(Relaxed), learned::DIRTY.load(Relaxed)) {
                return;
            }
            SAVE_NS.store(t, Relaxed);
            if SV_UP.load(Relaxed) {
                let mut g = SV.lock().unwrap_or_else(PoisonError::into_inner);
                *g = true;
                SV_CV.notify_one();
                return;
            }
        }
        SAVE_NS.store(t, Relaxed);
        if force == 1 {
            PCL_DUE.store(true, Relaxed);
        }
        let _s = SAVE_MU.lock().unwrap_or_else(PoisonError::into_inner);
        save_now();
    }
}

#[cfg(test)]
mod tests {
    use super::super::keep;
    use crate::gfx::pso::keep::{Ent, Stamp, What};
    use super::*;

    #[test]
    fn the_driver_gets_the_whole_file_or_nothing() {
        assert_eq!(super::initial(17_000_000, 5, || true), 17_000_000);
        assert_eq!(super::initial(17_000_000, 5, || false), 0);
        assert_eq!(super::initial(17_000_000, 0, || panic!("no library: the stamp is not asked")), 17_000_000);
        assert_eq!(super::initial(0, 5, || panic!("no file: the stamp is not asked")), 0);
    }

    #[test]
    fn the_file_is_named_by_the_driver_and_the_generation() {
        assert_eq!(pcache_name("/data", None, GEN), "/data/vk_pipelines-fp0.bin");
        assert_eq!(pcache_name("/data", Some("adreno"), GEN), "/data/vk_pipelines-adreno-fp0.bin");
        assert_eq!(pcache_name("/data", None, ""), "/data/vk_pipelines.bin");
    }

    #[test]
    fn the_choice_follows_dm_vk_pcache() {
        // Unset: the default name in DM_TEMP, or in HOME when there is no DM_TEMP.
        assert_eq!(choose(None, Some("/t"), Some("/h"), None), Some(PathBuf::from("/t/vk_pipelines-fp0.bin")));
        assert_eq!(choose(None, None, Some("/h"), Some("turnip")), Some(PathBuf::from("/h/vk_pipelines-turnip-fp0.bin")));
        // A path: that file, as named.
        assert_eq!(choose(Some("/o/c.bin"), Some("/t"), None, None), Some(PathBuf::from("/o/c.bin")));
        // "0": no file. An empty value counts as unset, so the default name.
        assert_eq!(choose(Some("0"), Some("/t"), Some("/h"), None), None);
        assert_eq!(choose(Some(""), Some("/t"), Some("/h"), None), Some(PathBuf::from("/t/vk_pipelines-fp0.bin")));
        assert_eq!(choose(Some(""), None, Some("/h"), None), Some(PathBuf::from("/h/vk_pipelines-fp0.bin")));
        // No DM_TEMP and no HOME: none.
        assert_eq!(choose(None, None, None, None), None);
        assert_eq!(choose(None, Some(""), Some(""), None), None);
        assert_eq!(choose(Some(""), None, None, None), None);
        // Only the default name is the one whose generation before is removed.
        assert!(is_default(None));
        assert!(is_default(Some("")));
        assert!(!is_default(Some("0")));
        assert!(!is_default(Some("/o/c.bin")));
    }

    #[test]
    fn the_list_is_beside_the_cache() {
        // A real path gives its own; unset, empty or "0" gives the default's.
        assert_eq!(list_path(Some("/o/c.bin"), None, None), Some(PathBuf::from("/o/c.bin.keys")));
        assert_eq!(list_path(Some("0"), Some("/t"), None), Some(PathBuf::from("/t/vk_pipelines.keys")));
        assert_eq!(list_path(Some(""), Some("/t"), None), Some(PathBuf::from("/t/vk_pipelines.keys")));
        assert_eq!(list_path(None, Some("/t"), Some("/h")), Some(PathBuf::from("/t/vk_pipelines.keys")));
        assert_eq!(list_path(None, None, Some("/h")), Some(PathBuf::from("/h/vk_pipelines.keys")));
        // None only with neither folder.
        assert_eq!(list_path(None, None, None), None);
        assert_eq!(list_path(Some("0"), None, Some("")), None);
    }

    fn header(hl: u32, ver: u32, vendor: u32, device: u32, uuid: &[u8; 16]) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&hl.to_le_bytes());
        d.extend_from_slice(&ver.to_le_bytes());
        d.extend_from_slice(&vendor.to_le_bytes());
        d.extend_from_slice(&device.to_le_bytes());
        d.extend_from_slice(uuid);
        // A cache holds pipelines after its header.
        d.extend_from_slice(&[0; 64]);
        d
    }

    #[test]
    fn a_cache_of_another_device_is_not_ours() {
        let u = [7u8; 16];
        let ok = header(64, 1, 4530, 9, &u);
        assert!(ours(&ok, 4530, 9, &u));
        // Under the header: no cache. 32 bytes is one short of it, 33 is a cache.
        assert!(!ours(&ok[..HEADER - 1], 4530, 9, &u));
        assert_eq!(ok.len(), HEADER + 63);
        assert!(ours(&ok[..HEADER], 4530, 9, &u));
        assert!(!ours(&[], 4530, 9, &u));
        // Another vendor, device, version or UUID.
        assert!(!ours(&header(64, 1, 4531, 9, &u), 4530, 9, &u));
        assert!(!ours(&header(64, 1, 4530, 10, &u), 4530, 9, &u));
        assert!(!ours(&header(64, 2, 4530, 9, &u), 4530, 9, &u));
        assert!(!ours(&header(64, 1, 4530, 9, &[8; 16]), 4530, 9, &u));
        // A header that names less than 32 bytes is no cache, whatever the file holds.
        assert!(!ours(&header(20, 1, 4530, 9, &u), 4530, 9, &u));
        assert!(ours(&header(32, 1, 4530, 9, &u), 4530, 9, &u));
    }

    #[test]
    fn a_save_is_due_twenty_seconds_after_the_last() {
        let s = 20_000_000_000;
        // Nothing made since the last save, and nothing else to save: none.
        assert!(!due(0, 0, 5, 5, 0, 0, false, false));
        // Made since: due after the time.
        assert!(!due(s - 1, 0, 6, 5, 0, 0, false, false));
        assert!(due(s, 0, 6, 5, 0, 0, false, false));
        // The shader parts' cache or the learned list alone is enough, after the time.
        assert!(!due(s - 1, 0, 5, 5, 0, 0, true, false));
        assert!(due(s, 0, 5, 5, 0, 0, true, false));
        assert!(due(s, 0, 5, 5, 0, 0, false, true));
        // A slow pipeline waits three seconds.
        assert!(!due(2_999_999_999, 0, 6, 5, 0, 2, false, false));
        assert!(due(3_000_000_000, 0, 6, 5, 0, 2, false, false));
        // Forced: now, whatever the last save was.
        assert!(due(0, u64::MAX, 5, 5, 0, 1, false, false));
        // The difference of the counts wraps as the C's does: a count below the last save's is not
        // "few new", so a large cache does not wait the longer time.
        assert!(due(SAVE_BIG_S * 1_000_000_000 - 1, 0, 3, 5, (BIG_MB as usize + 1) << 20, 0, false, false));
        assert!(!due(SAVE_S * 1_000_000_000 - 1, 0, 3, 5, (BIG_MB as usize + 1) << 20, 0, false, false));
    }

    #[test]
    fn a_large_cache_with_few_new_pipelines_waits_longer() {
        let big = ((BIG_MB as u64) + 1) << 20;
        let at = (BIG_MB as u64) << 20;
        // Over the size and fewer than FEW new: 150 s.
        assert!(!due(SAVE_BIG_S * 1_000_000_000 - 1, 0, 6, 5, big as usize, 0, false, false));
        assert!(due(SAVE_BIG_S * 1_000_000_000, 0, 6, 5, big as usize, 0, false, false));
        // FEW new pipelines: the short time.
        assert!(due(SAVE_S * 1_000_000_000, 0, 5 + FEW, 5, big as usize, 0, false, false));
        // A cache of the size itself is not over it: the short time.
        assert!(due(SAVE_S * 1_000_000_000, 0, 6, 5, at as usize, 0, false, false));
        // A slow pipeline keeps its three seconds.
        assert!(due(SAVE_SLOW_S * 1_000_000_000, 0, 6, 5, big as usize, 2, false, false));
        // No new pipeline at all: the short time, as the C's clause asks for `made != saved_at`.
        assert!(due(SAVE_S * 1_000_000_000, 0, 5, 5, big as usize, 0, false, true));
    }

    #[test]
    fn a_file_is_written_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join("p3r-pso-cache");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("c.bin");
        assert!(write_atomic(&p, b"abcd"));
        assert_eq!(std::fs::read(&p).unwrap(), b"abcd");
        // A rename over a directory fails, and the tmp is gone.
        let d = dir.join("d");
        let _ = std::fs::create_dir_all(&d);
        assert!(!write_atomic(&d, b"x"));
        assert!(!p.join("x.tmp").exists());
        assert!(d.is_dir());
        // A folder that is not there: false, no tmp left, and nothing written.
        let gone = dir.join("no").join("c.bin");
        assert!(!write_atomic(&gone, b"x"));
        assert!(!gone.exists());
        assert!(!dir.join("no").join("c.bin.tmp").exists());
        // A failed write leaves the old file as it was.
        assert!(write_atomic(&p, b"ab"));
        assert!(!write_atomic(&d, b"yz"));
        assert_eq!(std::fs::read(&p).unwrap(), b"ab");
    }

    #[test]
    fn the_stamp_of_a_file_of_another_library_is_decided() {
        let old = Stamp { lib: 3, table: true, dead: 0, ent: vec![Ent { key: 1, hash: 10 }, Ent { key: 2, hash: 20 }] };
        // Both shaders are the same in this library: carried, and nothing is stale.
        let d = keep::decide(&old, 4, KEEP, |k| if k == 1 { 10 } else { 20 });
        assert_eq!(d.what, What::Carried);
        assert_eq!(d.live, 2);
        assert_eq!(d.changed, 0);
        assert_eq!(d.out.ent.len(), 2);
        // One of them changed: stale at 50 % of two kept.
        assert_eq!(keep::decide(&old, 4, KEEP, |k| if k == 1 { 10 } else { 21 }).what, What::Stale);
        // KEEP 0: never read.
        assert_eq!(keep::decide(&old, 4, 0, |_| 10).what, What::Off);
        // No stamp: started empty.
        assert_eq!(keep::decide(&Stamp::default(), 4, KEEP, |_| 10).what, What::NoStamp);
    }
}
