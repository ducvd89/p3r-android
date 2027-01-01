//! The names the rest of the program calls of the texture cache (`vka_tex.c`'s own, as `vka.h`,
//! `nvn_obj.h` and `vka_texfollow.h` declare them). Every one is a thin call over the modules of
//! `gfx/tex/`; the arithmetic and the order of the calls are theirs.
//!
//! The cache's lock is taken exactly where the C takes `g_tmu`, and never around a function that takes
//! it itself. An `out` pointer is written only where the C tests it, and never tested here where the C
//! does not.

use super::barrier;
use super::bc;
use super::cache::{self, Cache};
use super::cpu;
use super::dump;
use super::first;
use super::fmt;
use super::follow;
use super::get;
use super::gwlog::{self, Kind};
use super::id;
use super::make;
use super::memo;
use super::mirror;
use super::own;
use super::pool_reads;
use super::prepare;
use super::prune;
use super::read;
use super::registry::{self, TexObj, ViewObj, SAMP_IDS};
use super::rules::Sampler as SampPar;
use super::slots;
use super::sync;
use super::sys;
use super::tables_vk;
use super::tiled;
use super::viewof;
use super::views;
use super::wback;
use super::whole;
use crate::gfx::nvn::obj::SampPar as CSampPar;
use crate::gfx::nvn::rec::{CopyRegion, CopyT2T};
use crate::gfx::vka::tex::{Fmt, Img};
use crate::gfx::vk::*;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::ptr::write;

/// The C's `snprintf(b, n, ...)`: at most `n - 1` bytes, always a NUL, nothing when `n` is 0.
pub fn text(out: &mut [u8], s: &str) {
    if out.is_empty() {
        return;
    }
    let b = s.as_bytes();
    let n = b.len().min(out.len() - 1);
    out[..n].copy_from_slice(&b[..n]);
    out[n] = 0;
}

/// The caller's array of `n` entries; the C passes null for none.
unsafe fn arr<'a, T>(p: *const T, n: usize) -> &'a [T] {
    // SAFETY: the caller's array of n entries when it is not null.
    if p.is_null() || n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
}

/// The caller's buffer of `n` bytes; the C passes null for none.
unsafe fn buf<'a>(p: *mut c_char, n: usize) -> &'a mut [u8] {
    // SAFETY: the caller's buffer of n bytes when it is not null.
    if p.is_null() || n == 0 { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(p.cast(), n) } }
}

/// An answer the caller may not want: the C tests these pointers, and the upscalers pass null.
unsafe fn put<T>(p: *mut T, x: T) {
    if !p.is_null() {
        // SAFETY: the caller's own.
        unsafe { write(p, x) };
    }
}

// ---------- barriers and formats ----------

/// 0 = no Vulkan format (logged once per format).
///
/// # Safety
/// `f` is written when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fmt_of(nvn_format: c_int, f: *mut Fmt) -> c_int {
    let Some(x) = fmt::of(nvn_format) else { return 0 };
    if !f.is_null() {
        write(f, x);
    }
    1
}

/// DM_VK_XP_TS: the mask is the constant 0, so no site is ever stamped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_xp_ts(_cb: VkCommandBuffer, _site: c_int) {}

/// A full memory barrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_barrier_at(cb: VkCommandBuffer, file: *const c_char, _line: c_int) {
    // SAFETY: a compile-time string, or null.
    let why = if file.is_null() { barrier::Why::Other } else { unsafe { std::ffi::CStr::from_ptr(file) }.to_str().map_or(barrier::Why::Other, barrier::why_of) };
    barrier::full(cb, why);
}

/// A stage-scoped memory barrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_barrier_stages_at(
    cb: VkCommandBuffer,
    src: VkPipelineStageFlags,
    src_acc: VkAccessFlags,
    dst: VkPipelineStageFlags,
    dst_acc: VkAccessFlags,
    _file: *const c_char,
    _line: c_int,
) {
    barrier::stages(cb, src, src_acc, dst, dst_acc);
}

/// An image layout barrier over the whole mip and layer range.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_img_barrier(cb: VkCommandBuffer, img: VkImage, aspect: VkImageAspectFlags, from: VkImageLayout, to: VkImageLayout) {
    barrier::image(cb, img, aspect, from, to);
}

// ---------- memory and statistics ----------

