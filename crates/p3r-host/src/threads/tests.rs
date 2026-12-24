//! Real threads through the scheduler, on the phone. The "userland" here is what the SDK does around
//! the SVCs: a lock word taken with a compare-and-swap, the kernel only when contended.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use super::sched::*;
use super::svc::{self, Regs};
use super::{events, pause, service, sync, yields};

// No thread_local! here: on Android its first access allocates, and the pause handler must not.

/// The key and lock word of the wait being watched, and what was read from them at its release.
static WATCH_KEY: AtomicU64 = AtomicU64::new(0);
static WATCH_WORD: AtomicU64 = AtomicU64::new(0);
static SEEN_KEY: AtomicU32 = AtomicU32::new(9);
static SEEN_WORD: AtomicU32 = AtomicU32::new(9);
static IN_GUEST_KEY: AtomicI32 = AtomicI32::new(0);

/// Called by `cv_wait`, under the lock, between releasing the mutex and waiting.
pub fn after_release(waited: u64) {
    if WATCH_KEY.load(SeqCst) == waited {
        SEEN_KEY.store(sync::ld32(waited), SeqCst);
        SEEN_WORD.store(sync::ld32(WATCH_WORD.load(SeqCst)), SeqCst);
    }
}

/// Marks the calling thread as running guest code, or not: what the pause handler asks.
fn set_in_guest(on: bool) {
    // SAFETY: a key made by `setup`.
    unsafe { libc::pthread_setspecific(IN_GUEST_KEY.load(SeqCst), usize::from(on) as *const _) };
}

fn in_guest(_pc: u64) -> bool {
    // SAFETY: as above; reading does not allocate.
    !unsafe { libc::pthread_getspecific(IN_GUEST_KEY.load(SeqCst)) }.is_null()
}

fn setup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        init_key();
        let mut k = 0;
        // SAFETY: the output is a local; no destructor.
        assert_eq!(unsafe { libc::pthread_key_create(&mut k, None) }, 0);
        IN_GUEST_KEY.store(k, SeqCst);
        sync::set_handoff_notify(true);
        pause::install(in_guest);
    });
}

/// An SVC without the gate.
fn raw_call(num: u32, r: &mut [u64]) {
    // SAFETY: at least 31 registers that live through the call.
    let regs = unsafe { Regs::new(r.as_mut_ptr()) };
    assert!(svc::svc(num, regs, || {}, |_, _| panic!("no thread creation here")), "svc {num:#x}");
}

/// An SVC as the gate makes it on a guest thread.
fn call(num: u32, args: &[u64]) -> [u64; 100] {
    let mut r = [0u64; 100];
    r[..args.len()].copy_from_slice(args);
    let me = current();
    if let Some(me) = me {
        pause::svc_enter(me, r.as_mut_ptr(), 0x77);
    }
    raw_call(num, &mut r);
    if let Some(me) = me {
        pause::svc_leave(me);
    }
    r
}

struct Guest {
    handle: u32,
    tid: Tid,
    join: std::thread::JoinHandle<()>,
}

impl Guest {
    fn join(self) {
        self.join.join().unwrap();
    }
}

