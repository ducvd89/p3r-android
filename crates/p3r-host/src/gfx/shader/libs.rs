//! The game's shader library and the ones added while the game runs (`vka_shader.c`: `lib_load`,
//! `lib_add_locked`, `live_scan_locked`, `vka_shader_live_poll`, `vka_shader_lib_add`, `lib_find`).
//!
//! The game's library is opened once, at the first program the replay resolves, from
//! `<dm_module_dir or .>/shaders/v-<DMSH_VK_CHAIN>/dmsh_vk.lib` or from `DM_VK_SHLIB`. A library added
//! later — the ctl's `shlib`, or a file written to the pack's `shaders/live/` — is searched after it and
//! kept for the run. Nothing is taken back: each one is leaked and published in an append-only table, so
//! [`find`] reads it without a lock.
//!
//! As in the C, `LOCK` is held over the whole of a load, the scan of `shaders/live/` and an add: a thread
//! that comes in while the file is read waits and then gets the library. What is never done with it held
//! is making a module. [`find`], [`count`] and [`lib_gen`] take no lock.

use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};

use super::names::{Tried, live_names};
use super::table;
use crate::gfx::shader_lib::Shlib;
use crate::gfx::vka::v;
use crate::vlog;
use crate::vred;

unsafe extern "C" {
    // gfx/shader_lib.rs
    fn vka_shlib_open(l: *mut Shlib, path: *const c_char, chain: *const c_char, vk_chain: *const c_char, game: *const c_char, abi: *const c_char, err: *mut c_char, errn: usize) -> c_int;
    fn vka_shlib_close(l: *mut Shlib);
    fn vka_shlib_str(field: *const u8, out: *mut c_char);
    // loader.c
    fn dm_module_dir() -> *const c_char;
}

/// `DMSH_CHAIN` (`dm/gfx/nvn/dmsh_chain.h`).
const CHAIN: &CStr = c"049826e0c4a1";
/// `DMSH_VK_CHAIN` (`dm/gfx/nvn/dmsh_chain_vk.h`).
const VK_CHAIN: &CStr = c"b0bfb3a2e3ba";
/// `DMSH_VK_ABI` (`dm/gfx/nvn/dmsh_chain_vk.h`).
const ABI: &CStr = c"288a138fa7d1";
/// `DM_GAME_ID` (`gen/game_profile.h`), as [`crate::profile::TITLE_ID`].
const GAME: &CStr = c"040091C0232EE000";
/// `DMSH_VK_DIR_PREFIX` / `DMSH_VK_LIB_FILE` (`dm/gfx/nvn/dmsh_abi_vk.h`).
const DIR_PREFIX: &str = "v-";
const LIB_FILE: &str = "dmsh_vk.lib";
/// The most libraries a run takes, the game's included (`VKA_MLIB_BLOCK * VKA_MLIB_BLOCKS`).
const MAX_LIBS: usize = table::MAX;
/// How often [`live_poll`] looks at the folder: every 120th call.
const POLL_EVERY: u32 = 120;

