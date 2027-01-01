//! Scratch memory and the upload batches (`vka_dev.c`, "Scratch memory" and "Upload batches").
//!
//! Blocks of host-visible memory are handed out linearly by [`super::blocks`]; this is the driver side
//! of them and of the batches an image's first content is recorded into. Two owners: the submission
//! being recorded (class 0, its blocks retire at its fence) and the open upload batch (class 1, while
//! [`vka_up_here`] is set on the calling thread, its blocks retire at the batch's value on the upload
//! timeline).
//!
//! Locks: [`SMU`] covers the blocks and is held over `vka_done`, the upload timeline's value and the
//! making and freeing of blocks. [`UB`] covers the batches and is taken by the replay thread only, so it
//! is never contended; the upload timeline itself is an atomic, because `vka_scratch` runs on other
//! threads and reads it. The batches' lock is never taken while the blocks' is held; the other way
//! round happens (a flush retires at its end).
//!
//! A batch goes to the queue when its staging passes 64 MiB and always before the replay's next part or
//! submission goes, so the queue runs it before every command that uses the image; it ends with a full
//! barrier, whose second scope covers every later submission. Its staging retires when the GPU reaches
//! the batch's value, not at the fence of the submission it was made in.

use super::blocks::{Blocks, Now};
use crate::clock::now_ns;
use crate::gfx::submit::live::{vka_host_signal, vka_tls_fence, vka_tls_queued};
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v, Span};
use crate::{vlog, vred, vred_once};
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null, null_mut};
use std::sync::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

unsafe extern "C" {
    // vka_dev.c, still C
    fn vka_done() -> u64; // the submission timeline: the last fence's CPU-side effects ran
    fn vka_hung() -> c_int; // a GPU hang was declared, nothing more is submitted
    fn vka_hang_ns() -> u64; // how long a fence may make no progress before it is a hang
    fn vka_device_lost(what: *const c_char); // a call returned VK_ERROR_DEVICE_LOST
    // vka_exec.c
    fn vka_rp_cb() -> VkCommandBuffer; // the replay's command buffer being recorded
    // vka_tex.c
    fn vka_tex_mem_nolock(n: *mut c_int) -> u64; // the image cache's bytes and its live images
    fn vka_mem_placed_nolock() -> u64; // the placed pools' bytes
    // gfx/sparse/live.rs
    fn vks_queue_locked(nw: *mut u32, ws: *mut VkSemaphore, wv: *mut u64, wst: *mut VkPipelineStageFlags);
    fn vks_bytes_nolock() -> u64;
}

/// The upload batches: 16 slots, round-robin, kept mostly done by the throttle.
const NUP: usize = 16;
/// A batch goes to the queue once its staging passes this.
const BATCH: f64 = 64.0 * 1048576.0;
/// The batches in flight hold at most this of staging.
const INFLIGHT: f64 = 256.0 * 1048576.0;
/// The memory line's step: the C's `step` started at 1 and became this on its first call.
const GREW: u64 = 512 << 20;

/// What a block keeps: its buffer, its memory and its map.
struct Blk {
    buf: VkBuffer,
    mem: VkDeviceMemory,
    ptr: *mut u8,
}

// SAFETY: the map is read and written only under the blocks' lock, and the block itself never leaves it.
unsafe impl Send for Blk {}

/// The device.
fn dev() -> VkDevice {
    // SAFETY: the device is up before any thread that uses scratch memory runs.
    unsafe { v().dev }
}

/// The blocks, under their lock.
static SMU: Mutex<Blocks<Blk>> = Mutex::new(Blocks::new());
/// Bytes and blocks handed out, for the memory line.
static SBYTES: AtomicU64 = AtomicU64::new(0);
static SN: AtomicU32 = AtomicU32::new(0);
/// Bytes taken since the last memory line.
static GREW_ACC: AtomicU64 = AtomicU64::new(0);
/// The upload timeline: value n = upload batch n has completed. Read from any thread, so it is an
/// atomic of its own and not part of the batches.
static UTL: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// `vka_scr_up`: this thread is recording into an upload batch, so its scratch goes to the batch's
    /// staging.
    static SCRUPL: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy)]
struct Slot {
    cb: VkCommandBuffer,
    /// The timeline value the batch ended at (0: not yet sent).
    val: u64,
}