/// A host pthread registered as a started guest thread.
fn guest(prio: i32, core: i32, mask: u64, f: impl FnOnce(&'static Shared) + Send + 'static) -> Guest {
    setup();
    let (tx, rx) = std::sync::mpsc::channel();
    let join = std::thread::spawn(move || {
        let me = svc::adopt(prio, core, mask);
        tx.send((me.handle, me.tid)).unwrap();
        f(me);
        svc::retire(me);
    });
    let (handle, tid) = rx.recv().unwrap();
    Guest { handle, tid, join }
}

/// A guest thread on all cores, so that no handoff holds anyone.
fn any_core(prio: i32, f: impl FnOnce(&'static Shared) + Send + 'static) -> Guest {
    guest(prio, 0, 7, f)
}

/// What every thread is doing, for a stall.
fn state() {
    let Some(l) = try_lock_for(2_000_000_000) else { return eprintln!("the scheduler lock is stuck") };
    for r in l.records().filter(|r| !r.exited) {
        let sh = r.sh();
        eprintln!(
            "{:#x} wait {} addr {:#x}={:#x} prio {} core {} hand {} in_handoff {} paused {} pause_req {} svc_state {} last svc {:#x} nsvc {} sleeping {} sys {}",
            sh.handle,
            r.wait as u32,
            r.waddr,
            if r.waddr != 0 && r.wait != Wait::Sync { sync::ld32(r.waddr) } else { 0 },
            r.prio,
            r.core,
            r.nhand,
            sh.in_handoff.load(SeqCst),
            r.paused,
            sh.pause_req.load(SeqCst),
            sh.svc_state.load(SeqCst),
            sh.last_svc.load(SeqCst),
            sh.nsvc.load(SeqCst),
            sh.sleeping.load(SeqCst),
            r.sys_tid,
        );
    }
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        if t0.elapsed() >= Duration::from_secs(20) {
            state();
            panic!("stalled: {what}");
        }
        std::thread::sleep(Duration::from_micros(50));
    }
}

fn waiting(t: Tid, w: Wait) {
    until("a wait", || lock().rec(t).is_some_and(|r| r.wait == w));
}

/// Guest memory: words with stable addresses.
fn words<const N: usize>() -> (Arc<[AtomicU32; N]>, [u64; N]) {
    let w: Arc<[AtomicU32; N]> = Arc::new(std::array::from_fn(|_| AtomicU32::new(0)));
    let a = std::array::from_fn(|i| w[i].as_ptr() as u64);
    (w, a)
}

/// nn::os's lock of a mutex word.
fn mutex_lock(word: &AtomicU32, me: &Shared) {
    let addr = word.as_ptr() as u64;
    loop {
        let v = word.load(SeqCst);
        if v == 0 {
            if word.compare_exchange(0, me.handle, SeqCst, SeqCst).is_ok() {
                return;
            }
            continue;
        }
        if v & WAITERS_BIT == 0 && word.compare_exchange(v, v | WAITERS_BIT, SeqCst, SeqCst).is_err() {
            continue;
        }
        call(0x1A, &[u64::from(v & !WAITERS_BIT), addr, u64::from(me.handle)]);
        if word.load(SeqCst) & !WAITERS_BIT == me.handle {
            return;
        }
    }
}

fn mutex_unlock(word: &AtomicU32, me: &Shared) {
    if word.compare_exchange(me.handle, 0, SeqCst, SeqCst).is_err() {
        call(0x1B, &[word.as_ptr() as u64]);
    }
}

fn cv_wait(word: &AtomicU32, key: &AtomicU32, me: &Shared, ns: i64) -> u64 {
    let r = call(0x1C, &[word.as_ptr() as u64, key.as_ptr() as u64, u64::from(me.handle), ns as u64])[0];
    if r != 0 {
        mutex_lock(word, me);
    }
    assert_eq!(word.load(SeqCst) & !WAITERS_BIT, me.handle, "back from the wait without the lock");
    r
}

/// The SDK issues the SVC only when the key says somebody waits.
fn cv_signal(key: &AtomicU32, n: i32) {
    if key.load(SeqCst) != 0 {
        call(0x1D, &[key.as_ptr() as u64, n as u64]);
    }
}

// ---- pure rules ----

#[test]
fn core_masks_move_the_ideal_core_into_the_mask() {
    assert_eq!(svc::core_mask(0, 1, 2, 4), (2, 4));
    assert_eq!(svc::core_mask(0, 1, -2, 6), (0, 1));
    assert_eq!(svc::core_mask(0, 1, -3, 6), (1, 6));
    assert_eq!(svc::core_mask(2, 4, -1, 7), (2, 7));
    assert_eq!(svc::core_mask(1, 2, 0, 4), (2, 4));
}

#[test]
fn signal_and_modify_values() {
    // count <= 0: two below with waiters, one above without.
    assert_eq!(sync::modified_by_waiters(5, 0, 3), 3);
    assert_eq!(sync::modified_by_waiters(5, -1, 0), 6);
    assert_eq!(sync::modified_by_waiters(5, 2, 0), 6);
    assert_eq!(sync::modified_by_waiters(5, 2, 2), 4);
    assert_eq!(sync::modified_by_waiters(5, 2, 3), 5);
}

#[test]
fn backoff_starts_after_two_ms() {
    assert_eq!(yields::backoff_ns(1_999_999), 0);
    assert_eq!(yields::backoff_ns(2_000_000), 250_000);
    assert_eq!(yields::backoff_ns(u64::MAX), 250_000);
}

// ---- mutexes ----

#[test]
fn a_lock_goes_by_priority_then_arrival() {
    let (w, _) = words::<1>();
    let order = Arc::new(Mutex::new(Vec::new()));
    let go = Arc::new(AtomicBool::new(false));
    let (w2, go2) = (w.clone(), go.clone());
    let holder = any_core(44, move |me| {
        mutex_lock(&w2[0], me);
        until("release", || go2.load(SeqCst));
        mutex_unlock(&w2[0], me);
    });
    until("held", || w[0].load(SeqCst) != 0);
    let mut waiters = Vec::new();
    for (name, prio) in [("a50", 50), ("b30", 30), ("c40", 40), ("d30", 30)] {
        let (w2, order) = (w.clone(), order.clone());
        let g = any_core(prio, move |me| {
            mutex_lock(&w2[0], me);
            order.lock().unwrap().push(name);
            mutex_unlock(&w2[0], me);
        });
        waiting(g.tid, Wait::Mutex);
        waiters.push(g);
    }
    assert_ne!(w[0].load(SeqCst) & WAITERS_BIT, 0);
    go.store(true, SeqCst);
    holder.join();
    waiters.into_iter().for_each(Guest::join);
    assert_eq!(*order.lock().unwrap(), ["b30", "d30", "c40", "a50"]);
    assert_eq!(w[0].load(SeqCst), 0);
}

#[test]
fn a_lock_that_changed_hands_returns_at_once() {
    let (w, a) = words::<1>();
    w[0].store(7, SeqCst); // no waiters bit: the SVC must not wait
    any_core(44, move |me| {
        let r = call(0x1A, &[7, a[0], u64::from(me.handle)]);
        assert_eq!(r[0], 0);
    })
    .join();
}

// ---- condition variables ----

#[test]
fn the_key_is_set_before_the_mutex_is_released() {
    let (w, a) = words::<2>();
    let w2 = w.clone();
    any_core(44, move |me| {
        mutex_lock(&w2[0], me);
        WATCH_WORD.store(a[0], SeqCst);
        WATCH_KEY.store(a[1], SeqCst);
        assert_eq!(cv_wait(&w2[0], &w2[1], me, 1_000_000), R_TIMEOUT);
        WATCH_KEY.store(0, SeqCst);
        assert_eq!((SEEN_KEY.load(SeqCst), SEEN_WORD.load(SeqCst)), (1, 0), "key, lock word at the release");
        mutex_unlock(&w2[0], me);
    })
    .join();
}

#[test]
fn condvar_signal_order_count_and_key() {
    let (w, _) = words::<2>();
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut gs = Vec::new();
    for prio in [45, 30, 40] {
        let (w2, order) = (w.clone(), order.clone());
        let g = any_core(prio, move |me| {
            mutex_lock(&w2[0], me);
            assert_eq!(cv_wait(&w2[0], &w2[1], me, -1), 0);
            order.lock().unwrap().push(prio);
            mutex_unlock(&w2[0], me);
        });
        waiting(g.tid, Wait::CondVar);
        gs.push(g);
    }
    let w2 = w.clone();
    any_core(44, move |me| {
        mutex_lock(&w2[0], me);
        cv_signal(&w2[1], 1);
        assert_eq!(w2[1].load(SeqCst), 1, "two still wait");
        // The woken one is now a waiter of the mutex we hold.
        assert_ne!(w2[0].load(SeqCst) & WAITERS_BIT, 0);
        cv_signal(&w2[1], 0);
        assert_eq!(w2[1].load(SeqCst), 0);
        mutex_unlock(&w2[0], me);
    })
    .join();
    gs.into_iter().for_each(Guest::join);
    assert_eq!(*order.lock().unwrap(), [30, 40, 45]);
}

#[test]
fn timed_waits_near_zero_and_very_long() {
    let (w, a) = words::<3>();
    let w2 = w.clone();
    let g = any_core(44, move |me| {
        for ns in [0, 1, 100, 19_999, 20_000, 2_000_000] {
            mutex_lock(&w2[0], me);
            let t0 = now_ns();
            assert_eq!(cv_wait(&w2[0], &w2[1], me, ns), R_TIMEOUT, "{ns}");
            assert!(ns < 2_000_000 || now_ns() - t0 >= ns as u64);
            mutex_unlock(&w2[0], me);
            assert_eq!(call(0x34, &[a[2], 2, 0, ns as u64])[0], R_TIMEOUT, "{ns}");
        }
        for ns in [i64::MAX, i64::MAX / 2] {
            mutex_lock(&w2[0], me);
            assert_eq!(cv_wait(&w2[0], &w2[1], me, ns), 0, "{ns}");
            mutex_unlock(&w2[0], me);
        }
    });
    let w3 = w.clone();
    let s = any_core(44, move |me| {
        for _ in 0..2 {
            waiting(g.tid, Wait::CondVar);
            until("long wait", || lock().rec(g.tid).is_some_and(|r| r.wait == Wait::CondVar && r.wait_ns > 1 << 40));
            let seq = lock().rec(g.tid).map_or(0, |r| r.wseq);
            std::thread::sleep(Duration::from_millis(5));
            mutex_lock(&w3[0], me);
            cv_signal(&w3[1], -1);
            mutex_unlock(&w3[0], me);
            // Or already in its next wait.
            until("woken", || lock().rec(g.tid).is_none_or(|r| r.wait != Wait::CondVar || r.wseq != seq));
        }
        g.join();
    });
    s.join();
}

// ---- events and WaitSynchronization ----

#[test]
fn autoclear_event_answers_one_waiter_per_signal() {
    setup();
    let (wr, rd) = sync::create_event();
    let taken = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let waiters: Vec<_> = (0..3)
        .map(|i| {
            let (taken, stop) = (taken.clone(), stop.clone());
            any_core(40 + i, move |_| {
                let handles = [rd];
                loop {
                    let r = call(0x18, &[0, handles.as_ptr() as u64, 1, u64::MAX]);
                    assert_eq!(r[0], 0);
                    if stop.load(SeqCst) {
                        return;
                    }
                    // nn::os's auto clear: whoever resets it takes it.
                    if call(0x17, &[u64::from(rd)])[0] == 0 {
                        taken.fetch_add(1, SeqCst);
                    }
                }
            })
        })
        .collect();
    for n in 1..=200 {
        assert_eq!(call(0x11, &[u64::from(wr)])[0], 0);
        until("signal taken", || taken.load(SeqCst) == n);
    }
    assert_eq!(taken.load(SeqCst), 200);
    stop.store(true, SeqCst);
    // A waiter still on its way to the reset from an earlier signal may eat one, so signal until all
    // are out.
    until("waiters out", || {
        assert_eq!(call(0x11, &[u64::from(wr)])[0], 0);
        waiters.iter().all(|g| g.join.is_finished())
    });
    waiters.into_iter().for_each(Guest::join);
    assert_eq!(call(0x12, &[u64::from(rd)])[0], 0);
    assert_eq!(call(0x17, &[u64::from(rd)])[0], R_BAD_STATE);
    assert_eq!(call(0x17, &[u64::from(wr)])[0], R_BAD_HANDLE);
    call(0x16, &[u64::from(wr)]);
    call(0x16, &[u64::from(rd)]);
}

#[test]
fn wait_synchronization_index_cancel_exit_and_bad_handle() {
    setup();
    let (wr, rd) = sync::create_event();
    let (wr2, rd2) = sync::create_event();
    let release = Arc::new(AtomicBool::new(false));
    let release2 = release.clone();
    let other = any_core(44, move |_| until("release", || release2.load(SeqCst)));
    let (oh, ot) = (other.handle, other.tid);
    let step = Arc::new(AtomicU32::new(0));
    let step2 = step.clone();
    let w = any_core(44, move |_| {
        let hs = [rd, rd2, oh];
        let wait = |n: u64, ns: i64| call(0x18, &[0, hs.as_ptr() as u64, n, ns as u64]);
        assert_eq!(wait(3, 0)[0], R_TIMEOUT);
        assert_eq!(wait(3, 1000)[0], R_TIMEOUT);
        let r = wait(3, i64::MAX);
        assert_eq!((r[0], r[1]), (0, 1));
        assert_eq!(call(0x12, &[u64::from(rd2)])[0], 0);
        step2.store(1, SeqCst);
        assert_eq!(wait(3, -1)[0], R_CANCELLED);
        step2.store(2, SeqCst);
        let r = wait(3, -1);
        assert_eq!((r[0], r[1]), (0, 2), "the exited thread");
        let bad = [rd, 0x1FFF_u32];
        assert_eq!(call(0x18, &[0, bad.as_ptr() as u64, 2, 0])[0], R_BAD_HANDLE);
    });
    waiting(w.tid, Wait::Sync);
    until("endless", || lock().rec(w.tid).is_some_and(|r| r.wait_ns > 1 << 40));
    call(0x11, &[u64::from(wr2)]);
    until("step 1", || step.load(SeqCst) == 1);
    waiting(w.tid, Wait::Sync);
    assert_eq!(call(0x19, &[u64::from(w.handle)])[0], 0);
    until("step 2", || step.load(SeqCst) == 2);
    waiting(w.tid, Wait::Sync);
    release.store(true, SeqCst);
    w.join();
    other.join();
    assert!(lock().rec(ot).is_some(), "kept until its handle is closed");
    call(0x16, &[u64::from(oh)]);
    assert!(lock().rec(ot).is_none());
    for h in [wr, rd, wr2, rd2] {
        call(0x16, &[u64::from(h)]);
    }
}

#[test]
fn services_events_bindings() {
    setup();
    let (rd, wr) = events::new_event(true);
    let wr = wr.unwrap();
    let rd2 = events::dup_readable(rd);
    assert_ne!(rd2, 0);
    assert!(events::signal_write_handle(wr));
    events::bind(0x1000, wr);
    let id = events::binding_id(0x1000);
    assert_ne!(id, 0);
    assert!(events::signal_binding(id));
    assert!(events::signal_bound(0x1000));
    events::clear_bound(0x1000);
    call(0x16, &[u64::from(wr)]);
    assert_eq!(events::binding_id(0x1000), 0);
    assert!(!events::signal_binding(id));
    assert!(!events::signal_bound(0x1000));
    assert!(!events::signal_write_handle(wr));
    call(0x16, &[u64::from(rd)]);
    call(0x16, &[u64::from(rd2)]);
}

// ---- address arbiter ----

#[test]
fn address_arbiter_waits_and_wakes() {
    let (w, a) = words::<1>();
    w[0].store(5, SeqCst);
    let addr = a[0];
    let woken = Arc::new(AtomicU32::new(0));
    let gs: Vec<_> = (0..3)
        .map(|_| {
            let woken = woken.clone();
            let g = any_core(44, move |_| {
                assert_eq!(call(0x34, &[addr, 2, 5, u64::MAX])[0], 0);
                woken.fetch_add(1, SeqCst);
            });
            waiting(g.tid, Wait::Address);
            g
        })
        .collect();
    any_core(44, move |_| {
        assert_eq!(call(0x34, &[addr, 2, 6, 0])[0], R_BAD_STATE);
        assert_eq!(call(0x34, &[addr, 0, 5, 0])[0], R_BAD_STATE);
        assert_eq!(call(0x35, &[addr, 1, 9, 1])[0], R_BAD_STATE, "not equal");
        assert_eq!(call(0x35, &[addr, 2, 5, 1])[0], 0); // three waiters, one woken: unchanged
    })
    .join();
    until("one", || woken.load(SeqCst) == 1);
    assert_eq!(w[0].load(SeqCst), 5);
    assert_eq!(call(0x35, &[addr, 2, 5, 0])[0], 0);
    assert_eq!(w[0].load(SeqCst), 3);
    gs.into_iter().for_each(Guest::join);
    any_core(44, move |_| {
        assert_eq!(call(0x34, &[addr, 1, 4, 1000])[0], R_TIMEOUT, "decrement and wait");
    })
    .join();
    assert_eq!(w[0].load(SeqCst), 2);
}

// ---- handoffs ----

#[test]
fn a_waker_waits_for_the_higher_priority_thread_of_its_core() {
    for round in 0..20 {
        let (wr, rd) = sync::create_event();
        let (never_w, never_r) = sync::create_event();
        let done = Arc::new(AtomicBool::new(false));
        let done2 = done.clone();
        let high = guest(30, 0, 1, move |_| {
            let hs = [rd];
            call(0x18, &[0, hs.as_ptr() as u64, 1, u64::MAX]);
            std::thread::sleep(Duration::from_millis(3)); // host time, not a guest block
            done2.store(true, SeqCst);
            let hs = [never_r];
            call(0x18, &[0, hs.as_ptr() as u64, 1, 50_000_000]);
        });
        waiting(high.tid, Wait::Sync);
        guest(44, 0, 1, move |_| {
            call(0x11, &[u64::from(wr)]);
            assert!(done.load(SeqCst), "round {round}: ran beside the thread it woke");
        })
        .join();
        high.join();
        for h in [wr, rd, never_w, never_r] {
            call(0x16, &[u64::from(h)]);
        }
    }
}

#[test]
fn a_started_thread_holds_its_starter_and_a_service_request_releases_it() {
    let ctx = pause::NativeCtx::default();
    let (wr, rd) = sync::create_event();
    let flag = Arc::new(AtomicBool::new(false));
    let flag2 = flag.clone();
    guest(44, 2, 4, move |me| {
        // What create and StartThread leave: a child of higher priority on this core.
        let tid = lock().new_thread(0, 0, 0, 30, 2, 4).tid;
        let h = lock().rec(tid).unwrap().sh().handle;
        let child = std::thread::spawn(move || {
            let sh: *const Shared = lock().rec(tid).unwrap().sh();
            // SAFETY: the record lives until this thread retires it.
            let c = unsafe { &*sh };
            set_current(c);
            svc::wait_start(c);
            service::request(c, &ctx); // waits for the starter to be back
            assert!(flag2.load(SeqCst), "the starter had not gone on");
            call(0x11, &[u64::from(wr)]);
            svc::retire(c);
        });
        assert_eq!(call(0x09, &[u64::from(h)])[0], 0);
        // Held until the child blocked (in its request), then released.
        flag.store(true, SeqCst);
        let hs = [rd];
        call(0x18, &[0, hs.as_ptr() as u64, 1, u64::MAX]);
        child.join().unwrap();
        call(0x16, &[u64::from(h)]);
        let _ = me;
    })
    .join();
}

#[test]
fn a_save_request_waits_out_its_waker() {
    let ctx = pause::NativeCtx::default();
    let (wr, rd) = sync::create_event();
    let w = any_core(44, move |me| {
        let hs = [rd];
        call(0x18, &[0, hs.as_ptr() as u64, 1, u64::MAX]);
        assert_ne!(me.wake_by.load(SeqCst), 0);
        let t0 = now_ns();
        service::save_request(me, &ctx);
        assert!(now_ns() - t0 < 100_000_000);
        assert_eq!(me.wake_by.load(SeqCst), 0);
    });
    waiting(w.tid, Wait::Sync);
    any_core(44, move |_| {
        call(0x11, &[u64::from(wr)]);
    })
    .join();
    w.join();
}

// ---- pause ----

#[test]
fn pause_and_resume_in_guest_code() {
    let count = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (c2, s2) = (count.clone(), stop.clone());
    let g = any_core(44, move |_| {
        set_in_guest(true);
        while !s2.load(SeqCst) {
            c2.fetch_add(1, SeqCst);
        }
        set_in_guest(false);
    });
    until("running", || count.load(SeqCst) > 0);
    let h = g.handle;
    any_core(44, move |_| {
        let mut ctx = pause::HzContext::default();
        let out = (&raw mut ctx) as u64;
        assert_eq!(call(0x33, &[out, u64::from(h)])[0], R_BAD_STATE, "not paused");
        for _ in 0..200 {
            assert_eq!(call(0x32, &[u64::from(h), 1])[0], 0);
            let n = count.load(SeqCst);
            std::thread::sleep(Duration::from_micros(100));
            assert_eq!(count.load(SeqCst), n, "ran while paused");
            assert_eq!(call(0x33, &[out, u64::from(h)])[0], 0);
            assert!(ctx.pc != 0 && ctx.sp != 0);
            assert_eq!(call(0x32, &[u64::from(h), 0])[0], 0);
            until("resumed", || count.load(SeqCst) != n);
        }
        stop.store(true, SeqCst);
    })
    .join();
    g.join();
}

#[test]
fn pause_while_waiting_holds_the_thread_after_it_is_woken() {
    let (wr, rd) = sync::create_event();
    let out_of_wait = Arc::new(AtomicBool::new(false));
    let (o2, o3) = (out_of_wait.clone(), out_of_wait.clone());
    let g = any_core(44, move |me| {
        let mut frame = [0u64; 100];
        frame[0] = 0x1234;
        frame[99] = 0x9000;
        pause::svc_enter(me, frame.as_mut_ptr(), 0x77);
        let hs = [rd];
        frame[..4].copy_from_slice(&[0x1234, hs.as_ptr() as u64, 1, u64::MAX]);
        raw_call(0x18, &mut frame);
        pause::svc_leave(me);
        o2.store(true, SeqCst);
    });
    waiting(g.tid, Wait::Sync);
    let h = g.handle;
    any_core(44, move |_| {
        assert_eq!(call(0x32, &[u64::from(h), 1])[0], 0);
        let mut ctx = pause::HzContext::default();
        assert_eq!(call(0x33, &[(&raw mut ctx) as u64, u64::from(h)])[0], 0);
        assert_eq!((ctx.r[0], ctx.sp, ctx.pc), (0x1234, 0x9000, 0x77));
        call(0x11, &[u64::from(wr)]);
        std::thread::sleep(Duration::from_millis(5));
        assert!(!o3.load(SeqCst), "left its SVC while paused");
        assert_eq!(call(0x32, &[u64::from(h), 0])[0], 0);
    })
    .join();
    g.join();
    assert!(out_of_wait.load(SeqCst));
}

#[test]
fn pause_in_an_exact_native_wait() {
    let ctx = pause::NativeCtx { ok: true, sp: 0x100, fp: 0x200, lr: 0x300, x18: 18, x19_28: [7; 10] };
    let go = Arc::new(AtomicBool::new(false));
    let out = Arc::new(AtomicBool::new(false));
    let (g2, o2) = (go.clone(), out.clone());
    let g = any_core(44, move |me| {
        pause::native_enter(&mut lock(), me, &ctx);
        until("go", || g2.load(SeqCst));
        pause::native_leave(&mut lock(), me);
        o2.store(true, SeqCst);
    });
    until("in the wait", || lock().rec(g.tid).is_some_and(|r| r.native_wait == 1));
    let h = g.handle;
    any_core(44, move |_| {
        assert_eq!(call(0x32, &[u64::from(h), 1])[0], 0);
        let mut c = pause::HzContext::default();
        assert_eq!(call(0x33, &[(&raw mut c) as u64, u64::from(h)])[0], 0);
        assert_eq!((c.pc, c.sp, c.r[18], c.r[28]), (0x300, 0x100, 18, 7));
        go.store(true, SeqCst);
        std::thread::sleep(Duration::from_millis(3));
        assert!(!out.load(SeqCst), "left the native wait while paused");
        assert_eq!(call(0x32, &[u64::from(h), 0])[0], 0);
    })
    .join();
    g.join();
}

#[test]
fn a_host_lock_waiter_paused_gives_the_lock_up() {
    struct M(std::cell::UnsafeCell<libc::pthread_mutex_t>);
    // SAFETY: a pthread mutex.
    unsafe impl Sync for M {}
    let m = Arc::new(M(std::cell::UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER)));
    // SAFETY: initialized above, stays in the Arc.
    unsafe { libc::pthread_mutex_lock(m.0.get()) };
    let got = Arc::new(AtomicBool::new(false));
    let (m2, got2) = (m.clone(), got.clone());
    let g = any_core(44, move |_| {
        let ctx = pause::NativeCtx { ok: true, ..Default::default() };
        // SAFETY: as above.
        unsafe { service::host_lock(m2.0.get(), || ctx) };
        got2.store(true, SeqCst);
        // SAFETY: held.
        unsafe { libc::pthread_mutex_unlock(m2.0.get()) };
    });
    until("waiting", || lock().rec(g.tid).is_some_and(|r| r.native_wait == 1));
    let h = g.handle;
    let m3 = m.clone();
    any_core(44, move |_| {
        assert_eq!(call(0x32, &[u64::from(h), 1])[0], 0);
        // SAFETY: held by the spawning thread; unlocked there below.
        std::thread::sleep(Duration::from_millis(1));
        let _ = m3;
    })
    .join();
    // SAFETY: held by this thread.
    unsafe { libc::pthread_mutex_unlock(m.0.get()) };
    std::thread::sleep(Duration::from_millis(5));
    assert!(!got.load(SeqCst));
    // SAFETY: free while the waiter is parked.
    assert_eq!(unsafe { libc::pthread_mutex_trylock(m.0.get()) }, 0);
    // SAFETY: just taken.
    unsafe { libc::pthread_mutex_unlock(m.0.get()) };
    any_core(44, move |_| {
        assert_eq!(call(0x32, &[u64::from(h), 0])[0], 0);
    })
    .join();
    g.join();
    assert!(got.load(SeqCst));
}

