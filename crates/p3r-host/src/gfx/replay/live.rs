//! The replay's real side: [`Host`], the one object that answers every trait of [`super`] with the calls
//! `vka_exec.c` made.
//!
//! Each method is one call and nothing else: no condition, no log line, no lock. The state a submission
//! keeps is [`super::submission::replay`]'s, and what another thread asks goes through
//! [`super::submission::shared`]. A function of the crate is called directly; a function that is still C
//! (`vka_worker.c`, `hle_os.c`) is declared once, in the `extern "C"` block at
//! the end of this file, with the C's exact signature.

use super::buffers::{self, Bufs};
use super::clears::Clears;
use super::copy_buffer::B2T;
use super::copy_depth::DepthCopy;
use super::copy_texture::T2T;
use super::occlusion::Facts;
use super::post::{self, Post};
use super::scratch_images::Sconv;
use super::snap::SnapIo;
use super::submission::{part_begin, part_submit};
use super::sys::{Part, PartArg, GpuCounts, Sys};
use super::times::TsFacts;
use super::Driver;
use crate::gfx::device::start::{vka_init, vka_ok};
use crate::gfx::draw as drawing;
use crate::gfx::draw::indirect::Call;
use crate::gfx::draw::stats;
use crate::gfx::draw::unplaced::COUNTS;
use crate::gfx::nvn::draw_state::{DState, PClear};
use crate::gfx::nvn::obj::Tex;
use crate::gfx::nvn::rec::{CopyRegion, CopyT2T, Dispatch, Draw, DrawIdx, Scissor, SetRt};
use crate::gfx::vka::{self, v, Fmt, Img, Span};
use crate::gfx::vk::*;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};

/// `g_stat_draws`, `g_stat_ops` and `g_stat_skipped` of `vka_exec.c`: the replay's own counts of the whole
/// run. [`Sys::draw_stats`] reads them and the commands add to them.
static DRAWS: AtomicU64 = AtomicU64::new(0);
static OPS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// `mtl_stats`'s two outputs: the replay's own counts of the whole run, as `vka_exec.c:161` reads them.
pub fn stat_counts() -> (u64, u64) {
    (OPS.load(Relaxed), DRAWS.load(Relaxed))
}

/// Whether the `vk` table has an entry: the C tests `vk.vkCmdBeginQuery` before it makes the pool.
fn vk_has(name: &CStr) -> bool {
    // SAFETY: the table is filled before any thread records.
    let t = unsafe { &*ptr::addr_of!(vka::vk) };
    match name.to_bytes() {
        b"vkCmdBeginQuery" => t.vkCmdBeginQuery.is_some(),
        b"vkCmdEndQuery" => t.vkCmdEndQuery.is_some(),
        _ => false,
    }
}

/// A device entry point that is not in the `vk` table, as the C takes it through `vkGetDeviceProcAddr`:
/// looked up at its first use and kept (a timestamp is written for every segment).
macro_rules! dev_fn {
    ($t:ty, $name:literal) => {{
        static P: AtomicUsize = AtomicUsize::new(0);
        let mut p = P.load(Relaxed);
        if p == 0 {
            p = dev_lookup($name);
            P.store(p, Relaxed);
        }
        // SAFETY: the driver's entry point of that name, one pointer wide.
        #[allow(unused_unsafe)]
        let f = if p == 0 { None } else { Some(unsafe { std::mem::transmute::<usize, $t>(p) }) };
        f
    }};
}

/// `vkGetDeviceProcAddr` as a number, 0 = the driver has no such function.
fn dev_lookup(name: &CStr) -> usize {
    // SAFETY: the device is up and the name ends in a NUL.
    unsafe { vka::vkGetDeviceProcAddr(v().dev, name.as_ptr()) }.map_or(0, |f| f as usize)
}

/// `post_run`: the completion thread's walk over a submission's posts.
unsafe extern "C" fn post_run(ops: *mut c_void, n: c_int) {
    if ops.is_null() {
        return;
    }
    // SAFETY: the list [`boxed`] gave away, with its length; the fence side runs it once and leaves the
    // freeing to it, as the C's post_run frees its array.
    let posts = unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(ops.cast::<Post>(), n.max(0) as usize)) };
    let sh = super::submission::shared();
    let mut drv = Host;
    post::run(&posts, &mut drv, &sh.oq, &sh.seg, &sh.fstart, |f, ns| crate::gfx::floor::live::vka_floor_span(f, ns));
}

/// `part_submit` on the encoder thread: it touches nothing of the replay's but the timestamp pool.
unsafe extern "C" fn part_submit_c(a: *const c_void) {
    // SAFETY: the encoder copied a whole PartArg here.
    let arg = unsafe { *(a as *const PartArg) };
    let qp = super::submission::shared().times.pool();
    let mut drv = Host;
    part_submit(&mut drv, arg, qp);
}

/// `part_begin` on the encoder thread.
unsafe extern "C" fn part_begin_c(a: *const c_void) {
    // SAFETY: as above.
    let arg = unsafe { *(a as *const PartArg) };
    let qp = super::submission::shared().times.pool();
    let mut drv = Host;
    part_begin(&mut drv, arg, qp);
}

/// `seg_write`'s argument: the command buffer, the stage and the query.
#[derive(Clone, Copy)]
struct SegArg {
    cb: VkCommandBuffer,
    top: bool,
    q: u32,
}

/// `seg_write` on the encoder thread: a segment timestamp at the pool's own query.
unsafe extern "C" fn seg_write_c(a: *const c_void) {
    // SAFETY: the encoder copied a whole SegArg here.
    let w = unsafe { *(a as *const SegArg) };
    let qp = super::submission::shared().seg.pool_of();
    let mut drv = Host;
    drv.write_timestamp(w.cb, w.top, qp, w.q);
}

/// `gate_ev_wait`'s argument.
#[derive(Clone, Copy)]
struct GateArg {
    cb: VkCommandBuffer,
    ev: VkEvent,
}

/// `gate_ev_wait` on the encoder thread.
unsafe extern "C" fn gate_ev_wait_c(a: *const c_void) {
    // SAFETY: the encoder copied a whole GateArg here.
    let g = unsafe { *(a as *const GateArg) };
    let mut drv = Host;
    drv.wait_events(g.cb, g.ev);
}

/// The real host: every trait of this module answered with the calls `vka_exec.c` made.
pub struct Host;

