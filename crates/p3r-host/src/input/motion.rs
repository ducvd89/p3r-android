//! Motion for the six-axis sensor: the controllers' and the phone's own gyroscope and accelerometer
//! turned into orientation, the history the game reads, and the shake.
//!
//! The Switch's frame: x right, y away from the player, z up out of the face; flat at rest the
//! acceleration reads (0, 0, -1) G. Rates come in rad/s and go out in revolutions.

use super::{PLAYERS, lock};
use std::f32::consts::PI;
use std::f64::consts::PI as PI64;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};

/// `nn::hid::SixAxisSensorState`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct SixAxisState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    /// Revolutions turned about each axis.
    pub angle: [f32; 3],
    /// Rows: the controller's three axes in the world.
    pub dir: [f32; 9],
    pub attributes: u32,
    pad: u32,
}
const _: () = assert!(std::mem::size_of::<SixAxisState>() == 0x60);

#[derive(Clone, Copy)]
pub struct Motion {
    /// Controller to world; the columns are the controller's axes.
    r: [[f32; 3]; 3],
    angle: [f32; 3],
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    primed: bool,
}

fn norm(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// Gram-Schmidt on the columns.
fn orthonormalize(r: &mut [[f32; 3]; 3]) {
    let mut c = [[0.0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            c[j][i] = r[i][j];
        }
    }
    for k in 0..3 {
        for p in 0..k {
            let d = c[k][0] * c[p][0] + c[k][1] * c[p][1] + c[k][2] * c[p][2];
            for i in 0..3 {
                c[k][i] -= d * c[p][i];
            }
        }
        let mut n = norm(c[k]);
        if n < 1e-6 {
            n = 1.0;
        }
        for v in &mut c[k] {
            *v /= n;
        }
    }
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = c[j][i];
        }
    }
}

/// The player's tuning of a rotation rate: a dead zone first (with no step at its edge), then the
/// sensitivity. A phone held at a point is never still, and its tremor would move the aim.
pub fn shape(w: [f32; 3], sens: f32, dead: f32) -> [f32; 3] {
    let n = norm(w);
    let f = if n > dead && n > 0.0 { (n - dead) / n } else { 0.0 };
    w.map(|v| v * (f * sens))
}

/// How fast tilt drift is pulled back to the measured gravity.
const GAIN: f32 = 0.5;

impl Motion {
    pub const REST: Motion = Motion {
        r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        angle: [0.0; 3],
        acc: [0.0, 0.0, -1.0],
        gyro: [0.0; 3],
        primed: false,
    };

    /// One sample: acceleration in G as gravity's direction, rotation in rad/s, `dt` seconds since the
    /// last (0 for the first). The gyroscope is integrated and tilt drift pulled back toward gravity;
    /// the heading is free to drift, as on the console without a recenter.
    pub fn update(&mut self, a: [f32; 3], rot: [f32; 3], dt: f32) {
        let mut w = rot;
        if !self.primed || dt <= 0.0 || dt > 0.25 {
            // the first sample or a gap: no integration step
            if !self.primed {
                self.level(a);
                self.primed = true;
            }
        } else {
            let n = norm(a);
            // The accelerometer reads gravity plus the hand's own acceleration: the further from 1 G,
            // the less it is trusted (none at 0.9 or 1.1 G), so aiming does not pull the pitch along
            let wt = 1.0 - (n - 1.0).abs() / 0.1;
            if wt > 0.0 {
                let gm = a.map(|v| v / n);
                let gp = [-self.r[2][0], -self.r[2][1], -self.r[2][2]];
                let e = [gm[1] * gp[2] - gm[2] * gp[1], gm[2] * gp[0] - gm[0] * gp[2], gm[0] * gp[1] - gm[1] * gp[0]];
                for i in 0..3 {
                    w[i] += GAIN * wt * e[i];
                }
            }
            let th = norm(w) * dt;
            if th > 1e-9 {
                self.turn(w.map(|v| v * dt / th), th);
            }
        }
        // the reported rate is the gyroscope's own, without the tilt correction
        for i in 0..3 {
            self.gyro[i] = rot[i] * (1.0 / (2.0 * PI));
            self.acc[i] = a[i];
            if dt > 0.0 && dt <= 0.25 {
                self.angle[i] += self.gyro[i] * dt;
            }
        }
    }

