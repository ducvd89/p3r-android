//! Waiting and waking: mutex arbitration, condition variables, address arbiters, events,
//! WaitSynchronization, and the same-core handoff that follows a wake.
//!
//! The semantics are Horizon's (KConditionVariable, KAddressArbiter, KSynchronization as Atmosphère's
//! mesosphère has them). Every function here that takes the guard is called with the lock held.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};

use super::sched::*;

// ---- guest memory ----

fn word<'a>(a: u64) -> &'a AtomicU32 {
    // SAFETY: an aligned word of guest memory that the SDK passes to the kernel; the guest writes it
    // with atomics too. A bad address faults, as the SVC would on hardware.
    unsafe { AtomicU32::from_ptr(a as *mut u32) }
}

pub fn ld32(a: u64) -> u32 {
    word(a).load(SeqCst)
}
fn st32(a: u64, v: u32) {
    word(a).store(v, SeqCst)
}
fn cas32(a: u64, old: u32, new: u32) -> Result<u32, u32> {
    word(a).compare_exchange(old, new, SeqCst, SeqCst)
}
fn ld64(a: u64) -> u64 {
    // SAFETY: as `word`, 8 bytes.
    unsafe { AtomicU64::from_ptr(a as *mut u64) }.load(SeqCst)
}
/// The `i`th entry of a guest handle array.
pub fn guest_handle(hs: u64, i: i32) -> u32 {
    // SAFETY: the array the guest passed, valid while it waits; it may be unaligned.
    unsafe { std::ptr::read_unaligned((hs as *const u32).add(i as usize)) }
}

// ---- wake and block ----

/// Where `handoff_wait` sleeps: a thread left a handoff or stopped being runnable.
static HANDOFF_CV: Cond = Cond::new();
/// A copy of `Sched::handoff_waiters` to read without the lock.
static HANDOFF_WAITERS: AtomicU32 = AtomicU32::new(0);
static HANDOFF_NOTIFY: AtomicBool = AtomicBool::new(false);

/// Whether a same-core handoff sleeps on a condition variable (`DM_MAIN_HANDOFF_NOTIFY`, the app
/// sets it) or polls every 50 µs. Once, before any guest thread but the first.
pub fn set_handoff_notify(on: bool) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| HANDOFF_CV.init());
    HANDOFF_NOTIFY.store(on, SeqCst);
}

/// A thread left a handoff or stopped being runnable.
pub fn handoff_changed(l: &mut Locked) {
    if l.handoff_waiters > 0 {
        HANDOFF_CV.broadcast();
    }
}

/// `handoff_changed` for a caller without the lock.
pub fn handoff_changed_unlocked() {
    if HANDOFF_NOTIFY.load(SeqCst) && HANDOFF_WAITERS.load(SeqCst) != 0 {
        handoff_changed(&mut lock());
    }
}

/// `me` blocks: it gives its core back and no longer holds the threads whose handoff made it runnable.
pub fn hand_leave(l: &mut Locked, me: &Shared) {
    let r = l.me(me.tid);
    r.nhand = 0;
    r.start_by = Tid::NONE;
    me.in_handoff.store(false, SeqCst);
    me.wake_by.store(0, SeqCst);
    handoff_changed(l);
}