/// The image cache's bytes and its live images, without the lock.
///
/// # Safety
/// `n` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_mem_nolock(n: *mut c_int) -> u64 {
    let (b, c) = Cache::mem_nolock();
    if !n.is_null() {
        write(n, c);
    }
    b
}

/// Bytes of image memory now: `n` images, of which `gpu_written` bytes the GPU wrote.
///
/// # Safety
/// `n` and `gpu_written` are written when they are not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_mem(n: *mut c_int, gpu_written: *mut u64) -> u64 {
    let c = cache::lock();
    let (all, cnt, gw) = c.mem();
    drop(c);
    if !n.is_null() {
        write(n, cnt);
    }
    if !gpu_written.is_null() {
        write(gpu_written, gw);
    }
    all
}

/// Image bytes by content and how many of them could live on their pool storage.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_alias_stats(b: *mut c_char, n: usize) {
    let c = cache::lock();
    let s = c.alias_stats();
    drop(c);
    // SAFETY: the caller's buffer.
    text(unsafe { buf(b, n) }, &s);
}

/// The images made and the time making them took.
///
/// # Safety
/// `n` and `ns` are written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_new_stats(n: *mut u64, ns: *mut u64) {
    let (a, b) = get::new_stats();
    write(n, a);
    write(ns, b);
}

/// The `ctl stats` line's texture-cache state.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_cache_stats(b: *mut c_char, n: usize) {
    let s = prune::stats_line();
    // SAFETY: the caller's buffer.
    text(unsafe { buf(b, n) }, &s);
}

/// Pool table slot writes, and of them changes of a slot's view.
///
/// # Safety
/// `writes` and `changes` are written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_slot_counts(writes: *mut u64, changes: *mut u64) {
    let (w, c) = slots::counts();
    write(writes, w);
    write(changes, c);
}

/// Take and zero: time spent uploading packaged textures since last time.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_upload_ns_take() -> u64 {
    whole::ns_take()
}

/// The bytes uploaded.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_upload_bytes() -> u64 {
    whole::bytes()
}

/// Packaged textures: number of first uploads, number of re-uploads.
///
/// # Safety
/// `uploads` and `reuploads` are written when they are not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pkg_stats(uploads: *mut u64, reuploads: *mut u64) {
    // The C reads these two without g_tmu; the lock gives the same numbers, written under it alone.
    let c = cache::lock();
    let (u, r) = first::pkg_stats(&c);
    drop(c);
    if !uploads.is_null() {
        write(uploads, u);
    }
    if !reuploads.is_null() {
        write(reuploads, r);
    }
}

/// Live textures the CPU writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_cpu_tex_count() -> c_uint {
    cpu::tracked_count()
}

/// The texture follow rule is on for every game.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_follow() -> c_int {
    1
}

/// The rule's cumulative decisions.
///
/// # Safety
/// `c` holds `VKA_TF_N` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_follow_counts(c: *mut u64) {
    let n = follow::counts();
    // SAFETY: the caller's array.
    let out = unsafe { std::slice::from_raw_parts_mut(c, n.len()) };
    out.copy_from_slice(&n);
}

/// One line per summary window while the rule is on.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_follow_line(frame: u64) {
    follow::line(frame);
    crate::gfx::perf::passes::frame(frame);
}

// ---------- the write log ----------

/// How many writes besides inline updates the log has taken.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_other() -> u64 {
    gwlog::GW.other()
}

/// Whether any pending GPU writes are tracked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_has() -> c_int {
    i32::from(gwlog::GW.has())
}

/// A GPU write of `n` bytes copied from `src`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_copy(src: u64, dst: u64, n: u64) {
    gw_add(Kind::Copy, dst, n, src, 0, None);
}

/// A GPU write of `n` bytes filled with `value`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_fill(dst: u64, n: u64, value: c_uint) {
    gw_add(Kind::Fill, dst, n, 0, value, None);
}

/// An inline uniform update of `n` bytes.
///
/// # Safety
/// `data` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_update(dst: u64, n: u64, data: *const c_void) {
    let d = if n == 0 { None } else { Some(unsafe { std::slice::from_raw_parts(data.cast(), n as usize) }) };
    gw_add(Kind::Update, dst, n, 0, 0, d);
}

/// A GPU write of `n` bytes the host does not know.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_opaque(dst: u64, n: u64) {
    gw_add(Kind::Opaque, dst, n, 0, 0, None);
}