    /// Starts level with the measured gravity, facing forward.
    fn level(&mut self, a: [f32; 3]) {
        let n = norm(a);
        if !(n > 0.5 && n < 1.5) {
            return;
        }
        let z = a.map(|v| -v / n);
        // An upright phone has gravity along y: another heading reference then
        let y0: [f32; 3] = if z[1].abs() > 0.99 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let d = y0[0] * z[0] + y0[1] * z[1] + y0[2] * z[2];
        let mut y = [y0[0] - d * z[0], y0[1] - d * z[1], y0[2] - d * z[2]];
        let yn = norm(y);
        if yn > 1e-3 {
            y = y.map(|v| v / yn);
            let x = [y[1] * z[2] - y[2] * z[1], y[2] * z[0] - y[0] * z[2], y[0] * z[1] - y[1] * z[0]];
            self.r = [x, y, z];
        }
    }

    /// Turns by `th` radians about the unit axis `u` of the controller.
    fn turn(&mut self, u: [f32; 3], th: f32) {
        let (c, sn) = (th.cos(), th.sin());
        let v = 1.0 - c;
        let e = [
            [c + u[0] * u[0] * v, u[0] * u[1] * v - u[2] * sn, u[0] * u[2] * v + u[1] * sn],
            [u[1] * u[0] * v + u[2] * sn, c + u[1] * u[1] * v, u[1] * u[2] * v - u[0] * sn],
            [u[2] * u[0] * v - u[1] * sn, u[2] * u[1] * v + u[0] * sn, c + u[2] * u[2] * v],
        ];
        let r = self.r;
        for i in 0..3 {
            for j in 0..3 {
                self.r[i][j] = r[i][0] * e[0][j] + r[i][1] * e[1][j] + r[i][2] * e[2][j];
            }
        }
        orthonormalize(&mut self.r);
    }

    fn state(&self, sampling: i64) -> SixAxisState {
        let mut s = SixAxisState {
            delta_ns: PERIOD_NS as i64,
            sampling,
            acc: self.acc,
            gyro: self.gyro,
            angle: self.angle,
            attributes: 1,
            ..Default::default()
        };
        for i in 0..3 {
            for j in 0..3 {
                s.dir[3 * i + j] = self.r[j][i];
            }
        }
        s
    }
}

// ---- the shake of the six-axis sensor ----

const SHAKE_HZ: f64 = 6.0;
const SHAKE_CYCLE_NS: u64 = (1e9 / SHAKE_HZ) as u64;
const SHAKE_G: f64 = 3.0;
const SHAKE_REV: f64 = 1.5;

/// Side-to-side shaking while the SHAKE bit is held, in whole cycles on the guest clock, so the
/// controller always comes back to rest: a tap of one frame is still one whole shake.
pub struct Shake {
    t0: AtomicU64,
    /// u64::MAX while held.
    end: AtomicU64,
    held: AtomicU32,
}

impl Shake {
    pub const fn new() -> Self {
        Shake { t0: AtomicU64::new(0), end: AtomicU64::new(0), held: AtomicU32::new(0) }
    }

    pub fn note(&self, on: bool, t: u64) {
        if self.held.swap(u32::from(on), SeqCst) == u32::from(on) {
            return;
        }
        if on {
            if t >= self.end.load(SeqCst) {
                self.t0.store(t, SeqCst);
            }
            self.end.store(u64::MAX, SeqCst);
        } else {
            let t0 = self.t0.load(SeqCst);
            self.end.store(t0 + (t.wrapping_sub(t0) / SHAKE_CYCLE_NS + 1) * SHAKE_CYCLE_NS, SeqCst);
        }
    }

