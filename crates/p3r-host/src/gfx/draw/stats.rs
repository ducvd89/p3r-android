//! The draw path's figures: the counters' readers and the lines of the replay's and the pace's
//! statistics (`vka_draw.c`). Each line keeps its own previous readings.

use super::unplaced::COUNTS;
use crate::gfx::replay::notes::SKS_N;

/// The phases of a timed draw, by their names in the lines.
const PHASES: [&str; 8] = ["resolve", "layout", "images+pass+key", "vertex input", "pipeline", "sets", "vertex buffers+dynamic", "draw"];
/// The sample of timed draws: one in this many.
pub const PROF_EVERY: u32 = 16;

/// The timed draws' counter ticks, added to by the draw path (`g_pt`, `g_ps`, `g_pt_n`, `g_pt_tot`).
/// Valid as zero bytes.
#[derive(Clone, Copy, Default)]
pub struct Times {
    pub pt: [u64; 9],
    /// The sets: walk, writes, push, driver segments, images, images' count.
    pub ps: [u64; 6],
    pub n: u64,
    pub tot: u64,
}

/// `dprof_take`: the timed draws since `last`, which becomes now.
fn take(now: &Times, last: &mut Times) -> Times {
    let d = Times {
        pt: std::array::from_fn(|i| now.pt[i].wrapping_sub(last.pt[i])),
        ps: std::array::from_fn(|i| now.ps[i].wrapping_sub(last.ps[i])),
        n: now.n.wrapping_sub(last.n),
        tot: now.tot.wrapping_sub(last.tot),
    };
    *last = *now;
    d
}

/// The counters the pace line's shares are made of, as they are now.
#[derive(Clone, Copy, Default)]
pub struct Shares {
    /// Vertex inputs kept and built, vertex buffer binds kept and made.
    pub vin: [u64; 4],
    /// Driver segments bound again, filled, and bound again by their inputs.
    pub drv: [u64; 3],
}

/// Valid as zero bytes.
#[derive(Default)]
pub struct State {
    pub times: Times,
    prof_last: Times,
    pace_last: Times,
    shares_last: Shares,
}

impl State {
    /// `vka_draw_prof`: the timed draws' mean per phase, empty unless every draw is timed (`all`,
    /// which this game never sets). `pushes`: the pushes skipped and made, zeroed when said.
    pub fn prof_line(&mut self, all: bool, draws: f64, tick_us: f64, pushes: &mut [u64; 2]) -> String {
        let d = take(&self.times, &mut self.prof_last);
        if !all || draws <= 0.0 || d.n == 0 {
            return String::new();
        }
        let us = tick_us / d.n as f64;
        let mut b = String::new();
        for (i, name) in PHASES.iter().enumerate() {
            b.push_str(&format!("{}{name} {:.2}", if i > 0 { ", " } else { "" }, d.pt[i] as f64 * us));
        }
        let sum = pushes[0].wrapping_add(pushes[1]);
        let pct = if sum != 0 { 100.0 * pushes[0] as f64 / sum as f64 } else { 0.0 };
        b.push_str(&format!("; pushes {pct:.0}% skipped as the last one"));
        *pushes = [0, 0];
        let ps = |i: usize| d.ps[i] as f64 * us;
        b.push_str(&format!(
            "; sets: walk {:.2}, writes {:.2} (driver segments {:.2}, {:.1} images {:.2}), push {:.2}",
            ps(0),
            ps(1),
            ps(3),
            d.ps[5] as f64 / d.n as f64,
            ps(4),
            ps(2)
        ));
        b
    }

    /// `vka_draw_pace`: the line and the mean whole time of a draw in µs (0: none timed).
    pub fn pace_line(&mut self, all: bool, now: Shares, tick_us: f64) -> (String, f64) {
        let d = take(&self.times, &mut self.pace_last);
        let l = self.shares_last;
        let v: [u64; 4] = std::array::from_fn(|i| now.vin[i].wrapping_sub(l.vin[i]));
        let [dh, dm, ds]: [u64; 3] = std::array::from_fn(|i| now.drv[i].wrapping_sub(l.drv[i]));
        self.shares_last = now;
        let [vk, vb, bk, bb] = v;
        let mut b = String::new();
        let mut draw_us = 0.0;
        if d.n != 0 {
            let us = tick_us / d.n as f64;
            draw_us = d.tot as f64 * us;
            b.push_str(&format!("draw path {draw_us:.2} us a draw (1 in {} timed:", if all { 1 } else { PROF_EVERY }));
            for (i, name) in PHASES.iter().enumerate() {
                b.push_str(&format!(" {name} {:.2}{}", d.pt[i] as f64 * us, if i < 7 { "," } else { "" }));
            }
            let ps = |i: usize| d.ps[i] as f64 * us;
            b.push_str(&format!(
                "; sets: walk {:.2}, writes {:.2} ({:.1} images {:.2}, driver segments {:.2}), push {:.2})",
                ps(0),
                ps(1),
                d.ps[5] as f64 / d.n as f64,
                ps(4),
                ps(3),
                ps(2)
            ));
        }
        let pct = |a: u64, all: u64| if all != 0 { 100.0 * a as f64 / all as f64 } else { 0.0 };
        b.push_str(&format!(
            "{}vertex input kept {:.0} % (DM_VK_VIN_SKIP), vertex buffers kept {:.0} %, driver segments {:.0} % by their inputs (DM_VK_DRV_STAMP) of {:.0} % bound again",
            if b.is_empty() { "" } else { "; " },
            pct(vk, vk.wrapping_add(vb)),
            pct(bk, bk.wrapping_add(bb)),
            pct(ds, dh),
            pct(dh, dh.wrapping_add(dm))
        ));
        (b, draw_us)
    }
}

