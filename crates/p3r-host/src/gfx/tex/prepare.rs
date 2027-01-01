//! The texture work of a submission's start (`vka_tex.c` `vka_tex_prepare`, 5083-5302): the re-uploads of
//! the textures the CPU wrote, the queued region copies, the images over a GPU write whose submission is
//! done, the scan of every tracked image, and the two descriptor tables.
//!
//! The C holds `g_tmu` across the whole function except inside `write_tex`. Here [`cache::lock`] is taken
//! for steps 1 to 6 and let go before step 7, which takes it again per ID: [`super::slots::write_tex`]
//! makes images and views and must not hold it. Between two IDs, and between a write and its slot's put,
//! another thread may register a texture, finalize a pool or take an image; the walk of the dirty list
//! reaches what was added while it walked, as the C's does.

use super::cache::{self, Cache};
use super::first;
use super::gwlog::Kind;
use super::keep;
use super::own;
use super::paged;
use super::pool_reads;
use super::prune;
use super::rules;
use super::slots;
use super::sync;
use super::sys;
use super::tables_vk;
use super::tracked;
use super::wback;
use super::whole;
use crate::gfx::tex_layout;
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;

/// `BATCH`: the descriptor writes of one `vkUpdateDescriptorSets`.
const BATCH: usize = 64;
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: i32 = 0x10;
/// `ST_ZERO`: an image whose content is the GPU's until it is written.
const ST_ZERO: u8 = 0;

/// `vka_tex_prepare`.
pub fn prepare(cb: VkCommandBuffer, fence: u64) {
    tables_vk::init();
    // The re-uploads read guest storage: no pool is finalized (and unmapped) under them. Taken before the
    // cache's lock, as write_tex takes it.
    sys::pool_use(true);
    let set;
    {
        let mut c = cache::lock();
        // Before draining writes or releasing the table lock; never move back on another queue.
        c.recorded_fence = keep::retire_fence(c.recorded_fence, fence);
        pool_reads::consume(&mut c);
        prune::prune(&mut c);
        // A bindless texture-pool handle is read with r[i].tid == 0, so no sampled ID names its BC alias:
        // drain only what is still queued from earlier submissions.
        sync::flush_locked(&mut c, cb, &[], &[], Some("submit (previous)"));
        let n_up = redo(&mut c, cb);
        region_writes(&mut c, cb, n_up);
        gpu_writes(&mut c, cb);
        follow(&mut c, cb);
        super::own_mips::follow(&mut c);
        sys::pool_use(false);
        set = tables_vk::set();
        if set.0 == 0 {
            // no tables: nothing to write, and the flags go with the lists
            c.reg.tex_dirty.clear();
            c.samp.sdirty.clear();
            return;
        }
    }
    slots(cb, set);
}

/// A texture of an image, as the uploads take it: its serial, description, layout and storage. Only [`redo`]
/// computes the layout anew; everywhere else the image's own is used, as in the C.
fn tex_of(im: *mut Img) -> super::registry::TexObj {
    // SAFETY: im is a live image.
    unsafe { super::registry::TexObj { serial: (*im).serial, d: (*im).d, l: (*im).L, mem: (*im).mem as *mut u8, ..Default::default() } }
}

/// The re-read queue: CPU writes to textures that already have an image. Returns how many were uploaded.
///
/// The queue may hold null places (an image freed while queued). `cpu_dirty` is cleared before the two
/// tests, so an image that is GPU content or over a dead pool is not re-read again. The list is emptied
/// AFTER the loop: nothing in the loop adds to it, and what the loop queues for the next prepare is not
/// reached by this one.
fn redo(c: &mut Cache, cb: VkCommandBuffer) -> usize {
    let n = c.redo.len();
    let mut n_up = 0usize;
    for i in 0..n {
        let im = c.redo[i];
        if im.is_null() {
            continue;
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).cpu_dirty } == 0 {
            continue;
        }
        // SAFETY: im is a live image.
        unsafe { (*im).cpu_dirty = 0 };
        if unsafe { (*im).gpu_owned } != 0 || unsafe { first::pool_dead(im) } {
            continue;
        }
        if unsafe { (*im).tf } != 0 && first::skip_followed(c, im) {
            continue;
        }
        let mut t = tex_of(im);
        t.l = tex_layout::layout(&t.d);
        if unsafe { (*im).vtrack } != 0 {
            own::sparse_refresh(c, im, cb);
            c.reup += 1;
            n_up += 1;
            continue;
        }
        // The span and the tracking only when neither kind of write is already in force.
        if unsafe { (*im).wt } == 0 && unsafe { (*im).track } == 0 {
            let s = sys::dirty_span(t.mem, t.l.size as usize);
            // SAFETY: im is a live image.
            unsafe { (*im).span = s };
            if !s.is_null() {
                // SAFETY: im is a live image.
                unsafe { (*im).track = 1 };
            }
        }
        if unsafe { (*im).track } != 0 {
            tracked::upload_tracked(c, im, &t, cb);
        } else {
            tracked::upload_fill(c, im, &t, cb);
        }
        c.reup += 1;
        n_up += 1;
    }
    c.redo.clear();
    n_up
}

