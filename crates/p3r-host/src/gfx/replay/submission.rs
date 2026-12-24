//! A submission's begin, its parts and its commit (`vka_exec.c`'s `vka_rp_sub_begin`, `chunk`,
//! `chunk_check`, `part_submit`, `part_begin`, `sub_commit`, and the hang report).
//!
//! A submission records its commands into one command buffer of one of [`NSLOT`] slots and hands them to
//! the queue in parts, so the GPU starts on its first passes while the rest is recorded. The parts run in
//! order on the one queue, and the barriers recorded in a part cover what later parts do; only the last
//! part signals the submission's fence. A part cut at a GPU wait commits without a signal, and its effects
//! wait in [`Carry`] for the signal that covers them.
//!
//! The ORDER of the calls is the point: each function below makes them in the C's order, one by one.
//!
//! Several threads use this. The replay thread (or a submitting thread inline) records and commits: what
//! only it touches is [`Replay`]. The game's thread counts the frames, the completion thread reads the
//! times, the device's watcher asks for the hang report, the present thread for the pace line's parts: what
//! they reach is [`Shared`], atomics and two small locks, and never the recording thread's own state.

use super::carry::Carry;
use super::occlusion::Ring;
use super::post::{Post, Posts};
use super::queues::{queues, Queues};
use super::segments::{Segments, SEGQ};
use super::sys::{qt, Part, PartArg, Sys, NO_QUERY};
use super::times::{FrameStarts, Times, NCHUNK, QPS};
use crate::gfx::vk::{VkCommandBuffer, VkCommandPool, VkFence, VkQueryPool, VK_SUCCESS};
use std::ffi::c_int;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

/// Command buffer slots.
pub const NSLOT: usize = 8;
/// Submissions the hang report keeps, by fence.
pub const NHREC: usize = 16;
/// Draws a part holds before it is ended and submitted (DM_VK_CHUNK's default).
pub const CHUNK_DRAWS: u64 = 150;
/// Draws a pass holds before it is ended and the part submitted with it (DM_VK_CHUNK_PASS's default).
pub const CHUNK_PASS: u64 = 150;
/// A pass over at most this many pixels of depth is never split mid-pass for chunking: a 6400x6400 ink map
/// costs ~400 MB to store and load on a tiler.
pub const MAX_SPLIT_PIXELS: u64 = 16 << 20;
/// The recording thread's priority (DM_VK_REPLAY_NICE): beside the game's own busy threads.
const REPLAY_NICE: c_int = -8;

/// One command buffer slot: the submission's command buffer, its fence, the command buffers it goes on in,
/// and the fence of a commit that had no timeline signal.
struct Slot {
    cb: VkCommandBuffer,
    fence: u64,
    x: [VkCommandBuffer; NCHUNK as usize],
    vf: VkFence,
    vf_on: bool,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            cb: VkCommandBuffer::NULL,
            fence: 0,
            x: [VkCommandBuffer::NULL; NCHUNK as usize],
            vf: VkFence::NULL,
            vf_on: false,
        }
    }
}

/// What one submission held, by fence, for the `[RED]` lines of a GPU hang.
#[derive(Clone, Copy, Default)]
pub struct HangRec {
    pub fence: u64,
    pub frame: u64,
    /// The queue's serial.
    pub queue: u64,
    pub draws: u64,
    pub ops: u64,
    pub skipped: u64,
    /// How long it was recorded.
    pub t_ns: u64,
    /// When its latest commit was handed to the queue; 0 when that commit is the submit that failed.
    pub sub_ns: u64,
}

/// Where the recording time goes, cumulative (the pace line and the replay statistics read it).
#[derive(Default)]
pub struct Clocks {
    pub begin: AtomicU64,
    pub prep: AtomicU64,
    pub commit: AtomicU64,
    /// The start's wait for its command buffer slot: the GPU, not CPU work.
    pub slot: AtomicU64,
    /// The commit's parts: the encoder's end, the upload batches, `vkQueueSubmit`.
    pub cm_enc: AtomicU64,
    pub cm_up: AtomicU64,
    pub cm_sub: AtomicU64,
    /// Submissions' recording, start to end.
    pub rec: AtomicU64,
    /// Parts handed to the queue, and submissions.
    pub chunks: AtomicU64,
    pub subs: AtomicU64,
    /// Inline uniform updates (`g_n_ub`).
    pub ubs: AtomicU64,
    /// Clears that went into a pass (`g_n_pclear`).
    pub pclears: AtomicU64,
}

/// One thread adds, so a load and a store are enough.
fn add(c: &AtomicU64, v: u64) {
    c.store(c.load(Relaxed).wrapping_add(v), Relaxed);
}

/// What threads other than the recording one reach.
pub struct Shared {
    /// The game's frame (`g_frame`).
    pub frame: AtomicU64,
    /// The slot the next submission takes.
    slot_i: AtomicU32,
    /// The thread that records submissions.
    rec_tid: AtomicI32,
    /// The replay's start of each recent frame, for the completion thread's span posts.
    pub fstart: FrameStarts,
    hrec: Mutex<[HangRec; NHREC]>,
    pub head: Mutex<super::frame::Head>,
    pub skipw_pct: AtomicI32,
    pub warm_n: AtomicI32,
    pub clocks: Clocks,
    pub times: Times,
    pub seg: Segments,
    pub oq: Ring,
}