const _: () = {
    const fn has(hay: &str, needle: &str) -> bool {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        let mut i = 0;
        while i + n.len() <= h.len() {
            let mut k = 0;
            while k < n.len() && h[i + k] == n[k] {
                k += 1;
            }
            if k == n.len() {
                return true;
            }
            i += 1;
        }
        false
    }
    assert!(has(include_str!("../../../../../legacy/dm/gfx/nvn/dmsh_chain.h"), "#define DMSH_CHAIN \"049826e0c4a1\""));
    let k = include_str!("../../../../../legacy/dm/gfx/nvn/dmsh_chain_vk.h");
    let a = include_str!("../../../../../legacy/dm/gfx/nvn/dmsh_abi_vk.h");
    assert!(has(k, "#define DMSH_VK_CHAIN \"b0bfb3a2e3ba\""));
    assert!(has(k, "#define DMSH_VK_ABI \"288a138fa7d1\""));
    assert!(has(a, "#define DMSH_VK_DIR_PREFIX \"v-\""));
    assert!(has(a, "#define DMSH_VK_LIB_FILE \"dmsh_vk.lib\""));
    const fn eq(a: &[u8], b: &[u8]) -> bool {
        let mut i = 0;
        while i < a.len() && i < b.len() {
            if a[i] != b[i] {
                return false;
            }
            i += 1;
        }
        a.len() == b.len()
    }
    assert!(eq(CCHAIN, b"049826e0c4a1"));
    assert!(eq(VK_CHAIN_B, b"b0bfb3a2e3ba"));
    assert!(eq(ABI_B, b"288a138fa7d1"));
    assert!(eq(GAME_B, crate::profile::TITLE_ID.as_bytes()));
};
const CCHAIN: &[u8] = CHAIN.to_bytes();
const VK_CHAIN_B: &[u8] = VK_CHAIN.to_bytes();
const ABI_B: &[u8] = ABI.to_bytes();
const GAME_B: &[u8] = GAME.to_bytes();

/// 0 not tried, 1 loaded, -1 none: the C's `g_lib_state`, read without the lock for every program.
static STATE: AtomicI32 = AtomicI32::new(0);

/// `g_lib_state`, as the C's reads of it: 0 not tried, 1 loaded, -1 none.
pub fn lib_state() -> c_int {
    STATE.load(Acquire)
}
/// Raised at each added library: the caches of program results start again.
static LIB_GEN: AtomicU32 = AtomicU32::new(0);

/// What the C's `g_mu` guards of this file: the library file loaded and the `shaders/live/` names of
/// this run.
struct Libs {
    path: String,
    tried: Tried,
}

static LOCK: Mutex<Libs> = Mutex::new(Libs { path: String::new(), tried: Tried::new() });

fn lock() -> std::sync::MutexGuard<'static, Libs> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The library file: `DM_VK_SHLIB`, else this version's folder of the pack.
fn library_path() -> CString {
    if let Some(e) = crate::env::non_empty("DM_VK_SHLIB") {
        return CString::new(e).unwrap_or_else(|_| CString::new(".").unwrap());
    }
    let p = format!("{}/shaders/{DIR_PREFIX}{}", module_dir(), VK_CHAIN.to_string_lossy());
    CString::new(format!("{p}/{LIB_FILE}")).unwrap_or_else(|_| CString::new(".").unwrap())
}

/// The folder the modules came from, "." when there is none.
fn module_dir() -> String {
    // SAFETY: dm_module_dir returns NULL or a NUL-terminated string that lives for the run.
    let d = unsafe { dm_module_dir() };
    if d.is_null() {
        return ".".into();
    }
    let s = unsafe { CStr::from_ptr(d) }.to_string_lossy();
    if s.is_empty() {
        return ".".into();
    }
    s.into_owned()
}

fn live_dir() -> String {
    format!("{}/shaders/live", module_dir())
}

/// Opens a library for this host. The error is the C's one line.
fn open(path: &CStr) -> Result<Shlib, String> {
    let readable = unsafe { libc::access(path.as_ptr(), libc::R_OK) == 0 };
    let mut l = std::mem::MaybeUninit::<Shlib>::uninit();
    let mut err = [0 as c_char; 256];
    // SAFETY: a writable Shlib, NUL-terminated strings, and an error buffer of 256 bytes.
    let ok = readable
        && unsafe {
            vka_shlib_open(
                l.as_mut_ptr(),
                path.as_ptr(),
                CHAIN.as_ptr(),
                VK_CHAIN.as_ptr(),
                GAME.as_ptr(),
                ABI.as_ptr(),
                err.as_mut_ptr(),
                err.len(),
            ) != 0
        };
    if !ok {
        return Err(if readable { text(&err) } else { "missing".into() });
    }
    // SAFETY: vka_shlib_open wrote a whole Shlib.
    Ok(unsafe { l.assume_init() })
}

