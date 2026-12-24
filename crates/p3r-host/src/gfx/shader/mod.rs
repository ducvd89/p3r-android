//! The game's Vulkan shader library and its shaders (was `vka_shader.c`): the library files ([`libs`]),
//! the structures the C shares with them ([`types`]), the libraries a run has published for lock-free
//! lookup ([`table`]), the names of the libraries added while the game runs ([`names`]), how this device
//! runs a library's modules ([`plan`]), what a module says about itself ([`scan`]) and the words a module
//! is made from ([`words`]), the shader table and the modules made from it ([`shaders`], [`modules`]), the
//! programs by serial ([`programs`]), the hook that reports a module's texture pool reads ([`pool_reads`]),
//! the host-visible memory that lives as long as the process ([`statics`]) and the C names of `vka.h`
//! ([`capi`]).

#[cfg(all(target_os = "android", not(test)))]
pub mod capi;
#[cfg(all(target_os = "android", not(test)))]
pub mod libs;
pub mod modules;
pub mod names;
pub mod plan;
pub mod pool_reads;
#[cfg(all(target_os = "android", not(test)))]
pub mod programs;
pub mod scan;
#[cfg(all(target_os = "android", not(test)))]
pub mod shaders;
pub mod statics;
pub mod table;
pub mod types;
pub mod words;

/// What of the device a [`plan::Caps`] is made from.
#[cfg(all(target_os = "android", not(test)))]
impl plan::Caps {
    /// The device's own numbers.
    pub fn from_v() -> plan::Caps {
        // SAFETY: the device is up.
        let v = unsafe { crate::gfx::vka::v() };
        plan::Caps {
            driver_id: v.driver_id,
            subgroup_size: v.subgroup_size,
            subgroup_min: v.subgroup_min,
            subgroup_max: v.subgroup_max,
            subgroup_stages: v.subgroup_stages,
            subgroup_req_stages: v.subgroup_req_stages,
            subgroup_quad: v.subgroup_quad != 0,
            geom: v.geom != 0,
            max_shared: v.props.limits.maxComputeSharedMemorySize,
        }
    }
}
