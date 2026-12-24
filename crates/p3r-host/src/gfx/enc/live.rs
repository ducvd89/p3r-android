//! The encoder thread and the functions the rest of the host calls (`vka_enc.c`).
//!
//! The thread starts at the first [`vka_enc_start`] and never stops: it serves the ring until the process
//! ends. A failure to start it (no memory, no thread) is said once and then everything is recorded
//! directly, because [`calls::TARGET`] stays null and no wrapper defers.

use super::{calls, pace, ring::Reader, ring::Ring};
use crate::cstr;
use crate::gfx::perf::live::vka_perf_thread;
use crate::gfx::vk::*;
use crate::gfx::vka;
use std::ffi::{c_char, c_int, c_void};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Mutex, Once, PoisonError};

unsafe extern "C" {
    /// vka_dev.c: sets the host's floating-point environment on this thread (it inherits the game's).
    fn vka_fp_host(who: *const c_char) -> u64;
}

/// 0: not tried, 1: running, -1: it could not start and never will.
static UP: AtomicI32 = AtomicI32::new(0);
/// The encoder thread's tid, for the pace line's "on a core" readings.
static TID: AtomicI32 = AtomicI32::new(0);

// Where the encoder's time goes: one call in 16 timed by its kind, and every call counted. Written by the
// encoder thread only, so a relaxed load and store is enough and there is no lock.
static KN: [AtomicU64; calls::N] = [const { AtomicU64::new(0) }; calls::N];
static KT: [AtomicU64; calls::N] = [const { AtomicU64::new(0) }; calls::N];
static KTN: [AtomicU64; calls::N] = [const { AtomicU64::new(0) }; calls::N];

/// The last readings of the three counters, for the pace line. Only its caller reads or writes them, and
/// it calls once in a while, so a lock is cheap.
static LAST: Mutex<([u64; calls::N], [u64; calls::N], [u64; calls::N])> =
    Mutex::new(([0u64; calls::N], [0u64; calls::N], [0u64; calls::N]));

/// Adds to a counter the encoder thread alone writes: a relaxed load and store, not a fetch.
#[inline]
fn kadd(a: &AtomicU64, v: u64) {
    let x = a.load(Relaxed);
    a.store(x.wrapping_add(v), Relaxed);
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn cntvct() -> u64 {
    let v: u64;
    // SAFETY: the virtual counter of this core.
    unsafe { core::arch::asm!("mrs {v}, cntvct_el0", v = out(reg) v, options(nostack, preserves_flags)) };
    v
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn cntvct() -> u64 {
    0
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn cntfrq() -> u64 {
    let v: u64;
    // SAFETY: the counter's frequency.
    unsafe { core::arch::asm!("mrs {v}, cntfrq_el0", v = out(reg) v, options(nostack, preserves_flags)) };
    v
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn cntfrq() -> u64 {
    1
}

/// The thread: it serves the ring until the process ends.
fn enc_main(ring: &'static Ring) {
    // SAFETY: a C string that outlives the call.
    unsafe { vka_fp_host(c"vk-enc".as_ptr()) };
    vka_perf_thread(-8);
    // SAFETY: this thread's own tid.
    TID.store(unsafe { libc::gettid() }, Relaxed);
    let mut at = Reader::default();
    let mut samp = 0u32;
    loop {
        // SAFETY: this thread is the ring's one reader, and `at` is its own.
        unsafe {
            ring.serve(&mut at, &mut |h| {
                let rec = (*h).id;
                // An id out of range counts as the wrap record's, as in the C.
                let rec = if (rec as usize) < calls::N { rec as usize } else { 0 };
                kadd(&KN[rec], 1);
                samp += 1;
                if samp >= 16 {
                    samp = 0;
                    let c0 = cntvct();
                    calls::run(h);
                    kadd(&KT[rec], cntvct().wrapping_sub(c0));
                    kadd(&KTN[rec], 1);
                } else {
                    calls::run(h);
                }
            })
        };
    }
}

/// Starts the thread the first time it is asked for. False: it could not start, and nothing is deferred.
fn up() -> bool {
    match UP.load(SeqCst) {
        1 => return true,
        -1 => return false,
        _ => {}
    }
    let ring = match calls::ring_or_init() {
        Some(r) => r,
        None => return failed(),
    };
    let t = std::thread::Builder::new().name("vk-enc".to_owned()).spawn(move || enc_main(ring));
    match t {
        Ok(h) => {
            // Dropping the handle detaches it, as the C's pthread_detach does.
            drop(h);
            UP.store(1, SeqCst);
            crate::vlog!("command encoder: the replay thread's Vulkan commands are recorded on a thread of their own (DM_VK_ENC=0: on the replay thread)");
            true
        }
        Err(_) => failed(),
    }
}

/// Said once: after this nothing is tried again and every call is made directly.
fn failed() -> bool {
    UP.store(-1, SeqCst);
    crate::vred!("cannot start the command encoder thread: the replay thread records directly");
    false
}

/// Once the device's entry points are loaded: the `vk` table's `vkCmd*` entries go through the encoder.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_install() {
    static ONCE: Once = Once::new();
    // SAFETY: device creation, one thread, nothing records yet.
    ONCE.call_once(|| unsafe { calls::install(&mut *ptr::addr_of_mut!(vka::vk)) });
}

/// Every deferred call made.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_sync() {
    if let Some(r) = calls::ring() {
        // SAFETY: the replay thread is the ring's one writer.
        unsafe { r.sync() };
    }
}

/// The replay thread starts recording `cb` (after vkBeginCommandBuffer): its calls go through the ring.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_start(cb: VkCommandBuffer) {
    vka_enc_sync();
    if !up() {
        calls::TARGET.store(0, SeqCst);
        return;
    }
    calls::TARGET.store(cb.0, SeqCst);
}

/// Before vkEndCommandBuffer, a submit, or any other use of the command buffer or its pool: every call
/// made, and none deferred from now on.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_stop() {
    if calls::TARGET.load(Relaxed) == 0 {
        return;
    }
    vka_enc_sync();
    calls::TARGET.store(0, SeqCst);
}

