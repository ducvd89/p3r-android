//! `nn::audio` AudioRenderer. Voices, mixing and effects are the SDK's own: it links the renderer's
//! server side and a CPU version of the DSP's command processing. The host opens the renderer in that
//! mode, drives it from a thread at the pace of its output, and plays what the command list's device
//! sink would have sent to the speakers.
//!
//! - `parameter`: the game's renderer parameter and the work buffer it is owed.
//! - `commands`: the command list, read for the device sink's mix buffers.
//! - `render`: rendering, the render thread, the update hold and the open and close calls.
//! - `devices`: the output device calls.

pub mod commands;
pub mod parameter;

#[cfg(target_os = "android")]
mod devices;
#[cfg(target_os = "android")]
mod render;
