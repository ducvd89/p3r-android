//! Linear textures the GPU wrote in this submission (`vka_tex.c` 3033-3053, 3260-3324). Metal makes a
//! linear texture on the pool buffer, so what the GPU renders there is in guest memory for the CPU to read;
//! here the image is copied back into the storage at submission start. A block-linear texture's render-
//! written mips are packed by [`tiled::record`] instead.
//!
//! The queue is a field of the cache, behind its lock; an entry may be null (cancelled), its place staying
//! until the next write-back.

use super::bc::Rect;
use super::cache::{self, Cache};
use super::first;
use super::get::{self, PoolCancel};
use super::regions;
use super::sync;
use super::sys;
use super::tiled;
use super::whole::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicI32, Ordering};

// NVN flag values (legacy/dm/gfx/nvn/include/nvn.h), written as constants with the header's names.
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: u32 = 0x10;
/// `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const TEX_LINEAR_RT: u32 = 0x40;

/// The zero-shared write's counter (`img_written_core`'s first `n`).
static Z_SHARED: AtomicI32 = AtomicI32::new(0);
/// The linear GPU-write note's counter (`img_written_core`'s first `n`).
static WB_LIN: AtomicI32 = AtomicI32::new(0);
/// The linear copy-back's counter (`vka_tex_writeback`'s first `n`).
static WB_COPY: AtomicI32 = AtomicI32::new(0);

/// `bc_mode`: 0 = full, 1 = rect, 2 = deferred.
#[derive(Clone, Copy)]
pub enum Bc {
    Full,
    Rect(Rect),
    Deferred,
}

/// `img_wb_kind`: a linear texture whose GPU writes are copied back into its storage (the copy-back covers
/// the whole image).
pub fn linear_kind(im: &Img) -> bool {
    im.d.flags as u32 & (TEX_LINEAR | TEX_LINEAR_RT) != 0 && !im.mem.is_null() && im.samples == 1 && im.f.kind < 3 && im.f.bw == 1
}

/// `wb_queue_locked`: caller holds the lock. The C's realloc and capacity are not ported: the queue is a
/// [`Vec`], which never fails to grow.
fn queue(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    if unsafe { (*im).wb_pending } != 0 {
        return;
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).wb_pending = 1;
        (*im).refs += 1;
    }
    c.wb.push(im);
}

/// `wb_cancel_locked`: the forced free in [`Cache::drop_pool`] drops the queue's reference. Leave the other
/// writes in recording order. The entry stays, empty, taking its place until the next write-back.
pub fn cancel(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    if unsafe { (*im).wb_pending } == 0 {
        return;
    }
    if let Some(i) = c.wb.iter().position(|&o| o == im) {
        c.wb[i] = std::ptr::null_mut();
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).wb_pending = 0;
        (*im).tiled_wb_levels = 0;
    }
}

/// Set the two cancels of a finalized pool's images, at device init. The C's `vka_tex_drop_pool` (C 2708
/// and 2709) calls `wb_cancel_locked` and `rw_cancel_locked(im, 0)` one after the other; in Rust that is
/// [`get::drop_pool`] through these two hooks.
pub fn init() {
    get::set_pool_cancel(PoolCancel { wb: Some(cancel), rw: Some(|c, im| regions::cancel(c, im, false)) });
}