/// An opaque write made by stores through a storage texel buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_tbuf(dst: u64, n: u64) {
    gw_add(Kind::Opaque, dst, n, 0, 1, None);
}

/// `gw_add`: the note of the other kinds and the texel buffer's, both before the lock; the entry and the
/// filters under it.
fn gw_add(kind: Kind, dst: u64, n: u64, src: u64, value: u32, data: Option<&[u8]>) {
    if kind != Kind::Update {
        gwlog::GW.bump_other();
    }
    if n == 0 {
        return;
    }
    sys::tbuf_wrote(dst, n);
    let mut c = cache::lock();
    c.gw.add(kind, dst, n, src, value, data);
}

/// 1 = such a write over `[addr, addr + n)` is not done yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_tbuf_pending(addr: u64, n: u64) -> c_int {
    if !gwlog::GW.may_tbuf(addr, n) {
        return 0;
    }
    let c = cache::lock();
    i32::from(c.gw.tbuf_pending(addr, n))
}

/// The newest GPU write's sequence number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_seq() -> u64 {
    gwlog::GW.seq()
}

/// A GPU write recorded after `seq` overlaps the range.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_since(addr: u64, n: u64, seq: u64) -> c_int {
    if !gwlog::GW.may_since(addr, n, seq) {
        return 0;
    }
    let c = cache::lock();
    i32::from(c.gw.since(addr, n, seq))
}

/// A part of the submission goes to the queue: the writes recorded so far are on it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_part() {
    let mut c = cache::lock();
    c.gw.part();
}

/// The writes recorded since the last commit belong to this submission, and so do the write logs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_commit(fence: u64) {
    let mut c = cache::lock();
    c.gw.commit(fence);
    c.gml.commit(fence);
}

/// Apply the pending writes over guest bytes already read into `out`.
///
/// # Safety
/// `out` holds `n` bytes, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_overlay(addr: u64, n: u64, out: *mut c_void) -> c_int {
    if n == 0 || !gwlog::GW.may_overlay(addr, n) {
        return 1;
    }
    let c = cache::lock();
    let done = sys::done();
    let mut o = if out.is_null() {
        None
    } else {
        // SAFETY: out holds n bytes.
        Some(unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), n as usize) })
    };
    let mut read = |a: u64, b: &mut [u8]| {
        // SAFETY: b is the caller's.
        unsafe {
            if crate::gfx::mem::capi::vka_cpu_read_gpu(a, b.len() as u64, b.as_mut_ptr().cast()) == 0 {
                sys::guest_read_mapped(b.as_mut_ptr().cast(), a as usize, b.len());
            }
        }
    };
    let ok = c.gw.overlay(addr, n, done, o.as_deref_mut(), &mut read);
    drop(c);
    i32::from(ok)
}

/// `[addr, addr + n)` as the GPU sees it now; `out` null: only whether known.
///
/// # Safety
/// `out` holds `n` bytes, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gw_read(addr: u64, n: u64, out: *mut c_void) -> c_int {
    if n == 0 {
        return 1;
    }
    if out.is_null() {
        if crate::gfx::mem::capi::vka_cpu_read_gpu(addr, n, std::ptr::null_mut()) == 0 && sys::guest_unmapped(addr as usize, n as usize) != 0 {
            return 0;
        }
    } else {
        // SAFETY: out holds n bytes.
        let o = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), n as usize) };
        // SAFETY: o is the caller's.
        unsafe {
            if crate::gfx::mem::capi::vka_cpu_read_gpu(addr, n, o.as_mut_ptr().cast()) == 0 {
                sys::guest_read_mapped(o.as_mut_ptr().cast(), addr as usize, n as usize);
            }
        }
    }
    vka_tex_gw_overlay(addr, n, out)
}

/// A raw global memory write log for one draw or dispatch (0 = none free).
///
/// # Safety
/// `bi` is written when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_gml_take(bi: *mut VkDescriptorBufferInfo) -> c_int {
    let mut c = cache::lock();
    let r = c.gml.take();
    drop(c);
    match r {
        Some(x) => {
            write(bi, x);
            1
        }
        None => 0,
    }
}

// ---------- images ----------