    pub fn shaking(&self, t: u64) -> bool {
        t >= self.t0.load(SeqCst) && t < self.end.load(SeqCst)
    }

    fn phase(&self, t: u64) -> f64 {
        2.0 * PI64 * SHAKE_HZ * (t - self.t0.load(SeqCst)) as f64 / 1e9
    }
}

impl Default for Shake {
    fn default() -> Self {
        Self::new()
    }
}

// ---- live sources ----

/// The sensor's 200 Hz.
pub const PERIOD_NS: u64 = 5_000_000;
const STALE_NS: u64 = 300_000_000;
const HISTORY: usize = 64;

struct Live {
    st: Motion,
    /// The newest sample's own time, and when it arrived: arrival says whether the source is fresh,
    /// the sample times what to integrate. 0: nothing.
    last_ns: u64,
    received_ns: u64,
    hist: [(Motion, u64); HISTORY],
    w: usize,
    n: usize,
}

impl Live {
    const EMPTY: Live = Live { st: Motion::REST, last_ns: 0, received_ns: 0, hist: [(Motion::REST, 0); HISTORY], w: 0, n: 0 };

    fn fresh(&self, now: u64) -> bool {
        self.last_ns != 0 && now.saturating_sub(self.received_ns) <= STALE_NS
    }

    fn feed(&mut self, a: [f32; 3], rot: [f32; 3], sens: f32, dead: f32, t: u64, now: u64) {
        if self.last_ns == 0 || now.saturating_sub(self.received_ns) > STALE_NS {
            (self.st, self.last_ns, self.n) = (Motion::REST, 0, 0);
        }
        if self.last_ns != 0 && t <= self.last_ns {
            return;
        }
        let dt = if self.last_ns != 0 { ((t - self.last_ns) as f64 / 1e9) as f32 } else { 0.0 };
        self.st.update(a, shape(rot, sens, dead), dt);
        (self.last_ns, self.received_ns) = (t, now);
        self.hist[self.w % HISTORY] = (self.st, t);
        self.w = self.w.wrapping_add(1);
        self.n = (self.n + 1).min(HISTORY);
    }

    fn back(&self, k: usize) -> &(Motion, u64) {
        &self.hist[self.w.wrapping_sub(1 + k) % HISTORY]
    }
}

/// Every source of motion: one per controller, and the phone's own, which stands in for player 1 while
/// no controller's motion arrives.
pub struct Sources {
    pads: [Mutex<Live>; PLAYERS],
    phone: Mutex<Live>,
    /// The sensitivity of the phone's rotation rates, as f32 bits (a controller's are real turns).
    sens: AtomicU32,
}

impl Sources {
    pub const fn new() -> Self {
        Sources {
            pads: [const { Mutex::new(Live::EMPTY) }; PLAYERS],
            phone: Mutex::new(Live::EMPTY),
            sens: AtomicU32::new(0x3f80_0000),
        }
    }

    pub fn set_sens(&self, f: f32) {
        if f > 0.0 {
            self.sens.store(f.to_bits(), Relaxed);
        }
    }

    /// A sample of player `p`'s controller.
    pub fn pad(&self, p: usize, a: [f32; 3], rot: [f32; 3], now: u64) {
        if let Some(m) = self.pads.get(p) {
            lock(m).feed(a, rot, 1.0, 0.0, now, now);
        }
    }

    /// A sample of the phone's sensors, already in the Switch frame, taken at `t` on the host clock.
    pub fn phone(&self, a: [f32; 3], rot: [f32; 3], t: u64, now: u64) {
        let t = if t == 0 { now } else { t };
        if t > now || now - t > STALE_NS {
            return;
        }
        let sens = f32::from_bits(self.sens.load(Relaxed));
        // half a degree a second of dead zone
        lock(&self.phone).feed(a, rot, sens, 0.5 * PI / 180.0, t, now);
    }

