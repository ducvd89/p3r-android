//! The on-screen controls: which fingers drive what. The app draws them; the host decides what each
//! touch presses.
//!
//! A control has a centre in screen coordinates (0..1) and a radius in screen heights, so circles stay
//! round. A finger that lands on a stick drives it for its whole life; one on a button or the D-pad
//! presses what lies under it now and slides from control to control. Touches outside every control
//! do nothing: the game does not read the touch screen.

use super::{STICK_MAX, btn};

pub const BUTTON: i32 = 0;
pub const STICK: i32 = 1;
pub const DPAD: i32 = 2;
pub const MAX_CONTROLS: usize = 24;

/// One on-screen control, as the app lays it out.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Control {
    pub kind: i32,
    pub buttons: u64,
    /// 0 left, 1 right (sticks only).
    pub stick: i32,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub label: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<Control>() == 40);

/// MotionEvent's masked actions.
pub mod action {
    pub const DOWN: i32 = 0;
    pub const UP: i32 = 1;
    pub const MOVE: i32 = 2;
    pub const CANCEL: i32 = 3;
    pub const POINTER_DOWN: i32 = 5;
    pub const POINTER_UP: i32 = 6;
}

/// How a finger on the buttons and the D-pad is read.
pub const FINGER_POINT: i32 = 0;
pub const CONTACT_AREA: i32 = 1;
pub const BOTH: i32 = 2;

// Reach: a touch this close to a centre (times its radius) takes the control. Hold: a control a finger
// presses counts this much larger for that finger, so a small drift does not drop it.
const STICK_GRAB: f32 = 1.4;
const STICK_FULL: f32 = 0.8; // full tilt at this fraction of the radius
const STICK_DEAD: f32 = 0.1;
const DPAD_GRAB: f32 = 1.3;
const DPAD_HOLD: f32 = 1.4;
const BUTTON_GRAB: f32 = 1.5; // only between two buttons that can be pressed together; alone a button reaches 1
const BUTTON_HOLD: f32 = 1.5;
const FAR: f32 = 1e9;

/// What the finger landed on.
#[derive(Clone, Copy, PartialEq)]
enum On {
    Nothing,
    Control(usize),
}

