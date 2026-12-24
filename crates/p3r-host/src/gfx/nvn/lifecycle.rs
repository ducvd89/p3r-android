//! The graphics gate and one submission.
//!
//! `dm_gfx_suspend` closes the gate: the submits and presents that follow block until it opens again, and
//! before it returns the in-flight ones have left and all in-flight GPU work is drained.
//!
//! The order lock-before-gate is the C's: a second submission waiting for the submit lock must not count
//! as in flight, or the suspend waits for it while the first waits to enter the closed gate holding the
//! lock. The first submission's prepare step (the prewarm and the pipeline prebuild) loads shaders and
//! builds pipelines and submits no GPU work, so it runs under the lock but outside the gate: inside it,
//! going to the background meanwhile waited for it, minutes on a first start. It stays host work for the
//! guest scheduler.

use super::obj::Queue;
use super::{mtl, stats, sub};
use std::ffi::c_int;
use std::sync::Condvar;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, MutexGuard, PoisonError};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `g_susp_mu`, `g_susp_cv`, `g_susp` and `g_inflight_api`.
static GATE: Mutex<(bool, usize)> = Mutex::new((false, 0));
static OPENED: Condvar = Condvar::new();

/// `gfx_enter`: wait while the gate is closed, then count this call as in flight.
pub fn gfx_enter() {
    let mut g = lock(&GATE);
    while g.0 {
        g = OPENED.wait(g).unwrap_or_else(PoisonError::into_inner);
    }
    g.1 += 1;
    drop(g);
    mtl::host_work(1);
}

/// `gfx_leave`: this call is no longer in flight, and one waiting for the gate to open is woken.
pub fn gfx_leave() {
    mtl::host_work(-1);
    let mut g = lock(&GATE);
    g.1 -= 1;
    OPENED.notify_all();
}

