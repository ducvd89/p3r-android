//! The live control file (DM_CTL): lines the app, or a developer over adb, appends while the game runs.
//!
//! `env K=V`, `shot <path>`, `dump`, the graphics lines (`screenshot`, `capture`, `stats`, `shlib`),
//! and key presses: `A`, `L+R~0.5` (hold seconds), `LUp`, `L-0.6/0.4`, `Shake`.

use super::{STICK_MAX, btn};

/// How long a key press is held when the line does not say.
const HOLD_S: f64 = 0.15;

const NAMES: [&str; 16] = ["A", "B", "X", "Y", "LS", "RS", "L", "R", "ZL", "ZR", "Plus", "Minus", "Left", "Up", "Right", "Down"];

#[derive(Default, PartialEq, Debug)]
pub struct Press {
    pub buttons: u64,
    pub axes: [i32; 4],
    pub hold_s: f64,
    /// Key names that mean nothing.
    pub unknown: Vec<String>,
}

#[derive(PartialEq, Debug)]
pub enum Line<'a> {
    Dump,
    Shot(&'a str),
    Env(&'a str, &'a str),
    /// The graphics layer may take it; else it is a key press.
    Other(&'a str),
    Nothing,
}

pub fn parse(line: &str) -> Line<'_> {
    if line.is_empty() || line.starts_with('#') {
        Line::Nothing
    } else if line == "dump" {
        Line::Dump
    } else if let Some(path) = line.strip_prefix("shot ") {
        Line::Shot(path)
    } else if let Some(kv) = line.strip_prefix("env ") {
        kv.split_once('=').map_or(Line::Nothing, |(k, v)| Line::Env(k, v))
    } else {
        Line::Other(line)
    }
}

/// `L<x>/<y>` or `R<x>/<y>`, each -1..1, y up.
fn tilt(key: &str) -> Option<(usize, i32, i32)> {
    let at = match key.as_bytes().first()? {
        b'L' => 0,
        b'R' => 2,
        _ => return None,
    };
    let (x, y) = key[1..].split_once('/')?;
    let (x, y): (f32, f32) = (x.trim().parse().ok()?, y.trim().parse().ok()?);
    let full = |v: f32| (v * STICK_MAX as f32).round_ties_even() as i32;
    (x.abs() <= 1.0 && y.abs() <= 1.0).then(|| (at, full(x), full(y)))
}

pub fn press(line: &str) -> Press {
    let (keys, hold_s) = match line.split_once('~') {
        Some((k, h)) => (k, h.trim().parse().unwrap_or(0.0)),
        None => (line, HOLD_S),
    };
    let mut p = Press { hold_s, ..Press::default() };
    for key in keys.split('+').filter(|k| !k.is_empty()) {
        if let Some(b) = NAMES.iter().position(|n| n.eq_ignore_ascii_case(key)) {
            p.buttons |= 1 << b;
            continue;
        }
        if key.eq_ignore_ascii_case("Shake") {
            p.buttons |= btn::SHAKE;
            continue;
        }
        // a stick fully pushed: LLeft, LUp, ... RDown
        let full = ["Left", "Up", "Right", "Down"].iter().enumerate().find_map(|(d, dir)| {
            let (stick, rest) = key.split_at_checked(1)?;
            let at = if stick.eq_ignore_ascii_case("L") { 0 } else if stick.eq_ignore_ascii_case("R") { 2 } else { return None };
            rest.eq_ignore_ascii_case(dir).then_some((at, d))
        });
        if let Some((at, d)) = full {
            let (axis, v) = [(0, -STICK_MAX), (1, STICK_MAX), (0, STICK_MAX), (1, -STICK_MAX)][d];
            p.axes[at + axis] = v;
        } else if let Some((at, x, y)) = tilt(key) {
            (p.axes[at], p.axes[at + 1]) = (x, y);
        } else {
            p.unknown.push(key.to_string());
        }
    }
    p
}

#[cfg(all(target_os = "android", not(test)))]
mod reader {
    use super::*;
    use std::ffi::{CString, c_char, c_int};
    use std::io::{BufRead, BufReader, Seek, SeekFrom};
    use std::time::Duration;

    unsafe extern "C" {
        // crash.c
        fn crash_dump_now(why: *const c_char);
        // gfx/ctl/live.rs, gfx/ctl/shot.rs
        fn dm_gfx_shot_at(frame: i64, path: *const c_char);
        fn dm_gfx_ctl_env(key: *const c_char, value: *const c_char);
        fn dm_gfx_ctl(line: *const c_char) -> c_int;
    }

