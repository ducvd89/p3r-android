//! The panel's refresh grid as the display reports it (`vka_panel.h`): the measured period of the
//! panel from the actual present times, and the chain of desired present times on that grid.
//!
//! Two uses: the host's pacing clocks tick in whole refreshes of the panel instead of a free-running
//! 60.000 Hz, and each game frame gets a desired present time a whole number of refreshes after the
//! one before. Everything is u64 and wraps as the C's does.

/// A refresh period outside 5-25 ms (200-40 Hz) is not believed.
pub const MIN_NS: u64 = 5_000_000;
pub const MAX_NS: u64 = 25_000_000;
/// Refreshes of unbroken readings before the first estimate is given out.
pub const FIRST: u32 = 32;
/// Refreshes a block spans: the estimate is the block's whole span over its refreshes.
pub const BLOCK: u32 = 256;
/// Readings in a row off the grid: the panel changed, the estimate is dropped.
pub const BAD: u32 = 8;
/// More refreshes than this between two readings is a pause, not an interval to measure.
pub const GAP: u64 = 8;

/// The driver's refresh period, the estimate, the grid's phase and the block being measured.
#[derive(Clone, Copy, Default)]
pub struct Panel {
    /// The driver's refresh period (`vkGetRefreshCycleDurationGOOGLE`): tells how many refreshes an
    /// interval is until there is an estimate.
    pub seed: u64,
    /// The estimate in ns; 0 = none, the callers fall back.
    pub period: u64,
    /// The newest present time on the grid.
    pub last: u64,
    /// The block's first present time.
    pub t0: u64,
    /// Refreshes since `t0`.
    pub n: u32,
    /// Whole blocks measured since the last reset.
    pub blocks: u32,
    /// Readings in a row off the grid.
    pub bad: u32,
}

fn abs_diff(a: u64, b: u64) -> u64 {
    if a > b {
        a - b
    } else {
        b - a
    }
}

impl Panel {
    /// The grid starts again at `t`, with no estimate.
    pub fn reset(&mut self, t: u64) {
        self.period = 0;
        self.last = t;
        self.t0 = t;
        self.n = 0;
        self.blocks = 0;
        self.bad = 0;
    }

    /// The driver's refresh period. One of the same panel mode as the last keeps the estimate; another
    /// starts over. Out of range with a seed: the seed goes and the grid starts over.
    pub fn seed(&mut self, refresh_ns: u64) {
        if refresh_ns < MIN_NS || refresh_ns > MAX_NS {
            if self.seed != 0 {
                self.seed = 0;
                self.reset(0);
            }
            return;
        }
        // Same mode and no estimate yet: take the newer reading as the seed. With an estimate the
        // estimate is kept.
        if same_mode(self.seed, refresh_ns) {
            if self.period == 0 {
                self.seed = refresh_ns;
            }
            return;
        }
        self.seed = refresh_ns;
        self.reset(0);
    }

    /// One actual present time, in the order the display reports them. Intervals between presents are
    /// whole numbers of refreshes, so each is divided by the count the current period gives it and the
    /// estimate is a block's span over its refreshes. `true` when the estimate was dropped at this
    /// reading: the caller reads the driver's refresh period again.
    pub fn sample(&mut self, t: u64) -> bool {
        if t == 0 || self.seed == 0 {
            return false;
        }
        if self.last == 0 {
            self.last = t;
            self.t0 = t;
            self.n = 0;
            return false;
        }
        if t <= self.last {
            return false; // the same refresh again, or a report out of order
        }
        let r = if self.period != 0 { self.period } else { self.seed };
        let d = t - self.last;
        let k = (d + r / 2) / r;
        if k > GAP {
            // a pause (a load, the app in the background): the period stays, the block starts again
            self.last = t;
            self.t0 = t;
            self.n = 0;
            self.bad = 0;
            return false;
        }
        if k < 1 || abs_diff(d, k * r) > r / 16 {
            // off the grid: one such reading is left out; several in a row are a new grid
            self.bad = self.bad.wrapping_add(1);
            if self.bad < BAD {
                return false;
            }
            self.reset(t);
            return true;
        }
        self.bad = 0;
        self.last = t;
        self.n = self.n.wrapping_add(k as u32);
        if self.n < FIRST {
            return false;
        }
        let est = (t - self.t0) / self.n as u64;
        if est < MIN_NS || est > MAX_NS {
            self.reset(t);
            return false;
        }
        if self.blocks == 0 {
            self.period = est; // the first block: the running figure, better with every reading
        }
        if self.n < BLOCK {
            return false;
        }
        if self.blocks != 0 && abs_diff(est, self.period) * 200 > self.period {
            self.reset(t); // a block 0.5 % off the estimate: the period jumped
            return true;
        }
        if self.blocks != 0 {
            self.period = (self.period + est + 1) / 2;
        }
        self.blocks = self.blocks.wrapping_add(1);
        self.t0 = t;
        self.n = 0;
        false
    }
}