/// `t` became runnable through the calling thread. It joins the caller's current handoff and those
/// the caller is part of: a thread waits for one it woke and for those that one wakes in turn.
pub fn note_runnable(l: &mut Locked, t: Tid) {
    let me = current();
    let mut hand = [(Tid::NONE, 0u64); 4];
    let mut n = 0;
    let Some((prio, mask, host_owned)) = l.rec(t).map(|r| (r.prio, r.mask, r.host_owned)) else { return };
    if let Some(me) = me.filter(|m| m.tid != t && !host_owned) {
        hand[0] = (me.tid, me.hand_epoch.load(SeqCst));
        n = 1;
        let r = l.me(me.tid);
        let (mine, mn, my_prio, my_core, my_mask) = (r.hand, r.nhand, r.prio, r.core, r.mask);
        for &(by, epoch) in &mine[..mn] {
            if n < 4 && by != t && l.rec(by).is_some_and(|b| b.sh().hand_epoch.load(SeqCst) == epoch) {
                hand[n] = (by, epoch);
                n += 1;
            }
        }
        // A caller that can run on another core is not held (yield_to_core_peers).
        let bit = 1u64.wrapping_shl(my_core as u32);
        if prio < my_prio && mask == bit && my_mask & !mask == 0 {
            me.yield_pending.store(true, SeqCst);
        }
    }
    let r = l.me(t);
    r.hand = hand;
    r.nhand = n;
    r.sh().in_handoff.store(n > 0, SeqCst);
}

/// Ends `t`'s wait with `res`.
pub fn wake(l: &mut Locked, t: Tid, res: u64) {
    if let Some(me) = current() {
        // For `save_request`: who woke the thread, and where the waker stood.
        if me.in_wake_svc.load(SeqCst) && me.tid != t {
            let (epoch, gen_, in_svc) =
                (me.hand_epoch.load(SeqCst), me.svc_gen.load(SeqCst), me.svc_state.load(SeqCst) & 1 != 0);
            if let Some(r) = l.rec_mut(t).filter(|r| !r.host_owned) {
                r.sh().wake_by.store(me.tid.0, SeqCst);
                r.wake_epoch = epoch;
                r.wake_svc_gen = gen_;
                r.wake_in_svc = in_svc;
                me.wake_ts_pending.store(true, SeqCst);
            }
        }
    }
    let Some(r) = l.rec_mut(t) else { return };
    r.wait = Wait::None;
    r.woke = true;
    r.wres = res;
    r.sh().cv.signal();
    note_runnable(l, t);
}

/// The waiter to serve first: the numerically lowest priority, and of equals the first to wait.
pub fn pick(l: &Locked, kind: Wait, a: u64) -> Option<Tid> {
    l.records()
        .filter(|r| r.wait == kind && (if kind == Wait::CondVar { r.wkey } else { r.waddr }) == a)
        .min_by_key(|r| (r.prio, r.wseq))
        .map(|r| r.tid)
}

/// Waits until woken or `ns` have passed (below 0: no limit; 0: at once). The wait's result, or
/// `R_TIMEOUT`.
pub fn block(l: &mut Locked, me: &Shared, kind: Wait, ns: i64) -> u64 {
    let seq = l.next_wseq();
    let r = l.me(me.tid);
    r.wait = kind;
    r.woke = false;
    r.wseq = seq;
    if ns == 0 {
        r.wait = Wait::None;
        return R_TIMEOUT;
    }
    r.wait_since = now_ns();
    r.wait_ns = ns;
    hand_leave(l, me);
    let until = (ns > 0).then(|| deadline_in(ns));
    while !l.me(me.tid).woke {
        let timed_out = match &until {
            Some(d) => l.wait_until(&me.cv, d),
            None => {
                l.wait(&me.cv);
                false
            }
        };
        let r = l.me(me.tid);
        if timed_out && !r.woke {
            r.wait = Wait::None;
            return R_TIMEOUT;
        }
    }
    l.me(me.tid).wres
}

// ---- mutexes ----

/// Releases the lock word at `addr`: to the first thread waiting for it, or to nobody.
pub fn lock_handoff(l: &mut Locked, addr: u64) {
    let Some(w) = pick(l, Wait::Mutex, addr) else {
        st32(addr, 0);
        return;
    };
    let more = l.records().any(|r| r.tid != w && r.wait == Wait::Mutex && r.waddr == addr);
    let tag = l.me(w).wtag;
    st32(addr, tag | if more { WAITERS_BIT } else { 0 });
    wake(l, w, 0);
}

