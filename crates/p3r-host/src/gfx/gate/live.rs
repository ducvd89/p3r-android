//! The gates' mutex, condvars, thread and Vulkan calls (`vka_dev.c`, "Gates").
//!
//! A GPU wait for an event the CPU sets (vka_qsched.h "Waits for the CPU"): the replay records the
//! waiting work at once and its next vkQueueSubmit waits for a value of the gate semaphore (a timeline
//! the host signals: wait-before-signal), so the recording overlaps the GPU's earlier work as it did
//! before waits were honoured, and the GPU still runs the work only once the word holds. Gates open in
//! the order they were made (one in-order queue: a later gate's work is behind an earlier one's). A
//! gate opens when its word holds, looked at when the CPU signals an event (nvnEventSignal, on that
//! thread) and every millisecond here (a store through mapped memory); when a CPU thread waits for a
//! fence at or after its submission (the GPU would wait for that thread: SyncWait, Finish, a pool's
//! release, an acquire); and after its time (200 ms, counted from when the GPU has done the work
//! handed to the queue before the gate) with a [RED] line, which bans the word: its later waits park
//! on the replay instead.
//!
//! The CPU's writes before its signal (Ocarina of Time clears its lighting sums and writes the frame's
//! light colours, then signals the event its frame's first submission waits on) come after that
//! submission went to the queue. A queue submission makes the host's earlier writes visible to the
//! device; a host signal of a semaphore does not (vkSignalSemaphore: its second synchronization scope
//! is empty, no access scope), and host-coherent memory only spares the flush. So each gate also has
//! an event: set on the host when the gate opens, just before the semaphore, and waited for at the top
//! of the gated work (vka_exec.c vka_rp_gate) with the host's writes in its first access scope
//! (vkCmdWaitEvents, HOST stage, HOST_WRITE), which makes them visible to what the GPU runs after the
//! gate. By then the event is set: the GPU passed the semaphore. The event is destroyed once the gated
//! submission is done.
//!
//! One mutex ([`G`]) holds the ring and the bans; two condvars, one woken at each gate added and one
//! at each opening. `up` and the semaphore are read without the lock by [`vka_gate_sem`],
//! [`vka_gate_poll`], [`vka_gate_pending`] and [`vka_gate_drain`]: the semaphore is stored before
//! `up` becomes 1 and read after it. `vka_after` is called with the lock held and may call back at
//! once, so its callback takes no lock of this file.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use super::line::{Gate, Line, Look, Opened, Why};
use crate::clock::now_ns;
use crate::gfx::fence::live::{vka_after, vka_done, vka_hung};
use crate::gfx::submit::live::vka_fence_queued;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v};
use crate::{vred, vred_once};

unsafe extern "C" {
    // vka_worker.c, still C
    fn vka_worker_cpu_blocked() -> u64; // the highest fence CPU threads block on now (0: none)
    // vka.h: the host's floating-point environment
    fn vka_fp_host(who: *const c_char) -> u64;
    fn vka_fp_back(was: u64);
}

struct State {
    line: Line<VkEvent>,
}

static G: Mutex<State> = Mutex::new(State { line: Line::new(VkEvent::NULL) });
/// Signalled when a gate is added; the gate thread also wakes itself from it every millisecond.
static CV: Condvar = Condvar::new();
/// Signalled at each opening: [`vka_gate_drain`] waits for it.
static IDLE: Condvar = Condvar::new();
/// 0 not tried, 1 up, -1 failed for ever.
static UP: AtomicI32 = AtomicI32::new(0);
/// The gate semaphore's handle; stored before `UP` becomes 1.
static SEM: AtomicU64 = AtomicU64::new(0);
/// Gates added and not yet opened.
static PEND: AtomicI32 = AtomicI32::new(0);
/// Opened by their word, by a CPU wait, by their time; and the nanoseconds they held the queue.
static N_WORD: AtomicU64 = AtomicU64::new(0);
static N_CPU: AtomicU64 = AtomicU64::new(0);
static N_TIME: AtomicU64 = AtomicU64::new(0);
static WAIT_NS: AtomicU64 = AtomicU64::new(0);
/// The four event entry points exist: looked up once, before the first gate.
static EV_ON: OnceLock<bool> = OnceLock::new();

fn lock() -> MutexGuard<'static, State> {
    G.lock().unwrap_or_else(|e| e.into_inner())
}

/// The gate semaphore a submission may wait for, or null.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_sem() -> VkSemaphore {
    if UP.load(Acquire) > 0 {
        VkSemaphore(SEM.load(Acquire))
    } else {
        VkSemaphore::NULL
    }
}

/// `w`'s gate ran out of time: park its later waits on the replay instead.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_banned(w: *const u32) -> c_int {
    c_int::from(lock().line.banned(w))
}

/// Destroys a gate's event once its gated submission is done.
unsafe extern "C" fn gate_ev_free(p: *mut c_void) {
    // SAFETY: vka_after hands back the pointer vka_gate_add passed, and the device is up.
    unsafe { vka::vkDestroyEvent(v().dev, VkEvent(p as u64), null()) };
}