/// The batches. The replay thread only.
struct Batches {
    ub: [Slot; NUP],
    pool: VkCommandPool,
    /// The value the next batch will get.
    uval: u64,
    /// The open batch's slot (-1: none).
    ui: c_int,
    unext: u32,
    /// The setup failed once: no batch is ever begun again.
    failed: bool,
}

static UB: Mutex<Batches> = Mutex::new(Batches {
    ub: [Slot { cb: VkCommandBuffer::NULL, val: 0 }; NUP],
    pool: VkCommandPool::NULL,
    uval: 0,
    ui: -1,
    unext: 0,
    failed: false,
});

fn lock_smu() -> MutexGuard<'static, Blocks<Blk>> {
    SMU.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_ub() -> MutexGuard<'static, Batches> {
    UB.lock().unwrap_or_else(|e| e.into_inner())
}

fn utl() -> VkSemaphore {
    VkSemaphore(UTL.load(Acquire))
}

/// The world, read under the caller's lock, as the C reads it inside it.
fn at() -> Now {
    // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
    Now { done: unsafe { vka_done() }, udone: up_done(), now: now_ns() }
}

/// The upload timeline's value: every batch counts as done after a GPU hang, and 0 without a timeline
/// or when the driver writes nothing.
fn up_done() -> u64 {
    // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
    if unsafe { vka_hung() } != 0 {
        return u64::MAX;
    }
    let s = utl();
    if s.is_null() {
        return 0;
    }
    let mut val = 0;
    // SAFETY: the semaphore outlives the call and the driver writes one value through it.
    unsafe { vka::vkGetSemaphoreCounterValue(dev(), s, &mut val) };
    val
}

/// Unmap, destroy the buffer, free the memory, in this order; then the counters.
fn free_blk(size: u64, b: Blk) {
    // SAFETY: the device is up and the block was made here.
    unsafe {
        vka::vkUnmapMemory(dev(), b.mem);
        vka::vkDestroyBuffer(dev(), b.buf, null());
        vka::vkFreeMemory(dev(), b.mem, null());
    }
    SBYTES.fetch_sub(size, SeqCst);
    SN.fetch_sub(1, SeqCst);
}

/// A block of `n` bytes: buffer, requirements, memory type (cached first, then without), allocation,
/// bind, map. On a failure after the buffer: the line in the log, the memory freed when it was made,
/// the buffer destroyed, and none.
fn sblk_new(n: u64) -> Option<Blk> {
    let usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT;
    let bi = VkBufferCreateInfo { size: n, usage, ..Default::default() };
    let mut buf = VkBuffer::NULL;
    // SAFETY: the struct outlives the call and the driver writes one handle through it.
    if unsafe { vka::vkCreateBuffer(dev(), &bi, null(), &mut buf) } != VK_SUCCESS {
        return None;
    }
    let mut mr = VkMemoryRequirements::default();
    unsafe { vka::vkGetBufferMemoryRequirements(dev(), buf, &mut mr) };
    let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    // SAFETY: V.memp is written once at device creation and read from here on.
    let mut t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0) };
    if t == u32::MAX {
        t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, hv, 0) };
    }
    let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: t, ..Default::default() };
    let mut mem = VkDeviceMemory::NULL;
    let mut p: *mut c_void = null_mut();
    // SAFETY: the structs outlive the calls, and a type of none is refused before the allocation.
    let bad = t == u32::MAX
        || unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut mem) } != VK_SUCCESS
        || unsafe { vka::vkBindBufferMemory(dev(), buf, mem, 0) } != VK_SUCCESS
        || unsafe { vka::vkMapMemory(dev(), mem, 0, VK_WHOLE_SIZE, 0, &mut p) } != VK_SUCCESS;
    if bad {
        vred!("scratch block of {} bytes not allocated", n);
        if !mem.is_null() {
            unsafe { vka::vkFreeMemory(dev(), mem, null()) };
        }
        unsafe { vka::vkDestroyBuffer(dev(), buf, null()) };
        return None;
    }
    SBYTES.fetch_add(n, SeqCst);
    SN.fetch_add(1, SeqCst);
    // SAFETY: the caller holds the blocks' lock, as the C does here.
    unsafe { vka_mem_grew(n) };
    Some(Blk { buf, mem, ptr: p.cast() })
}