/// The texture's image, made on first use in `cb`. Null: no image.
///
/// # Safety
/// `t` is a `tex_t` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_get(t: *const TexObj, cb: VkCommandBuffer) -> *mut Img {
    if t.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: t is a tex_t.
    get::get(unsafe { &*t }, cb)
}

/// As [`vka_tex_get`] for a copy source.
///
/// # Safety
/// `t` is a `tex_t` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_get_src(t: *const TexObj, cb: VkCommandBuffer) -> *mut Img {
    if t.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: t is a tex_t.
    get::get_src(unsafe { &*t }, cb)
}

/// A reference that keeps the image alive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_acquire(serial: u64) -> *mut Img {
    get::acquire(serial)
}

/// The present's pin.
///
/// # Safety
/// `t` is a `tex_t` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_acquire_tex(t: *const TexObj) -> *mut Img {
    if t.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: t is a tex_t.
    get::acquire_tex(unsafe { &*t })
}

/// A holder lets go.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_drop(im: *mut Img) {
    get::drop_im(im);
}

/// One more reference to `im`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_ref(im: *mut Img) -> *mut Img {
    get::add_ref(im)
}

/// Drop all images belonging to a finalized memory pool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_drop_pool(pool: *const c_void) {
    get::drop_pool(pool);
}

/// An image view of `im`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_view(
    im: *mut Img,
    fmt: VkFormat,
    ty: VkImageViewType,
    aspect: VkImageAspectFlags,
    level: u32,
    nlevels: u32,
    layer: u32,
    nlayers: u32,
    swz: *const VkComponentMapping,
) -> VkImageView {
    views::view(im, fmt, ty, aspect, level, nlevels, layer, nlayers, if swz.is_null() { None } else { Some(unsafe { *swz }) })
}

/// Before a write is recorded into `im`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_own(im: *mut Img, cb: VkCommandBuffer) {
    own::tex_own(im, cb);
}

/// A 3D texture a buffer copy filled gets its pool slots now.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_slots_now(im: *mut Img) {
    own::slots_now(im);
}

/// The submission's end: the linear textures the GPU wrote are copied back into their storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_writeback(cb: VkCommandBuffer) {
    wback::writeback(cb);
}

/// A buffer → texture copy's bytes into the texture's block-linear storage.
///
/// # Safety
/// `im`, `t` and `r` are as the C's callers give them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_b2t_mirror(
    cb: VkCommandBuffer,
    im: *const Img,
    t: *const TexObj,
    level: c_uint,
    layer: c_uint,
    r: *const CopyRegion,
    sbuf: VkBuffer,
    soff: VkDeviceSize,
    row: usize,
    span: usize,
) -> c_int {
    // SAFETY: r is a copy region.
    let r = unsafe { &*r };
    i32::from(tiled::mirror(cb, im, t, level, layer, r, sbuf, soff, row, span))
}

/// A whole mip copied into both the image and its CPU backing.
///
/// # Safety
/// `c`, `s` and `d` are as the C's caller gives them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_mirror_mip(c: *const CopyT2T, s: *mut Img, d: *mut Img) -> c_int {
    // SAFETY: c is a copy.
    i32::from(mirror::mirror_mip(unsafe { &*c }, s, d))
}

/// Submission recording starts at this fence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_prepare(cb: VkCommandBuffer, fence: u64) {
    prepare::prepare(cb, fence);
}

/// The screenshot's copy, recorded into `cb`.
///
/// # Safety
/// `spec` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_dump_record(cb: VkCommandBuffer, spec: *const c_char) {
    if spec.is_null() {
        return;
    }
    // SAFETY: spec is a C string.
    let s = unsafe { CStr::from_ptr(spec) };
    // SAFETY: s is a C string.
    dump::record(cb, s.to_str().unwrap_or_default());
}

/// After the present's submission.
///
/// # Safety
/// `dir` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_dump_done(fence: VkFence, dir: *const c_char) {
    if dir.is_null() {
        return;
    }
    // SAFETY: dir is a C string.
    dump::done(fence, unsafe { CStr::from_ptr(dir) });
}

/// The sampler an unbound sampler slot reads with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_samp_default() -> VkSampler {
    cache::lock().samp.default()
}

/// The open pass's attachments and their levels.
///
/// # Safety
/// `ims` holds `n` images and `levels` `n` levels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_feedback(ims: *const *mut Img, levels: *const u32, n: c_int) {
    let n = if n > 9 { 9 } else { n.max(0) as usize };
    // SAFETY: the caller's two arrays.
    let (a, b) = unsafe { (arr(ims, n), arr(levels, n)) };
    viewof::feedback(a, b);
}