fn text(b: &[c_char]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    // SAFETY: the first n bytes of the buffer.
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(b.as_ptr().cast(), n) }).into_owned()
}

/// The programs whose shaders were missing, resolved again at their next draw (`gfx/shader/programs.rs`).
fn missing_dropped() -> usize {
    super::programs::missing_dropped()
}

/// The game's library, loaded if it is not yet.
pub fn load() -> bool {
    let s = STATE.load(Acquire);
    if s != 0 {
        return s > 0;
    }
    load_locked(&mut lock())
}

/// The C's `lib_load`, under `LOCK`.
fn load_locked(g: &mut Libs) -> bool {
    // Again under the lock: another thread may have loaded it while this one waited.
    let s = STATE.load(Acquire);
    if s != 0 {
        return s > 0;
    }
    let path = library_path();
    let mut l = match open(&path) {
        Ok(l) => l,
        Err(why) => {
            vred!("shader library {} refused: {why}; nothing is drawn", path.to_string_lossy());
            STATE.store(-1, Release);
            return false;
        }
    };
    if let Err(why) = fit(&l, &path) {
        vred!("shader library {} refused: {why}; nothing is drawn", path.to_string_lossy());
        unsafe { vka_shlib_close(&mut l) };
        STATE.store(-1, Release);
        return false;
    }
    g.path = path.to_string_lossy().into_owned();
    // SAFETY: the library is kept for the process; nothing frees it.
    table::set_game(Box::leak(Box::new(l)));
    STATE.store(1, Release);
    live_scan_locked(g);
    true
}

/// The library's translator answers against this device, and the line a loaded library logs.
fn fit(l: &Shlib, path: &CStr) -> Result<(), String> {
    let h = l.header();
    let sg = if h.subgroup_size != 0 { u32::from(h.subgroup_size) } else { 32 };
    super::modules::set_plan(l);
    // Storage buffers are bound rounded down to ssbo_align, which the device's alignment must divide.
    let sa = u32::from(h.ssbo_align);
    // SAFETY: the device is up.
    let sb = unsafe { v().sb_align };
    if sa != 0 && u64::from(sa) % sb != 0 {
        return Err(format!("built for storage buffers at {sa}-byte boundaries, the device needs {sb}"));
    }
    let mut inputs = [0 as c_char; 17];
    // SAFETY: 16 bytes of the header and 17 of output.
    unsafe { vka_shlib_str(h.inputs.as_ptr(), inputs.as_mut_ptr()) };
    vlog!(
        "shader library {}: {} shaders, {} modules, {:.1} MB (chain {}, Vulkan chain {}, inputs {}; {}-lane subgroups, storage buffers at {})",
        path.to_string_lossy(),
        h.entry_count,
        h.mod_count,
        l.size() as f64 / 1e6,
        CHAIN.to_string_lossy(),
        VK_CHAIN.to_string_lossy(),
        text(&inputs),
        sg,
        if sa != 0 { sa } else { 1 }
    );
    Ok(())
}

/// The library played as one number: FNV-1a of its header, which every rebuild or shader update changes.
/// 0 = none.
pub fn lib_id() -> u64 {
    if !load() {
        return 0;
    }
    let h = table::game().unwrap().header();
    // SAFETY: the header is 128 plain bytes.
    let bytes = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(h).cast::<u8>(), std::mem::size_of::<crate::gfx::shader_lib::Header>()) };
    let mut h = 1469598103934665603u64;
    for &b in bytes {
        h = (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211);
    }
    if h == 0 {
        1
    } else {
        h
    }
}

/// The library file loaded, "" before or without one.
pub fn lib_path() -> String {
    lock().path.clone()
}

/// What the loaded library's modules do otherwise than this host's ABI; 0 = nothing, or none loaded.
pub fn differs() -> u32 {
    if STATE.load(Acquire) > 0 {
        table::game().map_or(0, |l| l.differs())
    } else {
        0
    }
}