/// `img_written_core`: a GPU write into `im`. The parent's part runs first and completely, taking and giving
/// back the lock by itself; the child goes on with `color_level = -1`. `gpu_owned` is set before the GPU
/// write is noted, `last_fence` after it. A deferred write queues no alias copy.
pub fn written(im: *mut Img, mut color_level: i32, bc: Bc, file: &str, line: i32) {
    if im.is_null() {
        return;
    }
    // SAFETY: im is a live image.
    let par = unsafe { (*im).par };
    if !par.is_null() {
        // SAFETY: im is a live image.
        let lvk = unsafe { (*im).lvk };
        let cl = if color_level >= 0 { color_level.wrapping_add(lvk as i32) } else { -1 };
        // a level child's write syncs the parent whole (its rect's level is the parent's already)
        let bc2 = match bc {
            Bc::Rect(_) => Bc::Full,
            _ => bc,
        };
        written(par, cl, bc2, file, line);
        color_level = -1; // the Vulkan subresource belongs to the parent
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).is_video } != 0 {
        return;
    }
    let mut c = cache::lock();
    // A zero-shared image must have memory of its own before any write: this one did not, so every image
    // sharing its memory sees the write.
    // SAFETY: im is a live image.
    if unsafe { (*im).m.z() } && Z_SHARED.fetch_add(1, Ordering::Relaxed) < 8 {
        // SAFETY: im is a live image.
        sys::red(&format!(
            "zero-shared image serial {} {}x{} format {:#x} written at {}:{} without memory of its own (a write path without vka_tex_own): the images that share its memory see the write",
            unsafe { (*im).serial }, unsafe { (*im).w }, unsafe { (*im).h }, unsafe { (*im).d.format }, file, line
        ));
    }
    // SAFETY: im is a live image.
    unsafe { (*im).gpu_owned = 1 };
    super::own_mips::stale(&mut c, im);
    first::gpu_wrote(&mut c, im);
    // SAFETY: im is a live image.
    unsafe { (*im).last_fence = sys::fence_last() };
    match bc {
        Bc::Full => sync::queue_locked(&mut c, im, None),
        Bc::Rect(rc) => sync::queue_locked(&mut c, im, Some(&rc)),
        Bc::Deferred => {}
    }
    let lin = linear_kind(unsafe { &*im });
    if lin && WB_LIN.fetch_add(1, Ordering::Relaxed) < 32 {
        // SAFETY: im is a live image.
        let pend = unsafe { (*im).wb_pending } != 0;
        // SAFETY: im is a live image.
        sys::log(&format!(
            "linear texture serial {} {}x{} format {:#x}: GPU write at frame {} ({}:{}){}",
            unsafe { (*im).serial }, unsafe { (*im).w }, unsafe { (*im).h }, unsafe { (*im).d.format }, sys::frame(), file, line,
            if pend { ", a copy-back already queued" } else { "" }
        ));
    }
    if lin {
        // a linear copy-back, whatever the level
        queue(&mut c, im);
    } else if color_level >= 0 && color_level < 32 && sys::push_desc() && tiled::kind(unsafe { &*im }) {
        // the render-written mips of a block-linear texture
        queue(&mut c, im);
        // SAFETY: im is a live image.
        if unsafe { (*im).wb_pending } != 0 {
            // SAFETY: im is a live image.
            unsafe { (*im).tiled_wb_levels |= 1 << color_level };
        }
    }
}