/// `dm_gfx_suspend`: on, the submits and presents that follow block until it is off again, and the
/// in-flight ones and the GPU's work are waited for before it returns.
#[unsafe(no_mangle)]
pub extern "C" fn dm_gfx_suspend(on: c_int) {
    {
        let mut g = lock(&GATE);
        g.0 = on != 0;
        if on != 0 {
            while g.1 != 0 {
                g = OPENED.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
        } else {
            OPENED.notify_all();
        }
    }
    if on != 0 {
        mtl::drain();
        crate::log!("[nvn] graphics suspended: in-flight GPU work drained");
    } else {
        crate::log!("[nvn] graphics resumed");
    }
}

/// `nvnQueueSubmitCommands`: one submission at a time, replayed in lock order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueSubmitCommands(_q: *mut Queue, n: c_int, h: *const u64) {
    // SAFETY: the lock is taken here and released before the gate, and h holds n handles.
    unsafe {
        let _g = sub::lock_counted();
        mtl::host_work(1);
        mtl::prepare();
        mtl::host_work(-1);
        gfx_enter();
        let t0 = mtl::now();
        let c0 = mtl::thread_cpu_ns();
        let q = &mut *_q;
        q.submits = q.submits.wrapping_add(1);
        mtl::queue_activate(q.serial);
        mtl::set_queue_origin_lower_left(q.origin_ll);
        mtl::sub_begin();
        mtl::sub_index(h, n);
        // Every list but the last is announced before it is executed, so the pass lookahead across
        // handles knows which ones still follow.
        for i in 0..n.max(0) {
            mtl::exec_rest(h.add(i as usize + 1), n - i - 1);
            // The handle is a guest address: its value is the pointer the replay runs.
            mtl::exec((h.add(i as usize).read()) as *const u8);
        }
        mtl::exec_rest(std::ptr::null(), 0);
        mtl::sub_commit();
        drop(_g);
        let dw = mtl::now().wrapping_sub(t0);
        stats::NVN_NS.fetch_add(dw, Relaxed);
        let dc = mtl::thread_cpu_ns().wrapping_sub(c0);
        stats::CUM_SUB_CPU_NS.fetch_add(dc, Relaxed);
        gfx_leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::{mtl, obj};

    #[test]
    fn one_submission_announces_every_list_before_it_executes_it() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        let mut q = obj::Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 1, serial: 4 };
        let h: [u64; 3] = [0x11, 0x22, 0x33];
        // SAFETY: the test's queue and handle list.
        unsafe { nvnQueueSubmitCommands(&raw mut q, 3, h.as_ptr()) };
        assert_eq!(q.submits, 1);
        // SAFETY: the same list, read back for the addresses the calls were given.
        let base = unsafe { h.as_ptr() } as u64;
        assert_eq!(
            mtl::calls(),
            vec![
                mtl::Call::Prepare,
                mtl::Call::QueueActivate(4),
                mtl::Call::QueueOrigin(1),
                mtl::Call::SubBegin,
                mtl::Call::SubIndex(base, 3),
                mtl::Call::ExecRest(base + 8, 2),
                mtl::Call::Exec(0x11),
                mtl::Call::ExecRest(base + 16, 1),
                mtl::Call::Exec(0x22),
                mtl::Call::ExecRest(base + 24, 0),
                mtl::Call::Exec(0x33),
                mtl::Call::ExecRest(0, 0),
                mtl::Call::SubCommit,
            ]
        );
    }

    #[test]
    fn a_submission_of_no_lists_still_begins_and_commits() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        let mut q = obj::Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 9 };
        // SAFETY: a null handle list of no handles.
        unsafe { nvnQueueSubmitCommands(&raw mut q, 0, std::ptr::null()) };
        assert_eq!(
            mtl::calls(),
            vec![
                mtl::Call::Prepare,
                mtl::Call::QueueActivate(9),
                mtl::Call::QueueOrigin(0),
                mtl::Call::SubBegin,
                mtl::Call::SubIndex(0, 0),
                mtl::Call::ExecRest(0, 0),
                mtl::Call::SubCommit,
            ]
        );
    }

    #[test]
    fn a_submission_of_one_list_executes_it_and_then_the_empty_rest() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        let mut q = obj::Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 1 };
        let h: [u64; 1] = [7];
        // SAFETY: the test's queue and handle list.
        unsafe { nvnQueueSubmitCommands(&raw mut q, 1, h.as_ptr()) };
        // SAFETY: the same list, read back for the address the call was given.
        let base = unsafe { h.as_ptr() } as u64;
        assert_eq!(
            mtl::calls(),
            vec![
                mtl::Call::Prepare,
                mtl::Call::QueueActivate(1),
                mtl::Call::QueueOrigin(0),
                mtl::Call::SubBegin,
                mtl::Call::SubIndex(base, 1),
                mtl::Call::ExecRest(base + 8, 0),
                mtl::Call::Exec(7),
                mtl::Call::ExecRest(0, 0),
                mtl::Call::SubCommit,
            ]
        );
    }

    #[test]
    fn the_suspend_waits_for_a_submission_that_is_in_flight() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        // A submission that holds the gate while the suspend waits for it.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = done.clone();
        let t = std::thread::spawn(move || {
            gfx_enter();
            // The suspend is waiting here; let it see the gate closed.
            std::thread::sleep(std::time::Duration::from_millis(20));
            gfx_leave();
            d.store(true, Relaxed);
        });
        std::thread::sleep(std::time::Duration::from_millis(5));
        dm_gfx_suspend(1);
        assert!(done.load(Relaxed));
        t.join().unwrap();
        // Opening it again lets the next one through at once.
        mtl::clear();
        dm_gfx_suspend(0);
        assert_eq!(mtl::calls(), vec![]);
    }

    #[test]
    fn the_suspend_drains_the_queue() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        dm_gfx_suspend(1);
        assert_eq!(mtl::calls(), vec![mtl::Call::Drain]);
        mtl::clear();
        dm_gfx_suspend(0);
        assert_eq!(mtl::calls(), vec![]);
    }
}