impl Driver for Host {
    fn now_ns(&self) -> u64 {
        crate::gfx::mem::sys::now_ns()
    }
    fn guest_ns(&self) -> u64 {
        // SAFETY: no arguments.
        unsafe { guest_ns() }
    }
    fn get_query_pool_results(&mut self, pool: VkQueryPool, first: u32, count: u32, stride: u64, out: &mut [u64], flags: u32) -> VkResult {
        let Some(get) = dev_fn!(PFN_vkGetQueryPoolResults, c"vkGetQueryPoolResults") else { return VK_ERROR_FEATURE_NOT_PRESENT };
        // SAFETY: the device is up and `out` holds `out.len()` words, which is what the C's dataSize says.
        unsafe { get(v().dev, pool, first, count, out.len() * 8, out.as_mut_ptr().cast(), stride, flags) }
    }
    fn reset_query_pool(&mut self, pool: VkQueryPool, first: u32, count: u32) {
        if let Some(r) = dev_fn!(PFN_vkResetQueryPool, c"vkResetQueryPool") {
            // SAFETY: the device is up and the pool is the ring's.
            unsafe { r(v().dev, pool, first, count) };
        }
    }
    fn record_query(&mut self, pool: VkQueryPool, q: u32, end: bool, precise: bool) {
        // The C records into the command buffer being recorded (`g_cb`).
        let cb = super::submission::cur_cb();
        if end {
            // SAFETY: the command buffer is being recorded and the pool is the ring's.
            unsafe { vka::vkCmdEndQuery(cb, pool, q) };
        } else {
            // SAFETY: as above.
            unsafe { vka::vkCmdBeginQuery(cb, pool, q, if precise { VK_QUERY_CONTROL_PRECISE_BIT } else { 0 }) };
        }
    }
    fn done(&self) -> u64 {
        // SAFETY: the timeline's last done fence.
        unsafe { vka_done() }
    }
    fn oq_facts(&mut self) -> Facts {
        // DM_VK_OCCLUSION, when set, wins; DM_VK_NO_OCCLUSION is a game option that gives KEY=1 lines.
        let occlusion = crate::vka_env!("DM_VK_OCCLUSION", -1) != 0;
        let has_device = vka_ok() != 0;
        if !occlusion || !has_device {
            return Facts { occlusion, has_device, host_query_reset: false, precise: false, pool: VkQueryPool::NULL, pool_result: VK_ERROR_FEATURE_NOT_PRESENT };
        }
        let mut f12 = VkPhysicalDeviceVulkan12Features { sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, ..Default::default() };
        let mut f2 = VkPhysicalDeviceFeatures2 { sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, pNext: ptr::from_mut(&mut f12).cast(), ..Default::default() };
        // SAFETY: the device is up and both structs outlive the call.
        unsafe { vka::vkGetPhysicalDeviceFeatures2(v().pd, &mut f2) };
        let hreset = dev_fn!(PFN_vkResetQueryPool, c"vkResetQueryPool").is_some();
        let get = dev_fn!(PFN_vkGetQueryPoolResults, c"vkGetQueryPoolResults").is_some();
        let host_query_reset = f12.hostQueryReset != 0 && hreset;
        let precise = f2.features.occlusionQueryPrecise != 0;
        let mut pool = VkQueryPool::NULL;
        let mut r = VK_ERROR_FEATURE_NOT_PRESENT;
        if let Some(create) = dev_fn!(PFN_vkCreateQueryPool, c"vkCreateQueryPool") {
            if host_query_reset && get && vk_has(c"vkCmdBeginQuery") && vk_has(c"vkCmdEndQuery") {
                let ci = VkQueryPoolCreateInfo { sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, queryType: VK_QUERY_TYPE_OCCLUSION, queryCount: super::occlusion::OQ_N as u32, ..Default::default() };
                // SAFETY: the device is up and `ci` and `pool` outlive the call.
                r = unsafe { create(v().dev, &ci, ptr::null(), &mut pool) };
            }
        }
        if r != VK_SUCCESS {
            pool = VkQueryPool::NULL;
        }
        Facts { occlusion, has_device, host_query_reset, precise, pool, pool_result: r }
    }
}

