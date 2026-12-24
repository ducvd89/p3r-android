//! Sparse residency images: a large texture of a sparse virtual pool gets memory only behind the 64 KB
//! tiles the game maps. The image is made with `VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT`; per tile of its
//! tiled levels a 64 KiB slot of a 64 MiB tile block is bound while the page table has any page of the
//! tile mapped, and unbound when it has none (an unbound tile reads 0, as an unmapped page reads on the
//! Switch). Levels Vulkan tiles but NVN packs into its mip tail are bound whole, and the mip tail too.
//!
//! Binds are queued here and go to the queue with `vkQueueBindSparse` right before the next submission
//! of the replay or of an upload batch ([`vks_queue_locked`], under `V.qmu`). A bind batch waits for
//! every submission handed to the queue before it, and every later submission waits for it, so the tiles
//! are bound before the copies that fill them and the draws that read them. A batch that fails keeps its
//! binds for the next one. A slot unbound is reused only by a later batch; a tile block is freed once
//! empty and the batch that emptied it has run. No aliasing: a slot is one tile of one image.

use super::{batch, layout, slots};
use crate::cstr;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v};
use crate::vred;
use crate::vred_once;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int};
use std::ptr::{addr_of, null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};

// C files that are not ported yet.
unsafe extern "C" {
    fn vka_hung() -> c_int; // vka_dev.c: a GPU hang was declared, nothing more is submitted
    fn vka_hang_ns() -> u64; // vka_dev.c: how long a fence may make no progress before it is a hang
    fn vka_mem_grew(bytes: u64); // vka_dev.c: the memory line, once DM_VK_MEMLOG MiB was taken more
    fn vka_device_lost(what: *const c_char); // vka_dev.c: a call returned VK_ERROR_DEVICE_LOST
}

const MIB: f64 = 1048576.0;
/// The sparse address space margin a texture's virtual size is kept inside.
const VA_MARGIN: u64 = 64 << 20;

/// What an image keeps that changes: its tiles' slots, its mip tail's, how many are bound, and the
/// last sparse value whose batch binds into it. All of it under [`ST`], keyed by the image's address.
struct Img {
    slot: Vec<u32>,
    tail: Vec<u32>,
    bound: u32,
    last: u64,
}

/// An image, as C holds it: what `vks_new` worked out and nothing changes after. Opaque to C.
pub struct VksImg {
    img: VkImage,
    mtype: u32,
    l: layout::Layout,
}

struct State {
    tb: slots::Slots,
    stl: VkSemaphore,
    /// The last bind batch's value handed to the queue.
    sval: u64,
    /// The last value anything signals: the empty submissions before each batch take values too.
    sig: u64,
    va: u64,
    nimg: u64,
    nbatch: u64,
    nbinds: u64,
    pend: batch::Pending,
    /// Slots that pending binds unbind: given back once their batch is queued.
    rel: Vec<u32>,
    imgs: BTreeMap<usize, Img>,
}

static ST: Mutex<State> = Mutex::new(State {
    tb: slots::Slots::new(),
    stl: VkSemaphore::NULL,
    sval: 0,
    sig: 0,
    va: 0,
    nimg: 0,
    nbatch: 0,
    nbinds: 0,
    pend: batch::Pending { tiles: Vec::new(), opaques: Vec::new(), buffers: Vec::new(), seq: 0 },
    rel: Vec::new(),
    imgs: BTreeMap::new(),
});

/// The bytes of tile blocks taken, for the line that reads it without the lock. Updated under it.
static BYTES: AtomicU64 = AtomicU64::new(0);
/// `vks_on`'s one read of the device's answer.
static ON: AtomicI32 = AtomicI32::new(-1);
/// The "at most 8 times" lines.
static NALLOC: AtomicI32 = AtomicI32::new(0);
static NBATCH: AtomicI32 = AtomicI32::new(0);

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The device.
fn dev() -> VkDevice {
    // SAFETY: the device is up before any thread that uses the sparse images runs.
    unsafe { v().dev }
}

/// After the block table changed under the lock.
fn sync_bytes(st: &State) {
    BYTES.store(st.tb.bytes(), Relaxed);
}

