//! The GPU clock floor's live side (`vka_dev.c`): the queue's clock, held by the queue's hint or by the
//! kernel's power constraint on the contexts the driver made for it, and moved by what the frames cost.

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::auto::{Auto, KG_IDS, Owned, Spans, level, new_contexts};
use super::sys;
use crate::clock::now_ns;
use crate::gfx::vk::*;
use crate::gfx::vka::v;
use crate::{cstr, vlog, vred};

unsafe extern "C" {
    fn vka_qhold_add(k: c_int, ns: u64); // vka_dev.c: the queue lock's time, by kind
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Each frame's span, added by the completion thread and read by the replay's and the pace line's.
static SPANS: Spans = Spans::new();

/// The rule that moves the floor.
static AUTO: Mutex<Auto> = Mutex::new(Auto::new());

/// The shortest present period the game asked for (vka_perf.c); 0: none yet.
#[unsafe(no_mangle)]
pub static vka_period_min_ns: AtomicI64 = AtomicI64::new(0);

/// The floor last given to the queue (-1: none yet), and that call's result (0: taken). The pace line
/// reads both.
static FLOOR_CUR: AtomicI32 = AtomicI32::new(-1);
static FLOOR_RES: AtomicI32 = AtomicI32::new(0);

/// What [`vka_kgsl_before`] saw: the descriptors and the contexts each owned before the device was made.
/// None: the scan was not tried, because the queue hint's extension is there.
static BEFORE: Mutex<Option<Vec<Owned>>> = Mutex::new(None);

/// The queue's contexts and the kernel's level form, fixed once [`vka_kgsl_after`] ran. Before that, as
/// with no context at all.
static QUEUE: OnceLock<Queue> = OnceLock::new();

struct Queue {
    contexts: Vec<(c_int, u32)>,
    /// The kernel takes only "highest", not a level in % (host DCVS).
    host: bool,
}

fn queue() -> Option<&'static Queue> {
    QUEUE.get()
}

fn contexts() -> &'static [(c_int, u32)] {
    queue().map_or(&[], |q| &q.contexts[..])
}

fn host_bin() -> bool {
    queue().is_some_and(|q| q.host)
}

/// `VkQueuePerfHintQCOM`, not in the NDK's headers: kind 2 the highest clock, 3 a scaled floor with
/// `scale` its %, 0 the driver's default governor.
#[repr(C)]
struct PerfHint {
    s_type: VkStructureType,
    p_next: *mut c_void,
    kind: u32,
    scale: u32,
}

type PerfHintFn = unsafe extern "C" fn(VkQueue, *const PerfHint) -> VkResult;

/// The period the floor aims at: the shortest the game asked for, at most one 60 Hz vsync, and never
/// below the frame cap's.
#[unsafe(no_mangle)]
pub extern "C" fn vka_floor_period_ns() -> i64 {
    let m = vka_period_min_ns.load(Relaxed);
    let v = 16_666_667;
    vka_cap_period_clamp(if m >= 4_000_000 && m < v { m } else { v })
}

/// A period no shorter than the active frame cap's: the GPU floor's period here and the ADPF target
/// (vka_perf.c), one rule.
#[unsafe(no_mangle)]
pub extern "C" fn vka_cap_period_clamp(ns: i64) -> i64 {
    let cap = crate::frame_cap::dm_fps_cap_get();
    if cap > 0 {
        let cap_ns = 1_000_000_000 / i64::from(cap);
        if cap_ns > ns {
            return cap_ns;
        }
    }
    ns
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_floor_span(frame: u64, ns: u64) {
    SPANS.add(frame, ns);
}

/// 0: the frame is not in the ring.
#[unsafe(no_mangle)]
pub extern "C" fn vka_floor_span_of(frame: u64) -> u64 {
    SPANS.of(frame)
}

/// The replay statistics: frames at each floor step since the last call.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_floor_stats(b: *mut c_char, n: usize) {
    match lock(&AUTO).stats() {
        None => {
            if n != 0 {
                // SAFETY: n bytes at b.
                unsafe { *b = 0 };
            }
        }
        Some(s) => {
            // SAFETY: n bytes at b.
            let out = unsafe { std::slice::from_raw_parts_mut(b.cast::<u8>(), n) };
            cstr::put(out, s.as_bytes());
        }
    }
}

