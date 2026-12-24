//! The occlusion queries (`vka_exec.c`'s `oq_*`, NVN_COUNTER_TYPE_SAMPLES_PASSED).
//!
//! NVN's samples-passed counter is cumulative: ResetCounter zeroes it, every draw after it adds the samples
//! that pass the depth and stencil tests, and ReportCounter writes the count at that point. Two reports with
//! no reset between keep counting. On Vulkan a query cannot outlive its render pass, so after a reset the
//! first draw of a pass begins one and it ends at the pass end, before a clear inside the pass, at a report
//! and at a reset. The queries since the last report are the next report's segment: the completion thread
//! adds their results to the running count, writes it into guest memory with the completion time, and gives
//! the queries back.
//!
//! Nothing waits for the GPU: a result not available after its fence counts 1 sample, and so does a draw
//! made while counting that got no query (the ring was full) or that the replay skipped. What is not known
//! reads as visible.
//!
//! The queries are a ring of [`OQ_N`] by sequence number: the replay thread takes them in order and the
//! completion thread gives them back in the same order. One count serves every queue.
//!
//! Three threads touch this: the replay thread (reset, report, draw, flush), the completion thread (`done`)
//! and the game's frame thread (`stats`). The replay thread's own fields are `Relaxed`; `ready` is released
//! by the completion thread and acquired by the replay's, as the C's are.

use super::post::{Post, Posts};
use super::Driver;
use crate::gfx::vk::{VkQueryPool, VkResult, VK_QUERY_RESULT_64_BIT, VK_QUERY_RESULT_WITH_AVAILABILITY_BIT};
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Mutex;

/// Queries in the ring.
pub const OQ_N: u64 = 16384;
/// Results read at a time.
const OQ_RB: usize = 256;

/// What the device and the switches say, read once at the first samples-passed reset or report.
#[derive(Clone, Copy)]
pub struct Facts {
    /// DM_VK_OCCLUSION and DM_VK_NO_OCCLUSION: counted, or the constant 1.
    pub occlusion: bool,
    pub has_device: bool,
    /// The device has `hostQueryReset` and its entry point.
    pub host_query_reset: bool,
    /// `occlusionQueryPrecise`.
    pub precise: bool,
    /// The query pool, null when it was not made.
    pub pool: VkQueryPool,
    /// Why it was not made.
    pub pool_result: VkResult,
}

/// The occlusion ring. The replay thread's fields are `Relaxed`; `ready` crosses the two threads.
pub struct Ring {
    pool: AtomicU64,
    precise: AtomicBool,
    /// Decided once, at the first samples-passed reset or report: -1 not yet, 0 the constant 1, 1 counted.
    on: AtomicI8,
    // The replay thread's, without a lock: one thread records a submission.
    /// A samples-passed reset came, so draws count.
    count: AtomicBool,
    /// A reset since the last report: its count starts from 0.
    fresh: AtomicBool,
    /// A query is active in the open pass.
    open: AtomicBool,
    /// Draws of the segment that count 1 sample each.
    lost: AtomicU32,
    /// The next query's sequence number.
    head: AtomicU64,
    /// The segment's first.
    seg0: AtomicU64,
    // The completion thread's.
    /// Queries below it are reset and may begin.
    ready: AtomicU64,
    /// The running count, under its own mutex.
    acc: Mutex<u64>,
    // Statistics, read by the game's frame thread every 300 frames.
    st_reset: AtomicU64,
    st_rep: AtomicU64,
    st_const: AtomicU64,
    st_q: AtomicU64,
    st_full: AtomicU64,
    st_skip: AtomicU64,
    st_fly: AtomicU64,
    unav: AtomicU64,
    zero: AtomicU64,
}

