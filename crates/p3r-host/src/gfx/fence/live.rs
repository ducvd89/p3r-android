//! The fence ledger under its lock, the completion thread and the GPU hang (`vka_dev.c`, "Fences" and
//! "GPU hangs").
//!
//! The ledger ([`super::book`]) is held by one mutex. `done` and the last fence are atomics beside it,
//! read without the lock by every thread and written under it, as in the C. Two condvars: one woken when
//! a fence is published, one when a fence is submitted.
//!
//! No callback runs with the lock held: the effects, the deferred calls and the frees all call back into
//! this file (`vka_after`, `vka_done`) and may take other locks.
//!
//! A fence that makes no progress for the hang time is a hang: nothing more is submitted, every fence
//! reads as done with its effects run, and the host exits.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::book::{Book, Posted, Stall};
use crate::clock::now_ns;
use crate::gfx::submit::live::vka_fence_queued;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v};
use crate::host_main::dm_host_shutdown;
use crate::gfx::perf::live::vka_perf_thread;
use crate::{vlog, vred};

unsafe extern "C" {
    // vka_worker.c, still C
    fn vka_worker_cpu_wait(fence: u64) -> c_int; // a CPU thread is about to block on fence
    fn vka_worker_cpu_wait_end(was: c_int); // ... and is no longer blocked
    fn vka_fp_host(who: *const c_char) -> u64; // vka_fpenv.h: the host's floating-point environment
}

/// One submission's CPU-side effects, from C's `malloc`.
#[derive(Clone, Copy)]
struct Effect {
    ops: *mut c_void,
    n: c_int,
    run: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
}
// SAFETY: the pointer belongs to the submission that posted it and is only used by the thread that takes
// it out of the ledger.
unsafe impl Send for Effect {}

/// A deferred call.
struct After {
    f: Option<unsafe extern "C" fn(*mut c_void)>,
    arg: *mut c_void,
}
// SAFETY: as above: the argument is only touched by the thread that runs the call.
unsafe impl Send for After {}

static BOOK: Mutex<Book<Effect, After>> = Mutex::new(Book::new());
/// Signalled when a fence is published.
static FCV: Condvar = Condvar::new();
/// Signalled when a fence is submitted.
static SCV: Condvar = Condvar::new();
/// The last fence reserved.
static FENCE: AtomicU64 = AtomicU64::new(0);
/// The last fence published: its effects have run.
static DONE: AtomicU64 = AtomicU64::new(0);
static HUNG: AtomicI32 = AtomicI32::new(0);
/// VK_EXT_device_fault is enabled (`vka_fault_enable`, at device creation).
static FAULT_ON: AtomicI32 = AtomicI32::new(0);
static FAULT_REPORTED: AtomicI32 = AtomicI32::new(0);
/// The two diagnostics of `vka_fence_post` share this counter.
static POST_K: AtomicI32 = AtomicI32::new(0);
/// `vka_fence_cpu`'s own.
static CPU_K: AtomicI32 = AtomicI32::new(0);

fn lock() -> MutexGuard<'static, Book<Effect, After>> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait(g: MutexGuard<'static, Book<Effect, After>>) -> MutexGuard<'static, Book<Effect, After>> {
    SCV.wait(g).unwrap_or_else(|e| e.into_inner())
}

