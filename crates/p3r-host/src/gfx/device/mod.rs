//! Starting the device: [`start`] is `init_once` of the old vka_dev.c, and the rest is what it calls.
//!
//! [`auto`] is the arithmetic the choices key on, without Vulkan; [`exts`] is the extension and feature
//! choice, also without Vulkan; [`facts`] is the readiness check's text, also without Vulkan. [`hooks`],
//! [`probe`], [`readiness`] and [`start`] are the Android side: the memory probes, the host's
//! floating-point environment, the descriptor lock and the launcher's device check.

pub mod auto;
pub mod exts;
pub mod facts;
#[cfg(all(target_os = "android", not(test)))]
pub mod start;

#[cfg(all(target_os = "android", not(test)))]
pub mod hooks;
#[cfg(all(target_os = "android", not(test)))]
pub mod probe;
#[cfg(all(target_os = "android", not(test)))]
pub mod readiness;