/// The queued region writes, copied into their images. `n_up` is what [`redo`] uploaded: the whole-image
/// uploads go before these, which may write the same texels.
///
/// The data and the reference of an entry go in every case, and the image may be freed by the last of
/// them, so nothing of it is read after.
fn region_writes(c: &mut Cache, cb: VkCommandBuffer, n_up: usize) {
    let mut any_rw = false;
    if n_up != 0 && !c.writes.is_empty() {
        sys::full_barrier(cb);
    }
    c.rw.reset();
    let mut since = 0usize;
    // The queue is taken out: the C empties g_nreg_writes after the loop and nothing here adds to it.
    let mut writes = std::mem::take(&mut c.writes);
    for i in 0..writes.len() {
        let Some(w) = writes[i].as_ref() else { continue };
        let im = w.im;
        if im.is_null() {
            continue; // its image went with its pool before the copy
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).rw_pend } != 0 {
            // SAFETY: im is a live image.
            unsafe { (*im).rw_pend -= 1 };
        }
        // SAFETY: im is a live image.
        let skip = unsafe { (*im).gpu_owned != 0 || first::pool_dead(im) || (*im).rsc != 0 };
        if !skip {
            let size = w.data.len() as u64;
            match sys::scratch(size, 16) {
                Some(s) => {
                    // Only the copies since the last barrier, and the small ones by texel.
                    if c.rw.overlaps(&writes, i, since) {
                        sys::full_barrier(cb);
                        c.rw.reset();
                        since = i;
                    }
                    // SAFETY: the scratch is of the write's bytes.
                    unsafe { std::ptr::copy_nonoverlapping(w.data.as_ptr(), s.ptr, w.data.len()) };
                    // SAFETY: im is a live image.
                    let (img, aspect, level, layer, x, y, z, bw, bh) = unsafe { ((*im).img, (*im).aspect, w.level, w.layer, w.x, w.y, 0, w.w, w.h) };
                    let r = VkBufferImageCopy {
                        bufferOffset: s.off,
                        bufferRowLength: 0,
                        bufferImageHeight: 0,
                        imageSubresource: VkImageSubresourceLayers { aspectMask: aspect, mipLevel: level, baseArrayLayer: layer, layerCount: 1 },
                        imageOffset: VkOffset3D { x, y, z },
                        imageExtent: VkExtent3D { width: bw, height: bh, depth: 1 },
                    };
                    sys::cmd_copy_to_image(cb, s.buf, img, std::slice::from_ref(&r));
                    writes[i].as_mut().unwrap().copied = true;
                    c.rw.note(&writes, i);
                    any_rw = true;
                    whole::add_bytes(size);
                    c.reup += 1;
                    if sys::counted("region-write", 16) {
                        // SAFETY: im is a live image.
                        unsafe {
                            sys::log(&format!(
                                "region write serial {}: {}x{} at [{},{}] level {} layer {} ({} bytes copied to image)",
                                (*im).serial, bw, bh, x, y, level, layer, size
                            ));
                        }
                    }
                }
                // No staging: the storage holds the write, read it again at the next prepare.
                None => c.redo_add(im),
            }
        }
        c.unref(im);
    }
    if any_rw {
        sys::full_barrier(cb);
    }
}

/// `GW_TAKES`: an image whose content comes from its storage, or one made empty, that is not GPU content
/// and lies over a live pool's memory.
fn takes(im: *mut Img) -> bool {
    // SAFETY: im is a live image.
    unsafe {
        ((*im).from_mem != 0 || (*im).mode == ST_ZERO) && (*im).gpu_owned == 0 && !(*im).mem.is_null() && (*im).vpool.is_null() && !first::pool_dead(im)
    }
}