/// The attachment aspects the views made since the last call sample at an attached level.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_fb_loop_take() -> c_uint {
    viewof::fb_loop_take()
}

/// The GPU wrote `im`.
///
/// # Safety
/// `file` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_img_written_at(im: *mut Img, color_level: c_int, file: *const c_char, line: c_int) {
    written(im, color_level, wback::Bc::Full, file, line);
}

/// A dirty subregion for the BC alias sync.
///
/// # Safety
/// `file` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_img_written_rect_at(
    im: *mut Img,
    color_level: c_int,
    lv: u32,
    l0: u32,
    nl: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    file: *const c_char,
    line: c_int,
) {
    written(im, color_level, wback::Bc::Rect(bc::Rect { lv, l0, nl, x, y, w, h }), file, line);
}

/// A render-target write whose BC alias sync rect is queued at the pass's end.
///
/// # Safety
/// `file` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_img_color_written_nobc_at(im: *mut Img, color_level: c_int, file: *const c_char, line: c_int) {
    written(im, color_level, wback::Bc::Deferred, file, line);
}

/// [`wback::written`] with the C's null file name.
fn written(im: *mut Img, color_level: c_int, bc: wback::Bc, file: *const c_char, line: c_int) {
    if im.is_null() {
        return;
    }
    let f = if file.is_null() { "" } else { unsafe { CStr::from_ptr(file) }.to_str().unwrap_or_default() };
    wback::written(im, color_level, bc, f, line);
}

// ---------- the BC twins ----------

/// Any GPU-written uncompressed aliases waiting for a compressed read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bc_sync_any_pending() -> c_int {
    i32::from(sync::any_pending())
}

/// Sampled compressed textures with GPU-written uncompressed aliases waiting to be copied.
///
/// # Safety
/// `ids` holds `n` IDs and `keep` `nkeep` images.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bc_sync_reads_pending(ids: *const c_int, n: c_int, keep: *const *mut Img, nkeep: c_int) -> c_int {
    let n = n.max(0) as usize;
    let nk = nkeep.max(0) as usize;
    // SAFETY: the caller's two arrays.
    let (a, b) = unsafe { (arr(ids, n), arr(keep, nk)) };
    i32::from(sync::reads_pending(a, b))
}

/// Copy the pending aliases for these compressed reads.
///
/// # Safety
/// `ids` holds `n` IDs, `keep` `nkeep` images and `where_` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bc_sync_flush_reads(
    cb: VkCommandBuffer,
    ids: *const c_int,
    n: c_int,
    keep: *const *mut Img,
    nkeep: c_int,
    where_: *const c_char,
) {
    let n = n.max(0) as usize;
    let nk = nkeep.max(0) as usize;
    // SAFETY: the caller's two arrays.
    let (a, b) = unsafe { (arr(ids, n), arr(keep, nk)) };
    let w = if where_.is_null() {
        None
    } else {
        // SAFETY: where_ is a C string.
        Some(unsafe { CStr::from_ptr(where_) }.to_str().unwrap_or_default())
    };
    sync::flush_reads(cb, a, b, w);
}

/// A subregion of an image the GPU wrote.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bc_sync_queue_rect(im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
    sync::queue_rect(im, lv, l0, nl, x, y, w, h);
}

/// The whole image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bc_sync_queue_full(im: *mut Img) {
    sync::queue_full(im);
}

// ---------- the game's texture calls ----------

/// The serial belongs to a live texture object until [`mtl_tex_release`].
///
/// # Safety
/// `t` is a `tex_t` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_tex_init(t: *const TexObj) {
    if t.is_null() {
        return;
    }
    // SAFETY: t is a tex_t.
    let t = unsafe { &*t };
    if t.serial == 0 {
        return;
    }
    // The pool is looked up before the table lock, as the C's ifam_shape is.
    let s = make::Src {
        serial: t.serial,
        mem: t.mem,
        pool: t.pool,
        off: t.off,
        has_layout: t.has_layout != 0,
        d: &t.d,
        l: &t.l,
    };
    let fam = make::ifam_shape(&s).then(|| make::desc(&s));
    let mut c = cache::lock();
    c.init(t.serial, (t as *const TexObj).cast::<c_void>() as usize, fam, t.d.target == crate::gfx::tex_layout::TARGET_BUFFER);
}