/// The replay thread goes on in another command buffer (a part of the submission) whose reset and begin it
/// queued with [`vka_enc_call`]. The part's submit is handed over at once.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_switch(cb: VkCommandBuffer) {
    calls::TARGET.store(cb.0, SeqCst);
    if let Some(r) = calls::ring() {
        // SAFETY: the replay thread is the ring's one writer.
        unsafe { r.flush() };
    }
}

/// 1: calls are being deferred.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_on() -> c_int {
    (calls::TARGET.load(Relaxed) != 0) as c_int
}

/// Every call recorded, never reset: the instanced runs' "nothing recorded in between".
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_total() -> u64 {
    calls::ring().map_or(0, |r| unsafe { r.total() })
}

/// Cumulative: the replay thread's waits for the encoder.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_waits() -> u64 {
    calls::ring().map_or(0, |r| r.waited_ns())
}

/// The encoder thread's tid, or 0 when it is not running.
#[unsafe(no_mangle)]
pub extern "C" fn vka_enc_tid() -> c_int {
    TID.load(Relaxed)
}

/// `fn(arg copy)` on the encoder thread, in order with the deferred calls; 0 when the encoder is off.
///
/// # Safety
/// The replay thread, and `arg` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_enc_call(f: unsafe extern "C" fn(*const c_void), arg: *const c_void, n: usize) -> c_int {
    // SAFETY: as above.
    unsafe { calls::call(f, arg, n) }
}

/// The replay's statistics line (per frame), or an empty text when nothing was recorded.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_enc_stats(b: *mut c_char, n: usize, frames: f64) {
    let ring = match calls::ring() {
        Some(r) => r,
        // No ring: nothing was ever recorded.
        None => {
            put(b, n, "");
            return;
        }
    };
    // Nothing counted, or no frame count to divide by: an empty text, and nothing is reset.
    // SAFETY: the replay thread is the ring's one writer.
    if frames <= 0.0 || unsafe { ring.calls() } == 0 {
        put(b, n, "");
        return;
    }
    // SAFETY: as above.
    let s = unsafe { ring.stats() };
    let line = format!(
        "command encoder per frame: {:.0} calls ({:.0} made directly to keep order), busy {:.2} ms; the replay thread waited {:.2} ms ({:.1} times)",
        s.calls as f64 / frames,
        s.direct as f64 / frames,
        s.busy_ns as f64 / 1e6 / frames,
        s.wait_ns as f64 / 1e6 / frames,
        s.waits as f64 / frames
    );
    put(b, n, &line);
}

/// The pace line's view of the encoder: per frame, the time of each kind of call and their counts, since
/// the last reading.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_enc_pace(b: *mut c_char, n: usize, frames: f64) {
    let mut ms = [0.0f64; pace::N];
    let mut cnt = [0.0f64; pace::N];
    let f = cntfrq() as f64;
    // SAFETY: the pace line runs once in a while, on one thread.
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    for i in 0..calls::N {
        let (kn, kt, ktn) = (KN[i].load(Relaxed), KT[i].load(Relaxed), KTN[i].load(Relaxed));
        let (dn, dt, dtn) = (kn.wrapping_sub(last.0[i]), kt.wrapping_sub(last.1[i]), ktn.wrapping_sub(last.2[i]));
        last.0[i] = kn;
        last.1[i] = kt;
        last.2[i] = ktn;
        let g = pace::group(i as u32);
        cnt[g] += dn as f64;
        if dtn != 0 {
            // The timed calls' mean, times every call of the kind.
            ms[g] += dt as f64 / dtn as f64 * dn as f64 / f * 1e3;
        }
    }
    drop(last);
    // The readings move on even when there is no frame count to divide by.
    let line = if frames <= 0.0 { String::new() } else { pace::line(&ms, &cnt, frames) };
    put(b, n, &line);
}

/// Cuts the text to `n` bytes with a NUL, as snprintf does it; nothing when `n` is 0.
///
/// # Safety
/// `b` holds `n` bytes.
unsafe fn put(b: *mut c_char, n: usize, s: &str) {
    if n == 0 {
        return;
    }
    // SAFETY: n bytes of the caller's buffer.
    unsafe { cstr::put(slice::from_raw_parts_mut(b.cast::<u8>(), n), s.as_bytes()) };
}