impl Sys for Host {
    fn init(&mut self) -> bool {
        vka_init() != 0
    }
    fn hung(&self) -> bool {
        // SAFETY: the device's hang flag.
        unsafe { vka_hung() != 0 }
    }
    fn hang_ns(&self) -> u64 {
        // SAFETY: DM_VK_HANG_S.
        unsafe { vka_hang_ns() }
    }
    fn fence_next(&mut self) -> u64 {
        // SAFETY: the submit thread reserves the next fence.
        unsafe { vka_fence_next() }
    }
    fn fence_last(&self) -> u64 {
        // SAFETY: the last fence reserved.
        unsafe { vka_fence_last() }
    }
    fn wait_done(&mut self, fence: u64, timeout_ns: u64) -> bool {
        // SAFETY: the fence is one this run reserved.
        unsafe { vka_wait_done(fence, timeout_ns) != 0 }
    }
    fn fence_cpu(&mut self, fence: u64, posts: Vec<Post>) {
        let (p, n) = boxed(posts);
        // SAFETY: the list is n posts and post_run frees it.
        unsafe { vka_fence_cpu(fence, p, n, Some(post_run)) };
    }
    fn fence_post(&mut self, fence: u64, posts: Vec<Post>) {
        let (p, n) = boxed(posts);
        // SAFETY: as above.
        unsafe { vka_fence_post(fence, p, n, Some(post_run)) };
    }
    fn scratch_retire(&mut self, fence: u64) {
        // SAFETY: the fence is one this run reserved.
        unsafe { vka_scratch_retire(fence) };
    }
    fn gpu_floor(&mut self) {
        crate::gfx::floor::live::vka_gpu_floor();
    }
    fn ctl_sub(&mut self) {
        // SAFETY: the switches' queue.
        unsafe { vka_ctl_sub() };
    }
    fn perf_thread(&mut self, nice: c_int) {
        crate::gfx::perf::live::vka_perf_thread(nice);
    }
    fn tid(&self) -> c_int {
        // SAFETY: no arguments.
        unsafe { libc::syscall(libc::SYS_gettid) as c_int }
    }
    fn priority(&mut self) -> Option<c_int> {
        // SAFETY: no arguments; errno says whether it failed, and the C reads a failure as priority 0.
        // SAFETY: this thread's own errno: a priority of -1 is an answer, only errno tells an error.
        unsafe { *libc::__errno() = 0 };
        let p = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let e = unsafe { *libc::__errno() };
        if e != 0 { None } else { Some(p) }
    }
    fn set_priority(&mut self, nice: c_int) -> Option<c_int> {
        // SAFETY: no arguments beyond the priority.
        let r = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
        if r != 0 { Some(unsafe { *libc::__errno() }) } else { None }
    }
    fn draw_stats(&self) -> (u64, u64, u64) {
        (DRAWS.load(Relaxed), OPS.load(Relaxed), SKIPPED.load(Relaxed))
    }
    fn draws_skipped(&self) -> u64 {
        stats::draw_stats().1
    }
    fn create_command_pool(&mut self) -> Option<VkCommandPool> {
        // SAFETY: the device is up, and both structs outlive the call.
        unsafe {
            let pi = VkCommandPoolCreateInfo { flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, queueFamilyIndex: v().qf, ..Default::default() };
            let mut pool = VkCommandPool::NULL;
            if vka::vkCreateCommandPool(v().dev, &pi, ptr::null(), &mut pool) != VK_SUCCESS {
                return None;
            }
            Some(pool)
        }
    }
    fn allocate(&mut self, pool: VkCommandPool, n: u32) -> Option<Vec<VkCommandBuffer>> {
        // SAFETY: the device is up and the array holds n command buffers.
        unsafe {
            let ai = VkCommandBufferAllocateInfo { sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, commandPool: pool, level: VK_COMMAND_BUFFER_LEVEL_PRIMARY, commandBufferCount: n, ..Default::default() };
            let mut cbs = vec![VkCommandBuffer::NULL; n as usize];
            if vka::vkAllocateCommandBuffers(v().dev, &ai, cbs.as_mut_ptr()) != VK_SUCCESS {
                return None;
            }
            Some(cbs)
        }
    }
    fn reset_command_buffer(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the command buffer belongs to a slot of this run.
        unsafe { vka::vkResetCommandBuffer(cb, 0) };
    }
    fn begin_command_buffer(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the command buffer was just reset and the info outlives the call.
        unsafe {
            let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
            vka::vkBeginCommandBuffer(cb, &bi)
        };
    }
    fn end_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkEndCommandBuffer(cb) }
    }
    fn wait_for_fences(&mut self, fence: VkFence, timeout_ns: u64) -> bool {
        // SAFETY: the fence is one this run made.
        unsafe { vka::vkWaitForFences(v().dev, 1, &fence, VK_TRUE, timeout_ns) == VK_SUCCESS }
    }
    fn reset_fences(&mut self, fence: VkFence) {
        // SAFETY: the fence is one this run made.
        unsafe { vka::vkResetFences(v().dev, 1, &fence) };
    }
    fn create_fence(&mut self) -> Option<VkFence> {
        // SAFETY: the device is up and both outlive the call.
        unsafe {
            let fi = VkFenceCreateInfo::default();
            let mut f = VkFence::NULL;
            if vka::vkCreateFence(v().dev, &fi, ptr::null(), &mut f) != VK_SUCCESS {
                return None;
            }
            Some(f)
        }
    }
    fn host_barrier(&mut self, cb: VkCommandBuffer) {
        let mb = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, srcAccessMask: VK_ACCESS_MEMORY_WRITE_BIT, dstAccessMask: VK_ACCESS_HOST_READ_BIT | VK_ACCESS_HOST_WRITE_BIT, ..Default::default() };
        // SAFETY: the command buffer is being recorded and the barrier outlives the call.
        unsafe { vka::vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, ptr::null(), 0, ptr::null()) };
    }
    fn wait_events(&mut self, cb: VkCommandBuffer, ev: VkEvent) {
        let mb = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, srcAccessMask: VK_ACCESS_HOST_WRITE_BIT, dstAccessMask: VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT, ..Default::default() };
        // SAFETY: the command buffer is being recorded and the barrier outlives the call.
        unsafe { vka::vkCmdWaitEvents(cb, 1, &ev, VK_PIPELINE_STAGE_HOST_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 1, &mb, 0, ptr::null(), 0, ptr::null()) };
    }
    fn ts_facts(&self) -> TsFacts {
        // SAFETY: the device is up, the arrays hold what the counts say and both structs outlive the calls.
        unsafe {
            let mut nq = 0u32;
            vka::vkGetPhysicalDeviceQueueFamilyProperties(v().pd, &mut nq, ptr::null_mut());
            let mut qp = [VkQueueFamilyProperties::default(); 16];
            let mut n = nq.min(16);
            vka::vkGetPhysicalDeviceQueueFamilyProperties(v().pd, &mut n, qp.as_mut_ptr());
            let has = v().qf < n && qp[v().qf as usize].timestampValidBits != 0;
            let period = f64::from(v().props.limits.timestampPeriod);
            let mut pool = VkQueryPool::NULL;
            if has && period > 0.0 {
                if let Some(create) = dev_fn!(PFN_vkCreateQueryPool, c"vkCreateQueryPool") {
                    let ci = VkQueryPoolCreateInfo { sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, queryType: VK_QUERY_TYPE_TIMESTAMP, queryCount: (super::submission::NSLOT * super::times::QPS as usize) as u32, ..Default::default() };
                    if create(v().dev, &ci, ptr::null(), &mut pool) != VK_SUCCESS {
                        pool = VkQueryPool::NULL;
                    }
                }
            }
            TsFacts { has_timestamps: has, period_ns: period, pool }
        }
    }
    fn reset_queries(&mut self, cb: VkCommandBuffer, pool: VkQueryPool, first: u32, count: u32) {
        if let Some(r) = dev_fn!(PFN_vkCmdResetQueryPool, c"vkCmdResetQueryPool") {
            // SAFETY: the command buffer is being recorded and the pool is the slot's.
            unsafe { r(cb, pool, first, count) };
        }
    }
    fn write_timestamp(&mut self, cb: VkCommandBuffer, top: bool, pool: VkQueryPool, q: u32) {
        if let Some(w) = dev_fn!(PFN_vkCmdWriteTimestamp, c"vkCmdWriteTimestamp") {
            // SAFETY: the command buffer is being recorded and the pool is the slot's.
            unsafe { w(cb, if top { VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT } else { VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT }, pool, q) };
        }
    }
    fn create_query_pool(&mut self, count: u32) -> Option<VkQueryPool> {
        let create = dev_fn!(PFN_vkCreateQueryPool, c"vkCreateQueryPool")?;
        // SAFETY: the device is up and both outlive the call.
        unsafe {
            let ci = VkQueryPoolCreateInfo { sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, queryType: VK_QUERY_TYPE_TIMESTAMP, queryCount: count, ..Default::default() };
            let mut pool = VkQueryPool::NULL;
            if create(v().dev, &ci, ptr::null(), &mut pool) != VK_SUCCESS {
                return None;
            }
            Some(pool)
        }
    }
    fn enc_start(&mut self, cb: VkCommandBuffer) {
        crate::gfx::enc::live::vka_enc_start(cb);
    }
    fn enc_stop(&mut self) {
        crate::gfx::enc::live::vka_enc_stop();
    }
    fn enc_sync(&mut self) {
        crate::gfx::enc::live::vka_enc_sync();
    }
    fn enc_call(&mut self, part: Part, arg: PartArg) -> bool {
        let (f, a) = match part {
            Part::Submit => (part_submit_c as unsafe extern "C" fn(*const c_void), arg),
            Part::Begin => (part_begin_c as unsafe extern "C" fn(*const c_void), arg),
        };
        // SAFETY: the argument is a whole PartArg and lives until the call returns.
        (unsafe { crate::gfx::enc::live::vka_enc_call(f, ptr::from_ref(&a).cast(), std::mem::size_of::<PartArg>()) }) != 0
    }
    fn enc_switch(&mut self, cb: VkCommandBuffer) {
        crate::gfx::enc::live::vka_enc_switch(cb);
    }
    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Submit);
    }
    fn gbar_game(&mut self, cb: VkCommandBuffer, bits: u32) -> bool {
        crate::gfx::gbar::live::vka_gbar_game(cb, bits) != 0
    }
    fn addr_ok(&self, addr: u64, len: u64) -> bool {
        // SAFETY: the three out pointers are not read.
        unsafe { crate::gfx::mem::capi::vka_addr(addr, len, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != 0 }
    }
    fn tex_prepare(&mut self, cb: VkCommandBuffer, fence: u64) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka_tex_prepare(cb, fence) };
    }
    fn draw_sub_begin(&mut self, cb: VkCommandBuffer, slot: usize) {
        // SAFETY: the command buffer is being recorded, on this thread.
        unsafe { drawing::sub::begin(cb, slot as u32) };
    }
    fn pso_pause(&mut self, on: bool) {
        // SAFETY: the pipeline threads' lock.
        unsafe { crate::gfx::pso::capi::vka_pso_pause(on as c_int) };
    }
    fn gbar_cb(&mut self, cb: VkCommandBuffer) {
        crate::gfx::gbar::live::vka_gbar_cb(cb);
    }
    fn gbar_settle(&mut self, cb: VkCommandBuffer) {
        crate::gfx::gbar::live::vka_gbar_settle(cb);
    }
    fn ub_flush(&mut self) {
        // SAFETY: the replay's thread.
        let d = unsafe { drawing::draw() };
        d.ub_flush_outside(d.pass.is_open());
    }
    fn up_flush(&mut self) {
        // SAFETY: the open batch is this thread's.
        unsafe { vka_up_flush() };
    }
    fn up_throttle(&mut self) {
        // SAFETY: as above.
        unsafe { vka_up_throttle() };
    }
    fn tex_gw_part(&mut self) {
        // SAFETY: the writes recorded so far are on the queue from here.
        unsafe { vka_tex_gw_part() };
        crate::gfx::tex::refresh::barrier();
    }
    fn tex_gw_commit(&mut self, fence: u64) {
        // SAFETY: the fence is one this run reserved.
        unsafe { vka_tex_gw_commit(fence) };
        // another submission: its first reader looks for stores of this one
        crate::gfx::tex::refresh::barrier();
    }
    fn disp_settle(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the replay's thread.
        drawing::dispatch::live::settle(unsafe { drawing::draw() }, cb);
    }
    fn tex_writeback(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka_tex_writeback(cb) };
    }
    fn tex_pfb_commit(&mut self, cb: VkCommandBuffer, fence: u64) {
        // SAFETY: the command buffer is being recorded and the fence is this run's.
        unsafe { vka_tex_pfb_commit(cb, fence) };
    }
    fn rp_end(&mut self) {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.rp_end();
    }
    fn rp_split_ok(&mut self, rt: &SetRt, has_rt: c_int) -> bool {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.split_ok(rt, has_rt != 0)
    }
    fn rp_is_open(&self) -> bool {
        drawing::pass::is_open_now()
    }
    fn rp_set_rt(&mut self, rt: &SetRt) {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.set_rt(rt);
    }
    fn rp_game_barrier(&mut self, _bits: u32) -> bool {
        crate::gfx::tex::refresh::barrier();
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.game_barrier()
    }
    fn ub_defer(&mut self, dst: u64, n: u64, data: *const u8) -> bool {
        // SAFETY: the replay's thread; the data holds n bytes.
        unsafe { drawing::draw().ub_defer(dst, n, data) }
    }
    fn mdi_gpu(&mut self, indexed: c_int, prim: c_int, n: u32, stride: u32) -> bool {
        drawing::body::mdi_gpu(indexed != 0, prim, n, stride)
    }
    fn state_op(&mut self, d: &mut DState, op: u32, a: *const u8) -> bool {
        // SAFETY: the draw state is the active queue's and the record lies at a; no borrow of the draw path's
        // state is held.
        unsafe { drawing::state::op(d, op, a.cast()) }
    }
    fn draw(&mut self, d: &mut DState, rt: &SetRt, has_rt: c_int, sc: &Scissor, has_sc: c_int, dw: Option<&Draw>, di: Option<&DrawIdx>) {
        let call = match (dw, di) {
            (Some(x), _) => Call::Arrays(*x),
            (None, Some(x)) => Call::Elements(*x),
            (None, None) => return,
        };
        // SAFETY: the replay's thread; the state and the records are the active queue's and this record's.
        unsafe { drawing::body::draw(drawing::draw(), d, rt, has_rt != 0, sc, has_sc != 0, call) };
    }
    fn dispatch(&mut self, d: &mut DState, dp: &Dispatch) {
        // SAFETY: as above.
        unsafe { drawing::dispatch::dispatch(&mut drawing::live::Live, drawing::draw(), d, dp) };
    }
    fn wait_pass(&mut self, op: u32, a: *const u8, rec: *const u8) -> bool {
        // SAFETY: the record and the wait lie in the stream being replayed.
        unsafe { vka_wait_pass(op, a.cast(), rec) != 0 }
    }
    fn event_replayed(&mut self, w: *mut u32, mode: u32, v: u32) {
        // SAFETY: w is the game's event word.
        unsafe { vka_event_replayed(w, mode, v) };
    }
    fn stat_draw(&mut self) {
        DRAWS.fetch_add(1, Relaxed);
    }
    fn stat_skip(&mut self) {
        SKIPPED.fetch_add(1, Relaxed);
    }
    fn rp_open_for(&mut self, rt: &SetRt, has_rt: c_int) -> bool {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.open_for(rt, has_rt != 0)
    }
    fn rp_depth(&mut self) -> (u32, u32) {
        // SAFETY: the replay's thread.
        let (_, w, h) = unsafe { drawing::draw() }.pass.depth();
        (w, h)
    }
    fn draw_cb_switch(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.cb_switch(cb, drawing::invalidate);
    }
    fn gate_sem(&self) -> VkSemaphore {
        crate::gfx::gate::live::vka_gate_sem()
    }
    fn submit(&mut self, cb: VkCommandBuffer, gate: u64) -> VkResult {
        // The part waits for the gate when it has one; `part_submit` gives 0 when there is no semaphore.
        let gs = if gate != 0 { crate::gfx::gate::live::vka_gate_sem() } else { VkSemaphore::NULL };
        let st = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
        // SAFETY: the three arrays hold one entry each and outlive the call.
        unsafe { crate::gfx::submit::live::vka_submit(cb, 0, u32::from(!gs.is_null()), &gs, &gate, &st, VkSemaphore::NULL) }
    }
    fn submit_fence(&mut self, cb: VkCommandBuffer, signal: u64, fence: VkFence, gate: u64) -> VkResult {
        // SAFETY: as above.
        unsafe { crate::gfx::submit::live::vka_submit_fence(cb, signal, fence, gate) }
    }
    fn host_signal(&mut self, value: u64) -> VkResult {
        // SAFETY: the device is up and the queue's lock is taken by `queue`.
        unsafe {
            let d = v();
            // The C takes the queue's lock around the signal and the raise of tl_queued together.
            d.queue(|_| {
                let r = crate::gfx::submit::live::vka_host_signal(d.tl, value);
                if r == VK_SUCCESS && value > d.tl_queued.load(SeqCst) {
                    d.tl_queued.store(value, Release);
                }
                r
            })
        }
    }
    fn qtrace(&mut self, kind: c_int, queue: u64, fence: u64, a: u32) {
        // SAFETY: no watched word.
        unsafe { vka_qtrace(kind, queue, fence, 0, a, 0, 0, 0, ptr::null()) };
    }
    fn qtrace_dump(&mut self) {
        // SAFETY: the trace's own buffer.
        unsafe { vka_qtrace_dump() };
    }
    fn enc_seg_write(&mut self, cb: VkCommandBuffer, pool: VkQueryPool, top: bool, q: u32) -> bool {
        let _ = pool; // the C's seg_write writes at g_sqp, which is the shared pool
        let w = SegArg { cb, top, q };
        // SAFETY: the argument is a whole SegArg and lives until the call returns.
        (unsafe { crate::gfx::enc::live::vka_enc_call(seg_write_c, ptr::from_ref(&w).cast(), std::mem::size_of::<SegArg>()) }) != 0
    }
    fn enc_gate_wait(&mut self, cb: VkCommandBuffer, ev: VkEvent) -> bool {
        let g = GateArg { cb, ev };
        // SAFETY: the argument is a whole GateArg and lives until the call returns.
        (unsafe { crate::gfx::enc::live::vka_enc_call(gate_ev_wait_c, ptr::from_ref(&g).cast(), std::mem::size_of::<GateArg>()) }) != 0
    }
    fn threshold(&self) -> c_int {
        crate::vka_env!("DM_VK_SKIP_WARN", super::notes::SKS_DEFAULT_PCT)
    }
    fn stats_on(&self) -> bool {
        crate::vka_env!("DM_VK_STATS", 1) != 0
    }
    fn gpu_counts(&self) -> GpuCounts {
        // SAFETY: the two counters are plain atomics of the barriers.
        unsafe { GpuCounts { passes: COUNTS.render_passes(), barriers: vka_n_bar, scoped: vka_n_sbar } }
    }
    fn draw_prof(&mut self, draws: f64) -> String {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.disp.stats.prof_line(false, draws, drawing::dispatch::live::tick_us(), &mut [0, 0])
    }
    fn enc_stats(&mut self, frames: f64) -> String {
        stats_str(|b, n| unsafe { crate::gfx::enc::live::vka_enc_stats(b, n, frames) })
    }
    fn floor_stats(&mut self) -> String {
        stats_str(|b, n| unsafe { crate::gfx::floor::live::vka_floor_stats(b, n) })
    }
    fn rp_bar_stats(&mut self, frames: f64) -> String {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.bar_stats(frames)
    }
    fn rp_dfeed_stats(&mut self, frames: f64) -> String {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.pass.dfeed_stats(frames)
    }
    fn gbar_stats(&mut self, frames: f64) -> String {
        stats_str(|b, n| unsafe { crate::gfx::gbar::live::vka_gbar_stats(b, n, frames) })
    }
    fn bar_causes(&mut self, frames: f64) -> String {
        crate::gfx::tex::barrier::CAUSES.line(frames, crate::gfx::tex::barrier::scope())
    }
    fn drv_memo_stats(&mut self) -> String {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.drv_memo_stats()
    }
    fn tbuf_stats(&mut self, frames: f64) -> String {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.texel.stats(frames)
    }
    fn draw_unplaced(&mut self) -> String {
        stats::unplaced_line()
    }
    fn disp_census(&mut self, f: u64) {
        // SAFETY: the replay's thread.
        drawing::dispatch::live::census(unsafe { drawing::draw() }, f);
    }
    fn ctl_frame(&mut self, f: u64) {
        // SAFETY: the per-frame counters.
        unsafe { vka_ctl_frame(f) };
    }
    fn draw_skips(&self) -> (u64, [u64; super::notes::SKS_N], u64) {
        let (dev, work, other) = stats::skips();
        (work, dev, other)
    }
    fn draw_warm_skips(&self) -> u64 {
        stats::warm_skips()
    }
    fn pso_waiting(&self) -> c_int {
        // SAFETY: the pipeline threads' counters.
        unsafe { crate::gfx::pso::capi::vka_pso_waiting() }
    }
}