/// The sparse timeline's value now: every batch up to it has run. `u64::MAX` once the device hangs:
/// nothing runs any more, so nothing is waited for.
fn stl_now(stl: VkSemaphore) -> u64 {
    // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
    if unsafe { vka_hung() } != 0 {
        return u64::MAX;
    }
    if stl.is_null() {
        return 0;
    }
    let mut v = 0u64;
    // SAFETY: the local outlives the call and the driver writes one u64 through it.
    unsafe { vka::vkGetSemaphoreCounterValue(dev(), stl, &mut v) };
    v
}

/// The timeline, made on the first call that needs it. `what` is the caller's reason it could not be.
fn timeline(st: &mut State, what: &str) -> bool {
    if st.stl.is_null() {
        // SAFETY: the two structs outlive the call and the driver reads through pNext.
        unsafe {
            let tc = VkSemaphoreTypeCreateInfo { sType: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO, semaphoreType: VK_SEMAPHORE_TYPE_TIMELINE, ..Default::default() };
            let ci = VkSemaphoreCreateInfo { sType: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, pNext: addr_of!(tc).cast(), ..Default::default() };
            if vka::vkCreateSemaphore(dev(), &ci, null(), &mut st.stl) != VK_SUCCESS {
                st.stl = VkSemaphore::NULL;
                vred!("sparse timeline not made: {}", what);
            }
        }
    }
    !st.stl.is_null()
}

/// Empty blocks whose last unbind has run are freed while another block of their type has room.
fn blocks_trim(st: &mut State) {
    let stl = st.stl;
    st.tb.trim(|| stl_now(stl), |mem| {
        // SAFETY: the block is out of the table now and no bind names it any more.
        unsafe { vka::vkFreeMemory(dev(), VkDeviceMemory(mem), null()) }
    });
    sync_bytes(st);
}

/// A free 64 KiB slot of memory type `mtype`: its id + 1, 0 when no block could be had.
fn slot_take(st: &mut State, mtype: u32) -> u32 {
    if let Some(id) = st.tb.take(mtype) {
        return id;
    }
    let ai = VkMemoryAllocateInfo { sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, allocationSize: slots::BLOCK_BYTES, memoryTypeIndex: mtype, ..Default::default() };
    let mut dm = VkDeviceMemory::NULL;
    // SAFETY: the structs outlive the call and the driver writes one handle through pMemory.
    let r = unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut dm) };
    if r != VK_SUCCESS {
        if NALLOC.fetch_add(1, Relaxed) < 8 {
            vred!("sparse tile block of 64 MiB not allocated ({r}; {:.0} MiB of tiles): its tiles stay unbound (read 0)", st.tb.bytes() as f64 / MIB);
        }
        return 0;
    }
    st.tb.add_block(mtype, dm.0);
    sync_bytes(st);
    // SAFETY: vka_dev.c owns the counter and it is readable from any thread.
    unsafe { vka_mem_grew(slots::BLOCK_BYTES) };
    st.tb.take(mtype).unwrap_or(0)
}

/// A tile back. `at`: the sparse value after which no binding uses it.
fn slot_give(st: &mut State, id: u32, at: u64) {
    if !st.tb.give(id, at) {
        vred_once!("sparse tile slot {} given back twice", id.wrapping_sub(1));
    }
}

/// One tile's bind queued (id 0: unbind).
fn push_tile(st: &mut State, s: &VksImg, lv: u32, ly: u32, tx: u32, ty: u32, id: u32) {
    let (x, y, w, h) = s.l.rect(lv, tx, ty);
    let (mem, off) = if id != 0 { st.tb.mem(id) } else { (0, 0) };
    st.pend.push_tile(s as *const VksImg as usize, s.img.0, ly, lv, x, y, w, h, mem, off);
}

/// A bind of `n` bytes of an image's resource queued (id 0: unbind).
fn push_opaque(st: &mut State, s: &VksImg, at: u64, n: u64, id: u32) {
    let (mem, off) = if id != 0 { st.tb.mem(id) } else { (0, 0) };
    st.pend.push_opaque(s as *const VksImg as usize, s.img.0, at, n, mem, off);
}