fn wait_done(g: MutexGuard<'static, Book<Effect, After>>) -> MutexGuard<'static, Book<Effect, After>> {
    FCV.wait(g).unwrap_or_else(|e| e.into_inner())
}

fn wait_until(g: MutexGuard<'static, Book<Effect, After>>, left: Duration) -> MutexGuard<'static, Book<Effect, After>> {
    match FCV.wait_timeout(g, left) {
        Ok((g, _)) => g,
        Err(e) => e.into_inner().0,
    }
}

/// Runs the effects, which free `ops` themselves when they have a `run`.
fn run(e: Effect) {
    match e.run {
        // SAFETY: the run the submission made for these ops, and they outlive the call.
        Some(r) => unsafe { r(e.ops, e.n) },
        None => unsafe { libc::free(e.ops) },
    }
}

/// The last fence reserved: its submission may still be recording on another thread.
#[unsafe(no_mangle)]
pub extern "C" fn vka_fence_last() -> u64 {
    FENCE.load(Acquire)
}

/// Reserves the next fence value (the submit thread).
#[unsafe(no_mangle)]
pub extern "C" fn vka_fence_next() -> u64 {
    let _guard = lock(); // the C reserves one fence at a time
    let f = FENCE.load(Acquire) + 1;
    FENCE.store(f, Release);
    f
}

/// Posts a submission's effects for `fence`: the completion thread runs them when the GPU reaches it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fence_post(fence: u64, ops: *mut c_void, n: c_int, run_fn: Option<unsafe extern "C" fn(*mut c_void, c_int)>) {
    let mut b = lock();
    // that slot's earlier fence has not completed yet
    while b.slot_busy(fence) {
        b = wait_done(b);
    }
    let p = b.post(fence, Effect { ops, n, run: run_fn });
    // (a second record for one fence replaces the first; a record for a fence already done never runs)
    match p {
        Posted::Replaced(old) if POST_K.fetch_add(1, SeqCst) < 8 => match old {
            Some(o) => vred!("fence {fence}: a second set of completion effects ({n} ops) replaces the first ({} ops, {:p})", o.n, o.ops),
            None => vred!("fence {fence}: a second set of completion effects ({n} ops) replaces the first (0 ops, (nil))"),
        },
        Posted::Late(done) if POST_K.fetch_add(1, SeqCst) < 8 => {
            vred!("fence {fence}: completion effects ({n} ops) posted after the fence was done (done {done}): they never run")
        }
        _ => {}
    }
    SCV.notify_all();
}

/// A fence done without a GPU behind it (no device, a failed submit): its effects run here and now.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fence_cpu(fence: u64, ops: *mut c_void, n: c_int, run_fn: Option<unsafe extern "C" fn(*mut c_void, c_int)>) {
    run(Effect { ops, n, run: run_fn });
    let mut b = lock();
    // (done jumps past fences whose GPU work and effects may still be pending: their effects then never
    // run, or run beside these)
    let pend = b.pending_before(fence);
    if pend != 0 && CPU_K.fetch_add(1, SeqCst) < 8 {
        vred!("fence {fence} done on the CPU while {pend} earlier fences' effects are pending (done {}, submitted {})", b.done(), b.submitted());
    }
    b.cpu_done(fence);
    DONE.store(b.done(), Release);
    FCV.notify_all();
}

/// The submission timeline: the last fence whose CPU-side effects have run.
#[unsafe(no_mangle)]
pub extern "C" fn vka_done() -> u64 {
    DONE.load(Acquire)
}

/// Waits for `fence` to be done, at most `timeout_ns` (an hour at most). 1 = done.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_wait_done(fence: u64, timeout_ns: u64) -> c_int {
    if vka_done() >= fence {
        return 1;
    }
    if timeout_ns == 0 {
        return 0;
    }
    // a queue the replay parked at a GPU wait, or a gate, holding this fence back goes on once the
    // worker is stuck
    let cw = unsafe { vka_worker_cpu_wait(fence) };
    // one deadline, which an early wake does not move
    let dl = Instant::now() + Duration::from_nanos(timeout_ns.min(3_600_000_000_000));
    let mut b = lock();
    while b.done() < fence {
        let left = dl.checked_duration_since(Instant::now()).unwrap_or_default();
        if left.is_zero() {
            break;
        }
        b = wait_until(b, left);
    }
    let ok = b.done() >= fence;
    drop(b);
    unsafe { vka_worker_cpu_wait_end(cw) };
    c_int::from(ok)
}

/// `f(arg)` once `fence` is done, on the completion thread. At once when it is already done.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_after(fence: u64, f: Option<unsafe extern "C" fn(*mut c_void)>, arg: *mut c_void) {
    let mut b = lock();
    if b.done() >= fence {
        drop(b);
        // SAFETY: the caller's function and argument.
        if let Some(f) = f {
            unsafe { f(arg) };
        }
        return;
    }
    b.after(fence, After { f, arg });
}

/// A GPU hang was declared: nothing more is submitted.
#[unsafe(no_mangle)]
pub extern "C" fn vka_hung() -> c_int {
    HUNG.load(Acquire)
}

/// How long a fence may make no progress before it is a hang.
#[unsafe(no_mangle)]
pub extern "C" fn vka_hang_ns() -> u64 {
    (6.0f64 * 1e9) as u64
}

/// VK_EXT_device_fault is enabled (`vka_dev.c`'s `init_once`, at device creation).
#[unsafe(no_mangle)]
pub extern "C" fn vka_fault_enable(on: c_int) {
    FAULT_ON.store(on, Release);
}

