//! The controller: what the game reads through nn::hid, the Android controllers and on-screen controls
//! that feed it, motion, rumble, the live control file, and the app's suspend and resume.

pub mod control;
pub mod input_map;
pub mod join;
pub mod lifecycle;
pub mod motion;
pub mod npad;
pub mod pads;
pub mod rumble;
pub mod touch;

// these call into the host's C, so test builds leave them out
#[cfg(all(target_os = "android", not(test)))]
mod hid;
#[cfg(all(target_os = "android", not(test)))]
pub(crate) mod launcher;
#[cfg(all(target_os = "android", not(test)))]
pub(crate) mod sensors;

/// nn::hid::NpadButton bits.
pub mod btn {
    pub const A: u64 = 1 << 0;
    pub const B: u64 = 1 << 1;
    pub const X: u64 = 1 << 2;
    pub const Y: u64 = 1 << 3;
    pub const LS: u64 = 1 << 4;
    pub const RS: u64 = 1 << 5;
    pub const L: u64 = 1 << 6;
    pub const R: u64 = 1 << 7;
    pub const ZL: u64 = 1 << 8;
    pub const ZR: u64 = 1 << 9;
    pub const PLUS: u64 = 1 << 10;
    pub const MINUS: u64 = 1 << 11;
    pub const LEFT: u64 = 1 << 12;
    pub const UP: u64 = 1 << 13;
    pub const RIGHT: u64 = 1 << 14;
    pub const DOWN: u64 = 1 << 15;
    /// Not a button: the controller is shaken while set. It moves the six-axis sensor and never
    /// reaches the game's buttons.
    pub const SHAKE: u64 = 1 << 63;
}

/// Full tilt of a stick.
pub const STICK_MAX: i32 = 32767;
/// Npads No1..No8.
pub const PLAYERS: usize = 8;

/// The host's clock and the guest's, which stands still while the app is suspended.
pub mod clock {
    #[cfg(all(target_os = "android", not(test)))]
    unsafe extern "C" {
        // hle_os.c
        pub safe fn now_ns() -> u64;
        pub safe fn guest_ns() -> u64;
    }

    #[cfg(any(not(target_os = "android"), test))]
    pub fn now_ns() -> u64 {
        static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        1_000_000_000 + T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }

    #[cfg(any(not(target_os = "android"), test))]
    pub fn guest_ns() -> u64 {
        now_ns()
    }
}

pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