/// This process's descriptors on /dev/kgsl-3d* and the context ids each owns: the ids 1 to 1023 asked
/// in order with the ownership test (kind 0), which changes nothing on a context without a constraint.
fn scan() -> Vec<Owned> {
    sys::descriptors()
        .into_iter()
        .map(|fd| Owned { fd, ids: (1..KG_IDS).filter(|&id| sys::set(fd, id, 0, 0) == 0).collect() })
        .collect()
}

/// Before the device is made: what the descriptors own now, to compare with after. With the queue
/// hint's extension the driver's contexts are left alone, and nothing is left for [`vka_kgsl_after`].
#[unsafe(no_mangle)]
pub extern "C" fn vka_kgsl_before(has_ext: c_int) {
    if has_ext != 0 {
        return;
    }
    *lock(&BEFORE) = Some(scan());
}

/// After the device is made: the contexts the driver made for the queue are the ids its descriptors
/// own now and did not own before.
#[unsafe(no_mangle)]
pub extern "C" fn vka_kgsl_after(has_hint: c_int) {
    if has_hint != 0 {
        return; // the queue hint does it
    }
    let Some(before) = lock(&BEFORE).clone() else {
        vlog!("GPU clock floor through KGSL: off (the queue hint's extension without its feature)");
        return;
    };
    let now = scan();
    let found = new_contexts(&before, &now);
    // The level form the kernel takes: 2-100 % with GMU DCVS, else -EINVAL and only 1 (highest).
    let mut host = false;
    if let Some(&(fd, id)) = found.first() {
        host = sys::set(fd, id, 1, 50) == -libc::EINVAL;
        sys::set(fd, id, 0, 0);
    }
    let _ = QUEUE.set(Queue { contexts: found, host });
    let nfd = now.len();
    let cs = contexts();
    if cs.is_empty() {
        vlog!(
            "GPU clock floor through KGSL: {}",
            if nfd != 0 {
                "no kernel context of the device's own (the ADPF floor)"
            } else {
                "no /dev/kgsl-3d0 descriptor (not an Adreno with KGSL; the ADPF floor)"
            }
        );
        return;
    }
    // The C's 96-byte buffer: the list is cut to 95 characters.
    let ids: Vec<String> = cs.iter().map(|&(_, id)| id.to_string()).collect();
    let list: String = ids.join(",").chars().take(95).collect();
    vlog!(
        "GPU clock floor through KGSL: the queue's kernel context{} {} ({} descriptor{} on /dev/kgsl-3d0; {})",
        if cs.len() > 1 { "s" } else { "" },
        list,
        nfd,
        if nfd == 1 { "" } else { "s" },
        if host { "host DCVS: highest clock only" } else { "GMU DCVS: floor in % of the highest clock" }
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_floor_kgsl() -> c_int {
    // SAFETY: the device is up.
    c_int::from(unsafe { v() }.perf_hint.is_null() && !contexts().is_empty())
}

/// Neither the queue's hint nor the kernel's constraint: the ADPF session (vka_perf.c) reports each
/// frame's span and GPU time against the shortest period instead. It has no level.
#[unsafe(no_mangle)]
pub extern "C" fn vka_floor_adpf() -> c_int {
    // SAFETY: the device is up.
    c_int::from(unsafe { v() }.perf_hint.is_null() && contexts().is_empty())
}

/// The floor's way, the % last given (-1: none yet) and that call's result (0: taken).
///
/// # Safety
/// `pct` and `res`, when not null, take one int each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_floor_state(pct: *mut c_int, res: *mut c_int) -> *const c_char {
    if !pct.is_null() {
        // SAFETY: the caller's int.
        unsafe { *pct = FLOOR_CUR.load(SeqCst) };
    }
    if !res.is_null() {
        // SAFETY: the caller's int.
        unsafe { *res = FLOOR_RES.load(SeqCst) };
    }
    // SAFETY: the device is up.
    let way = if !unsafe { v() }.perf_hint.is_null() {
        c"queue hint"
    } else if !contexts().is_empty() {
        c"KGSL"
    } else {
        c"ADPF"
    };
    way.as_ptr()
}

/// The floor `s` % on the queue's contexts. Every one is set even after one fails, and the last
/// failure is the result.
fn kg_apply(s: i32) -> VkResult {
    static BAD: AtomicI32 = AtomicI32::new(0);
    let host = host_bin();
    let mut bad = 0;
    for &(fd, id) in contexts() {
        let (kind, level) = level(s, host);
        let r = sys::set(fd, id, kind, level);
        if r != 0 {
            bad = r;
            if BAD.fetch_add(1, SeqCst) < 3 {
                vred!("KGSL power constraint {} % on context {}: {}", s, id, r);
            }
        }
    }
    if bad != 0 {
        VK_ERROR_UNKNOWN
    } else {
        VK_SUCCESS
    }
}

/// The floor `s` % on the queue. `again`: send it even when it has not changed, because the kernel's
/// rule is lost when the GMU registers the context again.
fn floor_set(s: i32, again: bool) {
    if !again && FLOOR_CUR.load(SeqCst) == s {
        return;
    }
    // SAFETY: the device is up.
    let d = unsafe { v() };
    let hint = !d.perf_hint.is_null();
    let done = d.queue(|q| {
        let t0 = now_ns(); // the lock is held from here
        if !again && FLOOR_CUR.load(SeqCst) == s {
            return None;
        }
        let r = if hint {
            let h = PerfHint {
                s_type: 1000302000,
                p_next: std::ptr::null_mut(),
                kind: if s >= 100 { 2 } else if s > 0 { 3 } else { 0 },
                scale: if s > 0 && s < 100 { s as u32 } else { 0 },
            };
            // SAFETY: the driver's vkQueueSetPerfHintQCOM, with one hint that outlives the call.
            unsafe { std::mem::transmute::<*mut c_void, PerfHintFn>(d.perf_hint)(q, &h) }
        } else {
            kg_apply(s)
        };
        let was = FLOOR_CUR.swap(s, SeqCst);
        FLOOR_RES.store(r, SeqCst);
        // SAFETY: vka_dev.c's counter, indexed by kind.
        unsafe { vka_qhold_add(2, now_ns().wrapping_sub(t0)) };
        Some((was, r))
    });
    if let Some((was, r)) = done {
        if was < 0 {
            vlog!(
                "GPU clock floor{}: {} % ({}): {}",
                if hint { "" } else { " (KGSL)" },
                s,
                if s >= 100 { "highest" } else if s > 0 { "scaled" } else { "default governor" },
                r
            );
        }
    }
}

/// Which way the floor goes.
#[derive(PartialEq, Eq)]
enum Mode {
    /// A fixed level: the queue's hint, or the kernel's constraint on a GMU-DCVS kernel.
    Fixed,
    /// The level follows the frames.
    Auto,
    /// Neither: the ADPF session.
    None,
}

fn mode() -> Mode {
    // SAFETY: the device is up.
    if !unsafe { v() }.perf_hint.is_null() {
        return Mode::Fixed;
    }
    match queue() {
        Some(q) if !q.contexts.is_empty() => if q.host { Mode::Auto } else { Mode::Fixed },
        _ => Mode::None,
    }
}

/// The floor of the frame being recorded, at the start of each frame's submissions.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gpu_floor() {
    let mode = mode();
    if mode == Mode::None {
        return;
    }
    let mut s = 100;
    let f = crate::gfx::replay::submission::shared().frame();
    if mode == Mode::Auto {
        s = lock(&AUTO).step(&SPANS, 100, f, vka_floor_period_ns(), host_bin());
    }
    // SAFETY: the device is up.
    let hint = !unsafe { v() }.perf_hint.is_null();
    // The kernel's rule is sent again every 30 frames, and also when the frame number went back.
    static SENT: AtomicU64 = AtomicU64::new(0);
    let sent = SENT.load(Relaxed);
    let again = !hint && (f >= sent.wrapping_add(30) || f < sent);
    if again {
        SENT.store(f, Relaxed);
    }
    floor_set(s, again);
    // On a "highest only" kernel the constraint reaches the clock only through a submission of the
    // host's own context (gpu_floor.rs).
    if host_bin() && !hint {
        crate::gpu_floor::peanuts_gpu_floor_beat(s, 8);
    }
}
