//! Everything a submission calls outside itself (`vka_exec.c`'s neighbours).
//!
//! One table of plain functions, so the whole of [`super::submission`] runs on the Mac under a recording
//! stand-in and the order of its calls can be compared with the C's. Each method names the C function it
//! stands for.
//!
//! The queries and the two clocks are [`Driver`]'s: a submission reads them through the same object.

use super::post::Post;
use super::times::TsFacts;
use super::Driver;
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::rec::{Dispatch, Draw, DrawIdx, Scissor, SetRt};
use crate::gfx::vk::{VkCommandBuffer, VkCommandPool, VkEvent, VkFence, VkQueryPool, VkResult, VkSemaphore};
use std::ffi::c_int;

/// The replay's cumulative counts of the whole run, which other files keep (`vka_exec.c`'s `extern`
/// `vka_n_rp`, `vka_n_bar`, `vka_n_sbar`).
#[derive(Clone, Copy, Default)]
pub struct GpuCounts {
    /// Render passes.
    pub passes: u64,
    /// Full memory barriers.
    pub barriers: u64,
    /// Scoped ones.
    pub scoped: u64,
}

/// Which half of a part [`Sys::enc_call`] carries: the part's end and its submit, or the next part's reset
/// and begin (`vka_exec.c`'s `part_submit` and `part_begin`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Submit,
    Begin,
}

/// What a part carries into [`Part::Submit`] and [`Part::Begin`]: the command buffer, the timestamp query
/// of its bottom or of the next part's top (`u32::MAX`: none), and the gate the part waits for.
#[derive(Clone, Copy, Debug)]
pub struct PartArg {
    pub cb: VkCommandBuffer,
    pub q: u32,
    pub gate: u64,
}

pub const NO_QUERY: u32 = u32::MAX;

pub trait Sys: Driver {
    // ---- the device, the fences and the threads ----
    /// `vka_init`: 1 = the device is up.
    fn init(&mut self) -> bool;
    /// `vka_hung`.
    fn hung(&self) -> bool;
    /// `vka_hang_ns`: how long a fence may make no progress before it is a hang.
    fn hang_ns(&self) -> u64;
    /// `vka_fence_next`: reserve the next fence value.
    fn fence_next(&mut self) -> u64;
    /// `vka_fence_last`: the last fence reserved.
    fn fence_last(&self) -> u64;
    /// `vka_wait_done`: 1 = reached.
    fn wait_done(&mut self, fence: u64, timeout_ns: u64) -> bool;
    /// `vka_fence_cpu`: no GPU behind it, the effects run now.
    fn fence_cpu(&mut self, fence: u64, posts: Vec<Post>);
    /// `vka_fence_post`: the completion thread runs them when the fence completes.
    fn fence_post(&mut self, fence: u64, posts: Vec<Post>);
    /// `vka_scratch_retire`.
    fn scratch_retire(&mut self, fence: u64);
    /// `vka_gpu_floor`: DM_VK_GPU_FLOOR's GPU clock floor on the queue.
    fn gpu_floor(&mut self);
    /// `vka_ctl_sub`: live switches queued since the last frame are applied.
    fn ctl_sub(&mut self);
    /// `vka_perf_thread` (vka_perf.c).
    fn perf_thread(&mut self, nice: c_int);
    /// `gettid`.
    fn tid(&self) -> c_int;
    /// `getpriority(PRIO_PROCESS, 0)`: `None` is the errno case, which the C reads as priority 0.
    fn priority(&mut self) -> Option<c_int>;
    /// `setpriority(PRIO_PROCESS, 0, nice)`: `Some(errno)` when it failed.
    fn set_priority(&mut self, nice: c_int) -> Option<c_int>;

    // ---- the draws' counts ----
    /// `g_stat_draws`, `g_stat_ops`, `g_stat_skipped`.
    fn draw_stats(&self) -> (u64, u64, u64);
    /// `vka_draw_stats`'s second count: the draws and dispatches the draw path skipped (its own count,
    /// not the replay's `g_stat_skipped` of [`Sys::draw_stats`]).
    fn draws_skipped(&self) -> u64;

    // ---- the command buffers ----
    /// `vkCreateCommandPool`, with the reset bit and the queue's family.
    fn create_command_pool(&mut self) -> Option<VkCommandPool>;
    /// `vkAllocateCommandBuffers` from the pool: `None` is the failure.
    fn allocate(&mut self, pool: VkCommandPool, n: u32) -> Option<Vec<VkCommandBuffer>>;
    /// `vkResetCommandBuffer`.
    fn reset_command_buffer(&mut self, cb: VkCommandBuffer);
    /// `vkBeginCommandBuffer`, one-time-submit.
    fn begin_command_buffer(&mut self, cb: VkCommandBuffer);
    /// `vkEndCommandBuffer`.
    fn end_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult;
    /// `vkWaitForFences`.
    fn wait_for_fences(&mut self, fence: VkFence, timeout_ns: u64) -> bool;
    /// `vkResetFences`.
    fn reset_fences(&mut self, fence: VkFence);
    /// `vkCreateFence`: an unsignalled commit's own fence.
    fn create_fence(&mut self) -> Option<VkFence>;
    /// The host barrier at the submission's end: every write made available to the host.
    fn host_barrier(&mut self, cb: VkCommandBuffer);
    /// `vkCmdWaitEvents` of a gate's event, with the host's writes before it in scope.
    fn wait_events(&mut self, cb: VkCommandBuffer, ev: VkEvent);

    // ---- the timestamps (vka_exec.c's `qf`) ----
    /// `ts_init`'s facts, read once.
    fn ts_facts(&self) -> TsFacts;
    /// `qf.reset`.
    fn reset_queries(&mut self, cb: VkCommandBuffer, pool: VkQueryPool, first: u32, count: u32);
    /// `qf.write`, at the top or the bottom of the pipe.
    fn write_timestamp(&mut self, cb: VkCommandBuffer, top: bool, pool: VkQueryPool, q: u32);
    /// `qf.create`: a timestamp query pool of `count`.
    fn create_query_pool(&mut self, count: u32) -> Option<VkQueryPool>;

    // ---- the encoder (vka_enc.c) ----
    /// `vka_enc_start`: after `vkBeginCommandBuffer` on the replay thread.
    fn enc_start(&mut self, cb: VkCommandBuffer);
    /// `vka_enc_stop`: every call made, none deferred from now on.
    fn enc_stop(&mut self);
    /// `vka_enc_sync`: every deferred call made.
    fn enc_sync(&mut self);
    /// `vka_enc_call`: `part` on the encoder thread in order, 1 = it took it, 0 = the encoder is off.
    fn enc_call(&mut self, part: Part, arg: PartArg) -> bool;
    /// `vka_enc_switch`: recording goes on in `cb`.
    fn enc_switch(&mut self, cb: VkCommandBuffer);