/// The tile bound (want) or unbound, as the page table has it: 1 = bound now.
fn tile(st: &mut State, s: &VksImg, lv: u32, ly: u32, tx: u32, ty: u32, want: bool) -> bool {
    let addr = s as *const VksImg as usize;
    let i = s.l.index(lv, ly, tx, ty);
    let id = st.imgs.get(&addr).map_or(0, |m| m.slot[i]);
    if want {
        if id != 0 {
            return true;
        }
        let id = slot_take(st, s.mtype);
        if id == 0 {
            return false;
        }
        push_tile(st, s, lv, ly, tx, ty, id);
        if let Some(m) = st.imgs.get_mut(&addr) {
            m.slot[i] = id;
            m.bound = m.bound.wrapping_add(1);
        }
        return true;
    }
    if id != 0 {
        push_tile(st, s, lv, ly, tx, ty, 0);
        if let Some(m) = st.imgs.get_mut(&addr) {
            m.slot[i] = 0;
            m.bound = m.bound.wrapping_sub(1);
        }
        st.rel.push(id);
    }
    false
}

/// The device can, and the switch is not off.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_on() -> c_int {
    let on = ON.load(Relaxed);
    if on < 0 {
        // SAFETY: the device is up before any thread asks, and sparse_res is written once.
        ON.store(unsafe { v().sparse_res }, Relaxed);
    }
    ON.load(Relaxed)
}

/// Sparse address space for an image of that virtual size: 1 = taken.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_va_take(n: u64) -> c_int {
    // SAFETY: the device is up and the properties are written once, before any thread runs.
    let lim = unsafe { v().props.limits.sparseAddressSpaceSize };
    let mut st = lock();
    let ok = lim > VA_MARGIN && st.va.wrapping_add(n) <= lim.wrapping_sub(VA_MARGIN);
    if ok {
        st.va = st.va.wrapping_add(n);
    }
    c_int::from(ok)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_va_give(n: u64) {
    let mut st = lock();
    st.va = st.va.wrapping_sub(n.min(st.va));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_va_free() -> u64 {
    // SAFETY: as in vks_va_take.
    let lim = unsafe { v().props.limits.sparseAddressSpaceSize };
    let st = lock();
    if lim > VA_MARGIN.wrapping_add(st.va) {
        lim.wrapping_sub(VA_MARGIN).wrapping_sub(st.va)
    } else {
        0
    }
}

/// The sparse timeline exists (made on the first call): the buffer windows need it too.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_timeline() -> c_int {
    let mut st = lock();
    c_int::from(timeline(&mut st, "no buffer windows"))
}

/// A bind of `n` bytes of a sparse buffer at `at` to `mem` + `moff` (mem NULL: unbind), queued with
/// the image binds: 1 = queued.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_buf_bind(buf: VkBuffer, at: u64, n: u64, mem: VkDeviceMemory, moff: u64) -> c_int {
    let mut st = lock();
    st.pend.push_buffer(buf.0, at, n, mem.0, moff);
    1
}

