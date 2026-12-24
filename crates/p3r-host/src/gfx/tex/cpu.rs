//! The CPU's writes into a texture's storage (`vka_tex.c` 3353-3357, 3375-3381, 3459-3477 and
//! 3565-3664): the texture stopped having an image, a flush over a registered texture, and a
//! `WriteTexels` region copy.
//!
//! Every function takes the cache's lock itself, as the C does. The three answers a CPU write can get are
//! the same: the storage is read again at the next prepare, either whole ([`super::regions::fallback_whole`])
//! or by the region copies queued here.

use super::cache::{self, Cache};
use super::first;
use super::mode::Mode;
use super::regions;
use super::registry::TexObj;
use super::sys;
use super::writes::Step;
use crate::gfx::nvn::rec::CopyRegion;
use crate::gfx::vka::tex::Img;
use std::sync::atomic::{AtomicI32, Ordering};

/// `nvn_tex_follow`'s mode-0 mark: the serial leaves the rule's flush set, so its next first use is not
/// the rule's alone.
fn tf_mark_mode0(c: &mut Cache, serial: u64) {
    c.tfcpuw.remove(&serial);
}

/// `tf_img_mode0`: the image is tracked through mode 0's path from now on, so the rule no longer decides
/// its write-back.
fn tf_img_mode0(im: *mut Img) {
    // SAFETY: im is a live image.
    let im = unsafe { if !(*im).par.is_null() { (*im).par } else { im } };
    // SAFETY: im is a live image.
    unsafe {
        (*im).tf = 0;
    }
}

/// `tf_img_untracked`: the image no longer follows its storage, as in mode 0.
fn tf_img_untracked(im: *mut Img) {
    // SAFETY: im is a live image.
    unsafe {
        (*im).tf = 0;
        (*im).tf_key = 0;
    }
}

/// `mtl_cpu_tex_count`: the live images whose content follows their storage.
pub fn tracked_count() -> u32 {
    let c = cache::lock();
    let mut n = 0u32;
    for i in 0..c.live.len() {
        // SAFETY: the image is live in the list.
        let im = unsafe { &*c.live.at(i) };
        if im.track != 0 && im.gpu_owned == 0 {
            n += 1;
        }
    }
    n
}

/// `mtl_tex_cpu_written`: the CPU wrote the texture's storage. With no image yet both marks are taken;
/// with one, it is uploaded again at the next prepare and stops being the rule's.
pub fn cpu_written(t: &TexObj) {
    let mut c = cache::lock();
    match c.map_get(t.serial) {
        None => {
            c.cpuw_take(t.serial, true);
            tf_mark_mode0(&mut c, t.serial);
        }
        Some(im) if !im.is_null() => {
            tf_img_mode0(im);
            regions::fallback_whole(&mut c, im);
        }
        // an entry without an image: its format was refused, nothing follows it
        Some(_) => {}
    }
}