    // ---- the rest of the replay's neighbours ----
    /// `vka_barrier`: a full memory barrier.
    fn barrier(&mut self, cb: VkCommandBuffer);
    /// `vka_gbar_game`: a game barrier outside a draw pass; `false` = record the full barrier.
    fn gbar_game(&mut self, cb: VkCommandBuffer, bits: u32) -> bool;
    /// `vka_addr`: whether `[addr, addr + len)` lies in one placed segment.
    fn addr_ok(&self, addr: u64, len: u64) -> bool;
    /// `vka_tex_prepare`: the texture re-uploads and descriptor table updates of the submission's start.
    fn tex_prepare(&mut self, cb: VkCommandBuffer, fence: u64);
    /// `vka_draw_sub_begin`: the slot's per-draw descriptor sets are free again.
    fn draw_sub_begin(&mut self, cb: VkCommandBuffer, slot: usize);
    /// `vka_pso_pause`: the pipeline threads resumed.
    fn pso_pause(&mut self, on: bool);
    /// `vka_gbar_cb`: the game's barriers between dispatches follow this command buffer.
    fn gbar_cb(&mut self, cb: VkCommandBuffer);
    /// `vka_gbar_settle`: a game barrier left pending, in this part.
    fn gbar_settle(&mut self, cb: VkCommandBuffer);
    /// `vka_ub_flush`: outside-pass deferred inline uniform updates.
    fn ub_flush(&mut self);
    /// `vka_up_flush`: the upload batch goes first.
    fn up_flush(&mut self);
    /// `vka_up_throttle`: waits while too much batch staging is in flight.
    fn up_throttle(&mut self);
    /// `vka_tex_gw_part`: the part's GPU writes are on the queue from here.
    fn tex_gw_part(&mut self);
    /// `vka_tex_gw_commit`.
    fn tex_gw_commit(&mut self, fence: u64);
    /// `vka_disp_settle`: the submission's last dispatches.
    fn disp_settle(&mut self, cb: VkCommandBuffer);
    /// `vka_tex_writeback`: GPU texture writes made visible in guest storage.
    fn tex_writeback(&mut self, cb: VkCommandBuffer);
    /// `vka_tex_pfb_commit`: the texture IDs its shaders read through the pool.
    fn tex_pfb_commit(&mut self, cb: VkCommandBuffer, fence: u64);
    /// `vka_rp_end`: the open pass ends.
    fn rp_end(&mut self);
    /// `vka_rp_split_ok`: the pass may be ended and a new one opened for these targets.
    fn rp_split_ok(&mut self, rt: &SetRt, has_rt: c_int) -> bool;
    /// `vka_rp_is_open`: a render pass is open in the command buffer.
    fn rp_is_open(&self) -> bool;
    /// `vka_rp_set_rt`: a SET_RT while the pass stays open notes a continuation of the same targets.
    fn rp_set_rt(&mut self, rt: &SetRt);
    /// `vka_rp_game_barrier`: a game barrier; `true` = taken inside the open pass.
    fn rp_game_barrier(&mut self, bits: u32) -> bool;
    /// `vka_rp_ub_defer`: an inline uniform update kept for the pass's UBOs.
    fn ub_defer(&mut self, dst: u64, n: u64, data: *const u8) -> bool;
    /// `vka_mdi_gpu`: an indirect-count draw can issue all `n` records as one native multi-draw.
    fn mdi_gpu(&mut self, indexed: c_int, prim: c_int, n: u32, stride: u32) -> bool;
    /// `vka_state_op`: a state record taken into the draw state; `false` = not one.
    fn state_op(&mut self, d: &mut DState, op: u32, a: *const u8) -> bool;
    /// `vka_draw`.
    fn draw(&mut self, d: &mut DState, rt: &SetRt, has_rt: c_int, sc: &Scissor, has_sc: c_int, dw: Option<&Draw>, di: Option<&DrawIdx>);
    /// `vka_dispatch`.
    fn dispatch(&mut self, d: &mut DState, dp: &Dispatch);
    /// `vka_wait_pass`: a queue wait holds, so the replay goes on past it.
    fn wait_pass(&mut self, op: u32, a: *const u8, rec: *const u8) -> bool;
    /// `vka_event_replayed`: a signal the replay made is in flight for waits.
    fn event_replayed(&mut self, w: *mut u32, mode: u32, v: u32);
    /// `g_stat_draws++`.
    fn stat_draw(&mut self);
    /// `g_stat_skipped++`.
    fn stat_skip(&mut self);
    /// `vka_rp_open_for`: a pass is open over these targets.
    fn rp_open_for(&mut self, rt: &SetRt, has_rt: c_int) -> bool;
    /// `vka_rp_depth`: the open pass has a depth / stencil attachment, and its render area.
    fn rp_depth(&mut self) -> (u32, u32);
    /// `vka_draw_cb_switch`: the draws follow the new command buffer.
    fn draw_cb_switch(&mut self, cb: VkCommandBuffer);

    // ---- the queue ----
    /// `vka_gate_sem`: the gate semaphore, null when there is none.
    fn gate_sem(&self) -> VkSemaphore;
    /// `vka_submit` of a part: no signal, and the gate's value when there is one and a semaphore.
    fn submit(&mut self, cb: VkCommandBuffer, gate: u64) -> VkResult;
    /// `vka_submit_fence`: the submission's own, with its fence when it had no signal.
    fn submit_fence(&mut self, cb: VkCommandBuffer, signal: u64, fence: VkFence, gate: u64) -> VkResult;
    /// A failed submission's signal, on the device's timeline under the queue's lock: `vka_hung` first,
    /// then `vka_host_signal`, then `V.tl_queued` raised when the signal is past it.
    fn host_signal(&mut self, value: u64) -> VkResult;

    // ---- the trace and the hang report ----
    /// `vka_qtrace` with nothing but the kind, the queue's serial, the fence and one number.
    fn qtrace(&mut self, kind: c_int, queue: u64, fence: u64, a: u32);
    /// `vka_qtrace_dump`: the scheduler's and the submissions' last events.
    fn qtrace_dump(&mut self);

