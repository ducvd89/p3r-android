//! The smaller SDK services, by what they are about: time, shared fonts, the vsync event, the SDK's log
//! and abort, the profanity filter and a few system queries.

#[cfg(target_os = "android")]
mod diag;
pub mod fonts;
#[cfg(target_os = "android")]
mod profanity;
#[cfg(target_os = "android")]
mod system;
#[cfg(target_os = "android")]
mod time;
#[cfg(target_os = "android")]
mod vsync;