#[derive(Clone, Copy)]
struct Pointer {
    id: i32,
    ctl: On,
    x: f32,
    y: f32,
    /// The contact's diameter in screen heights, 0 when none is reported.
    size: f32,
    /// The controls it presses now (bits) and its D-pad's directions.
    on: u32,
    dir: u64,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Feel {
    /// 0-100: how much of the way between two buttons presses both.
    pub pair: i32,
    /// 0-100: the D-pad's diagonal share.
    pub diagonal: i32,
    /// Off: a D-pad finger keeps its first direction until it lifts.
    pub dpad_slide: bool,
    pub method: i32,
    /// 50-300: the share of the contact's size whose tips press.
    pub contact: i32,
}

pub struct Touch {
    c: [Control; MAX_CONTROLS],
    n: usize,
    /// False: the controls are hidden.
    pub enabled: bool,
    screen: (f32, f32),
    p: Vec<Pointer>,
    pressed: [u64; MAX_CONTROLS],
    /// Stick tilts, -1..1, y up: left x, left y, right x, right y.
    tilt: [f32; 4],
    feel: Feel,
}

fn default_layout() -> ([Control; MAX_CONTROLS], usize) {
    let dpad = btn::UP | btn::DOWN | btn::LEFT | btn::RIGHT;
    // Laid out as a Switch in handheld
    let layout: [(i32, u64, i32, f32, f32, f32, &str); 13] = [
        (STICK, 0, 0, 0.13, 0.60, 0.15, "L"),
        (DPAD, dpad, 0, 0.28, 0.83, 0.11, "+"),
        (BUTTON, btn::A, 0, 0.935, 0.55, 0.065, "A"),
        (BUTTON, btn::B, 0, 0.87, 0.69, 0.065, "B"),
        (BUTTON, btn::X, 0, 0.87, 0.41, 0.065, "X"),
        (BUTTON, btn::Y, 0, 0.805, 0.55, 0.065, "Y"),
        (STICK, 0, 1, 0.72, 0.83, 0.11, "R"),
        (BUTTON, btn::ZL, 0, 0.05, 0.10, 0.065, "ZL"),
        (BUTTON, btn::L, 0, 0.14, 0.12, 0.065, "L"),
        (BUTTON, btn::R, 0, 0.86, 0.12, 0.065, "R"),
        (BUTTON, btn::ZR, 0, 0.95, 0.10, 0.065, "ZR"),
        (BUTTON, btn::MINUS, 0, 0.40, 0.08, 0.045, "-"),
        (BUTTON, btn::PLUS, 0, 0.60, 0.08, 0.045, "+"),
    ];
    let mut c = [Control::default(); MAX_CONTROLS];
    for (c, &(kind, buttons, stick, x, y, r, name)) in c.iter_mut().zip(&layout) {
        let mut label = [0; 8];
        label[..name.len()].copy_from_slice(name.as_bytes());
        *c = Control { kind, buttons, stick, x, y, r, label };
    }
    (c, layout.len())
}

/// A share (0-100) as the tangent of the angle where a diagonal or a pair starts: 100 is 22.5 degrees
/// (even eight ways), 0 is 45 (none).
fn slope(pct: i32) -> f32 {
    let f = (2 * pct) as f32 / (100.0 + pct as f32);
    ((45.0 - 22.5 * f) * 0.017453292).tan()
}

/// Straight or diagonal by the slope `k`, with a dead spot in the centre.
fn dpad_dir(dx: f32, dy: f32, r: f32, k: f32) -> u64 {
    if (dx * dx + dy * dy).sqrt() < r * 0.2 {
        return 0;
    }
    let mut b = 0;
    for (on, bit) in [
        (dx > dy.abs() * k, btn::RIGHT),
        (-dx > dy.abs() * k, btn::LEFT),
        (dy > dx.abs() * k, btn::DOWN),
        (-dy > dx.abs() * k, btn::UP),
    ] {
        if on {
            b |= bit;
        }
    }
    b
}

/// Two buttons a finger may press at once: face buttons, or neighbours on a D-pad of buttons.
fn chordable(a: &Control, b: &Control) -> bool {
    let face = btn::A | btn::B | btn::X | btn::Y;
    let pad = btn::UP | btn::DOWN | btn::LEFT | btn::RIGHT;
    let u = a.buttons | b.buttons;
    if a.kind != BUTTON || b.kind != BUTTON || a.buttons == 0 || b.buttons == 0 {
        return false;
    }
    u & !face == 0
        || (u & !pad == 0 && u & (btn::UP | btn::DOWN) != btn::UP | btn::DOWN && u & (btn::LEFT | btn::RIGHT) != btn::LEFT | btn::RIGHT)
}

impl Default for Touch {
    fn default() -> Self {
        Self::new()
    }
}

impl Touch {
    pub fn new() -> Self {
        let (c, n) = default_layout();
        Touch {
            c,
            n,
            enabled: true,
            screen: (16.0, 9.0),
            p: Vec::new(),
            pressed: [0; MAX_CONTROLS],
            tilt: [0.0; 4],
            feel: Feel { pair: 50, diagonal: 80, dpad_slide: true, method: FINGER_POINT, contact: 100 },
        }
    }

    pub fn controls(&self) -> &[Control] {
        &self.c[..self.n]
    }

    pub fn pressed(&self) -> &[u64] {
        &self.pressed[..self.n]
    }

    pub fn tilt(&self) -> [f32; 4] {
        self.tilt
    }

    pub fn tune(&mut self, feel: Feel) {
        self.feel = Feel {
            pair: feel.pair.clamp(0, 100),
            diagonal: feel.diagonal.clamp(0, 100),
            dpad_slide: feel.dpad_slide,
            method: feel.method.clamp(FINGER_POINT, BOTH),
            contact: feel.contact.clamp(50, 300),
        };
    }

    /// The screen's size, for the aspect in hit tests.
    pub fn screen(&mut self, w: f32, h: f32) {
        if w > 0.0 && h > 0.0 {
            self.screen = (w, h);
        }
    }

    fn holds_a_control(&self) -> bool {
        self.p.iter().any(|p| p.ctl != On::Nothing)
    }

    /// The app's own layout, the default one when empty. Fingers on the old layout are let go; true
    /// when that changed what the pad holds.
    pub fn set_layout(&mut self, c: &[Control]) -> bool {
        let changed = self.holds_a_control();
        self.p.clear();
        if c.is_empty() {
            (self.c, self.n) = default_layout();
        } else {
            self.n = c.len().min(MAX_CONTROLS);
            for (to, from) in self.c.iter_mut().zip(c) {
                *to = *from;
                to.label[7] = 0;
                if to.stick != 1 {
                    to.stick = 0;
                }
            }
        }
        self.pressed = [0; MAX_CONTROLS];
        self.tilt = [0.0; 4];
        changed
    }

    fn aspect(&self) -> f32 {
        self.screen.0 / self.screen.1
    }

