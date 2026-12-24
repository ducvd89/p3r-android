//! Sleeps, yields, spin waits and very short timed waits.
//!
//! On the Switch a yield with nothing else to run costs nothing, but a guest loop that polls and
//! yields becomes a host busy spin. A run of yields with no progress is let through as plain
//! `sched_yield` for 2 ms (handoffs between working threads live there), then each yield sleeps.

use std::sync::atomic::Ordering::SeqCst;

use super::sched::*;
use super::sync::{hand_leave, handoff_changed_unlocked};

/// A wait goes on while at most this much guest work comes between its steps.
const SPIN_GAP_NS: u64 = 20_000;
/// The longest sleep a backed-off wait takes at a time.
const BACKOFF_CAP_NS: u64 = 250_000;
/// The length of a wait after which it backs off.
const BACKOFF_START_NS: u64 = 2_000_000;
/// After this much, a wait backs off at once when no other guest thread is busy: only time, a host
/// thread or another wake can end it then.
const IDLE_NS: u64 = 50_000;
/// A wait at a yield this long may be a frame limiter whose period can be learned.
const LEARN_NS: u64 = 1_000_000;
/// Sleeps stop this far before a learned deadline.
const PACE_GUARD_NS: u64 = 150_000;
/// A sleep shorter than this is a yield: `sleep_precise` would return from it at once.
pub const MIN_SLEEP_NS: i64 = 20_000;

/// A thread's current run of yields and spin wait passes.
pub struct YieldState {
    /// The SVC count at the last spin wait pass, when the spin began and when the pass returned.
    srun_svc: u64,
    srun_t0: u64,
    spin_ret: u64,
    /// The SVC count at the last step of the run of yields, when the run began, and the caller's
    /// registers at the last two yields.
    yrun_svc: u64,
    yrun_t0: u64,
    yrun_sig: u64,
    yrun_sig2: u64,
    /// When the last yield or short timed-out wait returned.
    poll_ret: u64,
    /// `yrun_t0` when a yield began the run (not a short timed wait).
    yrun_t0_y: u64,
    idle_checked: u64,
    idle: bool,
    /// The last long wait at a yield: its registers, when it ended and the periods between such waits.
    lw_sig: u64,
    lw_end: u64,
    lw_per: [u64; 4],
    lw_n: usize,
}

impl YieldState {
    pub const fn new() -> Self {
        YieldState {
            srun_svc: 0,
            srun_t0: 0,
            spin_ret: 0,
            yrun_svc: 0,
            yrun_t0: 0,
            yrun_sig: 0,
            yrun_sig2: 0,
            poll_ret: 0,
            yrun_t0_y: 0,
            idle_checked: 0,
            idle: false,
            lw_sig: 0,
            lw_end: 0,
            lw_per: [0; 4],
            lw_n: 0,
        }
    }
}

/// An eighth of the wait so far, between 10 µs and the cap: a wait ends at most about 12.5% late.
fn sleep_for_run(run_ns: u64) -> u64 {
    (run_ns / 8).clamp(10_000, BACKOFF_CAP_NS)
}

/// The sleep of a step of a wait that has lasted `run_ns`; 0 is a plain yield.
pub fn backoff_ns(run_ns: u64) -> u64 {
    if run_ns < BACKOFF_START_NS { 0 } else { sleep_for_run(run_ns) }
}

/// `sched_yield`, or a short sleep of `ns`.
fn yield_sleep(me: &Shared, ns: u64) {
    if ns == 0 {
        // SAFETY: no arguments.
        unsafe { libc::sched_yield() };
        return;
    }
    me.sleeping.store(true, SeqCst);
    handoff_changed_unlocked();
    nanosleep(ns);
    me.sleeping.store(false, SeqCst);
}

/// Whether no guest thread but `me` is busy: each blocks, sleeps, waits in host code, waits at a
/// yield or spin, or is the host's own. Looked up at most every 100 µs.
fn others_idle(me: &Shared, y: &mut YieldState, now: u64) -> bool {
    if y.idle_checked != 0 && now - y.idle_checked < 100_000 {
        return y.idle;
    }
    let idle = !lock().records().any(|t| {
        t.tid != me.tid
            && t.started
            && !t.exited
            && !t.host_owned
            && t.runnable()
            && t.sh().ypoll_until.load(SeqCst) <= now
    });
    y.idle_checked = now;
    y.idle = idle;
    idle
}

