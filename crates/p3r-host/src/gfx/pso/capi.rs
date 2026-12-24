//! The C names of `vka.h`, `nvn_obj.h` and `vk_android.h` that the pipeline side answers, each a thin
//! call into the modules above with the C's exact signature. A pointer a C caller may hand as null is
//! checked where the C checks it, and nowhere else.

use super::key::GKey;
use super::layout::{self, Layout};
use super::{cache, lane, prepare, stats, store};
use crate::cstr;
use crate::gfx::shader::types::{Shader, NSTAGE};
use crate::gfx::vk::*;
use crate::gfx::vka;
use std::ffi::{c_char, c_int, c_uint};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The last prefetch line logged, as the C's `last` does: a line is logged once, when it changes.
static LAST_LINE: OnceLock<Mutex<String>> = OnceLock::new();

/// Cuts `s` to at most `max - 1` bytes, as the C's scratch buffers do before they append it.
fn cut(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max - 1);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// Writes `s` into the caller's buffer, cut to fit with a NUL; nothing when `n` is 0.
///
/// # Safety
/// `out` holds `n` bytes.
unsafe fn put(out: *mut c_char, n: usize, s: &str) {
    if n == 0 {
        return;
    }
    // SAFETY: n bytes of the caller's buffer.
    unsafe { cstr::put(std::slice::from_raw_parts_mut(out.cast::<u8>(), n), s.as_bytes()) };
}

/// `vka_pso_pause`: the prewarm and optimizer threads stop between pipelines until the game submits
/// again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_pause(on: c_int) {
    lane::pause(on != 0)
}

/// `vka_layout_of`: set 0's layout of these stages' records, with the pools' set 1. 0 = none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_layout_of(sh: *const *mut Shader, compute: c_int, out: *mut Layout) -> c_int {
    // SAFETY: the caller's array of NSTAGE shader pointers.
    let stages: [*mut Shader; NSTAGE] = unsafe { std::ptr::read_unaligned(sh.cast()) };
    // SAFETY: a shader lives as long as the process.
    let l = layout::of(&stages.map(|s| unsafe { s.as_ref() }), compute != 0);
    // SAFETY: the caller's layout out.
    unsafe { out.write(l.unwrap_or(Layout::NULL)) };
    i32::from(l.is_some())
}

/// `vka_gfx_pipeline`: the pipeline of these stages, made on the frame path if the map lacks it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gfx_pipeline(sh: *const *mut Shader, lay: *const Layout, k: *const GKey) -> VkPipeline {
    // SAFETY: the caller's array, layout and key.
    let stages: &[*mut Shader; NSTAGE] = unsafe { &*sh.cast() };
    let l = unsafe { &*lay };
    let key = unsafe { &*k };
    store::gfx_pipeline(stages, l, key)
}

/// `vka_gfx_pipeline_now`: the last lookup's pipeline, made on the frame path when that call returned
/// none because a background thread is to make it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gfx_pipeline_now(sh: *const *mut Shader, why: c_int, count: i64, w: u32, h: u32) -> VkPipeline {
    // SAFETY: the caller's array of NSTAGE shader pointers.
    let stages: &[*mut Shader; NSTAGE] = unsafe { &*sh.cast() };
    store::gfx_pipeline_now(stages, why, count, w, h)
}

/// `vka_cs_pipeline_frame`: a dispatch's compute pipeline, null while the asynchronous threads make it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_cs_pipeline_frame(cs: *mut Shader, lay: *const Layout) -> VkPipeline {
    let l = unsafe { &*lay };
    super::compute::cs_pipeline_frame(cs, l)
}

/// `vka_cs_pipeline_img`: a dispatch's, with the integer retype's masks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_cs_pipeline_img(cs: *mut Shader, lay: *const Layout, um: u64, sm: u64, fm: u64, h4: u64, h2: u64) -> VkPipeline {
    let l = unsafe { &*lay };
    super::compute::cs_pipeline_img(cs, l, um, sm, fm, h4, h2)
}

/// `vka_pso_last_pending`: the frame path's last lookup returned none because a background thread is to
/// make it, not a refusal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_last_pending() -> c_int {
    i32::from(store::last_pending())
}

/// `vka_pso_waiting`: the pipelines the asynchronous threads have queued or are making.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_waiting() -> c_int {
    store::waiting()
}

/// `vka_pso_save`: the pipeline cache, the prewarm list and the shader parts' cache to their files.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_save(force: c_int) {
    cache::live::save(force)
}

