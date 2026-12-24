//! The frame statistics: the frame counter, the timing rings, the summary every 300 frames
//! and the long-frame record.
//!
//! Other programs read the summary's lines, so their words and their formats are the C's. The rings and
//! the arithmetic are pure ([`Ring`], [`summary`], [`long_frame_line`]) so a test can check a line
//! character by character; [`tsummary`] is the thin live half that logs them.
//!
//! Not ported, and why: `power_line` (task_power_info has no Android counterpart), the thermal ring
//! `g_hr` (nothing reads it once `power_line` is gone), `thread_selfcounts` (no counters on Android:
//! instructions and cycles read 0, so the "translation detail" line never prints) and `trow` / `srow` /
//! `dump_frame`'s file (DM_NVN_TSV and DM_SLOWFRAME are not set for this game).

use crate::gfx::nvn::mtl;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The summary window: frames between two summaries, and the ring's length.
pub const TWIN: usize = 300;
/// The long-frame ring's length.
pub const LFN: usize = 16;
/// The four timing rings' names, as the C's `g_tname`.
pub const TNAMES: [&str; 4] = ["frame time", "frame work", "NVN submit+present", "GPU"];

/// `g_frame`: the frames presented so far. Written only by [`frame_tick`], on the thread that presents.
static FRAME: AtomicU64 = AtomicU64::new(0);

/// `dm_nvn_frame_count`: the frames presented so far.
#[unsafe(no_mangle)]
pub extern "C" fn dm_nvn_frame_count() -> u64 {
    FRAME.load(Relaxed)
}

/// `dump_frame`'s count and the crash watchdog's note of progress.
pub fn frame_tick() {
    FRAME.fetch_add(1, Relaxed);
    mtl::guest_frame_tick();
}

/// `g_acq_wait_ns` and `g_pq_wait_ns`: the acquire's pacing wait and the present queue's return, summed
/// over the frames. Written by the acquire thread, read and cleared by the present.
pub static ACQ_WAIT_NS: AtomicU64 = AtomicU64::new(0);
pub static PQ_WAIT_NS: AtomicU64 = AtomicU64::new(0);

/// `g_nvn_ns`: the host time spent in submit and present this frame.
pub static NVN_NS: AtomicU64 = AtomicU64::new(0);
/// The CPU time spent in submits since the start.
pub static CUM_SUB_CPU_NS: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- the rings ----

/// One timing ring: up to [`TWIN`] samples of one of the four kinds.
#[derive(Clone)]
pub struct Ring {
    v: Vec<f64>,
    n: u32,
}

impl Ring {
    pub fn new() -> Ring {
        Ring { v: vec![0.0; TWIN], n: 0 }
    }
    /// `tpush`: the next sample, at `n % TWIN`.
    pub fn push(&mut self, v: f64) {
        let i = (self.n as usize) % TWIN;
        self.v[i] = v;
        self.n = self.n.wrapping_add(1);
    }
    /// How many samples the summary takes: the whole ring once it is full.
    pub fn count(&self) -> usize {
        (self.n as usize).min(TWIN)
    }
    /// The samples in ring order, for the summary to sort.
    pub fn samples(&self) -> Vec<f64> {
        self.v[..self.count()].to_vec()
    }
    pub fn clear(&mut self) {
        self.n = 0;
    }
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

/// `lf_rec`: one frame's record, kept for 16 frames until its GPU time has arrived.
#[derive(Clone, Default)]
pub struct LfRec {
    pub f: u64,
    pub fr: f64,
    pub nv: f64,
    pub t_s: f64,
    pub make_ms: f64,
    pub up_mb: f64,
    pub up_ms: f64,
    pub pso: u32,
    pub lib: u32,
    pub up: u32,
    pub rup: u32,
    pub hy: u32,
    /// `lf_attr`: where the frame's time went.
    pub ex: String,
}

/// Everything the summary and the long-frame line read, under [`STATES`] one at a time.
#[derive(Clone)]
pub struct Stats {
    pub tw: [Ring; 4],
    /// The present intervals in ms: -1 dropped by the system, 0 no reading.
    pub pres_iv: Vec<f64>,
    /// How long each of those frames should have stayed on screen.
    pub pres_exp: Vec<f64>,
    pub presn: u32,
    /// The hold (60 Hz vsyncs) each of the last 16 presents was given.
    pub hold_ring: [u8; 16],
    /// The ticket of each of the last 16 presents; 0: that present showed nothing.
    pub pres_tk: [u64; 16],
    /// The two sliding means of the long-frame rule.
    pub ef: f64,
    pub eg: f64,
    /// The pacer's period on the host's clock and the one it used at the last present.
    pub pace_nominal: u64,
    pub pace_tick: u64,
    /// The translation line's previous readings.
    pub tr: Trans,
}

/// The translation summary's previous readings: the submits' CPU time, the draws and the frame.
#[derive(Clone, Copy, Default)]
pub struct Trans {
    pub cpu: u64,
    pub draws: u64,
    pub frame: u64,
}

impl Stats {
    pub fn new() -> Stats {
        Stats {
            tw: [Ring::new(), Ring::new(), Ring::new(), Ring::new()],
            pres_iv: vec![0.0; TWIN],
            pres_exp: vec![0.0; TWIN],
            presn: 0,
            hold_ring: [0; 16],
            pres_tk: [0; 16],
            ef: 16.7,
            eg: 8.0,
            pace_nominal: 0,
            pace_tick: 0,
            tr: Trans::default(),
        }
    }

