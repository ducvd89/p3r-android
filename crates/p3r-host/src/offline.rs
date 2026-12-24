//! Everything the host does not have: network, sockets, friends, local wireless, the shop. Each call
//! answers as a console with none of it, so the game takes its offline paths. The exact answers matter:
//! the game waits on some of them at boot.

pub mod addons;
pub mod eventfd;

#[cfg(target_os = "android")]
mod friends;
#[cfg(target_os = "android")]
mod net;
#[cfg(target_os = "android")]
mod shop;
#[cfg(target_os = "android")]
mod sockets;