    /// Distance from a control's centre in screen heights, with its parts.
    fn dist(&self, i: usize, x: f32, y: f32) -> (f32, f32, f32) {
        let (dx, dy) = ((x - self.c[i].x) * self.aspect(), y - self.c[i].y);
        ((dx * dx + dy * dy).sqrt(), dx, dy)
    }

    /// Each button and D-pad's distance from a point in its own radii (held ones count larger), FAR
    /// when out of reach. The ring beyond 1 radius is only for the middle between two buttons that can
    /// be pressed together, so a touch just outside a lone button is no press.
    fn reach(&self, held: u32, x: f32, y: f32) -> [f32; MAX_CONTROLS] {
        let mut s = [FAR; MAX_CONTROLS];
        for i in 0..self.n {
            let c = &self.c[i];
            if c.kind == STICK {
                continue;
            }
            let hold = match () {
                () if held >> i & 1 == 0 => 1.0,
                () if c.kind == DPAD => DPAD_HOLD,
                () => BUTTON_HOLD,
            };
            let v = self.dist(i, x, y).0 / c.r / hold;
            if v <= if c.kind == DPAD { DPAD_GRAB } else { BUTTON_GRAB } {
                s[i] = v;
            }
        }
        let mut keep = s;
        for i in 0..self.n {
            if self.c[i].kind != BUTTON || !(s[i] > 1.0 && s[i] < FAR) || held >> i & 1 != 0 {
                continue;
            }
            if !(0..self.n).any(|j| j != i && s[j] < FAR && chordable(&self.c[i], &self.c[j])) {
                keep[i] = FAR;
            }
        }
        keep
    }

    /// The control a new finger lands on.
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let s = self.reach(0, x, y);
        let mut best: Option<(usize, f32)> = None;
        for i in 0..self.n {
            let v = if self.c[i].kind == STICK {
                let v = self.dist(i, x, y).0 / self.c[i].r;
                if v.is_nan() || v > STICK_GRAB {
                    continue;
                }
                v
            } else if s[i] >= FAR {
                continue;
            } else {
                s[i]
            };
            if best.is_none_or(|(_, b)| v < b) {
                best = Some((i, v));
            }
        }
        best.map(|b| b.0)
    }

    /// What a finger presses at one point: the nearest control in reach, and the next nearest button
    /// too when the point lies between them by the slope `k` (0: never two). D-pad directions go to
    /// `dir` by the slope `kd`. Sticks are left out: a finger slides onto buttons and D-pads only.
    fn at_point(&self, held: u32, x: f32, y: f32, k: f32, kd: f32, dir: &mut u64) -> u32 {
        let s = self.reach(held, x, y);
        let nearest = |skip: Option<usize>, ok: &dyn Fn(usize) -> bool| {
            let mut best: Option<usize> = None;
            for i in 0..self.n {
                if s[i] < FAR && Some(i) != skip && ok(i) && best.is_none_or(|b| s[i] < s[b]) {
                    best = Some(i);
                }
            }
            best
        };
        let Some(best) = nearest(None, &|_| true) else { return 0 };
        let c = &self.c[best];
        if c.kind == DPAD {
            let (_, dx, dy) = self.dist(best, x, y);
            *dir |= dpad_dir(dx, dy, c.r, kd);
            return 1 << best;
        }
        let next = nearest(Some(best), &|i| chordable(c, &self.c[i]));
        let both = next.filter(|&n| k > 0.0 && s[best] >= s[n] * k);
        1 << best | both.map_or(0, |n| 1 << n)
    }

    /// What a finger on the buttons and the D-pad presses now.
    fn feel_of(&self, p: &mut Pointer) {
        let f = self.feel;
        if !f.dpad_slide && p.dir != 0 {
            return;
        }
        let (mut on, mut dir) = (0, 0);
        if f.method != CONTACT_AREA {
            let k = if f.pair > 0 { slope(f.pair) } else { 0.0 };
            on = self.at_point(p.on, p.x, p.y, k, slope(f.diagonal), &mut dir);
        }
        if f.method != FINGER_POINT {
            // the contact's centre and its four tips, each the one button or straight direction it lies on
            let (r, a) = (p.size * f.contact as f32 / 200.0, self.aspect());
            for (ox, oy) in [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                on |= self.at_point(p.on, p.x + ox * r / a, p.y + oy * r, 0.0, 1.0, &mut dir);
            }
        }
        p.on = on;
        p.dir = dir;
    }