impl Ring {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> Ring {
        Ring {
            pool: AtomicU64::new(0),
            precise: AtomicBool::new(false),
            on: AtomicI8::new(-1),
            count: AtomicBool::new(false),
            fresh: AtomicBool::new(false),
            open: AtomicBool::new(false),
            lost: AtomicU32::new(0),
            head: AtomicU64::new(0),
            seg0: AtomicU64::new(0),
            ready: AtomicU64::new(0),
            acc: Mutex::new(0),
            st_reset: AtomicU64::new(0),
            st_rep: AtomicU64::new(0),
            st_const: AtomicU64::new(0),
            st_q: AtomicU64::new(0),
            st_full: AtomicU64::new(0),
            st_skip: AtomicU64::new(0),
            st_fly: AtomicU64::new(0),
            unav: AtomicU64::new(0),
            zero: AtomicU64::new(0),
        }
    }

    /// `oq_on`: decided once, at the first samples-passed reset or report. The facts are read there, and
    /// the query pool is made there and only there.
    pub fn on(&self, drv: &mut dyn Driver) -> bool {
        let now = self.on.load(Relaxed);
        if now >= 0 {
            return now != 0;
        }
        self.on.store(0, Relaxed);
        let f = drv.oq_facts();
        if !f.occlusion {
            crate::vlog!("occlusion queries: off (DM_VK_OCCLUSION=0 or DM_VK_NO_OCCLUSION=1): every samples-passed report writes 1");
            return false;
        }
        if !f.has_device {
            crate::vred!("occlusion queries: no device: every samples-passed report writes 1");
            return false;
        }
        if !f.host_query_reset {
            crate::vred!("occlusion queries: the device has no host query reset: every samples-passed report writes 1");
            return false;
        }
        self.precise.store(f.precise, Relaxed);
        self.pool.store(f.pool.0, Relaxed);
        if f.pool.is_null() {
            crate::vred!("occlusion queries: no query pool ({}): every samples-passed report writes 1", f.pool_result);
            return false;
        }
        drv.reset_query_pool(f.pool, 0, OQ_N as u32);
        self.ready.store(OQ_N, Release);
        crate::vlog!(
            "occlusion queries: counted on the GPU ({}; a ring of {}; DM_VK_OCCLUSION=0: the constant 1)",
            if f.precise { "precise counts" } else { "not precise: a nonzero count for any sample" },
            OQ_N
        );
        self.on.store(1, Relaxed);
        true
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Relaxed) == 1
    }

    fn pool(&self) -> VkQueryPool {
        VkQueryPool(self.pool.load(Relaxed))
    }

    fn rec(&self, drv: &mut dyn Driver, q: u32, end: bool) {
        drv.record_query(self.pool(), q, end, self.precise.load(Relaxed));
    }

    /// `oq_close`: the query of the open pass ends.
    fn close(&self, drv: &mut dyn Driver) {
        if self.open.load(Relaxed) {
            self.open.store(false, Relaxed);
            let head = self.head.load(Relaxed);
            self.rec(drv, ((head - 1) % OQ_N) as u32, true);
        }
    }

    /// `vka_oq_pass_end`: the pass ends, or a clear is recorded inside it.
    pub fn pass_end(&self, drv: &mut dyn Driver) {
        self.close(drv);
    }

    /// `vka_oq_draw`: a draw about to be recorded in the open pass. While counting, the pass's first draw
    /// (or the first after a report or a clear) begins a query.
    pub fn draw(&self, drv: &mut dyn Driver, has_cb: bool) {
        if !self.count.load(Relaxed) || self.open.load(Relaxed) || !has_cb {
            return;
        }
        let head = self.head.load(Relaxed);
        let ready = self.ready.load(Acquire);
        if head >= ready {
            self.lost.fetch_add(1, Relaxed);
            self.st_full.fetch_add(1, Relaxed);
            return; // the ring is full: this draw counts 1
        }
        let fly = head.wrapping_add(1).wrapping_sub(ready.wrapping_sub(OQ_N));
        if fly > self.st_fly.load(Relaxed) {
            self.st_fly.store(fly, Relaxed);
        }
        self.rec(drv, (head % OQ_N) as u32, false);
        self.head.store(head + 1, Relaxed);
        self.open.store(true, Relaxed);
        self.st_q.fetch_add(1, Relaxed);
    }

    /// `oq_reset`: OP_RESET_COUNTER(SAMPLES_PASSED).
    pub fn reset(&self, posts: &mut Posts, drv: &mut dyn Driver, has_cb: bool) {
        self.st_reset.fetch_add(1, Relaxed);
        if !self.on(drv) {
            return;
        }
        self.close(drv);
        let head = self.head.load(Relaxed);
        let seg0 = self.seg0.load(Relaxed);
        if head > seg0 && has_cb {
            // the queries since the last report: no report reads them (after a hang they are not given back)
            posts.push(Post::GiveBack { q0: seg0, q1: head });
        }
        self.seg0.store(head, Relaxed);
        self.count.store(true, Relaxed);
        self.fresh.store(true, Relaxed);
        self.lost.store(0, Relaxed);
    }

    /// `oq_report`: OP_REPORT_COUNTER(SAMPLES_PASSED). 1 = counted, 0 = the constant 1.
    pub fn report(&self, posts: &mut Posts, ad: u64, drv: &mut dyn Driver, has_cb: bool) -> bool {
        self.st_rep.fetch_add(1, Relaxed);
        // The C asks oq_on(), which decides at the first reset OR report: a game that reports without ever
        // resetting still gets the queries.
        if !self.on(drv) {
            self.st_const.fetch_add(1, Relaxed);
            return false;
        }
        // No command buffer (a GPU hang: its effects run at once on the CPU): the constant 1, not an empty
        // segment's 0; the segment stays open for the next counted report.
        if !has_cb {
            self.st_const.fetch_add(1, Relaxed);
            return false;
        }
        let head = self.head.load(Relaxed);
        // NVN's counter is cumulative from queue start even if a game never resets it: starting the running
        // count on the first report lets End - Start reflect real GPU sample counts. The implicit start
        // counts 1 sample, so a game that reads a report alone never sees 0 for nothing drawn yet.
        if !self.count.load(Relaxed) {
            self.count.store(true, Relaxed);
            self.fresh.store(true, Relaxed);
            self.seg0.store(head, Relaxed);
            self.lost.store(1, Relaxed);
        }
        self.close(drv);
        let seg0 = self.seg0.load(Relaxed);
        let fresh = self.fresh.load(Relaxed);
        let lost = self.lost.load(Relaxed);
        posts.push(Post::Samples { fresh, lost, addr: ad as *mut u64, q0: seg0, q1: head });
        self.seg0.store(head, Relaxed);
        self.fresh.store(false, Relaxed);
        self.lost.store(0, Relaxed);
        true
    }

    /// `oq_lost`: after a draw while counting, one the replay skipped counts 1.
    pub fn lost_draw(&self, skipped0: u64, sk: u64) {
        if !self.count.load(Relaxed) {
            return;
        }
        if sk > skipped0 {
            self.lost.fetch_add(1, Relaxed);
            self.st_skip.fetch_add(1, Relaxed);
        }
    }

    /// `g_oq_count`: a samples-passed reset came, so draws count.
    pub fn counting(&self) -> bool {
        self.count.load(Relaxed)
    }

    /// `g_oq_lost++`: a draw the replay did not record at all counts 1.
    pub fn lost_add(&self) {
        self.lost.fetch_add(1, Relaxed);
    }

    /// `g_oq_lost++; g_oqs_skip++`: a draw the replay passed over counts 1 and is said.
    pub fn lost_skip(&self) {
        self.lost.fetch_add(1, Relaxed);
        self.st_skip.fetch_add(1, Relaxed);
    }

    /// `oq_done`: the completion thread, after the fence of the submission that recorded the report. The
    /// running count is under its own mutex, held over the whole of it.
    pub fn done(&self, p: &Post, ticks: u64, drv: &mut dyn Driver) {
        let mut acc = self.acc.lock().unwrap_or_else(|e| e.into_inner());
        if let Post::Samples { fresh, lost, addr, q0, q1 } = *p {
            let mut sum = lost as u64; // the draws that count 1
            let mut q = q0;
            while q < q1 {
                let s = (q % OQ_N) as u32;
                let mut k = if q1 - q < OQ_N - s as u64 { (q1 - q) as u32 } else { (OQ_N - s as u64) as u32 };
                if k as usize > OQ_RB {
                    k = OQ_RB as u32;
                }
                let mut r = [0u64; 2 * OQ_RB];
                // no wait: VK_NOT_READY leaves the unavailable ones 0
                let e = drv.get_query_pool_results(
                    self.pool(),
                    s,
                    k,
                    16,
                    &mut r,
                    VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
                );
                for i in 0..k as usize {
                    if e < 0 || r[2 * i + 1] == 0 {
                        sum += 1;
                        self.unav.fetch_add(1, Relaxed);
                    } else {
                        sum += r[2 * i];
                    }
                }
                q += k as u64;
            }
            if fresh {
                *acc = 0;
            }
            *acc += sum;
            if addr != std::ptr::null_mut() {
                // addr == 0 is a submission-end flush: accumulate and reclaim without writing guest RAM
                if *acc == 0 {
                    self.zero.fetch_add(1, Relaxed);
                }
                // SAFETY: a report is 16 bytes at the address the record named.
                unsafe { (addr as *mut [u64; 2]).write_unaligned([*acc, ticks]) };
            }
        }
        let (q0, q1) = match *p {
            Post::Samples { q0, q1, .. } => (q0, q1),
            Post::GiveBack { q0, q1 } => (q0, q1),
            _ => (0, 0),
        };
        if q1 > q0 {
            // given back, in order, after the count is written
            let mut q = q0;
            while q < q1 {
                let s = (q % OQ_N) as u32;
                let k = if q1 - q < OQ_N - s as u64 { (q1 - q) as u32 } else { (OQ_N - s as u64) as u32 };
                drv.reset_query_pool(self.pool(), s, k);
                q += k as u64;
            }
            self.ready.store(q1 + OQ_N, Release);
        }
    }

    /// `oq_flush`: closed occlusion queries at submission end, so the ring never saturates when reports
    /// are sparse.
    pub fn flush(&self, posts: &mut Posts, drv: &mut dyn Driver, has_cb: bool) {
        if !self.count.load(Relaxed) || !has_cb {
            return;
        }
        self.close(drv);
        let head = self.head.load(Relaxed);
        let seg0 = self.seg0.load(Relaxed);
        let fresh = self.fresh.load(Relaxed);
        let lost = self.lost.load(Relaxed);
        if head > seg0 || fresh || lost != 0 {
            posts.push(Post::Samples { fresh, lost, addr: std::ptr::null_mut(), q0: seg0, q1: head });
            self.seg0.store(head, Relaxed);
            self.fresh.store(false, Relaxed);
            self.lost.store(0, Relaxed);
        }
    }

    /// `oq_stats`: every 300 frames with the replay statistics. No line while the game resets and reports
    /// none. `base` is what the last line said.
    pub fn stats(&self, frames: f64, base: &mut StatsBase) -> String {
        let un = self.unav.load(Relaxed);
        let ze = self.zero.load(Relaxed);
        let (reset, rep, cw, q, full, skip) = (
            self.st_reset.load(Relaxed),
            self.st_rep.load(Relaxed),
            self.st_const.load(Relaxed),
            self.st_q.load(Relaxed),
            self.st_full.load(Relaxed),
            self.st_skip.load(Relaxed),
        );
        let mut s = String::new();
        if frames > 0.0 && (reset != base.reset || rep != base.rep) {
            let on = self.on.load(Relaxed);
            if on != 1 {
                s = format!(
                    "occlusion queries per frame (not counted: {}): {:.1} samples-passed resets, {:.1} reports, each written 1",
                    if on < 0 { "not decided yet" } else { "DM_VK_OCCLUSION=0 or no query pool" },
                    (reset - base.reset) as f64 / frames,
                    (rep - base.rep) as f64 / frames
                );
            } else {
                s = format!(
                    "occlusion queries per frame (counted, {}): {:.1} samples-passed resets, {:.1} reports ({:.1} written 1: before any reset or without the GPU; {:.1} counted read 0 samples), {:.1} queries begun, {:.1} draws counted 1 without a query ({:.1} with the ring full, {:.1} skipped by the replay), {:.1} results not available after their fence (counted 1); queries in flight up to {} of {}",
                    if self.precise.load(Relaxed) { "precise" } else { "not precise" },
                    (reset - base.reset) as f64 / frames,
                    (rep - base.rep) as f64 / frames,
                    (cw - base.const_writes) as f64 / frames,
                    (ze - base.zero) as f64 / frames,
                    (q - base.q) as f64 / frames,
                    (full - base.full + skip - base.skip) as f64 / frames,
                    (full - base.full) as f64 / frames,
                    (skip - base.skip) as f64 / frames,
                    (un - base.unav) as f64 / frames,
                    self.st_fly.load(Relaxed),
                    OQ_N
                );
            }
        }
        *base = StatsBase { reset, rep, const_writes: cw, q, full, skip, unav: un, zero: ze };
        self.st_fly.store(0, Relaxed);
        s
    }
}