    /// `pres_expect_ms`: the interval between presents n - 1 and n shows frame n - 1, held for the larger
    /// of its own presents' holds and one frame period of the target.
    pub fn pres_expect_ms(&self, n: u64) -> f64 {
        let a = self.hold_ring[(n % 16) as usize];
        let b = self.hold_ring[((n - 1) % 16) as usize];
        let k = a.max(b);
        let held = f64::from(if k != 0 { k } else { 1 }) * 1000.0 / 60.0;
        let tgt = 1000.0 / f64::from(mtl::fps_target());
        if held > tgt { held } else { tgt }
    }

    /// Records one present's on-screen interval, 8 presents after it.
    pub fn record_present(&mut self, n: u64, iv: f64) {
        let i = (self.presn as usize) % TWIN;
        self.pres_exp[i] = self.pres_expect_ms(n);
        self.pres_iv[i] = iv;
        self.presn = self.presn.wrapping_add(1);
    }
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

static STATES: OnceLock<Mutex<Stats>> = OnceLock::new();

/// `tpush`: one sample of timing ring `k`.
pub fn tw_push(k: usize, v: f64) {
    lock(state_ref()).tw[k].push(v);
}

fn state_ref() -> &'static Mutex<Stats> {
    STATES.get_or_init(|| Mutex::new(Stats::new()))
}

/// The shared statistics, as the C's statics.
pub fn state() -> MutexGuard<'static, Stats> {
    lock(state_ref())
}

/// Forgets what a test left in the shared statistics.
#[cfg(test)]
pub fn reset() {
    *lock(state_ref()) = Stats::new();
}

// ---- the summary's lines ----

/// C's `snprintf` into a buffer of `max` bytes: at most `max - 1` bytes of text.
fn cut(s: &str, max: usize) -> String {
    let mut n = s.len().min(max.saturating_sub(1));
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s[..n].to_string()
}

