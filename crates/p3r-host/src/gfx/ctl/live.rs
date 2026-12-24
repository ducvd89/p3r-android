//! The live control of a running replay (`vka_ctl.c`): the switches, the capture, the stats and the
//! commands.
//!
//! The host's control reader (a thread polling the file `DM_CTL` points at) hands its Android-only lines
//! to [`dm_gfx_ctl`] and [`dm_gfx_ctl_env`]. An `env` line is queued and applied at the next frame
//! boundary ([`vka_ctl_sub`], under the host's submit lock): the switch goes into a table of at most 64
//! keys and into the environment, and [`vka_env_gen`] goes up, so every call site of `VKA_ENV` reads its
//! switch again. A switch read once is logged as taking effect at the next start.
//!
//! [`vka_ctl_frame`] runs every frame: it records the counters and answers a capture or a `stats` line.
//! The records belong to that thread alone; only the capture's bounds are shared with the control thread.

use super::switches::{self, Queue, Table, MAX};
use crate::cstr;
use crate::gfx::replay::submission;
use crate::gfx::vka::EnvCache;
use crate::vlog;
use crate::vred;
use std::cell::UnsafeCell;
use std::ffi::{CString, c_char, c_int, CStr};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering::*};

unsafe extern "C" {
    // the barriers' counters
    static vka_n_bar: u64;
    static vka_n_sbar: u64;
    // vka_mem.c, vka_tex.c
    fn vka_mem_placed_bytes(peak: *mut u64) -> u64;
    fn vka_tex_mem(n: *mut c_int, gpu_written: *mut u64) -> u64;
    fn vka_tex_alias_stats(b: *mut c_char, n: usize);
    fn vka_tex_cache_stats(b: *mut c_char, n: usize);
    fn vka_imem_stats(b: *mut c_char, n: usize);
    // vka_shader.c
    fn vka_shader_lib_add(path: *const c_char) -> c_int;
    fn vka_shader_imgdecl_count() -> u32;
    fn vka_shader_dyn_count(proven: c_int) -> u32;
    fn vka_shader_imgfloat_counts(made: *mut u32, refused: *mut u32);
    // framegen/present.rs, fps.rs, clock.rs
    fn now_ns() -> u64;
    // ctl/shot.rs
    fn dm_gfx_shot_at(k: i64, path: *const c_char);
}

/// The generation of the switches: every call site's cache reads its switch again when it moves. 1: a
/// cache zeroed at start-up reads on its first call.
#[unsafe(no_mangle)]
pub static vka_env_gen: AtomicU32 = AtomicU32::new(1);

/// The launcher's environment is set: a switch read before it is read again at its next call.
pub fn env_changed() {
    vka_env_gen.fetch_add(1, SeqCst);
}

/// The frames of records, and the capture's bounds: only [`vka_ctl_frame`]'s thread writes the records,
/// but `dm_gfx_ctl` reads the bounds from the control thread.
const NREC: usize = 128;

#[derive(Clone, Copy)]
struct Frec {
    frame: u64,
    t: u64,
    draws: u64,
    skipped: u64,
    disp: u64,
    rp: u64,
    bar: u64,
    ops: u64,
    subs: u64,
    rec_ns: u64,
}

const ZERO: Frec = Frec { frame: 0, t: 0, draws: 0, skipped: 0, disp: 0, rp: 0, bar: 0, ops: 0, subs: 0, rec_ns: 0 };

/// The records of the last [`NREC`] frames.
struct Recs(UnsafeCell<[Frec; NREC]>);
// SAFETY: only [`vka_ctl_frame`]'s thread touches them, so no two threads are inside at once.
unsafe impl Sync for Recs {}
static REC: Recs = Recs(UnsafeCell::new([ZERO; NREC]));

/// The frames left to capture, the capture's bounds and whether a stats line is due.
static CAPTURE: AtomicI64 = AtomicI64::new(0);
static CAP_FROM: AtomicU64 = AtomicU64::new(0);
static CAP_TO: AtomicU64 = AtomicU64::new(0);
static STATS: AtomicI32 = AtomicI32::new(0);