/// `mtl_tex_flushed`: a flush over a registered texture. Three reasons in this order leave the texture as
/// it is; the others upload it again or take it from its storage at its first use.
pub fn flushed(t: &TexObj) {
    let mut c = cache::lock();
    let e = c.map_get(t.serial);
    let im = e.unwrap_or(std::ptr::null_mut());
    // SAFETY: im is the image of the entry, or null.
    let top = unsafe { if !im.is_null() && !(*im).par.is_null() { (*im).par } else { im } };
    // The two GPU-content questions are asked only when the ones before said no.
    let why = if !top.is_null() {
        // SAFETY: top is a live image.
        if unsafe { (*top).gpu_owned } != 0 {
            Some("its image is GPU content")
        } else {
            None
        }
    } else {
        None
    };
    let why = match why {
        Some(w) => Some(w),
        None if first::gpu_image_over(&c, t.mem) => Some("a GPU-written image starts at its storage"),
        None if first::gpu_epoch(&c, t.mem, t.l.size as u64, top) != 0 => Some("a GPU-written image lies over its storage"),
        None => None,
    };
    if let Some(why) = why {
        let k = c.tf_n[Step::FlushGpu as usize];
        c.tf_n[Step::FlushGpu as usize] = k + 1;
        if k < 8 {
            sys::log(&format!(
                "texture follow: serial {} {}x{} format {:#x} flushed by the CPU, not uploaded: {why} ({} so far)",
                t.serial, t.d.width, t.d.height, t.d.format, k + 1
            ));
        }
    } else if e.is_none() {
        c.cpuw_take(t.serial, true);
        c.tfcpuw.insert(t.serial);
        c.tf_n[Step::FlushNew as usize] += 1;
    } else if !im.is_null() {
        // An image mode 0 tracks already stays mode 0's: the rule takes one only when it did not follow.
        // SAFETY: top is a live image.
        if super::rules::flush_takes(unsafe { (*top).track } != 0) {
            // SAFETY: top is a live image.
            unsafe { (*top).tf = 1 };
        }
        regions::fallback_whole(&mut c, im);
        let k = c.tf_n[Step::FlushRedo as usize];
        c.tf_n[Step::FlushRedo as usize] = k + 1;
        if k < 8 {
            sys::log(&format!(
                "texture follow: serial {} {}x{} format {:#x} flushed by the CPU after its first use: uploaded again, then follows its storage ({} so far)",
                t.serial, t.d.width, t.d.height, t.d.format, k + 1
            ));
        }
    }
}

/// The first eight coalescing lines of the process.
static COAL: AtomicI32 = AtomicI32::new(0);

