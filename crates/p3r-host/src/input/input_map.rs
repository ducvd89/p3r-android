//! Android gamepad input to Switch buttons and sticks, and the player's button maps.
//!
//! A button map is the string the app saves per controller and per game (`DM_PAD_MAP`, and each
//! controller's own setup): `BUTTON_A=A,BUTTON_L2=NONE,...`. The left side is an Android key name
//! without `KEYCODE_`, the right a Switch button. The analog triggers count as BUTTON_L2 / R2 and the
//! hat as DPAD_*.

use super::{STICK_MAX, btn};

/// Android's key codes (android/keycodes.h).
pub mod key {
    pub const DPAD_UP: i32 = 19;
    pub const DPAD_DOWN: i32 = 20;
    pub const DPAD_LEFT: i32 = 21;
    pub const DPAD_RIGHT: i32 = 22;
    pub const BUTTON_A: i32 = 96;
    pub const BUTTON_B: i32 = 97;
    pub const BUTTON_C: i32 = 98;
    pub const BUTTON_X: i32 = 99;
    pub const BUTTON_Y: i32 = 100;
    pub const BUTTON_Z: i32 = 101;
    pub const BUTTON_L1: i32 = 102;
    pub const BUTTON_R1: i32 = 103;
    pub const BUTTON_L2: i32 = 104;
    pub const BUTTON_R2: i32 = 105;
    pub const BUTTON_THUMBL: i32 = 106;
    pub const BUTTON_THUMBR: i32 = 107;
    pub const BUTTON_START: i32 = 108;
    pub const BUTTON_SELECT: i32 = 109;
}

/// Android's motion axes (android/input.h).
pub mod axis {
    pub const X: i32 = 0;
    pub const Y: i32 = 1;
    pub const Z: i32 = 11;
    pub const RX: i32 = 12;
    pub const RY: i32 = 13;
    pub const RZ: i32 = 14;
    pub const HAT_X: i32 = 15;
    pub const HAT_Y: i32 = 16;
    pub const LTRIGGER: i32 = 17;
    pub const RTRIGGER: i32 = 18;
    pub const GAS: i32 = 22;
    pub const BRAKE: i32 = 23;
}

/// The physical buttons a map can name, with their key codes.
const SOURCES: [(&str, i32); 18] = [
    ("BUTTON_A", key::BUTTON_A),
    ("BUTTON_B", key::BUTTON_B),
    ("BUTTON_X", key::BUTTON_X),
    ("BUTTON_Y", key::BUTTON_Y),
    ("BUTTON_L1", key::BUTTON_L1),
    ("BUTTON_R1", key::BUTTON_R1),
    ("BUTTON_L2", key::BUTTON_L2),
    ("BUTTON_R2", key::BUTTON_R2),
    ("BUTTON_THUMBL", key::BUTTON_THUMBL),
    ("BUTTON_THUMBR", key::BUTTON_THUMBR),
    ("BUTTON_START", key::BUTTON_START),
    ("BUTTON_SELECT", key::BUTTON_SELECT),
    ("DPAD_UP", key::DPAD_UP),
    ("DPAD_DOWN", key::DPAD_DOWN),
    ("DPAD_LEFT", key::DPAD_LEFT),
    ("DPAD_RIGHT", key::DPAD_RIGHT),
    ("BUTTON_C", key::BUTTON_C),
    ("BUTTON_Z", key::BUTTON_Z),
];
const SRC_L2: usize = 6;
const SRC_R2: usize = 7;
const SRC_UP: usize = 12;
const SRC_DOWN: usize = 13;
const SRC_LEFT: usize = 14;
const SRC_RIGHT: usize = 15;

/// Switch button names, by NpadButton bit.
pub const SWITCH_NAMES: [&str; 16] =
    ["A", "B", "X", "Y", "LS", "RS", "L", "R", "ZL", "ZR", "PLUS", "MINUS", "LEFT", "UP", "RIGHT", "DOWN"];

