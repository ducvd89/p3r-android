//! What the Rust host shares with the C that is not ported yet: `dm.h` and `plat.h`.
//!
//! Every item here names the C file that owns it. When that file becomes a Rust module, its items move
//! there and leave this file. Layouts are checked on both sides: the constants below and the
//! `_Static_assert`s of `native/abi_check.c` hold the same numbers.
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::mem::{offset_of, size_of};
use std::sync::atomic::AtomicI32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Elf64_Sym {
    pub st_name: u32,
    pub st_info: u8,
    pub st_other: u8,
    pub st_shndx: u16,
    pub st_value: u64,
    pub st_size: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Elf64_Dyn {
    pub d_tag: i64,
    pub d_val: u64,
}

#[repr(C)]
pub struct UeCvar {
    pub name: [c_char; 40],
    pub off: u64,
}

/// One loaded module of the game (`module_t`).
#[repr(C)]
pub struct Module {
    pub name: [c_char; 16],
    pub base: *mut u8,
    pub size: usize,
    pub text_end: u64,
    pub ro_off: u64,
    pub data_off: u64,
    pub key_page_off: u64,
    pub key_page_size: u64,
    pub ue_malloc_vt: u64,
    pub ue_malloc_slot: c_uint,
    pub ue_malloc_self: u64,
    pub ue_malloc_self_ptr: u64,
    pub ue_tls_alloc: u64,
    pub ue_tls_free: u64,
    pub ue3_gmalloc_obj: u64,
    pub ue3_gmalloc_vt: u64,
    pub ue3_gmalloc_cut: u64,
    pub fps_target_ptr: u64,
    pub fps_target_field: u32,
    pub ue_cvar: [UeCvar; 48],
    pub n_ue_cvar: c_int,
    pub fps_state_off: u64,
    pub fps_limit_state_off: u64,
    pub fpslocker_code_off: u64,
    pub fpslocker_data_off: u64,
    pub fpslocker_active: c_uint,
    pub fpslocker_clock: c_uint,
    pub fpslocker_plan: *mut c_void,
    pub patch_off: i64,
    pub image_size: u64,
    pub file_image_len: u64,
    pub patch_len: u64,
    pub back_off: u64,
    pub back_len: u64,
    pub build_id: [c_char; 33],
    pub key_idx: [c_uint; 4],
    pub dynamic: *const Elf64_Dyn,
    pub symtab: *const Elf64_Sym,
    pub strtab: *const c_char,
    pub nsym: c_uint,
    pub symh: *mut u32,
    pub symh_mask: c_uint,
    pub init: u64,
    pub init_array: u64,
    pub init_arraysz: u64,
    pub fini: u64,
    pub nro: c_int,
    pub loaded: AtomicI32,
    pub sha256: [u8; 32],
    pub nro_size: u32,
    pub pristine: *mut u8,
    pub pristine_len: usize,
    pub loads: c_uint,
    pub hook: c_int,
}

const _: () = {
    assert!(size_of::<Module>() == 2776);
    assert!(offset_of!(Module, base) == 16);
    assert!(offset_of!(Module, ue_malloc_self) == 88);
    assert!(offset_of!(Module, ue_cvar) == 160);
    assert!(offset_of!(Module, n_ue_cvar) == 2464);
    assert!(offset_of!(Module, fpslocker_plan) == 2512);
    assert!(offset_of!(Module, build_id) == 2568);
    assert!(offset_of!(Module, dynamic) == 2624);
    assert!(offset_of!(Module, symh) == 2656);
    assert!(offset_of!(Module, init) == 2672);
    assert!(offset_of!(Module, loaded) == 2708);
    assert!(offset_of!(Module, pristine) == 2752);
    assert!(offset_of!(Module, hook) == 2772);
};

unsafe extern "C" {
    // loader.c
    pub static mut g_mod: *mut Module;
    pub static mut g_nmod: c_int;
    pub fn dm_module_dir() -> *const c_char;

    // plat_android.c
    /// Copies through the kernel: 0 when every byte was read; an unmapped page fails instead of faulting.
    pub fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int;
    pub fn plat_clock_ns(clock: libc::clockid_t) -> u64;

}

/// The game's modules. Their number and addresses do not change once they are loaded.
pub fn modules() -> &'static [Module] {
    // SAFETY: load_modules allocates the array once and never frees it; g_nmod is set when it is filled.
    unsafe {
        let (p, n) = (g_mod, g_nmod);
        if p.is_null() || n <= 0 { &[] } else { std::slice::from_raw_parts(p, n as usize) }
    }
}

impl Module {
    pub fn name(&self) -> &str {
        c_chars(&self.name)
    }
    pub fn build_id(&self) -> &str {
        c_chars(&self.build_id)
    }
    pub fn base_addr(&self) -> u64 {
        self.base as u64
    }
}

pub fn module(name: &str) -> Option<&'static Module> {
    modules().iter().find(|m| m.name() == name)
}

/// The text of a fixed-size C string field, up to its NUL; empty when it is not UTF-8.
pub fn c_chars(s: &[c_char]) -> &str {
    // SAFETY: c_char and u8 have the same layout.
    let b = unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), s.len()) };
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    std::str::from_utf8(&b[..n]).unwrap_or("")
}

/// Reads guest or host memory at `addr` into `out`; false when any of it is not readable.
pub fn mem_read(addr: u64, out: &mut [u8]) -> bool {
    // SAFETY: the copy goes through the kernel, which checks the source; the destination is `out`.
    unsafe { plat_mem_read(addr, out.as_mut_ptr().cast(), out.len()) == 0 }
}

/// A value that threads share through a `static` and the type system cannot see is safe.
#[repr(transparent)]
pub struct Shared<T>(pub T);
// SAFETY: used only for tables of addresses that are never written.
unsafe impl<T> Sync for Shared<T> {}
