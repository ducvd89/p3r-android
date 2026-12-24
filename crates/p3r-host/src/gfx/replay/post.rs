//! What a submission posts for the completion thread (`vka_exec.c`'s `pop` and `post_run`).
//!
//! A submission does not wait for the GPU. It records what the GPU owes it — a counter report to write into
//! guest memory, an event to add or set, the samples its occlusion queries counted, the queries themselves
//! to give back, the frame's span — and hands the list to the queue with the submission's fence. The
//! completion thread runs the list once the fence reads as done, in the order it was recorded.
//!
//! A report is written as one 16-byte store with the value first and the completion time second, so a game
//! that reads the two together never sees half of one report. An event is a volatile 32-bit write.

use super::segments::{Segments, SEGQ};
use super::times::FrameStarts;
use super::{timestamp_from_ns, Driver};
use crate::gfx::nvn::obj::{counter, signal_mode};

/// One posted effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Post {
    /// `OP_SIGNAL_EVENT`'s value: added or set at `addr`.
    Event { addr: *mut u32, mode: u32, value: u32 },
    /// `OP_REPORT_COUNTER`: the counter type at `addr`, and the segment stamp to read it at when the
    /// submission's slot has not been used again.
    Report { addr: *mut u64, kind: u64, stamp: Option<(u32, u32)> },
    /// The frame's span to here, for the adaptive GPU clock floor.
    Span { frame: u64 },
    /// A counted samples-passed report: the queries from `q0` to `q1`, the draws that count 1, and whether
    /// this is the first report since a reset (its count starts from 0). `addr` 0: accumulate and reclaim
    /// without writing guest memory.
    Samples { fresh: bool, lost: u32, addr: *mut u64, q0: u64, q1: u64 },
    /// Queries given back unread, after a reset or a hang: nothing reads them.
    GiveBack { q0: u64, q1: u64 },
}

/// The list a submission posts, grown as it goes (`post`).
#[derive(Default)]
pub struct Posts {
    v: Vec<Post>,
}

impl Posts {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> Posts {
        Posts { v: Vec::new() }
    }

    pub fn push(&mut self, p: Post) {
        self.v.push(p);
    }

    pub fn len(&self) -> usize {
        self.v.len()
    }

    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
    }

    /// The list, for [`run`].
    pub fn as_slice(&self) -> &[Post] {
        &self.v
    }

    /// A submission's start: the list is empty again (`vka_rp_sub_begin`).
    pub fn clear(&mut self) {
        self.v.clear();
    }
}

/// `post_run`: the completion thread, in submission order, before the fence reads as done.
///
/// The time is read once, at the start, and every report of the list carries it. The segment stamps are read
/// before anything is written: reading one does not reset it, but the slot's queries may be reset by the
/// next use of that slot, which happens while this list runs.
pub fn run(
    posts: &[Post],
    drv: &mut dyn Driver,
    oq: &super::occlusion::Ring,
    seg: &Segments,
    fs: &FrameStarts,
    mut floor_span: impl FnMut(u64, u64),
) {
    let mut g = drv.guest_ns();
    if g == 0 {
        g = drv.now_ns();
    }
    let ticks = timestamp_from_ns(g);

    // The segment stamps, before anything is written: each report's GPU time, and the latest of them. A
    // report whose stamp cannot be kept reads as if it had none.
    let mut stamped: Vec<Option<u64>> = vec![None; posts.len()];
    let mut tmax = 0u64;
    if seg.pool() {
        let mut n = 0usize;
        for (i, p) in posts.iter().enumerate() {
            if let Post::Report { stamp: Some((qi, use_)), .. } = *p {
                if let Some(t) = seg.get(qi, use_, drv).filter(|t| *t != 0) {
                    if n < SEGQ {
                        if t > tmax {
                            tmax = t;
                        }
                        stamped[i] = Some(t);
                        n += 1;
                    }
                }
            }
        }
    }

    for (i, p) in posts.iter().enumerate() {
        match *p {
            Post::Samples { .. } | Post::GiveBack { .. } => oq.done(p, ticks, drv),
            Post::Span { frame } => {
                if fs.start(frame) == frame {
                    let t0 = fs.ns(frame);
                    let t1 = drv.now_ns();
                    if t1 > t0 {
                        floor_span(frame, t1 - t0);
                    }
                }
            }
            Post::Report { addr, kind, stamp } => {
                if let Some(t) = stamped[i].filter(|t| *t != 0).filter(|_| stamp.is_some()) {
                    let back = ((tmax - t) as f64 * seg.ns_per_tick()) as u64;
                    let tk = timestamp_from_ns(if g > back { g - back } else { 0 });
                    write_report(addr, 0, tk);
                    continue;
                }
                // A timestamp report's counter reads 0 under a render condition (as on the GPU); samples
                // passed not counted reads 1, so occlusion culling keeps everything visible.
                let v = if kind == counter::TIMESTAMP || kind == counter::TIMESTAMP_TOP {
                    0
                } else if kind == counter::SAMPLES_PASSED {
                    1
                } else {
                    0
                };
                write_report(addr, v, ticks);
            }
            Post::Event { addr, mode, value } => {
                // An event is a volatile 32-bit write at the guest's address, added or set: never a &mut to
                // the game's memory.
                // SAFETY: the address is the game's own event word.
                unsafe {
                    let v = addr as *mut u32;
                    if mode == signal_mode::ADD {
                        v.write_volatile(v.read_volatile().wrapping_add(value));
                    } else {
                        v.write_volatile(value);
                    }
                }
            }
        }
    }
}