// ---- stress ----

/// Ten threads of mixed priorities and cores share one mutex, one bounded queue with two condition
/// variables, events and an address word, while another thread keeps pausing them.
#[test]
fn stress_with_invariants() {
    const WORKERS: usize = 10;
    let secs = 4;
    setup();
    // lock, not-empty key, not-full key, address word
    let (w, _) = words::<4>();
    let inside = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let queued = Arc::new(Mutex::new(0u32));
    let (made, used) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let (wr, rd) = sync::create_event();
    let finished = Arc::new(AtomicU32::new(0));
    let gate = Arc::new(AtomicBool::new(false));
    let gs: Vec<_> = (0..WORKERS)
        .map(|i| {
            let (w, inside, stop) = (w.clone(), inside.clone(), stop.clone());
            let (queued, made, used) = (queued.clone(), made.clone(), used.clone());
            let (done, gate) = (finished.clone(), gate.clone());
            // Half pinned to cores, so that handoffs happen; half free.
            let (core, mask) = if i % 2 == 0 { ((i / 2 % 3) as i32, 1 << (i / 2 % 3)) } else { (0, 7) };
            guest(30 + (i as i32 % 4) * 5, core, mask, move |me| {
                let producer = i < WORKERS / 2;
                let mut seed = i as u64 * 2654435761 + 1;
                set_in_guest(false);
                while !stop.load(SeqCst) {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let ns = match seed >> 61 {
                        0 => 0,
                        1 => 500,
                        2 => 200_000,
                        _ => 2_000_000,
                    };
                    mutex_lock(&w[0], me);
                    assert_eq!(inside.fetch_add(1, SeqCst), 0, "two inside the mutex");
                    let n = *queued.lock().unwrap();
                    if (producer && n >= 4) || (!producer && n == 0) {
                        let key = if producer { &w[2] } else { &w[1] };
                        inside.fetch_sub(1, SeqCst);
                        cv_wait(&w[0], key, me, ns);
                        assert_eq!(inside.fetch_add(1, SeqCst), 0, "two inside after a wait");
                    }
                    let mut n = queued.lock().unwrap();
                    let (signal, done) = if producer && *n < 4 {
                        *n += 1;
                        (Some(&w[1]), &made)
                    } else if !producer && *n > 0 {
                        *n -= 1;
                        (Some(&w[2]), &used)
                    } else {
                        (None, &used)
                    };
                    drop(n);
                    if let Some(k) = signal {
                        done.fetch_add(1, SeqCst);
                        cv_signal(k, if seed & 1 == 0 { 1 } else { -1 });
                    }
                    inside.fetch_sub(1, SeqCst);
                    mutex_unlock(&w[0], me);
                    set_in_guest(true);
                    for _ in 0..(seed >> 40 & 0xfff) {
                        std::hint::spin_loop();
                    }
                    set_in_guest(false);
                    match seed >> 58 & 7 {
                        0 => {
                            call(0x11, &[u64::from(wr)]);
                        }
                        1 => {
                            let hs = [rd];
                            call(0x18, &[0, hs.as_ptr() as u64, 1, 300_000]);
                            call(0x17, &[u64::from(rd)]);
                        }
                        2 => {
                            call(0x34, &[w[3].as_ptr() as u64, 2, 0, 100_000]);
                        }
                        3 => {
                            call(0x35, &[w[3].as_ptr() as u64, 0, 0, 1]);
                        }
                        4 => {
                            call(0x0B, &[0]);
                        }
                        _ => {}
                    }
                }
                // Let the others out of their waits.
                cv_signal(&w[1], -1);
                cv_signal(&w[2], -1);
                done.fetch_add(1, SeqCst);
                // A guest sleep, not a host one: a thread that only waits in host code still counts as
                // running, and a handoff to it never ends.
                let t0 = Instant::now();
                while !gate.load(SeqCst) {
                    assert!(t0.elapsed() < Duration::from_secs(20), "stalled: the pauser to end");
                    call(0x0B, &[1_000_000]);
                }
            })
        })
        .collect();
    let handles: Vec<u32> = gs.iter().map(|g| g.handle).collect();
    let s2 = stop.clone();
    let pauses = Arc::new(AtomicU64::new(0));
    let p2 = pauses.clone();
    // Pauses one worker after another, wherever it is: in "guest" code, in an SVC or on its way.
    let pauser = any_core(20, move |_| {
        let mut i = 0;
        while !s2.load(SeqCst) {
            let h = u64::from(handles[i % handles.len()]);
            i += 7;
            assert_eq!(call(0x32, &[h, 1])[0], 0);
            let mut c = pause::HzContext::default();
            assert_eq!(call(0x33, &[(&raw mut c) as u64, h])[0], 0);
            std::thread::sleep(Duration::from_micros(30));
            assert_eq!(call(0x32, &[h, 0])[0], 0);
            p2.fetch_add(1, SeqCst);
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    let t0 = Instant::now();
    let mut last = 0;
    while t0.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_millis(500));
        let now = used.load(SeqCst);
        assert!(now > last, "no progress: a lost wake-up or a deadlock");
        last = now;
    }
    stop.store(true, SeqCst);
    until("workers out", || {
        cv_signal(&w[1], -1);
        cv_signal(&w[2], -1);
        finished.load(SeqCst) == WORKERS as u32
    });
    pauser.join();
    gate.store(true, SeqCst);
    gs.into_iter().for_each(Guest::join);
    let n = u64::from(*queued.lock().unwrap());
    assert_eq!(made.load(SeqCst), used.load(SeqCst) + n);
    println!("made {} used {} pauses {}", made.load(SeqCst), used.load(SeqCst), pauses.load(SeqCst));
}

#[test]
fn sleeps_and_yields() {
    any_core(44, |_| {
        let t0 = now_ns();
        call(0x0B, &[5_000_000]);
        let d = now_ns() - t0;
        assert!((4_900_000..15_000_000).contains(&d), "{d}");
        // A run of yields with no progress backs off; one whose registers move does not.
        let t0 = now_ns();
        for _ in 0..200 {
            call(0x0B, &[0]);
        }
        let _idle = now_ns() - t0;
        let t0 = now_ns();
        for i in 0..2000u64 {
            let mut args = [0u64; 31];
            args[19] = i;
            call(0x0B, &args);
        }
        assert!(now_ns() - t0 < 100_000_000, "progressing yields slept");
    })
    .join();
}