/// A texture object goes.
///
/// # Safety
/// `t` is a `tex_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_tex_release(t: *mut TexObj) {
    if t.is_null() {
        return;
    }
    // SAFETY: t is a tex_t.
    let t = unsafe { &*t };
    let mut c = cache::lock();
    let mem = t.mem as usize;
    let serial = t.serial;
    let obj = (t as *const TexObj).cast::<c_void>() as usize;
    let held = c.release(serial, obj, mem, |o, s| Cache::tex_obj_holds(o, s));
    drop(c);
    if !held {
        // The C logs a copy's Finalize under the lock; the words are the same, the lock is not held here.
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if k <= 4 || (k & (k - 1)) == 0 {
            sys::log(&format!(
                "texture serial {serial}: Finalize of a copy of its texture object, the original still holds it: its image stays ({k} so far)"
            ));
        }
    }
}

/// The CPU wrote the texture's storage.
///
/// # Safety
/// `t` is a `tex_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_tex_cpu_written(t: *const TexObj) {
    if t.is_null() {
        return;
    }
    // SAFETY: t is a tex_t.
    cpu::cpu_written(unsafe { &*t });
}

/// A flush over a registered texture.
///
/// # Safety
/// `t` is a `tex_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_tex_flushed(t: *const TexObj) {
    if t.is_null() {
        return;
    }
    // SAFETY: t is a tex_t.
    cpu::flushed(unsafe { &*t });
}

/// A `WriteTexels` copy of a region of the texture into its image.
///
/// # Safety
/// `t` and `r` are as the C's caller gives them, and `src` holds `img * (nz - 1) + row * (hb - 1) + wb`
/// bytes at least.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_tex_write_region(
    t: *const TexObj,
    level: c_uint,
    layer0: c_uint,
    r: *const CopyRegion,
    src: *const u8,
    row: usize,
    img: usize,
) {
    if t.is_null() || r.is_null() {
        return;
    }
    // SAFETY: t and r are as the caller gives them.
    cpu::write_region(unsafe { &*t }, level, layer0, unsafe { &*r }, src, row, img);
}

/// The game has waited for the GPU, as NVN requires. `row` and `img` are `dst`'s pitches.
///
/// # Safety
/// `t` and `r` are as the C's caller gives them, and `dst` holds
/// `img * (nz - 1) + row * (hb - 1) + wb` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_read_texels(t: *const TexObj, level: c_uint, layer0: c_uint, r: *const CopyRegion, dst: *mut u8, row: usize, img: usize) {
    if t.is_null() || r.is_null() || dst.is_null() {
        return;
    }
    // SAFETY: t and r are as the caller gives them.
    let (t, r) = unsafe { (&*t, &*r) };
    // The plan is made before the slice: its numbers are the C's wb, hb and nz.
    let Some(p) = read::plan(t, r) else { return };
    let n = img.wrapping_mul(p.nz.wrapping_sub(1)).wrapping_add(row.wrapping_mul(p.hb.wrapping_sub(1))).wrapping_add(p.wb);
    // SAFETY: dst holds n bytes.
    read::read_texels(t, level, layer0, r, unsafe { std::slice::from_raw_parts_mut(dst, n) }, row, img);
}

/// Register a texture ID.
///
/// # Safety
/// `t` and `v` are as the C's caller gives them, either of them null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_reg_tex(id: c_int, t: *const TexObj, v: *const ViewObj) {
    reg(id, t, v, false);
}

/// Register an image use even when the builder omitted IMAGE.
///
/// # Safety
/// As [`mtl_reg_tex`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_reg_image(id: c_int, t: *const TexObj, v: *const ViewObj) {
    reg(id, t, v, true);
}

/// `treg`: the C's order, under the lock.
fn reg(id: c_int, t: *const TexObj, v: *const ViewObj, img: bool) {
    let to = if t.is_null() { None } else { Some(unsafe { &*t }) };
    let vo = if v.is_null() { None } else { Some(unsafe { &*v }) };
    let pgen = if let Some(t) = to {
        if t.pool.is_null() {
            0
        } else {
            sys::pool_live(t.pool, std::ptr::null_mut(), std::ptr::null_mut())
        }
    } else {
        0
    };
    let mut c = cache::lock();
    c.reg.register(id, to, vo, img, pgen);
}