/// The memory line, once 512 MiB has been taken more since the last one. Called with other locks held,
/// so it takes none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_grew(bytes: u64) {
    if GREW_ACC.fetch_add(bytes, SeqCst).wrapping_add(bytes) < GREW {
        return;
    }
    GREW_ACC.store(0, SeqCst);
    let mut ni = 0;
    // SAFETY: three out parameters, and the owners read their own atomics without their locks.
    let (img, pl, sp) = unsafe { (vka_tex_mem_nolock(&mut ni), vka_mem_placed_nolock(), vks_bytes_nolock()) };
    let (scr, ns) = (SBYTES.load(SeqCst), SN.load(SeqCst));
    vlog!(
        "memory: placed pools {:.0} MiB, images {:.0} MiB ({}), sparse tile blocks {:.0} MiB, scratch {:.0} MiB ({} blocks): {:.0} MiB",
        pl as f64 / 1048576.0,
        img as f64 / 1048576.0,
        ni,
        sp as f64 / 1048576.0,
        scr as f64 / 1048576.0,
        ns,
        (pl + img + sp + scr) as f64 / 1048576.0
    );
}

/// Host-visible memory for one submission: `n` bytes at `align` (0: 16) from this thread's owner's
/// blocks. 0 = none could be made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_scratch(n: VkDeviceSize, align: VkDeviceSize, out: *mut Span) -> c_int {
    let c = usize::from(SCRUPL.with(|c| c.get()));
    let mut smu = lock_smu();
    match smu.take(c, n, align, at, sblk_new, free_blk) {
        None => 0,
        Some((b, o)) => {
            // SAFETY: the caller's out.
            unsafe {
                (*out).buf = b.buf;
                (*out).ptr = b.ptr.add(o as usize);
                (*out).off = o;
            }
            1
        }
    }
}

/// Everything handed out since the last call belongs to `fence`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_scratch_retire(fence: u64) {
    let mut smu = lock_smu();
    smu.retire(0, fence, at, free_blk);
}

/// This thread is recording into an upload batch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_here() -> c_int {
    c_int::from(SCRUPL.with(|c| c.get()))
}

/// 1 = the upload timeline reached `v`.
fn up_wait(v: u64) -> bool {
    if up_done() >= v {
        return true;
    }
    let s = utl();
    let wi = VkSemaphoreWaitInfo { semaphoreCount: 1, pSemaphores: addr_of!(s), pValues: addr_of!(v), ..Default::default() };
    let t0 = now_ns();
    // SAFETY: the struct outlives the call and the driver reads through it.
    let r = unsafe { vka::vkWaitSemaphores(dev(), &wi, vka_hang_ns()) };
    // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
    if r != VK_SUCCESS && unsafe { vka_hung() } == 0 {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, SeqCst) < 4 {
            if r == VK_TIMEOUT {
                vred!("upload batch {} not done in {:.1} s", v, unsafe { vka_hang_ns() } as f64 / 1e9);
            } else {
                vred!(
                    "upload batch {}: the wait failed after {:.2} s ({}{})",
                    v,
                    now_ns().wrapping_sub(t0) as f64 / 1e9,
                    r,
                    if r == VK_ERROR_DEVICE_LOST { ": the device is lost" } else { "" }
                );
            }
        }
    }
    // SAFETY: as above.
    r == VK_SUCCESS || unsafe { vka_hung() } != 0
}