/// A switch is queued, at this frame.
static PENDING: AtomicI32 = AtomicI32::new(0);
static PEND_FRAME: AtomicU64 = AtomicU64::new(0);

/// The switches set live and what is queued for the next frame, under one lock as in the C.
struct State {
    table: Table,
    queue: Queue,
}

static ST: Mutex<State> = Mutex::new(State { table: Table::new(), queue: Queue::new() });

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The caller's C string; empty when the pointer is null.
///
/// # Safety
/// `p` is a NUL-terminated string or null.
unsafe fn cs<'a>(p: *const c_char) -> &'a CStr {
    if p.is_null() {
        return c"";
    }
    // SAFETY: the caller's string is NUL-terminated.
    unsafe { CStr::from_ptr(p) }
}

/// An environment string, copied at once; empty when it is not set or is empty.
fn env(key: &CStr) -> Vec<u8> {
    // SAFETY: getenv returns the environment's own string, which stays until the next setenv; we copy it.
    let p = unsafe { libc::getenv(key.as_ptr()) };
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: as above, and it is NUL-terminated.
    unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
}

/// The switch as the table then the environment have it, copied into `out` as snprintf would: at most
/// `n - 1` bytes and a NUL, nothing when `n` is 0. 1 = set. Under the lock, as in the C.
fn str_get(key: &CStr, out: *mut c_char, n: usize) -> c_int {
    let st = lock();
    let e = env(key);
    let v: &[u8] = match st.table.find(key.to_bytes()) {
        Some(Some(v)) => v,
        // found and cleared: it reads as unset, and the environment is not asked
        Some(None) => &[],
        None => &e,
    };
    let r = c_int::from(!v.is_empty());
    if r != 0 {
        // SAFETY: out is the caller's buffer of n bytes.
        unsafe { cstr::put(std::slice::from_raw_parts_mut(out.cast(), n), v) };
    }
    r
}

/// The switch as a string.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int {
    str_get(unsafe { cs(key) }, out, n)
}

/// Sets a switch as a live control line would: the table, the environment, and a new generation. A null
/// or empty value clears it. Nothing happens when the table is full and the key is new.
///
/// # Safety
/// `key` and `val` are NUL-terminated strings; `val` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_env_put(key: *const c_char, val: *const c_char) {
    let key = unsafe { cs(key) };
    let val = unsafe { cs(val) };
    {
        let mut st = lock();
        if !st.table.set(key.to_bytes(), val.to_bytes()) {
            return;
        }
        if val.is_empty() {
            // SAFETY: key is a NUL-terminated string.
            unsafe { libc::unsetenv(key.as_ptr()) };
        } else {
            // SAFETY: both are NUL-terminated strings.
            unsafe { libc::setenv(key.as_ptr(), val.as_ptr(), 1) };
        }
    }
    vka_env_gen.fetch_add(1, SeqCst);
}

/// One call site's slow path: read the switch, then refresh the cache only to a newer generation, one
/// thread at a time. A thread whose generation is older than the cache's, or that loses the race, returns
/// its value uncached.
fn slow(c: &EnvCache, v: f64, g: u32) -> f64 {
    let cur = c.generation.load(Relaxed);
    if switches::may_store(g, cur)
        && c.generation.compare_exchange(cur, u32::MAX, Acquire, Relaxed).is_ok()
    {
        c.v.store(v.to_bits(), Relaxed);
        c.generation.store(g, Release);
    }
    v
}

/// `VKA_ENV`'s slow path: the switch as a number.
///
/// # Safety
/// `c` is the call site's cache and `key` a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_env_slow(c: *const EnvCache, key: *const c_char, def: f64) -> f64 {
    // before the value: a change applied meanwhile makes the next call read again
    let g = vka_env_gen.load(SeqCst);
    let mut b = [0u8; 256];
    let v = if str_get(unsafe { cs(key) }, b.as_mut_ptr().cast(), b.len()) != 0 {
        // SAFETY: b is a NUL-terminated string.
        unsafe { libc::strtod(b.as_ptr().cast(), null_mut()) }
    } else {
        def
    };
    // SAFETY: c is the call site's cache.
    slow(unsafe { &*c }, v, g)
}