/// `g_cb` for the drawing code, which asks for it (`vka_rp_cb`) while a method of [`Replay`] runs: the
/// field must not be read past that method's `&mut self`.
static CUR_CB: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The command buffer being recorded, null without one.
pub fn cur_cb() -> VkCommandBuffer {
    VkCommandBuffer(CUR_CB.load(Relaxed) as _)
}

/// The replay's state on the thread that records.
pub struct Replay {
    pub sh: Arc<Shared>,
    // ---- the command buffers ----
    pool: VkCommandPool,
    pub cb: VkCommandBuffer,
    slots: [Slot; NSLOT],
    // ---- the submission in progress ----
    /// Parts handed to the queue so far.
    nx: u32,
    chunk_draws: c_int,
    /// Draws at the part in progress' start.
    chunk_d0: u64,
    sub_draws0: u64,
    sub_ops0: u64,
    sub_skip0: u64,
    sub_t0: u64,
    /// The reports a render condition reads, and the fences of the latest submissions by number.
    pub rc: super::conditions::Table,
    /// The next submission goes on with one cut at a GPU wait: its texture work was done at its first part.
    sub_cont: bool,
    /// The frame of the submission the worker replays.
    job_frame: u64,
    job_frame_set: bool,
    /// The fence of the submission being replayed, reserved before it; 0 = reserved at its commit.
    pub cur_fence: u64,
    /// The gate the next submission to the queue waits for.
    pub gate_next: u64,
    pub posts: Posts,
    carry: Carry,
    // ---- the command loop ----
    /// The return points of the calls being run, innermost last (`g_xret`).
    pub xret: [*const u8; super::run::QS_NRET],
    pub nret: usize,
    /// Where a park that does not hold is written, null when no one may park (`g_pk`).
    pub pk: *mut super::run::Cont,
    // ---- the recording thread's priority ----
    nice_tid: c_int,
    nice_orig: c_int,
    nice_cur: c_int,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn new() -> Shared {
        Shared {
            frame: AtomicU64::new(0),
            slot_i: AtomicU32::new(0),
            rec_tid: AtomicI32::new(0),
            fstart: FrameStarts::new(),
            hrec: Mutex::new([HangRec::default(); NHREC]),
            head: Mutex::new(super::frame::Head::default()),
            skipw_pct: AtomicI32::new(0),
            warm_n: AtomicI32::new(0),
            clocks: Clocks::default(),
            times: Times::new(),
            seg: Segments::new(),
            oq: Ring::new(),
        }
    }

    /// The game's frame (`vka_frame`).
    pub fn frame(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    /// The thread that records submissions, for the pace line's thread statistics.
    pub fn rec_tid(&self) -> c_int {
        self.rec_tid.load(Relaxed)
    }

    /// When the replay began recording frame `f`'s first submission; 0 when not known.
    pub fn frame_start_ns(&self, f: u64) -> u64 {
        self.fstart.ns_of(f)
    }

    /// The slot of the submission in progress, or of the last one.
    fn slot(&self) -> usize {
        self.slot_i.load(Relaxed).wrapping_sub(1) as usize % NSLOT
    }

    // ------------------------------------------------------------------ the hang report

    /// `vka_exec_hang_report`: what each recent submission held, for the `[RED]` lines of a GPU hang.
    pub fn hang_report(&self, s: &mut dyn Sys, fence: u64) {
        let t = s.now_ns();
        let hrec = *locked(&self.hrec);
        for f in fence..fence.wrapping_add(NHREC as u64) {
            let i = (f % NHREC as u64) as usize;
            if hrec[i].fence != f {
                continue;
            }
            // sub_ns 0: its commit had not returned from the submit yet, so nothing of it after its last
            // part split went to the queue.
            let when = if hrec[i].sub_ns != 0 {
                format!("its latest commit handed to the queue {:.2} s before", (t.wrapping_sub(hrec[i].sub_ns)) as f64 / 1e9)
            } else {
                "its latest commit is the submit that failed (not handed to the queue)".to_string()
            };
            let h = hrec[i];
            crate::vred!(
                "GPU hang: submission {} (frame {}, queue serial {}): {} draws, {} clears / copies, {} skipped, recorded in {:.2} ms, {}",
                h.fence,
                h.frame,
                h.queue,
                h.draws,
                h.ops,
                h.skipped,
                h.t_ns as f64 / 1e6,
                when
            );
        }
        let k = self.slot();
        if self.times.slot_ts(k) {
            crate::vred!(
                "GPU hang: the submission being recorded (frame {}) had handed {} parts to the queue, {} of them seen finished",
                self.times.slot_frame(k),
                self.times.part_no(k).wrapping_sub(1),
                self.times.part_seen()
            );
        }
        s.qtrace_dump();
    }
}

impl Replay {
    pub fn new() -> Replay {
        Replay::with(Arc::new(Shared::new()))
    }

