//! The game's vibration state, before it is turned into a phone's or a controller's one motor.
//!
//! nn::hid vibration is persistent device state: a motor keeps its value until the game writes another.

use super::PLAYERS;

/// `nn::hid::VibrationValue`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Vibration {
    pub amp_low: f32,
    pub freq_low: f32,
    pub amp_high: f32,
    pub freq_high: f32,
}
const _: () = assert!(std::mem::size_of::<Vibration>() == 16);

pub const IDLE: Vibration = Vibration { amp_low: 0.0, freq_low: 160.0, amp_high: 0.0, freq_high: 320.0 };

/// One player's two motors, left and right.
pub type Motors = [Vibration; 2];

/// Why the output is off.
pub const INACTIVE: u32 = 1;
pub const INTERRUPTED: u32 = 2;

/// Gets each changed player's motors, under the state's lock: it copies and wakes, nothing more.
pub type Sink = Box<dyn FnMut(usize, Motors) + Send>;

pub struct Haptics {
    sink: Option<Sink>,
    enabled: bool,
    /// Players with a vibrator.
    available: u32,
    suspended: u32,
    motors: [Motors; PLAYERS],
}

fn amplitude(x: f32) -> f32 {
    if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 }
}

fn frequency(x: f32, fallback: f32) -> f32 {
    if x.is_finite() && x > 0.0 { x.clamp(40.0, 1250.0) } else { fallback }
}

impl Haptics {
    pub const fn new() -> Self {
        Haptics { sink: None, enabled: false, available: 0, suspended: 0, motors: [[IDLE; 2]; PLAYERS] }
    }

    pub fn init(&mut self, sink: Sink, enabled: bool) {
        (self.sink, self.enabled, self.available, self.suspended) = (Some(sink), enabled, 0, 0);
        for p in 0..PLAYERS {
            self.clear(p);
        }
    }

    fn output(&mut self, p: usize) {
        let m = self.motors[p];
        if let Some(sink) = &mut self.sink {
            sink(p, m);
        }
    }

    /// Stops player `p`'s motors: the game has to ask again.
    pub fn clear(&mut self, p: usize) {
        if p < PLAYERS {
            self.motors[p] = [IDLE; 2];
            self.output(p);
        }
    }

    /// Whether player `p` has a vibrator. Clears its state even when that does not change.
    pub fn route(&mut self, p: usize, on: bool) {
        if p >= PLAYERS {
            return;
        }
        self.available = self.available & !(1 << p) | u32::from(on) << p;
        self.clear(p);
    }

    /// An output is installed and rumble is on, whether or not a controller is there yet.
    pub fn enabled(&self) -> bool {
        self.enabled && self.sink.is_some()
    }

    pub fn available(&self) -> u32 {
        if self.enabled() { self.available } else { 0 }
    }

    pub fn suspend(&mut self, reason: u32, on: bool) {
        let before = self.suspended;
        self.suspended = if on { before | reason } else { before & !reason };
        if before != self.suspended {
            for p in 0..PLAYERS {
                self.clear(p);
            }
        }
    }

    /// One batch of (player, motor, value): each changed player is put out once.
    pub fn send(&mut self, updates: impl Iterator<Item = (usize, usize, Vibration)>) {
        if !self.enabled() || self.suspended != 0 {
            return;
        }
        let mut changed = 0u32;
        for (p, m, v) in updates {
            if p >= PLAYERS || m > 1 || self.available >> p & 1 == 0 {
                continue;
            }
            let v = Vibration {
                amp_low: amplitude(v.amp_low),
                freq_low: frequency(v.freq_low, IDLE.freq_low),
                amp_high: amplitude(v.amp_high),
                freq_high: frequency(v.freq_high, IDLE.freq_high),
            };
            if v != self.motors[p][m] {
                self.motors[p][m] = v;
                changed |= 1 << p;
            }
        }
        for p in 0..PLAYERS {
            if changed >> p & 1 != 0 {
                self.output(p);
            }
        }
    }

    pub fn actual(&self, p: usize, m: usize) -> Vibration {
        if self.enabled && self.suspended == 0 && p < PLAYERS && m < 2 && self.available >> p & 1 != 0 {
            self.motors[p][m]
        } else {
            IDLE
        }
    }
}

impl Default for Haptics {
    fn default() -> Self {
        Self::new()
    }
}

pub static HAPTICS: std::sync::Mutex<Haptics> = std::sync::Mutex::new(Haptics::new());

/// Both motors as one intensity (0..1) and sharpness (0 low .. 1 high frequency), in the steps a
/// vibrator can show.
pub fn level(motors: &Motors, gain: f32) -> (f32, f32) {
    let (mut power, mut weighted) = (0.0f32, 0.0f32);
    for v in motors {
        let lo = amplitude(v.amp_low).powi(2);
        let hi = amplitude(v.amp_high).powi(2);
        power += lo + hi;
        weighted += lo * (frequency(v.freq_low, IDLE.freq_low) / 40.0).ln() + hi * (frequency(v.freq_high, IDLE.freq_high) / 40.0).ln();
    }
    let gain = if gain.is_finite() && gain >= 0.0 { gain } else { 0.0 };
    let intensity = (power.sqrt() * gain).min(1.0);
    let span = (1250.0f32 / 40.0).ln(); // the whole frequency range
    let sharpness = if power > 0.0 { (weighted / (power * span)).min(1.0) } else { 0.0 };
    ((intensity * 255.0).round() / 255.0, (sharpness * 32.0).round() / 32.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_motor_keeps_its_value_and_only_changes_go_out() {
        let (tx, rx) = mpsc::channel();
        let mut h = Haptics::new();
        let v = Vibration { amp_low: 2.0, freq_low: f32::NAN, amp_high: -1.0, freq_high: 9999.0 };
        h.send([(0, 0, v)].into_iter());
        h.init(Box::new(move |p, m| tx.send((p, m)).unwrap()), true);
        h.route(0, true);
        rx.try_iter().count();
        h.send([(0, 0, v), (0, 1, v), (1, 0, v), (0, 2, v)].into_iter());
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(got.len(), 1);
        assert_eq!(h.actual(0, 1), Vibration { amp_low: 1.0, freq_low: 160.0, amp_high: 0.0, freq_high: 1250.0 });
        h.send([(0, 0, v)].into_iter());
        assert_eq!(rx.try_iter().count(), 0);
        h.suspend(INACTIVE, true);
        assert_eq!(h.actual(0, 0), IDLE);
        h.send([(0, 0, v)].into_iter());
        h.suspend(INACTIVE, false);
        assert_eq!(h.actual(0, 0), IDLE);
    }

    #[test]
    fn two_motors_make_one_level() {
        assert_eq!(level(&[IDLE; 2], 1.0), (0.0, 0.0));
        let v = Vibration { amp_low: 1.0, freq_low: 40.0, amp_high: 0.0, freq_high: 320.0 };
        assert_eq!(level(&[v, IDLE], 0.5), (128.0 / 255.0, 0.0));
        assert_eq!(level(&[v, v], 3.0).0, 1.0);
        assert_eq!(level(&[v, IDLE], -1.0).0, 0.0);
        let hi = Vibration { amp_low: 0.0, freq_low: 160.0, amp_high: 0.5, freq_high: 1250.0 };
        assert_eq!(level(&[hi, IDLE], 1.0), (128.0 / 255.0, 1.0));
    }
}