/// As [`vka_env_slow`], for one option of a value of the shape "<first>[,name=<number>...]".
///
/// # Safety
/// `c` is the call site's cache, `key` and `opt` NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_env_opt_slow(c: *const EnvCache, key: *const c_char, opt: *const c_char, def: f64) -> f64 {
    let g = vka_env_gen.load(SeqCst);
    let mut b = [0u8; 1024];
    let mut v = def;
    if str_get(unsafe { cs(key) }, b.as_mut_ptr().cast(), b.len()) != 0 {
        let n = b.iter().position(|&x| x == 0).unwrap_or(b.len());
        if let Some(o) = switches::opt_find(&b[..n], unsafe { cs(opt) }.to_bytes()) {
            if !o.is_empty() && o[0] != b',' {
                // SAFETY: o is inside b, which is NUL-terminated at n; strtod stops at the first one it
                // does not read, and b's own NUL ends it.
                v = unsafe { libc::strtod(o.as_ptr().cast(), null_mut()) };
            }
        }
    }
    // SAFETY: c is the call site's cache.
    slow(unsafe { &*c }, v, g)
}

/// The control thread: queues a switch for the next frame.
///
/// # Safety
/// `key` and `val` are NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_gfx_ctl_env(key: *const c_char, val: *const c_char) {
    let key = unsafe { cs(key) };
    let val = unsafe { cs(val) };
    if key.is_empty() || key.count_bytes() > switches::KEY_MAX || val.count_bytes() > switches::VAL_MAX {
        vlog!("ctl: env {}: key or value too long", key.to_string_lossy());
        return;
    }
    {
        let mut st = lock();
        st.queue.push(key.to_bytes(), val.to_bytes());
    }
    PEND_FRAME.store(submission::shared().frame(), SeqCst);
    PENDING.store(1, SeqCst);
    vlog!("ctl: env {}={} queued for the next frame (frame {} now)", key.to_string_lossy(), val.to_string_lossy(), submission::shared().frame());
}

/// The frame generation's own switches, read again when one of them changed.
fn lsfg_int(k: &CStr, def: c_int) -> c_int {
    let mut b = [0u8; 64];
    if str_get(k, b.as_mut_ptr().cast(), b.len()) != 0 {
        // SAFETY: b is a NUL-terminated string.
        unsafe { libc::atoi(b.as_ptr().cast()) }
    } else {
        def
    }
}

/// Applies what is queued: the table, the environment and a log line per switch under the lock; then the
/// generation; then, without the lock, the frame generation's settings.
fn apply() {
    let mut lsfg = false;
    {
        let mut st = lock();
        for (key, val) in st.queue.take() {
            if !st.table.set(&key, &val) {
                vred!("ctl: more than {} live switches: {} dropped", MAX, String::from_utf8_lossy(&key));
                continue;
            }
            // the queue holds bytes, not C strings: setenv and unsetenv read to a NUL
            let kb = CString::new(key.as_slice()).unwrap_or_default();
            let vb = CString::new(val.as_slice()).unwrap_or_default();
            if val.is_empty() {
                // SAFETY: kb is a NUL-terminated string.
                unsafe { libc::unsetenv(kb.as_ptr()) };
            } else {
                // SAFETY: both are NUL-terminated strings.
                unsafe { libc::setenv(kb.as_ptr(), vb.as_ptr(), 1) };
            }
            lsfg |= switches::is_framegen(&key);
            // the present reads DM_VK_PRETRANSFORM through VKA_ENV and makes a new swapchain when it
            // changed (vka_present.c), so it needs no line of its own here
            vlog!(
                "ctl: env {}={} applied at frame {} ({})",
                String::from_utf8_lossy(&key),
                String::from_utf8_lossy(&val),
                submission::shared().frame(),
                switches::kind(&key).text()
            );
        }
    }
    vka_env_gen.fetch_add(1, SeqCst);
    if lsfg {
        let on = lsfg_int(c"DM_LSFG", 0) != 0;
        let (multiplier, target, flow) = (lsfg_int(c"DM_LSFG_MULT", 2), lsfg_int(c"DM_LSFG_TARGET", 0), lsfg_int(c"DM_LSFG_FLOW", 75));
        crate::gfx::framegen::set(on, multiplier, target, flow);
    }
}

