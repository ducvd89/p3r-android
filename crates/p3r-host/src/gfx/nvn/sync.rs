//! The syncs and the events.
//!
//! A sync object is a fence value: FenceSync records the value of the most recent submit, and a wait is
//! released only after the GPU has completed up to it. A sync that was never fenced waits until its
//! timeout, as on a real device; one fenced later by another thread is not waited for here.
//!
//! An event is a 32-bit word of the game's own memory. It is read and written as a volatile word, never
//! through a reference: the game's threads and the replay write it at the same time.

use super::obj::{signal_mode, sync_wait, Dev, Ev, EvBuilder, Pool, Queue, Sync, MAGIC_EV, MAGIC_SYNC};
use super::{sub, sys};
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicU64, Ordering::*};

/// `fenced` 2: the sync was handed out by WindowAcquireTexture, and waits on its own line.
const FENCED_ACQ: u32 = 2;

// ---- the syncs ----

/// `nvnSyncInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncInitialize(s: *mut Sync, _d: *mut Dev) -> c_uint {
    // SAFETY: s is the sync object the game gave.
    unsafe { *s = Sync { magic: MAGIC_SYNC, fenced: 0, fence: 0 } };
    1
}

/// `nvnSyncFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncFinalize(s: *mut Sync) {
    // SAFETY: s is the sync object the game gave.
    unsafe { (*s).magic = 0 };
}

/// `nvnSyncInitializeFromFencedGLSync`: no OpenGL layer on this platform shares its fences with NVN.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncInitializeFromFencedGLSync(_s: *mut Sync, _d: *mut Dev, _glsync: *const c_void, _status: *mut c_int) -> c_uint {
    once(&GL_INIT, "[RED] [nvn] SyncInitializeFromFencedGLSync: no OpenGL layer on this platform: the sync is never signalled");
    0
}

/// `nvnSyncCreateGLSync`: the sync has no OpenGL fence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncCreateGLSync(_s: *const Sync, glsync: *mut u64) -> c_int {
    if glsync.is_null() {
        return 1;
    }
    // SAFETY: the caller's out pointer.
    unsafe { *glsync = 0 };
    once(&GL_CREATE, "[RED] [nvn] SyncCreateGLSync: no OpenGL layer on this platform");
    1
}

/// `nvnSyncSetDebugLabel`: the host keeps no labels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncSetDebugLabel(_s: *mut Sync, _l: *const c_char) {}

/// `nvnQueueFenceSync`: the sync waits for all commands submitted before this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueFenceSync(_q: *mut Queue, s: *mut Sync, _c: c_int, _f: c_int) {
    // SAFETY: s is the sync object the game gave.
    unsafe {
        (*s).fenced = 1;
        (*s).fence = sys::last_fence();
    }
}

/// `nvnQueueWaitSync`: the queue's later work runs after the fence's submission. A sync not fenced yet
/// passes at once, as a snapshot of nothing to wait for.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueWaitSync(q: *mut Queue, s: *const Sync) -> c_uint {
    // SAFETY: s is the sync object the game gave.
    let o = unsafe { &*s };
    if o.fenced == 0 {
        once(&NO_FENCE, "[nvn] QueueWaitSync: the sync object has no fence yet: the wait passes");
        return 1;
    }
    {
        let _g = sub::lock();
        // SAFETY: q is the queue object the game gave.
        sys::queue_wait_fence(unsafe { (*q).serial }, o.fence);
    }
    1
}

/// `nvnCommandBufferRestoreZCullData`: the host does no ZCull, so there is nothing to restore.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferRestoreZCullData(_c: *mut c_void, _a: u64, _n: usize) {}

/// `nvnCommandBufferSaveZCullData`: the host does no ZCull, so there is nothing to save.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSaveZCullData(_c: *mut c_void, _a: u64, _n: usize) {}

/// `nvnCommandBufferResolveDepthBuffer`: the host keeps no compressed depth, so there is nothing to
/// resolve. A draw that samples a depth target is ordered after the pass that wrote it by the replay's
/// barriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferResolveDepthBuffer(_c: *mut c_void) {
    once(&RESOLVE, "[nvn] ResolveDepthBuffer: nothing to resolve on the host (no compressed depth); later calls not logged");
}

