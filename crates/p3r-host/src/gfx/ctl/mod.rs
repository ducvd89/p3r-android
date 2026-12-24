//! Live control of a running replay (`vka_ctl.c`).
//!
//! The host's control reader (a thread polling the file `DM_CTL` points at) hands its Android-only lines
//! here: `env`, `capture`, `screenshot`, `stats` and `shlib`. Every answer is a log line starting
//! `[vk] ctl:`.
//!
//! [`png`] is the screenshot's pixels and its PNG, without Vulkan: the conversion of the window
//! texture's texels to RGB and the file's chunks.

#[cfg(all(target_os = "android", not(test)))]
mod live;
#[cfg(all(target_os = "android", not(test)))]
pub use live::env_changed;
#[allow(dead_code)]
pub mod png;
#[cfg(all(target_os = "android", not(test)))]
mod shot;
pub mod switches;
