//! CPU scheduling for the replay on Android (`vka_perf.c`): what Apple's time-constraint policy does for
//! nvn_mtl.m's present thread, here an ADPF performance hint session whose threads are the ones that
//! carry a frame and whose target is the present period, plus the pace line that says what decides a
//! dynamic interval's frame rate and the long-frame line's attribution.
//!
//! [`pace`] is the window's arithmetic, [`lines`] its texts, [`files`] the `/proc` and sysfs readers,
//! [`threads`] the sampler and [`hint`] the session; [`live`] is the Android side.

pub mod files;
pub mod lines;
pub mod pace;
pub mod threads;

#[cfg(all(target_os = "android", not(test)))]
pub mod hint;
#[cfg(all(target_os = "android", not(test)))]
pub mod live;
#[cfg(all(target_os = "android", not(test)))]
pub mod passes;
