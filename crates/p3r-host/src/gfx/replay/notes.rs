//! The replay's notices (`vka_exec.c`'s `mtl_set_frame`, `skipwarn_frame`, `warm_frame`, and
//! `vka_skipwarn.h`, `vka_warmnote.h`).
//!
//! The statistics line every 300 frames says what a frame costs the GPU in passes and barriers and the CPU
//! per draw. The skipped-work warning says once per run, when the replay skipped over the threshold's share
//! of the draws and dispatches in two windows in a row for causes of the device, that the GPU driver may not
//! suit this game. The "Preparing graphics" notice says while draws are skipped because their pipeline is
//! being made in the background.
//!
//! All of it is counters and arithmetic, free of Vulkan, from a struct of numbers.

/// The causes of a skip that point to the device.
pub const SKS_N: usize = 3;
const SKS_NAME: [&str; SKS_N] = ["shaders refused", "pipelines not made", "features the device lacks"];
/// Frames in a window; no verdict before this frame; fewer draws in a window say nothing.
pub const SKS_WINDOW: u64 = 300;
pub const SKS_FIRST: u64 = 900;
pub const SKS_MIN_WORK: u64 = 200;
pub const SKS_DEFAULT_PCT: i32 = 5;

/// Frames in a "Preparing graphics" window (half a second at 60).
pub const VKW_WINDOW: u64 = 30;

/// The skipped-work warning: once per run, at the second window in a row over the threshold.
#[derive(Default)]
pub struct SkipWarn {
    f0: u64,
    work0: u64,
    other0: u64,
    dev0: [u64; SKS_N],
    strikes: i32,
    fired: bool,
    pub pct: i32,
    pub causes: String,
}

impl SkipWarn {
    /// Whether the warning has fired: it never fires twice.
    pub fn fired(&self) -> bool {
        self.fired
    }

    /// `vkskip_step`: called with the cumulative counters each frame. `work` is the draws and dispatches
    /// that ran, `dev` the device-caused skips by cause, `other` every other skip. Returns 1 once, at the
    /// second window in a row whose share of device-caused skips in all draws and dispatches attempted is
    /// over `threshold_pct` (0 = never). A window with fewer than [`SKS_MIN_WORK`] attempts says nothing and
    /// breaks the row.
    pub fn step(&mut self, frame: u64, work: u64, dev: &[u64; SKS_N], other: u64, threshold_pct: i32) -> bool {
        if threshold_pct <= 0 || self.fired {
            return false;
        }
        if self.f0 == 0 {
            self.f0 = if frame != 0 { frame } else { 1 };
            self.work0 = work;
            self.other0 = other;
            self.dev0 = *dev;
            return false;
        }
        if frame < self.f0 + SKS_WINDOW {
            return false;
        }
        let mut d = [0u64; SKS_N];
        let mut dt = 0u64;
        for i in 0..SKS_N {
            d[i] = dev[i].wrapping_sub(self.dev0[i]);
            dt += d[i];
        }
        let all = work.wrapping_sub(self.work0).wrapping_add(dt).wrapping_add(other.wrapping_sub(self.other0));
        // the C's unsigned arithmetic wraps: a window with fewer skips than the last one before it
        let over = all >= SKS_MIN_WORK && dt.wrapping_mul(100) > all.wrapping_mul(threshold_pct as u64);
        let pct = if all != 0 { ((dt.wrapping_mul(100).wrapping_add(all / 2)) / all) as i32 } else { 0 };
        let mut ret = false;
        if !over || frame < SKS_FIRST {
            self.strikes = 0;
        } else {
            // raised also while the row is still short of two: the first window over the threshold counts
            self.strikes += 1;
            if self.strikes >= 2 {
                self.fired = true;
                self.pct = if pct < 1 { 1 } else { pct };
                ret = true;
                // largest first, at most three
                let mut o = String::new();
                for k in 0..SKS_N {
                    let mut b = usize::MAX;
                    for i in 0..SKS_N {
                        if d[i] != 0 && (b == usize::MAX || d[i] > d[b]) {
                            b = i;
                        }
                    }
                    if b == usize::MAX || k == 3 {
                        break;
                    }
                    if !o.is_empty() {
                        o.push_str(", ");
                    }
                    o.push_str(SKS_NAME[b]);
                    o.push(' ');
                    o.push_str(&d[b].to_string());
                    d[b] = 0;
                }
                self.causes = o;
            }
        }
        self.f0 = frame;
        self.work0 = work;
        self.other0 = other;
        self.dev0 = *dev;
        ret
    }
}