/// A signalled condition waiter takes its lock: at once when the word is free, else it becomes a
/// waiter of the lock.
fn lock_acquire_for(l: &mut Locked, t: Tid) {
    let Some((addr, tag)) = l.rec(t).map(|r| (r.waddr, r.wtag)) else { return };
    let mut v = ld32(addr);
    loop {
        if v == 0 {
            match cas32(addr, v, tag) {
                Ok(_) => return wake(l, t, 0),
                Err(now) => v = now,
            }
        } else {
            match cas32(addr, v, v | WAITERS_BIT) {
                Ok(_) => break,
                Err(now) => v = now,
            }
        }
    }
    // It joins the lock's queue anew: behind the waiters of its priority already there.
    let seq = l.next_wseq();
    let r = l.me(t);
    r.wait = Wait::Mutex;
    r.wseq = seq;
}

/// ArbitrateLock(owner handle, address, own tag).
pub fn arbitrate_lock(me: &Shared, owner: u32, addr: u64, tag: u32) -> u64 {
    let mut l = lock();
    // The owner may have unlocked since the guest looked: then return and let the SDK try again.
    if ld32(addr) != owner | WAITERS_BIT {
        return 0;
    }
    let r = l.me(me.tid);
    r.waddr = addr;
    r.wtag = tag;
    block(&mut l, me, Wait::Mutex, -1)
}

/// ArbitrateUnlock(address).
pub fn arbitrate_unlock(addr: u64) {
    lock_handoff(&mut lock(), addr);
}

// ---- condition variables ----

/// WaitProcessWideKeyAtomic, with the lock held. The key is set to 1 before the mutex is released:
/// the SDK's Signal reads the key in user mode and makes no SVC when it is 0, and a user-mode lock
/// does not take our lock. In the other order another thread could take the mutex, change the
/// condition, read 0 and wake nobody. A signaller cannot run between the release and the wait: it
/// needs our lock.
pub fn cv_wait(l: &mut Locked, me: &Shared, addr: u64, key: u64, tag: u32, ns: i64) -> u64 {
    st32(key, 1);
    let r = l.me(me.tid);
    r.wkey = key;
    r.waddr = addr;
    r.wtag = tag;
    lock_handoff(l, addr);
    #[cfg(test)]
    super::tests::after_release(key);
    // On a timeout the lock is not taken back: user mode takes it itself.
    block(l, me, Wait::CondVar, ns)
}

/// SignalProcessWideKey(key, count; 0 or less is all).
pub fn cv_signal(key: u64, count: i32) {
    let mut l = lock();
    let mut n = 0;
    while count <= 0 || n < count {
        let Some(w) = pick(&l, Wait::CondVar, key) else { break };
        lock_acquire_for(&mut l, w);
        n += 1;
    }
    if !l.records().any(|r| r.wait == Wait::CondVar && r.wkey == key) {
        st32(key, 0);
    }
}

// ---- address arbiter ----

/// Whether WaitForAddress(type, value) may wait: 0 while less than, 1 the same after a decrement,
/// 2 while equal, 3 while the 64-bit value is equal (SDK 19 waits on a `long` with it).
pub fn address_allows(addr: u64, kind: u32, value: u64) -> bool {
    let val = value as u32 as i32;
    let mut v = ld32(addr);
    let ok = match kind {
        3 => ld64(addr) == value,
        2 => v as i32 == val,
        _ => (v as i32) < val,
    };
    if ok && kind == 1 {
        while let Err(now) = cas32(addr, v, v.wrapping_sub(1)) {
            v = now;
            if v as i32 >= val {
                return false;
            }
        }
    }
    ok
}

