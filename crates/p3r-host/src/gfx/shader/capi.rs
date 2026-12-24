//! The C names of `vka.h` and `nvn_obj.h` this file's half answers, each a thin call into the modules
//! above with the C's exact signature. A null program or shader pointer behaves as the C's does: the
//! program ones return as they do, the shader ones are never null at a call.

use super::libs;
use super::modules;
use super::pool_reads;
use super::programs::{self, Prog};
use super::shaders;
use super::statics;
use super::types::{PckEnt, ProgSh, Shader, Span, TexKey};
use crate::gfx::vk::*;
use std::ffi::{CStr, c_char, c_int, c_uint};

/// `vka_shader_lib_path`'s string: the C's `g_lib_path`, a buffer that lives as long as the process.
static PATH: std::sync::Mutex<Option<&'static CStr>> = std::sync::Mutex::new(None);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_path() -> *const c_char {
    let p = libs::lib_path();
    let mut g = PATH.lock().unwrap_or_else(|e| e.into_inner());
    if g.map_or(true, |c| c.to_string_lossy() != p) {
        // SAFETY: the path is NUL-terminated and lives as long as the process, as the C's buffer does.
        let c: &'static CStr = Box::leak(std::ffi::CString::new(p).unwrap().into_boxed_c_str());
        *g = Some(c);
    }
    // SAFETY: the stored string is never freed.
    g.unwrap().as_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_id() -> u64 {
    libs::lib_id()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_differs() -> c_uint {
    libs::differs()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_gen() -> c_uint {
    libs::lib_gen()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_add(path: *const c_char) -> c_int {
    if path.is_null() {
        return 0;
    }
    // SAFETY: the caller's C string.
    let p = unsafe { CStr::from_ptr(path) };
    libs::add_path(&p.to_string_lossy()) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_live_poll() {
    libs::live_poll();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_lib_stage_keys(stage: c_int, out: *mut u64, max: c_int) -> c_int {
    shaders::stage_keys(stage, out, max)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_imgdecl_count() -> c_uint {
    shaders::imgdecl_count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_dyn_count(proven: c_int) -> c_uint {
    shaders::dyn_count(proven)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_imgfloat_counts(made: *mut c_uint, refused: *mut c_uint) {
    let (m, r) = modules::imgfloat_counts();
    // SAFETY: two out parameters.
    unsafe {
        made.write(m as c_uint);
        refused.write(r as c_uint);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_content(key: u64) -> u64 {
    shaders::content(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_made(n: *mut usize) -> *mut PckEnt {
    shaders::made(n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_by_key(key: u64) -> *mut Shader {
    shaders::by_key(key).map(std::ptr::from_ref).map_or(std::ptr::null_mut(), |s| s.cast_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_variant_key(key: u64) -> c_int {
    shaders::variant_key(key)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_drop_modules() -> usize {
    shaders::drop_modules()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_make(l: *const crate::gfx::shader_lib::Shlib, key: u64) -> *mut Shader {
    if l.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: the caller's library.
    shaders::make(unsafe { &*l }, key).map_or(std::ptr::null_mut(), |s| std::ptr::from_ref(s).cast_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_static(n: VkDeviceSize, align: VkDeviceSize, out: *mut Span) -> c_int {
    statics::give(n, align, out) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_module(s: *mut Shader, variant: c_int) -> VkShaderModule {
    modules::module(s, variant)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_cs_module(s: *mut Shader) -> VkShaderModule {
    modules::cs_module(s)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_vin_module(s: *mut Shader, umask: u32, smask: u32) -> VkShaderModule {
    modules::vin_module(s, umask, smask)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_fout_module(s: *mut Shader, umask: u32, smask: u32) -> VkShaderModule {
    modules::fout_module(s, umask, smask)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_fout_retyped(s: *mut Shader, umask: u32, smask: u32) -> c_int {
    modules::fout_retyped(s, umask, smask) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_img_module(
    s: *mut Shader,
    umask: u64,
    smask: u64,
    fmask: u64,
    h4mask: u64,
    h2mask: u64,
) -> VkShaderModule {
    modules::img_module(s, umask, smask, fmask, h4mask, h2mask)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_tex_module(s: *mut Shader, k: *const TexKey) -> VkShaderModule {
    if k.is_null() {
        return VkShaderModule::NULL;
    }
    // SAFETY: the caller's key.
    modules::tex_module(s, unsafe { &*k })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_tex_range(s: *mut Shader) -> c_int {
    modules::tex_range(s) as c_int
}

/// `vka_shader_gs_link_module`'s `claim` is always 0 now (the geometry claim module is gone); the C
/// signature keeps it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_gs_link_module(
    gs: *mut Shader,
    vs: *mut Shader,
    fs: *mut Shader,
    _claim: c_int,
) -> VkShaderModule {
    modules::gs_link_module(gs, vs, fs)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_sg_pin(stage: c_int) -> u32 {
    modules::sg_pin(stage)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_pfb_hook() {
    pool_reads::hook();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shader_pfb_pick(m: VkShaderModule, a2c: c_int, alpha_func: c_int) -> VkShaderModule {
    pool_reads::pick(m, a2c != 0, alpha_func)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_prog_shaders(p: *const Prog, out: *mut ProgSh) -> c_int {
    programs::prog_shaders(p, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shaders_by_keys(md: *const [u8; 8], n: c_uint, sh: *mut *mut Shader) -> c_int {
    if md.is_null() {
        return 0;
    }
    // SAFETY: the caller's array of six keys.
    let md = unsafe { &*md.cast::<[[u8; 8]; 6]>() };
    programs::shaders_by_keys(md, n, sh)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_prog_put(serial: u64, ps: *const ProgSh) {
    if ps.is_null() {
        return;
    }
    // SAFETY: the caller's resolved shaders.
    programs::put(serial, unsafe { &*ps });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_prog_release(p: *mut Prog) {
    programs::release(p);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_prog_prefetch(p: *const Prog) {
    programs::prefetch(p);
}