/// The residency of a new sparse image: NULL when it cannot be one, and the caller makes a dense image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_new(
    img: VkImage,
    mtype: u32,
    w: u32,
    h: u32,
    levels: u32,
    layers: u32,
    tw: u32,
    th: u32,
    tiled: u32,
) -> *mut VksImg {
    // The driver's requirements, counted first and then read.
    let mut n = 0u32;
    // SAFETY: the count is this call's own and the array is null, as the C passes.
    unsafe { vka::vkGetImageSparseMemoryRequirements(dev(), img, &mut n, null_mut()) };
    if n > 4 {
        vred_once!("sparse image: {n} sparse memory requirements (at most 4 handled): dense images instead");
        return null_mut();
    }
    let mut sr = [VkSparseImageMemoryRequirements::default(); 4];
    // SAFETY: the array holds four and n is at most four, so the driver writes at most four.
    unsafe { vka::vkGetImageSparseMemoryRequirements(dev(), img, &mut n, sr.as_mut_ptr()) };
    let mut k = None;
    for i in 0..n as usize {
        // A metadata aspect would need its own binds (VK_SPARSE_MEMORY_BIND_METADATA_BIT); none are made.
        if sr[i].formatProperties.aspectMask & VK_IMAGE_ASPECT_METADATA_BIT != 0 {
            vred_once!("sparse image: the driver asks for a metadata aspect ({} bytes): dense images instead", sr[i].imageMipTailSize);
            return null_mut();
        }
        if sr[i].formatProperties.aspectMask & VK_IMAGE_ASPECT_COLOR_BIT != 0 {
            k = Some(i);
        }
    }
    let fp = k.map_or(VkSparseImageFormatProperties::default(), |k: usize| sr[k].formatProperties);
    let Some(k) = k.filter(|_| {
        fp.imageGranularity.width == tw
            && fp.imageGranularity.height == th
            && fp.flags & VK_SPARSE_IMAGE_FORMAT_NONSTANDARD_BLOCK_SIZE_BIT == 0
    }) else {
        vred_once!(
            "sparse image: the driver's tile ({}x{}, flags {:#x}) is not NVN's {}x{}: dense images instead",
            fp.imageGranularity.width,
            fp.imageGranularity.height,
            fp.flags,
            tw,
            th
        );
        return null_mut();
    };
    let Some(l) = layout::Layout::new(w, h, levels, layers, tw, th, tiled, sr[k].imageMipTailFirstLod) else {
        return null_mut();
    };
    let single = fp.flags & VK_SPARSE_IMAGE_FORMAT_SINGLE_MIPTAIL_BIT != 0;
    let tails = layout::Tails::new(sr[k].imageMipTailSize, single, layers, l.mtfl, levels, sr[k].imageMipTailOffset, sr[k].imageMipTailStride);
    let sp: &'static mut VksImg = Box::leak(Box::new(VksImg { img, mtype, l }));
    let addr = sp as *const VksImg as usize;
    let mut st = lock();
    if !timeline(&mut st, "dense images instead") {
        drop(st);
        // SAFETY: the image is this call's own and no one else has it yet.
        drop(unsafe { Box::from_raw(sp as *mut VksImg) });
        return null_mut();
    }
    st.imgs.insert(
        addr,
        Img { slot: vec![0; l.per_layer as usize * layers as usize], tail: vec![0; tails.n as usize * tails.each as usize], bound: 0, last: 0 },
    );
    let mut ok = true;
    // Levels NVN keeps in its mip tail but Vulkan tiles: bound whole.
    'ly: for ly in 0..layers {
        for lv in l.tiled..l.mtfl {
            for ty in 0..l.nty[lv as usize] {
                for tx in 0..l.ntx[lv as usize] {
                    // SAFETY: the image is this call's own, and nothing else holds it yet.
                    if !tile(&mut st, sp, lv, ly, tx, ty, true) {
                        ok = false;
                        break 'ly;
                    }
                }
            }
        }
    }
    if ok {
        't: for t in 0..tails.n {
            for j in 0..tails.each {
                let id = slot_take(&mut st, mtype);
                let (at, len) = tails.at(t, j);
                if id != 0 {
                    // SAFETY: as above.
                    push_opaque(&mut st, sp, at, len, id);
                    if let Some(m) = st.imgs.get_mut(&addr) {
                        m.tail[(t * tails.each + j) as usize] = id;
                        m.bound = m.bound.wrapping_add(1);
                    }
                } else {
                    ok = false;
                    break 't;
                }
            }
        }
    }
    st.nimg = st.nimg.wrapping_add(1); // vks_free counts it out
    drop(st);
    if !ok {
        vks_free(sp as *mut VksImg); // its pending binds dropped, its slots back
        return null_mut();
    }
    sp as *mut VksImg
}

