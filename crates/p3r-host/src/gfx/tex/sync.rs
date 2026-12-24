//! The copies into block-compressed aliases (`vka_tex.c` 2079-2223): what the GPU wrote into an
//! uncompressed image is copied into the block-compressed one over the same storage, all at submission
//! start or those a read needs.
//!
//! The queue is a field of the cache, behind its lock; [`any_pending`] is the one question a draw asks
//! without it.

use super::bc::{self, Ent, Queued, Rect};
use super::cache::Cache;
use super::first;
use super::sys;
use super::whole::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicI32, Ordering};

/// `g_nbc_sync`, read without the lock on every draw.
static NBC: AtomicI32 = AtomicI32::new(0);

/// How many of the copies are logged: the first eight.
static N_BC: AtomicI32 = AtomicI32::new(0);

/// `vka_tex_bc_sync_any_pending`: whether any image waits for a copy. Read without the lock.
pub fn any_pending() -> bool {
    NBC.load(Ordering::Relaxed) != 0
}

/// Tell [`any_pending`] what the queue holds. Every place that changes it calls this.
fn note(c: &Cache) {
    NBC.store(i32::from(c.bc.pending()), Ordering::Relaxed);
}

/// An image as the queue and the copy see it.
///
/// # Safety
/// `im` is a live image.
pub fn side(im: *mut Img) -> bc::Side {
    // SAFETY: im is a live image.
    unsafe {
        bc::Side {
            mem: (*im).mem as usize,
            compressed: (*im).f.compressed(),
            bpb: (*im).f.bpb,
            bw: (*im).f.bw,
            bh: (*im).f.bh,
            w: (*im).w,
            h: (*im).h,
            levels: (*im).levels,
            layers: (*im).layers,
        }
    }
}

/// `bc_cancel_locked`: the forced free in [`Cache::drop_pool`] drops the queue's reference. The entry
/// stays, empty, taking one of the 64 places until the next flush.
pub fn cancel(c: &mut Cache, im: *mut Img) {
    c.bc.cancel(im);
    note(c);
}

/// `bc_sync_queue_locked`: caller holds the lock.
pub fn queue_locked(c: &mut Cache, im: *mut Img, rc: Option<&Rect>) {
    // SAFETY: im is a live image.
    if unsafe { (*im).f.compressed() || (*im).mem.is_null() || (*im).refs == 0 } {
        // an image dropped during the pass is not queued
        return;
    }
    let s = side(im);
    let mut q = std::mem::take(&mut c.bc);
    let r = q.queue(im, rc, || c.live_at(s.mem).any(|o| bc::matches(&s, &side(o))));
    c.bc = q;
    match r {
        Queued::New => {
            // SAFETY: im is a live image.
            unsafe { (*im).refs += 1 };
        }
        Queued::Full => {
            sys::red_once(
                "bc-full",
                "bc alias sync: more than 64 images wait for a copy into their block-compressed alias; the rest are skipped until the queue drains",
            );
        }
        Queued::Known | Queued::NoAlias => {}
    }
    note(c);
}

/// `vka_tex_bc_sync_queue_rect`: a subregion of an image the GPU wrote.
pub fn queue_rect(im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
    if im.is_null() || w == 0 || h == 0 || nl == 0 {
        return;
    }
    // SAFETY: im is a live image.
    if !unsafe { (*im).par }.is_null() {
        // a level child (its callers give the parent's level already): the whole image
        queue_full(im);
        return;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).is_video != 0 || (*im).f.compressed() || (*im).mem.is_null() } {
        return;
    }
    let rc = Rect { lv, l0, nl, x, y, w, h };
    let mut c = super::cache::lock();
    queue_locked(&mut c, im, Some(&rc));
}