/// The batches' setup: a pool of 16 command buffers and the upload timeline. On a failure the pool the
/// driver made is left, as the C leaves it.
fn up_setup(b: &mut Batches) -> bool {
    // SAFETY: the device is up before any thread that begins a batch runs.
    let qf = unsafe { v().qf };
    let pi = VkCommandPoolCreateInfo {
        flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT | VK_COMMAND_POOL_CREATE_TRANSIENT_BIT,
        queueFamilyIndex: qf,
        ..Default::default()
    };
    let mut ai = VkCommandBufferAllocateInfo {
        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        commandBufferCount: NUP as u32,
        ..Default::default()
    };
    let st = VkSemaphoreTypeCreateInfo { semaphoreType: VK_SEMAPHORE_TYPE_TIMELINE, ..Default::default() };
    let sci = VkSemaphoreCreateInfo { pNext: addr_of!(st).cast(), ..Default::default() };
    let mut cbs = [VkCommandBuffer::NULL; NUP];
    let mut p = VkCommandPool::NULL;
    let mut s = VkSemaphore::NULL;
    // SAFETY: the structs outlive the calls and each out parameter is one handle.
    let ok = unsafe {
        if vka::vkCreateCommandPool(dev(), &pi, null(), &mut p) != VK_SUCCESS {
            false
        } else {
            ai.commandPool = p;
            vka::vkAllocateCommandBuffers(dev(), &ai, cbs.as_mut_ptr()) == VK_SUCCESS
                && vka::vkCreateSemaphore(dev(), &sci, null(), &mut s) == VK_SUCCESS
        }
    };
    if !ok {
        vred_once!("upload batches not set up: first contents are recorded into the submission");
        UTL.store(0, Release);
        b.failed = true;
        return false;
    }
    for (i, cb) in cbs.into_iter().enumerate() {
        b.ub[i].cb = cb;
    }
    b.pool = p;
    UTL.store(s.0, Release);
    true
}

/// The open batch, begun when none; `None`: none could be begun, record into the submission.
fn up_begin(b: &mut Batches) -> Option<VkCommandBuffer> {
    if b.ui < 0 {
        if b.failed {
            return None;
        }
        if b.pool.is_null() && !up_setup(b) {
            return None;
        }
        // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
        if unsafe { vka_hung() } != 0 {
            return None;
        }
        let k = (b.unext % NUP as u32) as usize; // (16 slots: the throttle keeps them mostly done)
        // Its batch still runs: the caller records into the submission.
        if b.ub[k].val != 0 && !up_wait(b.ub[k].val) {
            return None;
        }
        b.unext = b.unext.wrapping_add(1);
        // SAFETY: the slot's command buffer, made here and not ended yet.
        unsafe { vka::vkResetCommandBuffer(b.ub[k].cb, 0) };
        let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
        // SAFETY: as above. A failure leaves no open batch and this thread unmarked.
        if unsafe { vka::vkBeginCommandBuffer(b.ub[k].cb, &bi) } != VK_SUCCESS {
            return None;
        }
        b.ui = k as c_int;
    }
    SCRUPL.with(|c| c.set(true));
    Some(b.ub[b.ui as usize].cb)
}

/// The open batch (begun when none; `NULL`: none, record into the submission), and from now on this
/// thread's scratch takes the batch's staging until [`vka_up_end`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_begin() -> VkCommandBuffer {
    up_begin(&mut lock_ub()).unwrap_or(VkCommandBuffer::NULL)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_end() {
    SCRUPL.with(|c| c.set(false));
}

fn is_batch(b: &Batches, cb: VkCommandBuffer) -> bool {
    !cb.is_null() && b.ub.iter().any(|s| s.cb == cb)
}

/// No batch can be begun: the upload goes on in the submission being recorded, with its staging (the
/// batch before it was sent, so its image's first barrier and copies come before).
fn up_fallback() -> VkCommandBuffer {
    SCRUPL.with(|c| c.set(false));
    unsafe { vka_rp_cb() }
}

/// The open batch when `cb` was one ([`vka_up_point`] may have sent it), else `cb`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_cur(cb: VkCommandBuffer) -> VkCommandBuffer {
    let mut b = lock_ub();
    if !is_batch(&b, cb) {
        return cb;
    }
    if b.ui >= 0 {
        return b.ub[b.ui as usize].cb;
    }
    up_begin(&mut b).unwrap_or_else(up_fallback)
}

/// In an upload's loop: `cb` itself, or, when `cb` is the batch and its staging has passed the batch
/// budget, the batch sent and the next one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_point(cb: VkCommandBuffer) -> VkCommandBuffer {
    let mut b = lock_ub();
    if b.ui < 0 || cb != b.ub[b.ui as usize].cb {
        return cb;
    }
    let n = lock_smu().ubytes();
    if (n as f64) < BATCH {
        return cb;
    }
    up_flush(&mut b);
    up_begin(&mut b).unwrap_or_else(up_fallback)
}

/// The open batch to the queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_flush() {
    up_flush(&mut lock_ub());
}