/// The submit lock is held and no submission is being recorded: the first submission after the frame the
/// switch was queued at applies it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_ctl_sub() {
    if PENDING.load(Relaxed) == 0 || submission::shared().frame() == PEND_FRAME.load(SeqCst) {
        return;
    }
    PENDING.store(0, SeqCst);
    apply();
}

/// The counters at the start of frame `f`.
fn snap(r: &mut Frec, f: u64) {
    r.frame = f;
    r.t = unsafe { now_ns() };
    (r.draws, r.skipped, r.disp, _) = crate::gfx::draw::stats::draw_stats();
    r.rp = crate::gfx::draw::unplaced::COUNTS.render_passes();
    // SAFETY: the counters are plain atomics.
    r.bar = unsafe { vka_n_bar + vka_n_sbar };
    let sh = submission::shared();
    r.ops = crate::gfx::replay::live::stat_counts().0;
    r.subs = sh.clocks.subs.load(Relaxed);
    r.rec_ns = sh.clocks.rec.load(Relaxed);
}

/// Frame `f`'s capture line, once its GPU time is in.
fn cap_line(f: u64) {
    // SAFETY: the record thread owns the array.
    let (a, b) = unsafe {
        let r = &*REC.0.get();
        (&r[(f as usize) % NREC], &r[(f.wrapping_add(1) as usize) % NREC])
    };
    if a.frame != f || b.frame != f.wrapping_add(1) {
        return;
    }
    // the counters wrap in the C too
    vlog!(
        "ctl: capture frame {}: {:.2} ms, {} draws ({} skipped), {} dispatches, {} render passes, {} full barriers, {} clears / copies, {} submissions; recording {:.2} ms, GPU {:.2} ms",
        f,
        b.t.wrapping_sub(a.t) as f64 / 1e6,
        b.draws.wrapping_sub(a.draws),
        b.skipped.wrapping_sub(a.skipped),
        b.disp.wrapping_sub(a.disp),
        b.rp.wrapping_sub(a.rp),
        b.bar.wrapping_sub(a.bar),
        b.ops.wrapping_sub(a.ops),
        b.subs.wrapping_sub(a.subs),
        b.rec_ns.wrapping_sub(a.rec_ns) as f64 / 1e6,
        submission::shared().times.gpu_ms(f)
    );
}

/// A C buffer of `n` bytes. The C's locals of this kind are not zeroed; these are, so a helper that
/// writes less than `n` still leaves a string that ends.
struct Buf {
    b: Vec<u8>,
}

impl Buf {
    fn new(n: usize) -> Buf {
        Buf { b: vec![0u8; n] }
    }

    /// snprintf's "%s" at the end: at most `n - 1 - sn` bytes and a NUL. Returns what was written.
    fn push(&mut self, s: &[u8]) -> usize {
        let n = self.b.len();
        let sn = self.len();
        if sn >= n {
            return 0;
        }
        let w = s.len().min(n - 1 - sn);
        self.b[sn..sn + w].copy_from_slice(&s[..w]);
        self.b[sn + w] = 0;
        w
    }

    /// What is there, up to its NUL.
    fn len(&self) -> usize {
        self.b.iter().position(|&x| x == 0).unwrap_or(self.b.len())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.b[..self.len()]).into_owned()
    }
}

