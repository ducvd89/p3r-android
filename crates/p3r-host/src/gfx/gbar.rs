//! The game's barriers between compute dispatches (`vka_gbar.c`), the Vulkan side: [`rule`] decides.
//!
//! To see every work command, the `vk` table's entries for them go through here ([`vka_gbar_install`], on
//! top of the command encoder's). State commands, and the draws and clears inside a pass (a pass begins
//! with a work command), are not wrapped. Commands into another command buffer pass straight through.

pub mod rule;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