    pub fn clear(&self, p: usize) {
        if let Some(m) = self.pads.get(p) {
            lock(m).last_ns = 0;
        }
    }

    /// The source player `p` reads: the newest fresh one of the controllers in `src` (bits), else the
    /// phone for player 1. In a one-player game a controller in another slot drives player 1's sensor
    /// too, as its buttons do.
    fn choose(&self, p: usize, src: u32, now: u64) -> Option<&Mutex<Live>> {
        let mut best: Option<(u64, &Mutex<Live>)> = None;
        for (i, m) in self.pads.iter().enumerate() {
            if src >> i & 1 == 0 {
                continue;
            }
            let l = lock(m);
            if l.fresh(now) && best.is_none_or(|(t, _)| l.last_ns > t) {
                best = Some((l.last_ns, m));
            }
        }
        best.map(|b| b.1).or_else(|| (p == 0 && lock(&self.phone).fresh(now)).then_some(&self.phone))
    }

    /// Writes `n` states, newest first, one per sensor period, numbered by guest time `samp`. A live
    /// source gives each entry the sample that was current then, since a game that reads the states
    /// since its last frame would otherwise get one of that frame's samples and lose the turn of the
    /// others. Without one the controller lies flat, shaken while `shake` says so.
    pub fn states(
        &self,
        p: Option<usize>,
        src: u32,
        now: u64,
        samp: i64,
        shake: Option<&Shake>,
        n: usize,
        mut write: impl FnMut(usize, SixAxisState),
    ) {
        let time = |s: i64| (s as u64).wrapping_mul(PERIOD_NS);
        if let Some(m) = p.and_then(|p| self.choose(p, src, now)) {
            let l = lock(m);
            let have = l.fresh(now) && l.n > 0;
            let mut k = 0;
            let mut held = l.st;
            for i in 0..n {
                let s = samp - i as i64;
                // a single state is the newest sample; the history reaches 40 periods
                if have && n > 1 && i < 40 {
                    let at = now.saturating_sub(i as u64 * PERIOD_NS);
                    while k + 1 < l.n && l.back(k).1 > at {
                        k += 1;
                    }
                    held = l.back(k).0;
                }
                let mut out = held.state(s);
                let t = time(s);
                if let Some(sh) = shake.filter(|sh| sh.shaking(t)) {
                    out.acc[0] += (SHAKE_G * sh.phase(t).sin()) as f32;
                }
                write(i, out);
            }
            return;
        }
        for i in 0..n {
            let s = samp - i as i64;
            let t = time(s);
            let mut out = Motion::REST.state(s);
            if let Some(sh) = shake.filter(|sh| sh.shaking(t)) {
                let ph = sh.phase(t);
                out.acc[0] = (SHAKE_G * ph.sin()) as f32;
                out.gyro[2] = (SHAKE_REV * ph.sin()) as f32;
                let yaw = SHAKE_REV / (2.0 * PI64 * SHAKE_HZ) * (1.0 - ph.cos());
                out.angle[2] = yaw as f32;
                let (c, sn) = ((2.0 * PI64 * yaw).cos() as f32, (2.0 * PI64 * yaw).sin() as f32);
                out.dir = [c, sn, 0.0, -sn, c, 0.0, 0.0, 0.0, 1.0];
            }
            write(i, out);
        }
    }
}

impl Default for Sources {
    fn default() -> Self {
        Self::new()
    }
}

pub static SOURCES: Sources = Sources::new();

// ---- the phone's sensors ----

/// The phone's frame (x to the screen's right in portrait, y to its top, z out) to the Switch's for how
/// the screen is turned (Surface.ROTATION_0..3): x right of the picture, y to its top, z to the player.
fn phone_to_switch(rotation: i32, v: [f32; 3]) -> [f32; 3] {
    match rotation & 3 {
        1 => [-v[1], v[0], v[2]],
        2 => [-v[0], -v[1], v[2]],
        3 => [v[1], -v[0], v[2]],
        _ => v,
    }
}