    fn with(sh: Arc<Shared>) -> Replay {
        Replay {
            sh,
            pool: VkCommandPool::NULL,
            cb: VkCommandBuffer::NULL,
            slots: [const { Slot::new() }; NSLOT],
            nx: 0,
            chunk_draws: -1,
            chunk_d0: 0,
            sub_draws0: 0,
            sub_ops0: 0,
            sub_skip0: 0,
            sub_t0: 0,
            rc: super::conditions::Table::default(),
            sub_cont: false,
            job_frame: 0,
            job_frame_set: false,
            cur_fence: 0,
            gate_next: 0,
            posts: Posts::new(),
            carry: Carry::new(),
            xret: [std::ptr::null(); super::run::QS_NRET],
            nret: 0,
            pk: std::ptr::null_mut(),
            nice_tid: 0,
            nice_orig: 0,
            nice_cur: 1000,
        }
    }

    /// The command buffer being recorded, null without one (`vka_rp_cb`).
    pub fn cb(&self) -> VkCommandBuffer {
        self.cb
    }

    pub fn queues(&self) -> &'static Queues {
        queues()
    }

    /// The command buffer being recorded, also where [`cur_cb`] reads it.
    fn set_cb(&mut self, cb: VkCommandBuffer) {
        self.cb = cb;
        CUR_CB.store(cb.0 as usize, Relaxed);
    }

    /// The frame of the submission the worker replays (`vka_exec_sub_frame`).
    pub fn set_job_frame(&mut self, f: u64) {
        self.job_frame = f;
        self.job_frame_set = true;
    }

    /// The replay's next submission to the queue waits for this gate; of two before one submission the later
    /// one, as gates open in order.
    pub fn gate(&mut self, g: u64) {
        self.gate_next = self.gate_next.max(g);
    }

    /// Parts handed to the queue so far.
    pub fn nx(&self) -> u32 {
        self.nx
    }

    /// Parts handed to the queue so far, for a test that fills them.
    pub fn set_nx(&mut self, n: u32) {
        self.nx = n;
    }

    /// The submission's operations at its start, for a gate's part of its own.
    pub fn sub_ops0(&self) -> u64 {
        self.sub_ops0
    }

    /// The submission's effects so far, for the commands that add to them.
    pub fn posts_mut(&mut self) -> &mut Posts {
        &mut self.posts
    }

    /// The next submission goes on with one cut at a GPU wait (`vka_rp_sub_cont`).
    pub fn set_sub_cont(&mut self, on: bool) {
        self.sub_cont = on;
    }

    /// The reports a render condition reads, and whether the submission in progress is still being
    /// recorded.
    pub fn rc(&self) -> &super::conditions::Table {
        &self.rc
    }

    /// The fence of the submission being replayed, reserved before it (`vka_rp_exec`); 0 = reserved at its
    /// commit.
    pub fn set_cur_fence(&mut self, fence: u64) {
        if fence != 0 {
            self.cur_fence = fence;
        }
    }

    fn slot_of(&self) -> usize {
        self.sh.slot()
    }

    fn gate_take(&mut self) -> u64 {
        let g = self.gate_next;
        self.gate_next = 0;
        g
    }

    /// The frame of the submission being recorded.
    fn sub_frame(&self) -> u64 {
        if self.job_frame_set { self.job_frame } else { self.sh.frame() }
    }

    // ------------------------------------------------------------------ the start

