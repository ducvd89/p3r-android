//! The frame rate cap: written into Unreal's own console variables, and paced by the host at the rates the
//! present interval cannot hold. Also the live control lines that read and write guest memory.

use crate::pacing::{self, Kind};
use crate::sys::{self, mem_read};
use crate::{env, profile};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::Write as _;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

unsafe extern "C" {
    // loader.c: set once every module is mapped and relocated
    static dm_mods_ready: AtomicI32;
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
    // plat_android.c
    fn plat_abs_time() -> u64;
    fn plat_wait_until(abs: u64);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- the limits of this main ----

struct Limit {
    name: &'static str,
    /// main's offset of the console variable's pointer to its value: the game thread's copy, then the
    /// render thread's.
    at: u64,
    kind: Kind,
}

#[derive(Default)]
struct Limits {
    base: u64,
    all: Vec<Limit>,
    /// An Unreal main without the frame limit variable.
    missing: bool,
}

impl Limits {
    fn kinds(&self) -> Vec<Kind> {
        self.all.iter().map(|l| l.kind).collect()
    }
}

/// Found once, when the modules are in place; before that, nothing.
fn limits() -> Option<&'static Limits> {
    static FOUND: OnceLock<Limits> = OnceLock::new();
    // SAFETY: an int the loader stores with release.
    if unsafe { dm_mods_ready.load(std::sync::atomic::Ordering::Acquire) } == 0 {
        return None;
    }
    Some(FOUND.get_or_init(|| {
        let mut l = Limits::default();
        let Some(m) = sys::module("main") else { return l };
        l.base = m.base_addr();
        let cvars = &m.ue_cvar[..(m.n_ue_cvar.max(0) as usize).min(m.ue_cvar.len())];
        for v in cvars {
            let (name, kind) = match sys::c_chars(&v.name) {
                profile::UE_FPS_CVAR => (profile::UE_FPS_CVAR, Kind::MaxFps),
                "rhi.SyncInterval" => ("rhi.SyncInterval", Kind::SyncInterval),
                _ => continue,
            };
            l.all.push(Limit { name, at: v.off + 0x10, kind });
        }
        l.missing = !cvars.is_empty() && !l.all.iter().any(|x| x.kind == Kind::MaxFps);
        l
    }))
}

// ---- the cap ----

/// -1 until first read.
static CAP: AtomicI32 = AtomicI32::new(-1);
/// Counts the caps set while the game runs.
static CAP_GEN: AtomicI32 = AtomicI32::new(0);
static CAP_SOURCE: Mutex<String> = Mutex::new(String::new());

fn source() -> String {
    lock(&CAP_SOURCE).clone()
}

