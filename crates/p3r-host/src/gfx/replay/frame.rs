//! The game's frame (`vka_exec.c`'s `mtl_set_frame`, `skipwarn_frame`, `warm_frame`).
//!
//! Once a frame the game's thread says which frame it is: the replay's per-frame counters, the
//! skipped-work warning and the "Preparing graphics" notice. Every 300 frames it also says what a frame
//! costs the GPU in passes and barriers and the CPU per draw, each part only when it has something to say.
//!
//! The first line prints nothing (`f0 == 0`) but still takes the marks, so the next one is over the frames
//! since the run began and not since the first line.

use super::notes::{SkipWarn, WarmNote, SKS_WINDOW};
use super::occlusion::StatsBase;
use super::submission::Shared;
use super::sys::Sys;
use std::sync::atomic::Ordering::*;
use std::sync::MutexGuard;

/// Frames between two statistics lines.
pub const STATS_EVERY: u64 = 300;
/// Frames between two display censuses, inside the statistics.
pub const CENSUS_EVERY: u64 = 1800;

/// The frame's notices and marks, under the shared lock.
pub struct Head {
    pub skipw: SkipWarn,
    pub warm: WarmNote,
    /// DM_VK_SKIP_WARN, read once: the share of draws skipped over which the warning fires. -1 = not read.
    pub skipw_th: i32,
    /// The marks of the last statistics line, and the frame of the last display census.
    pub marks: Marks,
    pub census: u64,
    pub oq: StatsBase,
}

impl Default for Head {
    fn default() -> Head {
        Head { skipw: SkipWarn::default(), warm: WarmNote::default(), skipw_th: -1, marks: Marks::default(), census: 0, oq: StatsBase::default() }
    }
}

/// What the last statistics line measured, so this one prints the difference.
#[derive(Default, Clone, Copy)]
pub struct Marks {
    /// The frame of the last line; 0 before the first one.
    pub f0: u64,
    pub draws: u64,
    pub passes: u64,
    pub barriers: u64,
    pub scoped: u64,
    pub ubs: u64,
    pub subs: u64,
    pub rec_ns: u64,
    pub ops: u64,
    pub pclears: u64,
    pub chunks: u64,
}

impl Shared {
    /// `mtl_set_frame`: the frame's counters, the two notices, and every 300 frames the statistics.
    pub fn set_frame(&self, s: &mut dyn Sys, f: u64) {
        self.frame.store(f, Relaxed);
        s.ctl_frame(f);
        let mut h = self.head.lock().unwrap_or_else(|e| e.into_inner());
        self.skipwarn_frame(&mut h, s, f);
        // The notice: shown while draws are skipped for a pipeline being made and pipelines still wait.
        let on = h.warm.step(f, s.draw_warm_skips(), s.pso_waiting());
        self.warm_n.store(if on { h.warm.waiting } else { 0 }, Release);
        if s.stats_on() {
            self.stats(&mut h, s, f);
        }
    }

    /// `skipwarn_frame`: once per run, when the replay skipped over the threshold's share of the draws and
    /// dispatches in two windows in a row for causes of the device.
    fn skipwarn_frame(&self, h: &mut Head, s: &mut dyn Sys, f: u64) {
        if h.skipw_th < 0 {
            h.skipw_th = s.threshold();
        }
        let th = h.skipw_th;
        if th <= 0 || h.skipw.fired() {
            return;
        }
        let (work, dev, other) = s.draw_skips();
        if !h.skipw.step(f, work, &dev, other, th) {
            return;
        }
        crate::vred!(
            "{} % of draws skipped over the last {} frames (causes: {}): the GPU driver may not suit this game",
            h.skipw.pct,
            SKS_WINDOW,
            h.skipw.causes
        );
        self.skipw_pct.store(h.skipw.pct, Release);
    }

