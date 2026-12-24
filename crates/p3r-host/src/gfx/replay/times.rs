//! The GPU times (`vka_exec.c`'s `ts_init`, `gpu_tag_begin`, `gpu_slot_done`, `mtl_gpu_ms`,
//! `vka_gpu_span_ms`, `parts_peek`, `vka_exec_stall_parts`).
//!
//! A timestamp at the top and the bottom of each part of a submission; once the slot's fence is done the
//! parts' busy times go to the frame the submission was recorded in. The queue runs one part after another,
//! so the sum is the frame's GPU busy time. Busy is counted per part: with one pair for the whole
//! submission the GPU's idle time between parts, while the replay thread was still recording the next one,
//! counted as GPU time. The span (first part's top to the last part's bottom) is kept beside it: span minus
//! busy is the time the GPU waited for the recording.
//!
//! Without timestamps on the queue the frame reads -1 (no GPU time) instead of 0.
//!
//! The completion thread writes a frame's times and the frame statistics read them, and the device's
//! watcher reads the slots: every field that crosses is `SeqCst`, as the C's plain atomics are.

use super::atomics;
use super::Driver;
use crate::gfx::vk::{VkQueryPool, VK_QUERY_RESULT_64_BIT, VK_SUCCESS};
use std::sync::atomic::{AtomicI32, AtomicI8, AtomicU32, AtomicU64, AtomicU8, Ordering::*};

/// Parts a submission goes on in, beside the first (`vka_exec.c`'s `NCHUNK`).
pub const NCHUNK: u32 = 32;
/// Queries a slot: a top and a bottom per part.
pub const QPS: u32 = 2 * (NCHUNK + 1);
/// Frames the GPU-time ring holds.
const GRING: usize = 64;
/// Command buffer slots.
const NSLOT: usize = 8;

/// One frame's GPU time, written by the completion thread and read by the frame statistics.
struct Gpu {
    frame: AtomicU64,
    ns: AtomicU64,
    t0: AtomicU64,
    t1: AtomicU64,
    span: AtomicU64,
    pending: AtomicI32,
}

impl Gpu {
    const fn new() -> Gpu {
        Gpu {
            frame: AtomicU64::new(0),
            ns: AtomicU64::new(0),
            t0: AtomicU64::new(0),
            t1: AtomicU64::new(0),
            span: AtomicU64::new(0),
            pending: AtomicI32::new(0),
        }
    }
}

/// What the queue says about timestamps, read once at the first submission.
#[derive(Clone, Copy)]
pub struct TsFacts {
    /// The queue's family has `timestampValidBits`.
    pub has_timestamps: bool,
    /// `limits.timestampPeriod`, nanoseconds a tick.
    pub period_ns: f64,
    /// The timestamp query pool, null when it was not made.
    pub pool: VkQueryPool,
}

/// The GPU times of every recent frame, and the parts of the submission being recorded.
pub struct Times {
    qp: AtomicU64,
    ts_ok: AtomicI8,
    /// Nanoseconds a tick, as its bits.
    ts_ns: AtomicU64,
    gpu: [Gpu; GRING],
    slot_frame: [AtomicU64; NSLOT],
    slot_ts: [AtomicU8; NSLOT],
    slot_parts: [AtomicU32; NSLOT],
    part_seen: AtomicU32,
    /// The first part's top of the submission being peeked at, for the "after the first part's" line.
    peek_t0: AtomicU64,
    /// The longest part logged so far, in ms, as its bits: the next one must be 25% longer to be said again.
    logged: AtomicU64,
}

impl Times {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> Times {
        Times {
            qp: AtomicU64::new(0),
            ts_ok: AtomicI8::new(-1),
            ts_ns: AtomicU64::new(0),
            gpu: [const { Gpu::new() }; GRING],
            slot_frame: [const { AtomicU64::new(0) }; NSLOT],
            slot_ts: [const { AtomicU8::new(0) }; NSLOT],
            slot_parts: [const { AtomicU32::new(0) }; NSLOT],
            part_seen: AtomicU32::new(0),
            peek_t0: AtomicU64::new(0),
            logged: AtomicU64::new(200.0f64.to_bits()),
        }
    }