/// Two readings of the driver's refresh period that belong to the same panel mode: within 3 % of the
/// earlier one. The nearest distinct modes are 4 % or more apart.
pub fn same_mode(was_ns: u64, now_ns: u64) -> bool {
    was_ns != 0 && abs_diff(was_ns, now_ns) * 100 < was_ns * 3
}

/// A pacing period as whole refreshes of the panel: the nearest whole number of them when that is
/// within 2 % of the period asked for, else the period as it is. `panel_ns` 0 = not known.
pub fn fit(period_ns: u64, panel_ns: u64) -> u64 {
    if panel_ns == 0 || period_ns == 0 {
        return period_ns;
    }
    let n = (period_ns + panel_ns / 2) / panel_ns;
    if n >= 1 && abs_diff(n * panel_ns, period_ns) * 100 <= period_ns * 2 {
        n * panel_ns
    } else {
        period_ns
    }
}

/// The period the host's pacing clocks tick on: whole refreshes of the panel when the switch is on and
/// the panel is measured, else the period as given. In local play always the period as given: two
/// panels measured at different rates would put the two games at different speeds.
pub fn tick(period_ns: u64, panel_ns: u64, on: bool, local_play: bool) -> u64 {
    if panel_ns != 0 && on && !local_play {
        fit(period_ns, panel_ns)
    } else {
        period_ns
    }
}

/// The grid point nearest to `t`, and the first one at or after `t` (the grid: anchor + i * r, on both
/// sides of the anchor).
pub fn near(anchor: u64, r: u64, t: u64) -> u64 {
    if t >= anchor {
        anchor.wrapping_add((t - anchor).wrapping_add(r / 2) / r * r)
    } else {
        let back = (anchor - t + r / 2) / r * r;
        if anchor > back {
            anchor - back
        } else {
            anchor
        }
    }
}

pub fn up(anchor: u64, r: u64, t: u64) -> u64 {
    if t >= anchor {
        anchor.wrapping_add((t - anchor).wrapping_add(r - 1) / r * r)
    } else {
        anchor - (anchor - t) / r * r
    }
}

/// The refreshes a frame period holds an image for: the whole number within 0.15 refresh of it, 0 when
/// it is none (45 fps on a 60 Hz panel, a period under one refresh).
pub fn hold(period_ns: u64, r: u64) -> u32 {
    if r == 0 || period_ns == 0 {
        return 0;
    }
    let n = (period_ns + r / 2) / r;
    if n >= 1 && n <= 64 && abs_diff(n * r, period_ns) * 100 <= r * 15 {
        n as u32
    } else {
        0
    }
}

/// The chain of desired present times: each game frame's target is the grid point one hold after the
/// last target.
#[derive(Clone, Copy, Default)]
pub struct Grid {
    /// The last target handed out; 0 when the chain has ended.
    pub last: u64,
}