/// `vka_tex_writeback`: takes the cache's lock for the whole queue, which is drained in order; a recorded block-linear pass
/// asks for a new barrier, a refused one does not, and every entry's reference is given back exactly once.
pub fn writeback(cb: VkCommandBuffer) {
    let mut c = cache::lock();
    let mut any = false;
    for i in 0..c.wb.len() {
        let im = c.wb[i];
        if im.is_null() {
            continue; // cancelled; block-linear mips are packed by tiled::record
        }
        // SAFETY: im is a live image.
        unsafe { (*im).wb_pending = 0 };
        // SAFETY: im is a live image.
        let levels = unsafe { (*im).tiled_wb_levels };
        if levels != 0 {
            if tiled::record(&mut c, cb, im, levels) {
                // its compute pass wrote guest storage: a later linear copy-back takes its own barrier
                any = false;
            } else {
                // SAFETY: im is a live image.
                sys::red_once(
                    "wb-tile",
                    &format!(
                        "block-linear texture serial {} {}x{} format {:#x}: rendered mips {:#x} not written back into its storage: the CPU reads what it held",
                        unsafe { (*im).serial }, unsafe { (*im).w }, unsafe { (*im).h }, unsafe { (*im).d.format }, levels
                    ),
                );
            }
            // SAFETY: im is a live image.
            unsafe { (*im).tiled_wb_levels = 0 };
            c.unref(im);
            continue;
        }
        // SAFETY: im is a live image.
        let (bpb, h, w, stride, format, mem, pool, pgen, img, aspect) =
            unsafe { ((*im).f.bpb, (*im).h, (*im).w, (*im).d.stride, (*im).d.format, (*im).mem, (*im).pool, (*im).pgen, (*im).img, (*im).aspect) };
        let row = if stride != 0 { stride as usize } else { (w as usize).wrapping_mul(bpb as usize) };
        let mut b = VkBuffer::NULL;
        let mut o = 0u64;
        let dead = pgen != 0 && sys::pool_live(pool, std::ptr::null_mut(), std::ptr::null_mut()) != pgen;
        let align = if bpb % 4 != 0 { 4 * bpb as u64 } else { bpb as u64 };
        let len = (row as u64).wrapping_mul(u64::from(h.wrapping_sub(1))).wrapping_add(u64::from(w).wrapping_mul(u64::from(bpb)));
        if dead || row % bpb as usize != 0 || sys::addr(mem as usize, len, &mut b, &mut o, std::ptr::null_mut()) == 0 || o % align != 0 {
            // SAFETY: im is a live image.
            sys::red_once(
                "wb-lin",
                &format!("linear texture serial {} (format {:#x}, row {}) cannot be copied back into its storage: the CPU reads what it held", unsafe { (*im).serial }, format, row),
            );
            c.unref(im);
            continue;
        }
        if !any {
            sys::full_barrier(cb);
            any = true;
        }
        let copy = VkBufferImageCopy {
            bufferOffset: o,
            bufferRowLength: (row / bpb as usize) as u32,
            bufferImageHeight: h,
            imageSubresource: VkImageSubresourceLayers { aspectMask: aspect, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: w, height: h, depth: 1 },
        };
        sys::cmd_copy_to_buffer(cb, img, b, &[copy]);
        // the submission this copy is recorded in
        // SAFETY: im is a live image.
        unsafe { (*im).wb_fence = sys::fence_last() };
        if WB_COPY.fetch_add(1, Ordering::Relaxed) < 4 {
            // SAFETY: im is a live image.
            sys::log(&format!(
                "linear texture serial {} {}x{} format {:#x}: the GPU's content copied back into its storage",
                unsafe { (*im).serial }, w, h, format
            ));
        }
        c.unref(im);
    }
    c.wb.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::{layout, TexDesc, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;
    use std::ffi::c_void;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// A fresh cache and cleared stand-ins, on this test's own thread. The lock is let go again: the
    /// functions under test take it themselves.
    fn fresh() {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::set_make(|m| {
            m.pool = 7;
            m.pool_flags = 0;
            m.pool_sparse = false;
            m.addr_ok = true;
            m.addr_buf = 9;
            m.addr_off = 0;
            m.desc_r = vec![VK_SUCCESS];
            m.create_r = vec![VK_SUCCESS, VK_SUCCESS, VK_SUCCESS];
            m.push_desc = true;
        });
        let mut c = cache::lock();
        *c = Cache::new();
    }

    /// A linear 64x64 RGBA8 image over placed storage, as the copy-back sees it.
    fn linear(img: u64) -> Img {
        let mut im: Img = unsafe { std::mem::zeroed() };
        im.d = TexDesc { target: TARGET_2D, format: 0x25, flags: 0x10, samples: 0, width: 64, height: 64, depth: 1, levels: 1, stride: 0, pkg_block_h: 0 };
        im.L = layout(&im.d);
        im.f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        im.w = 64;
        im.h = 64;
        im.levels = 1;
        im.layers = 1;
        im.samples = 1;
        im.mem = 0x1000 as *const u8;
        im.img = VkImage(img);
        im.aspect = VK_IMAGE_ASPECT_COLOR_BIT;
        im.refs = 1;
        im
    }

    /// A tracked block-linear 64x64 RGBA8 image, as the write-back's kind question sees it.
    fn tiled(img: u64) -> Img {
        let mut im: Img = unsafe { std::mem::zeroed() };
        im.d = TexDesc { target: TARGET_2D, format: 0x25, flags: 0, samples: 0, width: 64, height: 64, depth: 1, levels: 1, stride: 0, pkg_block_h: 0 };
        im.L = layout(&im.d);
        im.f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        im.w = 64;
        im.h = 64;
        im.levels = 1;
        im.layers = 1;
        im.samples = 1;
        im.mem = 0x2000 as *const u8;
        im.img = VkImage(img);
        im.aspect = VK_IMAGE_ASPECT_COLOR_BIT;
        im.refs = 1;
        im.track = 1;
        im.pgen = 7;
        im.pool = 0xB001 as *const c_void;
        im
    }

    fn box_img(im: Img) -> *mut Img {
        Box::into_raw(Box::new(im))
    }

    /// A level child's write syncs the parent whole: the parent is written with the level moved by `lvk`
    /// and in Full mode, and the child goes on with no level of its own.
    #[test]
    fn a_child_with_a_rect_syncs_its_parent_whole() {
        let _g = guard();
        fresh();
        let parent = box_img(tiled(22));
        let mut kid: Img = unsafe { std::mem::zeroed() };
        kid.par = parent;
        kid.lvk = 1;
        kid.refs = 1;
        let kid = box_img(kid);
        let rc = Rect { lv: 0, l0: 0, nl: 1, x: 0, y: 0, w: 2, h: 2 };
        written(kid, 2, Bc::Rect(rc), "f.c", 1);
        // SAFETY: parent and kid are the images under test.
        unsafe {
            // the parent took the write at level 2 + 1, in Full mode
            assert_eq!((*parent).tiled_wb_levels, 1 << 3);
            assert_eq!((*parent).wb_pending, 1);
            assert_eq!((*parent).gpu_owned, 1);
            // the child went on with no level, so it is not queued for the mips
            assert_eq!((*kid).wb_pending, 0);
            assert_eq!((*kid).gpu_owned, 1);
        }
        let c = cache::lock();
        assert!(c.wb.contains(&parent));
        assert!(!c.wb.contains(&kid));
    }

    /// A cancelled entry leaves its place empty and keeps its reference; the write-back skips it.
    #[test]
    fn a_cancelled_entry_is_skipped_and_keeps_its_reference() {
        let _g = guard();
        fresh();
        let im = box_img(linear(11));
        written(im, -1, Bc::Deferred, "f.c", 1);
        let mut c = cache::lock();
        assert_eq!(c.wb.len(), 1);
        // SAFETY: im is queued, so it holds the queue's reference.
        assert_eq!(unsafe { (*im).refs }, 2);
        cancel(&mut c, im);
        assert!(c.wb[0].is_null());
        // SAFETY: im is the cancelled image.
        assert_eq!(unsafe { (*im).wb_pending }, 0);
        // SAFETY: the reference was not given back.
        assert_eq!(unsafe { (*im).refs }, 2);
        drop(c);
        writeback(VkCommandBuffer(1));
        let c = cache::lock();
        assert!(c.wb.is_empty());
    }

    /// A queue of linear, tiled, linear, refused, linear: the recorded pass asks for a new barrier, the
    /// refused one does not, and the copies go in recording order.
    #[test]
    fn the_queue_orders_its_copies_and_barriers() {
        let _g = guard();
        fresh();
        let (a, b, d, e, f) = (box_img(linear(11)), box_img(tiled(22)), box_img(linear(33)), box_img(linear(44)), box_img(linear(55)));
        // SAFETY: e's pool is another generation now, so its copy-back is refused.
        unsafe { (*e).pgen = 9 };
        written(a, -1, Bc::Deferred, "f.c", 1);
        written(b, 0, Bc::Deferred, "f.c", 1);
        written(d, -1, Bc::Deferred, "f.c", 1);
        written(e, -1, Bc::Deferred, "f.c", 1);
        written(f, -1, Bc::Deferred, "f.c", 1);
        let c = cache::lock();
        assert_eq!(c.wb.len(), 5);
        drop(c);
        super::tiled::reset_pipe();
        writeback(VkCommandBuffer(1));
        let ev = sys::take().0;
        let kinds: Vec<&str> = ev.iter().map(|e| e.what).collect();
        // a barrier before the first linear copy, the recorded pass's own, and one before the next linear
        assert_eq!(kinds.iter().filter(|k| **k == "fullbar").count(), 3, "{:?}", kinds);
        // the copies in recording order: a, the recorded pass's, d, f (e refused, no copy)
        let copies: Vec<u64> = ev.iter().filter(|e| e.what == "copy2buf").map(|e| e.a).collect();
        assert_eq!(copies, vec![11, 22, 33, 55], "{:?}", ev);
        // the refused linear one is red, the recorded pass is not
        let logs = sys::logs();
        assert!(logs.iter().any(|(_, s)| s.contains("cannot be copied back")));
        assert!(!logs.iter().any(|(_, s)| s.contains("not written back into its storage")));
    }

    /// An image whose last reference is the queue's is freed by the write-back.
    #[test]
    fn an_image_whose_last_reference_is_the_queues() {
        let _g = guard();
        fresh();
        let im = box_img(linear(11));
        written(im, -1, Bc::Deferred, "f.c", 1);
        // SAFETY: im is queued; make the queue's reference its only one.
        unsafe { (*im).refs = 1 };
        writeback(VkCommandBuffer(1));
        sys::run_after(u64::MAX);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 1);
    }
}