    /// `ts_init`: decided once, at the first submission. The facts are asked for only then: they come with a new query pool.
    pub fn init(&self, facts: impl FnOnce() -> TsFacts) -> bool {
        let now = self.ts_ok.load(Relaxed);
        if now >= 0 {
            return now != 0;
        }
        self.ts_ok.store(0, Relaxed);
        let f = facts();
        if !f.has_timestamps || f.period_ns <= 0.0 {
            crate::vred!("GPU time: the queue has no timestamps");
            return false;
        }
        if f.pool.is_null() {
            crate::vred!("GPU time: no timestamp query pool");
            return false;
        }
        self.qp.store(f.pool.0, SeqCst);
        self.ts_ns.store(f.period_ns.to_bits(), SeqCst);
        self.ts_ok.store(1, Relaxed);
        crate::vlog!("GPU time: timestamps at {:.2} ns a tick", f.period_ns);
        true
    }

    pub fn pool(&self) -> VkQueryPool {
        VkQueryPool(self.qp.load(SeqCst))
    }

    fn ns(&self) -> f64 {
        f64::from_bits(self.ts_ns.load(SeqCst))
    }

    /// Nanoseconds a timestamp tick is worth.
    pub fn ns_per_tick(&self) -> f64 {
        self.ns()
    }

    /// A submission's start in slot `k`: its queries are reset and its first part's top written
    /// (`vka_rp_sub_begin`).
    pub fn begin_slot(&self, k: usize, frame: u64) {
        self.slot_frame[k].store(frame, SeqCst);
        self.slot_ts[k].store(1, SeqCst);
        self.slot_parts[k].store(1, Relaxed);
        self.part_seen.store(0, Relaxed);
        self.tag_begin(frame);
    }

    /// `gpu_tag_begin`: the frame's slot is taken, and its parts are counted as they are handed over.
    pub fn tag_begin(&self, f: u64) {
        let k = (f % GRING as u64) as usize;
        let g = &self.gpu[k];
        if g.frame.load(SeqCst) != f {
            g.frame.store(f, SeqCst);
            g.ns.store(0, SeqCst);
            g.pending.store(0, SeqCst);
            g.t0.store(u64::MAX, SeqCst);
            g.t1.store(0, SeqCst);
            g.span.store(0, SeqCst);
        }
        g.pending.fetch_add(1, SeqCst);
    }

    /// A part is handed to the queue: its bottom and the next part's top timestamps.
    pub fn part(&self, k: usize) -> bool {
        let part = self.slot_parts[k].load(Relaxed);
        let ts = self.slot_ts[k].load(Relaxed) != 0 && part < NCHUNK + 1;
        if ts {
            self.slot_parts[k].store(part + 1, Relaxed);
        }
        ts
    }

    /// The parts the submission in slot `k` has handed to the queue so far.
    pub fn part_no(&self, k: usize) -> u32 {
        self.slot_parts[k].load(Relaxed)
    }

    /// The part in progress is over: the next one's top is written at its start.
    pub fn part_next(&self, k: usize) {
        self.slot_parts[k].store(self.slot_parts[k].load(Relaxed) + 1, Relaxed);
    }

    /// How many parts of the submission being recorded the GPU has been seen to finish.
    pub fn part_seen(&self) -> u32 {
        self.part_seen.load(Relaxed)
    }

    /// The frame of the submission in slot `k`.
    pub fn slot_frame(&self, k: usize) -> u64 {
        self.slot_frame[k].load(SeqCst)
    }

    /// The slot's timestamps are there to be read.
    pub fn slot_ts(&self, k: usize) -> bool {
        self.slot_ts[k].load(SeqCst) != 0
    }

