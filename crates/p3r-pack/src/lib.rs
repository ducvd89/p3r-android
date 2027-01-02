//! "Prepare": reads the player's game file (and, in the targets to come, makes a pack of it).
//!
//! The `.nup` reader and SHA-256 are the host's own source files, compiled into this crate as well.

#![allow(clippy::too_many_arguments)]

/// The host's log line, for the shared reader.
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::report::line(&format!($($arg)*))
    };
}

#[path = "../../p3r-host/src"]
pub mod host {
    pub mod nup;
    pub mod sha256;
}

pub mod bc7;
pub mod build;
pub mod cli;
pub mod cooked;
pub mod enemy;
pub mod input;
pub mod live;
pub mod map;
pub mod overlay;
pub mod pack;
pub mod png;
pub mod profile;
pub mod report;
pub mod rewrite;
pub mod sha;
pub mod shaders;
pub mod translation;

pub use host::{nup, sha256};
pub use input::{Error, Result};