/// `vka_pso_waits`: the saver's time and the frame path's waits for a prewarm thread, cumulative.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_waits(save_ns: *mut u64, pw_wait_ns: *mut u64) {
    if !save_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { save_ns.write(stats::SAVE_NS.load(std::sync::atomic::Ordering::Relaxed)) };
    }
    if !pw_wait_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { pw_wait_ns.write(stats::PW_WAIT_NS.load(std::sync::atomic::Ordering::Relaxed)) };
    }
}

/// `vka_pso_frame_waits`: the frame path's waits for kept-result draws' pipelines, the draws and
/// dispatches skipped for a pipeline not made yet, and the pipeline states it filled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_frame_waits(kept_ns: *mut u64, skips: *mut u64, fill_ns: *mut u64) {
    let (k, s, f) = prepare::frame_waits();
    if !kept_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { kept_ns.write(k) };
    }
    if !skips.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { skips.write(s) };
    }
    if !fill_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { fill_ns.write(f) };
    }
}

/// `vka_pso_prefetch`: a program's shader parts made from now, its first `n` stages' keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_prefetch(md: *const [u8; 8], n: c_uint) {
    if n == 0 || n > 6 {
        return;
    }
    // SAFETY: the caller's array of n stage keys.
    let m = unsafe { std::slice::from_raw_parts(md, n as usize) };
    let mut full = [[0u8; 8]; 6];
    full[..m.len()].copy_from_slice(m);
    prepare::prefetch(&full, n as usize)
}

/// `vka_pso_prepare_launch`: the start, after the profile and pack are loaded and before guest code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pso_prepare_launch() {
    prepare::launch()
}

/// The launcher's Play anyway on the Preparing shaders screen.
pub fn prewarm_skip() {
    prepare::skip()
}

/// The total in the high half, what is done in the low one.
pub fn prewarm_progress() -> i64 {
    prepare::progress()
}

/// `mtl_pso_line`: the pipelines line, with the libraries, the asynchronous threads' and the shader
/// parts' lines after it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pso_line(out: *mut c_char, n: usize) {
    if n == 0 {
        return;
    }
    let (ngfx, ncs, nfail, ncs_over, frame_made, nlayouts, create_ms) = {
        let g = stats::lock();
        (g.counters.ngfx, g.counters.ncs, g.counters.nfail, g.counters.ncs_over, g.counters.frame_made, g.counters.nlayouts, g.counters.create_ms)
    };
    let mut s = format!(
        "{ngfx} graphics + {ncs} compute pipelines ({nfail} failed, {ncs_over} compute (program, layout) pairs not made for shared memory, {frame_made} on the frame path), {nlayouts} set layouts, {create_ms:.0} ms creating"
    );
    if unsafe { vka::v() }.gpl != 0 {
        s.push_str("; ");
        s.push_str(&store::gpl_line());
    }
    // The two lines are cut in their own scratch buffers before they are appended, as the C's are.
    let a = store::async_line();
    if !a.is_empty() {
        s.push_str("; ");
        s.push_str(cut(&a, 960));
    }
    put(out, n, &s);
    let b = prepare::prefetch_line();
    if b.is_empty() {
        return;
    }
    let b = cut(&b, 1024).to_string();
    let mut last = LAST_LINE.get_or_init(|| Mutex::new(String::new())).lock().unwrap_or_else(PoisonError::into_inner);
    if *last == b {
        return;
    }
    *last = b.clone();
    pvlog!("{b}");
}

/// `mtl_create_stats`: pipelines made on the frame path, cumulative. Shader libraries are never made
/// synchronously on the submit thread here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_create_stats(lib: *mut u64, pso: *mut u64) {
    let frame_made = stats::lock().counters.frame_made;
    if !lib.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { lib.write(0) };
    }
    if !pso.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { pso.write(frame_made) };
    }
}

/// `mtl_create_ns`: the time creating pipelines on the frame path, cumulative.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_create_ns(lib_ns: *mut u64, pso_ns: *mut u64) {
    let create_ns = stats::lock().counters.create_ns;
    if !lib_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { lib_ns.write(0) };
    }
    if !pso_ns.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { pso_ns.write(create_ns) };
    }
}

/// `mtl_hybrid_stats`: the draws recorded with a fast-linked pipeline, and the pipelines linked without
/// optimization. The third is always 0 on Android.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_hybrid_stats(draws: *mut u64, made: *mut u64, none: *mut u64) {
    if !draws.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { draws.write(stats::HY_DRAWS.load(std::sync::atomic::Ordering::Relaxed)) };
    }
    if !made.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { made.write(stats::LINKED_PUB.load(std::sync::atomic::Ordering::Relaxed)) };
    }
    if !none.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { none.write(0) };
    }
}