/// SignalToAddress(address, type, value, count): 0 wake, 1 add one if equal and wake, 2 if equal
/// change the value by the number of waiters and wake.
pub fn signal_address(addr: u64, kind: u32, value: i32, count: i32) -> u64 {
    let mut l = lock();
    if kind != 0 {
        let waiters = l.records().filter(|r| r.wait == Wait::Address && r.waddr == addr).count() as i64;
        let new = if kind == 2 { modified_by_waiters(value, count, waiters) } else { value.wrapping_add(1) };
        if cas32(addr, value as u32, new as u32).is_err() {
            return R_BAD_STATE;
        }
    }
    let mut n = 0;
    while count <= 0 || n < count {
        let Some(w) = pick(&l, Wait::Address, addr) else { break };
        wake(&mut l, w, 0);
        n += 1;
    }
    0
}

/// KAddressArbiter::SignalAndModifyByWaitingCountIfEqual. Waking all with waiters takes 2 away, not
/// 1: job fences decide from the value whether jobs are done.
pub fn modified_by_waiters(value: i32, count: i32, waiters: i64) -> i32 {
    if count <= 0 {
        if waiters > 0 { value.wrapping_sub(2) } else { value.wrapping_add(1) }
    } else if waiters == 0 {
        value.wrapping_add(1)
    } else if waiters <= i64::from(count) {
        value.wrapping_sub(1)
    } else {
        value
    }
}

// ---- synchronization objects ----

/// A synchronization object became signalled: wake the waiters whose handles hold it, to look again.
pub fn wake_sync_waiters(l: &mut Locked, obj: Object) {
    // Newest record first, and no list to allocate.
    for slot in (0..l.threads.len()).rev() {
        let Some(r) = l.threads[slot].as_deref().filter(|r| r.wait == Wait::Sync) else { continue };
        let (tid, hs, n) = (r.tid, r.whs, r.whn);
        if (0..n).any(|i| l.handle(guest_handle(hs, i)).object() == Some(obj)) {
            wake(l, tid, u64::MAX);
        }
    }
}

/// Whether the handle's object is signalled; `Err` for one that cannot be waited on.
fn signaled(l: &Locked, h: u32) -> Result<bool, ()> {
    if h == H_CUR_THREAD {
        return Ok(false);
    }
    match l.handle(h) {
        Handle::Thread(t) => Ok(l.rec(t).is_none_or(|r| r.exited)),
        Handle::EventR(e) => Ok(l.events[e as usize].signaled),
        _ => Err(()),
    }
}

/// WaitSynchronization(handles, count, timeout): the result and the index that was signalled.
pub fn wait_synchronization(me: &Shared, hs: u64, n: i32, ns: i64) -> (u64, u64) {
    // Wrapping: INT64_MAX is a timeout the game may pass, and the difference below comes out right.
    let until = if ns > 0 { (now_ns() as i64).wrapping_add(ns) } else { 0 };
    let mut l = lock();
    loop {
        let r = l.me(me.tid);
        if r.cancel {
            r.cancel = false;
            return (R_CANCELLED, 0);
        }
        for i in 0..n {
            match signaled(&l, guest_handle(hs, i)) {
                Ok(true) => return (0, i as u64),
                Ok(false) => {}
                Err(()) => return (R_BAD_HANDLE, 0),
            }
        }
        let left = match ns {
            i64::MIN..0 => -1,
            0 => 0,
            _ => until.wrapping_sub(now_ns() as i64),
        };
        if ns > 0 && left <= 0 {
            return (R_TIMEOUT, 0);
        }
        let r = l.me(me.tid);
        r.whs = hs;
        r.whn = n.max(0);
        let res = block(&mut l, me, Wait::Sync, left);
        let r = l.me(me.tid);
        r.whs = 0;
        r.whn = 0;
        if res == R_TIMEOUT {
            return (R_TIMEOUT, 0);
        }
    }
}

/// CancelSynchronization(thread).
pub fn cancel_synchronization(h: u32) -> u64 {
    let mut l = lock();
    let Some(t) = l.get_thread(h) else { return R_BAD_HANDLE };
    let r = l.me(t);
    r.cancel = true;
    if r.wait == Wait::Sync {
        wake(&mut l, t, u64::MAX);
    }
    0
}

// ---- events ----