    /// `gpu_slot_done`: the slot's fence is done, so its timestamps are there.
    pub fn slot_done(&self, slot: usize, drv: &mut dyn Driver) {
        if self.slot_ts[slot].load(SeqCst) == 0 {
            return;
        }
        self.slot_ts[slot].store(0, SeqCst);
        let mut np = self.slot_parts[slot].load(Relaxed);
        if np == 0 {
            np = 1;
        }
        if np > NCHUNK + 1 {
            np = NCHUNK + 1;
        }
        let f = self.slot_frame[slot].load(SeqCst);
        let k = (f % GRING as u64) as usize;
        let mut t = [0u64; QPS as usize];
        let ok = drv.get_query_pool_results(
            self.pool(),
            (slot * QPS as usize) as u32,
            2 * np,
            8,
            &mut t,
            VK_QUERY_RESULT_64_BIT,
        ) == VK_SUCCESS;
        let g = &self.gpu[k];
        if g.frame.load(SeqCst) != f {
            return; // the frame's slot was taken again: its parts are not this frame's
        }
        if ok && t[2 * np as usize - 1] > t[0] {
            // Busy: each part from its top (or the previous part's bottom, when the part's top was written
            // while the previous part still ran) to its bottom.
            let mut busy = 0u64;
            let mut prev = 0u64;
            let mut pmax = 0u64;
            let mut imax = 0u32;
            for i in 0..np {
                let a = t[2 * i as usize].max(prev);
                let b = t[2 * i as usize + 1];
                if b > a {
                    busy += b - a;
                    if b - a > pmax {
                        pmax = b - a;
                        imax = i;
                    }
                }
                if b > prev {
                    prev = b;
                }
            }
            // A part's GPU time is what a driver's long-command watchdog sees: the longest ones are logged.
            let ns = self.ns();
            let pms = pmax as f64 * ns / 1e6;
            let mut logged = f64::from_bits(self.logged.load(SeqCst));
            if pms >= logged {
                logged = pms * 1.25;
                self.logged.store(logged.to_bits(), SeqCst);
                crate::vlog!(
                    "GPU time: a part ran {:.1} ms (part {} of {} of a submission of frame {}; the longest so far)",
                    pms,
                    imax + 1,
                    np,
                    f
                );
            }
            let s0 = (t[0] as f64 * ns) as u64;
            let s1 = (t[2 * np as usize - 1] as f64 * ns) as u64;
            g.ns.fetch_add((busy as f64 * ns) as u64, SeqCst);
            g.span.fetch_add(s1.wrapping_sub(s0), SeqCst);
            if s0 < g.t0.load(SeqCst) {
                g.t0.store(s0, SeqCst);
            }
            if s1 > g.t1.load(SeqCst) {
                g.t1.store(s1, SeqCst);
            }
        }
        g.pending.fetch_sub(1, SeqCst);
    }

    /// `mtl_gpu_ms`: the frame's GPU busy time in ms, -1 when it is not in yet.
    pub fn gpu_ms(&self, f: u64) -> f64 {
        let k = (f % GRING as u64) as usize;
        let g = &self.gpu[k];
        if g.frame.load(SeqCst) != f || g.pending.load(SeqCst) != 0 {
            return -1.0;
        }
        g.ns.load(SeqCst) as f64 / 1e6
    }

    /// `vka_gpu_span_ms`: the submissions' spans of frame f, -1 when not in yet.
    pub fn span_ms(&self, f: u64) -> f64 {
        let k = (f % GRING as u64) as usize;
        let g = &self.gpu[k];
        if g.frame.load(SeqCst) != f || g.pending.load(SeqCst) != 0 {
            return -1.0;
        }
        g.span.load(SeqCst) as f64 / 1e6
    }