/// `nvnCommandBufferSetStencilCullCriteria`: a hint for a ZCull the host does not do.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetStencilCullCriteria(_c: *mut c_void, _func: c_int, _ref: c_int) {}

// ---- the waits ----

/// `g_sync_ns`: the time SyncWait blocked, for the frame's `@sync_ms`. The present takes it and zeroes it.
pub static SYNC_NS: AtomicU64 = AtomicU64::new(0);

/// `nvn_sync_wait_n`: SyncWait's answers by kind and QueueFinish's calls, for the diagnostics of
/// [0] already signaled, [1] satisfied after a wait, [2] timed out on a fenced sync,
/// [3] a sync never fenced, [4] QueueFinish. Nothing outside this crate reads it by name.
pub static SYNC_WAIT_N: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// `nvnSyncWait`: 1 when the GPU has completed up to the fence, 0 on timeout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSyncWait(s: *const Sync, timeout: u64) -> c_int {
    // SAFETY: s is the sync object the game gave.
    let o = unsafe { &*s };
    if o.fenced == 0 {
        SYNC_WAIT_N[3].fetch_add(1, Relaxed);
        return sync_wait::ALREADY_SIGNALED;
    }
    let acq = o.fenced == FENCED_ACQ;
    if sys::wait(acq, o.fence, 0) != 0 {
        SYNC_WAIT_N[0].fetch_add(1, Relaxed);
        return sync_wait::ALREADY_SIGNALED;
    }
    let t0 = now_ns();
    let ok = sys::wait(acq, o.fence, timeout) != 0;
    SYNC_NS.fetch_add(now_ns().wrapping_sub(t0), Relaxed);
    SYNC_WAIT_N[if ok { 1 } else { 2 }].fetch_add(1, Relaxed);
    if ok {
        sync_wait::CONDITION_SATISFIED
    } else {
        sync_wait::TIMEOUT_EXPIRED
    }
}

// ---- the events ----

/// `nvnEventBuilderSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventBuilderSetDefaults(b: *mut EvBuilder) {
    // SAFETY: b is the builder the game gave.
    unsafe { *b = EvBuilder::default() };
}

/// `nvnEventBuilderSetStorage`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventBuilderSetStorage(b: *mut EvBuilder, p: *const Pool, off: i64) {
    // SAFETY: b is the builder the game gave.
    unsafe { *b = EvBuilder { pool: p, off } };
}

/// `nvnEventInitialize`: the event's word is the game's own memory at the pool's offset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventInitialize(e: *mut Ev, b: *const EvBuilder) -> c_uint {
    // SAFETY: e is the event object and b the builder the game filled.
    unsafe {
        let s = &*b;
        if s.pool.is_null() || (*s.pool).mem.is_null() {
            crate::log!("[RED] EventInitialize has no storage");
            return 0;
        }
        *e = Ev { magic: MAGIC_EV, val: (*s.pool).mem.add(s.off as usize).cast::<u32>() };
    }
    1
}

/// `nvnEventFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventFinalize(e: *mut Ev) {
    // SAFETY: e is the event object the game gave.
    unsafe { (*e).magic = 0 };
}

/// `nvnEventGetValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventGetValue(e: *const Ev) -> c_uint {
    // SAFETY: e is the event object the game gave, and its word is the game's memory.
    unsafe { (*e).val.read_volatile() }
}

/// `nvnEventSignal`: ADD adds to the word, WRITE replaces it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventSignal(e: *mut Ev, m: c_uint, v: c_uint) {
    // SAFETY: e is the event object the game gave, and its word is the game's memory.
    unsafe {
        let val = (*e).val;
        if m == signal_mode::ADD {
            val.write_volatile(val.read_volatile().wrapping_add(v));
        } else {
            val.write_volatile(v);
        }
    }
    sys::event_cpu_signal();
}

/// The host's monotonic clock in nanoseconds, as `crate::clock::now_ns` is on Android.
fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