/// The frame rate cap: `DM_FPS_TARGET` at start (the launcher's choice), then what is set while the game
/// runs. 0 is the game's own.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_target() -> c_int {
    let cap = CAP.load(SeqCst);
    if cap >= 0 {
        return cap;
    }
    let set = env::get("DM_FPS_TARGET");
    let mut cap = set.as_deref().map_or(0, env::atoi);
    if !pacing::valid(cap) {
        crate::log!("[RED] DM_FPS_TARGET={}: must be 0, 15, 20, 30, 40, 45 or 60; leaving the game's frame limit", set.as_deref().unwrap_or(""));
        cap = 0;
    }
    if CAP.compare_exchange(-1, cap, SeqCst, SeqCst).is_ok() {
        *lock(&CAP_SOURCE) = if set.is_some() { "DM_FPS_TARGET" } else { "the default" }.into();
    }
    CAP.load(SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_target_gen() -> c_int {
    CAP_GEN.load(SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_target_set(cap: c_int, from: *const c_char) {
    // SAFETY: a NUL-terminated name from the caller.
    let from = unsafe { CStr::from_ptr(from) }.to_string_lossy();
    if !pacing::valid(cap) {
        crate::log!("[RED] frame rate cap {cap} ({from}): must be 0, 15, 20, 30, 40, 45 or 60; unchanged");
        return;
    }
    dm_fps_target();
    *lock(&CAP_SOURCE) = from.to_string();
    CAP.store(cap, SeqCst);
    CAP_GEN.fetch_add(1, SeqCst);
    crate::log!("frame rate cap {cap}{} ({from})", if cap != 0 { " fps" } else { " (the game's own)" });
}

/// Which caps the game's limits hold (bit 0: 15, 1: 20, 2: 30, 3: 40, 4: 45, 5: 60).
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_rates() -> c_int {
    limits().map_or(0, |l| pacing::rates_mask(&l.kinds()))
}

/// Whether the host writes the cap into the game's own limit. Without that the graphics layer keeps the
/// game's present interval: a cap the game does not step by runs it fast or slow.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_engine() -> c_int {
    c_int::from(limits().is_some_and(|l| !l.all.is_empty()))
}

/// The frame rate the graphics layer paces the GPU for; 0: uncapped or the game's own.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_cap_get() -> c_int {
    let limit = nxhost_fps_limit_get();
    let cap = dm_fps_target();
    if cap > 0 && dm_fps_lock_engine() != 0 && (limit == 0 || cap < limit) { cap } else { limit }
}

// ---- the host's frame limiter ----
// It waits on the game's thread before the present. It is a cap below the game's own rate: right only for a
// game that steps by the time between frames, as Unreal does.

/// -1 until first read.
static LIMIT: AtomicI32 = AtomicI32::new(-1);
static LIMIT_GEN: AtomicU32 = AtomicU32::new(0);

/// The limit set in the launcher's panel, else `DM_FPS_LIMIT`; 0: none.
pub fn nxhost_fps_limit_get() -> c_int {
    let mut limit = LIMIT.load(SeqCst);
    if limit < 0 {
        let set = env::int("DM_FPS_LIMIT", 0).max(0);
        if LIMIT.compare_exchange(-1, set, SeqCst, SeqCst).is_ok() && set != 0 {
            crate::log!("main: frame limit {set} fps (DM_FPS_LIMIT)");
        }
        limit = LIMIT.load(SeqCst);
    }
    limit
}

pub fn nxhost_fps_limit_set(fps: c_int) {
    LIMIT.store(fps.max(0), SeqCst);
    LIMIT_GEN.fetch_add(1, SeqCst);
    crate::log!("main: frame limit {fps} fps{} (the launcher's in-game panel)", if fps > 0 { "" } else { " (none)" });
}

fn wait() {
    let mut limit = nxhost_fps_limit_get();
    // a 40 or 45 cap: t.MaxFPS alone does not hold this game's rate with the interval at 1
    let cap = dm_fps_target();
    let kinds = limits().map(Limits::kinds).unwrap_or_default();
    if pacing::free_interval(cap, Kind::SyncInterval, &kinds) && kinds.contains(&Kind::SyncInterval) && (limit == 0 || cap < limit) {
        limit = cap;
    }
    // (the next deadline, the limit generation it was made for)
    static SCHEDULE: Mutex<(u64, u32)> = Mutex::new((0, 0));
    let wake = {
        let mut s = lock(&SCHEDULE);
        // a new limit from the panel starts a new schedule
        let generation = LIMIT_GEN.load(SeqCst);
        if s.1 != generation {
            *s = (0, generation);
        }
        if limit <= 0 {
            s.0 = 0;
            return;
        }
        // SAFETY: reads a clock and the presenter's atomics.
        let (now, period) = unsafe { (plat_abs_time(), crate::gfx::present::live::vka_panel_tick(1_000_000_000 / limit as u64)) };
        pacing::pace(&mut s.0, now, period)
    };
    if wake != 0 {
        // SAFETY: sleeps.
        unsafe { plat_wait_until(wake) };
    }
}

// ---- writing the limits ----

fn read_u32(at: u64) -> Option<u32> {
    let mut b = [0u8; 4];
    (at >= 0x1000 && mem_read(at, &mut b)).then(|| u32::from_le_bytes(b))
}

fn read_u64(at: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    (at >= 0x1000 && mem_read(at, &mut b)).then(|| u64::from_le_bytes(b))
}

/// Writes a word the game reads while it runs.
fn store_u32(at: u64, v: u32) {
    // SAFETY: an aligned word of guest memory that was just read; the graphics layer is told first.
    unsafe {
        dm_guest_write_prepare(at as *mut c_void, 4);
        AtomicU32::from_ptr(at as *mut u32).store(v, Relaxed);
    }
}

#[derive(Default)]
struct Writer {
    cap: i32,
    /// The cap generation seen, plus 1.
    generation: i32,
    lines: [u32; 2],
    /// What the game had before the host first wrote it: put back when the cap goes to 0.
    original: [[Option<u32>; 2]; 2],
}

fn shown(kind: Kind, v: u32) -> String {
    match kind {
        Kind::MaxFps => format!("{} fps", f32::from_bits(v)),
        Kind::SyncInterval => format!("{v} vsyncs"),
    }
}

const THREADS: [&str; 2] = ["game thread", "render thread"];

impl Writer {
    /// A cap at start or set while the game runs.
    fn take_cap(&mut self, l: &Limits, generation: i32) {
        let first = self.generation == 0;
        self.generation = generation + 1;
        let cap = dm_fps_target();
        let from = source();
        if first && cap != 0 && l.missing {
            crate::log!("[RED] main: Unreal {} not found by the rewriter: the game's own frame limit stays", profile::UE_FPS_CVAR);
        }
        for (i, limit) in l.all.iter().enumerate().take(2) {
            if cap == 0 {
                if first {
                    crate::log!("main: Unreal {} left as the game sets it ({from})", limit.name);
                    continue;
                }
                let Some(value) = read_u64(l.base + limit.at).filter(|&v| v != 0) else { continue };
                for (c, original) in self.original[i].iter().enumerate() {
                    if let Some(v) = *original {
                        store_u32(value + 4 * c as u64, v);
                        crate::log!("main: Unreal {} back to the game's {} ({from})", limit.name, shown(limit.kind, v));
                    }
                }
            } else if !pacing::holds(limit.kind, cap) {
                if pacing::free_interval(cap, limit.kind, &l.kinds()) {
                    crate::log!("main: Unreal {} held at 1 vsync: the frame limit paces {cap} fps ({from})", limit.name);
                } else {
                    crate::log!("main: Unreal {} cannot hold {cap} fps (whole vsyncs only): left as the game sets it ({from})", limit.name);
                }
            }
        }
        self.cap = cap;
        if !first {
            self.lines = [0; 2];
        }
        // a cap at start that no limit holds becomes the game's own, so that the launcher shows what runs
        if first && cap != 0 && !l.all.is_empty() && !l.all.iter().any(|x| pacing::holds(x.kind, cap)) {
            crate::log!("main: frame rate cap {cap} fps ({from}) is not one this game can hold: the game's own frame rate instead");
            dm_fps_target_set(0, c"a start cap this game cannot hold".as_ptr());
        }
    }

    fn apply(&mut self, l: &Limits) {
        let kinds = l.kinds();
        for (i, limit) in l.all.iter().enumerate().take(2) {
            let cap = self.cap;
            if cap == 0 || (!pacing::holds(limit.kind, cap) && !pacing::free_interval(cap, limit.kind, &kinds)) {
                continue;
            }
            // not created yet
            let Some(value) = read_u64(l.base + limit.at).filter(|&v| v != 0) else { continue };
            for c in 0..2 {
                let at = value + 4 * c as u64;
                let Some(current) = read_u32(at) else { break };
                // the game sets these again after boot, so they are written whenever they differ
                let Some(want) = pacing::wanted(limit.kind, cap, current) else { continue };
                self.original[i][c].get_or_insert(current);
                store_u32(at, want);
                if self.lines[i] < 8 {
                    self.lines[i] += 1;
                    crate::log!(
                        "main: Unreal {} ({}) {} → {} ({})",
                        limit.name, THREADS[c], shown(limit.kind, current), shown(limit.kind, want), source()
                    );
                }
            }
        }
    }
}

/// Every present: holds the frame limiter's schedule and writes the cap.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_tick() {
    wait();
    static WRITER: OnceLock<Mutex<Writer>> = OnceLock::new();
    let Some(l) = limits() else { return };
    if l.all.is_empty() && !l.missing {
        return;
    }
    let mut w = lock(WRITER.get_or_init(Mutex::default));
    let generation = dm_fps_target_gen();
    if w.generation != generation + 1 {
        w.take_cap(l, generation);
    }
    w.apply(l);
}