/// The "Preparing graphics" notice: shown while draws are skipped for a pipeline being made in the
/// background and pipelines are still waiting.
#[derive(Default)]
pub struct WarmNote {
    f0: u64,
    warm0: u64,
    on: bool,
    pub waiting: i32,
}

impl WarmNote {
    /// `vkwarm_step`: called each frame with `warm`, the draws and dispatches skipped so far because their
    /// pipeline is being made in the background, and `waiting`, the pipelines queued or being made now. At
    /// the end of each window: shown when that window skipped draws this way and pipelines are still
    /// waiting; hidden otherwise.
    pub fn step(&mut self, frame: u64, warm: u64, waiting: i32) -> bool {
        if self.f0 == 0 {
            self.f0 = if frame != 0 { frame } else { 1 };
            self.warm0 = warm;
            return self.on;
        }
        if frame < self.f0 + VKW_WINDOW {
            return self.on;
        }
        let d = warm.wrapping_sub(self.warm0);
        self.f0 = frame;
        self.warm0 = warm;
        self.waiting = if waiting > 0 { waiting } else { 0 };
        self.on = d > 0 && self.waiting > 0;
        self.on
    }
}

/// What a frame cost, cumulative since the last line.
#[derive(Default, Clone, Copy)]
pub struct Counters {
    pub draws: u64,
    pub ops: u64,
    pub passes: u64,
    pub bar: u64,
    pub sbar: u64,
    pub ub: u64,
    pub subs: u64,
    pub chunks: u64,
    pub rec_ns: u64,
    pub pclear: u64,
}

/// The 300-frame gate and the line it prints.
pub struct Notes {
    f0: u64,
    base: Counters,
}

impl Default for Notes {
    fn default() -> Self {
        Notes { f0: 0, base: Counters::default() }
    }
}