    /// Every control's state from the fingers on them.
    fn update(&mut self) {
        self.pressed = [0; MAX_CONTROLS];
        self.tilt = [0.0; 4];
        for k in 0..self.p.len() {
            let p = self.p[k];
            let On::Control(ctl) = p.ctl else { continue };
            let c = self.c[ctl];
            if c.kind == STICK {
                let (_, dx, dy) = self.dist(ctl, p.x, p.y);
                let (mut sx, mut sy) = (dx / (c.r * STICK_FULL), -dy / (c.r * STICK_FULL));
                let m = (sx * sx + sy * sy).sqrt();
                if m > 1.0 {
                    sx /= m;
                    sy /= m;
                }
                if m < STICK_DEAD {
                    (sx, sy) = (0.0, 0.0);
                }
                let at = c.stick as usize * 2;
                (self.tilt[at], self.tilt[at + 1]) = (sx, sy);
                continue;
            }
            for i in 0..self.n {
                if p.on >> i & 1 != 0 {
                    self.pressed[i] |= if self.c[i].kind == DPAD { p.dir } else { self.c[i].buttons };
                }
            }
        }
    }

    /// One pointer event, x and y in screen coordinates. True when what the pad holds may have changed.
    pub fn event(&mut self, what: i32, id: i32, x: f32, y: f32, size: f32) -> bool {
        let size = if size > 0.0 { size.min(1.0) } else { 0.0 };
        let k = self.p.iter().rposition(|p| p.id == id);
        if what == action::CANCEL {
            let changed = self.holds_a_control();
            self.p.clear();
            self.update();
            return changed;
        }
        if what == action::DOWN || what == action::POINTER_DOWN {
            if k.is_some() || self.p.len() >= 16 {
                return false;
            }
            let ctl = if self.enabled { self.hit(x, y) } else { None };
            // a stick has one finger
            let ctl = ctl.filter(|&i| self.c[i].kind != STICK || !self.p.iter().any(|p| p.ctl == On::Control(i)));
            let mut p = Pointer { id, ctl: ctl.map_or(On::Nothing, On::Control), x, y, size, on: 0, dir: 0 };
            let Some(i) = ctl else {
                self.p.push(p);
                return false;
            };
            if self.c[i].kind != STICK {
                self.feel_of(&mut p);
            }
            self.p.push(p);
            self.update();
            return true;
        }
        let Some(k) = k else { return false };
        let mut p = self.p[k];
        (p.x, p.y, p.size) = (x, y, size);
        let on = p.ctl;
        if what == action::MOVE {
            if let On::Control(i) = on
                && self.c[i].kind != STICK
            {
                self.feel_of(&mut p);
            }
            self.p[k] = p;
            if on != On::Nothing {
                self.update();
            }
        } else if what == action::UP || what == action::POINTER_UP {
            self.p.swap_remove(k);
            if on != On::Nothing {
                self.update();
            }
        } else {
            self.p[k] = p;
            return false;
        }
        on != On::Nothing
    }

    /// The buttons and sticks the controls hold.
    pub fn pad(&self) -> (u64, [i32; 4]) {
        let b = self.pressed().iter().fold(0, |b, &p| b | p);
        (b, self.tilt.map(|v| (v * STICK_MAX as f32).round_ties_even() as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(t: &mut Touch, id: i32, x: f32, y: f32) -> bool {
        t.event(action::DOWN, id, x, y, 0.0)
    }

    #[test]
    fn a_button_and_a_stick() {
        let mut t = Touch::new();
        assert!(down(&mut t, 1, 0.935, 0.55));
        assert_eq!(t.pad().0, btn::A);
        assert!(down(&mut t, 2, 0.13, 0.60));
        assert!(t.event(action::MOVE, 2, 0.9, 0.60, 0.0));
        assert_eq!(t.pad().1, [32767, 0, 0, 0]);
        assert!(t.event(action::UP, 1, 0.935, 0.55, 0.0));
        assert_eq!(t.pad().0, 0);
        assert!(t.event(action::CANCEL, 0, 0.0, 0.0, 0.0));
        assert_eq!(t.pad(), (0, [0; 4]));
    }

    #[test]
    fn between_two_face_buttons_presses_both_and_hidden_controls_press_nothing() {
        let mut t = Touch::new();
        down(&mut t, 1, (0.935 + 0.87) / 2.0, (0.55 + 0.69) / 2.0);
        assert_eq!(t.pad().0, btn::A | btn::B);
        t.set_layout(&[]);
        t.enabled = false;
        assert!(!down(&mut t, 1, 0.935, 0.55));
        assert_eq!(t.pad().0, 0);
    }
}
