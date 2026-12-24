//! Frame generation in the present (`vka_framegen.c`). The present thread hands each game frame to
//! [`vka_fg_frame`] before it presents it; the generated frames come back as images of their own, which
//! it shows before the game frame, each held for an equal share of the game's frame interval (display
//! timing). The engine is Bloodframe ([`bloodframe`]); the arithmetic is [`pace`].
//!
//! Settings: `DM_LSFG=1`, `DM_LSFG_MULT=2..4`, `DM_LSFG_TARGET=0|fps`, `DM_LSFG_FLOW=0` (auto) or
//! 25..100 (%), changed while running by `framegen::set`.

pub mod pace;

#[cfg(all(target_os = "android", not(test)))]
mod bloodframe;
#[cfg(all(target_os = "android", not(test)))]
mod present;
#[cfg(all(target_os = "android", not(test)))]
pub use present::{enabled, set, status};