    /// `vka_rp_sub_begin`: a submission begins. `reserved` is the worker's fence, or 0 for an inline
    /// submission that reserves one at its commit.
    pub fn begin(&mut self, s: &mut dyn Sys, reserved: u64) {
        let cont = self.sub_cont;
        self.sub_cont = false;
        let tb0 = s.now_ns();
        s.perf_thread(0);
        s.ctl_sub();
        self.sh.rec_tid.store(s.tid(), Relaxed);
        self.replay_nice(s);
        let f = self.sub_frame();
        self.sh.fstart.take(f, s.now_ns());
        self.posts.clear();
        self.rc.sub_none();
        self.set_cb(VkCommandBuffer::NULL);
        if !s.init() {
            return;
        }
        s.gpu_floor();
        if s.hung() {
            // No command buffer: the commit takes the CPU path and runs the effects without the GPU.
            crate::vred_once!("GPU hang: submissions from now on run their effects without the GPU");
            return;
        }
        let (draws, ops, skipped) = s.draw_stats();
        self.sub_draws0 = draws;
        self.sub_ops0 = ops;
        self.sub_skip0 = skipped;
        self.sub_t0 = s.now_ns();
        add(&self.sh.clocks.subs, 1);
        self.rc.sub_begin();
        if self.pool.is_null() {
            let Some(pool) = s.create_command_pool() else {
                crate::vred!("submission command buffers not made");
                self.pool = VkCommandPool::NULL;
                return;
            };
            let Some(cbs) = s.allocate(pool, NSLOT as u32) else {
                crate::vred!("submission command buffers not made");
                self.pool = VkCommandPool::NULL;
                return;
            };
            self.pool = pool;
            for (i, cb) in cbs.into_iter().enumerate() {
                self.slots[i].cb = cb;
            }
        }
        self.sh.slot_i.store(self.sh.slot_i.load(Relaxed).wrapping_add(1), Relaxed);
        let k = self.slot_of();
        // A slot whose last commit went without a timeline signal waits for its own fence: its timeline
        // value comes only with a later commit, which this thread makes.
        let ts0 = s.now_ns();
        if self.slots[k].vf_on {
            if !s.wait_for_fences(self.slots[k].vf, s.hang_ns()) {
                crate::vred_once!("a command buffer slot's fence was not reached in the hang time: reused anyway");
            }
            s.reset_fences(self.slots[k].vf);
            self.slots[k].vf_on = false;
            if self.sh.times.slot_ts(k) {
                self.sh.times.slot_done(k, s);
            }
        } else if self.slots[k].fence != 0 {
            s.wait_done(self.slots[k].fence, u64::MAX);
        }
        add(&self.sh.clocks.slot, s.now_ns().wrapping_sub(ts0));
        // The slot's segment timestamps, kept for reports whose effects run later, before this use resets
        // them.
        self.sh.seg.save(k, s);
        let done = s.done();
        for i in 0..NSLOT {
            if self.sh.times.slot_ts(i) && self.slots[i].fence <= done {
                self.sh.times.slot_done(i, s);
            }
        }
        self.set_cb(self.slots[k].cb);
        s.reset_command_buffer(self.cb);
        s.begin_command_buffer(self.cb);
        s.gbar_cb(self.cb);
        if self.sh.times.init(|| s.ts_facts()) {
            let qp = self.sh.times.pool();
            s.reset_queries(self.cb, qp, (k * QPS as usize) as u32, QPS);
            s.write_timestamp(self.cb, true, qp, (k * QPS as usize) as u32);
            self.sh.times.begin_slot(k, self.sh.frame());
            self.sh.seg.begin_slot(k);
            if self.sh.seg.on() && !self.sh.seg.pool() {
                match s.create_query_pool((NSLOT * SEGQ) as u32) {
                    Some(p) => self.sh.seg.set_pool(p, self.sh.times.ns_per_tick()),
                    None => {
                        self.sh.seg.off();
                        crate::vred!("segment timestamps: no query pool: one time for the whole submission");
                    }
                }
            }
            if self.sh.seg.pool() {
                s.reset_queries(self.cb, self.sh.seg.pool_of(), self.sh.seg.base() as u32, SEGQ as u32);
            }
        }
        s.enc_start(self.cb);
        // The host's writes to guest memory before this submission, and earlier submissions' writes.
        s.barrier(self.cb);
        if !cont {
            let tp0 = s.now_ns();
            s.tex_prepare(self.cb, if reserved != 0 { reserved } else { s.fence_last().wrapping_add(1) });
            add(&self.sh.clocks.prep, s.now_ns().wrapping_sub(tp0));
            // The re-uploads of CPU-written textures before the submission's draws read them.
            s.barrier(self.cb);
        }
        s.draw_sub_begin(self.cb, k);
        // The game submits: the pipeline threads are resumed.
        s.pso_pause(false);
        self.chunk_draws = CHUNK_DRAWS as c_int;
        self.nx = 0;
        let (draws, _, _) = s.draw_stats();
        self.chunk_d0 = draws;
        add(&self.sh.clocks.begin, s.now_ns().wrapping_sub(tb0));
    }

