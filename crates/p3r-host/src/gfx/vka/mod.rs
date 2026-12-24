//! What the replay's parts share: `dm/gfx/vk_android/vka.h` in Rust.
//!
//! * [`crate::gfx::vk`]: Vulkan's types and constants. [`fns`]: the `vk` table, one function per entry.
//! * [`dev`]: the device state `V`. [`tex`]: textures (`vka_img`). [`env`]: live switches.
//! * `vlog!`, `vred!`, `vred_once!`: `VLOG`, `VRED`, `VRED_ONCE`.
//!
//! Only what a ported file needs is mirrored. To add something of vka.h:
//! 1. A struct the C still reads or writes: `#[repr(C)]` with every field, under its C name, in the
//!    module of its owner; size and every offset in a `const _` block here and the same numbers as
//!    `_Static_assert` in `native/abi_check.c` (clang prints them: `-Xclang -fdump-record-layouts`).
//! 2. A function or global of a file that is still C: one line in that owner's `unsafe extern "C"` block.
//!    When the owner is ported, the line goes and the Rust item takes its place (with `#[no_mangle]`
//!    while other C calls it).
//! 3. A new Vulkan name needs nothing: run `tools/gen_vk.py`.
//!
//! Threads: C memory another thread writes is an atomic here (or read through a raw pointer), never a
//! `&` to the whole struct unless every writer is done before the reader exists.

// dev and fns reach into the Android-only device and submit modules; only tex (FmtList, Img) is needed
// by the pure gfx/tex module, so it is the one built off Android too.
#[cfg(all(target_os = "android", not(test)))]
pub mod dev;
pub mod env;
#[cfg(all(target_os = "android", not(test)))]
pub mod fns;
pub mod tex;

#[cfg(all(target_os = "android", not(test)))]
pub use dev::*;
pub use env::EnvCache;
#[cfg(all(target_os = "android", not(test)))]
pub use fns::*;
pub use tex::*;

/// `VLOG`.
#[macro_export]
macro_rules! vlog {
    ($($a:tt)*) => { $crate::log!("[vk] {}", ::core::format_args!($($a)*)) };
}

/// `VRED`: a fault the log digest looks for.
#[macro_export]
macro_rules! vred {
    ($($a:tt)*) => { $crate::log!("[RED] vk: {}", ::core::format_args!($($a)*)) };
}

/// `VRED_ONCE`: once per call site.
#[macro_export]
macro_rules! vred_once {
    ($($a:tt)*) => {{
        static SAID: ::std::sync::atomic::AtomicBool = ::std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, ::std::sync::atomic::Ordering::Relaxed) {
            $crate::vred!($($a)*);
        }
    }};
}
