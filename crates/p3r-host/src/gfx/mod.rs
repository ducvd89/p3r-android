//! The graphics side of the host.

pub mod bind;
pub mod ctl;
pub mod device;
pub mod deswizzle;
pub mod dirty;
pub mod draw;
pub mod driver;
pub mod enc;
pub mod fence;
pub mod floor;
pub mod fps;
pub mod framegen;
pub mod gate;
pub mod gbar;
#[cfg(all(target_os = "android", not(test)))]
pub mod nv;
pub mod imgmem;
pub mod mem;
pub mod nvn;
pub mod nvn_entry;
pub mod perf;
#[allow(dead_code)]
pub mod present;
pub mod pso;
pub mod replay;
pub mod shader;
pub mod shader_lib;
#[allow(dead_code)]
pub mod sparse;
pub mod spv_patch;
pub mod submit;
pub mod tbuf;
pub mod tex;
pub mod tex_layout;
pub mod upscale;
pub mod upload;
pub mod vi;
pub mod vk;
#[cfg(any(all(target_os = "android", not(test)), target_os = "macos"))]
pub mod vka;
pub mod worker;
