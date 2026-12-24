//! The GPU clock floor's arithmetic: the ring of frame spans, the rule that moves the floor, the level
//! the kernel takes, and which contexts the queue's descriptors own. Pure, so its tests run on the Mac.

use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// The ring of spans: a frame's slot is reused 64 frames later.
const FSPAN: usize = 64;

/// The context ids asked of each descriptor.
pub const KG_IDS: u32 = 1024;

/// At most this many (descriptor, context) pairs are the queue's.
const KG_CTX: usize = 8;

/// Each frame's span — from the start of the replay's recording of its first submission to the GPU end
/// of its last — and which frame it is. The completion thread adds while the replay's thread reads, so
/// every access is an atomic in the C's order.
pub struct Spans {
    span: [AtomicU64; FSPAN],
    frame: [AtomicU64; FSPAN],
}

impl Spans {
    pub const fn new() -> Spans {
        Spans { span: [const { AtomicU64::new(0) }; FSPAN], frame: [const { AtomicU64::new(0) }; FSPAN] }
    }

    /// A submission of `frame` ended `ns` after the frame began. A slot holding another frame starts
    /// over, and a frame's own last (longest) span is the one kept.
    pub fn add(&self, frame: u64, ns: u64) {
        let k = (frame % FSPAN as u64) as usize;
        if self.frame[k].load(SeqCst) != frame {
            self.span[k].store(0, SeqCst);
            self.frame[k].store(frame, SeqCst);
        }
        if ns > self.span[k].load(SeqCst) {
            self.span[k].store(ns, SeqCst);
        }
    }

    /// The span of `frame`, 0 when it is not in the ring.
    pub fn of(&self, frame: u64) -> u64 {
        let k = (frame % FSPAN as u64) as usize;
        if self.frame[k].load(SeqCst) == frame { self.span[k].load(SeqCst) } else { 0 }
    }
}

/// One descriptor of this process on `/dev/kgsl-3d*`, and the context ids it owns, ascending.
#[derive(Clone)]
pub struct Owned {
    pub fd: c_int,
    pub ids: Vec<u32>,
}

impl Owned {
    fn owns(&self, id: u32) -> bool {
        self.ids.binary_search(&id).is_ok()
    }
}

/// The (descriptor, context id) pairs the driver made for the device's queue after `vka_kgsl_before`
/// ran: new since then, by descriptor then id, at most [`KG_CTX`]. A descriptor listed twice before is
/// compared with its last listing.
pub fn new_contexts(was: &[Owned], now: &[Owned]) -> Vec<(c_int, u32)> {
    let mut out = Vec::new();
    for n in now {
        let before = was.iter().rposition(|o| o.fd == n.fd);
        for &id in &n.ids {
            if out.len() == KG_CTX {
                return out;
            }
            if !before.is_some_and(|j| was[j].owns(id)) {
                out.push((n.fd, id));
            }
        }
    }
    out
}

/// The (kind, level) the kernel's set-property takes for a floor of `s` %: kind 0 clears the constraint,
/// kind 1 is KGSL_CONSTRAINT_PWRLEVEL, whose level 1 is the highest clock and 2-100 a floor at that % of
/// it. A kernel with host DCVS takes only 1.
pub fn level(s: i32, host: bool) -> (u32, u32) {
    if s <= 0 {
        return (0, 0);
    }
    if s >= 100 || host {
        return (1, 1);
    }
    (1, if s < 2 { 2 } else { s as u32 })
}

/// The floor's state: where it is, when it last moved, and the statistics of where it has been.
pub struct Auto {
    /// The floor last chosen, -1 before the first call.
    cur: i32,
    last_f: u64,
    /// The frame of the last change, for the 60 frames a drop must wait after.
    changed_f: u64,
    /// After a drop that had to be taken back: no drop before this frame.
    hold_until: u64,
    /// How long that is, doubling up to 4,800 frames while the drop keeps failing.
    backoff: u64,
    /// The frame of the last drop, 0: none.
    lowered_f: u64,
    /// Frames at each step, since the last [`Auto::stats`].
    frames: [u64; 5],
    p90_sum: f64,
    p90_n: u64,
}