/// A post list as the C's `malloc`ed array: the pointer and its length. The callee frees it.
fn boxed(posts: Vec<Post>) -> (*mut c_void, c_int) {
    if posts.is_empty() {
        return (ptr::null_mut(), 0);
    }
    let b: Box<[Post]> = posts.into_boxed_slice();
    let n = b.len() as c_int;
    (Box::into_raw(b).cast(), n)
}

/// One statistics line: the C's buffer, empty when nothing is said.
fn stats_str(f: impl FnOnce(*mut c_char, usize)) -> String {
    let mut b = [0u8; 1400]; // the longest of the C's (the res scale line)
    f(b.as_mut_ptr().cast(), b.len());
    let n = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

impl Bufs for Host {
    fn tex_gw_copy(&mut self, src: u64, dst: u64, n: u64) {
        // SAFETY: the range lies in guest memory.
        unsafe { vka_tex_gw_copy(src, dst, n) };
    }
    fn tex_gw_fill(&mut self, dst: u64, n: u64, value: u32) {
        // SAFETY: as above.
        unsafe { vka_tex_gw_fill(dst, n, value) };
    }
    fn tex_gw_update(&mut self, dst: u64, n: u64, data: *const u8) {
        // SAFETY: the data holds n bytes.
        unsafe { vka_tex_gw_update(dst, n, data.cast()) };
    }
    fn gpu_addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, VkDeviceSize) {
        let mut b = VkBuffer::NULL;
        let mut o = 0u64;
        // SAFETY: two out parameters the C writes.
        let k = unsafe { vka_gpu_addr_run(addr, len, &mut b, &mut o) };
        (k, b, o)
    }
    fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<buffers::Span> {
        let mut s = Span { buf: VkBuffer::NULL, ptr: ptr::null_mut(), off: 0 };
        // SAFETY: the out parameter is a whole span.
        if unsafe { vka_scratch(n, align, &mut s) } == 0 {
            return None;
        }
        Some(buffers::Span { buf: s.buf, ptr: s.ptr, off: s.off })
    }
    fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize) {
        let c = VkBufferCopy { srcOffset: src_off, dstOffset: dst_off, size: n };
        // SAFETY: the command buffer is being recorded and the region outlives the call.
        unsafe { vka::vkCmdCopyBuffer(cb, src, dst, 1, &c) };
    }
    fn cmd_fill_buffer(&mut self, cb: VkCommandBuffer, buf: VkBuffer, off: VkDeviceSize, n: VkDeviceSize, value: u32) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkCmdFillBuffer(cb, buf, off, n, value) };
    }
}