    // ---- the encoder's other calls ----
    /// `vka_enc_call` of `seg_write`: a segment timestamp at `q` of `pool`, in order with the calls before;
    /// `false` = the encoder is off and the caller makes it.
    fn enc_seg_write(&mut self, cb: VkCommandBuffer, pool: VkQueryPool, top: bool, q: u32) -> bool;
    /// `vka_enc_call` of `gate_ev_wait`: the command buffer waits for the gate's event.
    fn enc_gate_wait(&mut self, cb: VkCommandBuffer, ev: VkEvent) -> bool;

    // ---- the frame's head (`mtl_set_frame`, `skipwarn_frame`) ----
    /// `DM_VK_SKIP_WARN`: the share of draws skipped over which the warning fires; 0 = never.
    fn threshold(&self) -> c_int;
    /// `DM_VK_STATS`: the replay statistics every 300 frames; on by default.
    fn stats_on(&self) -> bool;
    /// `vka_n_rp`, `vka_n_bar`, `vka_n_sbar`: the passes and the barriers of the whole run.
    fn gpu_counts(&self) -> GpuCounts;
    /// `vka_draw_prof`: the draw path per draw, in microseconds.
    fn draw_prof(&mut self, draws: f64) -> String;
    /// `vka_enc_stats`.
    fn enc_stats(&mut self, frames: f64) -> String;
    /// `vka_floor_stats`.
    fn floor_stats(&mut self) -> String;
    /// `vka_rp_bar_stats`.
    fn rp_bar_stats(&mut self, frames: f64) -> String;
    /// `vka_rp_dfeed_stats`.
    fn rp_dfeed_stats(&mut self, frames: f64) -> String;
    /// `vka_gbar_stats`.
    fn gbar_stats(&mut self, frames: f64) -> String;
    /// What the full barriers were for.
    fn bar_causes(&mut self, frames: f64) -> String;
    /// `vka_drv_memo_stats`.
    fn drv_memo_stats(&mut self) -> String;
    /// `vka_tbuf_stats`.
    fn tbuf_stats(&mut self, frames: f64) -> String;
    /// `vka_draw_unplaced`: draws and buffers lost to memory that is not placed (`[RED]`).
    fn draw_unplaced(&mut self) -> String;
    /// `vka_disp_census`, every 1,800 frames.
    fn disp_census(&mut self, f: u64);
    /// `vka_ctl_frame`: per-frame counters for "capture" and "stats".
    fn ctl_frame(&mut self, f: u64);
    /// `vka_draw_skips`: the draws and dispatches that ran, and the device-caused skips by cause.
    fn draw_skips(&self) -> (u64, [u64; super::notes::SKS_N], u64);
    /// `vka_draw_warm_skips`: the draws and dispatches skipped for a pipeline being made.
    fn draw_warm_skips(&self) -> u64;
    /// `vka_pso_waiting`: pipelines the asynchronous threads have queued or are making.
    fn pso_waiting(&self) -> c_int;
}

/// `QT_PART` and `QT_SUBMIT_ERR` (vka.h): the only two kinds a submission traces.
pub mod qt {
    use std::ffi::c_int;
    pub const PART: c_int = 9;
    pub const SUBMIT_ERR: c_int = 13;
}

#[cfg(test)]
pub mod mock {
    use super::{Part, PartArg, Sys};
    use crate::gfx::nvn::draw_state::PClear;
    use crate::gfx::replay::notes::SKS_N;
    use crate::gfx::replay::post::Post;
    use crate::gfx::replay::times::TsFacts;
    use crate::gfx::nvn::draw_state::DState;
    use crate::gfx::nvn::obj::Tex;
    use crate::gfx::nvn::rec::{CopyRegion, CopyT2T, SetRt};
    use crate::gfx::vka::{Fmt, Img};
    use crate::gfx::vk::*;
    use std::ffi::c_int;

    /// A pretend system: every call is written down in the order it was made, and the results the tests
    /// choose are answered from here.
    pub struct Rec {
        /// Every call, in order.
        pub calls: Vec<String>,
        pub now: u64,
        pub guest: u64,
        pub done_at: u64,
        pub tid: c_int,
        pub next_fence: u64,
        pub last_fence: u64,
        pub hang_ns: u64,
        pub hung: bool,
        pub init_ok: bool,
        pub threshold: c_int,
        pub draws: u64,
        pub ops: u64,
        pub skipped: u64,
        /// `vka_draw_stats`'s skipped draws; `draw` adds one when `draw_skips_one` is set.
        pub draw_skipped: u64,
        pub draw_skips_one: bool,
        pub warm_skips: u64,
        pub pso_waiting: c_int,
        /// The gate the next submission waits for.
        pub gate: u64,
        pub has_gate_sem: bool,
        /// `vkEndCommandBuffer` / `vka_submit` / `vka_submit_fence` results, in that order per submission.
        pub end_result: VkResult,
        pub submit_result: VkResult,
        pub submit_fence_result: VkResult,
        pub fence_result: VkResult,
        pub host_signal_result: VkResult,
        pub pool_result: VkResult,
        pub ts_pool: VkQueryPool,
        pub ts_asked: std::cell::Cell<u32>,
        pub seg_pool: VkQueryPool,
        pub ts_period: f64,
        pub has_ts: bool,
        /// The encoder takes the part's calls.
        pub enc: bool,
        pub priority: Option<c_int>,
        pub set_priority_err: Option<c_int>,
        /// The posts handed to `fence_cpu` and `fence_post`, by fence.
        pub posted: Vec<(u64, Vec<Post>)>,
        pub qtrace: Vec<(c_int, u64, u64, u32)>,
        pub next_cb: u64,
        pub next_pool: u64,
        pub next_fence_handle: u64,
        pub next_query: u64,
        // ---- what the command loop and the frame's head ask ----
        /// `vka_rp_is_open`.
        pub rp_open: bool,
        /// `vka_rp_game_barrier`: taken inside the open pass.
        pub bar_kept: bool,
        /// `vka_gbar_game`: taken outside a pass.
        pub gbar_taken: bool,
        /// `vka_rp_ub_defer`.
        pub ub_deferred: bool,
        /// `vka_mdi_gpu`.
        pub mdi: bool,
        /// `vka_state_op`: the record is a state record.
        pub state_taken: bool,
        /// `vka_wait_pass`: the wait holds.
        pub wait_holds: bool,
        /// `vka_addr`.
        pub addr_ok: bool,
        /// DM_VK_STATS.
        pub stats: bool,
        /// The text the statistics lines are given.
        pub prof: String,
        pub n_rp: u64,
        pub n_bar: u64,
        pub n_sbar: u64,
        /// The image `vka_tex_get` hands back.
        pub img: *mut Img,
        /// `vka_rp_clear`: the clear went into the open pass.
        pub rp_clear_took: bool,
        /// What `Driver::oq_facts` answers: the occlusion queries are counted.
        pub oq_on: bool,
    }

