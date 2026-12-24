//! The thread and synchronization SVCs, and a guest thread's life.

use std::sync::atomic::Ordering::SeqCst;

use super::sched::*;
use super::{pause, sync, yields};

/// The registers of an SVC's gate frame: x0..x30. Raw, because a paused thread's frame is read by
/// others while its SVC still runs.
#[derive(Clone, Copy)]
pub struct Regs(*mut u64);

impl Regs {
    /// # Safety
    /// `p` points at 31 or more registers that live as long as the value.
    pub unsafe fn new(p: *mut u64) -> Self {
        Regs(p)
    }
    pub fn get(self, i: usize) -> u64 {
        assert!(i < 31);
        // SAFETY: within the frame (`new`).
        unsafe { self.0.add(i).read_volatile() }
    }
    pub fn set(self, i: usize, v: u64) {
        assert!(i < 31);
        // SAFETY: as `get`.
        unsafe { self.0.add(i).write_volatile(v) };
    }
}

// ---- a thread's life ----

/// Registers the calling thread as a started guest thread. For the main thread, which has run no
/// guest code yet. Returns its record.
pub fn adopt(prio: i32, core: i32, mask: u64) -> &'static Shared {
    let mut l = lock();
    let tid = l.new_thread(0, 0, 0, prio, core, mask).tid;
    let r = l.me(tid);
    r.started = true;
    r.entered = true;
    // SAFETY: a plain query of the calling thread.
    r.pt = unsafe { libc::pthread_self() };
    // SAFETY: as above.
    r.sys_tid = unsafe { libc::gettid() };
    let sh: *const Shared = r.sh();
    set_current(sh);
    // SAFETY: the calling thread's own record.
    unsafe { &*sh }
}

/// On a new guest thread: waits until it is started. It then goes on to guest code.
pub fn wait_start(me: &Shared) {
    let mut l = lock();
    while !l.me(me.tid).started {
        l.wait(&me.cv);
    }
    l.me(me.tid).entered = true;
}

/// StartThread.
pub fn start_thread(h: u32) -> u64 {
    let mut l = lock();
    let Some(t) = l.get_thread(h) else { return R_BAD_HANDLE };
    let r = l.me(t);
    r.started = true;
    r.sh().cv.signal();
    sync::note_runnable(&mut l, t);
    if let Some(me) = current().filter(|m| m.yield_pending.load(SeqCst)) {
        // This start holds its caller (service::request).
        let epoch = me.hand_epoch.load(SeqCst);
        let r = l.me(t);
        r.start_by = me.tid;
        r.start_epoch = epoch;
    }
    0
}

/// The calling guest thread ends. Nothing of its record may be used afterwards.
pub fn retire(me: &Shared) {
    let tid = me.tid;
    let mut l = lock();
    l.me(tid).exited = true;
    sync::handoff_changed(&mut l);
    sync::wake_sync_waiters(&mut l, Object::Thread(tid));
    set_current(std::ptr::null());
    if l.me(tid).closed {
        l.free_thread(tid);
    }
}

// ---- the SVCs ----

/// What an SVC leaves behind for the crash line and for the run of yields.
fn note_svc(me: &Shared, num: u32, lr: u64) {
    me.last_svc.store(num, SeqCst);
    me.last_lr.store(lr, SeqCst);
    let n = me.nsvc.fetch_add(1, SeqCst);
    me.svcs[(n & 7) as usize].store(num as u8, SeqCst);
}

/// Runs one SVC; false for a number that is not a thread or synchronization call. `life` answers
/// CreateThread and ExitThread; `gate` runs before a real sleep. Every SVC, of any number, comes
/// through here: it counts the thread's SVCs and ends its handoff.
pub fn svc(num: u32, regs: Regs, gate: impl FnOnce(), life: impl FnOnce(u32, Regs)) -> bool {
    let wake = matches!(num, 0x11 | 0x1B | 0x1D | 0x35);
    if let Some(me) = current() {
        note_svc(me, num, regs.get(30));
        me.in_wake_svc.store(wake, SeqCst);
    }
    let handled = if num == 0x08 || num == 0x0A {
        life(num, regs);
        true
    } else {
        dispatch(num, regs, gate)
    };
    let Some(me) = current() else { return handled };
    me.in_wake_svc.store(false, SeqCst);
    if me.yield_pending.load(SeqCst) {
        sync::yield_to_core_peers(me);
    }
    me.yield_pending.store(false, SeqCst);
    // For callers that do not go through the gate.
    if me.svc_state.load(SeqCst) & 1 == 0 && me.wake_ts_pending.swap(false, SeqCst) {
        me.hand_epoch_ns.store(now_ns(), SeqCst);
    }
    // The handoff is complete: threads this one made runnable no longer hold it.
    me.hand_epoch.fetch_add(1, SeqCst);
    handled
}

fn result_of(t: Option<Tid>) -> u64 {
    if t.is_some() { 0 } else { R_BAD_HANDLE }
}

