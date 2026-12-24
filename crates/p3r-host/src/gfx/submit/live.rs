//! The Vulkan side of the host-signalled timelines and of the submissions themselves
//! (`vka_dev.c`, "Host-signalled timelines").
//!
//! Some drivers turn a zero-timeout status query into a wait for the GPU, and their timelines are the
//! driver's emulated ones: each operation on one first collects the finished points with such queries
//! while it holds the timeline's lock, so a submission that signals a value waits there for the oldest
//! point still on the GPU. On such a driver the GPU signals no timeline: a submission that would signal
//! a value gets a fence, and the signal thread waits for those fences in queue order and signals the
//! value on the host. A submission that waits for a value not yet signalled is held by the driver until
//! the host signals it, as the present's and frame generation's copies may be. Chosen at device
//! creation from what the driver does, not its name. The sparse timeline is still signalled by the GPU.
//!
//! Lock order: the queue's lock is taken first and the timelines' lock inside it, never the other way
//! round. [`vka_tls_fence`] runs before the queue's lock because it waits while the ring is full. No
//! driver call is made while the timelines' lock is held, except `vkDestroyFence` when the free list is
//! full.

use std::ffi::{c_char, c_int};
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard};

use super::ring::{Ent, Ring};
use crate::clock::now_ns;
use crate::gfx::perf::live::vka_perf_thread;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v};
use crate::{vlog, vred, vred_once};

unsafe extern "C" {
    // gfx/device/start.rs and the replay's C
    fn vka_hung() -> c_int; // a GPU hang was declared, nothing more is submitted
    fn vka_hang_ns() -> u64; // how long a fence may make no progress before it is a hang
    fn vka_device_lost(what: *const c_char); // a call returned VK_ERROR_DEVICE_LOST
    fn vka_gate_sem() -> VkSemaphore; // the gate semaphore a submission may wait for
    fn vka_worker_cpu_wait(fence: u64) -> c_int; // a CPU thread is about to block on fence
    fn vka_worker_cpu_wait_end(was: c_int); // ... and is no longer blocked
    fn vka_fp_host(who: *const c_char) -> u64; // vka_fpenv.h: the host's floating-point environment
    // the sparse binds queued before a submission, under V.qmu
    fn vks_queue_locked(nw: *mut u32, ws: *mut VkSemaphore, wv: *mut u64, wst: *mut VkPipelineStageFlags);
}

/// The most reset fences kept for reuse: the ring's entries and a few more, because every fence handed
/// out is in the ring or about to be.
const FREE_MAX: usize = super::ring::N + 8;

struct State {
    ring: Ring,
    free: Vec<VkFence>,
}

static TLS: Mutex<State> = Mutex::new(State { ring: Ring::new(), free: Vec::new() });
/// Signalled when an entry goes into the ring.
static CV_RING: Condvar = Condvar::new();
/// Broadcast when a fence goes back to the free list.
static CV_FREE: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, State> {
    TLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A condvar wait gives the lock up and takes it again; a poisoned one is taken all the same.
fn wait(cv: &Condvar, st: MutexGuard<'static, State>) -> MutexGuard<'static, State> {
    cv.wait(st).unwrap_or_else(|e| e.into_inner())
}

/// Every `vka_submit`'s time waiting for the queue's lock and in the driver's `vkQueueSubmit`, and the
/// calls (cumulative; the pace cost line, vka_perf.c).
static QS_LOCK_NS: AtomicU64 = AtomicU64::new(0);
static QS_CALL_NS: AtomicU64 = AtomicU64::new(0);
static QS_N: AtomicU64 = AtomicU64::new(0);
/// Who else holds the queue lock, and for how long (the pace cost line): the present's submission and
/// `vkQueuePresentKHR`, and the GPU clock floor.
static QH_NS: [AtomicU64; 4] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// A fence for a submission whose timeline value the host signals (`NULL`: none could be made, and the
/// GPU signals that value then). Taken before the queue's lock: it waits while the ring is full.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tls_fence() -> VkFence {
    let f = {
        let mut st = lock();
        while st.ring.full() {
            st = wait(&CV_FREE, st);
        }
        st.free.pop().unwrap_or(VkFence::NULL)
    };
    if !f.is_null() {
        return f;
    }
    let mut f = VkFence::NULL;
    // SAFETY: the create info outlives the call and the driver writes one handle through it.
    if unsafe { vka::vkCreateFence(v().dev, &VkFenceCreateInfo::default(), null(), &mut f) } != VK_SUCCESS {
        vred_once!("timeline signal fence not made: the GPU signals that value");
        return VkFence::NULL;
    }
    f
}

/// After the submission with fence `f` (under the queue's lock, so the ring is in queue order): `r` its
/// result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tls_queued(s: VkSemaphore, v: u64, f: VkFence, r: VkResult) {
    let mut st = lock();
    if r == VK_SUCCESS && st.ring.push(Ent { sem: s, v, fence: f }) {
        CV_RING.notify_one();
    } else if st.free.len() < FREE_MAX {
        // Not submitted, so still unsignalled: the fence is reusable. The ring has room, `vka_tls_fence`
        // waited for it.
        st.free.push(f);
    }
}