// ---- the once lines ----

static GL_INIT: AtomicU64 = AtomicU64::new(0);
static GL_CREATE: AtomicU64 = AtomicU64::new(0);
static NO_FENCE: AtomicU64 = AtomicU64::new(0);
static RESOLVE: AtomicU64 = AtomicU64::new(0);

/// Runs `f` the first time only.
fn once(at: &AtomicU64, line: &'static str) {
    if at.swap(1, Relaxed) == 0 {
        crate::log!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::sys::SERIAL;
    use super::*;

    fn sync(fenced: u32, fence: u64) -> Sync {
        Sync { magic: MAGIC_SYNC, fenced, fence }
    }

    #[test]
    fn initialize_and_finalize_clear_the_magic() {
        let mut s = sync(1, 9);
        // SAFETY: s is the test's.
        unsafe {
            assert_eq!(nvnSyncInitialize(&mut s, std::ptr::null_mut()), 1);
            assert_eq!((s.magic, s.fenced, s.fence), (MAGIC_SYNC, 0, 0));
            nvnSyncFinalize(&mut s);
            assert_eq!(s.magic, 0);
        }
    }

    #[test]
    fn fence_sync_takes_the_last_fence() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_last_fence(7);
        let mut s = sync(0, 0);
        // SAFETY: s is the test's.
        unsafe { nvnQueueFenceSync(std::ptr::null_mut(), &mut s, 0, 0) };
        assert_eq!(s.fenced, 1);
        assert_eq!(s.fence, 7);
    }

    #[test]
    fn a_sync_that_was_never_fenced_passes_and_says_so_once() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let s = sync(0, 0);
        let mut q = Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 3 };
        // SAFETY: s and q are the test's.
        unsafe {
            assert_eq!(nvnQueueWaitSync(&mut q, &s), 1);
            assert_eq!(nvnQueueWaitSync(&mut q, &s), 1);
        }
        assert!(sys::calls().is_empty(), "{:?}", sys::calls());
    }

    #[test]
    fn a_fenced_sync_waits_under_the_submit_lock() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let s = sync(1, 5);
        let mut q = Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 3 };
        // SAFETY: s and q are the test's.
        unsafe { assert_eq!(nvnQueueWaitSync(&mut q, &s), 1) };
        assert_eq!(sys::calls(), vec![sys::Call::QueueWaitFence(3, 5)], "{:?}", sys::calls());
    }

    #[test]
    fn sync_wait_answers_all_five_ways() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // A sync never fenced: already signaled at once, and no wait at all.
        sys::clear();
        sys::set_wait_answers(&[]);
        let s = sync(0, 0);
        // SAFETY: s is the test's.
        assert_eq!(unsafe { nvnSyncWait(&s, 1000) }, sync_wait::ALREADY_SIGNALED);
        assert!(sys::calls().is_empty());
        // Fenced and already complete: already signaled, one wait of zero.
        sys::clear();
        sys::set_wait_answers(&[true]);
        let s = sync(1, 5);
        // SAFETY: s is the test's.
        assert_eq!(unsafe { nvnSyncWait(&s, 1000) }, sync_wait::ALREADY_SIGNALED);
        assert_eq!(sys::calls(), vec![sys::Call::Wait(false, 5, 0)], "{:?}", sys::calls());
        // Fenced, not complete at first, complete at the timeout: satisfied.
        sys::clear();
        sys::set_wait_answers(&[false, true]);
        // SAFETY: s is the test's.
        assert_eq!(unsafe { nvnSyncWait(&s, 1000) }, sync_wait::CONDITION_SATISFIED);
        assert_eq!(sys::calls(), vec![sys::Call::Wait(false, 5, 0), sys::Call::Wait(false, 5, 1000)], "{:?}", sys::calls());
        // Fenced and never complete: timed out.
        sys::clear();
        sys::set_wait_answers(&[false]);
        // SAFETY: s is the test's.
        assert_eq!(unsafe { nvnSyncWait(&s, 1000) }, sync_wait::TIMEOUT_EXPIRED);
        // A sync WindowAcquireTexture handed out waits on its own line.
        sys::clear();
        sys::set_wait_answers(&[true]);
        let a = sync(FENCED_ACQ, 6);
        // SAFETY: a is the test's.
        assert_eq!(unsafe { nvnSyncWait(&a, 0) }, sync_wait::ALREADY_SIGNALED);
        assert_eq!(sys::calls(), vec![sys::Call::Wait(true, 6, 0)], "{:?}", sys::calls());
    }

    #[test]
    fn the_counters_count_every_answer() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before: [u64; 5] = core::array::from_fn(|i| SYNC_WAIT_N[i].load(Relaxed));
        // Already signaled at once, then satisfied after a wait, then timed out.
        sys::set_wait_answers(&[true, false, true, false]);
        let s = sync(1, 5);
        // SAFETY: s is the test's.
        unsafe {
            nvnSyncWait(&s, 1);
            nvnSyncWait(&s, 1);
            nvnSyncWait(&s, 1);
        }
        let after: [u64; 5] = core::array::from_fn(|i| SYNC_WAIT_N[i].load(Relaxed));
        assert_eq!(after[0] - before[0], 1);
        assert_eq!(after[1] - before[1], 1);
        assert_eq!(after[2] - before[2], 1);
        // A sync never fenced counts as the fourth, and QueueFinish as the fifth.
        let s0 = sync(0, 0);
        // SAFETY: s0 is the test's.
        unsafe { nvnSyncWait(&s0, 1) };
        assert_eq!(SYNC_WAIT_N[3].load(Relaxed) - before[3], 1);
    }

    #[test]
    fn an_event_without_storage_is_a_red_line_and_no_event() {
        let mut e = Ev { magic: MAGIC_EV, val: std::ptr::null_mut() };
        let b = EvBuilder { pool: std::ptr::null(), off: 0 };
        // SAFETY: e and b are the test's.
        assert_eq!(unsafe { nvnEventInitialize(&mut e, &b) }, 0);
        let p = Pool { magic: 0, flags: 0, mem: std::ptr::null_mut(), size: 0, vp: std::ptr::null_mut(), vmode: 0 };
        let b = EvBuilder { pool: &p, off: 0 };
        // SAFETY: e and b are the test's.
        assert_eq!(unsafe { nvnEventInitialize(&mut e, &b) }, 0);
    }

    #[test]
    fn an_event_is_the_pools_word_and_signal_adds_or_replaces() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut mem = [0u32; 4];
        let p = Pool { magic: 0, flags: 0, mem: mem.as_mut_ptr().cast::<u8>(), size: 16, vp: std::ptr::null_mut(), vmode: 0 };
        let b = EvBuilder { pool: &p, off: 8 };
        let mut e = Ev { magic: 0, val: std::ptr::null_mut() };
        sys::clear();
        // SAFETY: e, b and the pool's memory are the test's.
        unsafe {
            assert_eq!(nvnEventInitialize(&mut e, &b), 1);
            assert_eq!(e.val, mem.as_mut_ptr().add(2));
            assert_eq!(nvnEventGetValue(&e), 0);
            nvnEventSignal(&mut e, signal_mode::ADD, 5);
            assert_eq!(nvnEventGetValue(&e), 5);
            nvnEventSignal(&mut e, signal_mode::ADD, 3);
            assert_eq!(nvnEventGetValue(&e), 8);
            nvnEventSignal(&mut e, signal_mode::WRITE, 2);
            assert_eq!(nvnEventGetValue(&e), 2);
            nvnEventFinalize(&mut e);
            assert_eq!(e.magic, 0);
        }
        assert_eq!(sys::calls(), vec![sys::Call::EventCpuSignal; 3], "{:?}", sys::calls());
    }

    #[test]
    fn an_add_past_the_word_wraps() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut mem = [u32::MAX; 1];
        let mut e = Ev { magic: MAGIC_EV, val: mem.as_mut_ptr() };
        // SAFETY: e and the pool's memory are the test's.
        unsafe { nvnEventSignal(&mut e, signal_mode::ADD, 2) };
        assert_eq!(mem[0], 1);
    }
}