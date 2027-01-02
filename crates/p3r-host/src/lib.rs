//! The host Persona 3 Reload runs on, on Android arm64.
//!
//! The game's own modules (main, subsdk0, sdk) run natively. Every system function they import and
//! every kernel call they make is answered here.
// modules name the same C function with pointer types of their own
#![allow(clashing_extern_declarations)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

#[macro_use]
pub mod answer;
#[macro_use]
pub mod log;
pub mod account;
pub mod app_state;
pub mod asleep;
pub mod audio_mix;
pub mod audio_out;
pub mod audio_pace;
pub mod audio_render;
pub mod calendar;
pub mod color;
pub mod layers;
pub mod game_code;
pub mod cstr;
pub mod days;
pub mod env;
pub mod field_map;
pub mod files;
pub mod fs;
pub mod gfx;
pub mod guide_data;
pub mod h264;
pub mod input;
pub mod java;
pub mod keyboard;
pub mod memmap;
pub mod module_image;
pub mod movie_queue;
pub mod nup;
pub mod offline;
pub mod output;
pub mod pacing;
pub mod procfs;
pub mod profile;
pub mod save;
pub mod sdk;
pub mod services;
pub mod sha256;
pub mod ue_budget;
pub mod ue_presets;

#[cfg(all(target_os = "android", not(test)))]
#[macro_use]
pub mod hle;
#[cfg(all(target_os = "android", not(test)))]
pub mod big_stack;
#[cfg(all(target_os = "android", not(test)))]
pub mod clock;
#[cfg(all(target_os = "android", not(test)))]
pub mod codecs;
#[cfg(target_os = "android")]
pub mod crash;
#[cfg(all(target_os = "android", not(test)))]
pub mod entry;
#[cfg(all(target_os = "android", not(test)))]
pub mod frame;
#[cfg(all(target_os = "android", not(test)))]
pub mod frame_cap;
#[cfg(target_os = "android")]
pub mod front;
#[cfg(all(target_os = "android", not(test)))]
pub mod gates;
#[cfg(target_os = "android")]
pub mod gpu_floor;
#[cfg(all(target_os = "android", not(test)))]
pub mod guest_os;
#[cfg(all(target_os = "android", not(test)))]
pub mod guide;
#[cfg(all(target_os = "android", not(test)))]
pub mod host_main;
#[cfg(all(target_os = "android", not(test)))]
pub mod kernel;
#[cfg(all(target_os = "android", not(test)))]
pub mod loader;
#[cfg(all(target_os = "android", not(test)))]
pub mod movie;
#[cfg(all(target_os = "android", not(test)))]
pub mod movie_codec;
#[cfg(all(target_os = "android", not(test)))]
pub mod movie_h264;
#[cfg(all(target_os = "android", not(test)))]
pub mod nn_time;
#[cfg(target_os = "android")]
pub mod plat;
#[cfg(all(target_os = "android", not(test)))]
pub mod resolve;
#[cfg(all(target_os = "android", not(test)))]
pub mod sdk_stubs;
#[cfg(all(target_os = "android", not(test)))]
pub mod sys;
#[cfg(target_os = "android")]
pub mod threads;
#[cfg(all(target_os = "android", not(test)))]
pub mod ue_cvar;
#[cfg(all(target_os = "android", not(test)))]
pub mod ue_malloc;
#[cfg(all(target_os = "android", not(test)))]
pub mod ue_memory;
