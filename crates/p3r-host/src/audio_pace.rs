//! The audio renderer's output follows the game's pace, within 1 %.
//!
//! A game that counts frames runs its timeline at the panel's rate while its sound plays in real time,
//! so a panel a little under 60 Hz lets the timeline fall behind. The renderer's output takes back the
//! inaudible part: a windowed-sinc resampler at a tempo of 0.99 to 1.
//!
//! - game time: each presented frame adds the step the game takes for it;
//! - the pace: game time over real time, over the last 0.5 s;
//! - the lead: sound consumed by the first renderer less game time, summed while the pace is the game's.
//!   A load, a pause, no frame for 250 ms or a pace outside 0.45 to 1.05 is not the game's: the game
//!   shows no timeline then, and the lead starts again at 0.
//!
//! The tempo is the pace less the lead taken back over 2 s, kept within 0.99 to 1 and moved at most
//! 0.3 a second.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

const RATE: f64 = 48000.0;
/// (real, game) time samples, one every 50 ms: a 0.5 s window.
const HISTORY: usize = 11;
const SAMPLE_NS: u64 = 50_000_000;
const STALE_NS: u64 = 250_000_000;
const PACE: (f64, f64) = (0.45, 1.05);
const PACE_TARGET: (f64, f64) = (0.5, 1.03);
/// The resampler's share of a tempo: the pitch moves with it.
const LOWEST_TEMPO: f64 = 0.99;
const TAKE_BACK_S: f64 = 2.0;
/// A lead this large is not drift.
const LEAD_RESET_NS: f64 = 400_000_000.0;
const SLEW_PER_S: f64 = 0.30;

static GAME_NS: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_NS: AtomicU64 = AtomicU64::new(0);

/// One presented frame, at `now_ns`, that advances the game by `step_ns`.
pub fn frame(now_ns: u64, step_ns: u64) {
    GAME_NS.fetch_add(step_ns, Relaxed);
    LAST_FRAME_NS.store(now_ns, Relaxed);
}

/// What the tempo is measured from. Shared by the renderers.
pub struct Tempo {
    history: [(u64, u64); HISTORY],
    filled: usize,
    at: usize,
    last_sample: u64,
    last_step: u64,
    last_game: u64,
    tempo: f64,
    lead_ns: f64,
}

impl Default for Tempo {
    fn default() -> Self {
        Self::new()
    }
}

impl Tempo {
    pub const fn new() -> Self {
        Tempo { history: [(0, 0); HISTORY], filled: 0, at: 0, last_sample: 0, last_step: 0, last_game: 0, tempo: 1.0, lead_ns: 0.0 }
    }

    /// The tempo at `now`. `game` and `last_frame` are the frames' clocks; `consumed_ns` is the sound
    /// the calling renderer just made; `first` for the first renderer, which carries the lead.
    pub fn step(&mut self, now: u64, game: u64, last_frame: u64, consumed_ns: f64, first: bool) -> f64 {
        if self.last_step == 0 {
            self.last_step = now;
            self.last_game = game;
        }
        if now.wrapping_sub(self.last_sample) >= SAMPLE_NS {
            self.last_sample = now;
            self.history[self.at] = (now, game);
            self.at = (self.at + 1) % HISTORY;
            self.filled = (self.filled + 1).min(HISTORY);
        }
        let mut pace = None;
        if self.filled == HISTORY && last_frame != 0 && now.wrapping_sub(last_frame) < STALE_NS {
            let newest = self.history[(self.at + HISTORY - 1) % HISTORY];
            let oldest = self.history[self.at];
            let (real, game) = (newest.0.wrapping_sub(oldest.0), newest.1.wrapping_sub(oldest.1));
            let q = if real == 0 { 1.0 } else { game as f64 / real as f64 };
            pace = (q >= PACE.0 && q <= PACE.1).then_some(q);
        }
        if first {
            if pace.is_some() {
                self.lead_ns += consumed_ns - game.wrapping_sub(self.last_game) as f64;
                if self.lead_ns.abs() > LEAD_RESET_NS {
                    self.lead_ns = 0.0;
                }
            } else {
                self.lead_ns = 0.0;
            }
            self.last_game = game;
        }
        // The lead is taken back at most 5 % off the game's pace.
        let target = pace.map_or(1.0, |q| (q - (self.lead_ns / (TAKE_BACK_S * 1e9)).clamp(-0.05, 0.05)).clamp(PACE_TARGET.0, PACE_TARGET.1));
        let target = target.clamp(LOWEST_TEMPO, 1.0);
        let dt = (now.wrapping_sub(self.last_step) as f64 / 1e9).min(0.1);
        self.last_step = now;
        let step = SLEW_PER_S * dt;
        self.tempo = if self.tempo < target { (self.tempo + step).min(target) } else { (self.tempo - step).max(target) };
        self.tempo
    }
}

