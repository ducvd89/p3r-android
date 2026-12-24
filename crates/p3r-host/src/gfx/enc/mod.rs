//! The command encoder (`vka_enc.c`): the replay thread's `vkCmd*` calls are copied into a ring and made
//! on a thread of their own, so its own work and the driver's recording run side by side.

pub mod ring;

// The records, the wrappers and the groups need the `vk` table, which is Android's; on the Mac they are
// built only for their tests, where nothing calls them.
#[cfg(any(test, target_os = "android"))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod calls;
#[cfg(any(test, target_os = "android"))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod pace;
#[cfg(target_os = "android")]
pub mod live;