    /// `replay_nice`: the recording thread's priority, live from the next submission.
    fn replay_nice(&mut self, s: &mut dyn Sys) {
        let t = s.tid();
        if t != self.nice_tid {
            self.nice_tid = t;
            self.nice_orig = s.priority().unwrap_or(0);
            self.nice_cur = 1000;
        }
        if REPLAY_NICE == self.nice_cur {
            return;
        }
        if let Some(errno) = s.set_priority(REPLAY_NICE) {
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, Relaxed) < 2 {
                crate::vred!("replay thread priority {}: errno {}", REPLAY_NICE, errno);
            }
        } else {
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, Relaxed) < 4 {
                crate::vlog!("replay thread {}: priority {} (was {})", t, REPLAY_NICE, self.nice_orig);
            }
        }
        self.nice_cur = REPLAY_NICE;
    }

    // ------------------------------------------------------------------ the parts

    /// `chunk`: the part in progress ends and goes to the queue, and the submission goes on in the slot's
    /// next command buffer.
    pub fn chunk(&mut self, s: &mut dyn Sys) {
        let k = self.slot_of();
        self.sh.times.parts_peek(k, s);
        if self.nx >= NCHUNK {
            return;
        }
        if self.slots[k].x[self.nx as usize].is_null() {
            // The pool: not while the encoder thread records into one of its command buffers.
            s.enc_sync();
            let Some(cbs) = s.allocate(self.pool, 1) else {
                self.slots[k].x[self.nx as usize] = VkCommandBuffer::NULL;
                self.nx = NCHUNK;
                return;
            };
            self.slots[k].x[self.nx as usize] = cbs[0];
        }
        let next = self.slots[k].x[self.nx as usize];
        self.nx += 1;
        // The part's bottom and the next part's top timestamps: the slot's queries were reset at the
        // submission's start, in its first part.
        let part = self.sh.times.part_no(k);
        let ts = self.sh.times.slot_ts(k) && part < NCHUNK + 1;
        let pe = PartArg {
            cb: self.cb,
            q: if ts { (k * QPS as usize + 2 * (part - 1) as usize + 1) as u32 } else { NO_QUERY },
            gate: self.gate_take(),
        };
        let pb = PartArg { cb: next, q: if ts { (k * QPS as usize + 2 * part as usize) as u32 } else { NO_QUERY }, gate: 0 };
        if ts {
            self.sh.times.part_next(k);
        }
        // A game barrier left pending, in this part: it covers the parts after it.
        s.gbar_settle(self.cb);
        s.ub_flush();
        // The upload batch goes first: the part may use what it made.
        s.up_flush();
        s.up_throttle();
        // The part's GPU writes are on the queue from here.
        s.tex_gw_part();
        // With the encoder the part's end, its submit and the next part's reset and begin are made on its
        // thread, in order with the calls before: the replay thread goes on.
        if s.enc_call(Part::Submit, pe) {
            s.enc_call(Part::Begin, pb);
            s.enc_switch(next);
        } else {
            part_submit(s, pe, self.sh.times.pool());
            part_begin(s, pb, self.sh.times.pool());
        }
        s.qtrace(qt::PART, self.queues().active().serial, self.cur_fence, part);
        self.set_cb(next);
        s.gbar_cb(self.cb);
        s.draw_cb_switch(self.cb);
        let (draws, _, _) = s.draw_stats();
        self.chunk_d0 = draws;
        add(&self.sh.clocks.chunks, 1);
    }

    /// `chunk_check`: a part of [`CHUNK_DRAWS`] draws, or a pass of [`CHUNK_PASS`] draws, ends here and the
    /// part is submitted.
    pub fn chunk_check(&mut self, s: &mut dyn Sys) {
        // No part left: chunk() would do nothing and leave the draw count, so every later draw would end
        // its pass.
        if self.cb.is_null() || self.nx >= NCHUNK {
            return;
        }
        let (draws, _, _) = s.draw_stats();
        let q = self.queues().active();
        let in_part = draws.wrapping_sub(self.chunk_d0);
        if self.chunk_draws > 0 && in_part >= self.chunk_draws as u64 && s.rp_split_ok(&q.rt, q.has_rt) {
            s.rp_end();
            self.chunk(s);
            return;
        }
        if in_part >= CHUNK_PASS && s.rp_open_for(&q.rt, q.has_rt) {
            let (w, h) = s.rp_depth();
            if (w as u64) * (h as u64) >= MAX_SPLIT_PIXELS {
                return;
            }
            s.rp_end();
            self.chunk(s);
        }
    }

    // ------------------------------------------------------------------ the commit

    /// `vka_rp_sub_commit`: an inline submission's commit, with no timeline signal.
    pub fn commit(&mut self, s: &mut dyn Sys, reserved: u64) -> u64 {
        let t0 = s.now_ns();
        let f = self.sub_commit(s, reserved, false, 0);
        add(&self.sh.clocks.commit, s.now_ns().wrapping_sub(t0));
        f
    }

    /// `vka_rp_sub_commit_sig`: the worker's commit with `qs_commit`'s timeline value. 0: no signal, so its
    /// effects wait for the commit that signals past its fence.
    pub fn commit_sig(&mut self, s: &mut dyn Sys, reserved: u64, signal: u64) -> u64 {
        let t0 = s.now_ns();
        let f = self.sub_commit(s, reserved, true, signal);
        add(&self.sh.clocks.commit, s.now_ns().wrapping_sub(t0));
        f
    }

    /// `sub_commit`: the pass is closed and the queries flushed, the posts are taken, and the submission
    /// goes to the queue.
    fn sub_commit(&mut self, s: &mut dyn Sys, reserved: u64, has_sig: bool, mut signal: u64) -> u64 {
        let fence = if reserved != 0 { reserved } else { s.fence_next() };
        self.cur_fence = 0;
        // g_post and g_carry have no lock: one thread commits.
        self.commit_on_one_thread(fence, signal);
        if !has_sig {
            signal = fence;
        }
        self.rc.sub_commit(fence);
        if !self.cb.is_null() && s.draw_stats().0 > self.sub_draws0 {
            // The frame's span at the end of this submission with draws.
            self.posts.push(Post::Span { frame: self.sub_frame() });
        }
        if !self.cb.is_null() {
            // Close the pass and post the submission-end query flush before the posts are taken.
            s.rp_end();
            self.sh.oq.flush(&mut self.posts, s, !self.cb.is_null());
        }
        let ops = self.posts.as_slice().to_vec();
        self.posts.clear();
        let ops = match self.carry.take(fence, signal, ops) {
            Some(ops) => ops,
            None => Vec::new(),
        };
        if self.cb.is_null() {
            if signal != 0 {
                s.fence_cpu(signal, ops);
            }
            return fence;
        }
        s.ub_flush();
        // The submission's last dispatches before the steps below and the next submission's.
        s.disp_settle(self.cb);
        // GPU texture writes made visible in guest storage before the host barrier.
        s.tex_writeback(self.cb);
        // The texture IDs its shaders read through the pool: copied out for the host and cleared.
        s.tex_pfb_commit(self.cb, fence);
        s.host_barrier(self.cb);
        let tc0 = s.now_ns();
        // Every call made: the command buffer is complete.
        s.enc_stop();
        add(&self.sh.clocks.cm_enc, s.now_ns().wrapping_sub(tc0));
        let k = self.slot_of();
        if self.sh.times.slot_ts(k) {
            let part = self.sh.times.part_no(k);
            s.write_timestamp(self.cb, false, self.sh.times.pool(), (k * QPS as usize + 2 * (part - 1) as usize + 1) as u32);
        }
        let mut r = s.end_command_buffer(self.cb);
        let (draws, ops_now, skipped) = s.draw_stats();
        add(&self.sh.clocks.rec, s.now_ns().wrapping_sub(self.sub_t0));
        let t = s.now_ns();
        let hr = HangRec {
            fence,
            frame: self.sh.frame(),
            queue: self.queues().active().serial,
            draws: draws.wrapping_sub(self.sub_draws0),
            ops: ops_now.wrapping_sub(self.sub_ops0),
            skipped: skipped.wrapping_sub(self.sub_skip0),
            t_ns: t.wrapping_sub(self.sub_t0),
            sub_ns: 0,
        };
        locked(&self.sh.hrec)[(fence % NHREC as u64) as usize] = hr;
        s.tex_gw_commit(fence);
        let tc0 = s.now_ns();
        // Before the submission that may use what it made.
        s.up_flush();
        s.up_throttle();
        let tc1 = s.now_ns();
        add(&self.sh.clocks.cm_up, tc1.wrapping_sub(tc0));
        let ks = self.slot_of();
        if signal == 0 && self.slots[ks].vf.is_null() {
            self.slots[ks].vf = s.create_fence().unwrap_or(VkFence::NULL);
        }
        if r == VK_SUCCESS {
            r = s.submit_fence(self.cb, signal, if signal == 0 { self.slots[ks].vf } else { VkFence::NULL }, self.gate_take());
        }
        if r == VK_SUCCESS && signal == 0 && !self.slots[ks].vf.is_null() {
            // No fence made: the slot waits for the timeline, as a signalled one.
            self.slots[ks].vf_on = true;
        }
        add(&self.sh.clocks.cm_sub, s.now_ns().wrapping_sub(tc1));
        let sub_ns = s.now_ns();
        locked(&self.sh.hrec)[(fence % NHREC as u64) as usize].sub_ns = sub_ns;
        self.slots[ks].fence = fence;
        s.scratch_retire(fence);
        if r != VK_SUCCESS {
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, Relaxed) < 8 {
                crate::vred!("submission {}: {} (its effects run without the GPU)", fence, r);
            }
            s.qtrace(qt::SUBMIT_ERR, self.queues().active().serial, fence, r as u32);
            let mut sr = VK_SUCCESS;
            if signal != 0 {
                // Signalled by the host: later submissions may wait for it.
                sr = s.host_signal(signal);
            }
            if sr != VK_SUCCESS {
                s.fence_cpu(signal, ops);
                self.set_cb(VkCommandBuffer::NULL);
                return fence;
            }
        }
        if signal != 0 {
            s.fence_post(signal, ops);
        }
        self.set_cb(VkCommandBuffer::NULL);
        fence
    }

    /// The diagnostic that `g_post` and `g_carry` have no lock because one thread commits. The C compares
    /// thread pointers; the thread's identity says the same thing.
    fn commit_on_one_thread(&mut self, fence: u64, signal: u64) {
        static FIRST: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);
        static N: AtomicI32 = AtomicI32::new(0);
        let me = std::thread::current().id();
        let mut first = FIRST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(was) = *first {
            if was != me && N.fetch_add(1, Relaxed) < 4 {
                crate::vred!("submission commit on another thread than the first (fence {}, signal {})", fence, signal);
            }
        }
        *first = Some(me);
    }
}