/// The stats lines: the last frames' averages and the images, now.
fn stats_line(f: u64) {
    // SAFETY: the record thread owns the array.
    let rec = unsafe { &*REC.0.get() };
    let mut n = 60usize;
    // the C counts frames back from f, which may be less than n: the subtraction wraps there too
    while n > 1 && rec[f.wrapping_sub(n as u64) as usize % NREC].frame != f.wrapping_sub(n as u64) {
        n -= 1;
    }
    let a = &rec[f.wrapping_sub(n as u64) as usize % NREC];
    let b = &rec[f as usize % NREC];
    let k = n as f64;
    let mut gpu = 0.0f64;
    let mut ng = 0i32;
    for i in f.wrapping_sub(n as u64)..f {
        let g = submission::shared().times.gpu_ms(i);
        if g >= 0.0 {
            gpu += g;
            ng += 1;
        }
    }
    let mut fps = [0f32; 5];
    crate::gfx::fps::read(&mut fps);
    let mut peak = 0u64;
    // SAFETY: an out parameter.
    let placed = unsafe { vka_mem_placed_bytes(&mut peak) };
    let mut img_gw = 0u64;
    let mut img_n = 0i32;
    // SAFETY: two out parameters.
    let img = unsafe { vka_tex_mem(&mut img_n, &mut img_gw) };
    let mut sw = Buf::new(600);
    {
        let st = lock();
        for (key, val) in st.table.iter() {
            if sw.len() >= sw.b.len() {
                break;
            }
            let mut s = b" ".to_vec();
            s.extend_from_slice(key);
            s.push(b'=');
            s.extend_from_slice(val.unwrap_or(b"(unset)"));
            sw.push(&s);
        }
    }
    vlog!(
        "ctl: stats at frame {}, last {} frames: {:.1} fps ({:.1} presented), {:.2} ms a frame; per frame {:.0} draws ({:.0} skipped), {:.0} dispatches, {:.0} render passes, {:.0} full barriers, \
         {:.0} clears / copies, {:.1} submissions, recording {:.2} ms, GPU {:.2} ms ({} frames); placed memory {:.0} MB (peak {:.0}); images {:.0} MB ({}; GPU-written {:.0} MB, from storage {:.0} MB); switches set live:{}",
        f,
        n,
        fps[0],
        fps[1],
        (b.t.wrapping_sub(a.t)) as f64 / 1e6 / k,
        b.draws.wrapping_sub(a.draws) as f64 / k,
        b.skipped.wrapping_sub(a.skipped) as f64 / k,
        b.disp.wrapping_sub(a.disp) as f64 / k,
        b.rp.wrapping_sub(a.rp) as f64 / k,
        b.bar.wrapping_sub(a.bar) as f64 / k,
        b.ops.wrapping_sub(a.ops) as f64 / k,
        b.subs.wrapping_sub(a.subs) as f64 / k,
        b.rec_ns.wrapping_sub(a.rec_ns) as f64 / 1e6 / k,
        if ng > 0 { gpu / ng as f64 } else { -1.0 },
        ng,
        placed as f64 / 1e6,
        peak as f64 / 1e6,
        img as f64 / 1e6,
        img_n,
        img_gw as f64 / 1e6,
        img.wrapping_sub(img_gw) as f64 / 1e6,
        if sw.len() > 0 { sw.text() } else { " none".to_string() }
    );
    let mut ab = Buf::new(400);
    // SAFETY: ab holds 400 bytes.
    unsafe { vka_tex_alias_stats(ab.b.as_mut_ptr().cast(), ab.b.len()) };
    vlog!("ctl: {}", ab.text());
    let mut cb = Buf::new(700);
    // SAFETY: cb holds 700 bytes.
    unsafe { vka_tex_cache_stats(cb.b.as_mut_ptr().cast(), cb.b.len()) };
    vlog!("ctl: {}", cb.text());
    vlog!("ctl: shader images in their declared format: {} shaders, {} bindings in their own format instead", unsafe { vka_shader_imgdecl_count() }, crate::gfx::draw::writes::imgdecl_fallbacks());
    vlog!("ctl: dynamic texture handles: {} shaders proven to read them from c2's tables (loaded), {} not proven (refused)", unsafe { vka_shader_dyn_count(1) }, unsafe { vka_shader_dyn_count(0) });
    let mut fm = 0u32;
    let mut fr = 0u32;
    // SAFETY: two out parameters.
    unsafe { vka_shader_imgfloat_counts(&mut fm, &mut fr) };
    vlog!("ctl: integer storage images read as float images: {} compute modules made, {} refused (DM_VK_IMG_FLOAT)", fm, fr);
    let mut im = Buf::new(600);
    // SAFETY: im holds 600 bytes.
    unsafe { vka_imem_stats(im.b.as_mut_ptr().cast(), im.b.len()) };
    vlog!("ctl: {}", im.text());
}