impl Clears for Host {
    fn rp_prep_clear(&mut self, rt: &SetRt, has_rt: c_int) {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.rp_prep_clear(rt, has_rt != 0);
    }
    fn rp_clear(&mut self, rt: &SetRt, has_rt: c_int, _d: &DState, c: &PClear) -> bool {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.rp_clear(rt, has_rt != 0, c)
    }
    fn rp_end(&mut self) {
        // SAFETY: the replay's thread.
        unsafe { drawing::draw() }.rp_end();
    }
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        // SAFETY: the texture is the record's and the command buffer is being recorded.
        unsafe { vka_tex_get(t.cast(), cb) }
    }
    fn fmt_of(&mut self, nvn_format: c_int) -> Option<Fmt> {
        // SAFETY: the out parameter is a whole format.
        unsafe {
            let mut f = Fmt::default();
            if vka_fmt_of(nvn_format, &mut f) == 0 {
                return None;
            }
            Some(f)
        }
    }
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
        // SAFETY: the image is held and the command buffer is being recorded.
        unsafe { vka_tex_own(im, cb) };
    }
    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32) -> Option<VkImageView> {
        // SAFETY: the image is held.
        let view = unsafe { vka_view(im, fmt, ty, aspect, level, nlevels, layer, nlayers, ptr::null()) };
        if view.is_null() { None } else { Some(view) }
    }
    fn img_written(&mut self, im: *mut Img) {
        // SAFETY: the image is held, and the site is this call's.
        unsafe { vka_img_written_at(im, -1, c"gfx/replay/live.rs".as_ptr(), line!() as c_int) };
    }
    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Clear);
    }
    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: VkPipelineStageFlags, src_acc: VkAccessFlags, dst: VkPipelineStageFlags, dst_acc: VkAccessFlags) {
        // SAFETY: the name is a compile-time string and the line is this call's.
        unsafe { vka_barrier_stages_at(cb, src, src_acc, dst, dst_acc, c"gfx/replay/live.rs".as_ptr(), line!() as c_int) };
    }
    fn dyn_invalidate(&mut self) {
        drawing::invalidate();
    }
    fn count_op(&mut self) {
        OPS.fetch_add(1, Relaxed);
    }
    fn count_pclear(&mut self) {
        super::submission::shared().clocks.pclears.fetch_add(1, Relaxed);
    }
    fn rb_track(&self) -> bool {
        false // texture readback for companion programs is not in this app
    }
    fn set_rb_color(&mut self, _v: u8) {}
    fn cmd_clear_color_image(&mut self, cb: VkCommandBuffer, img: VkImage, value: &VkClearColorValue, range: &VkImageSubresourceRange) {
        // SAFETY: the command buffer is being recorded and both structs outlive the call.
        unsafe { vka::vkCmdClearColorImage(cb, img, VK_IMAGE_LAYOUT_GENERAL, value, 1, range) };
    }
    fn cmd_clear_depth_stencil_image(&mut self, cb: VkCommandBuffer, img: VkImage, value: &VkClearDepthStencilValue, range: &VkImageSubresourceRange) {
        // SAFETY: as above.
        unsafe { vka::vkCmdClearDepthStencilImage(cb, img, VK_IMAGE_LAYOUT_GENERAL, value, 1, range) };
    }
    fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
        // SAFETY: as above.
        unsafe { vka::vkCmdBeginRendering(cb, ri) };
    }
    fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkCmdEndRendering(cb) };
    }
    fn cmd_clear_attachments(&mut self, cb: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect) {
        // SAFETY: as above.
        unsafe { vka::vkCmdClearAttachments(cb, 1, ca, 1, cr) };
    }
    fn dev(&self) -> VkDevice {
        // SAFETY: the device is loaded.
        unsafe { v().dev }
    }
    fn create_pipeline_layout(&mut self, li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
        // SAFETY: the device is loaded and the layouts outlive the call.
        unsafe { vka::vkCreatePipelineLayout(v().dev, li, ptr::null(), out) }
    }
    fn create_shader_module(&mut self, mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
        // SAFETY: the device is loaded and the module outlives the call.
        unsafe { vka::vkCreateShaderModule(v().dev, mv, ptr::null(), out) }
    }
    fn create_graphics_pipelines(&mut self, gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
        // SAFETY: the device is loaded and the pipeline outlives the call.
        unsafe { vka::vkCreateGraphicsPipelines(v().dev, VkPipelineCache::NULL, 1, gi, ptr::null(), out) }
    }
    fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_GRAPHICS, p) };
    }
    fn cmd_push_constants(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, stages: VkShaderStageFlags, data: *const u8, size: u32) {
        // SAFETY: the command buffer is being recorded and `data` holds `size` bytes.
        unsafe { vka::vkCmdPushConstants(cb, layout, stages, 0, size, data.cast()) };
    }
    fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, vp: &VkViewport) {
        // SAFETY: the command buffer is being recorded and the viewport outlives the call.
        unsafe { vka::vkCmdSetViewport(cb, 0, 1, vp) };
    }
    fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, rc: &VkRect2D) {
        // SAFETY: as above.
        unsafe { vka::vkCmdSetScissor(cb, 0, 1, rc) };
    }
    fn cmd_set_stencil_write_mask(&mut self, cb: VkCommandBuffer, mask: u32) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkCmdSetStencilWriteMask(cb, VK_STENCIL_FACE_FRONT_AND_BACK, mask) };
    }
    fn cmd_set_stencil_reference(&mut self, cb: VkCommandBuffer, value: u32) {
        // SAFETY: as above.
        unsafe { vka::vkCmdSetStencilReference(cb, VK_STENCIL_FACE_FRONT_AND_BACK, value) };
    }
    fn cmd_draw(&mut self, cb: VkCommandBuffer) {
        // SAFETY: the command buffer is being recorded.
        unsafe { vka::vkCmdDraw(cb, 3, 1, 0, 0) };
    }
}