/// `part_submit`: the part ends and goes to the queue, without a signal. On the encoder thread when the encoder is on,
/// so it touches nothing of the replay's.
pub fn part_submit(s: &mut dyn Sys, a: PartArg, qp: VkQueryPool) {
    if a.q != NO_QUERY {
        s.write_timestamp(a.cb, false, qp, a.q);
    }
    let mut r = s.end_command_buffer(a.cb);
    if r == VK_SUCCESS {
        // No gate semaphore: nothing to wait on.
        let gate = if s.gate_sem().is_null() { 0 } else { a.gate };
        r = s.submit(a.cb, gate);
    }
    if r != VK_SUCCESS {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.fetch_add(1, Relaxed) < 4 {
            crate::vred!("part of a submission: {}", r);
        }
        s.qtrace(qt::SUBMIT_ERR, 0, 0, r as u32);
    }
}

/// `part_begin`: the next part's command buffer is reset and begun.
pub fn part_begin(s: &mut dyn Sys, a: PartArg, qp: VkQueryPool) {
    s.reset_command_buffer(a.cb);
    s.begin_command_buffer(a.cb);
    if a.q != NO_QUERY {
        s.write_timestamp(a.cb, true, qp, a.q);
    }
}

/// The recording thread's [`Replay`], at one address for the run.
struct Global(UnsafeCell<Replay>);
// SAFETY: `replay` is only for the thread that records; the other threads go through `shared`.
unsafe impl Sync for Global {}
// SAFETY: the posts hold raw pointers into the game's memory, which live for the run.
unsafe impl Send for Global {}