/// Frame `f` begins: record the counters, then answer a capture or a stats line.
///
/// # Safety
/// `f` is the frame number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_ctl_frame(f: u64) {
    // SAFETY: the record thread owns the array.
    let rec = unsafe { &mut *REC.0.get() };
    snap(&mut rec[(f as usize) % NREC], f);
    let c = CAPTURE.load(Relaxed);
    if c > 0 {
        if CAP_FROM.load(SeqCst) == 0 {
            let from = f;
            let to = f.wrapping_add(c as u64);
            CAP_FROM.store(from, SeqCst);
            CAP_TO.store(to, SeqCst);
            vlog!("ctl: capture of frames {}-{} begins", from, to.wrapping_sub(1));
        }
        CAPTURE.store(0, SeqCst);
    }
    let from = CAP_FROM.load(SeqCst);
    if from != 0 && f >= 9 && f.wrapping_sub(9) >= from {
        // GPU time is in 8 frames late
        cap_line(f.wrapping_sub(9));
        if f.wrapping_sub(9).wrapping_add(1) >= CAP_TO.load(SeqCst) {
            vlog!("ctl: capture done");
            CAP_FROM.store(0, SeqCst);
            CAP_TO.store(0, SeqCst);
        }
    }
    if STATS.swap(0, Relaxed) != 0 {
        stats_line(f);
    }
}

/// The control thread: one line of the control file. 1 = a replay command, taken.
///
/// # Safety
/// `line` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_gfx_ctl(line: *const c_char) -> c_int {
    let l = unsafe { cs(line) };
    let lb = l.to_bytes();
    if lb.starts_with(b"capture") && matches!(lb.get(7), None | Some(b' ')) {
        let n = if lb.len() > 7 {
            // SAFETY: the tail is inside the line, which is NUL-terminated.
            (unsafe { libc::strtol(tail(l, 8).as_ptr(), null_mut(), 10) }) as i64
        } else {
            60
        };
        let n = if n <= 0 { 60 } else { n.min((NREC - 16) as i64) };
        if CAP_FROM.load(SeqCst) != 0 {
            // the other thread may have cleared the bounds meanwhile: the C reads them as it is
            vlog!("ctl: capture: one is running (frames {}-{})", CAP_FROM.load(SeqCst), CAP_TO.load(SeqCst).wrapping_sub(1));
            return 1;
        }
        CAPTURE.store(n, SeqCst);
        vlog!("ctl: capture of the next {} frames queued", n);
        return 1;
    }
    if lb.starts_with(b"screenshot") && matches!(lb.get(10), None | Some(b' ')) {
        let p = skip_spaces(tail(l, 11));
        // SAFETY: p is inside the line, which is NUL-terminated.
        unsafe { dm_gfx_shot_at(1, p.as_ptr()) };
        vlog!("ctl: screenshot of the next frame queued{}{}", if p.is_empty() { "" } else { " → " }, p.to_string_lossy());
        return 1;
    }
    if lb == b"stats" {
        STATS.store(1, SeqCst);
        return 1;
    }
    if lb.starts_with(b"shlib ") {
        let p = skip_spaces(tail(l, 6));
        // SAFETY: p is inside the line, which is NUL-terminated.
        let added = unsafe { vka_shader_lib_add(p.as_ptr()) } != 0;
        vlog!("ctl: shlib {}: {}", p.to_string_lossy(), if added { "added" } else { "not added" });
        return 1;
    }
    0
}

/// The rest of a line from a byte, as a C string: the tail with its NUL, or the empty string when the
/// line ends before it.
fn tail(l: &CStr, at: usize) -> &CStr {
    let b = l.to_bytes_with_nul();
    let i = at.min(b.len() - 1);
    CStr::from_bytes_with_nul(&b[i..]).unwrap_or_else(|_| c"")
}

/// A C string after its spaces.
fn skip_spaces(s: &CStr) -> &CStr {
    let b = s.to_bytes_with_nul();
    let mut i = 0;
    while i < b.len() - 1 && b[i] == b' ' {
        i += 1;
    }
    CStr::from_bytes_with_nul(&b[i..]).unwrap_or_else(|_| c"")
}