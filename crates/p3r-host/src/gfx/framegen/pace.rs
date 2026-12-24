// SPDX-FileCopyrightText: Copyright 2026 Eden Emulator Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! How many frames to generate for the next game frame, and how long each image stays on the screen.
//!
//! The pacer is Eden's (`frame_gen_pacer.cpp`): with a fixed multiplier, multiplier - 1 once the game's
//! rate is steady; with a target rate, as many as hold that output rate, probing one more at a time and
//! taking the step back when it lowers the game's own rate. Times are seconds on CLOCK_MONOTONIC, 0 =
//! unset. The `f32` / `f64` mix and the fused multiply-adds are those of the C as the NDK compiled it.

/// The most frames generated per game frame.
pub const MAX_GENERATIONS: usize = 3;

const INTERVAL_SMOOTHING: f32 = 0.25;
const MINIMUM_BASE_RATE: f32 = 10.0;
const BURST_CADENCE_RATIO: f32 = 3.0;
const BURST_TARGET_RATIO: f32 = 2.0;
const PROBE_THROUGHPUT_TOLERANCE: f32 = 0.95;
const PROBE_BASE_COLLAPSE_RATIO: f32 = 0.70;
const PROBE_MARGINAL_GAIN: f32 = 1.15;
const TARGET_SATISFIED_RATIO: f32 = 0.95;
const UNLOADED_BASE_RETENTION: f32 = 0.75;
const CREDIT_EPSILON: f32 = 1.0e-4;
const MAX_PROBE_FAILURES: u32 = 4;
const STABILIZATION_DURATION: f64 = 1.0;
const PROBE_DURATION: f64 = 1.0;
const DEFICIT_DURATION: f64 = 1.0;
const PROBE_STEP_DELAY: f64 = 0.25;