/// Android's sensors (acceleration as the specific force in m/s², rotation in rad/s) as `phone` takes
/// them.
pub fn from_android(rotation: i32, acc: [f32; 3], gyro: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    (phone_to_switch(rotation, acc.map(|v| -v / 9.80665)), phone_to_switch(rotation, gyro))
}

/// Shaking the phone: gravity is followed by a slow low-pass, a sample beyond it by 1.5 G is a hit,
/// and the shake lasts 120 ms past the last hit.
#[derive(Default)]
pub struct ShakeDetector {
    g: [f32; 3],
    primed: bool,
    last_ns: u64,
    hit_ns: u64,
}

impl ShakeDetector {
    pub fn feed(&mut self, a: [f32; 3], t: u64) -> bool {
        if !self.primed {
            (self.g, self.primed, self.last_ns) = (a, true, t);
        }
        let dt = (t.wrapping_sub(self.last_ns) as f64 / 1e9) as f32;
        self.last_ns = t;
        let k = if dt > 0.0 { (dt / 0.8).min(1.0) } else { 0.0 };
        let d = [a[0] - self.g[0], a[1] - self.g[1], a[2] - self.g[2]];
        for i in 0..3 {
            self.g[i] += (a[i] - self.g[i]) * k;
        }
        if norm(d) > 1.5 {
            self.hit_ns = t.max(1);
        }
        self.hit_ns != 0 && t.wrapping_sub(self.hit_ns) < 120_000_000
    }
}

// ---- a controller's gyroscope offset ----

const STILL_W: f32 = 0.06; // rad/s
const STILL_G: f32 = 0.06;
const HOLD_NS: u64 = 400_000_000;
const MIN_SAMPLES: u32 = 20;
const GAP_NS: u64 = 100_000_000; // a gap this long restarts the window

/// The rest offset of a controller's gyroscope (what temperature drift leaves). While it is still for
/// 400 ms the mean rate becomes the offset (half way on later ones). A hand's tremor stays over the
/// threshold, so only a resting controller is trimmed.
#[derive(Default, Clone, Copy)]
pub struct Calibration {
    bias: [f32; 3],
    sum: [f64; 3],
    n: u32,
    have_bias: bool,
    t0: u64,
    last: u64,
}

