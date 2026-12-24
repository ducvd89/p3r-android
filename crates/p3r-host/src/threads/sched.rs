//! The scheduler's state: thread records, the handle table and the events, all behind one lock, and
//! the primitives every wait and wake goes through.
//!
//! One pthread mutex (`G`) guards everything in [`Sched`]. A [`Locked`] guard is the only way to it,
//! and a condition wait takes the guard by `&mut`, so nothing borrowed from the state can be kept
//! across a wait: it is looked up again. Threads refer to each other by [`Tid`], which stops matching
//! when the record is freed, so a stale reference is never followed.

use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering::SeqCst};

use super::pause::{HzContext, NativeCtx};
use super::yields::YieldState;

pub const R_TIMEOUT: u64 = 0xEA01;
pub const R_CANCELLED: u64 = 0xEC01;
pub const R_BAD_HANDLE: u64 = 0xE401;
pub const R_BAD_STATE: u64 = 0xFA01;
/// Set in a lock word while threads wait for it.
pub const WAITERS_BIT: u32 = 0x4000_0000;
pub const H_CUR_THREAD: u32 = 0xFFFF_8000;
pub const MAX_H: usize = 4096;
const H_BASE: u32 = 0x1000;
/// The handle of the first thread registered, which is the game's main thread.
pub const MAIN_HANDLE: u32 = 0x1001;
/// The first thread ID. Never 0: 0 is the owner word of an unlocked SDK mutex.
pub const FIRST_ID: u64 = 0x51;

pub fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plain clock read into a local.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

pub fn nanosleep(ns: u64) {
    let t = libc::timespec { tv_sec: (ns / 1_000_000_000) as _, tv_nsec: (ns % 1_000_000_000) as _ };
    // SAFETY: the request is a local; the remainder is not asked for.
    unsafe { libc::nanosleep(&t, ptr::null_mut()) };
}

/// The monotonic time `ns` from now. Every timed wait is on this clock: Android's wall clock is set
/// while a game runs, and a wall-clock deadline then comes hours late.
fn deadline(ns: i64) -> libc::timespec {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plain clock read into a local.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec = t.tv_sec.saturating_add(ns / 1_000_000_000);
    t.tv_nsec += ns % 1_000_000_000;
    if t.tv_nsec >= 1_000_000_000 {
        t.tv_sec = t.tv_sec.saturating_add(1);
        t.tv_nsec -= 1_000_000_000;
    }
    t
}

/// A pthread condition variable on the monotonic clock. It must not move after [`Cond::init`].
pub struct Cond(UnsafeCell<libc::pthread_cond_t>);
// SAFETY: pthread condition variables are made to be shared between threads.
unsafe impl Sync for Cond {}

impl Cond {
    pub const fn new() -> Self {
        Cond(UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER))
    }

    /// Puts the variable on the monotonic clock; call it once, where it will stay, before any use.
    pub fn init(&self) {
        // SAFETY: nobody uses the variable yet; the attribute is a local initialized before use.
        unsafe {
            let mut a: libc::pthread_condattr_t = std::mem::zeroed();
            libc::pthread_condattr_init(&mut a);
            libc::pthread_condattr_setclock(&mut a, libc::CLOCK_MONOTONIC);
            libc::pthread_cond_init(self.0.get(), &a);
            libc::pthread_condattr_destroy(&mut a);
        }
    }

    pub fn signal(&self) {
        // SAFETY: an initialized condition variable.
        unsafe { libc::pthread_cond_signal(self.0.get()) };
    }

    pub fn broadcast(&self) {
        // SAFETY: as above.
        unsafe { libc::pthread_cond_broadcast(self.0.get()) };
    }

    fn destroy(&self) {
        // SAFETY: called for a record nobody can reach any more.
        unsafe { libc::pthread_cond_destroy(self.0.get()) };
    }
}

/// A thread's identity: its ID (never reused) under its slot in the table. 0 is no thread.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Tid(pub u64);

impl Tid {
    pub const NONE: Tid = Tid(0);
    fn new(slot: usize, id: u64) -> Tid {
        Tid((slot as u64) << 48 | id)
    }
    pub fn slot(self) -> usize {
        (self.0 >> 48) as usize
    }
    pub fn id(self) -> u64 {
        self.0 & 0xFFFF_FFFF_FFFF
    }
    pub fn some(self) -> Option<Tid> {
        (self.0 != 0).then_some(self)
    }
}

/// What a thread reads or writes of a record without the lock.
pub struct Shared {
    pub tid: Tid,
    pub handle: u32,
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,