fn probe_backoff(failures: u32) -> f64 {
    match failures {
        1 => 5.0,
        2 => 15.0,
        3 => 30.0,
        _ => 60.0,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Pacer {
    pub last_frame: f64,
    stable_until: f64,
    probe_until: f64,
    next_probe: f64,
    deficit_since: f64,
    pub smoothed_interval: f32,
    output_credit: f32,
    probe_base_rate: f32,
    unloaded_base_rate: f32,
    /// The generations planned (or, after the refresh cap, made) for the last frame: the unloaded rate is
    /// measured on frames without.
    pub issued: usize,
    probe_previous_limit: usize,
    limit: usize,
    probe_failures: u32,
    burst_streak: u32,
}

impl Pacer {
    fn stabilize(&mut self, now: f64) {
        self.stable_until = now + STABILIZATION_DURATION;
        self.probe_until = 0.0;
        self.deficit_since = 0.0;
        self.smoothed_interval = 0.0;
        self.output_credit = 0.0;
    }

    fn defer_evaluations(&mut self, amount: f64) {
        for t in [&mut self.stable_until, &mut self.probe_until, &mut self.next_probe] {
            if *t != 0.0 {
                *t += amount;
            }
        }
        self.deficit_since = 0.0;
    }

    fn update_limit(&mut self, now: f64, base_rate: f32, target_rate: f32, ceiling: usize) {
        self.limit = self.limit.min(ceiling);
        if self.probe_until != 0.0 {
            if now < self.probe_until {
                return;
            }
            self.probe_until = 0.0;
            self.output_credit = 0.0;
            let previous = target_rate.min(self.probe_base_rate * (self.probe_previous_limit + 1) as f32);
            let current = target_rate.min(base_rate * (self.limit + 1) as f32);
            let regressed = current < previous * PROBE_THROUGHPUT_TOLERANCE;
            let collapsed = base_rate < self.probe_base_rate * PROBE_BASE_COLLAPSE_RATIO && current < previous * PROBE_MARGINAL_GAIN;
            // a base slowed by the generation's own GPU work is a loss for a game that locks its rate
            let slowed = self.unloaded_base_rate > 0.0 && base_rate < self.unloaded_base_rate * UNLOADED_BASE_RETENTION;
            if regressed || collapsed || slowed {
                self.limit = self.probe_previous_limit;
                self.probe_failures = (self.probe_failures + 1).min(MAX_PROBE_FAILURES);
                self.next_probe = now + probe_backoff(self.probe_failures);
                self.deficit_since = 0.0;
                return;
            }
            self.probe_failures = 0;
            self.next_probe = now + PROBE_STEP_DELAY;
        }
        if base_rate * (self.limit + 1) as f32 >= target_rate * TARGET_SATISFIED_RATIO || self.limit >= ceiling {
            self.deficit_since = 0.0;
            return;
        }
        if self.deficit_since == 0.0 {
            self.deficit_since = now;
            return;
        }
        if now - self.deficit_since < DEFICIT_DURATION || (self.next_probe != 0.0 && now < self.next_probe) {
            return;
        }
        self.probe_previous_limit = self.limit;
        self.probe_base_rate = base_rate;
        self.limit += 1;
        self.probe_until = now + PROBE_DURATION;
        self.deficit_since = 0.0;
        self.output_credit = 0.0;
    }

    /// The frames to generate for the frame arriving at `now`, or `None` while warming up or pacing
    /// out. `multiplier`: images per game frame 2..4; `target_rate`: 0, or the output rate to hold (the
    /// multiplier then follows it). `sample_interval` > 0 replaces the wall-clock interval in the
    /// smoothed one (the display's back pressure delayed this arrival).
    pub fn plan(&mut self, capacity: usize, multiplier: i32, target_rate: i32, now: f64, sample_interval: f32) -> Option<usize> {
        let multiplier = multiplier.clamp(2, 4) as usize;
        let ceiling = capacity.min(if target_rate != 0 { 3 } else { multiplier - 1 });
        if ceiling == 0 {
            *self = Pacer::default();
            return None;
        }
        let previous_generations = self.issued;
        self.issued = 0;
        if self.last_frame == 0.0 {
            self.last_frame = now;
            return None;
        }
        let raw_interval = (now - self.last_frame) as f32;
        self.last_frame = now;
        if raw_interval <= 0.0 {
            self.stabilize(now);
            return None;
        }
        let target = target_rate as f32;
        let mut min_interval = 0.0f32;
        if self.smoothed_interval > 0.0 {
            let mut burst = BURST_CADENCE_RATIO / self.smoothed_interval;
            if target > 0.0 && target * BURST_TARGET_RATIO > burst {
                burst = target * BURST_TARGET_RATIO;
            }
            // short bursts of a drained queue are left out; a sustained faster rate is taken, at most
            // at the burst bound
            if 1.0 / raw_interval > burst {
                self.burst_streak += 1;
                if self.burst_streak < 5 {
                    self.defer_evaluations(f64::from(raw_interval));
                    self.output_credit = 0.0;
                    return None;
                }
                min_interval = 1.0 / burst;
            }
        }
        self.burst_streak = 0;
        if raw_interval > 1.0 / MINIMUM_BASE_RATE {
            self.stabilize(now);
            return None;
        }
        let interval = if sample_interval > 0.0 {
            sample_interval
        } else if min_interval > raw_interval {
            min_interval
        } else {
            raw_interval
        };
        self.smoothed_interval = if self.smoothed_interval > 0.0 {
            (interval - self.smoothed_interval).mul_add(INTERVAL_SMOOTHING, self.smoothed_interval)
        } else {
            interval
        };
        if previous_generations == 0 {
            let measured = 1.0 / self.smoothed_interval;
            self.unloaded_base_rate = if self.unloaded_base_rate > 0.0 {
                (measured - self.unloaded_base_rate).mul_add(INTERVAL_SMOOTHING, self.unloaded_base_rate)
            } else {
                measured
            };
        }
        if self.stable_until != 0.0 {
            if now < self.stable_until {
                return None;
            }
            self.stable_until = 0.0;
        }
        if target_rate == 0 {
            self.limit = (multiplier - 1).min(ceiling);
            self.output_credit = 0.0;
            self.issued = self.limit;
            return (self.limit > 0).then_some(self.limit);
        }
        self.update_limit(now, 1.0 / self.smoothed_interval, target, ceiling);
        let allowed = self.limit.min(ceiling);
        let desired_outputs = self.smoothed_interval * target;
        if allowed == 0 || desired_outputs <= 1.0 {
            self.output_credit = 0.0;
            return None;
        }
        self.output_credit += desired_outputs;
        let outputs = ((self.output_credit + CREDIT_EPSILON).floor() as usize).max(1);
        let generations = (outputs - 1).min(allowed);
        self.output_credit -= (generations + 1) as f32;
        if self.output_credit < 0.0 {
            self.output_credit = 0.0;
        } else if generations == allowed && self.output_credit >= 1.0 {
            self.output_credit %= 1.0;
        }
        self.issued = generations;
        Some(generations)
    }
}

/// The pacer and what is counted around it.
#[derive(Default)]
pub struct Pace {
    pub pacer: Pacer,
    count: u64,
    /// Warm frames in a row; 0 restarts the warm-up.
    pub warm_streak: u32,
    /// The frames generated for the last game frame.
    pub prev_ng: usize,
}

/// One game frame's facts.
#[derive(Clone, Copy)]
pub struct Frame {
    pub multiplier: i32,
    pub target: i32,
    /// The game's frame period, seconds.
    pub period: f64,
    /// The panel's refresh period in ns, 0 when not known.
    pub refresh_ns: u64,
    pub now: f64,
    /// How long the previous frame's display acquire took, and how long the present thread waited for the
    /// game's frame (queue and GPU), seconds.
    pub acquire_s: f64,
    pub game_wait_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// The frames to generate.
    pub ng: usize,
    /// The panel has no refresh left for more.
    pub capped: bool,
    /// The display's back pressure delayed this frame.
    pub throttled: bool,
    /// The game's frame interval, seconds.
    pub interval: f64,
    /// How long each image of this frame stays, seconds; 0 without generated frames.
    pub hold: f64,
}

impl Pace {
    pub fn step(&mut self, f: Frame) -> Step {
        let Frame { period, refresh_ns: rns, now, acquire_s, .. } = f;
        // The measured arrival interval is bounded by our own display pacing when the swapchain acquire
        // blocked while the present never waited for the game: sampled as it is, the pacer, the hold and
        // the FIFO queue would slow each other down, so the blocked time is taken out.
        let threshold = if rns != 0 { 0.5 * (rns as f64 / 1e9) } else { 0.004 };
        let throttled = self.prev_ng > 0 && acquire_s >= threshold && f.game_wait_s < 0.002;
        let raw = if self.pacer.last_frame > 0.0 { now - self.pacer.last_frame } else { 0.0 };
        let deblocked = if raw > acquire_s { raw - acquire_s } else { 0.0 };
        let mut candidate = if period > deblocked { period } else { deblocked };
        // A game on the host's 120 Hz tick (period one refresh): never sample under two refreshes, or
        // generation flips on and off around 1.9 of them.
        if rns != 0 && rns < 10_000_000 && period * 1e9 <= 1.05 * rns as f64 && period * 1e9 < 1.9 * rns as f64 {
            let floor = 2.0 * rns as f64 / 1e9;
            if candidate < floor {
                candidate = floor;
            }
        }
        let sample = if throttled && candidate > 0.0 { candidate as f32 } else { 0.0 };
        let plan = self.pacer.plan(MAX_GENERATIONS, f.multiplier, f.target, now, sample);
        let count = self.count;
        self.count += 1;
        let warm = plan.is_some() && count + 1 >= 2;
        self.warm_streak = if warm { self.warm_streak.wrapping_add(1) } else { 0 };
        let mut ng = if warm && self.warm_streak >= 2 { plan.unwrap_or(0) } else { 0 };
        ng = ng.min(MAX_GENERATIONS);
        let mut capped = false;
        if ng != 0 && rns != 0 && period > 0.0 {
            let smoothed = f64::from(self.pacer.smoothed_interval);
            let game = if smoothed > period { smoothed } else { period };
            // refreshes in a game frame (60 fps on 120.46 Hz: 2.01; on 60.00 Hz: 1.00)
            let refreshes = game * 1e9 / rns as f64;
            let fit = if refreshes < 1.9 { 0 } else { ((refreshes + 0.1) as usize).saturating_sub(1) };
            if ng > fit {
                ng = fit;
                capped = true;
                self.pacer.issued = ng;
            }
        }
        let mut interval = if self.pacer.smoothed_interval > 0.0 { f64::from(self.pacer.smoothed_interval) } else { period };
        if interval < period {
            interval = period;
        }
        let mut hold = if ng != 0 { interval / (ng + 1) as f64 } else { 0.0 };
        // A hold a little over a whole number of refreshes snaps down to it (34 ms at a 30 fps step ->
        // 33.3 ms), and snaps up only within 0.02 refresh (119.88 / 59.94 Hz panels).
        if ng != 0 && rns != 0 {
            let r = hold * 1e9 / rns as f64;
            let (down, near) = (r.floor(), r.round());
            if down >= 1.0 && r - down <= 0.15 {
                hold = down * rns as f64 / 1e9;
            } else if near >= 1.0 && near > r && near - r <= 0.02 {
                hold = near * rns as f64 / 1e9;
            }
        }
        Step { ng, capped, throttled, interval, hold }
    }
}

/// The output period the window's frame rate is set for.
#[derive(Default)]
pub struct OutPeriod {
    period: f64,
    /// Since when a longer one is wanted.
    longer_since: f64,
}

impl OutPeriod {
    /// A shorter period at once, a longer one only after it held for 2 s: each change of the window's
    /// rate may change the panel's mode, and the generated frames are paced by their hold anyway.
    pub fn update(&mut self, game_period: f64, multiplier: i32, target: i32, now: f64) -> f64 {
        let want = if target > 0 { 1.0 / f64::from(target) } else { game_period / f64::from(multiplier.clamp(2, 4)) };
        if self.period <= 0.0 || want < self.period - 1e-4 {
            self.period = want;
            self.longer_since = 0.0;
        } else if want > self.period + 1e-4 {
            if self.longer_since == 0.0 {
                self.longer_since = now;
            } else if now - self.longer_since >= 2.0 {
                self.period = want;
                self.longer_since = 0.0;
            }
        } else {
            self.longer_since = 0.0;
        }
        self.period
    }
}

/// The settings as `framegen::set` stores them: (multiplier, target rate, flow %).
pub fn clamp_settings(multiplier: i32, target: i32, flow: i32) -> (i32, i32, i32) {
    let flow = if flow <= 0 { 0 } else { flow.clamp(25, 100) };
    (multiplier.clamp(2, 4), target.max(0), flow)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4,000 frames around 30 fps on a 120 Hz panel (stalls, fixed and target modes); the digest of every
    /// step's (ng, hold, smoothed interval) is the C's.
    #[test]
    fn steps_as_the_c_did() {
        let mut seed = 7u64;
        let mut n = |m: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        let mut p = Pace::default();
        let mut now = 50.0f64;
        let mut h = 0xcbf29ce484222325u64;
        for i in 0..4000usize {
            let (multiplier, target) = [(2, 0), (4, 0), (2, 90), (2, 120)][i / 1000];
            now += if n(100) == 0 { 0.3 } else { 1.0 / 30.0 + n(2000) as f64 * 1e-6 };
            let acquire_s = n(100) as f64 * 1e-4;
            let s = p.step(Frame {
                multiplier,
                target,
                period: 1.0 / 30.0,
                refresh_ns: 8_333_333,
                now,
                acquire_s,
                game_wait_s: 0.001,
            });
            p.prev_ng = s.ng;
            for v in [s.ng as f64, s.hold, f64::from(p.pacer.smoothed_interval)] {
                h = (h ^ v.to_bits()).wrapping_mul(0x100000001b3);
            }
        }
        assert_eq!(h, 0x268eb4adc3b8e593);
    }

    #[test]
    fn a_steady_30_fps_game_gets_one_frame_held_two_refreshes() {
        let mut p = Pace::default();
        let mut last = Step { ng: 0, capped: false, throttled: false, interval: 0.0, hold: 0.0 };
        for i in 0..90 {
            let now = 10.0 + f64::from(i) / 30.0;
            last = p.step(Frame {
                multiplier: 2,
                target: 0,
                period: 1.0 / 30.0,
                refresh_ns: 8_333_333,
                now,
                acquire_s: 0.0,
                game_wait_s: 0.01,
            });
            p.prev_ng = last.ng;
        }
        assert_eq!(last.ng, 1);
        assert!((last.hold - 2.0 * 8_333_333e-9).abs() < 1e-9);
    }

    #[test]
    fn the_output_period_shortens_at_once_and_lengthens_after_two_seconds() {
        let mut o = OutPeriod::default();
        assert_eq!(o.update(1.0 / 30.0, 2, 0, 1.0), 1.0 / 60.0);
        assert_eq!(o.update(1.0 / 60.0, 2, 0, 1.1), 1.0 / 120.0);
        assert_eq!(o.update(1.0 / 30.0, 2, 0, 1.2), 1.0 / 120.0);
        assert_eq!(o.update(1.0 / 30.0, 2, 0, 3.1), 1.0 / 120.0);
        assert_eq!(o.update(1.0 / 30.0, 2, 0, 3.3), 1.0 / 60.0);
        assert_eq!(o.update(1.0 / 30.0, 9, 120, 3.4), 1.0 / 120.0);
    }

    #[test]
    fn settings_are_clamped() {
        assert_eq!(clamp_settings(1, -5, 0), (2, 0, 0));
        assert_eq!(clamp_settings(9, 60, 10), (4, 60, 25));
        assert_eq!(clamp_settings(3, 0, 200), (3, 0, 100));
    }
}