/// Register a sampler ID.
///
/// # Safety
/// `p` is a `samp_par` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_reg_samp(id: c_int, p: *const CSampPar) {
    if id < 0 || id >= SAMP_IDS {
        return;
    }
    if p.is_null() {
        return;
    }
    // SAFETY: samp_par and rules::Sampler are the same 40 bytes.
    let p = unsafe { &*(p as *const SampPar) };
    let mut c = cache::lock();
    c.samp.register(id, p);
}

/// Texture descriptor pool capacity: nothing to do, the table is paged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_set_tex_pool_n(_n: c_int) {}

// ---------- IDs ----------

/// The NVN texture ID registered with a texture's serial (0 = none).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_of_serial(serial: u64) -> c_int {
    let mut c = cache::lock();
    registry::id_of_serial(&mut c, serial)
}

/// Texture ID `id` was registered as a buffer texture (no lock of the cache's).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_is_buffer(id: c_int) -> c_int {
    i32::from(registry::is_buffer(id))
}

/// What texture ID `id`'s sampled pool slot holds.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_slot_desc(id: c_int, out: *mut c_char, n: usize) {
    let s = slots::desc(id);
    // SAFETY: the caller's buffer.
    text(unsafe { buf(out, n) }, &s);
}

/// Texture ID `id` as a view of shape `dim`.
///
/// # Safety
/// `layout` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_view(id: c_int, cb: VkCommandBuffer, dim: u8, storage: c_int, layout: *mut VkImageLayout) -> VkImageView {
    if !layout.is_null() {
        write(layout, VK_IMAGE_LAYOUT_GENERAL);
    }
    id::view(id, cb, dim, storage)
}

/// Texture ID `id`'s image is an attachment of the open pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_in_pass_rec(id: c_int, dim: u8) -> c_int {
    memo::in_pass_rec(id, dim)
}

/// The recording thread's memo of [`vka_tex_id_view`].
///
/// # Safety
/// `actual` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_view_rec(id: c_int, cb: VkCommandBuffer, dim: u8, storage: c_int, actual: *mut VkFormat) -> VkImageView {
    let mut a = VK_FORMAT_UNDEFINED;
    let v = memo::view_rec(id, cb, dim, storage, &mut a);
    put(actual, a);
    v
}

/// The same read through sampler ID `sid`.
///
/// # Safety
/// `actual` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_view_samp_rec(id: c_int, sid: c_int, cb: VkCommandBuffer, dim: u8, storage: c_int, actual: *mut VkFormat) -> VkImageView {
    let mut a = VK_FORMAT_UNDEFINED;
    let v = memo::view_samp_rec(id, sid, cb, dim, storage, &mut a);
    put(actual, a);
    v
}

/// Texture ID `id` is registered and its image is not made yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_pending_rec(id: c_int, dim: u8) -> c_int {
    i32::from(memo::pending_rec(id, dim))
}

/// Per-submission premake memo for table-pool handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_premake_rec(id: c_int, cb: VkCommandBuffer, dim: u8, dry: c_int, sub: u64) -> c_int {
    i32::from(memo::premake_rec(id, cb, dim, dry != 0, sub))
}

/// The format texture ID `id` is viewed in.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_vkfmt(id: c_int) -> VkFormat {
    id::vkfmt(id)
}

/// The bytes of its texel in that format and the format.
///
/// # Safety
/// `vk` is written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_texel(id: c_int, vk: *mut VkFormat) -> c_int {
    let (n, f) = id::texel(id);
    write(vk, f);
    n
}

/// A buffer texture's elements as a texel buffer.
///
/// # Safety
/// `addr`, `bytes`, `fmt` and `texel` are written when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_tbuf_rec(
    id: c_int,
    want: c_int,
    storage: c_int,
    addr: *mut u64,
    bytes: *mut u64,
    fmt: *mut VkFormat,
    texel: *mut u32,
) -> c_int {
    match memo::tbuf_rec(id, want, storage) {
        Some((a, n, f, t)) => {
            write(addr, a as u64);
            write(bytes, n);
            write(fmt, f);
            write(texel, t);
            1
        }
        None => 0,
    }
}