/// The default mapping of a key, 0 when it is no pad button. Face buttons go by position: Android
/// names them as on an Xbox pad (A bottom), the Switch's A is the right one. `labelled` 1 takes all
/// four by name, any other non-zero value A and B by name only.
pub fn key_button(code: i32, labelled: i32) -> u64 {
    match code {
        key::BUTTON_A => if labelled != 0 { btn::A } else { btn::B },
        key::BUTTON_B => if labelled != 0 { btn::B } else { btn::A },
        key::BUTTON_X => if labelled == 1 { btn::X } else { btn::Y },
        key::BUTTON_Y => if labelled == 1 { btn::Y } else { btn::X },
        key::BUTTON_L1 => btn::L,
        key::BUTTON_R1 => btn::R,
        key::BUTTON_L2 => btn::ZL,
        key::BUTTON_R2 => btn::ZR,
        key::BUTTON_THUMBL => btn::LS,
        key::BUTTON_THUMBR => btn::RS,
        key::BUTTON_START => btn::PLUS,
        key::BUTTON_SELECT => btn::MINUS,
        key::DPAD_UP => btn::UP,
        key::DPAD_DOWN => btn::DOWN,
        key::DPAD_LEFT => btn::LEFT,
        key::DPAD_RIGHT => btn::RIGHT,
        _ => 0,
    }
}

fn source_of(code: i32) -> Option<usize> {
    SOURCES.iter().position(|&(_, k)| k == code)
}

/// What the named sources press; a source without an entry keeps the default mapping.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Map {
    to: [u64; 18],
    set: u32,
}

impl Map {
    /// Reads a map. Returns it, the number of entries taken, and the first entry that could not be read.
    pub fn parse(spec: &str) -> (Map, usize, Option<&str>) {
        let (mut m, mut took, mut bad) = (Map::default(), 0, None);
        for entry in spec.split(',').map(|e| e.trim_start_matches(' ')).filter(|e| !e.is_empty()) {
            let found = entry.split_once('=').and_then(|(from, to)| {
                let src = SOURCES.iter().position(|&(n, _)| n == from)?;
                let bits = if to == "NONE" { 0 } else { 1 << SWITCH_NAMES.iter().position(|&n| n == to)? };
                Some((src, bits))
            });
            match found {
                Some((src, bits)) => {
                    m.to[src] = bits;
                    m.set |= 1 << src;
                    took += 1;
                }
                None => bad = bad.or(Some(entry)),
            }
        }
        (m, took, bad)
    }

    /// `own`'s entries over `self`'s.
    pub fn over(mut self, own: &Map) -> Map {
        for i in 0..SOURCES.len() {
            if own.set & 1 << i != 0 {
                self.to[i] = own.to[i];
                self.set |= 1 << i;
            }
        }
        self
    }

    fn mapped(&self, src: usize, default: u64) -> u64 {
        if self.set & 1 << src != 0 { self.to[src] } else { default }
    }

    /// Whether the map names this key.
    pub fn has_key(&self, code: i32) -> bool {
        source_of(code).is_some_and(|s| self.set & 1 << s != 0)
    }

    /// The Switch button a key presses under this map, 0 for none.
    pub fn button(&self, code: i32, labelled: i32) -> u64 {
        let default = key_button(code, labelled);
        source_of(code).map_or(default, |s| self.mapped(s, default))
    }
}

fn clamp1(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) }
}

/// One stick: Android axes in (y down), Switch axes out (y up). A radial dead zone (0..0.9) rescaled
/// to the full range; `range` (0.5..1.5) is the travel that gives full tilt, for a worn stick below 1.
pub fn stick(x: f32, y: f32, dead: f32, range: f32) -> (i32, i32) {
    let dead = if dead >= 0.0 { dead.min(0.9) } else { 0.0 };
    let range = if range >= 0.5 {
        range.min(1.5)
    } else if range > 0.0 {
        0.5
    } else {
        1.0
    };
    let (x, y) = (clamp1(x / range), clamp1(y / range));
    let m = (x * x + y * y).sqrt();
    if m <= dead || m == 0.0 {
        return (0, 0);
    }
    let t = ((m - dead) / (1.0 - dead)).min(1.0);
    let mut s = t / m;
    if m * s > 1.0 {
        s = 1.0 / m;
    }
    let full = STICK_MAX as f32;
    ((x * s * full).round_ties_even() as i32, (-y * s * full).round_ties_even() as i32)
}