const TAPS: usize = 16;
const HALF: usize = TAPS / 2;
const PHASES: usize = 512;
const INPUT: usize = 8192;

type Taps = Vec<[f32; TAPS]>;

fn bessel_i0(x: f64) -> f64 {
    let (mut s, mut t) = (1.0f64, 1.0f64);
    for k in 1..30 {
        let a = x / f64::from(2 * k);
        t *= a * a;
        s += t;
    }
    s
}

/// Kaiser-windowed sinc, unity gain at DC in every phase. Built once, on the heap.
fn taps() -> &'static Taps {
    static T: OnceLock<Taps> = OnceLock::new();
    T.get_or_init(|| {
        let beta = 7.0f64;
        let pi = std::f64::consts::PI;
        (0..=PHASES)
            .map(|p| {
                let frac = p as f64 / PHASES as f64;
                let mut sum = 0.0f64;
                let mut h = [0f64; TAPS];
                for (j, hj) in h.iter_mut().enumerate() {
                    // Tap j reads the frame at floor(pos) + j - (HALF - 1).
                    let t = (j as f64 - (HALF - 1) as f64) - frac;
                    let u = t / HALF as f64;
                    let s = if t.abs() < 1e-9 { 1.0 } else { (pi * t).sin() / (pi * t) };
                    let w = if u.abs() >= 1.0 { 0.0 } else { bessel_i0(beta * (-u).mul_add(u, 1.0).sqrt()) / bessel_i0(beta) };
                    *hj = s * w;
                    sum += *hj;
                }
                std::array::from_fn(|j| (h[j] / sum) as f32)
            })
            .collect()
    })
}

/// One renderer's resampler. Its ratio of 1 passes frames untouched until it first stretches.
pub struct Resampler {
    x: [Vec<f32>; 2],
    len: usize,
    active: bool,
    pos: f64,
    /// The last frames passed untouched, for a seamless start.
    tail: [[i16; 2]; TAPS],
    ntail: usize,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new()
    }
}

fn s16(v: f32) -> i16 {
    v.round_ties_even().clamp(-32768.0, 32767.0) as i16
}

impl Resampler {
    pub fn new() -> Self {
        taps();
        Resampler { x: [vec![0.0; INPUT], vec![0.0; INPUT]], len: 0, active: false, pos: 0.0, tail: [[0; 2]; TAPS], ntail: 0 }
    }