impl B2T for Host {
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        Clears::tex_get(self, t, cb)
    }
    fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        // SAFETY: the texture is the record's and the command buffer is being recorded.
        let im = unsafe { vka_tex_get_src(t.cast(), cb) };
        // SAFETY: a live image, or null.
        if !im.is_null() && unsafe { (*im).d.target } == crate::gfx::tex_layout::TARGET_BUFFER {
            crate::gfx::tex::refresh::flush(cb);
        }
        im
    }
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
        Clears::tex_own(self, im, cb);
    }
    fn gpu_addr(&mut self, addr: u64, len: u64) -> Option<(VkBuffer, VkDeviceSize)> {
        let mut b = VkBuffer::NULL;
        let mut o = 0u64;
        // SAFETY: two out parameters the C writes.
        if unsafe { vka_gpu_addr(addr, len, &mut b, &mut o) } == 0 {
            return None;
        }
        Some((b, o))
    }
    fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<buffers::Span> {
        Bufs::scratch(self, n, align)
    }
    fn cpu_read_gpu(&mut self, src: u64, n: u64, out: *mut u8) -> bool {
        // SAFETY: the caller's block of n bytes.
        (unsafe { vka_cpu_read_gpu(src, n, out.cast()) }) != 0
    }
    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Copy);
    }
    fn img_written(&mut self, im: *mut Img) {
        Clears::img_written(self, im);
    }
    fn tex_slots_now(&mut self, im: *mut Img) {
        // SAFETY: the image is held.
        unsafe { vka_tex_slots_now(im) };
    }
    fn tex_gw_opaque(&mut self, dst: u64, n: u64) {
        // SAFETY: the block is the guest's.
        unsafe { vka_tex_gw_opaque(dst, n) };
    }
    fn tex_b2t_mirror(&mut self, cb: VkCommandBuffer, im: *const Img, t: *const Tex, level: u32, layer: u32, r: &CopyRegion, sbuf: VkBuffer, soff: VkDeviceSize, row: usize, span: usize) -> bool {
        // SAFETY: the image and the texture are held, the region and the buffer are the copy's.
        (unsafe { vka_tex_b2t_mirror(cb, im, t, level, layer, r, sbuf, soff, row, span) }) != 0
    }
    fn own_mips(&mut self, cb: VkCommandBuffer, im: *mut Img, src: u64, p: &super::copy_buffer::Plan) {
        // SAFETY: gpu_addr found the copy's whole span in placed guest memory, which the CPU reads at its address.
        let bytes = unsafe { std::slice::from_raw_parts(src as *const u8, p.span as usize) };
        crate::gfx::tex::own_mips::fill(&mut crate::gfx::tex::cache::lock(), im, cb, bytes, p.row);
    }
    fn count_op(&mut self) {
        Clears::count_op(self);
    }
    fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize) {
        Bufs::cmd_copy_buffer(self, cb, src, src_off, dst, dst_off, n);
    }
    fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, buf: VkBuffer, img: VkImage, regions: &[VkBufferImageCopy]) {
        // SAFETY: the command buffer is being recorded and the regions outlive the call.
        unsafe { vka::vkCmdCopyBufferToImage(cb, buf, img, VK_IMAGE_LAYOUT_GENERAL, regions.len() as u32, regions.as_ptr()) };
    }
    fn cmd_copy_image_to_buffer(&mut self, cb: VkCommandBuffer, img: VkImage, buf: VkBuffer, regions: &[VkBufferImageCopy]) {
        // SAFETY: as above.
        unsafe { vka::vkCmdCopyImageToBuffer(cb, img, VK_IMAGE_LAYOUT_GENERAL, buf, regions.len() as u32, regions.as_ptr()) };
    }
    fn snap_io(&mut self) -> &mut dyn SnapIo {
        self
    }
}