/// A key's library and entry: the game's library first, then the added ones in their order.
pub fn find(key: u64) -> Option<(&'static crate::gfx::shader_lib::Entry, &'static Shlib)> {
    table::find(key)
}

/// How many libraries were added.
pub fn count() -> usize {
    table::count()
}

/// The generation raised at each added library.
pub fn lib_gen() -> u32 {
    LIB_GEN.load(Acquire)
}

/// One library by its path: 1 taken, 0 refused (logged).
pub fn add_path(path: &str) -> bool {
    let mut g = lock();
    if !load_locked(&mut g) {
        vred!("shader library {path} not added: no game library to add to");
        return false;
    }
    match add_locked(&mut g, path) {
        Ok(()) => true,
        Err(why) => {
            vred!("shader library {path} not added: {why}");
            false
        }
    }
}

/// The C's `lib_add_locked`, under `LOCK`: takes a library after the ones before it.
fn add_locked(_g: &mut Libs, path: &str) -> Result<(), String> {
    if table::count() >= MAX_LIBS {
        return Err(format!("already {MAX_LIBS} added libraries: the shaders it holds are drawn from the next start"));
    }
    let p = CString::new(path).map_err(|_| path.to_string())?;
    let mut l = open(&p)?;
    let host = table::game().ok_or("no game library to add to")?;
    // The same translator answers and the same ABI as the game's library, or it is not drawn.
    if l.differs() != host.differs() || l.header().subgroup_size != host.header().subgroup_size || l.header().ssbo_align != host.header().ssbo_align {
        let (a, b, c, d) = (l.header().subgroup_size, host.header().subgroup_size, l.header().ssbo_align, host.header().ssbo_align);
        unsafe { vka_shlib_close(&mut l) };
        return Err(format!("made for other translator answers or another ABI than the game's library (subgroups {a} / {b}, storage buffers {c} / {d})"));
    }
    let l: &'static Shlib = Box::leak(Box::new(l));
    let (count, size) = (l.header().entry_count, l.size());
    table::push(l);
    LIB_GEN.fetch_add(1, Release);
    let dropped = missing_dropped();
    vlog!(
        "shader library {path} added: {count} shaders, {:.1} MB, searched after the {} before it; {dropped} programs with missing shaders resolved again at their next draw",
        size as f64 / 1e6,
        table::count()
    );
    Ok(())
}

/// The C's `live_scan_locked`, under `LOCK`: the `shaders/live/*.lib` not taken yet, oldest name first.
fn live_scan_locked(g: &mut Libs) {
    let dir = live_dir();
    let entries = read_live(&dir);
    let names = live_names(&entries, &g.tried);
    for n in names {
        let p = format!("{dir}/{n}");
        // Remembered before it is opened: a refused file is not tried again this run.
        g.tried.remember(&n);
        if let Err(why) = add_locked(g, &p) {
            vred!("shader library {p} not added: {why}");
        }
    }
}

fn read_live(dir: &str) -> Vec<String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };
    rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).collect()
}

/// The replay, once a frame: about every 120 frames, the folder again when it changed.
pub fn live_poll() {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    static SEC: AtomicU64 = AtomicU64::new(0);
    static NSEC: AtomicU64 = AtomicU64::new(0);
    if CALLS.fetch_add(1, Relaxed) % POLL_EVERY != POLL_EVERY - 1 {
        return;
    }
    let dir = live_dir();
    let m = match std::fs::metadata(&dir) {
        Ok(m) => m.modified().ok(),
        Err(_) => None,
    };
    let (sec, nsec) = match m {
        Some(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => (d.as_secs(), d.subsec_nanos() as u64),
            Err(_) => (0, 0),
        },
        None => return,
    };
    if sec == SEC.load(Relaxed) && nsec == NSEC.load(Relaxed) {
        return;
    }
    SEC.store(sec, Relaxed);
    NSEC.store(nsec, Relaxed);
    let mut g = lock();
    if STATE.load(Acquire) > 0 {
        live_scan_locked(&mut g);
    }
}

