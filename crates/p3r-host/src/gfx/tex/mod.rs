//! The texture rules and tables beside `vka_tex.c`: pure logic free of Vulkan and Android, so the Mac's
//! unit tests check them. Nothing calls this yet; the C headers in `legacy/dm/gfx/vk_android/vka_*.h`
//! stay as they are.

pub mod barrier;
pub mod bc;
pub mod cache;
#[cfg(all(target_os = "android", not(test)))]
pub mod capi;
pub mod child;
pub mod cpu;
pub mod dump;
pub mod evict;
pub mod family;
pub mod first;
pub mod fmt;
pub mod follow;
pub mod forget;
pub mod get;
pub mod gmlog;
pub mod gwlog;
pub mod id;
pub mod keep;
pub mod learn;
pub mod limit;
pub mod make;
pub mod memo;
pub mod mirror;
pub mod mode;
pub mod own;
pub mod own_mips;
pub mod paged;
pub mod plan;
pub mod pool_reads;
pub mod prepare;
pub mod prune;
pub mod read;
pub mod registry;
pub mod relist;
pub mod refresh;
pub mod regions;
pub mod remake;
pub mod rules;
pub mod samplers;
pub mod shape;
pub mod slots;
pub mod sync;
pub mod sys;
pub mod tables;
pub mod tables_vk;
pub mod texel;
pub mod tiled;
pub mod tiled_spv;
pub mod tracked;
pub mod trace;
pub mod twin;
pub mod viewof;
pub mod whole;
pub mod views;
pub mod wback;
pub mod writes;

/// The hooks between the texture files, set once when the device is up and before any thread can ask
/// for an image or finalize a pool (`device/start.rs`).
#[cfg(all(target_os = "android", not(test)))]
pub fn init() {
    slots::init_hooks();
    wback::init();
}