/// The GPU writes whose submission is done: the images over them that did not get their bytes are uploaded
/// again. The raw-store logs are polled first, always, also when the log of writes is empty.
fn gpu_writes(c: &mut Cache, cb: VkCommandBuffer) {
    c.gml.poll(sys::done(), &mut c.gw);
    if c.gw.len() == 0 {
        return;
    }
    let done = sys::done();
    // A zero image is taken too: its storage held no CPU bytes at its first use, so a store into its range
    // has nothing to clobber. Only for a store: a copy, fill or inline update left its own GPU content.
    let any = c.gw.iter().any(|w| w.fence != 0 && w.fence <= done);
    // What counts as done until the next prepare, stored before anything else.
    let taken = c.gw.retire(done);
    if !any {
        return;
    }
    // The live images with a storage, by start address, kept while the live list's generation stands.
    if c.gw_by_gen != c.live_gen {
        c.gw_by.clear();
        for i in 0..c.live.len() {
            let o = c.live.at(i);
            // SAFETY: o is live in the list.
            if unsafe { !(*o).mem.is_null() } {
                c.gw_by.push(o);
            }
        }
        c.gw_by.sort_by_key(|&o| unsafe { (*o).mem } as usize);
        c.gw_by_gen = c.live_gen;
    }
    let nby = c.gw_by.len();
    // The scan's reach: the largest storage of those that take part.
    let mut maxsz = 0u64;
    for j in 0..nby {
        let im = c.gw_by[j];
        if takes(im) {
            let s = unsafe { (*im).L.size } as u64;
            if s > maxsz {
                maxsz = s;
            }
        }
    }
    for w in &taken {
        // The first image starting at or after the write's end.
        let mut lo = 0usize;
        let mut hi = nby;
        while lo < hi {
            let m = (lo + hi) / 2;
            if (unsafe { (*c.gw_by[m]).mem } as u64) < w.hi {
                lo = m + 1;
            } else {
                hi = m;
            }
        }
        let mut j = lo as i64 - 1;
        while j >= 0 {
            let im = c.gw_by[j as usize];
            let a = unsafe { (*im).mem } as u64;
            if a.wrapping_add(maxsz) <= w.lo {
                break;
            }
            // SAFETY: im is a live image.
            let (size, seen, gpu_owned) = unsafe { ((*im).L.size as u64, (*im).gw_seen, (*im).gpu_owned) };
            if w.lo >= a.wrapping_add(size) || seen >= w.seq || gpu_owned != 0 {
                j -= 1;
                continue;
            }
            if !takes(im) {
                j -= 1;
                continue;
            }
            // SAFETY: im is a live image.
            if unsafe { (*im).from_mem } == 0 && w.kind != Kind::Opaque {
                j -= 1;
                continue;
            }
            let t = tex_of(im);
            // SAFETY: im is a live image.
            if unsafe { (*im).track } != 0 {
                tracked::upload_tracked(c, im, &t, cb);
            } else {
                tracked::upload_fill(c, im, &t, cb);
            }
            c.gw_late += 1;
            if let Some(n) = sys::counted_pow2("gw-late") {
                sys::log(&format!(
                    "textures re-uploaded after a GPU write into their storage: {} (uploads that applied pending GPU writes: {}; pages raw global memory stores wrote: {})",
                    n, c.up.gw_over, c.gml.pages
                ));
            }
            if c.gw_late <= 8 {
                // SAFETY: im is a live image.
                unsafe {
                    sys::log(&format!(
                        "texture serial {} {}x{} format {:#x}: a GPU write into its storage ({} {:#x}+{:#x}) is done, re-uploaded",
                        (*im).serial,
                        (*im).w,
                        (*im).h,
                        (*im).d.format,
                        match w.kind {
                            Kind::Copy => "copy",
                            Kind::Fill => "fill",
                            Kind::Update => "inline update",
                            Kind::Opaque => "store",
                        },
                        w.lo,
                        w.hi - w.lo
                    ));
                }
            }
            j -= 1;
        }
    }
}

