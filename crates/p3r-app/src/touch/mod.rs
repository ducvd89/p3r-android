//! The on-screen controls' layout: where each control sits on a screen, what the host is told, and the
//! stored form. Java draws and takes the fingers; `dev.p3r.touch.Layouts` calls in through `jni`.
//!
//! Controls are in a fixed order. A layout the player changed is one row per control, `x y size shown`:
//! the centre as a fraction of the screen, NaN where the default holds.

mod jni;

use crate::json::{self, Value};

/// Host kinds; `MENU` stays in the app.
const BUTTON: i32 = 0;
const STICK: i32 = 1;
const DPAD: i32 = 2;
const MENU: i32 = -1;

/// Name, host kind, button bits (the Switch's order), stick number, radius in dp.
const CONTROLS: [(&str, i32, u32, i32, f32); 16] = [
    ("zl", BUTTON, 1 << 8, 0, 28.0),
    ("l", BUTTON, 1 << 6, 0, 28.0),
    ("zr", BUTTON, 1 << 9, 0, 28.0),
    ("r", BUTTON, 1 << 7, 0, 28.0),
    ("minus", BUTTON, 1 << 11, 0, 26.0),
    ("plus", BUTTON, 1 << 10, 0, 26.0),
    ("stick_l", STICK, 0, 0, 58.0),
    ("dpad", DPAD, 0xf000, 0, 58.0),
    ("stick_r", STICK, 0, 1, 52.0),
    ("a", BUTTON, 1 << 0, 0, 26.0),
    ("b", BUTTON, 1 << 1, 0, 26.0),
    ("x", BUTTON, 1 << 2, 0, 26.0),
    ("y", BUTTON, 1 << 3, 0, 26.0),
    ("l3", BUTTON, 1 << 4, 0, 26.0),
    ("r3", BUTTON, 1 << 5, 0, 26.0),
    ("menu", MENU, 0, 0, 26.0),
];
pub const COUNT: usize = CONTROLS.len();
const MENU_AT: usize = COUNT - 1;
/// Per control in `placed`: x, y, radius (pixels), shown. In a change: x, y, size, shown.
pub const ROW: usize = 4;

/// Distance between the face buttons' centre and each of them, in their radius.
const DIAMOND: f32 = 1.75;

#[derive(Clone, Copy)]
pub struct Screen {
    pub width: f32,
    pub height: f32,
    pub density: f32,
    /// The camera cut-out's insets.
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// The largest corner radius.
    pub corner: f32,
}

pub fn unchanged() -> [f32; COUNT * ROW] {
    let mut v = [f32::NAN; COUNT * ROW];
    for row in v.chunks_exact_mut(ROW) {
        row[2] = 1.0;
    }
    v
}

/// The default centre of a control in dp within the safe area (`w` by `h`), offsets spread by `k`.
fn default_place(i: usize, w: f32, h: f32, k: f32) -> (f32, f32) {
    let name = CONTROLS[i].0;
    let face = |dx: f32, dy: f32, cx: f32, cy: f32| (cx + dx * DIAMOND * 26.0 * k, cy + dy * DIAMOND * 26.0 * k);
    if w >= h {
        // Thumbs rest low: everything hangs from the bottom corners, the shoulders too on a tall screen.
        let top = (h - 326.0 * k).max(34.0 * k);
        let (fx, fy) = (w - 90.0 * k, h - 180.0 * k);
        match name {
            "zl" => (38.0 * k, top),
            "l" => (104.0 * k, top),
            "zr" => (w - 38.0 * k, top),
            "r" => (w - 104.0 * k, top),
            "stick_l" => (82.0 * k, h - 180.0 * k),
            "dpad" => (182.0 * k, h - 68.0 * k),
            "stick_r" => (w - 178.0 * k, h - 64.0 * k),
            "a" => face(1.0, 0.0, fx, fy),
            "b" => face(0.0, 1.0, fx, fy),
            "x" => face(0.0, -1.0, fx, fy),
            "y" => face(-1.0, 0.0, fx, fy),
            "l3" => (182.0 * k, h - 164.0 * k),
            "r3" => (w - 178.0 * k, h - 150.0 * k),
            "minus" => (w / 2.0 - 64.0 * k, 32.0 * k),
            "plus" => (w / 2.0 + 64.0 * k, 32.0 * k),
            _ => (w / 2.0, 32.0 * k),
        }
    } else {
        let (fx, fy) = (w - 86.0 * k, h - 214.0 * k);
        let top = h - 334.0 * k;
        match name {
            "zl" => (36.0 * k, top),
            "l" => (100.0 * k, top),
            "zr" => (w - 36.0 * k, top),
            "r" => (w - 100.0 * k, top),
            "stick_l" => (76.0 * k, h - 214.0 * k),
            "dpad" => (100.0 * k, h - 78.0 * k),
            "stick_r" => (w - 96.0 * k, h - 74.0 * k),
            "a" => face(1.0, 0.0, fx, fy),
            "b" => face(0.0, 1.0, fx, fy),
            "x" => face(0.0, -1.0, fx, fy),
            "y" => face(-1.0, 0.0, fx, fy),
            "l3" => (w / 2.0 - 28.0 * k, h - 150.0 * k),
            "r3" => (w / 2.0 + 28.0 * k, h - 150.0 * k),
            "minus" => (w / 2.0 - 64.0 * k, 32.0 * k),
            "plus" => (w / 2.0 + 64.0 * k, 32.0 * k),
            _ => (w / 2.0, 32.0 * k),
        }
    }
}