impl Calibration {
    /// Android's sample (m/s² specific force, rad/s) to gravity in G and the rate less the offset.
    pub fn feed(&mut self, acc: [f32; 3], gyro: [f32; 3], t: u64) -> ([f32; 3], [f32; 3]) {
        let g = acc.map(|v| -v / 9.80665);
        let mut w = [gyro[0] - self.bias[0], gyro[1] - self.bias[1], gyro[2] - self.bias[2]];
        let (n, r) = (norm(g), norm(w));
        let still = r.is_finite() && n.is_finite() && r < STILL_W && (n - 1.0).abs() < STILL_G;
        if !still || (self.last != 0 && t.wrapping_sub(self.last) > GAP_NS) {
            (self.n, self.sum) = (0, [0.0; 3]);
        }
        self.last = t;
        if !still {
            return (g, w);
        }
        if self.n == 0 {
            self.t0 = t;
        }
        for i in 0..3 {
            self.sum[i] += f64::from(gyro[i]); // the raw rate
        }
        self.n += 1;
        if self.n >= MIN_SAMPLES && t.wrapping_sub(self.t0) >= HOLD_NS {
            for i in 0..3 {
                let m = (self.sum[i] / f64::from(self.n)) as f32;
                self.bias[i] = if self.have_bias { self.bias[i] + 0.5 * (m - self.bias[i]) } else { m };
                w[i] = gyro[i] - self.bias[i]; // this sample too
            }
            (self.have_bias, self.n, self.sum) = (true, 0, [0.0; 3]);
        }
        (g, w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [f32; 3] = [0.0, 0.0, -1.0];
    const MS: u64 = 1_000_000;

    fn read(s: &Sources, now: u64, n: usize, shake: Option<&Shake>) -> Vec<SixAxisState> {
        let mut out = Vec::new();
        s.states(Some(0), 1, now, (now / PERIOD_NS) as i64, shake, n, |_, v| out.push(v));
        out
    }

    #[test]
    fn at_rest_without_a_source_and_numbered_back_in_time() {
        let out = read(&Sources::new(), 1_000 * MS, 4, None);
        assert_eq!(out.iter().map(|s| s.sampling).collect::<Vec<_>>(), [200, 199, 198, 197]);
        assert!(out.iter().all(|s| s.acc == FLAT && s.attributes == 1 && s.dir == [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn the_history_gives_each_entry_the_sample_of_its_time() {
        let s = Sources::new();
        for i in 0..6u64 {
            s.pad(0, FLAT, [0.0, 0.0, i as f32], 1_000 * MS + i * 10 * MS);
        }
        let now = 1_000 * MS + 50 * MS;
        let z: Vec<f32> = read(&s, now, 5, None).iter().map(|v| (v.gyro[2] * 2.0 * PI).round()).collect();
        assert_eq!(z, [5.0, 4.0, 4.0, 3.0, 3.0]);
        assert_eq!((read(&s, now, 1, None)[0].gyro[2] * 2.0 * PI).round(), 5.0);
        // older than anything kept: the oldest
        assert_eq!(read(&s, now, 20, None)[19].gyro[2], 0.0);
        // stale: at rest again
        assert_eq!(read(&s, now + 400 * MS, 1, None)[0].gyro, [0.0; 3]);
    }

    #[test]
    fn a_controller_outranks_the_phone_and_out_of_order_samples_are_dropped() {
        let s = Sources::new();
        s.phone(FLAT, [0.0, 0.0, 1.0], 0, 1_000 * MS);
        assert!(read(&s, 1_000 * MS, 1, None)[0].gyro[2] > 0.0);
        s.pad(0, FLAT, [0.0; 3], 1_001 * MS);
        assert_eq!(read(&s, 1_002 * MS, 1, None)[0].gyro, [0.0; 3]);
        s.pad(0, FLAT, [0.0, 0.0, 9.0], 1_000 * MS);
        assert_eq!(read(&s, 1_002 * MS, 1, None)[0].gyro, [0.0; 3]);
        s.clear(0);
        assert!(read(&s, 1_002 * MS, 1, None)[0].gyro[2] > 0.0);
    }

    #[test]
    fn a_tap_is_one_whole_shake() {
        let sh = Shake::new();
        sh.note(true, 1_000 * MS);
        sh.note(false, 1_001 * MS);
        assert!(sh.shaking(1_000 * MS + SHAKE_CYCLE_NS - 1) && !sh.shaking(1_000 * MS + SHAKE_CYCLE_NS));
        let out = read(&Sources::new(), 1_040 * MS, 1, Some(&sh));
        assert!(out[0].acc[0] > 2.9 && out[0].angle[2] > 0.0);
    }

    #[test]
    fn a_resting_gyroscope_is_trimmed() {
        let mut c = Calibration::default();
        let acc = [0.0, 0.0, 9.80665];
        let mut w = [0.0; 3];
        for i in 0..100u64 {
            w = c.feed(acc, [0.01, 0.0, 0.0], 1 + i * 5 * MS).1;
        }
        assert!(w[0].abs() < 1e-6);
        assert!((c.feed(acc, [1.0, 0.0, 0.0], 600 * MS).1[0] - 0.99).abs() < 1e-5);
    }

    #[test]
    fn a_hard_jolt_is_a_shake_for_a_while() {
        let mut d = ShakeDetector::default();
        assert!(!d.feed(FLAT, 1_000 * MS));
        assert!(d.feed([3.0, 0.0, -1.0], 1_010 * MS));
        assert!(d.feed(FLAT, 1_100 * MS));
        assert!(!d.feed(FLAT, 1_200 * MS));
    }
}
