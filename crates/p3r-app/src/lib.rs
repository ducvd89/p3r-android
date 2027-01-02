//! `libp3rapp.so`: what the app's Java calls. `java/` has the entry points, one line each; the work is in
//! plain functions, tested on the Mac.

/// The host files compiled in below report through this.
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::applog::line(&format!($($arg)*))
    };
}

mod applog;
pub mod battle;
pub mod drivers;
pub mod facts;
/// The host's journaled swap: a restore must finish a swap by exactly the host's rules.
#[allow(dead_code)]
#[path = "../../p3r-host/src/files/mod.rs"]
mod files;
pub mod game;
pub mod game_file;
pub mod guide;
mod guide_java;
mod java;
pub mod json;
pub mod language;
pub mod launch;
pub mod map;
pub mod menu;
pub mod onscreen;
pub mod pack_state;
pub mod pads;
pub mod saves;
pub mod second;
pub mod settings;
mod start_files;
pub mod steam;
pub mod tools;
pub mod touch;
pub mod update;
mod wire;
pub mod words;