/// The bytes up to the first NUL of a buffer C filled.
fn nul_str(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

/// The four timing lines of [`tsummary`], as one string appended to the log line.
pub fn timing_lines(s: &Stats) -> String {
    let mut line = String::new();
    for k in 0..4 {
        let mut v = s.tw[k].samples();
        if v.is_empty() {
            continue;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        line += &format!(
            " {} p50 {:.2} / p95 {:.2} / max {:.2} ms ({n} frames);",
            TNAMES[k],
            v[n / 2],
            v[((n * 95) / 100).min(n - 1)],
            v[n - 1]
        );
    }
    line
}

/// The frame interval line: how many frames of this window ran longer than one frame period, and p99.
pub fn frame_interval_line(s: &Stats, tgt: f64) -> Option<String> {
    let mut v = s.tw[0].samples();
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    let over = v.iter().filter(|&&x| x > tgt).count() as u32;
    Some(format!(
        ">{:.1}ms {over} / {n} frames, p99 {:.2} ms",
        tgt,
        v[((n * 99) / 100).min(n - 1)]
    ))
}

/// The on-screen present line's counts: dropped and discarded frames, and p99.
///
/// A frame counts as dropped when it stayed on screen longer than its hold by 1.5, or was discarded. With
/// the host's frame limiter the hold would call every frame under 60 fps dropped, so there a frame is
/// dropped when it took 1.5 times the longer of the limiter's period and this window's median.
pub fn on_screen(s: &Stats, limit: c_int) -> (u32, u32, u32, f64) {
    let n = (s.presn as usize).min(TWIN);
    let mut v: Vec<f64> = Vec::with_capacity(n);
    let mut drop = 0u32;
    let mut discard = 0u32;
    for i in 0..n {
        let x = s.pres_iv[i];
        if x < 0.0 {
            drop += 1;
            discard += 1;
        } else if x > 0.0 {
            v.push(x);
            drop += u32::from(x > s.pres_exp[i] * 1.5);
        }
    }
    let k = v.len();
    if limit > 0 && k != 0 {
        let mut m = v.clone();
        m.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let e = (m[k / 2]).max(1000.0 / f64::from(limit));
        drop = discard;
        for i in 0..k {
            drop += u32::from(v[i] > e * 1.5);
        }
    }
    let p99 = if k != 0 {
        let mut v = v;
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v[((k * 99) / 100).min(k - 1)]
    } else {
        0.0
    };
    (k as u32, drop, discard, p99)
}

/// The translation line: the submits' CPU time and the draws per frame since the last one. (The C's
/// instruction counts had no source on Android and read 0; its second line needed them and never printed.)
pub fn translation_line(frame: u64, s: &mut Stats, cpu: u64, draws: u64) -> Option<String> {
    let was = std::mem::replace(&mut s.tr, Trans { cpu, draws, frame });
    if was.frame == 0 || frame <= was.frame || draws <= was.draws {
        return None;
    }
    let n = (frame - was.frame) as f64;
    Some(format!("submit per frame CPU {:.3} ms, {:.0} draws per frame", cpu.wrapping_sub(was.cpu) as f64 / 1e6 / n, (draws - was.draws) as f64 / n))
}

/// The long-frame line of frame `f`, when it is long enough to be worth a line.
///
/// "Long" is relative to recent conditions: at a steady 30 fps every frame is over 20 ms, and those are
/// not long frames. The two sliding means are moved by every judged frame, capped at three times
/// themselves, and a frame has to be 40 % (whole) or 30 % (GPU) above its own mean.
pub fn long_frame_line(r: &LfRec, s: &mut Stats, gpu: f64, f: u64) -> Option<String> {
    if r.f != f {
        return None;
    }
    let lf = r.fr > 20.0 && r.fr > 1.4 * s.ef;
    let lg = gpu > 16.7 && gpu > 1.3 * s.eg;
    s.ef += (r.fr.min(3.0 * s.ef) - s.ef) / 16.0;
    s.eg += (gpu.min(3.0 * s.eg) - s.eg) / 16.0;
    if f == 0 || !(lf || lg) {
        return None;
    }
    let mut gx = [0u8; 360];
    mtl::gpu_extra(r.f, gx.as_mut_ptr().cast(), gx.len());
    let gx = nul_str(&gx);
    Some(format!(
        "frame {} ({:.2} s) whole frame {:.1} ms, submit+present {:.1} ms, GPU {:.1} ms{gx}; new pipelines {} + shader libraries {}, {:.1} ms in all; texture uploads {} first + {} re-uploads, {:.1} MB / {:.1} ms; draws with a hybrid pipeline {}{}",
        r.f, r.t_s, r.fr, r.nv, gpu, r.pso, r.lib, r.make_ms, r.up, r.rup, r.up_mb, r.up_ms, r.hy, r.ex
    ))
}

/// `tsummary`: the lines every 300 frames, in the C's order.
pub fn tsummary(frame: u64) {
    // What the lines need from elsewhere is read first: no call is made with the statistics' lock held.
    let pl = mtl::pso_line();
    let tgt = 1000.0 / f64::from(mtl::fps_target());
    let limit = mtl::fps_limit_get();
    let draws = mtl::draws();
    let s = {
        let mut g = state();
        let s = g.clone();
        g.presn = 0;
        g.tw.iter_mut().for_each(Ring::clear);
        s
    };
    crate::log!("[nvn] timing up to frame {frame}:{}", cut(&timing_lines(&s), 1024));
    crate::log!("[nvn] pipelines up to frame {frame}: {pl}");
    if let Some(l) = frame_interval_line(&s, tgt) {
        crate::log!("[nvn] frame interval up to frame {frame}: {l}");
    }
    let (k, drop, discard, p99) = on_screen(&s, limit);
    if k != 0 {
        let foot = mtl::footprint_bytes();
        let fp = if foot >= 0 { foot as f64 / 1_048_576.0 } else { -1.0 };
        crate::log!("[nvn] on-screen up to frame {frame}: {} frames, dropped {drop} (discarded {discard}), p99 {p99:.2} ms; footprint {fp:.0} MiB", k + discard);
    }
    mtl::panel_line(frame, &s.pres_iv[..(s.presn as usize).min(TWIN)], s.pace_nominal, s.pace_tick);
    let line = translation_line(frame, &mut state(), CUM_SUB_CPU_NS.load(Relaxed), draws);
    if let Some(l) = line {
        crate::log!("[nvn] translation up to frame {frame}: {l}");
    }
    let (up, re) = mtl::pkg_stats();
    let (fa, pr) = mtl::dirty_stats();
    let cpu_tex = mtl::cpu_tex_count();
    let (mpf, mpe) = mtl::dirty_mp_fail();
    crate::log!(
        "[nvn] packaged textures: first uploads {up}, re-uploads on pool content change {re}; write-protection faults {fa}, pages unprotected before host writes {pr}; CPU-written textures alive {cpu_tex}; mprotect failures {mpf} (last errno {mpe})"
    );
    mtl::tex_follow_line(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_counter_counts_every_tick() {
        reset();
        let before = dm_nvn_frame_count();
        frame_tick();
        assert_eq!(dm_nvn_frame_count(), before + 1);
    }

    #[test]
    fn a_ring_holds_three_hundred_and_then_overwrites() {
        let mut r = Ring::new();
        for i in 0..300 {
            r.push(i as f64);
        }
        assert_eq!(r.count(), TWIN);
        assert_eq!(r.samples()[0], 0.0);
        r.push(999.0);
        // The 301st lands on slot 0, as `g_tn[k]++ % TWIN` does.
        assert_eq!(r.samples()[0], 999.0);
        assert_eq!(r.count(), TWIN);
    }

    #[test]
    fn the_expectation_is_the_larger_hold_or_one_frame_of_the_target() {
        mtl::set_fps_target(60);
        let mut s = Stats::new();
        // No hold at all: one frame period of the target.
        assert!((s.pres_expect_ms(1) - 1000.0 / 60.0).abs() < 1e-9);
        // One vsync held: still the target at 60 fps.
        s.hold_ring[1] = 1;
        assert!((s.pres_expect_ms(1) - 1000.0 / 60.0).abs() < 1e-9);
        // Two vsyncs held: twice the frame period.
        s.hold_ring[1] = 2;
        assert!((s.pres_expect_ms(1) - 2000.0 / 60.0).abs() < 1e-9);
        // The larger of the two presents' holds decides.
        s.hold_ring[0] = 3;
        assert!((s.pres_expect_ms(1) - 3000.0 / 60.0).abs() < 1e-9);
        // At a 30 fps target the floor is 33.3 ms.
        mtl::set_fps_target(30);
        s.hold_ring[0] = 0;
        s.hold_ring[1] = 0;
        assert!((s.pres_expect_ms(1) - 1000.0 / 30.0).abs() < 1e-9);
        mtl::set_fps_target(60);
    }

    #[test]
    fn the_timing_line_is_the_c_words() {
        let mut s = Stats::new();
        for v in [10.0, 20.0, 30.0] {
            s.tw[0].push(v);
        }
        for v in [1.0, 2.0] {
            s.tw[2].push(v);
        }
        assert_eq!(
            timing_lines(&s),
            " frame time p50 20.00 / p95 30.00 / max 30.00 ms (3 frames); NVN submit+present p50 2.00 / p95 2.00 / max 2.00 ms (2 frames);"
        );
    }

    #[test]
    fn the_frame_interval_line_counts_the_frames_over_the_target() {
        let mut s = Stats::new();
        for v in [10.0, 20.0, 40.0] {
            s.tw[0].push(v);
        }
        assert_eq!(frame_interval_line(&s, 1000.0 / 60.0).as_deref(), Some(">16.7ms 2 / 3 frames, p99 40.00 ms"));
        assert_eq!(frame_interval_line(&s, 100.0).as_deref(), Some(">100.0ms 0 / 3 frames, p99 40.00 ms"));
    }

    #[test]
    fn a_discarded_present_counts_as_dropped_and_discarded() {
        let mut s = Stats::new();
        s.record_present(10, -1.0);
        s.record_present(11, 20.0);
        s.record_present(12, 0.0);
        // 20 ms against a 16.7 ms hold is not dropped; the discarded one is both.
        assert_eq!(on_screen(&s, 0), (1, 1, 1, 20.0));
    }

    #[test]
    fn with_a_frame_limit_the_median_or_the_limit_decides() {
        let mut s = Stats::new();
        for n in 10..14 {
            s.record_present(n, 30.0);
        }
        // No limit: 30 ms against a 16.7 ms hold is dropped every frame.
        assert_eq!(on_screen(&s, 0), (4, 4, 0, 30.0));
        // A 60 fps limit: the longer of the median (30) and 16.7 is 30, so 45 decides and none is dropped.
        assert_eq!(on_screen(&s, 60), (4, 0, 0, 30.0));
    }

    #[test]
    fn the_long_frame_line_is_the_c_words_and_moves_its_means() {
        let mut s = Stats::new();
        let mut r = LfRec { f: 8, fr: 30.0, nv: 4.0, t_s: 1.5, make_ms: 0.5, up_mb: 1.0, up_ms: 0.25, pso: 2, lib: 1, up: 3, rup: 4, hy: 5, ex: String::new() };
        let line = long_frame_line(&r, &mut s, 5.0, 8).expect("a line");
        assert_eq!(
            line,
            "frame 8 (1.50 s) whole frame 30.0 ms, submit+present 4.0 ms, GPU 5.0 ms; new pipelines 2 + shader libraries 1, 0.5 ms in all; texture uploads 3 first + 4 re-uploads, 1.0 MB / 0.2 ms; draws with a hybrid pipeline 5"
        );
        // The means moved towards this frame, by a sixteenth of the gap.
        assert!((s.ef - (16.7 + (30.0 - 16.7) / 16.0)).abs() < 1e-9);
        assert!((s.eg - (8.0 + (5.0 - 8.0) / 16.0)).abs() < 1e-9);
        // A frame that is not long enough gives no line, and still moves the means.
        r.fr = 18.0;
        r.f = 9;
        assert!(long_frame_line(&r, &mut s, 5.0, 9).is_none());
        // A record of another frame is not judged at all.
        r.f = 10;
        assert!(long_frame_line(&r, &mut s, 5.0, 9).is_none());
    }

    #[test]
    fn a_frame_under_the_sliding_mean_is_not_long() {
        let mut s = Stats::new();
        // Steady at 30 fps: the first frame is 40 % above the 16.7 ms mean and gets a line, and the mean
        // then rises towards it, so the frames after it are not long.
        let mut r = LfRec { f: 8, fr: 30.0, ..Default::default() };
        assert!(long_frame_line(&r, &mut s, 8.0, r.f).is_some());
        // The mean rises towards 30 by a sixteenth of the gap each frame; once it is above 30 / 1.4 the
        // frames of 30 ms are no longer long.
        for _ in 0..10 {
            long_frame_line(&r, &mut s, 8.0, r.f);
        }
        for _ in 0..10 {
            assert!(long_frame_line(&r, &mut s, 8.0, r.f).is_none());
        }
        // One frame far above it is.
        r.fr = 60.0;
        assert!(long_frame_line(&r, &mut s, 8.0, r.f).is_some());
    }

    #[test]
    fn the_translation_line_needs_a_frame_and_new_draws() {
        let mut s = Stats::new();
        // The first summary has no previous frame to compare with.
        assert!(translation_line(300, &mut s, 2_000_000, 10).is_none());
        let l = translation_line(600, &mut s, 5_000_000, 3010).expect("a line");
        assert_eq!(l, "submit per frame CPU 0.010 ms, 10 draws per frame");
        // No new draws since: nothing to say.
        assert!(translation_line(900, &mut s, 5_000_000, 3010).is_none());
    }
}