/// A call returned VK_ERROR_DEVICE_LOST: the GPU hang is declared at once, so nothing more goes to the
/// driver. The completion thread finds it only at its next wait; meanwhile the failed commit's host
/// signal of its timeline value went to the driver, and a driver's signal on a lost device faulted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_device_lost(what: *const c_char) {
    if vka_hung() != 0 {
        return;
    }
    // SAFETY: a NUL-terminated C string that outlives the call.
    let text = unsafe { std::ffi::CStr::from_ptr(what) }.to_string_lossy().into_owned();
    let w = format!("{text} returned -4 (the device is lost)");
    let d = vka_done();
    hang_declare(d + 1, d, 0.0, &cut(&w, 95));
}

/// A host wait for the timeline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tl_wait(s: VkSemaphore, v: u64, timeout_ns: u64) -> VkResult {
    let wi = VkSemaphoreWaitInfo { semaphoreCount: 1, pSemaphores: addr_of!(s), pValues: addr_of!(v), ..Default::default() };
    // SAFETY: the struct outlives the call and the driver reads through it.
    unsafe { vka::vkWaitSemaphores(vka::v().dev, &wi, timeout_ns) }
}

/// Starts the completion thread. 1 = started, 0 = it could not be.
#[unsafe(no_mangle)]
pub extern "C" fn vka_completion_start() -> c_int {
    match std::thread::Builder::new().name("vk-complete".to_owned()).spawn(|| unsafe { completion_main() }) {
        Ok(th) => drop(th), // dropping the handle detaches it, as the C's pthread_detach does
        Err(_) => {
            vred!("cannot start the completion thread");
            return 0;
        }
    }
    1
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn hang_declare(want: u64, at: u64, s: f64, what: &str) {
    if HUNG.swap(1, SeqCst) != 0 {
        return;
    }
    // SAFETY: the device is up; both read atomics of the host.
    let (queued, last) = unsafe { (vka_fence_queued(), vka_fence_last()) };
    vred!(
        "GPU hang: {what}; fence {want} not reached in {:.1} s (the timeline at {at}, {queued} handed to the queue, {last} reserved): nothing more is submitted, every fence reads as done",
        s
    );
    crate::gfx::replay::submission::shared().hang_report(&mut crate::gfx::replay::live::Host, at + 1);
    // (a lost device: the driver may know where the GPU faulted)
    if what.contains("-4") && FAULT_REPORTED.swap(1, SeqCst) == 0 {
        fault_report();
    }
    vred!("GPU hang: the host exits");
    let _ = std::thread::Builder::new().name("vk-hang".to_owned()).spawn(|| unsafe { dm_host_shutdown(c"GPU hang".as_ptr()) });
}

/// What the driver reports of a lost device's fault (VK_EXT_device_fault, when the device has it): its
/// description, the faulting addresses with their kind, and the vendor's fault codes. Once, after the
/// hang lines.
fn fault_report() {
    if FAULT_ON.load(Acquire) == 0 {
        vlog!("GPU hang: the driver reports no fault details (VK_EXT_device_fault not on this device)");
        return;
    }
    // SAFETY: the device is up and the table is filled.
    let Some(get) = unsafe { vka::vkGetDeviceProcAddr(v().dev, c"vkGetDeviceFaultInfoEXT".as_ptr()) }
        .map(|f| unsafe { std::mem::transmute::<PFN_vkVoidFunction, PFN_vkGetDeviceFaultInfoEXT>(f) })
    else {
        vred!("GPU hang: vkGetDeviceFaultInfoEXT not found");
        return;
    };
    let mut n = VkDeviceFaultCountsEXT::default();
    let mut r = unsafe { get(v().dev, &mut n, null_mut()) };
    if r != VK_SUCCESS && r != VK_INCOMPLETE {
        vred!("GPU hang: vkGetDeviceFaultInfoEXT (counts) {r}");
        return;
    }
    if n.addressInfoCount > 32 {
        n.addressInfoCount = 32;
    }
    if n.vendorInfoCount > 32 {
        n.vendorInfoCount = 32;
    }
    n.vendorBinarySize = 0;
    let mut ai = vec![VkDeviceFaultAddressInfoKHR::default(); 32];
    let mut vi = vec![VkDeviceFaultVendorInfoKHR::default(); 32];
    let mut fi = VkDeviceFaultInfoEXT {
        pAddressInfos: if n.addressInfoCount != 0 { ai.as_mut_ptr() } else { null_mut() },
        pVendorInfos: if n.vendorInfoCount != 0 { vi.as_mut_ptr() } else { null_mut() },
        ..Default::default()
    };
    r = unsafe { get(v().dev, &mut n, &mut fi) };
    if r != VK_SUCCESS && r != VK_INCOMPLETE {
        vred!("GPU hang: vkGetDeviceFaultInfoEXT {r}");
        return;
    }
    const KIND: [&str; 7] = [
        "none",
        "read of an invalid address",
        "write to an invalid address",
        "execution at an invalid address",
        "instruction pointer unknown",
        "instruction pointer invalid",
        "instruction pointer of the fault",
    ];
    // SAFETY: the driver NUL-terminates the description inside its 256 bytes.
    let desc = unsafe { std::ffi::CStr::from_ptr(fi.description.as_ptr().cast()) }.to_string_lossy();
    vred!("GPU hang: the driver's fault report: \"{desc}\" ({} addresses, {} vendor codes)", n.addressInfoCount, n.vendorInfoCount);
    for a in ai.iter().take(n.addressInfoCount as usize) {
        vred!(
            "GPU hang: fault address {:#x} (within {:#x}): {}",
            a.reportedAddress,
            a.addressPrecision,
            if a.addressType < 0 || a.addressType >= 7 { "?" } else { KIND[a.addressType as usize] }
        );
    }
    for x in vi.iter().take(n.vendorInfoCount as usize) {
        // SAFETY: as above, the description is NUL-terminated inside its 256 bytes.
        let d = unsafe { std::ffi::CStr::from_ptr(x.description.as_ptr().cast()) }.to_string_lossy();
        vred!("GPU hang: vendor fault \"{d}\": code {:#x}, data {:#x}", x.vendorFaultCode, x.vendorFaultData);
    }
}

/// The completion thread: waits for the next fence, runs its effects, publishes it.
unsafe fn completion_main() {
    // SAFETY: a static string.
    unsafe {
        vka_fp_host(c"vk-complete".as_ptr());
    }
    vka_perf_thread(-8);
    let mut stall = Stall::new();
    loop {
        let (sub, done) = {
            let mut b = lock();
            while b.done() >= b.submitted() {
                b = wait(b);
            }
            (b.submitted(), b.done())
        };
        // Wait for the next fence, not the last one handed to the queue: each fence is published (and
        // its waiters woken) when the GPU reaches it. Waiting for the last one held every earlier fence
        // back until all work queued at that moment had run.
        let want = done + 1;
        let mut v = 0;
        if vka_hung() == 0 {
            let r = vka_tl_wait(vka::v().tl, want, 500_000_000);
            v = if r != VK_SUCCESS { done } else { want };
            if r == VK_TIMEOUT && v <= done {
                // no progress in this wait
                let st = stall.after(now_ns(), done, want, vka_hang_ns());
                if st.parts {
                    // (before the driver declares the device lost, which can come within 2 s)
                    crate::gfx::replay::submission::shared().times.stall_parts(&mut crate::gfx::replay::live::Host);
                }
                if st.log {
                    // SAFETY: the device is up; it reads an atomic.
                    let queued = unsafe { vka_fence_queued() };
                    vred!("GPU: fence {} not reached after {:.1} s (at {v}, {queued} handed to the queue)", st.want, st.secs);
                }
                if !st.hang {
                    continue; // nothing is published: the deferred calls wait for the next fence, as in the C
                }
                hang_declare(st.want, v, st.secs, "no progress");
            } else if r != VK_SUCCESS && r != VK_TIMEOUT {
                // (a lost device reads its timeline as 0: the last value published done instead)
                let w = format!("vkWaitSemaphores {r} (the device is lost)");
                hang_declare(want, if v > done { v } else { done }, 0.0, &cut(&w, 63));
            } else {
                stall.progress();
            }
        }
        if vka_hung() != 0 {
            // every fence submitted so far is taken as done: its effects run, the guest's waits return
            v = sub;
        }
        if v > sub {
            v = sub;
        }
        // The effects run with no lock held: they call back into this file and may take other locks.
        let effects = lock().take(done, v);
        for (_, e) in effects {
            run(e);
        }
        // done is published only after the effects ran: a waiter that returns has seen them.
        let due = {
            let mut b = lock();
            let due = b.publish(done, v);
            DONE.store(b.done(), Release);
            FCV.notify_all();
            due
        };
        for a in due {
            // SAFETY: the caller's function and argument.
            if let Some(f) = a.f {
                unsafe { f(a.arg) };
            }
        }
    }
}
