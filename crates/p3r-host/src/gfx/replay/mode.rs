//! The four mode switches `vka_exec.c` kept private (`g_origin_ll`, `g_queue_origin_ll`, `g_depth_zero`,
//! `g_present_ll`, at its line 39 and 90). Nothing else may reach them: only the six C names of
//! [`super::capi`] do, so they live here where a test can.

use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// `g_origin_ll`: 1 = lower left. The C loads and exchanges it atomically.
static ORIGIN_LL: AtomicI32 = AtomicI32::new(1);
/// `g_queue_origin_ll`: the submitting queue's raster origin, which flips its winding.
static QUEUE_ORIGIN_LL: AtomicI32 = AtomicI32::new(1);
/// `g_depth_zero`: 1 = near is 0.
static DEPTH_ZERO: AtomicI32 = AtomicI32::new(0);
/// `g_present_ll`: -1 until a window presents, then the device's origin.
static PRESENT_LL: AtomicI32 = AtomicI32::new(-1);

/// `vka_origin_ll` (vka_exec.c:84).
pub fn origin_ll() -> c_int {
    ORIGIN_LL.load(Relaxed)
}

/// `vka_queue_origin_ll` (vka_exec.c:85).
pub fn queue_origin_ll() -> c_int {
    QUEUE_ORIGIN_LL.load(Relaxed)
}

/// `vka_depth_zero` (vka_exec.c:86).
pub fn depth_zero() -> c_int {
    DEPTH_ZERO.load(Relaxed)
}

/// `mtl_set_origin_lower_left` (vka_exec.c:87): said when it changes.
pub fn set_origin_lower_left(on: c_int) {
    let v = (on != 0) as i32;
    if ORIGIN_LL.swap(v, Relaxed) != v {
        crate::vlog!("window origin: {}", if on != 0 { "lower left (the present flips the picture)" } else { "upper left" });
    }
}

/// `vka_rp_set_queue_origin` (vka_exec.c:88).
pub fn set_queue_origin(on: c_int) {
    QUEUE_ORIGIN_LL.store((on != 0) as i32, Relaxed);
}

/// `mtl_set_present_origin_lower_left` (vka_exec.c:91): the presented window's origin, captured at
/// `nvnWindowInitialize`.
pub fn set_present_origin_lower_left(on: c_int) {
    let v = (on != 0) as i32;
    let was = PRESENT_LL.swap(v, Relaxed);
    if was != v && v != ORIGIN_LL.load(Relaxed) {
        crate::vlog!(
            "window origin: the window was initialized under the {} origin and presents by it, the device has {} since",
            if v != 0 { "lower-left" } else { "upper-left" },
            if v != 0 { "upper-left" } else { "lower-left" }
        );
    }
}

/// `vka_present_origin_ll` (vka_exec.c:95): the device's origin until a window presents.
pub fn present_origin_ll() -> c_int {
    let v = PRESENT_LL.load(Relaxed);
    if v < 0 { ORIGIN_LL.load(Relaxed) } else { v }
}

/// `mtl_set_depth_zero` (vka_exec.c:97).
pub fn set_depth_zero(on: c_int) {
    DEPTH_ZERO.store((on != 0) as i32, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    // The four are one process's state: the tests take turns, and each puts them back the way the C starts them.
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let g = TURN.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        g
    }

    fn reset() {
        ORIGIN_LL.store(1, Relaxed);
        QUEUE_ORIGIN_LL.store(1, Relaxed);
        DEPTH_ZERO.store(0, Relaxed);
        PRESENT_LL.store(-1, Relaxed);
    }

    #[test]
    fn the_present_flips_by_the_device_until_a_window_says_otherwise() {
        let _turn = turn();
        // vka_exec.c:95: v < 0 answers vka_origin_ll().
        assert_eq!(present_origin_ll(), 1);
        set_origin_lower_left(0);
        assert_eq!(origin_ll(), 0);
        assert_eq!(present_origin_ll(), 0);
        set_present_origin_lower_left(1);
        assert_eq!(present_origin_ll(), 1);
        // and the device's own change no longer reaches it
        set_origin_lower_left(1);
        assert_eq!(present_origin_ll(), 1);
        reset();
    }

    #[test]
    fn a_window_that_agrees_with_the_device_says_nothing_and_a_change_of_it_does() {
        let _turn = turn();
        set_origin_lower_left(1);
        // vka_exec.c:93: said only when it changed and it is not the device's.
        set_present_origin_lower_left(1);
        assert_eq!(present_origin_ll(), 1);
        set_origin_lower_left(0);
        set_present_origin_lower_left(1);
        assert_eq!(present_origin_ll(), 1);
        reset();
    }

    #[test]
    fn the_device_origin_is_said_only_when_it_changes() {
        let _turn = turn();
        // vka_exec.c:87: the exchange's old value against the new one.
        set_origin_lower_left(1);
        assert_eq!(origin_ll(), 1);
        set_origin_lower_left(0);
        assert_eq!(origin_ll(), 0);
        set_origin_lower_left(0);
        assert_eq!(origin_ll(), 0);
        // any non-zero says lower left, as the C's `on != 0` does
        set_origin_lower_left(7);
        assert_eq!(origin_ll(), 1);
        reset();
    }

    #[test]
    fn the_queue_origin_and_the_depth_mode_are_plain() {
        let _turn = turn();
        assert_eq!(queue_origin_ll(), 1);
        assert_eq!(depth_zero(), 0);
        set_queue_origin(0);
        set_depth_zero(1);
        assert_eq!(queue_origin_ll(), 0);
        assert_eq!(depth_zero(), 1);
        set_depth_zero(0);
        assert_eq!(depth_zero(), 0);
        reset();
    }
}