/// Each stick's dead zone and range; `[0]` the left stick.
#[derive(Clone, Copy)]
pub struct Sticks {
    pub dead: [f32; 2],
    pub range: [f32; 2],
}

/// What one controller holds, as its events left it.
#[derive(Clone, Copy, Default)]
pub struct Pad {
    keys: u64,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    hat_x: f32,
    hat_y: f32,
    lt: f32,
    rt: f32,
    lt_on: bool,
    rt_on: bool,
}

impl Pad {
    /// A key going down or up. True when the key is this pad's (the app then consumes the event): a
    /// source mapped to NONE does nothing but is still the pad's.
    pub fn key(&mut self, map: &Map, code: i32, down: bool, labelled: i32) -> bool {
        let b = map.button(code, labelled);
        if b == 0 {
            return map.has_key(code);
        }
        if down {
            self.keys |= b;
        } else {
            self.keys &= !b;
        }
        true
    }

    fn axis(&mut self, axis: i32, v: f32) -> bool {
        let v = clamp1(v);
        match axis {
            axis::X => self.lx = v,
            axis::Y => self.ly = v,
            // Android's key layouts put the right stick on Z / RZ; generic HID pads report RX / RY
            axis::Z | axis::RX => self.rx = v,
            axis::RZ | axis::RY => self.ry = v,
            axis::HAT_X => self.hat_x = v,
            axis::HAT_Y => self.hat_y = v,
            axis::LTRIGGER | axis::BRAKE => self.lt = v.max(0.0),
            axis::RTRIGGER | axis::GAS => self.rt = v.max(0.0),
            _ => return false,
        }
        true
    }

    /// One motion event's axes; true when any is used. A device with Z / RZ has its right stick there,
    /// so its RX / RY (idle, or triggers) are left out and do not pull the stick back.
    pub fn axes(&mut self, events: impl Iterator<Item = (i32, f32)> + Clone) -> bool {
        let z = events.clone().any(|(a, _)| a == axis::Z || a == axis::RZ);
        let mut used = false;
        for (a, v) in events {
            if !(z && (a == axis::RX || a == axis::RY)) {
                used |= self.axis(a, v);
            }
        }
        used
    }