/// A wait at a yield ended at `end` with registers `sig`: learn the period of waits that recur.
fn learn(y: &mut YieldState, sig: u64, end: u64) {
    let p = end.wrapping_sub(y.lw_end);
    if sig == y.lw_sig && y.lw_end != 0 && end > y.lw_end && (2_000_000..=100_000_000).contains(&p) {
        y.lw_per[y.lw_n & 3] = p;
        y.lw_n += 1;
    } else {
        y.lw_n = 0;
    }
    y.lw_sig = sig;
    y.lw_end = end;
}

/// One step of a wait at a yield.
fn yield_wait(me: &Shared, y: &mut YieldState, sig: u64, now: u64) {
    let run = now - y.yrun_t0;
    let mut bo = backoff_ns(run);
    if bo == 0 && run >= IDLE_NS && others_idle(me, y, now) {
        bo = sleep_for_run(run);
    }
    // A wait that recurs with the same registers at a steady period (a frame limiter) has a deadline:
    // the sleeps stop short of it and the thread yields until just past it. This only ever shortens a
    // sleep, so it cannot make a wait end later.
    if bo != 0 && y.lw_n >= 3 && sig == y.lw_sig {
        let per = y.lw_per[..y.lw_n.min(4)].iter().copied().min().unwrap_or(0);
        let dl = y.lw_end + per;
        if now + PACE_GUARD_NS < dl {
            if now + bo + PACE_GUARD_NS > dl {
                bo = dl - PACE_GUARD_NS - now;
            }
        } else if now < dl + PACE_GUARD_NS {
            bo = 0;
        }
    }
    yield_sleep(me, bo);
}

/// One yield SVC; `sig_regs` are the caller's x19..x28.
///
/// A run of yields is a wait only while the loop makes no progress. The SDK reaches the SVC through
/// tail branches, so the callee-saved registers are the loop's own: a poll keeps its pointers and
/// deadline there, while a loop that yields between steps of work moves its counters and must not
/// sleep (grid walks yield once per cell). Two signatures are kept: a loop may wait at two yields.
fn yield_now(me: &Shared, sig_regs: &[u64; 10]) {
    // SAFETY: the calling thread's own record, borrowed only here.
    let y = unsafe { me.yields_mut() };
    let y0 = now_ns();
    let sig = sig_regs.iter().fold(0xcbf2_9ce4_8422_2325u64, |s, &r| (s ^ r).wrapping_mul(0x100_0000_01b3));
    let nsvc = me.nsvc.load(SeqCst);
    let next = y.yrun_svc + 1 == nsvc;
    let moved = next && y.yrun_sig != sig && y.yrun_sig2 != sig;
    if !next || moved {
        // A new run: the last one ended at the last yield's return.
        if y.yrun_t0 == y.yrun_t0_y && y.poll_ret >= y.yrun_t0 + LEARN_NS {
            let (s, end) = (y.yrun_sig, y.poll_ret);
            learn(y, s, end);
        }
        y.yrun_t0 = y0;
        y.yrun_t0_y = y0;
    }
    y.yrun_svc = nsvc;
    y.yrun_sig2 = y.yrun_sig;
    y.yrun_sig = sig;
    if !moved {
        yield_wait(me, y, sig, y0);
    }
    y.poll_ret = now_ns();
    let waiting = !moved && y.poll_ret - y.yrun_t0 >= IDLE_NS;
    me.ypoll_until.store(if waiting { y.poll_ret + SPIN_GAP_NS } else { 0 }, SeqCst);
}