    // ---- the SVC gate and pausing ----
    /// The gate frame of the SVC the thread is in, null outside one.
    pub svc_regs: AtomicPtr<u64>,
    pub svc_pc: AtomicU64,
    /// The guest's x18 at SVC entry (the frame's x18 is the host's).
    pub svc_x18: AtomicU64,
    /// Bit 0: inside an SVC. Bit 1: a pause was asked for. The SVC's exit clears bit 0 with one
    /// compare-and-swap when bit 1 is clear and takes the lock otherwise, so a thread that a pauser
    /// counted as stopped inside an SVC cannot leave it without the lock.
    pub svc_state: AtomicU32,
    pub pause_req: AtomicBool,

    // ---- same-core handoffs ----
    /// Inside a timed sleep: not runnable.
    pub sleeping: AtomicBool,
    /// Counts this thread's SVCs. Threads it makes runnable belong to the current count.
    pub hand_epoch: AtomicU64,
    /// Whether the record lists a handoff, so that sleeping need not take the lock to see.
    pub in_handoff: AtomicBool,
    /// This thread woke a higher-priority thread of its core: hand off before returning to the guest.
    pub yield_pending: AtomicBool,

    // ---- the save-mount wait (see `service::save_request`) ----
    pub wake_by: AtomicU64,
    pub svc_gen: AtomicU64,
    pub hand_epoch_ns: AtomicU64,
    pub in_wake_svc: AtomicBool,
    pub wake_ts_pending: AtomicBool,

    /// Until about when this thread waits in a run of yields or a spin wait: not busy before then.
    pub ypoll_until: AtomicU64,
    /// The thread's `dm_host_work` counter: not 0 while it is in host GPU work or on a host lock.
    pub host_work: AtomicPtr<AtomicI32>,

    // ---- for the crash line and the dump ----
    pub last_svc: AtomicU32,
    pub last_lr: AtomicU64,
    pub svcs: [AtomicU8; 8],
    pub nsvc: AtomicU64,

    /// The thread's yield and spin wait state; touched by the thread itself only.
    yields: UnsafeCell<YieldState>,
    /// Signalled when the thread's wait ends, and when it is started.
    pub cv: Cond,
    /// Signalled when a pause ends.
    pub pcv: Cond,
}
// SAFETY: every field is atomic, immutable or a pthread object, but `yields`, which only the owning
// thread touches (`yields_mut`).
unsafe impl Sync for Shared {}
// SAFETY: as above.
unsafe impl Send for Shared {}

impl Shared {
    /// # Safety
    /// Only on the thread this record belongs to, with no other borrow of its yield state alive.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn yields_mut(&self) -> &mut YieldState {
        &mut *self.yields.get()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Wait {
    #[default]
    None,
    Mutex,
    CondVar,
    Address,
    Sync,
}

/// A record's part that the lock guards.
pub struct Rec {
    pub tid: Tid,
    sh: *mut Shared,
    pub prio: i32,
    pub core: i32,
    pub mask: u64,
    pub started: bool,
    /// Its pthread has been dispatched and goes on to guest code.
    pub entered: bool,
    pub exited: bool,
    pub cancel: bool,
    /// Its handle was closed: the record is freed once this holds together with `exited`.
    pub closed: bool,
    /// A guest thread the host created for itself: it waits in host code and is not one of the game's.
    pub host_owned: bool,
    pub pt: libc::pthread_t,
    pub sys_tid: i32,

    // ---- the current wait ----
    pub wait: Wait,
    pub woke: bool,
    pub waddr: u64,
    pub wkey: u64,
    pub wtag: u32,
    pub wres: u64,
    /// Order of arrival: at equal priority the first to wait is the first woken, as on Horizon.
    pub wseq: u64,
    /// WaitSynchronization's handle array (guest memory) while the thread waits on it.
    pub whs: u64,
    pub whn: i32,
    pub wait_since: u64,
    pub wait_ns: i64,

    // ---- same-core handoffs ----
    /// The handoffs this thread was made runnable for (its waker's, then those the waker was part
    /// of), until it blocks.
    pub hand: [(Tid, u64); 4],
    pub nhand: usize,
    /// The lower-priority thread of this core whose StartThread holds for this thread, and that handoff.
    pub start_by: Tid,
    pub start_epoch: u64,
    pub wake_epoch: u64,
    pub wake_svc_gen: u64,
    pub wake_in_svc: bool,