/// `vka_tex_bc_sync_queue_full`: the whole image.
pub fn queue_full(im: *mut Img) {
    if im.is_null() {
        return;
    }
    // SAFETY: im is a live image, and so is every parent above it.
    let mut im = im;
    while !unsafe { (*im).par }.is_null() {
        // SAFETY: im is a live image.
        im = unsafe { (*im).par };
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).is_video != 0 || (*im).f.compressed() || (*im).mem.is_null() } {
        return;
    }
    let mut c = super::cache::lock();
    queue_locked(&mut c, im, None);
}

/// `bc_sync_src_matches_read_locked`: a draw or dispatch of `id` reads what `src` wrote.
fn reads_it(c: &Cache, src: *mut Img, id: i32) -> bool {
    if id <= 0 {
        return false;
    }
    let Some(e) = c.reg.lookup(id) else {
        return false;
    };
    // SAFETY: src is a live image.
    if e.t.serial == 0 || e.t.mem != unsafe { (*src).mem }.cast_mut() || treg_dead(id, e) {
        return false;
    }
    let Some(im) = c.map_get(e.t.serial) else {
        return false;
    };
    if im.is_null() {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe { (*im).inited != 0 && !first::pool_dead(im) && bc::matches(&side(src), &side(im)) }
}

/// `treg_dead`: the texture's pool was finalized since it was registered, or is another pool now.
fn treg_dead(id: i32, e: &super::registry::Entry) -> bool {
    if e.t.pool.is_null() || e.pgen == 0 {
        return false;
    }
    if sys::pool_live(e.t.pool, std::ptr::null_mut(), std::ptr::null_mut()) == e.pgen {
        return false;
    }
    if sys::counted("treg-dead", 8) {
        sys::log(&format!(
            "texture ID {} (serial {}, storage {:p}): its pool {:p} was finalized after the registration: null view",
            id,
            e.t.serial,
            e.t.mem,
            e.t.pool
        ));
    }
    true
}

/// `bc_sync_kept_locked`: a queued image that is one of the open render pass's colour targets stays
/// queued until the pass ends, seen through its level children to the top parent.
fn kept(src: *mut Img, keep: &[*mut Img]) -> bool {
    keep.iter().any(|&k| {
        let mut k = k;
        while !k.is_null() {
            // SAFETY: k is a live image.
            let p = unsafe { (*k).par };
            if p.is_null() {
                break;
            }
            k = p;
        }
        k == src
    })
}

/// `bc_sync_src_matches_reads_locked`.
fn matches_reads(c: &Cache, src: *mut Img, ids: &[i32]) -> bool {
    ids.iter().any(|&id| reads_it(c, src, id))
}

/// `bc_sync_flush_locked`: caller holds the lock.
pub fn flush_locked(c: &mut Cache, cb: VkCommandBuffer, ids: &[i32], keep: &[*mut Img], where_: Option<&str>) {
    if !c.bc.pending() || cb.is_null() {
        return;
    }
    let mut any_bc = false;
    // (the queue is moved out so the predicate below may read the cache)
    let mut q = std::mem::take(&mut c.bc);
    let out: Vec<Ent<*mut Img>> = q.take(|src| !ids.is_empty() && (kept(src, keep) || !matches_reads(c, src, ids)));
    c.bc = q;
    for ent in out {
        let Some(src) = ent.im else {
            continue; // cancelled by cancel (its pool was dropped)
        };
        // SAFETY: src is a live image.
        let (mem, inited) = unsafe { ((*src).mem, (*src).inited) };
        // SAFETY: src is a live image.
        if !mem.is_null() && inited != 0 && !unsafe { first::pool_dead(src) } {
            // The destinations are collected before the cache is changed: unref below may free src.
            let dsts: Vec<*mut Img> = c.live_at(mem as usize).filter(|&o| {
                // SAFETY: o is live in the list.
                unsafe { (*o).inited != 0 && !first::pool_dead(o) && bc::matches(&side(src), &side(o)) }
            }).collect();
            for dst in dsts {
                if !any_bc {
                    sys::full_barrier(cb);
                    any_bc = true;
                }
                // SAFETY: src and dst are live images.
                let regs = {
                    let (s, d) = (side(src), side(dst));
                    bc::regions(&s, &d, ent.full, &ent.r)
                };
                if !regs.is_empty() {
                    // SAFETY: src and dst are live images.
                    let (sa, da, si, di) = unsafe { ((*src).aspect, (*dst).aspect, (*src).img, (*dst).img) };
                    let v: Vec<VkImageCopy> = regs
                        .iter()
                        .map(|r| VkImageCopy {
                            srcSubresource: VkImageSubresourceLayers { aspectMask: sa, mipLevel: r.lv, baseArrayLayer: r.l0, layerCount: r.nl },
                            srcOffset: VkOffset3D { x: r.sx as i32, y: r.sy as i32, z: 0 },
                            dstSubresource: VkImageSubresourceLayers { aspectMask: da, mipLevel: r.lv, baseArrayLayer: r.l0, layerCount: r.nl },
                            dstOffset: VkOffset3D { x: r.dx as i32, y: r.dy as i32, z: 0 },
                            extent: VkExtent3D { width: r.w, height: r.h, depth: 1 },
                        })
                        .collect();
                    sys::cmd_copy_image(cb, si, di, &v);
                }
                // A destination without regions is copied nothing but still becomes GPU content.
                // SAFETY: dst is a live image.
                unsafe { (*dst).gpu_owned = 1 };
                // SAFETY: src and dst are live images.
                let (ss, sw, sh, sf, ds, dw, dh, df) = unsafe { ((*src).serial, (*src).w, (*src).h, (*src).f.vk, (*dst).serial, (*dst).w, (*dst).h, (*dst).f.vk) };
                first::gpu_wrote(c, dst);
                if N_BC.fetch_add(1, Ordering::Relaxed) < 8 {
                    sys::log(&format!(
                        "bc alias sync: {} ({}{} reg) src serial={} ({}x{} fmt={}) -> dst serial={} ({}x{} fmt={}) mem={:p}",
                        where_.unwrap_or("ordered"),
                        if !ent.full && !ent.r.is_empty() { "rect " } else { "full " },
                        regs.len(),
                        ss,
                        sw,
                        sh,
                        sf,
                        ds,
                        dw,
                        dh,
                        df,
                        mem
                    ));
                }
            }
        }
        // copied, or its alias is gone; it may be freed, so nothing of it is read after this
        c.unref(src);
    }
    if any_bc {
        sys::full_barrier(cb);
    }
    note(c);
}

/// `vka_tex_bc_sync_reads_pending`: whether a draw or dispatch of `ids` reads a queued image.
pub fn reads_pending(ids: &[i32], keep: &[*mut Img]) -> bool {
    if !any_pending() || ids.is_empty() {
        return false;
    }
    sys::pool_use(true);
    let c = super::cache::lock();
    let pending = c.bc.any(|src| !kept(src, keep) && matches_reads(&c, src, ids));
    drop(c);
    sys::pool_use(false);
    pending
}

/// `vka_tex_bc_sync_flush_reads`: the queued copies a read needs, into `cb`.
pub fn flush_reads(cb: VkCommandBuffer, ids: &[i32], keep: &[*mut Img], where_: Option<&str>) {
    if cb.is_null() || ids.is_empty() || !any_pending() {
        return;
    }
    sys::pool_use(true);
    let mut c = super::cache::lock();
    flush_locked(&mut c, cb, ids, keep, where_);
    drop(c);
    sys::pool_use(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use super::super::writes::Step;
    use crate::gfx::tex_layout::{TexDesc, TexLayout};
    use crate::gfx::vka::tex::Fmt;


    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        sys::set_make(|m| m.pool = 0);
        NBC.store(0, Ordering::Relaxed);
        N_BC.store(0, Ordering::Relaxed);
        let mut c = cache::lock();
        // only what this module reads: another module's tests share the cache
        c.bc = bc::Queue::new();
        c.live = Default::default();
        c.live_gen = 0;
        c.smap = Default::default();
        c.tf_n = [0; Step::N];
        c.tfgw = Default::default();
        c.tf_epoch = 0;
        c
    }

    /// The lock let go, for the calls that take it themselves.
    fn unlock(c: std::sync::MutexGuard<'static, Cache>) {
        drop(c);
    }

    fn fmt(vk: i32, bpb: u8, bw: u8, bh: u8) -> Fmt {
        Fmt { vk, view: vk, kind: 0, srgb: 0, bpb, bw, bh }
    }

    /// An uncompressed 4x4 image (bpb 8) over the storage of a 16x16 BC1 image (4x4 blocks, bpb 8).
    fn pair() -> (*mut Img, *mut Img) {
        let src = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        let dst = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        let mem: *mut u8 = Box::into_raw(vec![0u8; 256].into_boxed_slice()).cast();
        // SAFETY: src and dst are the images under test.
        unsafe {
            for im in [src, dst] {
                (*im).mem = mem;
                (*im).L = TexLayout { layer_size: 256, ..Default::default() };
                (*im).d = TexDesc::default();
                (*im).refs = 1;
                (*im).inited = 1;
                (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            }
            (*src).f = fmt(1, 8, 1, 1);
            (*src).w = 4;
            (*src).h = 4;
            (*src).levels = 1;
            (*src).layers = 1;
            (*src).img = VkImage(1);
            (*dst).f = fmt(2, 8, 4, 4);
            (*dst).w = 16;
            (*dst).h = 16;
            (*dst).levels = 1;
            (*dst).layers = 1;
            (*dst).img = VkImage(2);
        }
        (src, dst)
    }

    fn kid_of(src: *mut Img) -> *mut Img {
        let k = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: k and src are the images under test.
        unsafe {
            (*k).par = src;
            (*k).refs = 1;
        }
        k
    }

    /// The rect `vka_tex_bc_sync_queue_rect` is given by a draw.
    fn rc() -> Rect {
        Rect { lv: 0, l0: 0, nl: 1, x: 0, y: 0, w: 2, h: 2 }
    }

    #[test]
    fn the_count_follows_queue_cancel_and_flush() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        assert!(!any_pending());
        queue_locked(&mut c, src, None);
        assert!(any_pending());
        // SAFETY: src is queued, so it holds a reference of the queue's own.
        assert_eq!(unsafe { (*src).refs }, 2);
        cancel(&mut c, src);
        assert!(any_pending()); // the entry stays, empty, until the flush
        unlock(c);
        // nothing to flush without ids
        flush_reads(VkCommandBuffer(1), &[], &[], None);
        assert!(any_pending());
        let mut c = cache::lock();
        flush_locked(&mut c, VkCommandBuffer(1), &[], &[], None);
        assert!(!any_pending());
        // SAFETY: the cancelled entry had no image, so its reference was never taken twice.
        assert_eq!(unsafe { (*src).refs }, 2);
    }

    #[test]
    fn the_public_entry_points_take_the_lock_themselves() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        unlock(c);
        queue_full(src);
        assert!(any_pending());
        // SAFETY: src is queued, so it holds a reference of the queue's own.
        let mut c = cache::lock();
        assert_eq!(unsafe { (*src).refs }, 2);
        unlock(c);
        queue_rect(src, 0, 0, 1, 4, 0, 2, 2);
        // SAFETY: src is still queued, so its reference was not taken twice.
        let c = cache::lock();
        assert_eq!(unsafe { (*src).refs }, 2);
    }

    #[test]
    fn an_image_without_a_block_compressed_alias_is_not_queued() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        // SAFETY: src is a live image, dropped during the pass.
        unsafe { (*src).refs = 0 };
        queue_locked(&mut c, src, None);
        assert!(!any_pending());
        // SAFETY: src is a live image, and compressed.
        unsafe { (*src).refs = 1; (*src).f.bw = 4; (*src).f.bh = 4 }
        queue_locked(&mut c, src, None);
        assert!(!any_pending()); // compressed: not queued at all
    }

    #[test]
    fn the_red_line_is_once() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        for _ in 0..(bc::MAX + 1) {
            let (src, dst) = pair();
            c.live_add(src);
            c.live_add(dst);
            queue_locked(&mut c, src, None);
        }
        let logs = sys::logs();
        assert_eq!(logs.iter().filter(|(_, s)| s.contains("more than 64 images")).count(), 1);
    }

    #[test]
    fn a_flush_copies_and_makes_the_destination_gpu_content() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        queue_locked(&mut c, src, None);
        flush_locked(&mut c, VkCommandBuffer(1), &[], &[], None);
        let ev = sys::take().0;
        let k: Vec<&str> = ev.iter().map(|e| e.what).collect();
        assert_eq!(k, vec!["fullbar", "copyimg2", "fullbar"], "{:?}", k);
        // SAFETY: dst is a live image.
        assert_eq!(unsafe { (*dst).gpu_owned }, 1);
        // SAFETY: src's queue reference went with the flush.
        assert_eq!(unsafe { (*src).refs }, 1);
        assert!(!any_pending());
        assert!(sys::logs().iter().any(|(_, s)| s.contains("bc alias sync: ordered (full 1 reg)")));
    }

    #[test]
    fn a_rect_entry_copies_only_its_rects() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        queue_locked(&mut c, src, Some(&rc()));
        flush_locked(&mut c, VkCommandBuffer(1), &[], &[], None);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "copyimg2").count(), 1);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("(rect 1 reg)")));
    }

    #[test]
    fn a_flush_whose_last_reference_frees_the_source() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        queue_locked(&mut c, src, None);
        // SAFETY: src is a live image with the queue's reference as its only one.
        unsafe { (*src).refs = 1 };
        flush_locked(&mut c, VkCommandBuffer(1), &[], &[], None);
        sys::run_after(u64::MAX);
        assert_eq!(sys::take().0.iter().filter(|e| e.what == "image").count(), 1);
    }

    #[test]
    fn a_level_child_keeps_its_parent_queued() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        let kid = kid_of(src);
        c.live_add(src);
        c.live_add(dst);
        c.live_add(kid);
        queue_locked(&mut c, src, None);
        flush_locked(&mut c, VkCommandBuffer(1), &[3], &[kid], None);
        assert!(any_pending()); // the child names the parent, so it stays
        // SAFETY: src is still queued, so it still holds the queue's reference.
        assert_eq!(unsafe { (*src).refs }, 2);
    }

    #[test]
    fn an_id_whose_pool_died_does_not_read_the_source() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        c.map_put(5, dst);
        let t = super::super::registry::TexObj { serial: 5, mem: unsafe { (*src).mem }.cast_mut(), pool: 0x900 as *mut std::ffi::c_void, ..Default::default() };
        c.reg.register(3, Some(&t), None, false, 7);
        // the pool is live at the generation it was registered at: not dead, and it reads
        sys::set_make(|m| m.pool = 7);
        queue_locked(&mut c, src, None);
        unlock(c);
        assert!(reads_pending(&[3], &[]));
        // the pool was finalized: the registration is dead
        sys::set_make(|m| m.pool = 8);
        assert!(!reads_pending(&[3], &[]));
    }

    #[test]
    fn a_video_image_is_not_queued() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        c.live_add(src);
        c.live_add(dst);
        // SAFETY: src is a live image of a video pool.
        unsafe { (*src).is_video = 1 };
        unlock(c);
        queue_rect(src, 0, 0, 1, 0, 0, 2, 2);
        assert!(!any_pending());
    }

    #[test]
    fn a_level_child_queues_its_parent_whole() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let (src, dst) = pair();
        let kid = kid_of(src);
        c.live_add(src);
        c.live_add(dst);
        c.live_add(kid);
        unlock(c);
        queue_rect(kid, 0, 0, 1, 0, 0, 2, 2);
        assert!(any_pending());
        let c = cache::lock();
        // the parent is the one queued, not the child
        assert!(c.bc.any(|k| k == src));
        assert!(!c.bc.any(|k| k == kid));
    }
}