/// A gate on `w` for the submission of `fence`. Answers the gate semaphore value the replay's next
/// submission waits for, 0 when no gate was made (banned, or 64 pending) and the caller parks instead.
///
/// # Safety
/// `ev` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gate_add(w: *const u32, mode: u32, value: u32, fence: u64, park_ns: u64, ev: *mut VkEvent) -> u64 {
    if !ev.is_null() {
        // SAFETY: the caller's out parameter.
        unsafe { *ev = VkEvent::NULL };
    }
    let ev_on = *EV_ON.get_or_init(|| {
        // SAFETY: device creation filled the table before the first gate.
        let t = unsafe { &*std::ptr::addr_of!(vka::vk) };
        t.vkCreateEvent.is_some() && t.vkSetEvent.is_some() && t.vkCmdWaitEvents.is_some() && t.vkDestroyEvent.is_some()
    });
    let mut g = lock();
    if UP.load(Acquire) == 0 {
        let st = VkSemaphoreTypeCreateInfo { semaphoreType: VK_SEMAPHORE_TYPE_TIMELINE, ..Default::default() };
        let sci = VkSemaphoreCreateInfo { pNext: addr_of!(st).cast(), ..Default::default() };
        let mut sem = VkSemaphore::NULL;
        // SAFETY: the device is up and the struct outlives the call.
        let r = unsafe { vka::vkCreateSemaphore(v().dev, &sci, null(), &mut sem) };
        UP.store(-1, Release); // a failure stays for ever: the GPU waits for the CPU parks the replay
        if r != VK_SUCCESS {
            vred!("gate semaphore not made: GPU waits for the CPU park the replay");
        } else {
            match std::thread::Builder::new().name("vk-gate".to_owned()).spawn(gate_main) {
                Ok(th) => {
                    drop(th); // dropping the handle detaches it, as the C's pthread_detach does
                    SEM.store(sem.0, Release); // before up: a reader that sees 1 sees the semaphore
                    UP.store(1, Release);
                }
                Err(_) => {
                    vred!("cannot start the gate thread: GPU waits for the CPU park the replay");
                    // SAFETY: the semaphore was made and no thread waits for it.
                    unsafe { vka::vkDestroySemaphore(v().dev, sem, null()) };
                }
            }
        }
    }
    if UP.load(Acquire) <= 0 || !g.line.room(w) {
        return 0;
    }
    let mut e = VkEvent::NULL;
    // (a fence already done would destroy the event at once)
    if ev_on && !ev.is_null() && fence > vka_done() {
        let ei = VkEventCreateInfo::default();
        // SAFETY: the device is up and the struct outlives the call.
        let r = unsafe { vka::vkCreateEvent(v().dev, &ei, null(), &mut e) };
        if r != VK_SUCCESS {
            e = VkEvent::NULL;
            vred_once!("gate event not made: the host's writes before a gate opens are not ordered for the GPU");
        } else {
            // SAFETY: the caller's out parameter, not null here. vka_after may run the call at once; it
            // takes no lock of this file.
            unsafe {
                *ev = e;
                vka_after(fence, Some(gate_ev_free), e.0 as *mut c_void); // (the gated submission's fence: past its wait)
            }
        }
    }
    let Some(gv) = g.line.add(w, mode, value, fence, park_ns, e, now_ns(), vka_fence_queued()) else {
        return 0;
    };
    PEND.fetch_add(1, SeqCst);
    CV.notify_all();
    gv
}

/// Opens the gates that hold now, on the caller's thread (nvnEventSignal calls it).
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_poll() {
    if UP.load(Acquire) <= 0 {
        return;
    }
    let mut g = lock();
    if g.line.pending() != 0 {
        // SAFETY: the caller's FPCR is put back below.
        let f = unsafe { vka_fp_host(null()) };
        poll(&mut g);
        // SAFETY: as above.
        unsafe { vka_fp_back(f) };
    }
}

/// A CPU thread is about to wait for `fence`: the gate thread looks.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_cpu_wait(fence: u64) {
    let _ = fence; // the gate thread looks: the fence is in the gate it opens
    if UP.load(Acquire) <= 0 {
        return;
    }
    let _g = lock();
    CV.notify_all();
}

/// Cumulative: opened by their word, by a CPU wait, by their time; and the nanoseconds they held the
/// queue.
///
/// # Safety
/// Each pointer is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gate_stats(n_word: *mut u64, n_cpu: *mut u64, n_time: *mut u64, wait_ns: *mut u64) {
    // SAFETY: the caller's four out parameters.
    unsafe {
        *n_word = N_WORD.load(SeqCst);
        *n_cpu = N_CPU.load(SeqCst);
        *n_time = N_TIME.load(SeqCst);
        *wait_ns = WAIT_NS.load(SeqCst);
    }
}

/// Gates added and not yet opened.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_pending() -> c_int {
    if UP.load(Acquire) > 0 {
        PEND.load(Acquire)
    } else {
        0
    }
}