impl Auto {
    pub const fn new() -> Auto {
        Auto { cur: -1, last_f: 0, changed_f: 0, hold_until: 0, backoff: 300, lowered_f: 0, frames: [0; 5], p90_sum: 0.0, p90_n: 0 }
    }

    /// One frame: the floor for `frame`, given the spans seen so far and the period it aims at.
    /// `host_bin`: the kernel takes only "highest", so a step is the whole range.
    pub fn step(&mut self, spans: &Spans, top: i32, frame: u64, period_ns: i64, host_bin: bool) -> i32 {
        if self.cur < 0 || self.cur > top {
            self.cur = top;
        }
        if frame == self.last_f {
            return self.cur;
        }
        self.last_f = frame;
        // The last 30 frames that have a span, the newest first and none older than 34 frames back.
        let mut v = [0u64; 30];
        let mut n = 0;
        let mut g = frame.saturating_sub(3);
        while g > 0 && g.wrapping_add(34) > frame && n < 30 {
            let sp = spans.of(g);
            if sp != 0 {
                v[n] = sp;
                n += 1;
            }
            g -= 1;
        }
        if n < 20 {
            return self.cur;
        }
        v[..n].sort_unstable();
        let p90 = v[n * 9 / 10] as f64 / 1e6;
        let per = period_ns as f64 / 1e6;
        let was = self.cur;
        self.p90_sum += p90;
        self.p90_n += 1;
        // On "highest only" kernels a step is the whole range, and the raise waits until the frames run
        // over the period: at the governor's own clock a frame's span sits just under it, so raising
        // within 2 ms of the period sent the floor straight back to the highest clock for good.
        let hi = if host_bin { 1.0 } else { 2.0 };
        let lo = 5.0;
        let step = if host_bin { top } else { 25 };
        if if host_bin { p90 > per + 0.5 } else { p90 > per - 0.5 } {
            self.cur = top;
        } else if host_bin {
            // Only from above 0: at 0 the calm frames rewrote lowered_f every frame, so a drop never
            // counted as held and each boost held the highest clock up to 4,800 frames.
            if self.cur > 0 && p90 < per - lo && frame.wrapping_sub(self.changed_f) >= 60 && frame >= self.hold_until {
                self.cur = 0;
                self.lowered_f = frame;
            }
        } else if p90 > per - hi {
            self.cur = i32::min(self.cur + step, top);
        } else if self.cur > 0 && p90 < per - lo && frame.wrapping_sub(self.changed_f) >= 60 && frame >= self.hold_until {
            self.cur = i32::max(self.cur - step, 0);
            self.lowered_f = frame;
        }
        // A step down that has to be taken back within 300 frames is not tried again for a while.
        if self.cur > was && self.lowered_f != 0 && frame.wrapping_sub(self.lowered_f) < 300 {
            self.hold_until = frame.wrapping_add(self.backoff);
            self.backoff = u64::min(self.backoff * 2, 4800);
            self.lowered_f = 0;
        }
        if self.lowered_f != 0 && frame.wrapping_sub(self.lowered_f) > 600 {
            self.backoff = 300;
            self.lowered_f = 0;
        }
        if self.cur != was {
            self.changed_f = frame;
        }
        self.frames[(self.cur / 25).min(4) as usize] += 1;
        self.cur
    }

