//! The rules of the pipeline side of the replay (`vka_pso.c`), free of Vulkan: the pipeline key and
//! the prewarm list's format ([`key`], [`list`]), the background compiles' gate ([`gate`]), the
//! preparing step's guard ([`guard`]), the depth-only blend's targets ([`zonly`]), the pipeline
//! cache's stamp ([`keep`]) and the pipelines the runs before used ([`hot`]).
//!
//! The files that talk to the driver are [`builds`], [`lane`], [`layout`], [`cache`] and [`stats`]:
//! the builds being made now and the `.heavy` list, the gate for the background compiles, set 0's
//! layout, the pipeline cache and its saver, and the one lock and the counters they share.

/// `VLOG` of this folder. `gfx::vka` is not compiled for the Mac's unit tests, so its `vlog!` is not
/// there; the words are the same.
#[macro_export]
macro_rules! pvlog {
    ($($a:tt)*) => { $crate::log!("[vk] {}", ::core::format_args!($($a)*)) };
}

/// `VRED` of this folder, as [`pvlog`].
#[macro_export]
macro_rules! pvred {
    ($($a:tt)*) => { $crate::log!("[RED] vk: {}", ::core::format_args!($($a)*)) };
}

/// `VRED_ONCE` of this folder, as [`pvlog`].
#[macro_export]
macro_rules! pvred_once {
    ($($a:tt)*) => {{
        static SAID: ::std::sync::atomic::AtomicBool = ::std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, ::std::sync::atomic::Ordering::Relaxed) {
            $crate::pvred!($($a)*);
        }
    }};
}

pub mod ahead;
pub mod builds;
pub mod cache;
#[cfg(all(target_os = "android", not(test)))]
pub mod capi;
#[cfg(all(target_os = "android", not(test)))]
pub mod compute;
pub mod gate;
pub mod guard;
pub mod hot;
pub mod lane;
pub mod layout;
pub mod parts;
#[cfg(all(target_os = "android", not(test)))]
pub mod prepare;
pub mod programs;
pub mod state;
pub mod stats;
pub mod keep;
pub mod key;
pub mod later;
pub mod learned;
pub mod list;
pub mod store;
pub mod zonly;
