//! The clocks: the host's monotonic time, the guest's system counter (which stops while the game is
//! frozen), and the suspend of the guest's threads while the app is away.

use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

unsafe extern "C" {
    // native/tls.c: set while the thread is inside a submit or present
    fn dm_host_work_ptr() -> *const std::sync::atomic::AtomicI32;
    // hle_thread.c
    fn dm_is_guest_thread() -> c_int;
    // crash.c
    fn crash_watch_frame();
}

/// Reason 1 of `guest_clock_freeze_for`: the app is in the background.
const REASON_BACKGROUND: u32 = 1 << 1;

/// The host's monotonic clock in nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

static FROZEN: AtomicBool = AtomicBool::new(false);
static FROZEN_AT: AtomicU64 = AtomicU64::new(0);
/// Time spent frozen, which the guest clock does not show.
static LAG: AtomicU64 = AtomicU64::new(0);
static BACKGROUND: AtomicBool = AtomicBool::new(false);
/// Why the clock is frozen, a bit each. It runs only when none is left.
static REASONS: Mutex<u32> = Mutex::new(0);
static RUNS: Condvar = Condvar::new();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_work() -> bool {
    // SAFETY: the address of this thread's flag.
    unsafe { (*dm_host_work_ptr()).load(SeqCst) != 0 }
}

/// The guest's clock in nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn guest_ns() -> u64 {
    if FROZEN.load(SeqCst) { FROZEN_AT.load(SeqCst) } else { now_ns() - LAG.load(SeqCst) }
}

/// The system counter on that clock: 31.25 MHz, which the Switch 2 SDK converts with.
#[unsafe(no_mangle)]
pub extern "C" fn guest_ticks() -> u64 {
    guest_ns() / 32
}

/// A guest read of the system counter waits while the app is in the background: Horizon suspends the whole
/// process, and a game that reads the same time twice may divide by the interval. Host work under way (which
/// the graphics suspend waits for) reads the frozen clock instead.
#[unsafe(no_mangle)]
pub extern "C" fn guest_clock_read_wait() {
    if !BACKGROUND.load(SeqCst) || host_work() {
        return;
    }
    let mut r = lock(&REASONS);
    while *r & REASON_BACKGROUND != 0 {
        r = RUNS.wait(r).unwrap_or_else(PoisonError::into_inner);
    }
}

/// Freezes or releases the guest clock for a reason (1 background, 2 system keyboard). It stays frozen
/// while any reason holds.
#[unsafe(no_mangle)]
pub extern "C" fn guest_clock_freeze_for(reason: c_int, on: c_int) {
    let mut r = lock(&REASONS);
    if on != 0 {
        *r |= 1 << reason;
    } else {
        *r &= !(1 << reason);
    }
    let freeze = *r != 0;
    if freeze && !FROZEN.load(SeqCst) {
        FROZEN_AT.store(now_ns() - LAG.load(SeqCst), SeqCst);
        FROZEN.store(true, SeqCst);
    } else if !freeze && FROZEN.load(SeqCst) {
        LAG.store(now_ns() - FROZEN_AT.load(SeqCst), SeqCst);
        FROZEN.store(false, SeqCst);
    }
    let away = *r & REASON_BACKGROUND != 0;
    BACKGROUND.store(away, SeqCst);
    // after the clock runs again, so a released read sees it go on
    if !away {
        RUNS.notify_all();
    }
}

// ---- presented frames ----

static FRAME: AtomicU64 = AtomicU64::new(0);

/// Presents so far.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_frame() -> u64 {
    FRAME.load(SeqCst)
}

/// Every present.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_frame_tick() {
    // SAFETY: the crash watchdog's note of progress.
    unsafe { crash_watch_frame() };
    FRAME.fetch_add(1, SeqCst);
}

/// The clock that advances by presents was for replays; the guest clock is always the wall clock.
#[unsafe(no_mangle)]
pub extern "C" fn dm_detclock_enabled() -> c_int {
    0
}

// ---- suspend ----
// The frozen clock stops only threads that read it: guest sleeps and timed waits run on host time and would
// go on waking. So each guest thread also stops at its next kernel call, spin gate or sleep.

static SUSPEND: Mutex<()> = Mutex::new(());
static RESUMED: Condvar = Condvar::new();
static SUSPENDED: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspend(on: c_int) {
    let _g = lock(&SUSPEND);
    SUSPENDED.store(on != 0, SeqCst);
    if on == 0 {
        RESUMED.notify_all();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspended() -> c_int {
    c_int::from(SUSPENDED.load(SeqCst))
}

/// Where a guest thread stops while the app is suspended. Never inside host work, and never a host thread
/// that runs guest code (the movie decoder): that is not part of the suspended app.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspend_wait() {
    // SAFETY: a query of the calling thread's record.
    if !SUSPENDED.load(SeqCst) || host_work() || unsafe { dm_is_guest_thread() } == 0 {
        return;
    }
    let mut g = lock(&SUSPEND);
    while SUSPENDED.load(SeqCst) {
        g = RESUMED.wait(g).unwrap_or_else(PoisonError::into_inner);
    }
}