    impl Rec {
        pub fn new() -> Rec {
            Rec {
                calls: Vec::new(),
                now: 1_000,
                guest: 2_000,
                done_at: 0,
                tid: 7,
                next_fence: 1,
                last_fence: 0,
                hang_ns: 6_000_000_000,
                hung: false,
                init_ok: true,
                threshold: 5,
                draws: 0,
                ops: 0,
                skipped: 0,
                draw_skipped: 0,
                draw_skips_one: false,
                warm_skips: 0,
                pso_waiting: 0,
                gate: 0,
                has_gate_sem: true,
                end_result: VK_SUCCESS,
                submit_result: VK_SUCCESS,
                submit_fence_result: VK_SUCCESS,
                fence_result: VK_SUCCESS,
                host_signal_result: VK_SUCCESS,
                pool_result: VK_SUCCESS,
                ts_pool: VkQueryPool(11),
                ts_asked: std::cell::Cell::new(0),
                seg_pool: VkQueryPool(12),
                ts_period: 1.0,
                has_ts: true,
                enc: false,
                priority: Some(0),
                set_priority_err: None,
                posted: Vec::new(),
                qtrace: Vec::new(),
                next_cb: 100,
                next_pool: 200,
                next_fence_handle: 300,
                next_query: 400,
                rp_open: false,
                bar_kept: false,
                gbar_taken: false,
                ub_deferred: false,
                mdi: false,
                state_taken: true,
                wait_holds: true,
                addr_ok: true,
                stats: true,
                prof: String::new(),
                n_rp: 0,
                n_bar: 0,
                n_sbar: 0,
                img: std::ptr::null_mut(),
                rp_clear_took: true,
                oq_on: false,
            }
        }

        fn note(&mut self, s: impl Into<String>) {
            self.calls.push(s.into());
        }

        pub fn has(&self, s: &str) -> bool {
            self.calls.iter().any(|c| c == s)
        }

        pub fn count(&self, s: &str) -> usize {
            self.calls.iter().filter(|c| *c == s).count()
        }

        pub fn clear(&mut self) {
            self.calls.clear();
        }

        fn cb(&mut self) -> VkCommandBuffer {
            let h = self.next_cb as usize;
            self.next_cb += 1;
            VkCommandBuffer(h)
        }
    }

    impl crate::gfx::replay::Driver for Rec {
        fn now_ns(&self) -> u64 {
            self.now
        }
        fn guest_ns(&self) -> u64 {
            self.guest
        }
        fn get_query_pool_results(
            &mut self,
            _pool: VkQueryPool,
            _first: u32,
            _count: u32,
            _stride: u64,
            _out: &mut [u64],
            _flags: u32,
        ) -> VkResult {
            VK_SUCCESS
        }
        fn reset_query_pool(&mut self, _pool: VkQueryPool, _first: u32, _count: u32) {}
        fn record_query(&mut self, _pool: VkQueryPool, _q: u32, _end: bool, _precise: bool) {}
        fn done(&self) -> u64 {
            self.done_at
        }
        fn oq_facts(&mut self) -> crate::gfx::replay::occlusion::Facts {
            crate::gfx::replay::occlusion::Facts {
                occlusion: self.oq_on,
                has_device: self.oq_on,
                host_query_reset: self.oq_on,
                precise: false,
                pool: if self.oq_on { VkQueryPool(7) } else { VkQueryPool::NULL },
                pool_result: VK_SUCCESS,
            }
        }
    }