impl Sconv for Host {
    fn dev(&self) -> VkDevice {
        // SAFETY: the device is loaded.
        unsafe { v().dev }
    }
    fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
        // SAFETY: the device is loaded and the image outlives the call.
        unsafe { vka::vkCreateImage(v().dev, ci, ptr::null(), out) }
    }
    fn image_memory_requirements(&mut self, img: VkImage, out: &mut VkMemoryRequirements) {
        // SAFETY: the device is loaded and the image is live.
        unsafe { vka::vkGetImageMemoryRequirements(v().dev, img, out) };
    }
    fn mem_type(&mut self, bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
        // SAFETY: the hooks table is loaded.
        unsafe { crate::gfx::device::hooks::vka_mem_type(bits, want, avoid) }
    }
    fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
        // SAFETY: the device is loaded and the block outlives the call.
        unsafe { vka::vkAllocateMemory(v().dev, ai, ptr::null(), out) }
    }
    fn bind_image_memory(&mut self, img: VkImage, dm: VkDeviceMemory, off: VkDeviceSize) -> VkResult {
        // SAFETY: the device is loaded and both handles are live.
        unsafe { vka::vkBindImageMemory(v().dev, img, dm, off) }
    }
    fn destroy_image(&mut self, img: VkImage) {
        // SAFETY: the device is loaded and the image is live.
        unsafe { vka::vkDestroyImage(v().dev, img, ptr::null()) };
    }
    fn free_memory(&mut self, dm: VkDeviceMemory) {
        // SAFETY: the device is loaded and the block is live.
        unsafe { vka::vkFreeMemory(v().dev, dm, ptr::null()) };
    }
    fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, aspect: VkImageAspectFlags, from: VkImageLayout, to: VkImageLayout) {
        // SAFETY: the command buffer is being recorded and the image is live.
        unsafe { vka_img_barrier(cb, img, aspect, from, to) };
    }
}

impl DepthCopy for Host {
    fn push_desc(&self) -> c_int {
        // SAFETY: the device is loaded.
        unsafe { v().push_desc }
    }
    fn create_descriptor_set_layout(&mut self, ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
        // SAFETY: the device is loaded and the layout outlives the call.
        unsafe { vka::vkCreateDescriptorSetLayout(v().dev, ci, ptr::null(), out) }
    }
    fn create_pipeline_layout(&mut self, li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
        Clears::create_pipeline_layout(self, li, out)
    }
    fn create_shader_module(&mut self, mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
        Clears::create_shader_module(self, mv, out)
    }
    fn create_sampler(&mut self, si: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
        // SAFETY: the device is loaded and the sampler outlives the call.
        unsafe { vka::vkCreateSampler(v().dev, si, ptr::null(), out) }
    }
    fn create_graphics_pipelines(&mut self, gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
        Clears::create_graphics_pipelines(self, gi, out)
    }
    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32) -> Option<VkImageView> {
        Clears::view(self, im, fmt, ty, aspect, level, nlevels, layer, nlayers)
    }
    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Copy);
    }
    fn dyn_invalidate(&mut self) {
        Clears::dyn_invalidate(self);
    }
    fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
        Clears::cmd_begin_rendering(self, cb, ri);
    }
    fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
        Clears::cmd_bind_pipeline(self, cb, p);
    }
    fn cmd_push_descriptor_set(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, w: &VkWriteDescriptorSet) {
        // SAFETY: the command buffer is being recorded and the write outlives the call.
        unsafe { vka::vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_GRAPHICS, layout, 0, 1, w) };
    }
    fn cmd_push_constants(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, stages: VkShaderStageFlags, data: *const u8, size: u32) {
        Clears::cmd_push_constants(self, cb, layout, stages, data, size);
    }
    fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, vp: &VkViewport) {
        Clears::cmd_set_viewport(self, cb, vp);
    }
    fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, rc: &VkRect2D) {
        Clears::cmd_set_scissor(self, cb, rc);
    }
    fn cmd_draw(&mut self, cb: VkCommandBuffer) {
        Clears::cmd_draw(self, cb);
    }
    fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
        Clears::cmd_end_rendering(self, cb);
    }
}