    /// `parts_peek`: the parts of the submission in progress the GPU has finished, read without waiting at
    /// each new part.
    pub fn parts_peek(&self, k: usize, drv: &mut dyn Driver) {
        let np = self.slot_parts[k].load(Relaxed);
        while self.slot_ts[k].load(Relaxed) != 0 && self.part_seen.load(Relaxed) + 1 < np {
            let seen = self.part_seen.load(Relaxed);
            let mut t = [0u64; 2];
            if drv.get_query_pool_results(
                self.pool(),
                (k * QPS as usize + 2 * seen as usize) as u32,
                2,
                8,
                &mut t,
                VK_QUERY_RESULT_64_BIT,
            ) != VK_SUCCESS
            {
                break; // VK_NOT_READY: not run yet
            }
            let ns = self.ns();
            let ms = if t[1] > t[0] { (t[1] - t[0]) as f64 * ns / 1e6 } else { 0.0 };
            if seen == 0 {
                self.peek_t0.store(t[0], Relaxed);
            }
            if ms >= 200.0 {
                crate::vlog!(
                    "GPU time: part {} of the submission of frame {} being recorded ran {:.1} ms (top to bottom; its top {:.3} s after the first part's; read at {:.3} s)",
                    seen + 1,
                    self.slot_frame[k].load(SeqCst),
                    ms,
                    t[0].wrapping_sub(self.peek_t0.load(Relaxed)) as f64 * ns / 1e9,
                    drv.now_ns() as f64 / 1e9
                );
            }
            self.part_seen.store(seen + 1, Relaxed);
        }
    }

    /// `vka_exec_stall_parts`: a fence that has not been reached for 2 s — how far the GPU got in each
    /// slot's last submission. Parts run in order, so the first part without a result is the one the GPU is
    /// stuck in.
    pub fn stall_parts(&self, drv: &mut dyn Driver) {
        if self.qp.load(SeqCst) == 0 {
            return;
        }
        for k in 0..NSLOT {
            if self.slot_ts[k].load(SeqCst) == 0 {
                continue;
            }
            let mut np = self.slot_parts[k].load(Relaxed);
            if np > NCHUNK + 1 {
                np = NCHUNK + 1;
            }
            let mut done = 0u32;
            while done < np {
                let mut t = [0u64; 2];
                if drv.get_query_pool_results(
                    self.pool(),
                    (k * QPS as usize + 2 * done as usize) as u32,
                    2,
                    8,
                    &mut t,
                    VK_QUERY_RESULT_64_BIT,
                ) != VK_SUCCESS
                {
                    break;
                }
                done += 1;
            }
            if done < np {
                crate::vred!(
                    "GPU stall: slot {} (frame {}): {} of {} parts have a result; the first without one is part {}",
                    k,
                    self.slot_frame[k].load(SeqCst),
                    done,
                    np,
                    done + 1
                );
            }
        }
    }
}

/// When the replay began recording each frame's first submission: the adaptive floor's spans.
pub struct FrameStarts {
    ns: [AtomicU64; GRING],
    frame: [AtomicU64; GRING],
}

impl FrameStarts {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> FrameStarts {
        FrameStarts { ns: atomics::<GRING>(), frame: atomics::<GRING>() }
    }

    /// The frame's start, taken at its first submission if not taken yet (`vka_rp_sub_begin`).
    pub fn take(&self, f: u64, now: u64) {
        let k = (f % GRING as u64) as usize;
        if self.frame[k].load(SeqCst) != f {
            self.ns[k].store(now, SeqCst);
            self.frame[k].store(f, SeqCst);
        }
    }

    /// The frame this slot's start belongs to, or 0 when it is not known.
    pub fn start(&self, f: u64) -> u64 {
        self.frame[(f % GRING as u64) as usize].load(SeqCst)
    }

    /// `vka_frame_start_ns`: 0 when not known.
    pub fn ns_of(&self, f: u64) -> u64 {
        let k = (f % GRING as u64) as usize;
        if self.frame[k].load(SeqCst) == f {
            self.ns[k].load(SeqCst)
        } else {
            0
        }
    }