    /// The statistics every [`STATS_EVERY`] frames. The first line prints nothing and takes the marks.
    fn stats(&self, h: &mut MutexGuard<'_, Head>, s: &mut dyn Sys, f: u64) {
        let m = h.marks;
        if f.wrapping_sub(m.f0) < STATS_EVERY {
            return;
        }
        let n = f.wrapping_sub(m.f0) as f64;
        let (draws, ops, _) = s.draw_stats();
        let g = s.gpu_counts();
        let c = &self.clocks;
        let ubs = c.ubs.load(Relaxed);
        let subs = c.subs.load(Relaxed);
        let rec_ns = c.rec.load(Relaxed);
        let pclears = c.pclears.load(Relaxed);
        let chunks = c.chunks.load(Relaxed);
        if m.f0 != 0 {
            crate::vlog!(
                "replay up to frame {}: per frame {:.0} draws, {:.0} render passes, {:.0} clears / copies ({:.0} in a pass), {:.0} barriers ({:.0} full, {:.0} scoped), {:.0} inline uniform updates, {:.1} submissions ({:.1} parts); recording {:.2} ms a frame ({:.2} us a draw)",
                f,
                (draws.wrapping_sub(m.draws)) as f64 / n,
                (g.passes.wrapping_sub(m.passes)) as f64 / n,
                (ops.wrapping_sub(m.ops)) as f64 / n,
                (pclears.wrapping_sub(m.pclears)) as f64 / n,
                (g.barriers.wrapping_add(g.scoped).wrapping_sub(m.barriers).wrapping_sub(m.scoped)) as f64 / n,
                (g.barriers.wrapping_sub(m.barriers)) as f64 / n,
                (g.scoped.wrapping_sub(m.scoped)) as f64 / n,
                (ubs.wrapping_sub(m.ubs)) as f64 / n,
                (subs.wrapping_sub(m.subs)) as f64 / n,
                (subs.wrapping_sub(m.subs).wrapping_add(chunks.wrapping_sub(m.chunks))) as f64 / n,
                (rec_ns.wrapping_sub(m.rec_ns)) as f64 / n / 1e6,
                if draws > m.draws { (rec_ns.wrapping_sub(m.rec_ns)) as f64 / 1e3 / (draws.wrapping_sub(m.draws)) as f64 } else { 0.0 }
            );
        }
        // Each part says its own line, and none says an empty one.
        let prof = s.draw_prof((draws.wrapping_sub(m.draws)) as f64);
        if !prof.is_empty() {
            crate::vlog!("draw path per draw (us): {}", prof);
        }
        let t = s.enc_stats(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.floor_stats();
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.rp_bar_stats(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.rp_dfeed_stats(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.gbar_stats(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.bar_causes(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = self.oq.stats(n, &mut h.oq);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.drv_memo_stats();
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.tbuf_stats(n);
        if !t.is_empty() {
            crate::vlog!("{}", t);
        }
        let t = s.draw_unplaced();
        if !t.is_empty() {
            crate::vred!("{}", t);
        }
        if f.wrapping_sub(h.census) >= CENSUS_EVERY {
            s.disp_census(f);
            h.census = f;
        }
        h.marks = Marks {
            f0: f,
            draws,
            passes: g.passes,
            barriers: g.barriers,
            scoped: g.scoped,
            ubs,
            subs,
            rec_ns,
            ops,
            pclears,
            chunks,
        };
    }

    /// The launcher's notice (`Native.skipStatus`): "<percent> <causes>", "" before it fired.
    pub fn skip_status(&self) -> String {
        let p = self.skipw_pct.load(Acquire);
        if p > 0 {
            format!("{} {}", p, self.head.lock().unwrap_or_else(|e| e.into_inner()).skipw.causes)
        } else {
            String::new()
        }
    }

    /// The "Preparing graphics" notice: the pipelines still waiting, 0 = no notice.
    pub fn warm_status(&self) -> i32 {
        self.warm_n.load(Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::super::sys::mock::Rec;
    use super::super::submission::Replay;
    use super::*;

    fn setup() -> (Replay, Rec) {
        (Replay::new(), Rec::new())
    }

    /// Frames from 1 to `n`, each with a submission, so the counters move.
    fn run_frames(r: &mut Replay, s: &mut Rec, n: u64) {
        for f in 1..=n {
            r.sh.set_frame(s, f);
            r.begin(s, 5);
            r.commit_sig(s, 5, 9);
        }
    }

    #[test]
    fn the_head_runs_the_notices_and_the_condition_table_follows_the_submission() {
        let (mut r, mut s) = setup();
        r.sh.set_frame(&mut s, 1);
        assert!(s.has("ctl_frame 1"));
        r.begin(&mut s, 5);
        assert!(!r.rc().sub_done(1, &s));
        r.commit_sig(&mut s, 5, 9);
        s.done_at = 9;
        assert!(r.rc().sub_done(1, &s));
        s.done_at = 0;
        assert!(!r.rc().sub_done(1, &s));
    }

    #[test]
    fn the_skip_threshold_is_read_once() {
        let (r, mut s) = setup();
        s.threshold = 5;
        r.sh.set_frame(&mut s, 1);
        s.threshold = 0;
        r.sh.set_frame(&mut s, 2);
        assert_eq!(r.sh.head.lock().unwrap().skipw_th, 5);
    }

    #[test]
    fn nothing_is_printed_before_300_frames_and_the_marks_are_taken_all_the_same() {
        let (mut r, mut s) = setup();
        run_frames(&mut r, &mut s, 299);
        assert!(!s.has("draw_prof"));
        // the marks are the last frame's, not the run's start
        assert_eq!(r.sh.head.lock().unwrap().marks.f0, 0);
        s.clear();
        r.sh.set_frame(&mut s, 300);
        // 300 - 0 >= 300, but f0 is 0: the parts are asked and the marks are taken, and the line itself
        // is not printed (the C's `if (f0)`)
        assert!(s.has("draw_prof"));
        assert_eq!(r.sh.head.lock().unwrap().marks.f0, 300);
        // and the next one is over the frames since then
        s.clear();
        r.sh.set_frame(&mut s, 600);
        assert!(s.has("draw_prof"));
    }

    #[test]
    fn every_300_frames_each_line_is_made_in_the_c_s_order_and_only_when_it_has_text() {
        let (mut r, mut s) = setup();
        s.prof = "x".into();
        run_frames(&mut r, &mut s, 300);
        s.clear();
        r.sh.set_frame(&mut s, 600);
        let calls: Vec<&str> = s.calls.iter().map(|c| c.as_str()).collect();
        let at = |n: &str| calls.iter().position(|c| *c == n).unwrap();
        assert!(at("draw_prof") < at("enc_stats"));
        assert!(at("enc_stats") < at("floor_stats"));
        assert!(at("floor_stats") < at("rp_bar_stats"));
        assert!(at("rp_bar_stats") < at("rp_dfeed_stats"));
        assert!(at("rp_dfeed_stats") < at("gbar_stats"));
        assert!(at("gbar_stats") < at("bar_causes"));
        assert!(at("bar_causes") < at("drv_memo_stats"));
        assert!(at("drv_memo_stats") < at("tbuf_stats"));
        assert!(at("tbuf_stats") < at("draw_unplaced"));
        // the display census is not yet due at frame 600
        assert!(!s.has("disp_census 600"));
        assert_eq!(r.sh.head.lock().unwrap().marks.f0, 600);
    }

    #[test]
    fn an_empty_line_is_not_said() {
        let (mut r, mut s) = setup();
        s.prof = String::new();
        run_frames(&mut r, &mut s, 300);
        s.clear();
        r.sh.set_frame(&mut s, 600);
        // every part was asked, and none of them said anything
        assert!(s.has("draw_prof"));
        assert!(s.has("draw_unplaced"));
        assert!(!s.has("disp_census 600"));
    }

    #[test]
    fn the_census_is_every_1800_frames_and_not_every_300() {
        let (mut r, mut s) = setup();
        run_frames(&mut r, &mut s, 300);
        s.clear();
        r.sh.set_frame(&mut s, 600);
        assert!(!s.has("disp_census 600"));
        run_frames(&mut r, &mut s, 1800);
        s.clear();
        r.sh.set_frame(&mut s, 1801);
        assert!(s.has("disp_census 1801"));
    }

    #[test]
    fn the_statistics_are_off_when_the_switch_says_so() {
        let (mut r, mut s) = setup();
        s.stats = false;
        run_frames(&mut r, &mut s, 400);
        assert!(!s.has("draw_prof"));
        // the frame still went to the replay's counters
        assert!(s.has("ctl_frame 400"));
    }
}