/// Every control on this screen: `x, y, radius, shown`, in pixels.
pub fn arrange(s: Screen, size_percent: i32, change: &[f32]) -> [f32; COUNT * ROW] {
    let d = if s.density > 0.0 { s.density } else { 1.0 };
    let corner = s.corner * 0.3; // how far a rounded corner reaches in along its diagonal
    let (left, top) = (s.left.max(corner), s.top.max(corner * 0.5));
    let (right, bottom) = (s.right.max(corner), s.bottom.max(corner * 0.5));
    let (w, h) = (((s.width - left - right) / d).max(1.0), ((s.height - top - bottom) / d).max(1.0));
    // A small screen shrinks a little, never below 48 dp buttons; a large Size stops where clusters would meet.
    let fit = (w.min(h) / 360.0).clamp(0.93, 1.0);
    let room = if w >= h { (w / 500.0).min(h / 326.0) } else { (w / 360.0).min(h / 640.0) }.max(fit);
    let want = size_percent.clamp(60, 150) as f32 / 100.0 * fit;
    let (spread, grow) = (want.min(room), want.min(room * 1.12));
    let mut out = [0.0; COUNT * ROW];
    for (i, row) in out.chunks_exact_mut(ROW).enumerate() {
        let own = change.get(i * ROW..(i + 1) * ROW).unwrap_or(&[f32::NAN; ROW]);
        let size = if own[2].is_finite() { own[2].clamp(0.5, 2.5) } else { 1.0 };
        let r = CONTROLS[i].4 * grow * size * d;
        let (dx, dy) = default_place(i, w, h, spread);
        let x = if own[0].is_finite() { own[0] * s.width } else { left + dx * d };
        let y = if own[1].is_finite() { own[1] * s.height } else { top + dy * d };
        let shown = match () {
            () if i == MENU_AT => true,
            () if own[3].is_finite() => own[3] != 0.0,
            () => !matches!(CONTROLS[i].0, "l3" | "r3"),
        };
        // wholly on the screen, whatever was stored
        let x = x.clamp(r.min(s.width / 2.0), (s.width - r).max(s.width / 2.0));
        let y = y.clamp(r.min(s.height / 2.0), (s.height - r).max(s.height / 2.0));
        row.copy_from_slice(&[x, y, r, if shown { 1.0 } else { 0.0 }]);
    }
    out
}

/// What `Host.touchControlsSet` takes: the shown controls but the menu, in order.
pub fn host_controls(placed: &[f32], width: f32, height: f32) -> Vec<f32> {
    let mut out = Vec::new();
    for (&(_, kind, bits, stick, _), row) in CONTROLS.iter().zip(placed.chunks_exact(ROW)) {
        if kind != MENU && row[3] != 0.0 {
            out.extend([kind as f32, bits as f32, stick as f32, row[0] / width, row[1] / height, row[2] / height]);
        }
    }
    out
}

/// The stored text: one line per control that differs from the default.
pub fn encode(change: &[f32]) -> String {
    let mut out = String::new();
    for (c, row) in CONTROLS.iter().zip(change.chunks_exact(ROW)) {
        if row[0].is_finite() || row[2] != 1.0 || row[3].is_finite() {
            out.push_str(&format!("{} {} {} {} {}\n", c.0, row[0], row[1], row[2], row[3]));
        }
    }
    out
}

pub fn decode(text: &str) -> [f32; COUNT * ROW] {
    let mut out = unchanged();
    for line in text.lines() {
        let mut f = line.split(' ');
        let name = f.next().unwrap_or("");
        let v: Vec<f32> = f.filter_map(|v| v.parse().ok()).collect();
        if let (Some(i), 4) = (CONTROLS.iter().position(|c| c.0 == name), v.len()) {
            out[i * ROW..(i + 1) * ROW].copy_from_slice(&v);
        }
    }
    out
}

/// The layout the player made in the earlier app, for a screen of this size: the JSON the game's own
/// (`own`) or every game's (`all`) preference holds. None when neither has a screen of this orientation.
pub fn carry(own: &str, all: &str, width: f32, height: f32) -> Option<[f32; COUNT * ROW]> {
    let docs = [own, all].map(|t| json::parse(t).ok());
    let controls = docs.iter().flatten().find_map(|d| nearest_screen(d, width / height.max(1.0)))?;
    let mut out = unchanged();
    for c in controls {
        // the old Home button opened the menu
        let id = match c.text_or("id", "") {
            "home" if c.text_or("shown", "true") == "true" => "menu",
            id => id,
        };
        let Some(i) = CONTROLS.iter().position(|k| k.0 == id) else { continue };
        let number = |key: &str| c.text_or(key, "").parse::<f32>().ok().filter(|v| v.is_finite());
        let (Some(x), Some(y)) = (number("x"), number("y")) else { continue };
        let shown = if c.text_or("shown", "true") == "false" { 0.0 } else { 1.0 };
        out[i * ROW..(i + 1) * ROW].copy_from_slice(&[x, y, number("size").unwrap_or(1.0), shown]);
    }
    Some(out)
}

/// The controls of the stored screen ("20x9") of the same orientation whose shape is closest.
fn nearest_screen(doc: &Value, aspect: f32) -> Option<&[Value]> {
    let shape = |name: &str| -> Option<f32> {
        let (w, h) = name.split_once('x')?;
        Some(w.parse::<f32>().ok()? / h.parse::<f32>().ok().filter(|&h| h > 0.0)?)
    };
    doc.map("screens")?
        .iter()
        .filter_map(|(name, v)| Some(((shape(name)?, v.list("controls")?), name)))
        .filter(|((a, _), _)| (*a >= 1.0) == (aspect >= 1.0))
        .min_by(|((a, _), _), ((b, _), _)| (a / aspect).ln().abs().total_cmp(&(b / aspect).ln().abs()))
        .map(|((_, c), _)| c)
}

#[cfg(test)]
mod tests;