/// A pass of a guest spin loop with no SVC, made to come through a gate (the rewriter's "Spin
/// waits"). It polls for 2 ms, then sleeps as a run of yields does and leaves the core to the threads
/// doing the work.
pub fn spin_wait(me: &Shared) {
    // SAFETY: as in `yield_now`.
    let y = unsafe { me.yields_mut() };
    let now = now_ns();
    let nsvc = me.nsvc.load(SeqCst);
    if y.srun_svc != nsvc || now - y.spin_ret > SPIN_GAP_NS {
        y.srun_t0 = now;
    }
    y.srun_svc = nsvc;
    let run = now - y.srun_t0;
    if run >= BACKOFF_START_NS {
        yield_sleep(me, backoff_ns(run));
    }
    y.spin_ret = now_ns();
    let waiting = y.spin_ret - y.srun_t0 >= IDLE_NS;
    me.ypoll_until.store(if waiting { y.spin_ret + SPIN_GAP_NS } else { 0 }, SeqCst);
}

/// A timed wait under 20 µs that times out is a poll, as a sleep that short is: it is a step of the
/// run of yields, and once the run is long its timeout becomes the back-off's sleep (which, unlike a
/// sleep, ends at once when signalled). Returns the timeout to wait with.
pub fn poll_wait_begin(me: &Shared, ns: i64) -> i64 {
    if ns <= 0 || ns >= MIN_SLEEP_NS {
        return ns;
    }
    // SAFETY: as in `yield_now`.
    let y = unsafe { me.yields_mut() };
    let now = now_ns();
    let nsvc = me.nsvc.load(SeqCst);
    if y.yrun_svc + 1 != nsvc || now - y.poll_ret > SPIN_GAP_NS {
        y.yrun_t0 = now;
    }
    y.yrun_svc = nsvc;
    (backoff_ns(now - y.yrun_t0) as i64).max(ns)
}

/// After the wait; `ns` is the guest's timeout. A signalled wait ends the run.
pub fn poll_wait_end(me: &Shared, ns: i64, res: u64) {
    if ns <= 0 || ns >= MIN_SLEEP_NS {
        return;
    }
    // SAFETY: as in `yield_now`.
    let y = unsafe { me.yields_mut() };
    if res == R_TIMEOUT {
        y.poll_ret = now_ns();
    } else {
        y.yrun_svc = 0;
    }
}

/// Sleeps until `dl` (`now_ns`) on time. nanosleep carries timer slack of up to a quarter, which
/// stretched a sound thread's 33 ms period to 37 ms, so each step sleeps 3/4 of what is left. The
/// 20 µs tolerance applies after the first sleep only, or a short sleep in a loop would spin.
fn sleep_precise(dl: u64) {
    for i in 0..16 {
        let now = now_ns();
        if now >= dl || (i > 0 && dl - now <= 20_000) {
            return;
        }
        let rem = dl - now;
        nanosleep(if rem < 100_000 { rem } else { rem - rem / 4 });
    }
}

/// Sleeps `ns`; a guest thread counts as not runnable meanwhile.
pub fn sleep(me: Option<&Shared>, ns: u64) {
    if let Some(me) = me {
        me.sleeping.store(true, SeqCst);
        handoff_changed_unlocked();
    }
    sleep_precise(now_ns().saturating_add(ns));
    if let Some(me) = me {
        me.sleeping.store(false, SeqCst);
    }
}

/// SleepThread(ns): a sleep, or a yield for 0, -1, -2 and sleeps under 20 µs. `gate` runs before a
/// real sleep (the suspended app stops there).
pub fn sleep_thread(me: Option<&Shared>, ns: i64, sig_regs: &[u64; 10], gate: impl FnOnce()) {
    // A sleep, and YieldToAnyThread (-2), which lets lower-priority threads run, end a handoff; the
    // other yields pass the core only to threads of its own priority or higher.
    if let Some(me) = me.filter(|_| ns > 0 || ns == -2) {
        if me.in_handoff.load(SeqCst) || me.wake_by.load(SeqCst) != 0 {
            hand_leave(&mut lock(), me);
        }
    }
    if ns >= MIN_SLEEP_NS {
        gate();
        sleep(me, ns as u64);
    } else {
        match me {
            Some(me) => yield_now(me, sig_regs),
            // SAFETY: no arguments.
            None => unsafe {
                libc::sched_yield();
            },
        }
    }
}