    impl Sys for Rec {
        fn init(&mut self) -> bool {
            self.note("init");
            self.init_ok
        }
        fn hung(&self) -> bool {
            self.hung
        }
        fn hang_ns(&self) -> u64 {
            self.hang_ns
        }
        fn fence_next(&mut self) -> u64 {
            self.note("fence_next");
            let f = self.next_fence;
            self.next_fence += 1;
            f
        }
        fn fence_last(&self) -> u64 {
            self.last_fence
        }
        fn wait_done(&mut self, _fence: u64, _timeout_ns: u64) -> bool {
            self.note("wait_done");
            true
        }
        fn fence_cpu(&mut self, fence: u64, posts: Vec<Post>) {
            self.note("fence_cpu");
            self.posted.push((fence, posts));
        }
        fn fence_post(&mut self, fence: u64, posts: Vec<Post>) {
            self.note("fence_post");
            self.posted.push((fence, posts));
        }
        fn scratch_retire(&mut self, _fence: u64) {
            self.note("scratch_retire");
        }
        fn gpu_floor(&mut self) {
            self.note("gpu_floor");
        }
        fn ctl_sub(&mut self) {
            self.note("ctl_sub");
        }
        fn perf_thread(&mut self, _nice: c_int) {
            self.note("perf_thread");
        }
        fn tid(&self) -> c_int {
            self.tid
        }
        fn priority(&mut self) -> Option<c_int> {
            self.note("priority");
            self.priority
        }
        fn set_priority(&mut self, _nice: c_int) -> Option<c_int> {
            self.note("set_priority");
            self.set_priority_err
        }
        fn draw_stats(&self) -> (u64, u64, u64) {
            (self.draws, self.ops, self.skipped)
        }
        fn draws_skipped(&self) -> u64 {
            self.draw_skipped
        }
        fn create_command_pool(&mut self) -> Option<VkCommandPool> {
            self.note("create_command_pool");
            if self.pool_result != VK_SUCCESS {
                return None;
            }
            Some(VkCommandPool(self.next_pool))
        }
        fn allocate(&mut self, _pool: VkCommandPool, n: u32) -> Option<Vec<VkCommandBuffer>> {
            self.note("allocate");
            Some((0..n).map(|_| self.cb()).collect())
        }
        fn reset_command_buffer(&mut self, cb: VkCommandBuffer) {
            self.note(format!("reset_command_buffer {}", cb.0));
        }
        fn begin_command_buffer(&mut self, cb: VkCommandBuffer) {
            self.note(format!("begin_command_buffer {}", cb.0));
        }
        fn end_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult {
            self.note(format!("end_command_buffer {}", cb.0));
            self.end_result
        }
        fn wait_for_fences(&mut self, f: VkFence, _timeout_ns: u64) -> bool {
            self.note(format!("wait_for_fences {}", f.0));
            true
        }
        fn reset_fences(&mut self, f: VkFence) {
            self.note(format!("reset_fences {}", f.0));
        }
        fn create_fence(&mut self) -> Option<VkFence> {
            self.note("create_fence");
            if self.fence_result != VK_SUCCESS {
                return None;
            }
            let h = self.next_fence_handle;
            self.next_fence_handle += 1;
            Some(VkFence(h))
        }
        fn host_barrier(&mut self, cb: VkCommandBuffer) {
            self.note(format!("host_barrier {}", cb.0));
        }
        fn wait_events(&mut self, cb: VkCommandBuffer, ev: VkEvent) {
            self.note(format!("wait_events {} {}", cb.0, ev.0));
        }
        fn ts_facts(&self) -> TsFacts {
            self.ts_asked.set(self.ts_asked.get() + 1);
            TsFacts { has_timestamps: self.has_ts, period_ns: self.ts_period, pool: self.ts_pool }
        }
        fn reset_queries(&mut self, _cb: VkCommandBuffer, pool: VkQueryPool, first: u32, count: u32) {
            self.note(format!("reset_queries {} {} {}", pool.0, first, count));
        }
        fn write_timestamp(&mut self, _cb: VkCommandBuffer, top: bool, pool: VkQueryPool, q: u32) {
            self.note(format!("write_timestamp {} {} {}", if top { "top" } else { "bottom" }, pool.0, q));
        }
        fn create_query_pool(&mut self, count: u32) -> Option<VkQueryPool> {
            self.note(format!("create_query_pool {}", count));
            if self.seg_pool.is_null() {
                return None;
            }
            Some(self.seg_pool)
        }
        fn enc_start(&mut self, _cb: VkCommandBuffer) {
            self.note("enc_start");
        }
        fn enc_stop(&mut self) {
            self.note("enc_stop");
        }
        fn enc_sync(&mut self) {
            self.note("enc_sync");
        }
        fn enc_call(&mut self, part: Part, arg: PartArg) -> bool {
            self.note(match part { Part::Submit => "enc_call submit", Part::Begin => "enc_call begin" });
            self.enc && arg.q != u32::MAX
        }
        fn enc_switch(&mut self, cb: VkCommandBuffer) {
            self.note(format!("enc_switch {}", cb.0));
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            self.note(format!("barrier {}", cb.0));
        }
        fn tex_prepare(&mut self, _cb: VkCommandBuffer, fence: u64) {
            self.note(format!("tex_prepare {}", fence));
        }
        fn draw_sub_begin(&mut self, _cb: VkCommandBuffer, slot: usize) {
            self.note(format!("draw_sub_begin {}", slot));
        }
        fn pso_pause(&mut self, on: bool) {
            self.note(format!("pso_pause {}", on));
        }
        fn gbar_cb(&mut self, cb: VkCommandBuffer) {
            self.note(format!("gbar_cb {}", cb.0));
        }
        fn gbar_settle(&mut self, cb: VkCommandBuffer) {
            self.note(format!("gbar_settle {}", cb.0));
        }
        fn ub_flush(&mut self) {
            self.note("ub_flush");
        }
        fn up_flush(&mut self) {
            self.note("up_flush");
        }
        fn up_throttle(&mut self) {
            self.note("up_throttle");
        }
        fn tex_gw_part(&mut self) {
            self.note("tex_gw_part");
        }
        fn tex_gw_commit(&mut self, fence: u64) {
            self.note(format!("tex_gw_commit {}", fence));
        }
        fn disp_settle(&mut self, cb: VkCommandBuffer) {
            self.note(format!("disp_settle {}", cb.0));
        }
        fn tex_writeback(&mut self, cb: VkCommandBuffer) {
            self.note(format!("tex_writeback {}", cb.0));
        }
        fn tex_pfb_commit(&mut self, _cb: VkCommandBuffer, fence: u64) {
            self.note(format!("tex_pfb_commit {}", fence));
        }
        fn rp_end(&mut self) {
            self.note("rp_end");
        }
        fn rp_split_ok(&mut self, _rt: &crate::gfx::nvn::rec::SetRt, _has_rt: c_int) -> bool {
            self.note("rp_split_ok");
            true
        }
        fn rp_open_for(&mut self, _rt: &crate::gfx::nvn::rec::SetRt, _has_rt: c_int) -> bool {
            self.note("rp_open_for");
            true
        }
        fn rp_is_open(&self) -> bool {
            self.rp_open
        }
        fn rp_set_rt(&mut self, _rt: &crate::gfx::nvn::rec::SetRt) {
            self.note("rp_set_rt");
        }
        fn rp_game_barrier(&mut self, bits: u32) -> bool {
            self.note(format!("rp_game_barrier {}", bits));
            self.bar_kept
        }
        fn ub_defer(&mut self, _dst: u64, _n: u64, _data: *const u8) -> bool {
            self.note("ub_defer");
            self.ub_deferred
        }
        fn mdi_gpu(&mut self, _indexed: c_int, _prim: c_int, n: u32, _stride: u32) -> bool {
            self.note(format!("mdi_gpu {}", n));
            self.mdi
        }
        fn state_op(&mut self, _d: &mut crate::gfx::nvn::draw_state::DState, op: u32, _a: *const u8) -> bool {
            self.note(format!("state_op {}", op));
            self.state_taken
        }
        fn draw(&mut self, _d: &mut crate::gfx::nvn::draw_state::DState, _rt: &crate::gfx::nvn::rec::SetRt, has_rt: c_int, _sc: &crate::gfx::nvn::rec::Scissor, has_sc: c_int, dw: Option<&crate::gfx::nvn::rec::Draw>, di: Option<&crate::gfx::nvn::rec::DrawIdx>) {
            self.note(format!(
                "draw {} {} {} {}",
                has_rt,
                has_sc,
                dw.map_or(0, |d| d.count),
                di.map_or(0, |d| d.count)
            ));
            self.draw_skipped += u64::from(self.draw_skips_one);
        }
        fn dispatch(&mut self, _d: &mut crate::gfx::nvn::draw_state::DState, dp: &crate::gfx::nvn::rec::Dispatch) {
            self.note(format!("dispatch {}", dp.x));
        }
        fn wait_pass(&mut self, op: u32, _a: *const u8, _rec: *const u8) -> bool {
            self.note(format!("wait_pass {}", op));
            self.wait_holds
        }
        fn event_replayed(&mut self, w: *mut u32, mode: u32, v: u32) {
            self.note(format!("event_replayed {} {} {}", w as usize, mode, v));
        }
        fn stat_draw(&mut self) {
            self.draws += 1;
        }
        fn stat_skip(&mut self) {
            self.skipped += 1;
        }
        fn gbar_game(&mut self, cb: VkCommandBuffer, bits: u32) -> bool {
            self.note(format!("gbar_game {} {}", cb.0, bits));
            self.gbar_taken
        }
        fn addr_ok(&self, _addr: u64, _len: u64) -> bool {
            self.addr_ok
        }
        fn enc_seg_write(&mut self, cb: VkCommandBuffer, pool: VkQueryPool, top: bool, q: u32) -> bool {
            self.note(format!("enc_seg_write {} {} {} {}", cb.0, pool.0, top, q));
            self.enc
        }
        fn enc_gate_wait(&mut self, cb: VkCommandBuffer, ev: VkEvent) -> bool {
            self.note(format!("enc_gate_wait {} {}", cb.0, ev.0));
            self.enc
        }
        fn stats_on(&self) -> bool {
            self.stats
        }
        fn gpu_counts(&self) -> super::GpuCounts {
            super::GpuCounts { passes: self.n_rp, barriers: self.n_bar, scoped: self.n_sbar }
        }
        fn draw_prof(&mut self, _draws: f64) -> String {
            self.note("draw_prof");
            self.prof.clone()
        }
        fn enc_stats(&mut self, _frames: f64) -> String {
            self.note("enc_stats");
            self.prof.clone()
        }
        fn floor_stats(&mut self) -> String {
            self.note("floor_stats");
            self.prof.clone()
        }
        fn rp_bar_stats(&mut self, _frames: f64) -> String {
            self.note("rp_bar_stats");
            self.prof.clone()
        }
        fn rp_dfeed_stats(&mut self, _frames: f64) -> String {
            self.note("rp_dfeed_stats");
            self.prof.clone()
        }
        fn bar_causes(&mut self, _frames: f64) -> String {
            self.note("bar_causes");
            self.prof.clone()
        }
        fn gbar_stats(&mut self, _frames: f64) -> String {
            self.note("gbar_stats");
            self.prof.clone()
        }
        fn drv_memo_stats(&mut self) -> String {
            self.note("drv_memo_stats");
            self.prof.clone()
        }
        fn tbuf_stats(&mut self, _frames: f64) -> String {
            self.note("tbuf_stats");
            self.prof.clone()
        }
        fn draw_unplaced(&mut self) -> String {
            self.note("draw_unplaced");
            self.prof.clone()
        }
        fn disp_census(&mut self, f: u64) {
            self.note(format!("disp_census {}", f));
        }
        fn rp_depth(&mut self) -> (u32, u32) {
            self.note("rp_depth");
            (1920, 1080)
        }
        fn draw_cb_switch(&mut self, cb: VkCommandBuffer) {
            self.note(format!("draw_cb_switch {}", cb.0));
        }
        fn gate_sem(&self) -> VkSemaphore {
            if self.has_gate_sem { VkSemaphore(5) } else { VkSemaphore::NULL }
        }
        fn submit(&mut self, cb: VkCommandBuffer, gate: u64) -> VkResult {
            self.note(format!("submit {} gate {}", cb.0, gate));
            self.submit_result
        }
        fn submit_fence(&mut self, cb: VkCommandBuffer, signal: u64, fence: VkFence, gate: u64) -> VkResult {
            self.note(format!("submit_fence {} {} {} {}", cb.0, signal, fence.0, gate));
            self.submit_fence_result
        }
        fn host_signal(&mut self, value: u64) -> VkResult {
            self.note(format!("host_signal {}", value));
            self.host_signal_result
        }
        fn qtrace(&mut self, kind: c_int, queue: u64, fence: u64, a: u32) {
            self.qtrace.push((kind, queue, fence, a));
            self.note(format!("qtrace {}", kind));
        }
        fn qtrace_dump(&mut self) {
            self.note("qtrace_dump");
        }
        fn ctl_frame(&mut self, f: u64) {
            self.note(format!("ctl_frame {}", f));
        }
        fn threshold(&self) -> c_int {
            self.threshold
        }
        fn draw_skips(&self) -> (u64, [u64; SKS_N], u64) {
            (self.draws, [0; SKS_N], self.skipped)
        }
        fn draw_warm_skips(&self) -> u64 {
            self.warm_skips
        }
        fn pso_waiting(&self) -> c_int {
            self.pso_waiting
        }
    }