/// The host's own signal of `v` (a submission that failed): with host-signalled timelines it is noted,
/// so the signal thread skips values at or below it, and skipped if a higher value was signalled
/// already (a timeline's values must increase).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_host_signal(s: VkSemaphore, v: u64) -> VkResult {
    // SAFETY: the flag is set once and is readable from any thread.
    if unsafe { vka_hung() } != 0 {
        return VK_ERROR_DEVICE_LOST; // Turnip's vkSignalSemaphore on a lost device faults
    }
    if vka::v().tl_host != 0 && !lock().ring.take(s, v) {
        return VK_SUCCESS;
    }
    let si = VkSemaphoreSignalInfo { semaphore: s, value: v, ..Default::default() };
    // SAFETY: the struct outlives the call and the driver reads through it.
    unsafe { vka::vkSignalSemaphore(vka::v().dev, &si) }
}

/// The three counters above, for the pace cost line.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_submit_stats(lock_ns: *mut u64, call_ns: *mut u64, n: *mut u64) {
    // SAFETY: three out parameters.
    unsafe {
        *lock_ns = QS_LOCK_NS.load(SeqCst);
        *call_ns = QS_CALL_NS.load(SeqCst);
        *n = QS_N.load(SeqCst);
    }
}

/// The queue lock's time held by another kind of caller, by kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_qhold_add(k: c_int, ns: u64) {
    QH_NS[(k as usize) & 3].fetch_add(ns, SeqCst);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_qhold_stats(v: *mut u64) {
    // SAFETY: four out parameters.
    unsafe {
        for i in 0..4 {
            *v.add(i) = QH_NS[i].load(SeqCst);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_submit(
    cb: VkCommandBuffer,
    signal: u64,
    nwait: u32,
    wait: *const VkSemaphore,
    wait_vals: *const u64,
    stages: *const VkPipelineStageFlags,
    bin_signal: VkSemaphore,
) -> VkResult {
    submit_x(cb, signal, nwait, wait, wait_vals, stages, bin_signal, VkFence::NULL)
}

/// A submission with a fence of its own (vka_exec.c: a commit no timeline value signals yet, whose
/// command buffer slot is reused once that fence is reached).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_submit_fence(cb: VkCommandBuffer, signal: u64, fence: VkFence, gate: u64) -> VkResult {
    let gs = if gate != 0 { unsafe { vka_gate_sem() } } else { VkSemaphore::NULL };
    let st = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    submit_x(cb, signal, c_int::from(!gs.is_null()) as u32, &gs, &gate, &st, VkSemaphore::NULL, fence)
}

unsafe fn submit_x(
    cb: VkCommandBuffer,
    signal: u64,
    nwait: u32,
    wait: *const VkSemaphore,
    wait_vals: *const u64,
    stages: *const VkPipelineStageFlags,
    bin_signal: VkSemaphore,
    fence: VkFence,
) -> VkResult {
    let mut sig = [VkSemaphore::NULL; 2];
    let mut sv = [0u64; 2];
    let mut ns = 0u32;
    // Host-signalled timelines: the fence after which the host signals `signal`.
    let hf = if signal != 0 && v().tl_host != 0 { vka_tls_fence() } else { VkFence::NULL };
    if signal != 0 && hf.is_null() {
        sig[ns as usize] = v().tl;
        sv[ns as usize] = signal;
        ns += 1;
    }
    if !bin_signal.is_null() {
        sig[ns as usize] = bin_signal;
        sv[ns as usize] = 0;
        ns += 1;
    }
    // The waits, and one more for the sparse binds queued before it (vks_queue_locked).
    let mut ws = [VkSemaphore::NULL; 9];
    let mut wv = [0u64; 9];
    let mut wst = [0u32; 9];
    let mut nw = nwait;
    if nw > 8 {
        vred_once!("vka_submit: {nw} waits, at most 8 taken: the rest are dropped");
        nw = 8;
    }
    for i in 0..nw as usize {
        // SAFETY: the caller passes nw of each array.
        ws[i] = unsafe { *wait.add(i) };
        wv[i] = unsafe { *wait_vals.add(i) };
        wst[i] = unsafe { *stages.add(i) };
    }
    let t0 = now_ns();
    let r = v().queue(|q| {
        let t1 = now_ns();
        // SAFETY: the arrays hold nine, nwait is at most eight, and vks_queue_locked adds at most one wait.
        unsafe { vks_queue_locked(&mut nw, ws.as_mut_ptr(), wv.as_mut_ptr(), wst.as_mut_ptr()) };
        let ti = VkTimelineSemaphoreSubmitInfo {
            waitSemaphoreValueCount: nw,
            pWaitSemaphoreValues: wv.as_ptr(),
            signalSemaphoreValueCount: ns,
            pSignalSemaphoreValues: sv.as_ptr(),
            ..Default::default()
        };
        let si = VkSubmitInfo {
            pNext: addr_of!(ti).cast(),
            waitSemaphoreCount: nw,
            pWaitSemaphores: ws.as_ptr(),
            pWaitDstStageMask: wst.as_ptr(),
            commandBufferCount: c_int::from(!cb.is_null()) as u32,
            pCommandBuffers: addr_of!(cb),
            signalSemaphoreCount: ns,
            pSignalSemaphores: sig.as_ptr(),
            ..Default::default()
        };
        let mut r = if unsafe { vka_hung() } != 0 {
            VK_ERROR_DEVICE_LOST
        } else {
            vka::vkQueueSubmit(q, 1, &si, if !hf.is_null() && fence.is_null() { hf } else { fence })
        };
        if r == VK_SUCCESS && !hf.is_null() && !fence.is_null() {
            // The caller's fence and then the host signal's: an empty submission after it.
            r = vka::vkQueueSubmit(q, 1, &VkSubmitInfo::default(), hf);
        }
        if !hf.is_null() {
            vka_tls_queued(v().tl, signal, hf, r);
        }
        QS_LOCK_NS.fetch_add(t1.wrapping_sub(t0), SeqCst);
        QS_CALL_NS.fetch_add(now_ns().wrapping_sub(t1), SeqCst);
        QS_N.fetch_add(1, SeqCst);
        if r == VK_SUCCESS && signal > v().tl_queued.load(SeqCst) {
            v().tl_queued.store(signal, Release);
        }
        r
    });
    if r == VK_ERROR_DEVICE_LOST {
        // SAFETY: a static string.
        unsafe { vka_device_lost(c"a submission".as_ptr()) };
    }
    r
}

/// The signal thread: waits for each fence in queue order and then signals its value on the host.
unsafe fn tls_main() {
    // SAFETY: a static string.
    unsafe {
        vka_fp_host(c"vk-tlsig".as_ptr());
    }
    vka_perf_thread(-8);
    loop {
        let e = {
            let mut st = lock();
            loop {
                if let Some(e) = st.ring.pop() {
                    break e;
                }
                st = wait(&CV_RING, st);
            }
        };
        let f = e.fence;
        let mut r;
        // A GPU that stops is found by the completion thread: keep waiting until it has.
        loop {
            // SAFETY: one fence, and it outlives the call.
            r = unsafe { vka::vkWaitForFences(v().dev, 1, &f, VK_TRUE, 500_000_000) };
            // SAFETY: the flag is set once and is readable from any thread.
            if r != VK_TIMEOUT || unsafe { vka_hung() } != 0 {
                break;
            }
        }
        if r != VK_SUCCESS {
            if r != VK_TIMEOUT {
                vred_once!("timeline signal thread: vkWaitForFences {r}: the value is not signalled");
            }
            continue; // the fence is not reused
        }
        if lock().ring.take(e.sem, e.v) {
            let si = VkSemaphoreSignalInfo { semaphore: e.sem, value: e.v, ..Default::default() };
            // SAFETY: the struct outlives the call and the driver reads through it.
            let sr = unsafe { vka::vkSignalSemaphore(v().dev, &si) };
            if sr != VK_SUCCESS {
                vred_once!("timeline signal thread: vkSignalSemaphore of {}: {sr}", e.v);
            }
        }
        // SAFETY: one fence, and it outlives the call.
        unsafe { vka::vkResetFences(v().dev, 1, &f) };
        let mut st = lock();
        if st.free.len() < FREE_MAX {
            st.free.push(f);
        } else {
            // SAFETY: the fence is not used again, and the device is up.
            unsafe { vka::vkDestroyFence(v().dev, f, null()) };
        }
        CV_FREE.notify_all();
    }
}

/// The probe: one submission waits for an event the host sets 20 ms later, and a `vkGetFenceStatus`
/// that returns only after it marks a driver that turns the zero-timeout query into a wait.
fn tl_zero_query_waits() -> (bool, f64) {
    // SAFETY: the table is filled at device creation and not written again after it.
    let t = unsafe { &*addr_of!(vka::vk) };
    if t.vkCreateEvent.is_none()
        || t.vkDestroyEvent.is_none()
        || t.vkSetEvent.is_none()
        || t.vkCmdWaitEvents.is_none()
        || t.vkGetFenceStatus.is_none()
        || t.vkDestroyCommandPool.is_none()
    {
        return (false, 0.0);
    }
    // SAFETY: the device is up before the probe runs.
    let dev = unsafe { v().dev };
    let mut pool = VkCommandPool::NULL;
    let mut cb = VkCommandBuffer::NULL;
    let mut f = VkFence::NULL;
    let mut ev = VkEvent::NULL;
    // SAFETY: every struct outlives the call that reads it, and each out parameter is one handle.
    let (res, ms) = unsafe {
        'out: {
            let pi = VkCommandPoolCreateInfo { flags: VK_COMMAND_POOL_CREATE_TRANSIENT_BIT, queueFamilyIndex: v().qf, ..Default::default() };
            if vka::vkCreateCommandPool(dev, &pi, null(), &mut pool) != VK_SUCCESS {
                pool = VkCommandPool::NULL;
                break 'out (false, 0.0);
            }
            let ai = VkCommandBufferAllocateInfo { commandPool: pool, level: VK_COMMAND_BUFFER_LEVEL_PRIMARY, commandBufferCount: 1, ..Default::default() };
            if vka::vkAllocateCommandBuffers(dev, &ai, &mut cb) != VK_SUCCESS || vka::vkCreateEvent(dev, &VkEventCreateInfo::default(), null(), &mut ev) != VK_SUCCESS {
                break 'out (false, 0.0);
            }
            if vka::vkCreateFence(dev, &VkFenceCreateInfo::default(), null(), &mut f) != VK_SUCCESS {
                f = VkFence::NULL;
                break 'out (false, 0.0);
            }
            let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
            if vka::vkBeginCommandBuffer(cb, &bi) != VK_SUCCESS {
                break 'out (false, 0.0);
            }
            let mb = VkMemoryBarrier { srcAccessMask: VK_ACCESS_HOST_WRITE_BIT, dstAccessMask: VK_ACCESS_MEMORY_READ_BIT, ..Default::default() };
            vka::vkCmdWaitEvents(cb, 1, &ev, VK_PIPELINE_STAGE_HOST_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 1, &mb, 0, null(), 0, null());
            if vka::vkEndCommandBuffer(cb) != VK_SUCCESS {
                break 'out (false, 0.0);
            }
            let si = VkSubmitInfo { commandBufferCount: 1, pCommandBuffers: addr_of!(cb), ..Default::default() };
            let r = v().queue(|q| vka::vkQueueSubmit(q, 1, &si, f));
            if r != VK_SUCCESS {
                break 'out (false, 0.0);
            }
            // Another thread sets the event 20 ms from now.
            let th = match std::thread::Builder::new().spawn(move || {
                let t = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
                // SAFETY: a null remaining-time out parameter.
                libc::nanosleep(&t, null_mut());
                // SAFETY: the event outlives the thread, which is joined before this returns.
                vka::vkSetEvent(dev, ev);
            }) {
                Ok(th) => th,
                Err(_) => {
                    vka::vkSetEvent(dev, ev);
                    vka::vkWaitForFences(dev, 1, &f, VK_TRUE, 2_000_000_000);
                    break 'out (false, 0.0);
                }
            };
            let t0 = now_ns();
            let r = vka::vkGetFenceStatus(dev, f);
            let ms = (now_ns().wrapping_sub(t0)) as f64 / 1e6;
            let _ = th.join();
            if vka::vkWaitForFences(dev, 1, &f, VK_TRUE, 2_000_000_000) != VK_SUCCESS {
                vred!("timeline probe: its submission did not finish in 2 s");
                v().queue(|q| vka::vkQueueWaitIdle(q));
            }
            break 'out (r == VK_SUCCESS && ms >= 10.0, ms);
        }
    };
    // SAFETY: what was made is destroyed in the C's order, and the device is up.
    unsafe {
        if !f.is_null() {
            vka::vkDestroyFence(dev, f, null());
        }
        if !ev.is_null() {
            vka::vkDestroyEvent(dev, ev, null());
        }
        if !pool.is_null() {
            vka::vkDestroyCommandPool(dev, pool, null());
        }
    }
    (res, ms)
}

/// Chosen at device creation from what the driver does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tl_host_init() {
    let (waits, ms) = tl_zero_query_waits();
    // SAFETY: device creation, before the completion thread and any submitting thread runs, so no other
    // thread reads `V` yet.
    unsafe { (*addr_of_mut!(vka::V)).tl_host = c_int::from(waits) };
    if waits {
        match std::thread::Builder::new().name("vk-tlsig".to_owned()).spawn(|| unsafe { tls_main() }) {
            Ok(th) => drop(th), // dropping the handle detaches it, as the C's pthread_detach does
            Err(_) => {
                vred!("cannot start the timeline signal thread: the GPU signals the timelines");
                // SAFETY: as above.
                unsafe { (*addr_of_mut!(vka::V)).tl_host = 0 };
            }
        }
    }
    vlog!(
        "timelines: a zero-timeout fence query {} ({:.1} ms): {}",
        if waits { "waited for the GPU" } else { "returned at once" },
        ms,
        if v().tl_host != 0 { "submissions get fences and the host signals their timeline values" } else { "the GPU signals the timelines" }
    );
}