impl Notes {
    /// `mtl_set_frame`'s statistics: the lines every 300 frames, when `on` (DM_VK_STATS). The other parts'
    /// lines are asked for only once the 300 frames are over, with the draws and the frames as arguments;
    /// each is a log line of its own, the last one red. Returns them with this one first.
    pub fn frame(&mut self, f: u64, on: bool, c: Counters, lines: impl FnOnce(f64, f64) -> Vec<(bool, String)>) -> Vec<(bool, String)> {
        if !on || f.wrapping_sub(self.f0) < 300 {
            return Vec::new();
        }
        let n = (f.wrapping_sub(self.f0)) as f64;
        let b = self.base;
        let mut out = Vec::new();
        let draws = (c.draws - b.draws) as f64;
        if self.f0 != 0 {
            let per_draw = if c.draws > b.draws { (c.rec_ns.wrapping_sub(b.rec_ns)) as f64 / 1e3 / draws } else { 0.0 };
            out.push((
                false,
                format!(
                    "replay up to frame {}: per frame {:.0} draws, {:.0} render passes, {:.0} clears / copies ({:.0} in a pass), {:.0} barriers ({:.0} full, {:.0} scoped), {:.0} inline uniform updates, {:.1} submissions ({:.1} parts); recording {:.2} ms a frame ({:.2} us a draw)",
                    f,
                    draws / n,
                    (c.passes - b.passes) as f64 / n,
                    (c.ops - b.ops) as f64 / n,
                    (c.pclear - b.pclear) as f64 / n,
                    (c.bar + c.sbar - b.bar - b.sbar) as f64 / n,
                    (c.bar - b.bar) as f64 / n,
                    (c.sbar - b.sbar) as f64 / n,
                    (c.ub - b.ub) as f64 / n,
                    (c.subs - b.subs) as f64 / n,
                    (c.subs - b.subs + c.chunks - b.chunks) as f64 / n,
                    (c.rec_ns - b.rec_ns) as f64 / n / 1e6,
                    per_draw
                ),
            ));
        }
        out.extend(lines(draws, n));
        self.f0 = f;
        self.base = c;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of `frames` frames with `dev` device-caused skips and `work` draws and dispatches that ran.
    fn win(f0: u64, work: u64, dev: u64, other: u64) -> (u64, u64, [u64; SKS_N], u64) {
        (f0, work, [dev, 0, 0], other)
    }

    #[test]
    fn two_windows_in_a_row_fire_and_one_alone_does_not() {
        let mut s = SkipWarn::default();
        // the first call only opens the window
        let (f, w, d, o) = win(0, 0, 0, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        // 400 of 400 skipped, over the 5% threshold: the first window raises the strike and does not fire
        let (f, w, d, o) = win(SKS_FIRST + 1, 100, 400, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        assert_eq!(s.strikes, 1);
        // the second in a row fires
        let (f, w, d, o) = win(SKS_FIRST + 1 + SKS_WINDOW, 200, 800, 0);
        assert!(s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        assert!(s.fired);
        assert_eq!(s.pct, 80);
        assert_eq!(s.causes, "shaders refused 400");
        // and it never fires again
        let (f, w, d, o) = win(SKS_FIRST + 1 + SKS_WINDOW * 2, 300, 1200, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
    }

    #[test]
    fn one_over_then_one_under_then_one_over_does_not_fire() {
        let mut s = SkipWarn::default();
        let (f, w, d, o) = win(0, 0, 0, 0);
        s.step(f, w, &d, o, SKS_DEFAULT_PCT);
        let (f, w, d, o) = win(SKS_FIRST + 1, 100, 400, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        // under the threshold: the row breaks
        let (f, w, d, o) = win(SKS_FIRST + 1 + SKS_WINDOW, 200, 0, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        assert_eq!(s.strikes, 0);
        // over again: a new row, so it does not fire
        let (f, w, d, o) = win(SKS_FIRST + 1 + SKS_WINDOW * 2, 300, 800, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        assert_eq!(s.strikes, 1);
        assert!(!s.fired);
    }

    #[test]
    fn a_window_too_short_to_say_says_nothing() {
        let mut s = SkipWarn::default();
        let (f, w, d, o) = win(0, 0, 0, 0);
        s.step(f, w, &d, o, SKS_DEFAULT_PCT);
        // fewer than VKS_MIN_WORK attempts: it says nothing and breaks the row
        let (f, w, d, o) = win(SKS_FIRST + 1, 10, 40, 0);
        assert!(!s.step(f, w, &d, o, SKS_DEFAULT_PCT));
        assert_eq!(s.strikes, 0);
    }

    #[test]
    fn a_threshold_of_zero_never_warns() {
        let mut s = SkipWarn::default();
        let (f, w, d, o) = win(0, 0, 0, 0);
        assert!(!s.step(f, w, &d, o, 0));
    }

    #[test]
    fn the_notice_shows_while_draws_are_skipped_and_pipelines_wait() {
        let mut s = WarmNote::default();
        assert!(!s.step(0, 0, 0)); // opens the window, hidden
        assert!(!s.step(10, 5, 3)); // inside the window: still hidden
        assert!(s.step(VKW_WINDOW + 1, 5, 3)); // the window skipped draws and pipelines wait
        assert_eq!(s.waiting, 3);
        assert!(!s.step(VKW_WINDOW * 2 + 1, 5, 0)); // all made: hidden
        assert!(!s.step(VKW_WINDOW * 3 + 1, 5, 2)); // nothing skipped this window: hidden
    }

    #[test]
    fn the_statistics_line_comes_every_three_hundred_frames() {
        let mut n = Notes::default();
        // the first block only sets what the next one measures against: no line while f0 is 0
        assert!(n.frame(300, true, Counters { draws: 100, ..Default::default() }, |_, _| Vec::new()).is_empty());
        assert!(n.frame(400, true, Counters { draws: 100, ..Default::default() }, |_, _| Vec::new()).is_empty());
        let out = n.frame(600, true, Counters { draws: 500, ..Default::default() }, |draws, frames| {
            vec![(false, format!("draws {} over {}", draws, frames)), (true, "red".to_string())]
        });
        assert_eq!(out.len(), 3);
        assert!(!out[0].0);
        assert!(out[0].1.starts_with("replay up to frame 600:"));
        assert_eq!(out[1], (false, "draws 400 over 300".to_string()));
        assert_eq!(out[2], (true, "red".to_string()));
        // and not again before 300 frames
        assert!(n.frame(700, true, Counters::default(), |_, _| Vec::new()).is_empty());
        // DM_VK_STATS off: nothing
        assert!(n.frame(1000, false, Counters::default(), |_, _| Vec::new()).is_empty());
    }
}
