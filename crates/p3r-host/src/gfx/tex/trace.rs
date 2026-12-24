//! `DM_VK_B2T_SNAP=<VkFormat>` (`vka_tex.c` 1808-1820 and 1852-1867): a diagnostic the player's own
//! fault may need again. It traces every content event of a 3D image of that format — made, an upload
//! from game memory, memory of its own, a remake that copies it, and each GPU write — with the image's
//! state. Each line names the place in the source that caused it (the C: the caller's address).
//!
//! [`vol`] writes the first 3000 lines; [`note`] says each (serial, place) once, at most 64 of them.

use super::sys;
use super::whole::Img;
use std::panic::Location;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

/// `DM_VK_B2T_SNAP`, read once: -2 not read yet, -1 off, else the format.
static FMT: AtomicI32 = AtomicI32::new(-2);

/// The switch, read once: C's `e && *e ? atoi(e) : -1`, so an empty value is off.
fn snap() -> i32 {
    let f = FMT.load(Ordering::Relaxed);
    if f != -2 {
        return f;
    }
    let v = crate::env::non_empty("DM_VK_B2T_SNAP").map_or(-1, |s| crate::env::atoi(&s));
    FMT.store(v, Ordering::Relaxed);
    v
}

/// The switch read again, for the tests: the C reads it once per process.
#[cfg(test)]
fn reset() {
    FMT.store(-2, Ordering::Relaxed);
}

/// The lines [`vol`] has written.
static VOL: AtomicU32 = AtomicU32::new(0);
/// The (serial, place) pairs [`note`] has said.
static SEEN: Mutex<Vec<(u64, &'static Location<'static>)>> = Mutex::new(Vec::new());

/// `vol_trace`: every content event of a 3D image of the snapped format. `what` says which one.
#[track_caller]
pub fn vol(im: *mut Img, what: &'static str) {
    let at = Location::caller();
    let fmt = snap();
    if fmt < 0 || im.is_null() {
        return;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).f.vk != fmt || (*im).depth <= 1 } {
        return;
    }
    if VOL.fetch_add(1, Ordering::Relaxed) >= 3000 {
        return;
    }
    // SAFETY: im is a live image.
    unsafe {
        sys::log(&format!(
            "vol trace: serial {} ({}x{}x{}) {}, at {}:{}; mem {:p} from_mem {} mode {} gpu_owned {} zero-shared {}, frame {} ({})",
            (*im).serial,
            (*im).w,
            (*im).h,
            (*im).depth,
            what,
            at.file(),
            at.line(),
            (*im).mem,
            (*im).from_mem,
            (*im).mode,
            (*im).gpu_owned,
            if (*im).m.z() { 1 } else { 0 },
            sys::frame(),
            wall()
        ));
    }
}

/// `own_note`: each GPU write into a 3D image of the snapped format, once per image and writing path.
#[track_caller]
pub fn note(im: *mut Img) {
    let place = Location::caller();
    let fmt = snap();
    if fmt < 0 || im.is_null() {
        return;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).f.vk != fmt || (*im).depth <= 1 } {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: im is a live image.
    let serial = unsafe { (*im).serial };
    if seen.iter().any(|&(s, p)| s == serial && p == place) {
        return;
    }
    if seen.len() < 64 {
        seen.push((serial, place));
    }
    let n = seen.len();
    drop(seen);
    if n >= 64 {
        return;
    }
    // SAFETY: im is a live image.
    unsafe {
        sys::log(&format!(
            "b2t snap: GPU write into serial {} ({}x{}x{}, VkFormat {}) at {}:{}, frame {} ({})",
            serial,
            (*im).w,
            (*im).h,
            (*im).depth,
            fmt,
            place.file(),
            place.line(),
            sys::frame(),
            wall()
        ));
    }
}

/// The wall clock as the C prints it: whole seconds and the millisecond part, three digits.
fn wall() -> String {
    let ns = sys::wall_ns();
    format!("{}.{:03}", ns / 1_000_000_000, (ns / 1_000_000) % 1000)
}

/// Both counters, for the tests.
pub fn counts() -> (u32, usize) {
    (VOL.load(Ordering::Relaxed), SEEN.lock().unwrap_or_else(|e| e.into_inner()).len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vka::tex::Fmt;
    use std::sync::Mutex;

    /// The switch is read once for the whole process, and [`VOL`] and [`SEEN`] are process-wide, so every
    /// case is one test, in order.
    static ON: Mutex<()> = Mutex::new(());
    const VK: i32 = 37;

    fn the_copy(im: *mut Img) {
        note(im);
    }
    fn the_clear(im: *mut Img) {
        note(im);
    }
    fn img(vk: i32, depth: u32, serial: u64) -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk, view: 0, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).depth = depth;
            (*im).serial = serial;
            (*im).w = 8;
            (*im).h = 8;
            (*im).mode = 2;
        }
        im
    }

    #[test]
    fn the_trace_follows_the_switch() {
        let g = ON.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: no other test reads the environment while this guard is held.
        unsafe { std::env::set_var("DM_VK_B2T_SNAP", "") };
        reset();
        // off: an empty value is off, the switch is read once, and nothing is traced
        assert_eq!(snap(), -1);
        assert_eq!(snap(), -1);
        let im = img(VK, 4, 9);
        vol(im, "made");
        the_copy(im);
        assert!(sys::logs().is_empty());
        // SAFETY: as above.
        unsafe { std::env::set_var("DM_VK_B2T_SNAP", VK.to_string()) };
        reset();
        assert_eq!(snap(), VK);
        sys::take_logs();
        // on: a 3D image of that format is traced, a 2D one and another format are not
        vol(im, "made");
        let logs = sys::logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].1.contains("vol trace: serial 9 (8x8x4) made, at "));
        assert!(logs[0].1.contains("mem 0x0 from_mem 0 mode 2 gpu_owned 0 zero-shared 0, frame"));
        vol(img(VK, 1, 9), "made");
        vol(img(VK + 1, 4, 9), "made");
        assert_eq!(sys::logs().len(), 1);
        // note says each (serial, place) once
        the_copy(im);
        the_copy(im);
        the_clear(im);
        let logs = sys::logs();
        assert_eq!(logs.len(), 3);
        assert!(logs[1].1.contains("b2t snap: GPU write into serial 9 (8x8x4, VkFormat 37) at "));
        assert_ne!(logs[1].1, logs[2].1, "each writer is named");
        the_copy(img(VK, 1, 9));
        assert_eq!(sys::logs().len(), 3);
        // and at most 64 of them
        for k in 0..70 {
            the_copy(img(VK, 4, 1000 + k as u64));
        }
        assert_eq!(counts().1, 64);
        let before = sys::logs().len();
        the_copy(img(VK, 4, 2000));
        assert_eq!(sys::logs().len(), before);
        drop(g);
    }
}
