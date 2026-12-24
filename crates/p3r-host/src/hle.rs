//! Registering the host's answers to the functions the game imports.
//!
//! `hle!` gives an import no module of the game defines. `hle_force!` takes one over from the SDK module,
//! which defines it; `hle_force_big!` does that on the host's own big stack, for work a small guest stack
//! cannot hold. The loader reads the two tables, `swhle` and `swforce`, by their section names, so Rust
//! and C entries stand side by side. The structs match `hle_ent` and `hle_force_ent` of `hle.h`.

use std::ffi::{c_char, c_void};

#[repr(C)]
pub struct Entry {
    pub name: *const c_char,
    pub f: *const c_void,
}
// SAFETY: addresses of constants and functions, never written.
unsafe impl Sync for Entry {}

#[repr(C)]
pub struct ForceEntry {
    pub name: *const c_char,
    pub f: *const c_void,
    pub why: *const c_char,
}
// SAFETY: as Entry.
unsafe impl Sync for ForceEntry {}

/// `nn::Result`: 0 is success.
pub type NnResult = u32;
pub const RES_OK: NnResult = 0;
/// The failure every cut service answers with.
pub const RES_FAIL: NnResult = 0x2A2;

/// `hle!(c"mangled name", fn name(args) -> ret { body });`
#[macro_export]
macro_rules! hle {
    ($sym:literal, fn $name:ident($($a:ident: $t:ty),* $(,)?) $(-> $r:ty)? $body:block) => {
        unsafe extern "C" fn $name($($a: $t),*) $(-> $r)? $body
        const _: () = {
            #[used]
            #[unsafe(link_section = "swhle")]
            static E: $crate::hle::Entry = $crate::hle::Entry { name: $sym.as_ptr(), f: $name as *const ::core::ffi::c_void };
        };
    };
}

/// `hle_force!(c"mangled name", c"why the host takes it over", fn name(args) -> ret { body });`
#[macro_export]
macro_rules! hle_force {
    ($sym:literal, $why:literal, fn $name:ident($($a:ident: $t:ty),* $(,)?) $(-> $r:ty)? $body:block) => {
        unsafe extern "C" fn $name($($a: $t),*) $(-> $r)? $body
        const _: () = {
            #[used]
            #[unsafe(link_section = "swforce")]
            static E: $crate::hle::ForceEntry =
                $crate::hle::ForceEntry { name: $sym.as_ptr(), f: $name as *const ::core::ffi::c_void, why: $why.as_ptr() };
        };
    };
}

/// As `hle_force!`, on the host's big stack: up to 10 integer and 8 floating-point arguments.
#[macro_export]
macro_rules! hle_force_big {
    ($sym:literal, $why:literal, fn $name:ident($($a:ident: $t:ty),* $(,)?) $(-> $r:ty)? $body:block) => {
        unsafe extern "C" fn $name($($a: $t),*) $(-> $r)? $body
        const _: () = {
            #[unsafe(naked)]
            unsafe extern "C" fn on_big_stack() {
                ::core::arch::naked_asm!(
                    "adrp x16, {f}",
                    "add x16, x16, :lo12:{f}",
                    "b dm_bigstack_enter",
                    f = sym $name,
                )
            }
            #[used]
            #[unsafe(link_section = "swforce")]
            static E: $crate::hle::ForceEntry =
                $crate::hle::ForceEntry { name: $sym.as_ptr(), f: on_big_stack as *const ::core::ffi::c_void, why: $why.as_ptr() };
        };
    };
}