    /// The replay statistics: frames at each floor step since the last call, and the mean p90. None
    /// when no frame was counted, which leaves the counts alone.
    pub fn stats(&mut self) -> Option<String> {
        let t: u64 = self.frames.iter().sum();
        if t == 0 {
            return None;
        }
        let pct = |i: usize| 100.0 * self.frames[i] as f64 / t as f64;
        let p90 = if self.p90_n != 0 { self.p90_sum / self.p90_n as f64 } else { 0.0 };
        let s = format!(
            "GPU clock floor (auto): frames at 0/25/50/75/100 %: {:.0}/{:.0}/{:.0}/{:.0}/{:.0} %; recording start to GPU end p90 {:.1} ms on average",
            pct(0),
            pct(1),
            pct(2),
            pct(3),
            pct(4),
            p90
        );
        self.p90_sum = 0.0;
        self.p90_n = 0;
        self.frames = [0; 5];
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `k` spans of `ns`, for the `k` frames before `f`.
    fn spans_k(f: u64, k: usize, ns: u64) -> Spans {
        let s = Spans::new();
        for g in f.saturating_sub(k as u64)..f {
            s.add(g, ns);
        }
        s
    }

    fn spans_of(f: u64, ns: u64) -> Spans {
        spans_k(f, 30, ns)
    }

    const TOP: i32 = 100;
    const PER: i64 = 16_666_667; // 16.666667 ms

    #[test]
    fn a_slot_holds_one_frame_and_keeps_the_longest_span() {
        let s = Spans::new();
        assert_eq!(s.of(7), 0);
        s.add(7, 10);
        assert_eq!(s.of(7), 10);
        s.add(7, 5); // shorter: kept out
        assert_eq!(s.of(7), 10);
        s.add(7, 20);
        assert_eq!(s.of(7), 20);
        s.add(7 + FSPAN as u64, 30); // the same slot, another frame: it starts over
        assert_eq!(s.of(7), 0);
        assert_eq!(s.of(7 + FSPAN as u64), 30);
    }

    #[test]
    fn new_ids_are_the_ones_the_device_made() {
        let was = vec![Owned { fd: 30, ids: vec![1, 4] }, Owned { fd: 31, ids: vec![2] }];
        let now = vec![
            Owned { fd: 30, ids: vec![1, 4, 9] },
            Owned { fd: 31, ids: vec![2, 3] },
            Owned { fd: 40, ids: vec![1] },
        ];
        assert_eq!(new_contexts(&was, &now), [(30, 9), (31, 3), (40, 1)]);
    }

    #[test]
    fn a_descriptor_listed_twice_before_is_compared_with_its_last_listing() {
        let was = vec![Owned { fd: 30, ids: vec![5, 6] }, Owned { fd: 30, ids: vec![6] }];
        let now = vec![Owned { fd: 30, ids: vec![5, 6, 7] }];
        assert_eq!(new_contexts(&was, &now), [(30, 5), (30, 7)]);
    }

    #[test]
    fn at_most_eight_and_in_order() {
        let now: Vec<Owned> = (0..3).map(|fd| Owned { fd, ids: (1..=4).collect() }).collect();
        assert_eq!(new_contexts(&[], &now).len(), KG_CTX);
        assert_eq!(new_contexts(&[], &now).first(), Some(&(0, 1)));
    }

    #[test]
    fn the_level_the_kernel_takes() {
        assert_eq!(level(0, false), (0, 0));
        assert_eq!(level(-1, true), (0, 0));
        assert_eq!(level(50, false), (1, 50));
        assert_eq!(level(1, false), (1, 2)); // the kernel's floor starts at 2 %
        assert_eq!(level(100, false), (1, 1));
        assert_eq!(level(75, true), (1, 1)); // host DCVS: highest only
    }

    #[test]
    fn the_first_call_and_a_repeated_frame() {
        let mut a = Auto::new();
        let s = spans_of(100, 20_000_000);
        assert_eq!(a.step(&s, TOP, 100, PER, false), TOP);
        assert_eq!(a.step(&s, TOP, 100, PER, false), TOP); // the same frame: nothing is measured again
    }

    #[test]
    fn twenty_frames_are_needed_before_it_moves() {
        let mut a = Auto::new();
        a.step(&Spans::new(), TOP, 100, PER, false);
        assert_eq!(a.step(&spans_k(100, 19, 1_000_000), TOP, 100, PER, false), TOP); // 19 spans: no
        let mut a = Auto::new();
        a.step(&spans_k(100, 20, 1_000_000), TOP, 100, PER, false);
        assert_eq!(a.cur, TOP); // 20: measured, and 1 ms is under per - 2 but not 60 frames on
    }

    #[test]
    fn a_frame_over_the_period_goes_straight_to_the_top() {
        let mut a = Auto::new();
        assert_eq!(a.step(&spans_of(40, 17_000_000), TOP, 40, PER, false), TOP);
    }

    #[test]
    fn a_calm_frame_lowers_by_one_step_once_it_has_been_sixty_frames() {
        let mut a = Auto::new();
        a.step(&spans_of(40, 10_000_000), TOP, 40, PER, false); // 10 ms, but only 40 frames in
        assert_eq!(a.cur, TOP);
        assert_eq!(a.step(&spans_of(100, 10_000_000), TOP, 100, PER, false), 75);
        assert_eq!(a.step(&spans_of(170, 10_000_000), TOP, 170, PER, false), 50);
    }

    #[test]
    fn a_drop_that_is_taken_back_holds_the_next_one_for_longer() {
        let mut a = Auto::new();
        a.step(&spans_of(40, 10_000_000), TOP, 40, PER, false);
        assert_eq!(a.step(&spans_of(100, 10_000_000), TOP, 100, PER, false), 75); // dropped at 100
        assert_eq!(a.step(&spans_of(101, 20_000_000), TOP, 101, PER, false), TOP); // taken back at once
        // held until 101 + 300, and the hold doubles to 600 for next time
        assert_eq!(a.step(&spans_of(110, 10_000_000), TOP, 110, PER, false), TOP);
        assert_eq!(a.step(&spans_of(402, 10_000_000), TOP, 402, PER, false), 75);
        assert_eq!(a.step(&spans_of(403, 20_000_000), TOP, 403, PER, false), TOP); // held until 403 + 600
        assert_eq!(a.step(&spans_of(500, 10_000_000), TOP, 500, PER, false), TOP);
        assert_eq!(a.step(&spans_of(1004, 10_000_000), TOP, 1004, PER, false), 75);
    }

    #[test]
    fn a_drop_that_holds_for_600_frames_resets_the_backoff() {
        let mut a = Auto::new();
        a.step(&spans_of(40, 10_000_000), TOP, 40, PER, false);
        assert_eq!(a.step(&spans_of(100, 10_000_000), TOP, 100, PER, false), 75); // lowered at 100
        assert_eq!(a.step(&spans_of(701, 10_000_000), TOP, 701, PER, false), 50); // lowered at 701
        // 1302 - 701 = 601 > 600: the drop held, so the backoff goes back to 300 and the drop is cleared
        assert_eq!(a.step(&spans_of(1302, 20_000_000), TOP, 1302, PER, false), TOP);
        assert_eq!(a.step(&spans_of(1370, 10_000_000), TOP, 1370, PER, false), 75);
        assert_eq!(a.step(&spans_of(1371, 20_000_000), TOP, 1371, PER, false), TOP); // held until 1371 + 300
        assert_eq!(a.step(&spans_of(1600, 10_000_000), TOP, 1600, PER, false), TOP);
        assert_eq!(a.step(&spans_of(1672, 10_000_000), TOP, 1672, PER, false), 75);
    }

    #[test]
    fn on_a_highest_only_kernel_the_step_is_the_whole_range() {
        let mut a = Auto::new();
        a.step(&spans_of(40, 10_000_000), TOP, 40, PER, true);
        assert_eq!(a.cur, TOP);
        // over the period: still the top
        assert_eq!(a.step(&spans_of(100, 18_000_000), TOP, 100, PER, true), TOP);
        // 5 ms under it and 60 frames on: straight to 0
        assert_eq!(a.step(&spans_of(101, 10_000_000), TOP, 101, PER, true), 0);
        // at 0 a calm frame does not rewrite the drop
        assert_eq!(a.step(&spans_of(102, 10_000_000), TOP, 102, PER, true), 0);
        assert_eq!(a.step(&spans_of(200, 18_000_000), TOP, 200, PER, true), TOP);
    }

    #[test]
    fn the_statistics_text_and_what_it_clears() {
        let mut a = Auto::new();
        assert_eq!(a.stats(), None);
        a.step(&spans_of(40, 17_000_000), TOP, 40, PER, false);
        let s = a.stats().unwrap();
        assert_eq!(
            s,
            "GPU clock floor (auto): frames at 0/25/50/75/100 %: 0/0/0/0/100 %; recording start to GPU end p90 17.0 ms on average"
        );
        assert_eq!(a.stats(), None); // cleared: nothing left to report
    }
}