/// A report is one 16-byte store with the value first and the completion time second, so a game that reads
/// the two together never sees half of one report.
fn write_report(addr: *mut u64, v: u64, ticks: u64) {
    // SAFETY: a report is 16 bytes at the address the record named.
    unsafe { (addr as *mut [u64; 2]).write_unaligned([v, ticks]) };
}

impl Post {
    /// The segment's last query, for a test that reads one field.
    pub fn q1(&self) -> u64 {
        match *self {
            Post::Samples { q1, .. } => q1,
            Post::GiveBack { q1, .. } => q1,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Mock;
    use super::super::segments::Segments;
    use super::super::times::{FrameStarts, TsFacts, Times};
    use super::super::{occlusion, timestamp_from_ns};
    use super::*;
    use crate::gfx::nvn::obj::{counter, signal_mode};
    use crate::gfx::vk::VkQueryPool;

    /// A report's place in guest memory: sixteen bytes, the value first and the completion time second.
    struct Rec([u64; 2]);
    impl Rec {
        fn ptr(&mut self) -> *mut u64 {
            self.0.as_mut_ptr()
        }
    }

    fn setup() -> (Mock, occlusion::Ring, Segments, FrameStarts, Times) {
        let mut m = Mock::new();
        let oq = occlusion::Ring::new();
        assert!(oq.on(&mut m));
        let seg = Segments::new();
        seg.set_pool(VkQueryPool(3), 1.0);
        let fs = FrameStarts::new();
        let t = Times::new();
        assert!(t.init(|| TsFacts { has_timestamps: true, period_ns: 1.0, pool: VkQueryPool(9) }));
        (m, oq, seg, fs, t)
    }

    #[test]
    fn a_report_is_written_with_its_value_first_and_the_completion_time_second() {
        let (mut m, mut oq, mut seg, fs, t) = setup();
        let mut rec = Rec([0u64; 2]);
        let posts = [Post::Report { addr: rec.ptr(), kind: counter::SAMPLES_PASSED, stamp: None }];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(rec.0[0], 1); // samples passed not counted reads 1
        assert_eq!(rec.0[1], timestamp_from_ns(2_000));
        let _ = t;
    }

    #[test]
    fn a_timestamp_report_reads_zero_and_another_counter_reads_zero_too() {
        let (mut m, mut oq, mut seg, fs, _t) = setup();
        let mut a = Rec([0u64; 2]);
        let mut b = Rec([0u64; 2]);
        let posts = [
            Post::Report { addr: a.ptr(), kind: counter::TIMESTAMP, stamp: None },
            Post::Report { addr: b.ptr(), kind: counter::TIMESTAMP_TOP, stamp: None },
        ];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(a.0, [0, timestamp_from_ns(2_000)]);
        assert_eq!(b.0, [0, timestamp_from_ns(2_000)]);
    }

    #[test]
    fn an_event_is_added_or_set() {
        let (mut m, mut oq, mut seg, fs, _t) = setup();
        let mut ev = 7u32;
        let posts = [
            Post::Event { addr: &mut ev as *mut u32, mode: signal_mode::ADD, value: 3 },
            Post::Event { addr: &mut ev as *mut u32, mode: signal_mode::WRITE, value: 5 },
        ];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(ev, 5);
        // adding wraps, as the C's unsigned arithmetic does
        let mut ev2 = u32::MAX;
        let posts = [Post::Event { addr: &mut ev2 as *mut u32, mode: signal_mode::ADD, value: 2 }];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(ev2, 1);
    }

    #[test]
    fn a_segment_stamp_makes_a_report_read_its_own_place_in_the_submission() {
        let (mut m, mut oq, mut seg, fs, _t) = setup();
        seg.begin_slot(0);
        let use_ = 1u32;
        seg.take_query();
        m.set(0, 100, true);
        seg.save(0, &mut m);
        // the latest stamp is 100, so this report's back is 0 and it reads the completion time less nothing
        let mut rec = Rec([0u64; 2]);
        let posts = [Post::Report { addr: rec.ptr(), kind: counter::TIMESTAMP, stamp: Some((0, use_)) }];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(rec.0[0], 0);
        assert_eq!(rec.0[1], timestamp_from_ns(2_000));
    }

    #[test]
    fn a_span_marks_the_frame_when_its_start_is_known() {
        let (mut m, mut oq, mut seg, fs, _t) = setup();
        fs.take(7, 500);
        let mut seen = Vec::new();
        let posts = [Post::Span { frame: 7 }];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |f, ns| seen.push((f, ns)));
        // the start is at 500 and now is 1000, so the span is 500
        assert_eq!(seen, vec![(7, 500)]);
        // a frame whose start is not known says nothing
        seen.clear();
        let posts = [Post::Span { frame: 8 }];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |f, ns| seen.push((f, ns)));
        assert!(seen.is_empty());
    }

    #[test]
    fn the_time_is_read_once_for_the_whole_list() {
        let (mut m, mut oq, mut seg, fs, _t) = setup();
        let mut a = Rec([0u64; 2]);
        let mut b = Rec([0u64; 2]);
        let posts = [
            Post::Report { addr: a.ptr(), kind: counter::SAMPLES_PASSED, stamp: None },
            Post::Report { addr: b.ptr(), kind: counter::SAMPLES_PASSED, stamp: None },
        ];
        super::run(&posts, &mut m, &mut oq, &mut seg, &fs, |_, _| {});
        assert_eq!(a.0[1], b.0[1]);
    }
}