    // ---- native waits and pausing ----
    pub native_wait: u32,
    pub nat: NativeCtx,
    pub paused: bool,
    /// `ctx` holds the registers of a thread stopped in the pause signal's handler.
    pub ctx_ok: bool,
    pub ctx: HzContext,
}

impl Rec {
    /// The record's shared part. It lives as long as the record.
    pub fn sh(&self) -> &Shared {
        // SAFETY: allocated with the record and freed with it, under the lock that `&self` comes from.
        unsafe { &*self.sh }
    }

    /// Whether the thread counts as holding its core: woken counts at once, before its pthread runs.
    /// Host GPU work and contended host locks do not occupy a guest core.
    pub fn runnable(&self) -> bool {
        let sh = self.sh();
        if self.wait != Wait::None || sh.sleeping.load(SeqCst) || self.native_wait > 0 || sh.pause_req.load(SeqCst) {
            return false;
        }
        let w = sh.host_work.load(SeqCst);
        // SAFETY: the counter is the live thread's own thread-local, registered when it started; an
        // exited thread is not asked.
        w.is_null() || self.exited || unsafe { (*w).load(SeqCst) } == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    Free,
    Thread(Tid),
    EventR(u32),
    EventW(u32),
}

/// What a WaitSynchronization waiter can be waiting for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Object {
    Thread(Tid),
    Event(u32),
}

impl Handle {
    pub fn object(self) -> Option<Object> {
        match self {
            Handle::Free => None,
            Handle::Thread(t) => Some(Object::Thread(t)),
            Handle::EventR(e) | Handle::EventW(e) => Some(Object::Event(e)),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Event {
    pub signaled: bool,
    /// Open handles; 0 is a free slot.
    pub refs: u32,
}

/// A service-layer SystemEvent: the guest object's address and its kernel event's write end.
#[derive(Clone, Copy)]
pub struct Binding {
    pub ev: u64,
    pub wh: u32,
    /// The binding's lifetime: not reused when the address or the handle is.
    pub id: u64,
}

pub const MAX_BINDINGS: usize = 512;

pub struct Sched {
    handles: [Handle; MAX_H],
    pub threads: Vec<Option<Box<Rec>>>,
    pub events: Vec<Event>,
    next_id: u64,
    wseq: u64,
    pub handoff_waiters: u32,
    /// Removed with the handle: a SystemEvent destroyed and made again at the same address gets a new
    /// kernel event.
    pub bindings: Vec<Binding>,
    pub next_binding: u64,
}

impl Sched {
    const fn new() -> Self {
        Sched {
            handles: [Handle::Free; MAX_H],
            threads: Vec::new(),
            events: Vec::new(),
            next_id: FIRST_ID,
            wseq: 0,
            handoff_waiters: 0,
            bindings: Vec::new(),
            next_binding: 1,
        }
    }

    // ---- threads ----

    pub fn rec(&self, t: Tid) -> Option<&Rec> {
        self.threads.get(t.slot())?.as_deref().filter(|r| r.tid == t)
    }

    pub fn rec_mut(&mut self, t: Tid) -> Option<&mut Rec> {
        self.threads.get_mut(t.slot())?.as_deref_mut().filter(|r| r.tid == t)
    }

    /// The record of the calling thread, or of one the caller knows to be live.
    pub fn me(&mut self, t: Tid) -> &mut Rec {
        match self.rec_mut(t) {
            Some(r) => r,
            None => die!("guest thread record {:#x} is gone", t.id()),
        }
    }

    pub fn records(&self) -> impl Iterator<Item = &Rec> {
        self.threads.iter().filter_map(Option::as_deref)
    }

    pub fn threads_made(&self) -> u64 {
        self.next_id - FIRST_ID
    }

    /// Makes a record with its handle. The thread is not started.
    pub fn new_thread(&mut self, entry: u64, arg: u64, stack_top: u64, prio: i32, core: i32, mask: u64) -> &Rec {
        let slot = self.threads.iter().position(Option::is_none).unwrap_or_else(|| {
            self.threads.push(None);
            self.threads.len() - 1
        });
        let id = self.next_id;
        self.next_id += 1;
        let tid = Tid::new(slot, id);
        let handle = self.new_handle(Handle::Thread(tid));
        let sh = Box::into_raw(Box::new(Shared {
            tid,
            handle,
            entry,
            arg,
            stack_top,
            svc_regs: AtomicPtr::new(ptr::null_mut()),
            svc_pc: AtomicU64::new(0),
            svc_x18: AtomicU64::new(0),
            svc_state: AtomicU32::new(0),
            pause_req: AtomicBool::new(false),
            sleeping: AtomicBool::new(false),
            hand_epoch: AtomicU64::new(0),
            in_handoff: AtomicBool::new(false),
            yield_pending: AtomicBool::new(false),
            wake_by: AtomicU64::new(0),
            svc_gen: AtomicU64::new(0),
            hand_epoch_ns: AtomicU64::new(0),
            in_wake_svc: AtomicBool::new(false),
            wake_ts_pending: AtomicBool::new(false),
            ypoll_until: AtomicU64::new(0),
            host_work: AtomicPtr::new(ptr::null_mut()),
            last_svc: AtomicU32::new(0),
            last_lr: AtomicU64::new(0),
            svcs: [const { AtomicU8::new(0) }; 8],
            nsvc: AtomicU64::new(0),
            yields: UnsafeCell::new(YieldState::new()),
            cv: Cond::new(),
            pcv: Cond::new(),
        }));
        // SAFETY: just allocated; the condition variables stay at this address until freed.
        unsafe {
            (*sh).cv.init();
            (*sh).pcv.init();
        }
        self.threads[slot].insert(Box::new(Rec {
            tid,
            sh,
            prio,
            core,
            mask,
            started: false,
            entered: false,
            exited: false,
            cancel: false,
            closed: false,
            host_owned: false,
            pt: 0,
            sys_tid: 0,
            wait: Wait::None,
            woke: false,
            waddr: 0,
            wkey: 0,
            wtag: 0,
            wres: 0,
            wseq: 0,
            whs: 0,
            whn: 0,
            wait_since: 0,
            wait_ns: 0,
            hand: [(Tid::NONE, 0); 4],
            nhand: 0,
            start_by: Tid::NONE,
            start_epoch: 0,
            wake_epoch: 0,
            wake_svc_gen: 0,
            wake_in_svc: false,
            native_wait: 0,
            nat: NativeCtx::default(),
            paused: false,
            ctx_ok: false,
            ctx: HzContext::default(),
        }))
    }

    /// Frees an exited thread whose handle is closed. References to it elsewhere stop matching.
    pub fn free_thread(&mut self, t: Tid) {
        if self.rec(t).is_none() {
            return;
        }
        if let Some(r) = self.threads[t.slot()].take() {
            // SAFETY: the record was the only owner; nobody waits on an exited thread's condition
            // variables, and every other reference goes through `rec`, which no longer finds it.
            unsafe {
                (*r.sh).cv.destroy();
                (*r.sh).pcv.destroy();
                drop(Box::from_raw(r.sh));
            }
        }
    }

    // ---- handles ----

    pub fn new_handle(&mut self, h: Handle) -> u32 {
        for i in 1..MAX_H {
            if self.handles[i] == Handle::Free {
                self.handles[i] = h;
                return H_BASE + i as u32;
            }
        }
        die!("handle table full")
    }

    fn index(h: u32) -> Option<usize> {
        let i = h.wrapping_sub(H_BASE) as usize;
        (i > 0 && i < MAX_H).then_some(i)
    }

    /// What the handle names; `Free` for one that names nothing.
    pub fn handle(&self, h: u32) -> Handle {
        Self::index(h).map_or(Handle::Free, |i| self.handles[i])
    }

    pub fn set_handle(&mut self, h: u32, v: Handle) {
        if let Some(i) = Self::index(h) {
            self.handles[i] = v;
        }
    }

    pub fn handles_used(&self) -> usize {
        self.handles.iter().filter(|&&h| h != Handle::Free).count()
    }

    /// The thread a handle names, the calling one for the pseudo handle.
    pub fn peek_thread(&self, h: u32) -> Option<Tid> {
        if h == H_CUR_THREAD {
            return current().map(|c| c.tid);
        }
        match self.handle(h) {
            Handle::Thread(t) => Some(t),
            _ => None,
        }
    }

    /// As `peek_thread`, and says so: a wrong handle is a real error.
    pub fn get_thread(&self, h: u32) -> Option<Tid> {
        let t = self.peek_thread(h);
        if t.is_none() {
            log!("invalid handle {h:#x} (wanted a thread)");
        }
        t
    }

    pub fn event_w(&self, h: u32) -> Option<u32> {
        match self.handle(h) {
            Handle::EventW(e) => Some(e),
            _ => None,
        }
    }

    pub fn event_r(&self, h: u32) -> Option<u32> {
        match self.handle(h) {
            Handle::EventR(e) => Some(e),
            _ => None,
        }
    }

    pub fn new_event_slot(&mut self, refs: u32) -> u32 {
        let e = Event { signaled: false, refs };
        match self.events.iter().position(|e| e.refs == 0) {
            Some(i) => {
                self.events[i] = e;
                i as u32
            }
            None => {
                self.events.push(e);
                self.events.len() as u32 - 1
            }
        }
    }

    pub fn next_wseq(&mut self) -> u64 {
        self.wseq += 1;
        self.wseq
    }
}

struct Global {
    m: UnsafeCell<libc::pthread_mutex_t>,
    s: UnsafeCell<Sched>,
}
// SAFETY: `s` is only reached through a `Locked`, which holds `m`.
unsafe impl Sync for Global {}

static G: Global = Global { m: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER), s: UnsafeCell::new(Sched::new()) };

/// The lock, held. Not `Send`: it is unlocked on the thread that took it.
pub struct Locked(PhantomData<*mut ()>);

/// A pthread mutex, not std's: the pause signal's handler takes it.
pub fn lock() -> Locked {
    // SAFETY: a statically initialized mutex.
    unsafe { libc::pthread_mutex_lock(G.m.get()) };
    Locked(PhantomData)
}

/// The lock if it can be had within `ns`: for a dump of a process that may be stuck holding it.
pub fn try_lock_for(ns: u64) -> Option<Locked> {
    let until = now_ns() + ns;
    loop {
        // SAFETY: as `lock`.
        if unsafe { libc::pthread_mutex_trylock(G.m.get()) } == 0 {
            return Some(Locked(PhantomData));
        }
        if now_ns() >= until {
            return None;
        }
        nanosleep(100_000);
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: this guard holds the mutex.
        unsafe { libc::pthread_mutex_unlock(G.m.get()) };
    }
}

impl Deref for Locked {
    type Target = Sched;
    fn deref(&self) -> &Sched {
        // SAFETY: the mutex is held.
        unsafe { &*G.s.get() }
    }
}

impl DerefMut for Locked {
    fn deref_mut(&mut self) -> &mut Sched {
        // SAFETY: the mutex is held, and `&mut self` makes this the only borrow.
        unsafe { &mut *G.s.get() }
    }
}

impl Locked {
    pub fn wait(&mut self, cv: &Cond) {
        // SAFETY: the mutex is held; the variable is initialized.
        unsafe { libc::pthread_cond_wait(cv.0.get(), G.m.get()) };
    }

    /// True when the time ran out.
    pub fn wait_until(&mut self, cv: &Cond, until: &libc::timespec) -> bool {
        // SAFETY: as `wait`.
        unsafe { libc::pthread_cond_timedwait(cv.0.get(), G.m.get(), until) == libc::ETIMEDOUT }
    }

    /// True when the time ran out.
    pub fn wait_for(&mut self, cv: &Cond, ns: i64) -> bool {
        let d = deadline(ns);
        self.wait_until(cv, &d)
    }
}

/// The deadline of a wait of `ns` from now.
pub fn deadline_in(ns: i64) -> libc::timespec {
    deadline(ns)
}

/// The state without the lock, for a dump of a process stuck holding it.
///
/// # Safety
/// Only to report a failure: what is read may be changing.
pub unsafe fn peek_unlocked() -> &'static Sched {
    &*G.s.get()
}

// ---- the calling thread ----

/// The pthread key that holds a guest thread's record, plus 1; 0 before it is made.
static KEY: AtomicI32 = AtomicI32::new(0);

/// Makes the key. Call before the first guest thread is registered.
pub fn init_key() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut k: libc::pthread_key_t = 0;
        // SAFETY: the output is a local; no destructor.
        if unsafe { libc::pthread_key_create(&mut k, None) } != 0 {
            die!("cannot create the guest thread key");
        }
        KEY.store(k as i32 + 1, SeqCst);
    });
}

/// The calling thread's record; `None` on a host thread. Safe to call from a signal handler.
pub fn current() -> Option<&'static Shared> {
    let k = KEY.load(SeqCst);
    if k == 0 {
        return None;
    }
    // SAFETY: a key made by `init_key`. The value is null or this thread's own record, which is freed
    // only after the thread has exited and cleared it.
    unsafe { (libc::pthread_getspecific((k - 1) as libc::pthread_key_t) as *const Shared).as_ref() }
}

pub fn set_current(sh: *const Shared) {
    let k = KEY.load(SeqCst);
    // SAFETY: a key made by `init_key`.
    unsafe { libc::pthread_setspecific((k - 1) as libc::pthread_key_t, sh.cast()) };
}

/// The calling guest thread, for a call only a guest thread may make.
pub fn cur() -> &'static Shared {
    match current() {
        Some(c) => c,
        None => die!("thread SVC called from a non-guest thread"),
    }
}