fn dispatch(num: u32, regs: Regs, gate: impl FnOnce()) -> bool {
    let x = |i| regs.get(i);
    let w = |i| regs.get(i) as u32;
    let ret = |v| regs.set(0, v);
    match num {
        // StartThread(handle)
        0x09 => ret(start_thread(w(0))),
        // SleepThread(ns)
        0x0B => {
            let sig = std::array::from_fn(|i| x(19 + i));
            yields::sleep_thread(current(), x(0) as i64, &sig, gate);
        }
        // GetThreadPriority(_, handle) -> priority
        0x0C => {
            let l = lock();
            let t = l.get_thread(w(1));
            let prio = t.and_then(|t| l.rec(t)).map_or(0, |r| r.prio);
            ret(result_of(t));
            regs.set(1, prio as u64);
        }
        // SetThreadPriority(handle, priority)
        0x0D => {
            let mut l = lock();
            let t = l.get_thread(w(0));
            if let Some(r) = t.and_then(|t| l.rec_mut(t)) {
                r.prio = x(1) as i32;
            }
            ret(result_of(t));
        }
        // GetThreadCoreMask(_, _, handle) -> ideal core, mask
        0x0E => {
            let l = lock();
            let t = l.get_thread(w(2));
            let (core, mask) = t.and_then(|t| l.rec(t)).map_or((0, 0), |r| (r.core, r.mask));
            ret(result_of(t));
            regs.set(1, u64::from(core as u32));
            regs.set(2, mask);
        }
        // SetThreadCoreMask(handle, ideal core, mask)
        0x0F => {
            let mut l = lock();
            let t = l.get_thread(w(0));
            if let Some(r) = t.and_then(|t| l.rec_mut(t)) {
                (r.core, r.mask) = core_mask(r.core, r.mask, x(1) as i32, x(2));
            }
            ret(result_of(t));
        }
        // GetCurrentProcessorNumber
        0x10 => {
            let me = cur();
            let mut l = lock();
            let r = l.me(me.tid);
            // Never negative: a job system indexes per-core queues with it.
            let c = if r.core >= 0 { r.core as u32 } else if r.mask != 0 { r.mask.trailing_zeros() } else { 0 };
            ret(u64::from(c));
        }
        // SignalEvent, ClearEvent, ResetSignal
        0x11 | 0x12 | 0x17 => ret(sync::event_svc(num, w(0))),
        // CloseHandle
        0x16 => {
            sync::close_handle(w(0));
            ret(0);
        }
        // WaitSynchronization(_, handles, count, timeout) -> index
        0x18 => {
            let me = cur();
            let ns = yields::poll_wait_begin(me, x(3) as i64);
            let (r, index) = sync::wait_synchronization(me, x(1), x(2) as i32, ns);
            yields::poll_wait_end(me, x(3) as i64, r);
            ret(r);
            regs.set(1, index);
        }
        // CancelSynchronization(handle)
        0x19 => ret(sync::cancel_synchronization(w(0))),
        // ArbitrateLock(owner handle, address, tag)
        0x1A => ret(sync::arbitrate_lock(cur(), w(0), x(1), w(2))),
        // ArbitrateUnlock(address)
        0x1B => {
            sync::arbitrate_unlock(x(0));
            ret(0);
        }
        // WaitProcessWideKeyAtomic(lock address, key, tag, timeout)
        0x1C => {
            let me = cur();
            let timeout = x(3) as i64;
            let r = {
                let mut l = lock();
                let ns = yields::poll_wait_begin(me, timeout);
                sync::cv_wait(&mut l, me, x(0), x(1), w(2), ns)
            };
            yields::poll_wait_end(me, timeout, r);
            ret(r);
        }
        // SignalProcessWideKey(key, count)
        0x1D => {
            sync::cv_signal(x(0), x(1) as i32);
            ret(0);
        }
        // GetThreadId(_, handle)
        0x25 => {
            let l = lock();
            let t = l.get_thread(w(1));
            ret(result_of(t));
            regs.set(1, t.map_or(0, Tid::id));
        }
        // SetThreadActivity(handle, paused)
        0x32 => ret(pause::set_activity(cur(), w(0), x(1) as i32 == 1)),
        // GetThreadContext3(out, handle)
        0x33 => ret(pause::get_context(x(0), w(1))),
        // WaitForAddress(address, type, value, timeout)
        0x34 => {
            let me = cur();
            let (addr, timeout) = (x(0), x(3) as i64);
            let mut l = lock();
            if !sync::address_allows(addr, w(1), x(2)) {
                ret(R_BAD_STATE);
                return true;
            }
            l.me(me.tid).waddr = addr;
            let ns = yields::poll_wait_begin(me, timeout);
            let r = sync::block(&mut l, me, Wait::Address, ns);
            drop(l);
            yields::poll_wait_end(me, timeout, r);
            ret(r);
        }
        // SignalToAddress(address, type, value, count)
        0x35 => ret(sync::signal_address(x(0), w(1), x(2) as i32, x(3) as i32)),
        // CreateEvent -> write end, read end
        0x45 => {
            let (wr, rd) = sync::create_event();
            ret(0);
            regs.set(1, u64::from(wr));
            regs.set(2, u64::from(rd));
        }
        _ => return false,
    }
    true
}

/// SetThreadCoreMask's new ideal core and mask. Core -2 is the process's default (core 0, mask of
/// that core alone), -1 and -3 keep the ideal core. When the ideal core is not in the mask it moves
/// to the mask's lowest core, as on Horizon: a job system with per-core queues goes by it.
pub fn core_mask(core: i32, mask: u64, ideal: i32, new_mask: u64) -> (i32, u64) {
    let (mut core, mut mask) = (core, mask);
    if ideal >= 0 {
        core = ideal;
    }
    if ideal == -2 {
        (core, mask) = (0, 1);
    } else if new_mask != 0 {
        mask = new_mask;
    }
    if mask != 0 && (core < 0 || mask.wrapping_shr(core as u32) & 1 == 0) {
        core = mask.trailing_zeros() as i32;
    }
    (core, mask)
}