impl Grid {
    /// The next target. A frame that comes too late for it (its target less than half a refresh away,
    /// so the time handed to the system would be in the past) takes the first grid point it can have,
    /// and the chain goes on from there: the lateness is paid once, not carried. `late` says the frame
    /// was one. Returns the target, 0 when the period is not a whole number of refreshes.
    ///
    /// `deadline_ns` is the lead the compositor asks for; 0 keeps the old fallback of half a refresh.
    pub fn next_deadline(&mut self, anchor: u64, r: u64, period_ns: u64, now: u64, deadline_ns: u64) -> (u64, bool) {
        let h = hold(period_ns, r);
        if h == 0 || anchor == 0 {
            self.last = 0;
            return (0, false);
        }
        let mut late = false;
        let lead = if deadline_ns > r / 2 { deadline_ns } else { r / 2 };
        let first = now.wrapping_add(lead);
        let mut t = if self.last != 0 { near(anchor, r, self.last.wrapping_add(h as u64 * r)) } else { 0 };
        // a target more than eight holds ahead cannot come from frames in the swapchain's queue: the
        // clock or the grid moved, start again
        if t < first || t > first.wrapping_add(8 * h as u64 * r) {
            late = self.last != 0;
            t = up(anchor, r, first);
        }
        self.last = t;
        (t, late)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8.333 ms, a 120 Hz panel.
    const R: u64 = 8_333_333;

    #[test]
    fn same_mode_is_three_percent() {
        assert!(!same_mode(0, R), "nothing to compare with");
        assert!(same_mode(R, R), "the same reading");
        assert!(same_mode(R, R + R / 40), "2.5 % off: one unit's alternation");
        assert!(!same_mode(R, R + R / 25), "4 % off: another mode");
        assert!(same_mode(R, R - R / 40));
        assert!(!same_mode(R, R - R / 25));
        // the boundary: just under 3 % is the same mode, 3 % and over is not
        assert!(same_mode(R, R + R / 34));
        assert!(!same_mode(R, R + R / 33));
    }

    #[test]
    fn seed_only_resets_when_there_was_a_seed() {
        let mut p = Panel::default();
        p.seed(R);
        assert_eq!(p.seed, R, "the first reading is the seed");
        // out of range with no seed: nothing happens at all
        p.seed = 0;
        p.seed(0);
        assert_eq!(p.seed, 0);
        p.seed(MIN_NS - 1);
        assert_eq!(p.seed, 0, "out of range, no seed yet");
        // same mode, no estimate: the newer reading becomes the seed
        p.seed(R);
        p.seed(R + R / 100);
        assert_eq!(p.seed, R + R / 100);
        // another mode: the seed changes and the grid starts over
        p.period = 1;
        p.last = 5;
        p.t0 = 5;
        p.n = 3;
        p.blocks = 2;
        p.bad = 4;
        p.seed(R * 2);
        assert_eq!(p.seed, R * 2);
        assert_eq!(p.period, 0);
        assert_eq!(p.last, 0);
        assert_eq!(p.t0, 0);
        assert_eq!(p.n, 0);
        assert_eq!(p.blocks, 0);
        assert_eq!(p.bad, 0);
        // same mode with an estimate: nothing changes, the seed is not taken over
        p.period = R;
        p.seed(R * 2);
        assert_eq!(p.seed, R * 2);
        assert_eq!(p.period, R);
        assert_eq!(p.last, 0);
        // out of range with a seed: the seed goes and the grid starts over
        p.last = 9;
        p.seed(MAX_NS + 1);
        assert_eq!(p.seed, 0);
        assert_eq!(p.last, 0);
        assert_eq!(p.period, 0);
    }

    #[test]
    fn sample_measures_a_steady_grid() {
        let mut p = Panel::default();
        p.seed(R);
        // the first reading only starts the grid
        let mut t = 1_000_000_000u64;
        assert!(!p.sample(t));
        assert_eq!(p.last, t);
        assert_eq!(p.n, 0);
        // two refreshes per frame: after 32 refreshes the estimate is the span over them
        for _ in 0..16 {
            t += 2 * R;
            assert!(!p.sample(t), "on the grid");
        }
        assert_eq!(p.n, 32);
        assert_eq!(p.period, R, "the block's span over its refreshes");
        assert_eq!(p.blocks, 0, "the first block does not count as a block");
        // 112 more close the block at 256 refreshes: it is averaged with the running estimate
        for _ in 0..112 {
            t += 2 * R;
            assert!(!p.sample(t));
        }
        assert_eq!(p.blocks, 1);
        assert_eq!(p.n, 0, "the block starts again");
        assert_eq!(p.t0, t);
        assert_eq!(p.period, (R + R + 1) / 2, "the same figure again");
    }

    #[test]
    fn sample_jitter_settles_and_a_pause_keeps_the_period() {
        let mut p = Panel::default();
        p.seed(R);
        let mut t = 1_000_000_000u64;
        p.sample(t);
        // jitter of a few ns around two refreshes: every reading is still on the grid
        for i in 0..40 {
            t = if i % 2 == 0 { t + 2 * R + 3 } else { t + 2 * R - 3 };
            assert!(!p.sample(t), "jitter of 3 ns on an 8.3 ms refresh");
        }
        let period = p.period;
        assert!(period > 0);
        // a gap of exactly eight refreshes is measured, not a pause: the limit is "more than"
        let n0 = p.n;
        t += 8 * R;
        assert!(!p.sample(t));
        assert_eq!(p.n, n0 + 8);
        // a pause of ten refreshes: the period stays, the block starts again
        let before = p.period;
        t += 10 * R;
        assert!(!p.sample(t));
        assert_eq!(p.period, before, "a pause keeps the period");
        assert_eq!(p.n, 0);
        assert_eq!(p.bad, 0);
        // and the grid goes on from there
        t += 2 * R;
        assert!(!p.sample(t));
        assert_eq!(p.last, t);
    }

    #[test]
    fn sample_eight_bad_readings_drop_the_estimate() {
        let mut p = Panel::default();
        p.seed(R);
        let mut t = 1_000_000_000u64;
        p.sample(t);
        for _ in 0..16 {
            t += 2 * R;
            p.sample(t);
        }
        assert!(p.period > 0, "an estimate is there");
        // readings off the grid, the same one eight times: the first seven are left out, the eighth
        // drops the estimate. p.last does not move while a reading is left out, so the same t is it
        let bad_t = t + R / 2;
        for i in 0..7 {
            assert!(!p.sample(bad_t), "reading {}", i + 1);
            assert_eq!(p.bad, i + 1);
            assert_eq!(p.last, t, "the grid does not move");
        }
        assert!(p.sample(bad_t), "the eighth in a row");
        assert_eq!(p.bad, 0);
        assert_eq!(p.period, 0);
        assert_eq!(p.last, bad_t);
    }

    #[test]
    fn sample_a_jump_of_half_a_percent_drops_it() {
        let mut p = Panel::default();
        p.seed(R);
        let mut t = 1_000_000_000u64;
        p.sample(t);
        for _ in 0..16 {
            t += 2 * R;
            p.sample(t);
        }
        for _ in 0..112 {
            t += 2 * R;
            p.sample(t);
        }
        assert_eq!(p.blocks, 1);
        assert_eq!(p.period, R);
        // the next block runs R/50 of a refresh longer per frame: still on the grid (far under the R/16
        // a reading may miss by), but its estimate is 2 % off, over the 0.5 % allowed
        for i in 0..127 {
            t += 2 * R + R / 50;
            assert!(!p.sample(t), "reading {}", i + 1);
        }
        t += 2 * R + R / 50;
        assert!(p.sample(t), "the block's estimate is 2 % off the running one");
        assert_eq!(p.blocks, 0, "the block did not close");
        assert_eq!(p.period, 0);
        assert_eq!(p.last, t);
    }

    #[test]
    fn fit_and_tick() {
        // 16.667 ms on a 16.71 ms panel: one refresh, within 2 %
        assert_eq!(fit(16_666_667, 16_710_000), 16_710_000);
        // 33.333 ms: two refreshes
        assert_eq!(fit(33_333_334, 16_710_000), 33_420_000);
        // 45 fps on a 60 Hz panel: three refreshes is 50 ms, 11 % off: kept as it is
        assert_eq!(fit(22_222_222, 16_666_667), 22_222_222);
        // 60 fps on a 90 Hz panel: two refreshes is 22.2 ms, 11 % off: kept as it is
        assert_eq!(fit(16_666_667, 11_111_111), 16_666_667);
        // nothing measured, or nothing asked: the period as given
        assert_eq!(fit(16_666_667, 0), 16_666_667);
        assert_eq!(fit(0, 16_666_667), 0);
        // the switch off, or local play: the period as given
        assert_eq!(tick(16_666_667, 16_710_000, false, false), 16_666_667);
        assert_eq!(tick(16_666_667, 16_710_000, true, true), 16_666_667);
        assert_eq!(tick(16_666_667, 16_710_000, true, false), 16_710_000);
    }

    #[test]
    fn near_and_up() {
        // the grid points are anchor + i * r
        assert_eq!(near(1000, 10, 1004), 1000, "nearest is the anchor");
        assert_eq!(near(1000, 10, 1005), 1010, "half a refresh rounds up");
        assert_eq!(near(1000, 10, 996), 1000, "below the anchor: the anchor");
        assert_eq!(near(1000, 10, 994), 990);
        assert_eq!(near(1000, 10, 985), 980);
        assert_eq!(near(5, 10, 0), 5, "never below the anchor");
        assert_eq!(up(1000, 10, 1000), 1000);
        assert_eq!(up(1000, 10, 1001), 1010);
        assert_eq!(up(1000, 10, 999), 1000, "the first one at or after t");
        assert_eq!(up(1000, 10, 995), 1000, "still the anchor: it is at or after t");
        assert_eq!(up(1000, 10, 989), 990);
    }

    #[test]
    fn hold_is_a_whole_number_of_refreshes() {
        assert_eq!(hold(2 * R, R), 2);
        assert_eq!(hold(R, R), 1);
        assert_eq!(hold(R + R / 10, R), 1, "within 0.15 refresh");
        assert_eq!(hold(R + R / 5, R), 0, "beyond it");
        assert_eq!(hold(R / 2, R), 0, "under one refresh");
        assert_eq!(hold(0, R), 0);
        assert_eq!(hold(2 * R, 0), 0, "no refresh period");
        assert_eq!(hold(65 * R, R), 0, "more than 64");
    }

    #[test]
    fn next_deadline_on_time_late_and_too_far() {
        let anchor = 1_000_000_000u64;
        let mut g = Grid::default();
        // the first frame: the first grid point at or after now + half a refresh
        let (t, late) = g.next_deadline(anchor, R, 2 * R, anchor + 100, 0);
        assert!(!late, "no target before: never late");
        assert_eq!(t, up(anchor, R, anchor + 100 + R / 2));
        assert_eq!(g.last, t);
        // the next frame is two refreshes after it, on time
        let (t2, late) = g.next_deadline(anchor, R, 2 * R, t + 1, 0);
        assert!(!late);
        assert_eq!(t2, near(anchor, R, t + 2 * R));
        assert_eq!(t2, t + 2 * R);
        // a frame far too late for its target takes the first grid point it can have, and is late once
        let (t3, late) = g.next_deadline(anchor, R, 2 * R, t2 + 100 * R, 0);
        assert!(late, "there was a target before");
        assert_eq!(t3, up(anchor, R, t2 + 100 * R + R / 2));
        // and the chain goes on from there, on time again
        let (t4, late) = g.next_deadline(anchor, R, 2 * R, t3 + 1, 0);
        assert!(!late);
        assert_eq!(t4, t3 + 2 * R);
        // a target more than eight holds ahead: the clock or the grid moved, start again
        let mut g2 = Grid { last: anchor + 2 * R };
        let (t5, late) = g2.next_deadline(anchor, R, 2 * R, anchor + 100 * R, 0);
        assert!(late);
        assert_eq!(t5, up(anchor, R, anchor + 100 * R + R / 2));
        // a period that is no whole number of refreshes ends the chain
        let (t6, late) = g.next_deadline(anchor, R, 3 * R / 2, anchor, 0);
        assert_eq!(t6, 0);
        assert!(!late);
        assert_eq!(g.last, 0, "the chain ends");
        // no anchor: the chain ends too
        let (t7, _) = g.next_deadline(0, R, 2 * R, anchor, 0);
        assert_eq!(t7, 0);
    }

    #[test]
    fn next_deadline_honours_the_compositor_lead() {
        let anchor = 1_000_000_000u64;
        let mut g = Grid::default();
        let (t, _) = g.next_deadline(anchor, R, 2 * R, anchor, 4 * R);
        assert_eq!(t, up(anchor, R, anchor + 4 * R), "the lead replaces half a refresh");
        let mut g2 = Grid::default();
        let (t2, _) = g2.next_deadline(anchor, R, 2 * R, anchor, R / 4);
        assert_eq!(t2, up(anchor, R, anchor + R / 2), "a lead under half a refresh keeps the fallback");
    }
}