    pub fn ns(&self, f: u64) -> u64 {
        self.ns_of(f)
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Mock;
    use super::*;

    fn k(f: u64) -> usize {
        (f % GRING as u64) as usize
    }

    fn times() -> (Times, Mock) {
        let mut m = Mock::new();
        let t = Times::new();
        assert!(t.init(|| TsFacts { has_timestamps: true, period_ns: 1.0, pool: VkQueryPool(9) }));
        (t, m)
    }

    #[test]
    fn a_part_whose_top_came_before_the_previous_part_s_bottom() {
        let (t, mut m) = times();
        t.begin_slot(0, 7);
        assert!(t.part(0)); // part 1's bottom
        // part 0: top 100, bottom 200. part 1: top 150 (before part 0's bottom), bottom 300
        m.set(0, 100, true);
        m.set(1, 200, true);
        m.set(2, 150, true);
        m.set(3, 300, true);
        t.slot_done(0, &mut m);
        // busy counts each part from its top or the previous part's bottom: 100 + 100
        assert_eq!(t.gpu_ms(7), 200.0 / 1e6);
        // the span is the first part's top to the last part's bottom
        assert_eq!(t.span_ms(7), 200.0 / 1e6);
        assert_eq!(t.gpu[k(7)].pending.load(SeqCst), 0);
    }

    #[test]
    fn a_frame_taken_again_leaves_its_parts_counted() {
        let (t, mut m) = times();
        t.begin_slot(0, 7);
        assert!(t.part(0));
        m.set(0, 100, true);
        m.set(1, 200, true);
        m.set(2, 150, true);
        m.set(3, 300, true);
        // the frame's slot is taken again, a whole ring later, before its fence is reached
        t.tag_begin(7 + GRING as u64);
        t.slot_done(0, &mut m);
        // it returns before the parts are subtracted: frame 7 still reads as not in
        assert_eq!(t.gpu_ms(7), -1.0);
        assert_eq!(t.gpu[k(7)].pending.load(SeqCst), 1);
    }

    #[test]
    fn a_frame_without_its_parts_reads_minus_one() {
        let (t, _m) = times();
        t.tag_begin(3);
        assert_eq!(t.gpu_ms(3), -1.0);
        assert_eq!(t.span_ms(3), -1.0);
        assert_eq!(t.gpu[k(3)].pending.load(SeqCst), 1);
    }

    #[test]
    fn a_part_that_has_not_run_is_not_peeked_at() {
        let (t, mut m) = times();
        t.begin_slot(0, 7);
        assert!(t.part(0));
        m.not_ready = true;
        t.parts_peek(0, &mut m);
        assert_eq!(t.part_seen.load(Relaxed), 0);
        m.not_ready = false;
        m.set(0, 10, true);
        m.set(1, 20, true);
        t.parts_peek(0, &mut m);
        // the one part has a result: it is read
        assert_eq!(t.part_seen.load(Relaxed), 1);
    }

    #[test]
    fn a_stall_reads_the_parts_without_taking_the_slot() {
        let (t, mut m) = times();
        t.begin_slot(1, 7);
        assert!(t.part(1));
        m.set(QPS, 10, true);
        m.set(QPS + 1, 20, true);
        t.stall_parts(&mut m);
        assert_eq!(t.slot_ts[1].load(SeqCst), 1);
    }

    #[test]
    fn the_timestamps_are_decided_once() {
        let t = Times::new();
        assert!(!t.init(|| TsFacts { has_timestamps: false, period_ns: 1.0, pool: VkQueryPool::NULL }));
        assert!(!t.init(|| TsFacts { has_timestamps: true, period_ns: 1.0, pool: VkQueryPool(9) }));
        let t2 = Times::new();
        assert!(t2.init(|| TsFacts { has_timestamps: true, period_ns: 1.0, pool: VkQueryPool(9) }));
        assert!(t2.init(|| TsFacts { has_timestamps: false, period_ns: 1.0, pool: VkQueryPool::NULL }));
    }

    #[test]
    fn a_frame_start_is_taken_once() {
        let fs = FrameStarts::new();
        fs.take(5, 100);
        fs.take(5, 999);
        assert_eq!(fs.ns_of(5), 100);
        assert_eq!(fs.start(5), 5);
        assert_eq!(fs.ns_of(6), 0);
    }
}