/// The numeric class of texture ID `id`'s view format.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_class_rec(id: c_int) -> c_int {
    memo::class_rec(id)
}

/// A storage view of its image as R32_UINT, not written into the bindless table.
///
/// # Safety
/// `layout` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_view_bits(id: c_int, cb: VkCommandBuffer, layout: *mut VkImageLayout) -> VkImageView {
    if !layout.is_null() {
        write(layout, VK_IMAGE_LAYOUT_GENERAL);
    }
    id::view_bits(id, cb)
}

/// A shader image declared in format `decl`, viewed in it.
///
/// # Safety
/// `actual` is written when it is not null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_view_decl(id: c_int, cb: VkCommandBuffer, dim: u8, storage: c_int, decl: VkFormat, actual: *mut VkFormat) -> VkImageView {
    let mut a = VK_FORMAT_UNDEFINED;
    let v = id::view_decl(id, cb, dim, storage, decl, &mut a);
    put(actual, a);
    v
}

/// The image of texture ID `id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_img(id: c_int, cb: VkCommandBuffer) -> *mut Img {
    id::img(id, cb)
}

/// Texture ID `id` described for a [RED] line.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_desc(id: c_int, b: *mut c_char, n: usize) {
    let s = id::desc(id);
    // SAFETY: the caller's buffer.
    text(unsafe { buf(b, n) }, &s);
}

/// The same with its storage address and its image's.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_peek(id: c_int, b: *mut c_char, n: usize) {
    let s = id::peek(id);
    // SAFETY: the caller's buffer.
    text(unsafe { buf(b, n) }, &s);
}

/// The NVN target texture ID `id` stands for, -1 = not registered.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_target(id: c_int) -> c_int {
    id::target(id)
}

/// A buffer texture: its storage's guest address, elements and NVN format; 0 = not one.
///
/// # Safety
/// `addr`, `elems` and `format` are written when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_buffer(id: c_int, addr: *mut u64, elems: *mut u32, format: *mut c_int) -> c_int {
    match id::buffer(id) {
        Some((a, e, f)) => {
            write(addr, a as u64);
            write(elems, e);
            write(format, f);
            1
        }
        None => 0,
    }
}

/// Texture ID `id`'s image exists without storage use and would be remade with it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_id_storage_pending(id: c_int) -> c_int {
    i32::from(id::storage_pending(id))
}

/// Direct combined sampler for this view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_samp_id_rec(id: c_int, view_fmt: VkFormat) -> VkSampler {
    memo::samp_rec(id, view_fmt)
}

/// Combined image+sampler descriptor memo for the recording thread.
///
/// # Safety
/// `out_v` and `out_s` are written when the answer is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_img_samp_rec(
    tid: c_int,
    sid: c_int,
    cb: VkCommandBuffer,
    dim: u8,
    frame: u64,
    fence: u64,
    out_v: *mut VkImageView,
    out_s: *mut VkSampler,
) -> c_int {
    match memo::img_samp_rec(tid, sid, cb, dim, frame, fence) {
        Some((v, s)) => {
            write(out_v, v);
            write(out_s, s);
            1
        }
        None => 0,
    }
}

/// The registered sampler as the replay resolves the ID now.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_samp_peek(id: c_int, out: *mut c_char, n: usize) {
    let s = id::samp_peek(id);
    // SAFETY: the caller's buffer.
    text(unsafe { buf(out, n) }, &s);
}

// ---------- tables ----------

/// VK_NULL_HANDLE when the tables were not made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_bindless_set() -> VkDescriptorSet {
    tables_vk::set()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_bindless_layout() -> VkDescriptorSetLayout {
    tables_vk::layout()
}

/// Before a pipeline layout is made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_bindless_ready() {
    tables_vk::ready();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pfb_layout() -> VkDescriptorSetLayout {
    pool_reads::layout()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pfb_set() -> VkDescriptorSet {
    pool_reads::set()
}

/// 0: off; else the VKA_PFB_* flags of vka_spv_pool_fb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_pfb_flags() -> c_uint {
    pool_reads::flags()
}

/// The draw or dispatch being recorded reads the pool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_pfb_draw() {
    pool_reads::draw();
}

/// The submission's end: the bitmap copied to a host slot and cleared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tex_pfb_commit(cb: VkCommandBuffer, fence: u64) {
    pool_reads::commit(cb, fence);
}
