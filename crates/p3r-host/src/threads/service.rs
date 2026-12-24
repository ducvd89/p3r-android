//! What the host's stand-ins for system services do to thread scheduling: on Horizon a request to a
//! service blocks the caller, and threads that were waiting for its core run.

use std::sync::atomic::Ordering::SeqCst;

use super::pause::{NativeCtx, native_enter, native_leave};
use super::sched::*;

/// A connection to a service takes a few round trips, and threads started meanwhile run.
const CONNECT_WAIT_NS: u64 = 50_000_000;
/// How long a started thread's first request waits for its starter to be back in guest code.
const START_WAIT_NS: u64 = 5_000_000;
const ROUND_TRIP_NS: u64 = 200_000;
/// Long: shader compiles and Android's own preemption of the waker inside its unlock take tens of
/// milliseconds, while a wake SVC always ends once the thread runs.
const SAVE_WAKE_WAIT_NS: u64 = 200_000_000;

/// Waits until the threads started so far have been dispatched into guest code, then for a round
/// trip: a guest may reuse what it passed to a new thread right after connecting.
pub fn connect() {
    let end = now_ns() + CONNECT_WAIT_NS;
    loop {
        let waiting = lock().records().any(|t| t.started && !t.entered && !t.exited && !t.host_owned);
        if !waiting || now_ns() >= end {
            break;
        }
        nanosleep(50_000);
    }
    nanosleep(ROUND_TRIP_NS);
}

/// A blocking service request. A thread that was woken or started for a handoff gives up its core
/// here; a started thread's first request also waits until its starter is back in guest code, then
/// about a round trip, which is the order hardware gives.
pub fn request(me: &Shared, ctx: &NativeCtx) {
    let mut l = lock();
    let r = l.me(me.tid);
    if r.nhand == 0 {
        return;
    }
    let (by, epoch) = (r.start_by, r.start_epoch);
    // Only a save request consumes `wake_by`: it is put back after the block below clears it.
    let wake_by = me.wake_by.load(SeqCst);
    native_enter(&mut l, me, ctx);
    l.me(me.tid).start_by = by;
    me.wake_by.store(wake_by, SeqCst);
    let t0 = now_ns();
    let mut back = false;
    // The wait is bounded: the starter may itself wait for a peer that needs this thread.
    while let Some(by) = l.me(me.tid).start_by.some().and_then(|by| l.rec(by)) {
        if now_ns() - t0 >= START_WAIT_NS {
            break;
        }
        if by.sh().hand_epoch.load(SeqCst) != epoch {
            back = true;
            break;
        }
        drop(l);
        nanosleep(50_000);
        l = lock();
    }
    l.me(me.tid).start_by = Tid::NONE;
    native_leave(&mut l, me);
    drop(l);
    if back {
        nanosleep(ROUND_TRIP_NS);
    }
}

/// Before the save data is mounted: if a thread woke this one, wait until that waker is out of its
/// wake SVC, and then long enough for it to publish that it is busy.
pub fn save_request(me: &Shared, ctx: &NativeCtx) {
    if me.wake_by.load(SeqCst) == 0 {
        return;
    }
    let mut l = lock();
    let by = Tid(me.wake_by.swap(0, SeqCst));
    let r = l.me(me.tid);
    let (epoch, svc_gen, in_svc) = (r.wake_epoch, r.wake_svc_gen, r.wake_in_svc);
    let back = |w: &Shared| {
        if in_svc { w.svc_gen.load(SeqCst) != svc_gen } else { w.hand_epoch.load(SeqCst) != epoch }
    };
    // A waker that is gone: nothing to wait for.
    let Some(mut moved) = l.rec(by).map(|w| back(w.sh())) else { return };
    let mut waited = false;
    if !moved {
        waited = true;
        native_enter(&mut l, me, ctx);
        me.wake_by.store(by.0, SeqCst);
        let t0 = now_ns();
        while now_ns() - t0 < SAVE_WAKE_WAIT_NS {
            let Some(w) = Tid(me.wake_by.load(SeqCst)).some().and_then(|w| l.rec(w)) else { break };
            if back(w.sh()) {
                moved = true;
                break;
            }
            drop(l);
            nanosleep(50_000);
            l = lock();
        }
        me.wake_by.store(0, SeqCst);
        native_leave(&mut l, me);
    }
    let returned = match l.rec(by) {
        Some(w) if moved && !waited => w.sh().hand_epoch_ns.load(SeqCst),
        _ => 0,
    };
    drop(l);
    if !moved {
        return;
    }
    let mut wait = ROUND_TRIP_NS;
    if !waited {
        let now = now_ns();
        let age = if returned != 0 && now > returned { now - returned } else { 0 };
        if age >= ROUND_TRIP_NS {
            return;
        }
        wait -= age;
    }
    nanosleep(wait);
}

/// Takes a host lock that an HLE call holds while it runs guest code. A guest thread waiting for it
/// is in a native wait, so it does not hold a same-core handoff: the holder may be signalling the very
/// threads that would otherwise wait for this one.
///
/// # Safety
/// `m` is an initialized pthread mutex.
pub unsafe fn host_lock(m: *mut libc::pthread_mutex_t, capture: impl Fn() -> NativeCtx) {
    if libc::pthread_mutex_trylock(m) == 0 {
        return;
    }
    loop {
        let me = current();
        if let Some(me) = me {
            let c = capture();
            native_enter(&mut lock(), me, &c);
        }
        libc::pthread_mutex_lock(m);
        let Some(me) = me else { return };
        let mut l = lock();
        let r = l.me(me.tid);
        if r.native_wait == 1 && r.nat.ok && me.pause_req.load(SeqCst) {
            // Paused while waiting: give up `m` before parking, and take it again once resumed.
            drop(l);
            libc::pthread_mutex_unlock(m);
            native_leave(&mut lock(), me);
            continue;
        }
        native_leave(&mut l, me);
        return;
    }
}