    /// One stand-in per half of the command loop: they are five different traits, and Rust will not lend
    /// the same object twice at once.
    pub struct Ctx {
        pub sys: Rec,
        pub cl: Rec,
        pub bf: Rec,
        pub b2t: Rec,
        pub t2t: Rec,
        pub pipes: super::super::clear_draws::Pipelines,
        pub dcp: super::super::copy_depth::Pipelines,
        pub sconv: super::super::scratch_images::Cache,
    }

    impl Ctx {
        pub fn new() -> Ctx {
            Ctx {
                sys: Rec::new(),
                cl: Rec::new(),
                bf: Rec::new(),
                b2t: Rec::new(),
                t2t: Rec::new(),
                pipes: Default::default(),
                dcp: Default::default(),
                sconv: Default::default(),
            }
        }

        pub fn loop_(&mut self) -> super::super::run::Loop<'_> {
            super::super::run::Loop {
                sys: &mut self.sys,
                clears: &mut self.cl,
                bufs: &mut self.bf,
                b2t: &mut self.b2t,
                t2t: &mut self.t2t,
                pipes: &mut self.pipes,
                dcp: &mut self.dcp,
                sconv: &mut self.sconv,
            }
        }
    }

    // The command loop's other halves: the same stand-in answers them, so one object is the whole system.
    impl super::super::buffers::Bufs for Rec {
        fn tex_gw_copy(&mut self, src: u64, dst: u64, n: u64) {
            self.note(format!("tex_gw_copy {} {} {}", src, dst, n));
        }
        fn tex_gw_fill(&mut self, dst: u64, n: u64, value: u32) {
            self.note(format!("tex_gw_fill {} {} {}", dst, n, value));
        }
        fn tex_gw_update(&mut self, dst: u64, n: u64, _data: *const u8) {
            self.note(format!("tex_gw_update {} {}", dst, n));
        }
        fn gpu_addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, VkDeviceSize) {
            self.note(format!("gpu_addr_run {}", addr));
            (len.min(0x1000), VkBuffer(21), 0)
        }
        fn scratch(&mut self, n: VkDeviceSize, _align: VkDeviceSize) -> Option<super::super::buffers::Span> {
            self.note(format!("scratch {}", n));
            // A real range: the inline update copies its bytes into it.
            let buf: &'static mut [u8] = vec![0u8; n.max(1) as usize].leak();
            Some(super::super::buffers::Span { buf: VkBuffer(22), ptr: buf.as_mut_ptr(), off: 0 })
        }
        fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize) {
            self.note(format!("cmd_copy_buffer {} {} {} {} {} {}", cb.0, src.0, src_off, dst.0, dst_off, n));
        }
        fn cmd_fill_buffer(&mut self, cb: VkCommandBuffer, buf: VkBuffer, off: VkDeviceSize, n: VkDeviceSize, value: u32) {
            self.note(format!("cmd_fill_buffer {} {} {} {}", cb.0, buf.0, off, n));
            let _ = value;
        }
    }

    impl super::super::clears::Clears for Rec {
        fn rp_prep_clear(&mut self, _rt: &SetRt, _has_rt: c_int) {
            self.note("rp_prep_clear");
        }
        fn rp_clear(&mut self, _rt: &SetRt, _has_rt: c_int, _d: &DState, _c: &PClear) -> bool {
            self.note("rp_clear");
            self.rp_clear_took
        }
        fn rp_end(&mut self) {
            self.note("rp_end");
        }
        fn tex_get(&mut self, t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.note(format!("tex_get {:?}", t));
            self.img
        }
        fn fmt_of(&mut self, _nvn_format: c_int) -> Option<Fmt> {
            Some(Fmt { kind: 0, vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, bpb: 4, bw: 1, bh: 1, srgb: 0 })
        }
        fn tex_own(&mut self, _im: *mut Img, _cb: VkCommandBuffer) {
            self.note("tex_own");
        }
        fn view(&mut self, _im: *mut Img, _fmt: VkFormat, _ty: VkImageViewType, _aspect: VkImageAspectFlags, _level: u32, _nlevels: u32, _layer: u32, _nlayers: u32) -> Option<VkImageView> {
            Some(VkImageView(31))
        }
        fn img_written(&mut self, _im: *mut Img) {
            self.note("img_written");
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            self.note(format!("barrier {}", cb.0));
        }
        fn barrier_stages(&mut self, cb: VkCommandBuffer, _s: VkPipelineStageFlags, _sa: VkAccessFlags, _d: VkPipelineStageFlags, _da: VkAccessFlags) {
            self.note(format!("barrier_stages {}", cb.0));
        }
        fn dyn_invalidate(&mut self) {
            self.note("dyn_invalidate");
        }
        fn count_op(&mut self) {
            self.note("count_op");
            self.ops += 1;
        }
        fn count_pclear(&mut self) {
            self.note("count_pclear");
        }
        fn rb_track(&self) -> bool {
            false
        }
        fn set_rb_color(&mut self, _v: u8) {}
        fn cmd_clear_color_image(&mut self, cb: VkCommandBuffer, img: VkImage, _v: &VkClearColorValue, _r: &VkImageSubresourceRange) {
            self.note(format!("cmd_clear_color_image {} {}", cb.0, img.0));
        }
        fn cmd_clear_depth_stencil_image(&mut self, cb: VkCommandBuffer, img: VkImage, _v: &VkClearDepthStencilValue, _r: &VkImageSubresourceRange) {
            self.note(format!("cmd_clear_depth_stencil_image {} {}", cb.0, img.0));
        }
        fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, _ri: &VkRenderingInfo) {
            self.note(format!("cmd_begin_rendering {}", cb.0));
        }
        fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
            self.note(format!("cmd_end_rendering {}", cb.0));
        }
        fn cmd_clear_attachments(&mut self, cb: VkCommandBuffer, _ca: &VkClearAttachment, _cr: &VkClearRect) {
            self.note(format!("cmd_clear_attachments {}", cb.0));
        }
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn create_pipeline_layout(&mut self, _li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            *out = VkPipelineLayout(41);
            VK_SUCCESS
        }
        fn create_shader_module(&mut self, _mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            *out = VkShaderModule(42);
            VK_SUCCESS
        }
        fn create_graphics_pipelines(&mut self, _gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            *out = VkPipeline(43);
            VK_SUCCESS
        }
        fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
            self.note(format!("cmd_bind_pipeline {} {}", cb.0, p.0));
        }
        fn cmd_push_constants(&mut self, cb: VkCommandBuffer, _l: VkPipelineLayout, _s: VkShaderStageFlags, _d: *const u8, _n: u32) {
            self.note(format!("cmd_push_constants {}", cb.0));
        }
        fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, _v: &VkViewport) {
            self.note(format!("cmd_set_viewport {}", cb.0));
        }
        fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, _r: &VkRect2D) {
            self.note(format!("cmd_set_scissor {}", cb.0));
        }
        fn cmd_set_stencil_write_mask(&mut self, cb: VkCommandBuffer, m: u32) {
            self.note(format!("cmd_set_stencil_write_mask {} {}", cb.0, m));
        }
        fn cmd_set_stencil_reference(&mut self, cb: VkCommandBuffer, v: u32) {
            self.note(format!("cmd_set_stencil_reference {} {}", cb.0, v));
        }
        fn cmd_draw(&mut self, cb: VkCommandBuffer) {
            self.note(format!("cmd_draw {}", cb.0));
        }
    }

    impl super::super::copy_buffer::B2T for Rec {
        fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
            super::super::clears::Clears::tex_get(self, t, cb)
        }
        fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
            self.note(format!("tex_get_src {:?}", t));
            let _ = cb;
            self.img
        }
        fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
            super::super::clears::Clears::tex_own(self, im, cb);
        }
        fn gpu_addr(&mut self, addr: u64, len: u64) -> Option<(VkBuffer, VkDeviceSize)> {
            self.note(format!("gpu_addr {} {}", addr, len));
            Some((VkBuffer(21), 0))
        }
        fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<super::super::buffers::Span> {
            self.scratch(n, align)
        }
        fn cpu_read_gpu(&mut self, _src: u64, _n: u64, _out: *mut u8) -> bool {
            true
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            super::super::clears::Clears::barrier(self, cb);
        }
        fn img_written(&mut self, im: *mut Img) {
            super::super::clears::Clears::img_written(self, im);
        }
        fn tex_slots_now(&mut self, _im: *mut Img) {
            self.note("tex_slots_now");
        }
        fn tex_gw_opaque(&mut self, dst: u64, n: u64) {
            self.note(format!("tex_gw_opaque {} {}", dst, n));
        }
        fn tex_b2t_mirror(&mut self, _cb: VkCommandBuffer, _im: *const Img, _t: *const Tex, _level: u32, _layer: u32, _r: &CopyRegion, _sbuf: VkBuffer, _soff: VkDeviceSize, _row: usize, _span: usize) -> bool {
            false
        }
        fn count_op(&mut self) {
            self.count_op();
        }
        fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize) {
            self.cmd_copy_buffer(cb, src, src_off, dst, dst_off, n);
        }
        fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, buf: VkBuffer, img: VkImage, _r: &[VkBufferImageCopy]) {
            self.note(format!("cmd_copy_buffer_to_image {} {} {}", cb.0, buf.0, img.0));
        }
        fn cmd_copy_image_to_buffer(&mut self, cb: VkCommandBuffer, img: VkImage, buf: VkBuffer, _r: &[VkBufferImageCopy]) {
            self.note(format!("cmd_copy_image_to_buffer {} {} {}", cb.0, img.0, buf.0));
        }
        fn snap_io(&mut self) -> &mut dyn super::super::snap::SnapIo {
            self
        }
    }

    impl super::super::snap::SnapIo for Rec {
        fn home(&self) -> Option<String> {
            None
        }
        fn snap_fmt(&self) -> Option<i32> {
            None
        }
        fn cpu_read_gpu(&mut self, _src: u64, _n: u64, _out: *mut u8) -> bool {
            true
        }
        fn write_file(&mut self, _path: &str, _bytes: &[u8]) -> bool {
            true
        }
        fn now_ms(&self) -> (i64, i64) {
            (0, 0)
        }
    }

    impl super::super::scratch_images::Sconv for Rec {
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn create_image(&mut self, _ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            self.next_query += 1;
            *out = VkImage(self.next_query);
            VK_SUCCESS
        }
        fn image_memory_requirements(&mut self, _img: VkImage, out: &mut VkMemoryRequirements) {
            out.size = 8 * 1048576;
            out.alignment = 16;
            out.memoryTypeBits = 7;
        }
        fn mem_type(&mut self, _bits: u32, _want: VkMemoryPropertyFlags, _avoid: VkMemoryPropertyFlags) -> u32 {
            1
        }
        fn allocate_memory(&mut self, _ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            *out = VkDeviceMemory(51);
            VK_SUCCESS
        }
        fn bind_image_memory(&mut self, _img: VkImage, _dm: VkDeviceMemory, _off: VkDeviceSize) -> VkResult {
            VK_SUCCESS
        }
        fn destroy_image(&mut self, _img: VkImage) {}
        fn free_memory(&mut self, _dm: VkDeviceMemory) {}
        fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, _a: VkImageAspectFlags, _f: VkImageLayout, _t: VkImageLayout) {
            self.note(format!("img_barrier {} {}", cb.0, img.0));
        }
    }

    impl super::super::copy_depth::DepthCopy for Rec {
        fn push_desc(&self) -> c_int {
            1
        }
        fn create_descriptor_set_layout(&mut self, _ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            *out = VkDescriptorSetLayout(61);
            VK_SUCCESS
        }
        fn create_pipeline_layout(&mut self, _li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            *out = VkPipelineLayout(41);
            VK_SUCCESS
        }
        fn create_shader_module(&mut self, _mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            *out = VkShaderModule(42);
            VK_SUCCESS
        }
        fn create_sampler(&mut self, _si: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            *out = VkSampler(62);
            VK_SUCCESS
        }
        fn create_graphics_pipelines(&mut self, _gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            *out = VkPipeline(43);
            VK_SUCCESS
        }
        fn view(&mut self, _im: *mut Img, _fmt: VkFormat, _ty: VkImageViewType, _aspect: VkImageAspectFlags, _level: u32, _nlevels: u32, _layer: u32, _nlayers: u32) -> Option<VkImageView> {
            Some(VkImageView(31))
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            super::super::clears::Clears::barrier(self, cb);
        }
        fn dyn_invalidate(&mut self) {
            super::super::clears::Clears::dyn_invalidate(self);
        }
        fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
            self.cmd_begin_rendering(cb, ri);
        }
        fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
            self.cmd_bind_pipeline(cb, p);
        }
        fn cmd_push_descriptor_set(&mut self, cb: VkCommandBuffer, _l: VkPipelineLayout, _w: &VkWriteDescriptorSet) {
            self.note(format!("cmd_push_descriptor_set {}", cb.0));
        }
        fn cmd_push_constants(&mut self, cb: VkCommandBuffer, l: VkPipelineLayout, s: VkShaderStageFlags, d: *const u8, n: u32) {
            self.cmd_push_constants(cb, l, s, d, n);
        }
        fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport) {
            self.cmd_set_viewport(cb, v);
        }
        fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, r: &VkRect2D) {
            self.cmd_set_scissor(cb, r);
        }
        fn cmd_draw(&mut self, cb: VkCommandBuffer) {
            self.cmd_draw(cb);
        }
        fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
            self.cmd_end_rendering(cb);
        }
    }

    impl super::super::copy_texture::T2T for Rec {
        fn fmt_of(&mut self, n: c_int) -> Option<Fmt> {
            super::super::clears::Clears::fmt_of(self, n)
        }
        fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
            super::super::copy_buffer::B2T::tex_get_src(self, t, cb)
        }
        fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
            super::super::clears::Clears::tex_get(self, t, cb)
        }
        fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
            super::super::clears::Clears::tex_own(self, im, cb);
        }
        fn format_properties(&mut self, f: VkFormat) -> VkFormatProperties {
            self.note(format!("format_properties {}", f));
            VkFormatProperties { linearTilingFeatures: 0, optimalTilingFeatures: VK_FORMAT_FEATURE_BLIT_DST_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT, bufferFeatures: 0 }
        }
        fn cmd_resolve_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, _r: &VkImageResolve) {
            self.note(format!("cmd_resolve_image {} {} {}", cb.0, src.0, dst.0));
        }
        fn cmd_copy_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, _r: &VkImageCopy) {
            self.note(format!("cmd_copy_image {} {} {}", cb.0, src.0, dst.0));
        }
        fn cmd_blit_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, _r: &VkImageBlit, f: VkFilter) {
            self.note(format!("cmd_blit_image {} {} {} {}", cb.0, src.0, dst.0, f));
        }
        fn tex_mirror_mip(&mut self, _c: &CopyT2T, _s: *mut Img, _d: *mut Img) -> bool {
            false
        }
        fn img_written(&mut self, im: *mut Img) {
            self.img_written(im);
        }
        fn img_written_rect(&mut self, _im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
            self.note(format!("img_written_rect {} {} {} {} {} {} {}", lv, l0, nl, x, y, w, h));
        }
        fn count_op(&mut self) {
            self.count_op();
        }
    }
}