/// `vka_draw_stats`: draws, skipped, dispatches, pipelines (never counted here).
pub fn draw_stats() -> (u64, u64, u64, u64) {
    let (draws, skipped, dispatches) = COUNTS.stats();
    (draws, skipped, dispatches, 0)
}

/// `vka_draw_unplaced`.
pub fn unplaced_line() -> String {
    COUNTS.text()
}

/// `vka_draw_skips`: the device-caused skips, the work done and every other skip.
pub fn skips() -> ([u64; SKS_N], u64, u64) {
    COUNTS.skips()
}

/// `vka_draw_warm_skips`.
pub fn warm_skips() -> u64 {
    COUNTS.warm_skips()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times() -> Times {
        Times { pt: [100, 200, 300, 400, 500, 600, 700, 800, 9], ps: [10, 20, 30, 40, 50, 6], n: 2, tot: 3600 }
    }

    #[test]
    fn the_prof_line_needs_every_draw_timed() {
        let mut s = State::default();
        let mut p = [3, 1];
        s.times = times();
        assert_eq!(s.prof_line(false, 10.0, 1.0, &mut p), "");
        assert_eq!(p, [3, 1]);
        // the reading was taken: nothing is new
        assert_eq!(s.prof_line(true, 10.0, 1.0, &mut p), "");
        let mut s = State { times: times(), ..State::default() };
        assert_eq!(s.prof_line(true, 0.0, 1.0, &mut p), "");
        let mut s = State { times: times(), ..State::default() };
        assert_eq!(
            s.prof_line(true, 10.0, 1.0, &mut p),
            "resolve 50.00, layout 100.00, images+pass+key 150.00, vertex input 200.00, pipeline 250.00, sets 300.00, vertex buffers+dynamic 350.00, draw 400.00\
             ; pushes 75% skipped as the last one; sets: walk 5.00, writes 10.00 (driver segments 20.00, 3.0 images 25.00), push 15.00"
        );
        assert_eq!(p, [0, 0]);
    }

    #[test]
    fn the_pace_line_says_the_timed_draws_and_the_shares_since_the_last() {
        let mut s = State::default();
        let (b, us) = s.pace_line(false, Shares::default(), 1.0);
        assert_eq!(us, 0.0);
        assert_eq!(b, "vertex input kept 0 % (DM_VK_VIN_SKIP), vertex buffers kept 0 %, driver segments 0 % by their inputs (DM_VK_DRV_STAMP) of 0 % bound again");
        s.times = times();
        let now = Shares { vin: [3, 1, 1, 1], drv: [8, 2, 2] };
        let (b, us) = s.pace_line(false, now, 1.0);
        assert_eq!(us, 1_800.0 * 1.0);
        assert_eq!(
            b,
            "draw path 1800.00 us a draw (1 in 16 timed: resolve 50.00, layout 100.00, images+pass+key 150.00, vertex input 200.00, pipeline 250.00, sets 300.00, \
             vertex buffers+dynamic 350.00, draw 400.00; sets: walk 5.00, writes 10.00 (3.0 images 25.00, driver segments 20.00), push 15.00); \
             vertex input kept 75 % (DM_VK_VIN_SKIP), vertex buffers kept 50 %, driver segments 25 % by their inputs (DM_VK_DRV_STAMP) of 80 % bound again"
        );
        let (b, us) = s.pace_line(false, now, 1.0);
        assert_eq!((b.as_str(), us), ("vertex input kept 0 % (DM_VK_VIN_SKIP), vertex buffers kept 0 %, driver segments 0 % by their inputs (DM_VK_DRV_STAMP) of 0 % bound again", 0.0));
    }

    #[test]
    fn the_readers_are_the_counters() {
        // the process's counters only grow
        let (d0, s0, x0, _) = draw_stats();
        COUNTS.draw();
        COUNTS.skip();
        COUNTS.skip_warm();
        COUNTS.unplaced(super::super::unplaced::Kind::Index, 1);
        let (d, s, x, p) = draw_stats();
        assert!(d > d0 && s > s0 && x >= x0 && p == 0);
        assert!(warm_skips() >= 1);
        assert!(skips().1 >= 1);
    }
}