    /// `buf` holds `n` stereo frames and has room for more; `ratio` is input frames per output frame.
    /// Returns the frames now in `buf`.
    pub fn run(&mut self, buf: &mut [[i16; 2]], mut n: usize, ratio: f64) -> usize {
        if !self.active {
            if ratio == 1.0 || n > INPUT - TAPS * 2 {
                if n >= TAPS {
                    self.tail.copy_from_slice(&buf[n - TAPS..n]);
                    self.ntail = TAPS;
                } else {
                    let keep = if self.ntail + n > TAPS { TAPS - n } else { self.ntail };
                    self.tail.copy_within(self.ntail - keep..self.ntail, 0);
                    self.tail[keep..keep + n].copy_from_slice(&buf[..n]);
                    self.ntail = keep + n;
                }
                return n;
            }
            // The history is the frames already played, zeros before the first ones.
            self.active = true;
            self.len = TAPS;
            for i in 0..TAPS {
                let f = (i + self.ntail).checked_sub(TAPS).map_or([0, 0], |j| self.tail[j]);
                self.x[0][i] = f32::from(f[0]);
                self.x[1][i] = f32::from(f[1]);
            }
            self.pos = TAPS as f64;
        }
        n = n.min(INPUT - self.len);
        for (i, f) in buf[..n].iter().enumerate() {
            self.x[0][self.len + i] = f32::from(f[0]);
            self.x[1][self.len + i] = f32::from(f[1]);
        }
        self.len += n;
        let h = taps();
        let mut m = 0;
        while m < buf.len() {
            let i = self.pos as usize;
            if i + HALF >= self.len {
                break;
            }
            let fp = (self.pos - i as f64) * PHASES as f64;
            let p = fp as usize;
            let f = (fp - p as f64) as f32;
            let (a, b) = (&h[p], &h[p + 1]);
            let x0 = &self.x[0][i - (HALF - 1)..][..TAPS];
            let x1 = &self.x[1][i - (HALF - 1)..][..TAPS];
            let (mut l, mut r) = (0f32, 0f32);
            for j in 0..TAPS {
                let c = f.mul_add(b[j] - a[j], a[j]);
                l = c.mul_add(x0[j], l);
                r = c.mul_add(x1[j], r);
            }
            buf[m] = [s16(l), s16(r)];
            m += 1;
            self.pos += ratio;
        }
        // Drop what no later output reads.
        let k = self.pos as usize as isize - (HALF - 1) as isize;
        if k > 0 {
            let k = k as usize;
            self.x[0].copy_within(k..self.len, 0);
            self.x[1].copy_within(k..self.len, 0);
            self.len -= k;
            self.pos -= k as f64;
        }
        m
    }
}

static TEMPO: Mutex<Tempo> = Mutex::new(Tempo::new());

/// A renderer's block of `n` frames, replaced by what to play now, at the game's pace.
pub fn follow(rs: &mut Resampler, first: bool, now: u64, buf: &mut [[i16; 2]], n: usize) -> usize {
    let consumed = n as f64 * (1e9 / RATE);
    let tempo = TEMPO.lock().unwrap_or_else(PoisonError::into_inner).step(now, GAME_NS.load(Relaxed), LAST_FRAME_NS.load(Relaxed), consumed, first);
    rs.run(buf, n, tempo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_a_ratio_of_one_frames_pass_untouched() {
        let mut rs = Resampler::new();
        let mut buf: Vec<[i16; 2]> = (0..300).map(|i| [i, -i]).collect();
        let want = buf.clone();
        assert_eq!(rs.run(&mut buf, 240, 1.0), 240);
        assert_eq!(buf, want);
    }

    #[test]
    fn a_slower_tempo_makes_more_frames_and_keeps_the_level() {
        let mut rs = Resampler::new();
        let mut total = 0;
        for i in 0..400 {
            let mut buf = vec![[1000i16, -1000]; 1024];
            let m = rs.run(&mut buf, 240, 0.99);
            total += m;
            if i > 0 {
                assert!(buf[..m].iter().all(|f| (f[0] - 1000).abs() <= 1 && (f[1] + 1000).abs() <= 1));
            }
        }
        assert!((total as f64 - 400.0 * 240.0 / 0.99).abs() < 20.0, "{total}");
    }

    #[test]
    fn the_tempo_follows_a_slow_game_within_one_percent() {
        let mut t = Tempo::new();
        let (mut now, mut game) = (1_000_000_000u64, 0u64);
        let mut tempo = 1.0;
        for _ in 0..600 {
            now += 5_000_000;
            game += 4_800_000; // 96 % of real time
            tempo = t.step(now, game, now, 5_000_000.0, true);
        }
        assert_eq!(tempo, LOWEST_TEMPO);
        // No frames: back to real time.
        for _ in 0..600 {
            now += 5_000_000;
            tempo = t.step(now, game, 1, 5_000_000.0, true);
        }
        assert_eq!(tempo, 1.0);
    }
}