// ---- the live control lines (hle_hid.c) ----

/// Both copies of the console variable whose object is at main + `off`.
fn ctl_cvar(what: &str, off: u64, v: u32) {
    let Some(m) = sys::module("main") else { return };
    match read_u64(m.base_addr() + off + 0x10).filter(|&p| p != 0) {
        Some(value) if read_u32(value).is_some() => {
            for c in 0..2 {
                store_u32(value + 4 * c, v);
            }
            crate::log!("DM_CTL: {what} main+{off:#x} set (both copies at {value:#x})");
        }
        _ => crate::log!("DM_CTL: {what} main+{off:#x}: no value pointer yet"),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_cvar_f32(off: u64, v: f32) {
    ctl_cvar("cvarf", off, v.to_bits());
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_cvar_i32(off: u64, v: i32) {
    ctl_cvar("cvari", off, v as u32);
}

/// "peek <guest address> <count>": floats and their bits, to the log.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_peek(a: u64, n: c_int) {
    for i in (0..n.clamp(0, 64) as u64).step_by(4) {
        let at = a + 4 * i;
        let k = (n as u64 - i).min(4) as usize;
        let mut b = [0u8; 16];
        if !mem_read(at, &mut b[..4 * k]) {
            crate::log!("DM_CTL: peek {at:#x}: not readable");
            return;
        }
        let w: [u32; 4] = std::array::from_fn(|j| u32::from_le_bytes([b[4 * j], b[4 * j + 1], b[4 * j + 2], b[4 * j + 3]]));
        let f = w.map(f32::from_bits);
        crate::log!(
            "DM_CTL: peek {at:#x}: {} {} {} {} ({:08x} {:08x} {:08x} {:08x})",
            f[0], f[1], f[2], f[3], w[0], w[1], w[2], w[3]
        );
    }
}

/// "memdump <guest address> <bytes> <path>": guest memory to a file, up to the first unreadable chunk.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_memdump(a: u64, n: u64, path: *const c_char) {
    // SAFETY: a NUL-terminated path from the control line.
    let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
    let Ok(mut f) = std::fs::File::create(&*path) else {
        crate::log!("[RED] DM_CTL: memdump: cannot open {path}");
        return;
    };
    let mut buf = vec![0u8; 1 << 16];
    let mut at = 0;
    while at < n {
        let k = (n - at).min(buf.len() as u64) as usize;
        if !mem_read(a + at, &mut buf[..k]) || f.write_all(&buf[..k]).is_err() {
            break;
        }
        at += k as u64;
    }
    crate::log!("DM_CTL: memdump {a:#x}: {at} of {n} bytes → {path}");
}