/// `mtl_tex_write_region`: a `WriteTexels` copy of a region of the texture into its image. Everything the
/// region is not — a converted format, a level the image does not have, a rectangle outside the level, a
/// coalesce limit passed — falls back to a whole re-upload from the storage.
pub fn write_region(t: &TexObj, level: u32, layer0: u32, r: &CopyRegion, src: *const u8, row: usize, img: usize) {
    if src.is_null() {
        return;
    }
    let mut c = cache::lock();
    let im = c.map_get(t.serial).unwrap_or(std::ptr::null_mut());
    if im.is_null() {
        c.cpuw_take(t.serial, true);
        tf_mark_mode0(&mut c, t.serial);
        return;
    }
    // A level child's storage is its parent's.
    // SAFETY: im is a live image.
    let owner = unsafe { if !(*im).par.is_null() { (*im).par } else { im } };
    // SAFETY: im and owner are live images.
    if unsafe { (*im).gpu_owned != 0 || (*owner).gpu_owned != 0 } || unsafe { first::pool_dead(im) } {
        return;
    }
    // A texture the game updates through WriteTexels gets its content from those writes, so it stops
    // following its pages: tracking it write-protected the pool memory around it, which is shared with
    // command memory, and a large atlas faulted tens of thousands of times.
    // SAFETY: im is a live image.
    unsafe {
        if (*im).track != 0 || (*im).mode == Mode::Track as u8 {
            (*im).track = 0;
            (*im).mode = Mode::Fill as u8;
        }
    }
    tf_img_untracked(im);
    // SAFETY: im is a live image.
    unsafe {
        (*im).wt = 1;
    }
    // SAFETY: owner is a live image.
    if unsafe { (*owner).cpu_dirty } != 0 {
        // A whole-image re-upload from guest storage is already scheduled, and the raw bytes are already
        // in the storage.
        // SAFETY: owner is a live image.
        if unsafe { (*owner).rw_pend } != 0 {
            regions::cancel(&mut c, owner, true);
        }
        // SAFETY: im is a live image.
        if im != owner && unsafe { (*im).rw_pend } != 0 {
            regions::cancel(&mut c, im, true);
        }
        return;
    }
    // SAFETY: im is a live image.
    let f = unsafe { &(*im).f };
    let nz = if r.depth != 0 { r.depth } else { 1 };
    // SAFETY: im is a live image.
    let (iw, ih, layers, levels) = unsafe { ((*im).w, (*im).h, (*im).layers, (*im).levels) };
    // A level past 31 is refused below, as every level the image does not have.
    let lw = iw.checked_shr(level).unwrap_or(0).max(1);
    let lh = ih.checked_shr(level).unwrap_or(0).max(1);
    // SAFETY: im is a live image.
    let whole = unsafe {
        (*im).f.kind >= 3
            || (*im).m.z()
            || (*im).is_video != 0
            || !(*im).par.is_null()
            || (*im).base != 0
            || (*im).rsc != 0
            || level >= levels
            || r.zoffset < 0
            || nz < 0
            || layer0.wrapping_add(r.zoffset as u32).wrapping_add(nz as u32) > layers
            || r.xoffset < 0
            || r.yoffset < 0
            || r.width <= 0
            || r.height <= 0
            || (r.xoffset as u64) + (r.width as u32 as u64) > lw as u64
            || (r.yoffset as u64) + (r.height as u32 as u64) > lh as u64
    };
    if whole {
        regions::fallback_whole(&mut c, im);
        return;
    }
    let bx = (r.width as u32 + f.bw as u32 - 1) / f.bw as u32;
    let by = (r.height as u32 + f.bh as u32 - 1) / f.bh as u32;
    let row_bytes = bx as usize * f.bpb as usize;
    let slice_bytes = row_bytes * by as usize;
    // A row or image stride of 0 means the bytes are tight.
    let src_row = if row != 0 { row } else { row_bytes };
    let src_img = if img != 0 { img } else { src_row * by as usize };
    if slice_bytes == 0 {
        return;
    }
    // SAFETY: im is a live image.
    let pend = unsafe { (*im).rw_pend } as u64;
    if pend + nz as u32 as u64 > regions::limit(unsafe { (*im).L.size } as u64) as u64 {
        let k = COAL.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            // SAFETY: im is a live image.
            sys::log(&format!(
                "region write serial {} ({}x{}): {} pending writes coalesced into whole-image upload",
                unsafe { (*im).serial },
                iw,
                ih,
                pend
            ));
        }
        regions::fallback_whole(&mut c, im);
        return;
    }
    for z in 0..nz {
        // The C's malloc cannot fail here: a slice of a region copy is at most one level's bytes.
        let mut data = Vec::with_capacity(slice_bytes);
        for y in 0..by as usize {
            // SAFETY: src holds nz * src_img bytes of the copy's source.
            let p = unsafe { src.add(z as usize * src_img + y * src_row) };
            data.extend_from_slice(unsafe { std::slice::from_raw_parts(p, row_bytes) });
        }
        c.writes.push(Some(regions::Write {
            im,
            level,
            layer: layer0.wrapping_add((r.zoffset as u32).wrapping_add(z as u32)),
            x: r.xoffset,
            y: r.yoffset,
            w: r.width as u32,
            h: r.height as u32,
            data,
            copied: false,
        }));
        // SAFETY: im is a live image.
        unsafe {
            (*im).refs += 1;
            // Not evicted while it waits.
            (*im).rw_pend += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::regions::Write;
    use crate::gfx::tex_layout::{TexDesc, TexLayout};

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// The cache reset and the stand-ins cleared. The guard is let go again: every function under test
    /// takes the cache's lock itself, as the C does.
    fn fresh() {
        sys::take();
        sys::take_logs();
        sys::set_frame(1);
        sys::set_fence(0);
        let mut c = cache::lock();
        *c = Cache::new();
    }

    /// The cache, set up under the lock and let go again.
    fn setup(f: impl FnOnce(&mut Cache)) {
        let mut c = cache::lock();
        f(&mut c);
    }

    fn img() -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = crate::gfx::vka::tex::Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64, layer_size: 64 * 64, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).serial = 11;
            (*im).refs = 1;
        }
        im
    }

    fn reg() -> CopyRegion {
        CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 8, height: 8, depth: 1 }
    }

    fn tex(im: *mut Img) -> TexObj {
        // SAFETY: im is the image under test.
        TexObj { serial: unsafe { (*im).serial }, mem: 0x1000 as *mut u8, ..Default::default() }
    }

    #[test]
    fn a_texture_with_no_image_is_marked_and_queued_nothing() {
        let _g = guard();
        fresh();
        let im = img();
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.cpuw.contains(&11));
        assert!(c.writes.is_empty());
        // SAFETY: im is untouched.
        assert_eq!(unsafe { (*im).wt }, 0);
    }

    #[test]
    fn a_null_source_returns_before_the_lock() {
        let _g = guard();
        fresh();
        let im = img();
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        write_region(&t, 0, 0, &reg(), std::ptr::null(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im was not taken over.
        assert_eq!(unsafe { (*im).wt }, 0);
    }

    #[test]
    fn a_gpu_written_image_queues_nothing() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).gpu_owned = 1 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im was not taken over.
        assert_eq!(unsafe { (*im).wt }, 0);
    }

    #[test]
    fn a_parent_that_is_gpu_written_queues_nothing() {
        let _g = guard();
        fresh();
        let p = img();
        let k = img();
        // SAFETY: p and k are the images under test.
        unsafe {
            (*k).par = p;
            (*p).gpu_owned = 1;
        }
        setup(|c| c.map_put(11, k));
        let t = tex(k);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: k was not taken over.
        assert_eq!(unsafe { (*k).wt }, 0);
    }

    #[test]
    fn a_dead_pool_queues_nothing() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).pdead = 1 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        assert_eq!(unsafe { (*im).wt }, 0);
    }

    #[test]
    fn a_tracked_image_stops_following_and_is_marked() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).track = 1;
            (*im).mode = Mode::Track as u8;
            (*im).tf = 1;
            (*im).tf_key = 1;
        }
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).track }, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).mode }, Mode::Fill as u8);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).tf }, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).tf_key }, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).wt }, 1);
        let c = cache::lock();
        assert_eq!(c.writes.len(), 1);
        // SAFETY: im holds the entry's reference.
        assert_eq!(unsafe { (*im).refs }, 2);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).rw_pend }, 1);
    }

    #[test]
    fn an_owner_already_queued_cancels_and_returns() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).cpu_dirty = 1;
            (*im).rw_pend = 1;
            (*im).refs = 2;
        }
        setup(|c| {
            c.map_put(11, im);
            c.writes.push(Some(Write { im, level: 0, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![0], copied: true }));
        });
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).rw_pend }, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).refs }, 1);
        // SAFETY: im was marked, not queued again.
        assert_eq!(unsafe { (*im).wt }, 1);
    }

    #[test]
    fn a_child_of_a_queued_owner_cancels_both() {
        let _g = guard();
        fresh();
        let p = img();
        let k = img();
        // SAFETY: p and k are the images under test.
        unsafe {
            (*k).par = p;
            (*p).cpu_dirty = 1;
            (*p).rw_pend = 1;
            (*p).refs = 2;
            (*k).rw_pend = 1;
            (*k).refs = 2;
        }
        setup(|c| {
            c.map_put(11, k);
            c.writes.push(Some(Write { im: p, level: 0, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![0], copied: true }));
            c.writes.push(Some(Write { im: k, level: 0, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![0], copied: true }));
        });
        let t = tex(k);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: both gave back their entries' references.
        assert_eq!(unsafe { (*p).refs }, 1);
        assert_eq!(unsafe { (*k).refs }, 1);
        // SAFETY: both are unqueued.
        assert_eq!(unsafe { (*p).rw_pend }, 0);
        assert_eq!(unsafe { (*k).rw_pend }, 0);
    }

    #[test]
    fn a_region_outside_its_level_falls_back_whole() {
        let _g = guard();
        fresh();
        let im = img();
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let mut r = reg();
        r.xoffset = 60; // 60 + 8 > 64
        let src = [0u8; 64];
        write_region(&t, 0, 0, &r, src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im is queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 1);
        assert_eq!(c.redo.len(), 1);
    }

    #[test]
    fn a_depth_or_video_or_scaled_image_falls_back_whole() {
        let _g = guard();
        for case in 0..5 {
            fresh();
            let im = img();
            // SAFETY: im is the image under test.
            unsafe {
                match case {
                    0 => (*im).f.kind = 3,
                    1 => (*im).m.mark_z(),
                    2 => (*im).is_video = 1,
                    3 => (*im).base = 1,
                    _ => (*im).rsc = 1,
                }
            }
            setup(|c| c.map_put(11, im));
            let t = tex(im);
            let src = [0u8; 64];
            write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
            let c = cache::lock();
            assert!(c.writes.is_empty(), "case {case}");
            // SAFETY: im is queued.
            assert_eq!(unsafe { (*im).cpu_dirty }, 1, "case {case}");
        }
    }

    #[test]
    fn a_level_past_the_image_falls_back_whole() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).levels = 2 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 2, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im is queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 1);
    }

    #[test]
    fn a_layer_past_the_image_falls_back_whole() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).layers = 2 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let mut r = reg();
        r.zoffset = 1;
        r.depth = 2; // 0 + 1 + 2 > 2
        let src = [0u8; 64];
        write_region(&t, 0, 0, &r, src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im is queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 1);
    }

    #[test]
    fn a_zero_slice_queues_nothing_and_marks_nothing_further() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).f.bpb = 0 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let src = [0u8; 64];
        write_region(&t, 0, 0, &reg(), src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert!(c.writes.is_empty());
        // SAFETY: im was marked but not queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 0);
        assert_eq!(unsafe { (*im).wt }, 1);
    }

    #[test]
    fn three_slices_carry_a_row_and_an_image_stride() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).layers = 4 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let mut r = reg();
        r.width = 4;
        r.height = 2;
        r.depth = 3;
        // tight rows of 4 bytes, 2 rows a slice, 3 slices: the source is 4 * 2 * 3 = 24 bytes
        let src: Vec<u8> = (0..24u8).collect();
        write_region(&t, 0, 0, &r, src.as_ptr(), 4, 8);
        let c = cache::lock();
        assert_eq!(c.writes.len(), 3);
        for (z, w) in c.writes.iter().enumerate() {
            let w = w.as_ref().unwrap();
            assert_eq!(w.data.len(), 8);
            assert_eq!(&w.data, &src[z * 8..z * 8 + 8]);
            assert_eq!(w.layer, z as u32);
            assert_eq!(w.w, 4);
            assert_eq!(w.h, 2);
        }
        // SAFETY: im holds three references.
        assert_eq!(unsafe { (*im).refs }, 4);
        assert_eq!(unsafe { (*im).rw_pend }, 3);
    }

    #[test]
    fn the_coalesce_limit_falls_back_and_logs_eight_times() {
        let _g = guard();
        fresh();
        let src = vec![0u8; 64 * 64];
        let mut ims = Vec::new();
        for k in 0..10 {
            let im = img();
            // SAFETY: im is the image under test.
            unsafe {
                (*im).L.size = 1 << 20; // limit 64
                (*im).layers = 65;
                (*im).serial = 11 + k as u64;
            }
            setup(|c| c.map_put(11 + k as u64, im));
            ims.push(im);
        }
        let mut r = reg();
        r.depth = 65;
        for &im in &ims {
            let t = tex(im);
            write_region(&t, 0, 0, &r, src.as_ptr(), 0, 0);
        }
        let c = cache::lock();
        assert!(c.writes.is_empty());
        let logs = sys::logs();
        assert_eq!(logs.len(), 8);
        assert!(logs[0].1.contains("pending writes coalesced into whole-image upload"), "{}", logs[0].1);
        drop(c);
        // a second write to an image already queued takes the already-queued path, not the limit
        let t = tex(ims[0]);
        write_region(&t, 0, 0, &r, src.as_ptr(), 0, 0);
        assert_eq!(sys::logs().len(), 8);
    }

    #[test]
    fn the_limit_is_not_passed_at_its_edge() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).L.size = 1 << 20; // limit 64
            (*im).layers = 64;
        }
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        let mut r = reg();
        r.depth = 64;
        let src = vec![0u8; 64 * 64];
        write_region(&t, 0, 0, &r, src.as_ptr(), 0, 0);
        let c = cache::lock();
        assert_eq!(c.writes.len(), 64); // 0 + 64 is not over 64
        assert!(sys::logs().is_empty());
    }

    #[test]
    fn a_flush_with_no_image_takes_both_marks() {
        let _g = guard();
        fresh();
        let im = img();
        let t = tex(im);
        flushed(&t);
        let c = cache::lock();
        assert!(c.cpuw.contains(&11));
        assert!(c.tfcpuw.contains(&11));
        assert_eq!(c.tf_n[Step::FlushNew as usize], 1);
        drop(c);
        // a mark of mode 0's own is taken away by a CPU write
        cpu_written(&t);
        let c = cache::lock();
        assert!(!c.tfcpuw.contains(&11));
    }

    #[test]
    fn a_flush_over_an_entry_with_no_image_does_nothing() {
        let _g = guard();
        fresh();
        let im = img();
        setup(|c| c.map_put(11, std::ptr::null_mut()));
        let t = tex(im);
        flushed(&t);
        let c = cache::lock();
        assert_eq!(c.tf_n[Step::FlushGpu as usize], 0);
        assert_eq!(c.tf_n[Step::FlushNew as usize], 0);
        assert_eq!(c.tf_n[Step::FlushRedo as usize], 0);
        assert!(c.redo.is_empty());
    }

    #[test]
    fn a_flush_over_a_gpu_image_is_declined() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).gpu_owned = 1 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        flushed(&t);
        let c = cache::lock();
        assert_eq!(c.tf_n[Step::FlushGpu as usize], 1);
        assert!(c.redo.is_empty());
        let logs = sys::logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].1.contains("not uploaded: its image is GPU content"), "{}", logs[0].1);
    }

    #[test]
    fn a_flush_over_a_gpu_written_image_lies_declined() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).mem = 0x1000 as *const u8 };
        let other = img();
        // SAFETY: other is the image under test.
        unsafe {
            (*other).mem = 0x1000 as *const u8;
            (*other).gpu_owned = 1;
        }
        setup(|c| {
            c.map_put(11, im);
            c.live_add(other);
        });
        let t = tex(im);
        flushed(&t);
        let c = cache::lock();
        assert_eq!(c.tf_n[Step::FlushGpu as usize], 1);
        let logs = sys::logs();
        assert!(logs[0].1.contains("a GPU-written image starts at its storage"), "{}", logs[0].1);
    }

    #[test]
    fn a_flush_over_a_live_image_re_uploads_it() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).track = 1 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        flushed(&t);
        let c = cache::lock();
        assert_eq!(c.tf_n[Step::FlushRedo as usize], 1);
        assert_eq!(c.redo.len(), 1);
        // SAFETY: im already followed mode 0's path: the rule does not take it.
        assert_eq!(unsafe { (*im).tf }, 0);
        let logs = sys::logs();
        assert!(logs[0].1.contains("uploaded again, then follows its storage"), "{}", logs[0].1);
    }

    #[test]
    fn a_flush_over_an_untracked_image_makes_it_a_follower() {
        let _g = guard();
        fresh();
        let im = img();
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        flushed(&t);
        // SAFETY: im did not follow: the rule takes it.
        assert_eq!(unsafe { (*im).tf }, 1);
        let c = cache::lock();
        assert_eq!(c.tf_n[Step::FlushRedo as usize], 1);
    }

    #[test]
    fn a_cpu_write_over_a_live_image_re_uploads_it() {
        let _g = guard();
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).tf = 1 };
        setup(|c| c.map_put(11, im));
        let t = tex(im);
        cpu_written(&t);
        // SAFETY: im is tracked through mode 0's path now.
        assert_eq!(unsafe { (*im).tf }, 0);
        let c = cache::lock();
        assert_eq!(c.redo.len(), 1);
    }

    #[test]
    fn tracked_count_counts_only_what_follows_its_storage() {
        let _g = guard();
        fresh();
        let a = img();
        let b = img();
        let d = img();
        // SAFETY: a, b and d are the images under test.
        unsafe {
            (*a).track = 1;
            (*b).track = 1;
            (*b).gpu_owned = 1;
            (*d).track = 1;
        }
        setup(|c| {
            c.live_add(a);
            c.live_add(b);
            c.live_add(d);
        });
        assert_eq!(tracked_count(), 2);
    }
}