    /// Buttons and sticks as the game reads them. The triggers have hysteresis, which is state.
    pub fn out(&mut self, map: &Map, k: &Sticks) -> (u64, [i32; 4]) {
        self.lt_on = self.lt > if self.lt_on { 0.4 } else { 0.5 };
        self.rt_on = self.rt > if self.rt_on { 0.4 } else { 0.5 };
        let mut b = self.keys;
        for (on, src, default) in [
            (self.lt_on, SRC_L2, btn::ZL),
            (self.rt_on, SRC_R2, btn::ZR),
            (self.hat_x < -0.5, SRC_LEFT, btn::LEFT),
            (self.hat_x > 0.5, SRC_RIGHT, btn::RIGHT),
            (self.hat_y < -0.5, SRC_UP, btn::UP),
            (self.hat_y > 0.5, SRC_DOWN, btn::DOWN),
        ] {
            if on {
                b |= map.mapped(src, default);
            }
        }
        let l = stick(self.lx, self.ly, k.dead[0], k.range[0]);
        let r = stick(self.rx, self.ry, k.dead[1], k.range[1]);
        (b, [l.0, l.1, r.0, r.1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Sticks = Sticks { dead: [0.1, 0.1], range: [1.0, 1.0] };

    #[test]
    fn a_saved_map_is_read() {
        // the forms the app writes (PadSetup, PadMapUi, SoloMenu)
        let (m, took, bad) = Map::parse("BUTTON_A=A,BUTTON_B=B, BUTTON_L2=NONE,DPAD_UP=ZR,BUTTON_C=PLUS");
        assert_eq!((took, bad), (5, None));
        assert_eq!(m.button(key::BUTTON_A, 0), btn::A);
        assert_eq!(m.button(key::BUTTON_L2, 0), 0);
        assert_eq!(m.button(key::DPAD_UP, 0), btn::ZR);
        assert_eq!(m.button(key::BUTTON_C, 0), btn::PLUS);
        assert_eq!(m.button(key::BUTTON_X, 0), btn::Y);
    }

    #[test]
    fn bad_entries_are_named_and_left_out() {
        let (m, took, bad) = Map::parse(",,BUTTON_A=Q,BUTTON_B,button_x=A,BUTTON_Y=Y");
        assert_eq!((took, bad), (1, Some("BUTTON_A=Q")));
        assert_eq!(m.button(key::BUTTON_A, 0), btn::B);
        assert_eq!(Map::parse("").1, 0);
    }

    #[test]
    fn a_controllers_own_map_goes_over_the_games() {
        let base = Map::parse("BUTTON_A=X,BUTTON_B=Y").0;
        let own = Map::parse("BUTTON_B=L").0;
        let m = base.over(&own);
        assert_eq!((m.button(key::BUTTON_A, 0), m.button(key::BUTTON_B, 0)), (btn::X, btn::L));
    }

    #[test]
    fn a_source_mapped_to_nothing_is_consumed() {
        let m = Map::parse("BUTTON_C=NONE").0;
        let mut p = Pad::default();
        assert!(p.key(&m, key::BUTTON_C, true, 0));
        assert!(!p.key(&m, key::BUTTON_Z, true, 0));
        assert_eq!(p.out(&m, &PLAIN).0, 0);
    }

    #[test]
    fn stick_dead_zone_and_limits() {
        assert_eq!(stick(0.05, 0.05, 0.1, 1.0), (0, 0));
        assert_eq!(stick(1.0, 0.0, 0.1, 1.0), (32767, 0));
        assert_eq!(stick(0.0, 1.0, 0.1, 1.0), (0, -32767));
        let (x, y) = stick(1.0, 1.0, 0.1, 1.0);
        assert!(((x * x + y * y) as f32).sqrt() <= 32768.0 && x == -y);
        assert_eq!(stick(0.55, 0.0, 0.1, 1.0).0, 16384);
        assert_eq!(stick(0.5, 0.0, 0.0, 0.5).0, 32767);
        assert_eq!(stick(1.0, 0.0, 0.0, 9.0).0, stick(1.0, 0.0, 0.0, 1.5).0);
        assert_eq!(stick(f32::NAN, 3.0, f32::NAN, 0.0), (0, -32767));
    }

    #[test]
    fn triggers_hold_and_the_right_stick_keeps_to_z() {
        let m = Map::default();
        let mut p = Pad::default();
        let feed = |p: &mut Pad, a: &[(i32, f32)]| assert!(p.axes(a.iter().copied()));
        feed(&mut p, &[(axis::LTRIGGER, 0.45)]);
        assert_eq!(p.out(&m, &PLAIN).0, 0);
        feed(&mut p, &[(axis::LTRIGGER, 0.6)]);
        assert_eq!(p.out(&m, &PLAIN).0, btn::ZL);
        feed(&mut p, &[(axis::LTRIGGER, 0.45)]);
        assert_eq!(p.out(&m, &PLAIN).0, btn::ZL);
        feed(&mut p, &[(axis::LTRIGGER, 0.3), (axis::Z, 1.0), (axis::RX, -1.0), (axis::HAT_X, -1.0)]);
        let (b, a) = p.out(&m, &PLAIN);
        assert_eq!((b, a[2]), (btn::LEFT, 32767));
        assert!(!p.axes([(99, 1.0)].into_iter()));
    }
}