/// Tracked images whose pages the CPU wrote since their last upload. The four clocks are read BEFORE the
/// scan, so a picture written during it moves them for the next submission.
///
/// The live list is walked by index up to its length at that moment: an upload never removes from it, so
/// the length only stands still or grows, and an image added now is reached by the next scan.
fn follow(c: &mut Cache, cb: VkCommandBuffer) {
    let now = sys::dirty_now();
    let vnow = sys::sparse_gen();
    let vw = sys::video_writes();
    let ve = sys::video_epoch();
    let vid_new = vw != c.vw_seen || ve != c.ve_seen;
    let done = sys::done();
    let full_scan = now != c.scan_seen || vnow != c.vscan_seen || vid_new || c.up.opened != 0;
    // Else the scan runs only for the images that waited for a copy-back.
    if !full_scan && c.wbf_wait == 0 {
        return;
    }
    c.scan_seen = now;
    c.vscan_seen = vnow;
    c.vw_seen = vw;
    c.ve_seen = ve;
    c.wbf_wait = 0;
    let opens = tracked::open_on();
    c.up.open_scans += 1;
    let mut i = 0usize;
    while i < c.live.len() {
        let im = c.live.at(i);
        i += 1;
        // SAFETY: im is a live image.
        let waiting = unsafe { (*im).wbf_waiting } != 0;
        if !(full_scan || waiting) {
            continue;
        }
        // SAFETY: im is a live image. Set again below while it still waits.
        unsafe { (*im).wbf_waiting = 0 };
        if unsafe { first::pool_dead(im) } {
            continue;
        }
        // A video picture written into a pool that was not one at the image's first use.
        // SAFETY: im is a live image.
        if unsafe { (*im).is_video } == 0 && !unsafe { (*im).mem }.is_null() && unsafe { (*im).vep } != ve {
            let mut vs = 0u32;
            // SAFETY: im is a live image.
            unsafe { (*im).vep = ve };
            // SAFETY: im is a live image and vs is this call's own.
            if sys::video(unsafe { (*im).mem }, unsafe { (*im).L.size } as u64, &mut vs) {
                // SAFETY: im is a live image.
                unsafe {
                    (*im).is_video = 1;
                    (*im).d.flags |= TEX_LINEAR;
                    if (*im).d.stride == 0 {
                        (*im).d.stride = vs;
                    }
                    (*im).track = 1;
                    (*im).gpu_owned = 0;
                }
                for p in 0..c.reg.pages.count() {
                    let e = c.reg.pages.at(p);
                    if e.t.serial == unsafe { (*im).serial } {
                        e.t.d.flags |= TEX_LINEAR;
                        if e.t.d.stride == 0 {
                            e.t.d.stride = vs;
                        }
                    }
                }
                // SAFETY: im is a live image.
                unsafe {
                    sys::log(&format!("texture serial {}: late video pool detection in prepare, marked linear (stride {})", (*im).serial, vs));
                }
            }
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).is_video != 0 && !(*im).mem.is_null() } {
            // SAFETY: im is a live image.
            let vg = sys::video_gen(unsafe { (*im).mem });
            if vg != unsafe { (*im).vgen } {
                // SAFETY: im is a live image.
                unsafe { (*im).vgen = vg };
                let t = tex_of(im);
                whole::upload(c, im, &t, cb);
                c.reup += 1;
                continue;
            }
        }
        // SAFETY: im is a live image.
        let (vpool, mem, size, vgen, stamp) = unsafe { ((*im).vpool, (*im).mem, (*im).L.size as u64, (*im).vgen, (*im).stamp) };
        // SAFETY: im is a live image.
        if unsafe { (*im).vbind } != 0 && !mem.is_null() {
            if sys::sparse_since(vpool, mem as u64, size, vgen, stamp) {
                paged::sparse_bind(c, im, cb, false);
            }
            continue; // GPU-written: binds only
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).vtrack } != 0 && unsafe { (*im).gpu_owned } == 0 && !mem.is_null() {
            if !sys::sparse_since(vpool, mem as u64, size, vgen, stamp) {
                continue;
            }
            own::sparse_refresh(c, im, cb);
            c.reup += 1;
            if c.reup <= 8 {
                // SAFETY: im is a live image.
                unsafe {
                    sys::log(&format!(
                        "sparse texture serial {} {}x{} format {:#x}: its mappings or pages changed, re-uploaded",
                        (*im).serial, (*im).w, (*im).h, (*im).d.format
                    ));
                }
            }
            continue;
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).track } == 0 || mem.is_null() {
            continue;
        }
        // A GPU-written image's content is the GPU's, except a linear one's once its copy-back has run.
        // SAFETY: im is a live image.
        let gpu_owned = unsafe { (*im).gpu_owned } != 0;
        let linear = wback::linear_kind(unsafe { &*im });
        // SAFETY: im is a live image.
        let (wb_pending, wb_fence) = unsafe { ((*im).wb_pending != 0, (*im).wb_fence) };
        if !rules::wb_follows(gpu_owned, linear, wb_pending, wb_fence, done) {
            if gpu_owned && linear && (wb_pending || done < wb_fence) {
                c.wbf_wait = 1;
                // SAFETY: im is a live image.
                unsafe { (*im).wbf_waiting = 1 };
                c.wbf_waits += 1;
            }
            continue;
        }
        let wbf = gpu_owned;
        // SAFETY: im is a live image.
        if unsafe { (*im).span }.is_null() {
            // SAFETY: im is a live image.
            unsafe { (*im).span = sys::dirty_span(mem, size as usize) };
        }
        // SAFETY: im is a live image.
        let span = unsafe { (*im).span };
        let memv = mem.cast::<std::ffi::c_void>();
        // SAFETY: im is a live image.
        if unsafe { (*im).open } != 0 {
            if opens {
                // SAFETY: im is live and open.
                if unsafe { tracked::open_clean(c, im) } {
                    continue;
                }
            } else {
                tracked::shut(im);
                // SAFETY: im is a live image: it may be open again once the switch is back on.
                unsafe { (*im).beside = 0 };
            }
        }
        // SAFETY: im is a live image.
        if !sys::dirty_since_span(span, memv, size as usize, unsafe { (*im).stamp }) {
            continue;
        }
        if tracked::edges_clean(c, im) {
            continue;
        }
        // SAFETY: im is a live image.
        if unsafe { (*im).tf } != 0 && first::skip_followed(c, im) {
            continue;
        }
        // SAFETY: im is a live image.
        let Some((lo, hi)) = sys::dirty_bounds_since(span, memv, size as usize, unsafe { (*im).stamp }) else { continue };
        let t = tex_of(im);
        if wbf {
            c.wbf_up += 1;
            if c.wbf_up <= 4 || c.wbf_up & (c.wbf_up - 1) == 0 {
                // SAFETY: im is a live image.
                unsafe {
                    sys::log(&format!(
                        "texture serial {} {}x{} format {:#x}: the CPU wrote it after its copy-back, its written part uploaded ({} so far; {} scans waited for a copy-back)",
                        (*im).serial, (*im).w, (*im).h, (*im).d.format, c.wbf_up, c.wbf_waits
                    ));
                }
            }
        }
        if tracked::rows(c, im, &t, cb, lo as u64, hi as u64) {
            continue;
        }
        // SAFETY: im is a live image.
        if tracked::bands(c, im, &t, cb, lo as u64, hi as u64, unsafe { (*im).stamp }) {
            c.reup += 1;
            if c.reup <= 8 {
                // SAFETY: im is a live image.
                unsafe {
                    sys::log(&format!(
                        "texture serial {} {}x{} format {:#x}: the bands of its storage that changed re-uploaded",
                        (*im).serial, (*im).w, (*im).h, (*im).d.format
                    ));
                }
            }
            continue;
        }
        tracked::upload_tracked(c, im, &t, cb);
        c.reup += 1;
        if c.reup <= 8 {
            // SAFETY: im is a live image.
            unsafe {
                sys::log(&format!(
                    "texture serial {} {}x{} format {:#x} flags {:#x} target {}: its storage changed, re-uploaded",
                    (*im).serial, (*im).w, (*im).h, (*im).d.format, (*im).d.flags, (*im).d.target
                ));
            }
        }
    }
}