/// The tile of level `lv`, layer `ly` at `(tx, ty)` bound (want) or unbound: 1 = bound now. Levels at
/// or past the tiled ones are always bound.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_tile(s: *mut VksImg, lv: u32, ly: u32, tx: u32, ty: u32, want: c_int) -> c_int {
    // SAFETY: the caller's image, made by vks_new and not freed yet.
    let s = unsafe { &*s };
    if lv >= s.l.tiled {
        return 1;
    }
    if !s.l.inside(lv, ly, tx, ty) {
        return 0;
    }
    let mut st = lock();
    c_int::from(tile(&mut st, s, lv, ly, tx, ty, want != 0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_tile_bound(s: *mut VksImg, lv: u32, ly: u32, tx: u32, ty: u32) -> c_int {
    // SAFETY: the caller's image.
    let s = unsafe { &*s };
    if lv >= s.l.tiled {
        return 1;
    }
    if !s.l.inside(lv, ly, tx, ty) {
        return 0;
    }
    let st = lock();
    c_int::from(st.imgs.get(&(s as *const VksImg as usize)).map_or(false, |m| m.slot[s.l.index(lv, ly, tx, ty)] != 0))
}

/// Image levels bound tile by tile; the later ones are bound whole.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_tiled(s: *const VksImg) -> u32 {
    // SAFETY: the caller's image.
    unsafe { (*s).l.tiled }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_img_bytes(s: *mut VksImg) -> u64 {
    // SAFETY: the caller's image.
    let addr = s as usize;
    let st = lock();
    st.imgs.get(&addr).map_or(0, |m| m.bound as u64 * slots::TILE)
}

/// The image goes (img_destroy, the GPU done with it, before vkDestroyImage): its pending binds are
/// dropped, the batches that bound into it waited for, its slots given back.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_free(s: *mut VksImg) {
    if s.is_null() {
        return;
    }
    let addr = s as usize;
    let last;
    let stl;
    {
        let mut st = lock();
        st.pend.drop_image(addr);
        if st.pend.tiles.is_empty() && st.pend.opaques.is_empty() {
            // (unbinds of its own tiles only: no batch would give them back)
            let at = st.sval;
            for id in std::mem::take(&mut st.rel) {
                slot_give(&mut st, id, at);
            }
        }
        last = st.imgs.get(&addr).map_or(0, |m| m.last);
        stl = st.stl;
    }
    if last != 0 && !stl.is_null() {
        // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
        if unsafe { vka_hung() } == 0 {
            // SAFETY: the two locals outlive the call and the driver reads one semaphore and one value.
            unsafe {
                let wi = VkSemaphoreWaitInfo { sType: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, semaphoreCount: 1, pSemaphores: &stl, pValues: &last, ..Default::default() };
                if vka::vkWaitSemaphores(dev(), &wi, vka_hang_ns()) != VK_SUCCESS {
                    vred!("sparse image: bind batch {last} not done in {:.1} s: its slots are given back anyway", vka_hang_ns() as f64 / 1e9);
                }
            }
        }
    }
    let mut st = lock();
    // (an unbind of one of its tiles may still be queued behind: a slot freed by the image's end is not
    // reused before the next batch)
    let at = st.sval;
    if let Some(m) = st.imgs.remove(&addr) {
        for id in m.slot {
            if id != 0 {
                slot_give(&mut st, id, at);
            }
        }
        for id in m.tail {
            if id != 0 {
                slot_give(&mut st, id, at);
            }
        }
    }
    if st.nimg != 0 {
        st.nimg = st.nimg.wrapping_sub(1);
    }
    blocks_trim(&mut st);
    drop(st);
    // SAFETY: the pointer came from Box::new in vks_new and is not used again.
    drop(unsafe { Box::from_raw(s) });
}

/// Before a submission of the replay or of an upload batch (the caller holds `V.qmu`): the pending
/// binds to the queue, and the wait the submission adds for the last bind batch (*nw grows by one when
/// there was any batch).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_queue_locked(nw: *mut u32, ws: *mut VkSemaphore, wv: *mut u64, wst: *mut VkPipelineStageFlags) {
    let mut st = lock();
    if st.stl.is_null() {
        return; // no sparse image yet
    }
    if unsafe {
        // SAFETY: vka_dev.c owns the flag and it is readable from any thread.
        vka_hung()
    } != 0
    {
        // Nothing runs any more: the binds are dropped, and the slots of the pending unbinds are not
        // given back either.
        st.pend.clear();
        st.rel.clear();
        return;
    }
    if !st.pend.is_empty() {
        st.pend.prepare();
        let (npi, npo, npb) = (st.pend.tiles.len(), st.pend.opaques.len(), st.pend.buffers.len());
        // The flat arrays first: every bind info points into one of them.
        let ib: Vec<VkSparseImageMemoryBind> = st
            .pend
            .tiles
            .iter()
            .map(|t| VkSparseImageMemoryBind {
                subresource: VkImageSubresource { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: t.level, arrayLayer: t.layer },
                offset: VkOffset3D { x: t.x, y: t.y, z: 0 },
                extent: VkExtent3D { width: t.w, height: t.h, depth: 1 },
                memory: VkDeviceMemory(t.mem),
                memoryOffset: t.off,
                flags: 0,
            })
            .collect();
        let ob: Vec<VkSparseMemoryBind> = st
            .pend
            .opaques
            .iter()
            .map(|o| VkSparseMemoryBind { resourceOffset: o.at, size: o.len, memory: VkDeviceMemory(o.mem), memoryOffset: o.off, flags: 0 })
            .collect();
        let bb: Vec<VkSparseMemoryBind> = st
            .pend
            .buffers
            .iter()
            .map(|b| VkSparseMemoryBind { resourceOffset: b.at, size: b.len, memory: VkDeviceMemory(b.mem), memoryOffset: b.off, flags: 0 })
            .collect();
        // Everything handed to the queue before: an empty submission signals sig + 1 once all of it (and
        // the batch before, which it waits for) is done. vkQueueBindSparse does not wait by itself.
        let pre = st.sig.wrapping_add(1);
        let n = pre.wrapping_add(1);
        let stage = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT as u32;
        // SAFETY: the structs and the values they point at outlive the call.
        let mut r = unsafe {
            let pti = VkTimelineSemaphoreSubmitInfo {
                sType: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                waitSemaphoreValueCount: c_int::from(st.sig != 0) as u32,
                pWaitSemaphoreValues: &st.sig,
                signalSemaphoreValueCount: 1,
                pSignalSemaphoreValues: &pre,
                ..Default::default()
            };
            let psi = VkSubmitInfo {
                sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                pNext: addr_of!(pti).cast(),
                waitSemaphoreCount: c_int::from(st.sig != 0) as u32,
                pWaitSemaphores: &st.stl,
                pWaitDstStageMask: &stage,
                commandBufferCount: 0,
                pCommandBuffers: null(),
                signalSemaphoreCount: 1,
                pSignalSemaphores: &st.stl,
                ..Default::default()
            };
            vka::vkQueueSubmit(v().q, 1, &psi, VkFence::NULL)
        };
        if r == VK_SUCCESS {
            st.sig = pre;
            // One info per group of binds of one resource, pointing at the group's first bind.
            let g = st.pend.groups();
            let mut ii: Vec<VkSparseImageMemoryBindInfo> = Vec::with_capacity(g.tiles.len());
            for gr in &g.tiles {
                ii.push(VkSparseImageMemoryBindInfo {
                    image: VkImage(st.pend.tiles[gr.first].handle),
                    bindCount: gr.len,
                    pBinds: ib.as_ptr().add(gr.first),
                });
            }
            let mut oi: Vec<VkSparseImageOpaqueMemoryBindInfo> = Vec::with_capacity(g.opaques.len());
            for gr in &g.opaques {
                oi.push(VkSparseImageOpaqueMemoryBindInfo {
                    image: VkImage(st.pend.opaques[gr.first].handle),
                    bindCount: gr.len,
                    pBinds: ob.as_ptr().add(gr.first),
                });
            }
            let mut bu: Vec<VkSparseBufferMemoryBindInfo> = Vec::with_capacity(g.buffers.len());
            for gr in &g.buffers {
                bu.push(VkSparseBufferMemoryBindInfo {
                    buffer: VkBuffer(st.pend.buffers[gr.first].buf),
                    bindCount: gr.len,
                    pBinds: bb.as_ptr().add(gr.first),
                });
            }
            // SAFETY: the infos and the arrays they point into outlive the call.
            r = unsafe {
                let ti = VkTimelineSemaphoreSubmitInfo {
                    sType: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                    waitSemaphoreValueCount: 1,
                    pWaitSemaphoreValues: &pre,
                    signalSemaphoreValueCount: 1,
                    pSignalSemaphoreValues: &n,
                    ..Default::default()
                };
                let bi = VkBindSparseInfo {
                    sType: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
                    pNext: addr_of!(ti).cast(),
                    waitSemaphoreCount: 1,
                    pWaitSemaphores: &st.stl,
                    bufferBindCount: bu.len() as u32,
                    pBufferBinds: then(bu.as_ptr(), bu.is_empty()),
                    imageOpaqueBindCount: oi.len() as u32,
                    pImageOpaqueBinds: then(oi.as_ptr(), oi.is_empty()),
                    imageBindCount: ii.len() as u32,
                    pImageBinds: then(ii.as_ptr(), ii.is_empty()),
                    signalSemaphoreCount: 1,
                    pSignalSemaphores: &st.stl,
                    ..Default::default()
                };
                vka::vkQueueBindSparse(v().q, 1, &bi, VkFence::NULL)
            };
        }
        // Either call may have lost the device, and either one's failure keeps the binds.
        if r == VK_ERROR_DEVICE_LOST {
            // SAFETY: vka_dev.c takes neither lock and reads the text once.
            unsafe { vka_device_lost(c"a sparse bind batch".as_ptr().cast()) };
        }
        if r != VK_SUCCESS {
            if NBATCH.fetch_add(1, Relaxed) < 8 {
                vred!(
                    "sparse bind batch of {npi} tile, {npo} tail and {npb} buffer binds: {} {} (kept for the next submission; what is uploaded into those tiles until then is lost until the game writes them again)",
                    if st.sig == pre { "vkQueueBindSparse" } else { "the submission before it" },
                    r
                );
            }
        } else {
            st.sig = n;
            st.sval = n;
            st.nbatch = st.nbatch.wrapping_add(1);
            st.nbinds = st.nbinds.wrapping_add(npi as u64 + npo as u64 + npb as u64);
            let into: Vec<usize> = st.pend.tiles.iter().map(|t| t.image).chain(st.pend.opaques.iter().map(|o| o.image)).collect();
            for a in into {
                if let Some(m) = st.imgs.get_mut(&a) {
                    m.last = n;
                }
            }
            // Reused only by a later batch, which runs after this one.
            for id in std::mem::take(&mut st.rel) {
                slot_give(&mut st, id, n);
            }
            st.pend.clear();
            blocks_trim(&mut st);
        }
    }
    if st.sval != 0 {
        // SAFETY: the caller's arrays have room for one more, as vka_dev.c's do.
        unsafe {
            *nw += 1;
            *ws.add(*nw as usize - 1) = st.stl;
            *wv.add(*nw as usize - 1) = st.sval;
            *wst.add(*nw as usize - 1) = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT as u32;
        }
    }
}

/// The C's arrays are one element longer than the count, so a count of 0 still has a pointer; the
/// driver reads none of them then.
fn then<T>(p: *const T, empty: bool) -> *const T {
    if empty {
        null()
    } else {
        p
    }
}

/// The stats line.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_stats(o: *mut c_char, n: usize) {
    // SAFETY: the caller's buffer of n bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(o.cast::<u8>(), n) };
    let st = lock();
    let s = format!(
        "sparse images: {}, {:.0} MiB of address space; tiles {:.1} MiB bound in {} blocks ({:.0} MiB); {} bind batches, {} binds",
        st.nimg,
        st.va as f64 / MIB,
        st.tb.used() as f64 * slots::TILE as f64 / MIB,
        st.tb.blocks(),
        st.tb.bytes() as f64 / MIB,
        st.nbatch,
        st.nbinds
    );
    cstr::put(out, s.as_bytes());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vks_bytes_nolock() -> u64 {
    BYTES.load(Relaxed)
}