static SHARED: LazyLock<Arc<Shared>> = LazyLock::new(|| Arc::new(Shared::new()));
static REPLAY: LazyLock<Global> = LazyLock::new(|| Global(UnsafeCell::new(Replay::with(SHARED.clone()))));

/// `S`, `g_slot`, `g_carry` and the rest of the recording thread's state.
///
/// # Safety
/// On the thread that records submissions, and no other borrow of it is alive.
pub unsafe fn replay() -> &'static mut Replay {
    // SAFETY: the caller's promise.
    unsafe { &mut *REPLAY.0.get() }
}

/// What every thread may read.
pub fn shared() -> &'static Shared {
    &SHARED
}


#[cfg(test)]
mod tests {
    use super::super::sys::mock::Rec;
    use super::*;

    fn setup() -> (Replay, Rec) {
        (Replay::new(), Rec::new())
    }

    /// A submission begun in slot `k`, with `draws` draws recorded into it.
    fn begun(draws: u64) -> (Replay, Rec) {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        s.draws = draws;
        s.clear();
        (r, s)
    }

    #[test]
    fn a_plain_submission_makes_its_calls_in_the_c_s_order() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        let begin = s.calls.clone();
        s.clear();
        let f = r.commit_sig(&mut s, 5, 9);
        assert_eq!(f, 5);
        assert_eq!(
            s.calls,
            vec![
                "rp_end",
                "ub_flush",
                "disp_settle 100",
                "tex_writeback 100",
                "tex_pfb_commit 5",
                "host_barrier 100",
                "enc_stop",
                "write_timestamp bottom 11 1",
                "end_command_buffer 100",
                "tex_gw_commit 5",
                "up_flush",
                "up_throttle",
                "submit_fence 100 9 0 0",
                "scratch_retire",
                "fence_post",
            ]
        );
        // the posts go to the completion thread with the signal
        assert_eq!(s.posted, vec![(9, Vec::<Post>::new())]);
        assert_eq!(begin[0], "perf_thread");
    }

    #[test]
    fn the_start_makes_its_calls_in_the_c_s_order() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        assert_eq!(
            s.calls,
            vec![
                "perf_thread",
                "ctl_sub",
                "priority",
                "set_priority",
                "init",
                "gpu_floor",
                "create_command_pool",
                "allocate",
                "reset_command_buffer 100",
                "begin_command_buffer 100",
                "gbar_cb 100",
                "reset_queries 11 0 66",
                "write_timestamp top 11 0",
                "create_query_pool 1024",
                "reset_queries 12 0 128",
                "enc_start",
                "barrier 100",
                "tex_prepare 5",
                "barrier 100",
                "draw_sub_begin 0",
                "pso_pause false",
            ]
        );
    }

    #[test]
    fn a_continued_submission_does_not_prepare_the_textures_again() {
        let (mut r, mut s) = setup();
        r.set_sub_cont(true);
        r.begin(&mut s, 5);
        // the texture work of a submission cut at a GPU wait was done at its first part
        assert!(!s.has("tex_prepare 5"));
        assert_eq!(s.count("barrier 100"), 1);
    }

    #[test]
    fn a_hung_run_has_no_command_buffer_and_its_effects_run_on_the_cpu() {
        let (mut r, mut s) = setup();
        s.hung = true;
        r.begin(&mut s, 5);
        assert!(!s.has("create_command_pool"));
        assert!(r.cb().is_null());
        s.clear();
        let f = r.commit(&mut s, 5);
        assert_eq!(f, 5);
        // no command buffer: the CPU path, and the fence is the signal
        assert_eq!(s.calls, vec!["fence_cpu"]);
        assert_eq!(s.posted, vec![(5, Vec::<Post>::new())]);
    }

    #[test]
    fn a_commit_without_a_signal_carries_its_effects_and_a_later_one_takes_them() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        // a signal of 0: the effects wait for the commit that signals past this fence
        let f = r.commit_sig(&mut s, 5, 0);
        assert_eq!(f, 5);
        // no signal: nothing is posted, the effects are carried, and the slot keeps its own fence
        assert!(s.posted.is_empty());
        assert_eq!(r.carry.len(), 1);
        assert!(s.has("create_fence"));
        assert!(s.calls.iter().any(|c| c == "submit_fence 100 0 300 0"));
        assert!(r.slots[0].vf_on);
        // the slot is reused only eight submissions later, and then it waits for that fence first
        for i in 0..7 {
            r.begin(&mut s, 6 + i);
            r.commit_sig(&mut s, 6 + i, 0);
        }
        s.clear();
        r.begin(&mut s, 13);
        assert!(s.has("wait_for_fences 300"));
        assert!(s.has("reset_fences 300"));
        assert!(!r.slots[0].vf_on);
    }

    #[test]
    fn a_part_waits_for_the_gate_it_took() {
        let (mut r, mut s) = begun(CHUNK_DRAWS);
        r.gate_next = 4;
        r.chunk_check(&mut s);
        // the gate is taken once, by the part that is submitted, and reset
        assert!(s.calls.iter().any(|c| c == "submit 100 gate 4"));
        assert_eq!(r.gate_next, 0);
        // and the submission goes on in the slot's next command buffer
        assert_eq!(r.cb, VkCommandBuffer(108));
        assert!(s.has("enc_sync"));
        assert!(s.has("gbar_settle 100"));
        assert!(s.has("tex_gw_part"));
        assert!(s.has("draw_cb_switch 108"));
    }

    #[test]
    fn a_part_goes_through_the_encoder_when_it_is_on() {
        let (mut r, mut s) = begun(CHUNK_DRAWS);
        s.enc = true;
        r.chunk_check(&mut s);
        assert!(s.has("enc_call submit"));
        assert!(s.has("enc_call begin"));
        assert!(s.has("enc_switch 108"));
        // the part's own end and submit are the encoder's, not the replay thread's
        assert!(!s.has("submit 100 gate 0"));
    }

    #[test]
    fn a_failed_submit_signals_on_the_host_and_runs_its_effects() {
        let (mut r, mut s) = setup();
        s.submit_fence_result = -2;
        s.host_signal_result = -3;
        r.begin(&mut s, 5);
        s.clear();
        let f = r.commit_sig(&mut s, 5, 9);
        assert_eq!(f, 5);
        // the host signals the value, and when that fails the effects run on the CPU
        let hs = s.calls.iter().position(|c| c == "host_signal 9").unwrap();
        let fc = s.calls.iter().position(|c| c == "fence_cpu").unwrap();
        assert!(hs < fc);
        assert_eq!(s.posted, vec![(9, Vec::<Post>::new())]);
        assert!(r.cb().is_null());
    }

    #[test]
    fn a_failed_submit_without_a_signal_runs_its_effects_on_the_cpu() {
        let (mut r, mut s) = setup();
        s.submit_fence_result = -2;
        r.begin(&mut s, 5);
        s.clear();
        r.commit_sig(&mut s, 5, 0);
        // no signal: there is nothing for the host to signal, and the effects are carried
        assert!(!s.has("host_signal 5"));
        assert!(s.posted.is_empty());
        assert_eq!(r.carry.len(), 1);
    }

    #[test]
    fn a_slot_used_again_keeps_its_own_fence_and_its_times() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        r.commit_sig(&mut s, 5, 0);
        let vf = r.slots[0].vf;
        assert!(!vf.is_null());
        // the slot is reused eight submissions later: its fence is waited for and reset
        for i in 0..7 {
            r.begin(&mut s, 6 + i);
            r.commit_sig(&mut s, 6 + i, 0);
        }
        s.clear();
        r.begin(&mut s, 13);
        assert!(s.has(&format!("wait_for_fences {}", vf.0)));
        assert!(s.has(&format!("reset_fences {}", vf.0)));
        // and the fence is kept for the next unsignalled commit of this slot
        assert!(!r.slots[0].vf.is_null());
    }

    #[test]
    fn the_hang_report_says_what_each_recent_submission_held() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        r.commit_sig(&mut s, 5, 9);
        s.clear();
        r.sh.hang_report(&mut s, 5);
        assert!(s.has("qtrace_dump"));
        // the submission's own record is there, with the time its commit was handed to the queue
        assert_ne!(locked(&r.sh.hrec)[5 % NHREC].sub_ns, 0);
    }

    #[test]
    fn the_frame_s_start_is_taken_at_its_first_submission() {
        let (mut r, mut s) = setup();
        r.set_job_frame(3);
        r.begin(&mut s, 5);
        assert_eq!(r.sh.frame_start_ns(3), 1_000);
        assert_eq!(r.sh.rec_tid(), 7);
    }

    #[test]
    fn the_condition_table_follows_the_submission() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        // its reports read as unknown while it is being recorded
        assert!(!r.rc().sub_done(1, &s));
        r.commit_sig(&mut s, 5, 9);
        // and as done once its fence is reached
        s.done_at = 9;
        assert!(r.rc().sub_done(1, &s));
        s.done_at = 0;
        assert!(!r.rc().sub_done(1, &s));
    }

    /// Each question makes a query pool: asked at every submission, they filled the process's memory maps in 12 minutes.
    #[test]
    fn the_timestamp_pool_is_made_once() {
        let (mut r, mut s) = setup();
        for fence in 5..25 {
            r.begin(&mut s, fence);
            r.commit_sig(&mut s, fence, fence);
            s.done_at = fence;
        }
        assert_eq!(s.ts_asked.get(), 1);
        assert!(s.calls.iter().filter(|c| c.starts_with("create_query_pool")).count() <= 1);
    }

    #[test]
    fn a_start_that_ends_early_leaves_no_submission_being_recorded() {
        let (mut r, mut s) = setup();
        r.begin(&mut s, 5);
        s.hung = true;
        r.begin(&mut s, 6);
        // the first one was never committed: its reports do not stay unknown for good
        assert!(r.rc().sub_done(1, &s));
    }

    #[test]
    fn the_state_fits_a_game_thread_s_stack_while_it_is_made() {
        assert!(std::mem::size_of::<Shared>() + std::mem::size_of::<Replay>() < 64 << 10, "{} {}", std::mem::size_of::<Shared>(), std::mem::size_of::<Replay>());
    }
}