/// What the last [`Ring::stats`] line said, so the next one prints the difference.
#[derive(Default, Clone, Copy)]
pub struct StatsBase {
    pub reset: u64,
    pub rep: u64,
    pub const_writes: u64,
    pub q: u64,
    pub full: u64,
    pub skip: u64,
    pub unav: u64,
    pub zero: u64,
}

#[cfg(test)]
mod tests {
    use super::super::mock::Mock;
    use super::*;

    fn ring() -> (Ring, Mock) {
        let mut m = Mock::new();
        let r = Ring::new();
        assert!(r.on(&mut m));
        (r, m)
    }

    /// A ring that is counting: a samples-passed reset has come, so draws begin queries.
    fn counting() -> (Ring, Mock) {
        let (r, mut m) = ring();
        r.reset(&mut Posts::new(), &mut m, true);
        assert!(r.count.load(Relaxed));
        (r, m)
    }

    /// One query per draw: a pass ends after each, as a clear inside a pass or a report does. Each one is a
    /// begin and an end.
    fn draw_one(r: &Ring, m: &mut Mock) {
        r.draw(m, true);
        r.pass_end(m);
    }

    /// A report's place in guest memory: sixteen bytes, the value first and the completion time second.
    struct Rec([u64; 2]);

    impl Rec {
        fn ptr(&mut self) -> *mut u64 {
            self.0.as_mut_ptr()
        }
        fn value(&self) -> u64 {
            self.0[0]
        }
    }