/// The queue idle, bounded by the hang time: the timeline up to the last value handed to it (the
/// present's copies wait for no more), then `vkQueueWaitIdle` for the rest. A CPU wait on that value:
/// a gate the GPU is held at with nothing before it opens would otherwise hold this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_queue_idle() -> c_int {
    // SAFETY: the flag is set once and is readable from any thread.
    if unsafe { vka_hung() } != 0 {
        return 0;
    }
    let q = vka_fence_queued();
    let wi = VkSemaphoreWaitInfo { semaphoreCount: 1, pSemaphores: addr_of!(v().tl), pValues: addr_of!(q), ..Default::default() };
    // SAFETY: the struct outlives the call and the driver reads through it.
    let r = unsafe {
        let cw = if q != 0 { vka_worker_cpu_wait(q) } else { 0 };
        let r = if q != 0 { vka::vkWaitSemaphores(v().dev, &wi, vka_hang_ns()) } else { VK_SUCCESS };
        vka_worker_cpu_wait_end(cw);
        r
    };
    if r != VK_SUCCESS {
        vred!("queue idle: fence {q} not reached in {:.1} s ({r}): not waited for", unsafe { vka_hang_ns() } as f64 / 1e9);
        return 0;
    }
    v().queue(|q| unsafe { vka::vkQueueWaitIdle(q) });
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fence_queued() -> u64 {
    v().tl_queued.load(Acquire)
}