fn up_flush(b: &mut Batches) {
    if b.ui < 0 {
        return;
    }
    let k = b.ui as usize;
    b.ui = -1;
    let cb = b.ub[k].cb;
    // SAFETY: recording into the batch's command buffer.
    unsafe { vka::vka_barrier_at(cb, c"upload/live.rs".as_ptr(), line!() as c_int) };
    // SAFETY: as above, and the buffer ends here.
    let mut r = unsafe { vka::vkEndCommandBuffer(cb) };
    b.uval = b.uval.wrapping_add(1);
    let tv = b.uval;
    // The sparse binds queued before it: the arrays hold one entry.
    let mut ws = [VkSemaphore::NULL; 1];
    let mut wv = [0u64; 1];
    let mut wst = [0u32; 1];
    let mut nw = 0u32;
    let s = utl();
    // SAFETY: the device is up and tl_host is written once at device creation.
    let tl_host = unsafe { v().tl_host };
    // Host-signalled timelines: the host signals tv after this fence, and the submission signals nothing.
    // SAFETY: called without the queue's lock; it waits for the signal thread when the ring is full.
    let hf = if tl_host != 0 && r == VK_SUCCESS { unsafe { vka_tls_fence() } } else { VkFence::NULL };
    let mut ti = VkTimelineSemaphoreSubmitInfo {
        signalSemaphoreValueCount: if hf.is_null() { 1 } else { 0 },
        pSignalSemaphoreValues: addr_of!(tv),
        ..Default::default()
    };
    let mut si = VkSubmitInfo {
        pNext: addr_of!(ti).cast(),
        commandBufferCount: 1,
        pCommandBuffers: addr_of!(cb),
        signalSemaphoreCount: if hf.is_null() { 1 } else { 0 },
        pSignalSemaphores: addr_of!(s),
        ..Default::default()
    };
    // SAFETY: the device is up and the C initialized its queue mutex.
    unsafe {
        v().queue(|q| {
            if r == VK_SUCCESS {
                // SAFETY: the arrays hold one entry and vks_queue_locked adds at most one wait.
                vks_queue_locked(&mut nw, ws.as_mut_ptr(), wv.as_mut_ptr(), wst.as_mut_ptr());
                ti.waitSemaphoreValueCount = nw;
                ti.pWaitSemaphoreValues = wv.as_ptr();
                si.waitSemaphoreCount = nw;
                si.pWaitSemaphores = ws.as_ptr();
                si.pWaitDstStageMask = wst.as_ptr();
                // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
                r = if vka_hung() != 0 {
                    VK_ERROR_DEVICE_LOST
                } else {
                    vka::vkQueueSubmit(q, 1, &si, hf)
                };
            }
            if !hf.is_null() {
                vka_tls_queued(s, tv, hf, r);
            }
        })
    };
    if r == VK_ERROR_DEVICE_LOST {
        // SAFETY: a static string.
        unsafe { vka_device_lost(c"an upload batch's submission".as_ptr()) };
    }
    // Nothing on the GPU will signal it: the host does, so later batches and the slot are not held; only
    // once the batch before it is done (a host signal must be below every value still pending).
    // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
    if r != VK_SUCCESS && unsafe { vka_hung() } == 0 && (tv == 1 || up_wait(tv.wrapping_sub(1))) {
        // SAFETY: the timeline outlives the call.
        unsafe { vka_host_signal(s, tv) };
    }
    if r != VK_SUCCESS {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, SeqCst) < 8 {
            vred!("upload batch {}: {} (its images keep what they held)", tv, r);
        }
    }
    b.ub[k].val = tv;
    let mut smu = lock_smu();
    smu.retire(1, tv, at, free_blk);
}

/// Backpressure: the batches in flight hold at most 256 MiB of staging (the oldest is waited for; the
/// GPU runs them in queue order). Called where the replay thread holds no lock, so no lock is held
/// while it waits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_up_throttle() {
    if utl().is_null() {
        return;
    }
    loop {
        let udone = up_done();
        let (fl, oldest) = lock_smu().in_flight(udone);
        if (fl as f64) <= INFLIGHT || oldest == u64::MAX {
            break;
        }
        if !up_wait(oldest) {
            break;
        }
    }
}