    fn run(line: &str) {
        let c = |s: &str| CString::new(s).unwrap_or_default();
        match parse(line) {
            Line::Nothing => {}
            // SAFETY: a NUL-terminated string; the call only reads it.
            Line::Dump => unsafe { crash_dump_now(c"DM_CTL dump".as_ptr()) },
            Line::Shot(path) => {
                // SAFETY: the path is copied by the callee.
                unsafe { dm_gfx_shot_at(1, c(path).as_ptr()) };
                crate::log!("DM_CTL: screenshot of the next frame → {path}");
            }
            // SAFETY: two NUL-terminated strings the callee copies.
            Line::Env(k, v) => unsafe { dm_gfx_ctl_env(c(k).as_ptr(), c(v).as_ptr()) },
            Line::Other(line) => {
                // SAFETY: a NUL-terminated line the callee only reads.
                if unsafe { dm_gfx_ctl(c(line).as_ptr()) } != 0 {
                    return;
                }
                let p = press(line);
                for k in &p.unknown {
                    crate::log!("[RED] DM_CTL unknown key name: {k}");
                }
                crate::log!("DM_CTL: press {:#x} (hold {:.2} s)", p.buttons, p.hold_s);
                crate::input::npad::NPAD.set_script(p.buttons, p.axes);
                std::thread::sleep(Duration::from_secs_f64(p.hold_s.clamp(0.0, 600.0)));
                crate::input::npad::NPAD.set_script(0, [0; 4]);
            }
        }
    }

    /// Runs the whole lines appended since `off`; a line still being written waits for the next pass.
    fn poll(path: &str, off: &mut u64) {
        let Ok(mut f) = std::fs::File::open(path) else { return };
        let Ok(len) = f.metadata().map(|m| m.len()) else { return };
        if len < *off {
            *off = 0; // written anew
        }
        if f.seek(SeekFrom::Start(*off)).is_err() {
            return;
        }
        let mut f = BufReader::new(f);
        let mut line = Vec::new();
        while f.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) && line.ends_with(b"\n") {
            *off += line.len() as u64;
            line.pop();
            if line.ends_with(b"\r") {
                line.pop();
            }
            run(&String::from_utf8_lossy(&line));
            line.clear();
        }
    }

    pub fn start() {
        let Some(path) = crate::env::non_empty("DM_CTL") else { return };
        // what is there already was for an earlier run
        let mut off = std::fs::metadata(&path).map_or(0, |m| m.len());
        crate::log!("DM_CTL: reading key presses and screenshot requests from {path}");
        let spawned = std::thread::Builder::new().name("dm ctl".into()).spawn(move || loop {
            poll(&path, &mut off);
            std::thread::sleep(Duration::from_millis(100));
        });
        if spawned.is_err() {
            crate::log!("[RED] DM_CTL: no thread for the control file");
        }
    }
}
#[cfg(all(target_os = "android", not(test)))]
pub use reader::start;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_the_app_writes() {
        assert_eq!(parse("env DM_BF_PERF=1"), Line::Env("DM_BF_PERF", "1"));
        assert_eq!(parse("env DM_X=a=b"), Line::Env("DM_X", "a=b"));
        assert_eq!(parse("env DM_X"), Line::Nothing);
        assert_eq!(parse("shot /sdcard/a b.png"), Line::Shot("/sdcard/a b.png"));
        assert_eq!(parse("shlib /x"), Line::Other("shlib /x"));
        assert_eq!(parse("# note"), Line::Nothing);
    }

    #[test]
    fn key_presses() {
        let p = press("A+zr+Shake~0.5");
        assert_eq!((p.buttons, p.hold_s, p.unknown.len()), (btn::A | btn::ZR | btn::SHAKE, 0.5, 0));
        assert_eq!(press("LLeft+RUp").axes, [-32767, 0, 0, 32767]);
        assert_eq!(press("L-0.6/0.4").axes, [-19660, 13107, 0, 0]);
        assert_eq!(press("R0.5/-1").axes, [0, 0, 16384, -32767]);
        assert_eq!(press("Left").buttons, btn::LEFT);
        assert_eq!(press("Q+L2/0+é").unknown, ["Q", "L2/0", "é"]);
        assert_eq!(press("B").hold_s, HOLD_S);
    }
}