impl T2T for Host {
    fn fmt_of(&mut self, nvn_format: c_int) -> Option<Fmt> {
        Clears::fmt_of(self, nvn_format)
    }
    fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        B2T::tex_get_src(self, t, cb)
    }
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        Clears::tex_get(self, t, cb)
    }
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
        Clears::tex_own(self, im, cb);
    }
    fn format_properties(&mut self, f: VkFormat) -> VkFormatProperties {
        let mut p = VkFormatProperties::default();
        // SAFETY: the physical device is loaded and the format is valid.
        unsafe { vka::vkGetPhysicalDeviceFormatProperties(v().pd, f, &mut p) };
        p
    }
    fn cmd_resolve_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageResolve) {
        // SAFETY: the command buffer is being recorded and the region outlives the call.
        unsafe { vka::vkCmdResolveImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_GENERAL, 1, r) };
    }
    fn cmd_copy_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageCopy) {
        // SAFETY: as above.
        unsafe { vka::vkCmdCopyImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_GENERAL, 1, r) };
    }
    fn cmd_blit_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageBlit, filter: VkFilter) {
        // SAFETY: as above.
        unsafe { vka::vkCmdBlitImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_GENERAL, 1, r, filter) };
    }
    fn tex_mirror_mip(&mut self, c: &CopyT2T, s: *mut Img, d: *mut Img) -> bool {
        // SAFETY: both images are held and the copy describes them.
        (unsafe { vka_tex_mirror_mip(c, s, d) }) != 0
    }
    fn img_written(&mut self, im: *mut Img) {
        Clears::img_written(self, im);
    }
    fn img_written_rect(&mut self, im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
        // SAFETY: the image is held, and the site is this file.
        // SAFETY: the image is held, and the site is this call's.
        unsafe { vka_img_written_rect_at(im, -1, lv, l0, nl, x, y, w, h, c"gfx/replay/live.rs".as_ptr(), line!() as c_int) };
    }
    fn count_op(&mut self) {
        Clears::count_op(self);
    }
}

impl SnapIo for Host {
    fn home(&self) -> Option<String> {
        std::env::var("HOME").ok()
    }
    fn snap_fmt(&self) -> Option<i32> {
        // SAFETY: the environment's value, or null.
        let e = unsafe { libc::getenv(c"DM_VK_B2T_SNAP".as_ptr()) };
        if e.is_null() {
            return None;
        }
        // SAFETY: e is a NUL-terminated string.
        Some(unsafe { libc::atoi(e) })
    }
    fn cpu_read_gpu(&mut self, src: u64, n: u64, out: *mut u8) -> bool {
        B2T::cpu_read_gpu(self, src, n, out)
    }
    fn write_file(&mut self, path: &str, bytes: &[u8]) -> bool {
        let Ok(p) = std::ffi::CString::new(path) else { return false };
        // SAFETY: the path is a NUL-terminated string that outlives the call.
        let f = unsafe { libc::fopen(p.as_ptr(), c"wb".as_ptr()) };
        if f.is_null() {
            return false;
        }
        let w = if bytes.is_empty() {
            0
        } else {
            // SAFETY: the file is open and the buffer holds bytes.len() bytes.
            unsafe { libc::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), f) }
        };
        // SAFETY: the file was opened here.
        unsafe { libc::fclose(f) };
        w == bytes.len()
    }
    fn now_ms(&self) -> (i64, i64) {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: a valid timespec and a valid clock id.
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut t) };
        (t.tv_sec as i64, t.tv_nsec as i64 / 1_000_000)
    }
}

// ---- the C that is still C ----

unsafe extern "C" {
    // vka_tex.c: the textures, the barriers and the writes' notes.
    fn vka_barrier_stages_at(cb: VkCommandBuffer, src: VkPipelineStageFlags, src_acc: VkAccessFlags, dst: VkPipelineStageFlags, dst_acc: VkAccessFlags, file: *const c_char, line: c_int);
    fn vka_img_written_at(im: *mut Img, color_level: c_int, file: *const c_char, line: c_int);
    fn vka_img_written_rect_at(im: *mut Img, color_level: c_int, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32, file: *const c_char, line: c_int);
    fn vka_tex_gw_copy(src: u64, dst: u64, n: u64);
    fn vka_tex_gw_fill(dst: u64, n: u64, value: u32);
    fn vka_tex_gw_update(dst: u64, n: u64, data: *const c_void);
    fn vka_tex_gw_opaque(dst: u64, n: u64);
    fn vka_tex_slots_now(im: *mut Img);
    fn vka_tex_b2t_mirror(cb: VkCommandBuffer, im: *const Img, t: *const Tex, level: u32, layer: u32, r: *const CopyRegion, sbuf: VkBuffer, soff: VkDeviceSize, row: usize, span: usize) -> c_int;
    fn vka_tex_mirror_mip(c: *const CopyT2T, s: *mut Img, d: *mut Img) -> c_int;
    fn vka_tex_get(t: *const c_void, cb: VkCommandBuffer) -> *mut Img;
    fn vka_tex_get_src(t: *const c_void, cb: VkCommandBuffer) -> *mut Img;
    fn vka_tex_own(im: *mut Img, cb: VkCommandBuffer);
    fn vka_fmt_of(nvn_format: c_int, f: *mut Fmt) -> c_int;
    fn vka_view(im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32, swz: *const VkComponentMapping) -> VkImageView;
    fn vka_img_barrier(cb: VkCommandBuffer, img: VkImage, aspect: VkImageAspectFlags, from: VkImageLayout, to: VkImageLayout);
    fn vka_tex_prepare(cb: VkCommandBuffer, fence: u64);
    fn vka_tex_writeback(cb: VkCommandBuffer);
    fn vka_tex_pfb_commit(cb: VkCommandBuffer, fence: u64);
    fn vka_tex_gw_part();
    fn vka_tex_gw_commit(fence: u64);
    static vka_n_bar: u64;
    static vka_n_sbar: u64;
    // vka_worker.c: the trace and the queue waits.
    fn vka_qtrace(kind: c_int, q: u64, fence: u64, x: u64, a: u32, b: u32, c: u32, d: u32, w: *const c_void);
    fn vka_qtrace_dump();
    fn vka_wait_pass(op: u32, a: *const c_void, rec: *const u8) -> c_int;
    fn vka_event_replayed(w: *mut u32, mode: u32, v: u32);
    // hle_os.c: the guest's clock.
    fn guest_ns() -> u64;
    // vka.h: the placed guest memory and the scratch.
    fn vka_gpu_addr_run(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> u64;
    fn vka_gpu_addr(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> c_int;
    fn vka_cpu_read_gpu(addr: u64, n: u64, out: *mut c_void) -> c_int;
    fn vka_scratch(n: VkDeviceSize, align: VkDeviceSize, out: *mut Span) -> c_int;
    // the fences, the device and the uploads, which are Rust now but are called by their C names.
    fn vka_done() -> u64;
    fn vka_fence_next() -> u64;
    fn vka_fence_last() -> u64;
    fn vka_wait_done(fence: u64, timeout_ns: u64) -> c_int;
    fn vka_hung() -> c_int;
    fn vka_hang_ns() -> u64;
    fn vka_fence_post(fence: u64, ops: *mut c_void, n: c_int, run: Option<unsafe extern "C" fn(*mut c_void, c_int)>);
    fn vka_fence_cpu(fence: u64, ops: *mut c_void, n: c_int, run: Option<unsafe extern "C" fn(*mut c_void, c_int)>);
    // gfx/upload/live.rs and gfx/ctl/live.rs: Rust, in modules that are private to their folder.
    fn vka_scratch_retire(fence: u64);
    fn vka_up_flush();
    fn vka_up_throttle();
    fn vka_ctl_sub();
    fn vka_ctl_frame(f: u64);
}