/// A present while a gate is pending, on a driver that emulates timeline semaphores (Turnip on KGSL):
/// its queue holds back a submission that waits for a value the host has not signaled yet, and every
/// submission after it (Mesa vk_queue.c, VK_QUEUE_SUBMIT_MODE_DEFERRED), so the present's copy too
/// when the replay has already handed over the next frame's gated work. vkQueuePresentKHR then takes
/// the copy's fence before the copy reached the kernel and gets none (tu_knl_kgsl.cc
/// kgsl_syncobj_export: a sync object not yet submitted exports -1, "done"), and Android shows the
/// swapchain image before the frame is in it: an earlier frame, or a half-copied one. Answers how many
/// are still pending.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gate_drain(timeout_ns: u64) -> c_int {
    if UP.load(Acquire) <= 0 {
        return 0;
    }
    let t0 = now_ns();
    let mut g = lock();
    // (the gate thread looks every millisecond, nvnEventSignal at once)
    while g.line.pending() != 0 && now_ns().wrapping_sub(t0) < timeout_ns {
        g = match IDLE.wait_timeout(g, Duration::from_micros(500)) {
            Ok((g, _)) => g,
            Err(e) => e.into_inner().0,
        };
    }
    c_int::try_from(g.line.pending()).unwrap_or(c_int::MAX)
}

/// The gate thread: waits without a limit while there is no gate, else looks, and sleeps 1 ms or
/// until woken.
fn gate_main() {
    // SAFETY: a static string; this thread inherited the game's FPCR until now.
    unsafe { vka_fp_host(c"vk-gate".as_ptr()) };
    let mut g = lock();
    loop {
        while g.line.pending() == 0 {
            g = match CV.wait(g) {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
        }
        poll(&mut g);
        if g.line.pending() == 0 {
            continue;
        }
        g = match CV.wait_timeout(g, Duration::from_millis(1)) {
            Ok((g, _)) => g,
            Err(e) => e.into_inner().0,
        };
    }
}

/// Opens every gate that holds now, in order.
fn poll(g: &mut MutexGuard<'static, State>) {
    while g.line.pending() != 0 {
        let look = match g.line.look(|| now_ns(), || vka_done(), || unsafe { vka_worker_cpu_blocked() }) {
            Some(l) => l,
            None => break,
        };
        let why = match look {
            Look::Open(w) => w,
            Look::Wait => break,
        };
        if why == Why::Time {
            timed_out(g.line.oldest());
        }
        let o = g.line.open(why);
        open(&o, g);
    }
}

/// The [RED] line of a gate whose time ran out. The word is read again for the text, as in the C.
fn timed_out(x: Option<&Gate<VkEvent>>) {
    let Some(x) = x else { return };
    // SAFETY: the word is the game's memory and another thread writes it.
    let cur = unsafe { x.w.read_volatile() };
    vred!(
        "a GPU wait for the CPU (event {:p}: wants {} {}, holds {cur}; submission {}) waited {:.0} ms with the GPU idle ({:.0} ms in all): opened, and its event parks the replay from now on",
        x.w,
        if x.mode != 0 { ">=" } else { "==" },
        x.value,
        x.fence,
        now_ns().wrapping_sub(x.t_idle) as f64 / 1e6,
        now_ns().wrapping_sub(x.t0) as f64 / 1e6
    );
}

/// The oldest gate opens: its event, then its semaphore value, then the clocks and the statistics.
fn open(o: &Opened<VkEvent>, g: &mut MutexGuard<'static, State>) {
    let x = &o.gate;
    // (before the semaphore: the GPU reaches the event's wait only after it)
    if !x.ev.is_null() && vka_hung() == 0 {
        // SAFETY: the device is up and the event was made for this gate.
        let re = unsafe { vka::vkSetEvent(v().dev, x.ev) };
        if re != VK_SUCCESS {
            vred_once!("gate event set {}: {re}", x.g);
        }
    }
    let si = VkSemaphoreSignalInfo { semaphore: VkSemaphore(SEM.load(Acquire)), value: x.g, ..Default::default() };
    let r = if vka_hung() != 0 {
        VK_SUCCESS
    } else {
        // SAFETY: the device is up and the struct outlives the call.
        unsafe { vka::vkSignalSemaphore(v().dev, &si) }
    };
    if r != VK_SUCCESS {
        vred_once!("gate semaphore signal {}: {r}", x.g);
    }
    let t = now_ns();
    if t > x.t0 {
        WAIT_NS.fetch_add(t - x.t0, SeqCst);
    }
    match o.why {
        Why::Word => N_WORD.fetch_add(1, SeqCst),
        Why::CpuWait => N_CPU.fetch_add(1, SeqCst),
        Why::Time => N_TIME.fetch_add(1, SeqCst),
    };
    if o.why == Why::Time {
        g.line.ban(x.w); // (a CPU wait opens it for that frame only)
    }
    PEND.fetch_sub(1, SeqCst);
    IDLE.notify_all();
}