    #[test]
    fn a_full_ring_leaves_the_next_draw_counting_one() {
        let (r, mut m) = counting();
        for _ in 0..OQ_N {
            draw_one(&r, &mut m);
        }
        assert_eq!(m.queries.len(), 2 * OQ_N as usize);
        assert_eq!(r.head.load(Relaxed), OQ_N);
        // the ring is full: this draw counts 1 and gets no query
        draw_one(&r, &mut m);
        assert_eq!(m.queries.len(), 2 * OQ_N as usize);
        assert_eq!(r.lost.load(Relaxed), 1);
        assert_eq!(r.st_full.load(Relaxed), 1);
        assert_eq!(r.st_fly.load(Relaxed), OQ_N);
    }

    #[test]
    fn the_ring_wraps_and_a_report_reads_across_its_end() {
        let (r, mut m) = counting();
        // fill to four short of the end of the ring, then give those back so the ring has room to run past
        for i in 0..(OQ_N as u64 - 4) {
            draw_one(&r, &mut m);
            m.set(i as u32, 10, true);
        }
        r.done(&Post::GiveBack { q0: 0, q1: OQ_N - 4 }, 99, &mut m);
        assert_eq!(r.ready.load(Relaxed), OQ_N - 4 + OQ_N);
        // a report here closes the segment at the end of the ring
        let mut posts = Posts::new();
        assert!(r.report(&mut posts, 0x1000, &mut m, true));
        assert_eq!(posts.as_slice()[0].q1(), OQ_N - 4);
        // eight more: the next segment runs from OQ_N - 4 round to 4
        for i in (OQ_N as u64 - 4)..(OQ_N as u64 + 4) {
            draw_one(&r, &mut m);
            m.set((i % OQ_N) as u32, 10, true);
        }
        let mut posts = Posts::new();
        assert!(r.report(&mut posts, 0x1000, &mut m, true));
        assert_eq!(
            posts.as_slice()[0],
            Post::Samples { fresh: false, lost: 0, addr: 0x1000 as *mut u64, q0: OQ_N - 4, q1: OQ_N + 4 }
        );
        let mut rec = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: false, lost: 0, addr: rec.ptr(), q0: OQ_N - 4, q1: OQ_N + 4 }, 99, &mut m);
        // 4 * 10 from the tail of the ring and 4 * 10 from its head
        assert_eq!(rec.value(), 80);
        // given back in order: the tail first, then the head
        assert_eq!(m.resets.last(), Some(&(0, 4)));
        assert_eq!(r.ready.load(Relaxed), OQ_N + 4 + OQ_N);
    }

    #[test]
    fn a_report_without_a_reset_starts_the_count_at_one() {
        let (r, mut m) = ring();
        let mut posts = Posts::new();
        assert!(r.report(&mut posts, 0x2000, &mut m, true));
        assert!(matches!(posts.as_slice()[0], Post::Samples { fresh: true, lost: 1, .. }));
        // the implicit start counts 1 sample, so a report alone is never 0 for nothing drawn yet
        let mut rec = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: true, lost: 1, addr: rec.ptr(), q0: 0, q1: 0 }, 99, &mut m);
        assert_eq!(rec.value(), 1);
    }

    #[test]
    fn a_report_after_a_hang_writes_the_constant_and_keeps_its_segment() {
        let (r, mut m) = counting();
        draw_one(&r, &mut m);
        let head = r.head.load(Relaxed);
        // no command buffer: the constant 1, not an empty segment's 0
        assert!(!r.report(&mut Posts::new(), 0x3000, &mut m, false));
        assert_eq!(r.st_const.load(Relaxed), 1);
        assert_eq!(r.head.load(Relaxed), head);
        // the segment stays open for the next counted report
        assert_eq!(r.seg0.load(Relaxed), 0);
        assert!(r.count.load(Relaxed));
    }

    #[test]
    fn a_result_not_available_counts_one() {
        let (r, mut m) = counting();
        draw_one(&r, &mut m);
        m.set(0, 5, false); // there but not available
        let mut rec = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: true, lost: 0, addr: rec.ptr(), q0: 0, q1: 1 }, 99, &mut m);
        assert_eq!(rec.value(), 1);
        assert_eq!(r.unav.load(Relaxed), 1);
        // a query that is not there at all counts 1 too
        let mut rec2 = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: true, lost: 0, addr: rec2.ptr(), q0: 1, q1: 2 }, 99, &mut m);
        assert_eq!(rec2.value(), 1);
    }

    #[test]
    fn a_not_ready_read_counts_its_whole_segment_one() {
        let (r, mut m) = counting();
        for _ in 0..3 {
            draw_one(&r, &mut m);
        }
        m.not_ready = true;
        let mut rec = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: true, lost: 0, addr: rec.ptr(), q0: 0, q1: 3 }, 99, &mut m);
        assert_eq!(rec.value(), 3);
        assert_eq!(r.unav.load(Relaxed), 3);
    }

    #[test]
    fn a_fresh_report_starts_the_count_again() {
        let (r, mut m) = counting();
        draw_one(&r, &mut m);
        m.set(0, 5, true);
        let mut r1 = Rec([0u64; 2]);
        r.done(&Post::Samples { fresh: true, lost: 0, addr: r1.ptr(), q0: 0, q1: 1 }, 99, &mut m);
        assert_eq!(r1.value(), 5);
        draw_one(&r, &mut m);
        m.set(1, 7, true);
        let mut r2 = Rec([0u64; 2]);
        // not fresh: it adds to what is there
        r.done(&Post::Samples { fresh: false, lost: 0, addr: r2.ptr(), q0: 1, q1: 2 }, 99, &mut m);
        assert_eq!(r2.value(), 12);
    }

    #[test]
    fn a_reset_gives_back_what_no_report_reads() {
        let (r, mut m) = counting();
        draw_one(&r, &mut m);
        draw_one(&r, &mut m);
        let mut posts = Posts::new();
        r.reset(&mut posts, &mut m, true);
        assert!(matches!(posts.as_slice()[0], Post::GiveBack { q0: 0, q1: 2 }));
        assert!(r.count.load(Relaxed));
        assert!(r.fresh.load(Relaxed));
        assert_eq!(r.lost.load(Relaxed), 0);
        assert_eq!(r.seg0.load(Relaxed), r.head.load(Relaxed));
        // after a hang there is no command buffer: nothing is given back
        let mut posts2 = Posts::new();
        draw_one(&r, &mut m);
        r.reset(&mut posts2, &mut m, false);
        assert!(posts2.is_empty());
    }

    #[test]
    fn a_draw_that_is_skipped_counts_one() {
        let (r, _m) = counting();
        r.lost_draw(0, 1);
        assert_eq!(r.lost.load(Relaxed), 1);
        assert_eq!(r.st_skip.load(Relaxed), 1);
        // a draw the replay did not skip counts nothing
        r.lost_draw(1, 1);
        assert_eq!(r.lost.load(Relaxed), 1);
        // and while not counting, nothing is counted at all
        r.count.store(false, Relaxed);
        r.lost_draw(0, 5);
        assert_eq!(r.lost.load(Relaxed), 1);
    }

    #[test]
    fn a_flush_at_the_end_of_a_submission_reclaims_its_queries() {
        let (r, mut m) = counting();
        draw_one(&r, &mut m);
        let mut posts = Posts::new();
        r.flush(&mut posts, &mut m, true);
        assert!(matches!(posts.as_slice()[0], Post::Samples { fresh: _, lost: _, addr: a, q0: 0, q1: 1 } if a.is_null()));
        assert_eq!(r.seg0.load(Relaxed), r.head.load(Relaxed));
        assert!(!r.fresh.load(Relaxed));
        assert_eq!(r.lost.load(Relaxed), 0);
        // nothing to reclaim: no post
        let mut posts2 = Posts::new();
        r.flush(&mut posts2, &mut m, true);
        assert!(posts2.is_empty());
    }

    #[test]
    fn off_when_the_switch_is_zero_or_there_is_no_device() {
        let mut m = Mock::new();
        m.facts.occlusion = false;
        let r = Ring::new();
        assert!(!r.on(&mut m));
        assert!(!r.on(&mut m)); // decided once
        m.facts.occlusion = true;
        m.facts.has_device = false;
        let r2 = Ring::new();
        assert!(!r2.on(&mut m));
        m.facts.has_device = true;
        m.facts.host_query_reset = false;
        let r3 = Ring::new();
        assert!(!r3.on(&mut m));
        m.facts.host_query_reset = true;
        m.facts.pool = VkQueryPool::NULL;
        m.facts.pool_result = -8;
        let r4 = Ring::new();
        assert!(!r4.on(&mut m));
    }

    #[test]
    fn a_report_alone_decides_the_queries_on() {
        // a game that reports without ever resetting still gets the queries, not the constant 1 for ever
        let (r, mut m) = ring();
        assert!(!r.count.load(Relaxed));
        let mut posts = Posts::new();
        assert!(r.report(&mut posts, 0x4000, &mut m, true));
        assert!(r.is_on());
        assert!(r.count.load(Relaxed));
    }
}