/// A new event: its write end and its read end.
pub fn create_event() -> (u32, u32) {
    let mut l = lock();
    let e = l.new_event_slot(2);
    let w = l.new_handle(Handle::EventW(e));
    let r = l.new_handle(Handle::EventR(e));
    (w, r)
}

pub fn signal(l: &mut Locked, e: u32) {
    l.events[e as usize].signaled = true;
    wake_sync_waiters(l, Object::Event(e));
}

/// SignalEvent (0x11, the write end only), ClearEvent (0x12, either end) and ResetSignal (0x17, the
/// read end only, an error when not signalled).
pub fn event_svc(num: u32, h: u32) -> u64 {
    let mut l = lock();
    let e = match num {
        0x11 => l.event_w(h),
        0x17 => l.event_r(h),
        _ => l.event_w(h).or_else(|| l.event_r(h)),
    };
    let Some(e) = e else {
        if num == 0x17 && l.peek_thread(h).is_some() {
            return R_BAD_STATE;
        }
        log!("event SVC {num:#x} invalid handle {h:#x}");
        return R_BAD_HANDLE;
    };
    if num == 0x11 {
        signal(&mut l, e);
    } else if num == 0x17 && !l.events[e as usize].signaled {
        return R_BAD_STATE;
    } else {
        l.events[e as usize].signaled = false;
    }
    0
}

/// CloseHandle. An event goes when its last handle does; a thread's record once it has also exited.
/// Succeeds for any handle.
pub fn close_handle(h: u32) {
    let mut l = lock();
    match l.handle(h) {
        Handle::EventR(e) => l.events[e as usize].refs -= 1,
        Handle::EventW(e) => {
            l.bindings.retain(|b| b.wh != h);
            l.events[e as usize].refs -= 1;
        }
        Handle::Thread(t) => {
            l.set_handle(h, Handle::Free);
            let r = l.me(t);
            r.closed = true;
            if r.exited {
                l.free_thread(t);
            }
            return;
        }
        Handle::Free => return,
    }
    l.set_handle(h, Handle::Free);
}

// ---- same-core handoffs ----

/// Horizon runs a woken higher-priority thread of the caller's core until it blocks before the caller
/// goes on; games depend on that order. So the caller waits until the threads it made runnable (and
/// those they did) have blocked. Only those: the host runs lower-priority threads beside busy ones all
/// the time, and waiting for every one of them has no bound. A caller whose mask allows another core
/// does not wait, as Horizon's scheduler would move it there. True when it waited.
pub fn yield_to_core_peers(me: &Shared) -> bool {
    let mut waited = false;
    loop {
        let mut l = lock();
        let r = l.me(me.tid);
        let (bit, prio) = (1u64.wrapping_shl(r.core as u32), r.prio);
        if r.mask & !bit != 0 {
            return waited;
        }
        let epoch = me.hand_epoch.load(SeqCst);
        let peer = l.records().any(|t| {
            t.tid != me.tid
                && t.started
                && !t.exited
                && !t.host_owned
                && t.mask == bit
                && t.prio < prio
                && t.runnable()
                && t.hand[..t.nhand].iter().any(|&h| h == (me.tid, epoch))
        });
        if !peer {
            return waited;
        }
        if HANDOFF_NOTIFY.load(SeqCst) {
            handoff_wait(&mut l);
            drop(l);
        } else {
            drop(l);
            nanosleep(50_000);
        }
        waited = true;
    }
}

/// Sleeps until a peer leaves the handoff. The lock is held from the test to the wait, so no signal
/// is lost; 1 ms bounds what signals nothing (affinity, pauses, host work).
fn handoff_wait(l: &mut Locked) {
    l.handoff_waiters += 1;
    HANDOFF_WAITERS.store(l.handoff_waiters, SeqCst);
    l.wait_for(&HANDOFF_CV, 1_000_000);
    l.handoff_waiters -= 1;
    HANDOFF_WAITERS.store(l.handoff_waiters, SeqCst);
}
