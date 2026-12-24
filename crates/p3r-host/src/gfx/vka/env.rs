//! `VKA_ENV`: a switch that can change while the game runs. gfx/ctl/live.rs owns the switches; a live
//! change moves `vka_env_gen`, and each call site reads its switch again on its next call.

use std::ffi::CStr;
#[cfg(not(test))]
use std::ffi::c_char;
use std::mem::{offset_of, size_of};
#[cfg(not(test))]
use std::sync::atomic::Ordering::*;
use std::sync::atomic::{AtomicU32, AtomicU64};

/// One call site's cache (`vka_envc`). Atomics: the game's threads and the replay's may share a site.
#[repr(C)]
pub struct EnvCache {
    /// The generation `v` is of; 0: never read.
    pub(crate) generation: AtomicU32,
    /// An `_Atomic double`, as its bits.
    pub(crate) v: AtomicU64,
}

const _: () = {
    assert!(size_of::<EnvCache>() == 16);
    assert!(offset_of!(EnvCache, v) == 8);
};

#[cfg(not(test))]
unsafe extern "C" {
    static vka_env_gen: AtomicU32; // gfx/ctl/live.rs
    fn vka_env_slow(c: *const EnvCache, key: *const c_char, def: f64) -> f64; // gfx/ctl/live.rs
}

impl EnvCache {
    pub const fn new() -> EnvCache {
        EnvCache { generation: AtomicU32::new(0), v: AtomicU64::new(0) }
    }

    /// The switch as a number; unset or empty: `def`. One load and a compare while nothing changed.
    #[cfg(not(test))]
    pub fn get(&self, key: &CStr, def: f64) -> f64 {
        // SAFETY: a C global that is an atomic there too.
        if self.generation.load(Acquire) == unsafe { vka_env_gen.load(Relaxed) } {
            return f64::from_bits(self.v.load(Relaxed));
        }
        // SAFETY: the cache has the C struct's layout and its fields are interior-mutable.
        unsafe { vka_env_slow(self, key.as_ptr(), def) }
    }

    /// In a unit test: the environment itself, as gfx/ctl/live.rs is not built there.
    #[cfg(test)]
    pub fn get(&self, key: &CStr, def: f64) -> f64 {
        let v = key.to_str().ok().and_then(crate::env::non_empty);
        v.map_or(def, |s| f64::from(crate::env::atoi(&s)))
    }
}

impl Default for EnvCache {
    fn default() -> Self {
        Self::new()
    }
}

/// `VKA_ENV(key, def)`: the switch as an int, cached at this call site.
#[macro_export]
macro_rules! vka_env {
    ($key:literal, $def:expr) => {{
        static C: $crate::gfx::vka::EnvCache = $crate::gfx::vka::EnvCache::new();
        // the key as a C string, made at compile time
        const KEY: &::std::ffi::CStr = match ::std::ffi::CStr::from_bytes_with_nul(concat!($key, "\0").as_bytes()) {
            Ok(k) => k,
            Err(_) => panic!("key"),
        };
        C.get(KEY, f64::from($def)) as i32
    }};
}