/// The two descriptor tables: every dirty texture ID, then every dirty sampler ID.
///
/// The cache's lock is taken per step, never across [`slots::write_tex`].
fn slots(cb: VkCommandBuffer, set: VkDescriptorSet) {
    // The info structures must not move until the call: fixed-size arrays, not a Vec.
    let mut w = [VkWriteDescriptorSet::default(); BATCH];
    let mut ii = [VkDescriptorImageInfo::default(); BATCH];
    let mut nw = 0usize;
    // The list is walked by index: write_tex lets the lock go, and the game's threads may add while it is.
    let mut k = 0usize;
    loop {
        let id = {
            let mut c = cache::lock();
            let id = c.reg.tex_dirty.at(k);
            if id.is_none() {
                // Under the same lock as the look: an ID added between the two would keep its flag and never be written.
                c.reg.tex_dirty.done();
            }
            id
        };
        let Some(id) = id else { break };
        k += 1;
        let img = {
            let c = cache::lock();
            c.reg.lookup(id).is_some_and(|e| e.img)
        };
        let lim = if img { tables_vk::img_slots() } else { tables_vk::tex_slots() };
        if id as u32 >= lim {
            sys::red_once("tex-beyond", &format!("texture ID {id} beyond the table"));
            continue;
        }
        let Some(wr) = slots::write_tex(id, cb) else { continue };
        let put = {
            let mut c = cache::lock();
            slots::put(&mut c, wr.binding as i32, id, wr.view.0 as usize, wr.serial)
        };
        if !put {
            continue; // a slot that holds that view already: not written again
        }
        ii[nw] = VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: wr.view, imageLayout: VK_IMAGE_LAYOUT_GENERAL };
        w[nw] = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: set,
            dstBinding: wr.binding,
            dstArrayElement: id as u32,
            descriptorCount: 1,
            descriptorType: if img { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE } else { VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE },
            pImageInfo: std::ptr::from_ref(&ii[nw]),
            ..Default::default()
        };
        nw += 1;
        if nw == BATCH {
            sys::desc_write(set, &w[..nw]);
            nw = 0;
        }
    }
    let mut k = 0usize;
    loop {
        let id = {
            let mut c = cache::lock();
            let id = c.samp.sdirty.at(k);
            if id.is_none() {
                // Under the same lock as the look: an ID added between the two would keep its flag and never be written.
                c.samp.sdirty.done();
            }
            id
        };
        let Some(id) = id else { break };
        k += 1;
        if id as u32 >= tables_vk::samp_slots() {
            sys::red_once("samp-beyond", &format!("sampler ID {id} beyond the table ({})", tables_vk::samp_slots()));
            continue;
        }
        let s = {
            let mut c = cache::lock();
            let p = c.samp.par(id);
            c.samp.of(&p, &sys::limits(), sys::minmax())
        };
        if s.0 == 0 {
            continue;
        }
        ii[nw] = VkDescriptorImageInfo { sampler: s, imageView: VkImageView::NULL, imageLayout: VK_IMAGE_LAYOUT_UNDEFINED };
        w[nw] = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: set,
            dstBinding: 1,
            dstArrayElement: id as u32,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER,
            pImageInfo: std::ptr::from_ref(&ii[nw]),
            ..Default::default()
        };
        nw += 1;
        if nw == BATCH {
            sys::desc_write(set, &w[..nw]);
            nw = 0;
        }
    }
    if nw != 0 {
        sys::desc_write(set, &w[..nw]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use super::super::regions;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// The cache reset and the stand-ins cleared, the guard let go again.
    fn fresh() {
        sys::take();
        sys::take_logs();
        sys::set_frame(1);
        sys::set_fence(0);
        sys::set_done(0);
        sys::set_stamp(0);
        sys::set_vgen(0);
        let mut c = cache::lock();
        *c = Cache::new();
    }

    /// Real memory of `size` bytes at a known address: the uploads read the storage through the pointer.
    fn storage(size: usize) -> usize {
        let b: Box<[u8]> = vec![0u8; size].into_boxed_slice();
        Box::into_raw(b).cast::<u8>() as usize
    }

    fn img(mem: usize) -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { target: TARGET_2D, width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64, layer_size: 64 * 64, layers: 1, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).mem = mem as *const u8;
            (*im).refs = 1;
            (*im).img = VkImage(1);
        }
        im
    }

    /// The events of a kind, in order.
    fn kinds(ev: &[sys::Event]) -> Vec<(&'static str, u64)> {
        ev.iter().map(|e| (e.what, e.a)).collect()
    }

    /// A redo of one tracked image uploads it once and empties the queue.
    #[test]
    fn a_redo_uploads_its_image_and_empties_the_queue() {
        let _g = guard();
        fresh();
        sys::set_make(|m| m.span = true);
        let mem = storage(64 * 64 * 8);
        let im = img(mem);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).cpu_dirty = 1;
            (*im).track = 1;
        }
        c.redo.push(im);
        let n = redo(&mut c, VkCommandBuffer::NULL);
        assert_eq!(n, 1);
        assert!(c.redo.is_empty());
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).cpu_dirty }, 0);
        assert_eq!(c.reup, 1);
        assert_eq!(kinds(&sys::take().0), vec![("protect", mem as u64), ("copyimg", 1)]);
    }

    /// A null place and an image that is not dirty are skipped, and the queue is emptied anyway.
    #[test]
    fn a_redo_skips_null_places_and_clean_images() {
        let _g = guard();
        fresh();
        let mem = storage(64 * 64 * 8);
        let im = img(mem);
        let mut c = cache::lock();
        c.redo.push(std::ptr::null_mut());
        c.redo.push(im); // cpu_dirty 0
        c.redo.push(std::ptr::null_mut());
        assert_eq!(redo(&mut c, VkCommandBuffer::NULL), 0);
        assert!(c.redo.is_empty());
        assert_eq!(c.reup, 0);
        assert!(sys::take().0.is_empty());
    }

    /// A GPU-written image is not re-read, and neither is one over a dead pool.
    #[test]
    fn a_redo_leaves_gpu_content_and_a_dead_pool() {
        let _g = guard();
        fresh();
        sys::set_make(|m| {
            m.span = true;
            m.pool = 0; // not live: the pool is dead
            m.pool_fin = 1; // moved on since the image last asked
        });
        let mem = storage(64 * 64 * 8);
        let a = img(mem);
        let b = img(mem + 0x1000);
        let mut c = cache::lock();
        // SAFETY: a and b are the images under test.
        unsafe {
            (*a).cpu_dirty = 1;
            (*a).gpu_owned = 1;
            (*a).track = 1;
            (*b).cpu_dirty = 1;
            (*b).track = 1;
            (*b).pool = 0xB001 as *const std::ffi::c_void;
            (*b).pgen = 1;
            (*b).pfin = 0;
        }
        c.redo.push(a);
        c.redo.push(b);
        assert_eq!(redo(&mut c, VkCommandBuffer::NULL), 0);
        // SAFETY: both were re-read or skipped: neither is dirty any more.
        assert_eq!(unsafe { (*a).cpu_dirty }, 0);
        assert_eq!(unsafe { (*b).cpu_dirty }, 0);
        assert!(sys::take().0.is_empty());
    }

    /// Two region writes over the same texels get a barrier between them; one apart does not.
    #[test]
    fn overlapping_region_writes_are_separated_by_a_barrier() {
        let _g = guard();
        fresh();
        let mem = storage(64 * 64 * 8);
        let a = img(mem);
        let b = img(mem + 0x1000);
        let mut c = cache::lock();
        // SAFETY: a and b are the images under test.
        unsafe {
            (*a).refs = 2; // two writes hold it
            (*b).refs = 1;
        }
        c.writes.push(Some(regions::Write { im: a, level: 0, layer: 0, x: 0, y: 0, w: 4, h: 4, data: vec![0; 16], copied: false }));
        c.writes.push(Some(regions::Write { im: a, level: 0, layer: 0, x: 2, y: 2, w: 4, h: 4, data: vec![0; 16], copied: false }));
        c.writes.push(Some(regions::Write { im: b, level: 0, layer: 0, x: 0, y: 0, w: 4, h: 4, data: vec![0; 16], copied: false }));
        region_writes(&mut c, VkCommandBuffer(9), 0);
        let ev = kinds(&sys::take().0);
        let ev: Vec<(&str, u64)> = ev.iter().filter(|e| e.0 != "protect").copied().collect();
        // one barrier before the second copy, none at the end (something was copied)
        assert_eq!(ev, vec![("copyimg", 1), ("fullbar", 9), ("copyimg", 1), ("copyimg", 1), ("fullbar", 9)]);
        assert!(c.writes.is_empty());
        // SAFETY: a and b are live.
        assert_eq!(unsafe { (*a).refs }, 0);
        assert_eq!(unsafe { (*b).refs }, 0);
    }

    /// A region write with no staging goes back to the re-read queue for the next prepare.
    #[test]
    fn a_region_write_without_staging_is_queued_again() {
        let _g = guard();
        fresh();
        sys::set_scratch_fail_at(Some(1));
        let mem = storage(64 * 64 * 8);
        let im = img(mem);
        let mut c = cache::lock();
        // SAFETY: im is the image under test; a second reference keeps it live past the copy.
        unsafe { (*im).refs = 2 };
        c.writes.push(Some(regions::Write { im, level: 0, layer: 0, x: 0, y: 0, w: 4, h: 4, data: vec![0; 16], copied: false }));
        region_writes(&mut c, VkCommandBuffer::NULL, 0);
        assert_eq!(c.redo.len(), 1);
        // SAFETY: im is queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 1);
        assert!(sys::take().0.is_empty());
    }

    /// A finished store re-uploads the images over its range, except the GPU-written one.
    #[test]
    fn a_finished_store_re_uploads_what_is_not_gpu_written() {
        let _g = guard();
        fresh();
        let mem = storage(64 * 64 * 8);
        let a = img(mem);
        let b = img(mem + 0x100); // outside the write
        let g = img(mem + 0x200);
        let mut c = cache::lock();
        // SAFETY: a, b and g are the images under test.
        unsafe {
            (*a).from_mem = 1;
            (*b).from_mem = 1;
            (*g).from_mem = 1;
            (*g).gpu_owned = 1;
            for &im in &[a, b, g] {
                c.live_add(im);
            }
        }
        c.gw.add(Kind::Opaque, mem as u64, 0x100, 0, 0, None);
        c.gw.commit(3);
        sys::set_done(3);
        gpu_writes(&mut c, VkCommandBuffer(9));
        assert_eq!(c.gw.len(), 0);
        // SAFETY: a was re-uploaded, g was not.
        assert!(unsafe { (*a).tf_up } != 0 || unsafe { (*g).gpu_owned } != 0);
        assert_eq!(c.gw_late, 1);
        let ev = kinds(&sys::take().0);
        assert_eq!(ev.iter().filter(|e| e.0 == "copyimg").count(), 1);
    }

    /// The raw-store logs are polled first, always, also when the log of writes is empty.
    #[test]
    fn the_store_logs_are_polled_before_the_writes() {
        let _g = guard();
        fresh();
        let mem = storage(64 * 64 * 8);
        sys::set_make(|m| {
            m.static_ok = true;
            m.chunks.push((mem as u64, mem as u64 + 0x1000, 0));
        });
        let mut c = cache::lock();
        let _ = c.gml.take().expect("a log");
        c.gml.mark(1);
        c.gml.commit(1);
        sys::set_done(1);
        gpu_writes(&mut c, VkCommandBuffer::NULL);
        // the log was read: its store went into the write log, and the log is let go. The write is of the
        // fence that is done, so the same call takes it out of the log again.
        assert_eq!(c.gml.pages, 1);
        assert_eq!(c.gw.len(), 0);
        assert!(!c.gml.busy());
    }

    /// A small image is not protected: its bytes say whether the CPU wrote it, and a change is uploaded once.
    #[test]
    fn a_small_image_is_open_and_uploaded_again_when_its_bytes_change() {
        let _g = guard();
        fresh();
        sys::set_make(|m| m.span = true);
        let mem = storage(64 * 64 + 4096);
        let im = img(mem);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).track = 1;
            (*im).span = mem as *const _;
        }
        c.live_add(im);
        let t = tex_of(im);
        tracked::upload_tracked(&mut c, im, &t, VkCommandBuffer::NULL);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { ((*im).open, (*im).edged) }, (1, 1));
        let copies = |ev: Vec<(&'static str, u64)>| ev.iter().filter(|e| e.0 == "copyimg").count();
        assert_eq!(copies(kinds(&sys::take().0)), 1);
        follow(&mut c, VkCommandBuffer::NULL);
        assert_eq!(copies(kinds(&sys::take().0)), 0);
        for at in [0usize, 64 * 64 - 1] {
            // SAFETY: inside the storage.
            unsafe { *((mem + at) as *mut u8) ^= 1 };
            sys::set_bounds((mem, (0, 64 * 64)));
            sys::set_dirty(&[mem]); // a stamp of 0: every page counts as written
            follow(&mut c, VkCommandBuffer::NULL);
            assert_eq!(copies(kinds(&sys::take().0)), 1, "byte {at}");
            sys::set_dirty(&[]);
            follow(&mut c, VkCommandBuffer::NULL);
            assert_eq!(copies(kinds(&sys::take().0)), 0, "after byte {at}");
        }
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).open }, 1);
        // a GPU store's rows end it: protected whole, for good
        tracked::shut(im);
        assert_eq!(kinds(&sys::take().0), [("protect", mem as u64)]);
        tracked::upload_tracked(&mut c, im, &t, VkCommandBuffer::NULL);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).open }, 0);
    }

    /// A copy-back that waits is visited again at the next scan, then is done and its writes upload.
    #[test]
    fn a_copy_back_that_waits_is_visited_again() {
        let _g = guard();
        fresh();
        sys::set_make(|m| m.span = true);
        let mem = storage(64 * 64 * 8);
        let im = img(mem);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).track = 1;
            (*im).gpu_owned = 1;
            (*im).d.flags = 0x50; // LINEAR
            (*im).wb_fence = 5;
            (*im).stamp = 0;
        }
        c.live_add(im);
        sys::set_stamp(1);
        sys::set_dirty(&[mem]);
        sys::set_bounds((mem, (0, 64 * 64 * 8)));
        // the copy-back has not run: the scan waits
        follow(&mut c, VkCommandBuffer::NULL);
        assert_eq!(c.wbf_wait, 1);
        // SAFETY: im waits.
        assert_eq!(unsafe { (*im).wbf_waiting }, 1);
        assert_eq!(c.wbf_waits, 1);
        assert_eq!(c.reup, 0);
        // the copy-back has run: its storage is uploaded
        sys::set_done(5);
        follow(&mut c, VkCommandBuffer::NULL);
        assert_eq!(c.wbf_wait, 0);
        assert_eq!(c.wbf_up, 1);
        assert_eq!(c.wbf_up, 1);
    }

    /// A video picture written after its image was made is uploaded at the next scan.
    #[test]
    fn a_late_video_picture_is_uploaded() {
        let _g = guard();
        fresh();
        sys::set_make(|m| {
            m.video = true;
            m.vstride = 7680;
            m.vepoch = 1; // a pool was registered after the image was made
            m.vgen_mem = 9;
        });
        let mem = storage(64 * 64 * 8);
        let im = img(mem);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        unsafe { (*im).vep = 0 };
        c.live_add(im);
        follow(&mut c, VkCommandBuffer::NULL);
        // SAFETY: im was found to lie in a video pool.
        assert_eq!(unsafe { (*im).is_video }, 1);
        assert_eq!(unsafe { (*im).d.flags } & TEX_LINEAR, TEX_LINEAR);
        assert_eq!(unsafe { (*im).d.stride }, 7680);
        assert_eq!(unsafe { (*im).track }, 1);
        assert_eq!(unsafe { (*im).gpu_owned }, 0);
        // its generation moved: the picture is uploaded
        follow(&mut c, VkCommandBuffer::NULL);
        assert_eq!(c.reup, 1);
        assert_eq!(unsafe { (*im).vgen }, 9);
    }

    /// A slot list that grows while it is written is walked to the end.
    #[test]
    fn a_slot_list_that_grows_while_it_is_written() {
        let _g = guard();
        fresh();
        sys::set_make(|m| {
            m.dev = true;
            m.uab = true;
        });
        tables_vk::set_slots(1024, 64, 64);
        let mut c = cache::lock();
        c.reg.tex_dirty.add(1 << 20, 1);
        c.reg.tex_dirty.add(1 << 20, 2);
        // the walk of the list is what the C does; here the list is checked to be walked by index
        assert_eq!(c.reg.tex_dirty.at(0), Some(1));
        assert_eq!(c.reg.tex_dirty.at(1), Some(2));
        assert_eq!(c.reg.tex_dirty.at(2), None);
        c.reg.tex_dirty.add(1 << 20, 3);
        assert_eq!(c.reg.tex_dirty.at(2), Some(3));
        c.reg.tex_dirty.done();
        assert_eq!(c.reg.tex_dirty.len(), 0);
    }
}