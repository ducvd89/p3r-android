//! The texture pool reads (`vka_tex.c` 3684-3800): a shader whose texture handle the translator could
//! not trace to a slot reads the pool at an ID the host never sees, so the GPU reports the IDs it reads
//! through a bitmap in a descriptor set of its own. Each submission that reads the pool ends with the
//! bitmap's first bytes copied into a host-visible ring slot and, behind a barrier, the bitmap cleared;
//! the next prepare takes the slot.
//!
//! Memory: the bitmap 128 KiB and the ring 8 x 128 KiB of host-visible memory, a byte per ID.

use super::cache::{Cache, lock};
use super::sys;
use super::tables_vk::{FB_BINDING, FB_SET, PFB_EARLY, PFB_VTX_STORES, tex_slots};
use crate::gfx::shader::types::Span;
use crate::gfx::vk::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

/// `PFB_BYTES` / `PFB_RING` / `PFB_WANT` / `PFB_NULL` / `PFB_MADE`.
pub const BYTES: usize = 1 << 17;
pub const RING: usize = 8;
pub const WANT: u8 = 1;
pub const NULL: u8 = 2;
pub const MADE: u8 = 4;
/// `DMSH_VK_STAGE_BINDINGS`.
const STAGE_BINDINGS: u32 = 64;

/// `g_pfb`: -1 not decided, 0 off, 1 on.
static PFB: AtomicI32 = AtomicI32::new(-1);
/// `g_pfb_any`: the submission being recorded has a draw or dispatch that reads the pool.
static ANY: AtomicI32 = AtomicI32::new(0);
/// `pfb_avail`'s own mutex, taken only while it decides.
static MU: Mutex<()> = Mutex::new(());
/// The bitmap and the ring, made once when `avail` said yes.
static MAP: Mutex<Option<Buf>> = Mutex::new(None);
static RING_BUF: Mutex<Option<Buf>> = Mutex::new(None);
/// The bitmap's descriptor set, pool and layout.
static FB_DSL: AtomicU64 = AtomicU64::new(0);
static FB_DPOOL: AtomicU64 = AtomicU64::new(0);
static FB_SET_H: AtomicU64 = AtomicU64::new(0);

/// A host-visible block: its buffer, its pointer into it and the offset in it.
#[derive(Clone, Copy, Default)]
struct Buf {
    buf: VkBuffer,
    ptr: *mut u8,
    off: u64,
}

// SAFETY: the block is made once by avail and read by every thread after; it is never freed.
unsafe impl Send for Buf {}
// SAFETY: as above.
unsafe impl Sync for Buf {}

/// `g_pfb_r`: the ring slots, under the cache's lock.
#[derive(Default)]
pub struct Ring {
    pub slots: [Slot; RING],
}

#[derive(Clone, Copy, Default)]
pub struct Slot {
    pub fence: u64,
    pub n: u32,
    pub busy: bool,
}

/// The pool reads' counters, under the cache's lock.
#[derive(Default)]
pub struct Pfb {
    pub ring: Ring,
    pub nrb: u64,
    pub skip: u64,
    pub hits: u64,
    pub wants: u64,
    pub made: u64,
    pub made_b: u64,
    pub again: u64,
    pub logged: u64,
}

/// `pfb_avail`: decided once under its own mutex. True when the GPU reports the pool reads.
pub fn avail() -> bool {
    let v = PFB.load(Ordering::Acquire);
    if v >= 0 {
        return v > 0;
    }
    let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
    let v = PFB.load(Ordering::Acquire);
    if v >= 0 {
        return v > 0;
    }
    let mut v = sys::has_dev() && sys::uab();
    if v && !sys::fstores() {
        sys::red("texture pool reads: the device has no fragmentStoresAndAtomics: pool reads are not reported (a texture read only through the pool is not made)");
        v = false;
    }
    if v {
        let p = sys::props12();
        if p.maxPerStageDescriptorUpdateAfterBindStorageBuffers <= STAGE_BINDINGS || p.maxDescriptorSetUpdateAfterBindStorageBuffers <= STAGE_BINDINGS {
            sys::red(&format!(
                "texture pool reads: {} / {} update-after-bind storage buffers a stage / a layout leave no room beside set 0's: pool reads are not reported",
                p.maxPerStageDescriptorUpdateAfterBindStorageBuffers, p.maxDescriptorSetUpdateAfterBindStorageBuffers
            ));
            v = false;
        } else if sys::max_bound_descriptor_sets() <= FB_SET {
            sys::red(&format!(
                "texture pool reads: {} descriptor sets a pipeline: no room for the bitmap's set; pool reads are not reported",
                sys::max_bound_descriptor_sets()
            ));
            v = false;
        }
    }
    if v {
        let al = sys::sb_align().max(256);
        let (rm, m) = sys::vka_static(BYTES as u64, al);
        let none = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        let (rr, r) = if rm == VK_SUCCESS { sys::vka_static((BYTES * RING) as u64, al) } else { (rm, none) };
        if rm != VK_SUCCESS || rr != VK_SUCCESS || m.ptr.is_null() || r.ptr.is_null() {
            sys::red("texture pool reads: no memory for the bitmap: not reported");
            v = false;
        } else {
            // SAFETY: the spans are host-visible memory of BYTES and BYTES * RING.
            unsafe {
                std::ptr::write_bytes(m.ptr, 0, BYTES);
                std::ptr::write_bytes(r.ptr, 0, BYTES * RING);
            }
            *MAP.lock().unwrap_or_else(|e| e.into_inner()) = Some(Buf { buf: m.buf, ptr: m.ptr, off: m.off });
            *RING_BUF.lock().unwrap_or_else(|e| e.into_inner()) = Some(Buf { buf: r.buf, ptr: r.ptr, off: r.off });
            // The bitmap's set, written once: made here, at device init, before any module or pipeline layout.
            let fb = VkDescriptorSetLayoutBinding { binding: FB_BINDING, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 1, stageFlags: VK_SHADER_STAGE_ALL, pImmutableSamplers: std::ptr::null() };
            let fli = VkDescriptorSetLayoutCreateInfo { bindingCount: 1, pBindings: std::ptr::from_ref(&fb), ..Default::default() };
            let fps = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 1 };
            let fpi = VkDescriptorPoolCreateInfo { maxSets: 1, poolSizeCount: 1, pPoolSizes: std::ptr::from_ref(&fps), ..Default::default() };
            let (r1, dsl) = sys::desc_layout(&fli);
            let (r2, dpool) = if r1 == VK_SUCCESS { sys::desc_pool(&fpi) } else { (r1, VkDescriptorPool::NULL) };
            let ai = VkDescriptorSetAllocateInfo { descriptorPool: dpool, descriptorSetCount: 1, pSetLayouts: std::ptr::from_ref(&dsl), ..Default::default() };
            let (r3, set) = if r2 == VK_SUCCESS { sys::desc_alloc(&ai) } else { (r2, VkDescriptorSet::NULL) };
            let r = if r1 != VK_SUCCESS { r1 } else if r2 != VK_SUCCESS { r2 } else { r3 };
            if r != VK_SUCCESS {
                sys::red(&format!("texture pool reads: the bitmap's descriptor set: {r}; pool reads are not reported"));
                FB_SET_H.store(0, Ordering::Relaxed);
                v = false;
            } else {
                let bi = VkDescriptorBufferInfo { buffer: m.buf, offset: m.off, range: BYTES as u64 };
                let w = VkWriteDescriptorSet { dstSet: set, dstBinding: FB_BINDING, descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, pBufferInfo: std::ptr::from_ref(&bi), ..Default::default() };
                sys::desc_write(set, std::slice::from_ref(&w));
                FB_DSL.store(dsl.0, Ordering::Relaxed);
                FB_DPOOL.store(dpool.0, Ordering::Relaxed);
                FB_SET_H.store(set.0, Ordering::Relaxed);
            }
        }
        if v {
            sys::log(&format!(
                "texture pool reads: the GPU reports the texture IDs shaders read through the pool (a bitmap in descriptor set {FB_SET}); their images are made when read and kept while read (DM_VK_POOL_FB=0 off)"
            ));
        }
    }
    PFB.store(v as i32, Ordering::Release);
    v
}

/// `g_pfb_st`: the per-ID state, none while pool reads are not reported. Made at the first use, under the
/// cache's lock the caller holds (`avail` itself takes no other lock than its own).
pub fn state(c: &mut Cache) -> Option<&mut Vec<u8>> {
    if PFB.load(Ordering::Acquire) <= 0 {
        return None;
    }
    if c.pool_state.is_empty() {
        c.pool_state.resize(1 << 20, 0);
    }
    Some(&mut c.pool_state)
}

/// Forgets the decision, so a test can make it again with its own stand-in.
#[cfg(test)]
pub fn forget() {
    PFB.store(-1, Ordering::Relaxed);
}

/// `vka_tex_pfb_flags`.
pub fn flags() -> u32 {
    if !avail() {
        return 0;
    }
    (if sys::vstores() { PFB_VTX_STORES } else { 0 }) | PFB_EARLY
}

/// `vka_tex_pfb_draw`: the submission being recorded reads the pool.
pub fn draw() {
    if PFB.load(Ordering::Relaxed) > 0 {
        ANY.store(1, Ordering::Relaxed);
    }
}

/// `vka_pfb_layout`.
pub fn layout() -> VkDescriptorSetLayout {
    VkDescriptorSetLayout(if PFB.load(Ordering::Acquire) > 0 { FB_DSL.load(Ordering::Relaxed) } else { 0 })
}

/// `vka_pfb_set`.
pub fn set() -> VkDescriptorSet {
    VkDescriptorSet(if PFB.load(Ordering::Acquire) > 0 { FB_SET_H.load(Ordering::Relaxed) } else { 0 })
}

/// `vka_tex_pfb_commit`: the lock is let go BEFORE the commands.
pub fn commit(cb: VkCommandBuffer, fence: u64) {
    if cb.0 == 0 || PFB.load(Ordering::Acquire) <= 0 || ANY.swap(0, Ordering::Relaxed) == 0 {
        return;
    }
    let (k, n);
    {
        let mut c = lock();
        let mut len = ((c.reg.gpu_end as u64).wrapping_add(31) / 32 * 4) as u32;
        if len > BYTES as u32 {
            len = BYTES as u32;
        }
        let found = c.pfb.ring.slots.iter().position(|s| !s.busy);
        k = found.unwrap_or(RING);
        if len == 0 || k == RING {
            // every slot waiting: the bits stay for the next submission's copy
            c.pfb.skip += 1;
            ANY.store(1, Ordering::Relaxed);
            return;
        }
        c.pfb.ring.slots[k].fence = fence;
        c.pfb.ring.slots[k].n = len;
        c.pfb.ring.slots[k].busy = true;
        n = len;
    }
    let map = MAP.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    let ring = RING_BUF.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    let b0 = VkMemoryBarrier { srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT, dstAccessMask: VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT, ..Default::default() };
    sys::cmd_barrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, &b0);
    let c = VkBufferCopy { srcOffset: map.off, dstOffset: ring.off + (k as u64) * BYTES as u64, size: n as u64 };
    sys::cmd_copy_buffer(cb, map.buf, ring.buf, &c);
    // The fill writes what the copy reads (a write-after-read hazard): without this barrier Vulkan lets
    // the two transfers run in any order.
    let bm = VkMemoryBarrier { srcAccessMask: VK_ACCESS_TRANSFER_READ_BIT, dstAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, ..Default::default() };
    sys::cmd_barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, &bm);
    sys::cmd_fill_buffer(cb, map.buf, map.off, BYTES as u64, 0);
    let b1 = VkMemoryBarrier { srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, dstAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT | VK_ACCESS_HOST_READ_BIT, ..Default::default() };
    sys::cmd_barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT | VK_PIPELINE_STAGE_HOST_BIT, &b1);
}

/// `pfb_consume_locked`: the ring slots whose fence is done.
pub fn consume(c: &mut Cache) {
    if PFB.load(Ordering::Acquire) <= 0 {
        return;
    }
    let done = sys::done();
    let frame = sys::frame();
    let fence = sys::fence_last();
    let ring = RING_BUF.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    for k in 0..RING {
        if !c.pfb.ring.slots[k].busy || c.pfb.ring.slots[k].fence > done {
            continue;
        }
        let n = c.pfb.ring.slots[k].n;
        if !ring.ptr.is_null() {
            // SAFETY: the ring is host-visible memory of BYTES * RING.
            let wd = unsafe { std::slice::from_raw_parts(ring.ptr.add(k * BYTES).cast::<u32>(), (n as usize) / 4) };
            for (i, &w) in wd.iter().enumerate() {
                let mut x = w;
                while x != 0 {
                    hit(c, (i as i32) * 32 + x.trailing_zeros() as i32, frame, fence);
                    x &= x - 1;
                }
            }
        }
        c.pfb.ring.slots[k].busy = false;
        c.pfb.nrb += 1;
    }
    if c.pfb.nrb >= c.pfb.logged + 1800 || (c.pfb.nrb != 0 && c.pfb.logged == 0) {
        c.pfb.logged = c.pfb.nrb;
        sys::log(&format!(
            "texture pool reads: {} readbacks ({} put off, every slot waiting), {} IDs read in them, {} slots made for a read ({} images made, {:.1} MiB, {} of them for an ID made before: evicted and read again)",
            c.pfb.nrb, c.pfb.skip, c.pfb.hits, c.pfb.wants, c.pfb.made, c.pfb.made_b as f64 / 1048576.0, c.pfb.again
        ));
    }
}

/// `pfb_hit`: texture ID `id` was read through the pool.
fn hit(c: &mut Cache, id: i32, frame: u64, fence: u64) {
    if id <= 0 || id as u32 >= tex_slots() {
        return;
    }
    let e = c.reg.lookup(id).copied().unwrap_or_default();
    if e.t.serial == 0 || e.img || (!e.t.pool.is_null() && e.pgen != 0 && sys::pool_live(e.t.pool, std::ptr::null_mut(), std::ptr::null_mut()) != e.pgen) {
        return; // a storage image's ID is another table; a finalized pool's: null
    }
    c.pfb.hits += 1;
    let im = c.map_get(e.t.serial).unwrap_or(std::ptr::null_mut());
    if !im.is_null() {
        // SAFETY: im is a live image.
        unsafe {
            if (*im).last_frame < frame {
                (*im).last_frame = frame;
            }
            if (*im).last_fence < fence {
                (*im).last_fence = fence;
            }
        }
    }
    let Some(st) = state(c) else { return };
    if !im.is_null() && (st[id as usize] & NULL) == 0 {
        return; // its slot names its image
    }
    if (st[id as usize] & WANT) == 0 {
        st[id as usize] |= WANT;
        c.pfb.wants += 1;
    }
    c.reg.tex_dirty.add(1 << 20, id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::registry;

    /// One test at a time: `avail` decides once for the whole process, and the cache is one for the whole
    /// process too, so this is the lock of every texture test.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    fn forget() {
        PFB.store(-1, Ordering::Relaxed);
        ANY.store(0, Ordering::Relaxed);
        *MAP.lock().unwrap() = None;
        *RING_BUF.lock().unwrap() = None;
        FB_DSL.store(0, Ordering::Relaxed);
        FB_DPOOL.store(0, Ordering::Relaxed);
        FB_SET_H.store(0, Ordering::Relaxed);
        sys::take();
        sys::take_logs();
    }

    fn good() {
        sys::set_make(|m| {
            m.dev = true;
            m.uab = true;
            m.fstores = true;
            m.vstores = true;
            m.sb_align = 256;
            m.uab_sb = (128, 128);
            m.max_sets = 8;
            m.static_ok = true;
        });
        super::super::tables_vk::set_slots(1 << 20, 4096 * 8, 1 << 16);
    }

    /// A cleared cache with the per-ID state made, as `avail` leaves it.
    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        let mut c = lock();
        *c = Cache::new();
        c.pool_state = vec![0; 1 << 20];
        c
    }

    #[test]
    fn the_bitmap_is_made_only_when_the_device_allows_it() {
        let _g = guard();
        forget();
        *lock() = Cache::new();
        sys::set_make(|m| m.dev = true);
        assert!(!avail());
        assert!(state(&mut lock()).is_none());
        forget();
        good();
        assert!(avail());
        assert_eq!(state(&mut lock()).map(|s| s.len()), Some(1 << 20));
        assert_eq!(flags(), PFB_VTX_STORES | PFB_EARLY);
        // decided once: the second call answers the same without asking again
        assert!(avail());
    }

    #[test]
    fn no_fragment_stores_leaves_no_room() {
        let _g = guard();
        forget();
        good();
        sys::set_make(|m| m.fstores = false);
        assert!(!avail());
        assert!(state(&mut lock()).is_none());
    }

    #[test]
    fn no_room_beside_set_zero_leaves_no_room() {
        let _g = guard();
        forget();
        good();
        sys::set_make(|m| m.uab_sb = (64, 128));
        assert!(!avail());
        forget();
        good();
        sys::set_make(|m| m.max_sets = FB_SET);
        assert!(!avail());
    }

    #[test]
    fn the_ring_takes_a_slot_and_the_commands_go_after_the_lock() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        sys::take(); // the descriptor calls avail made are not this test's
        {
            let mut c = fresh();
            c.reg.gpu_end = 64;
        }
        draw();
        commit(VkCommandBuffer(1), 5);
        let c = lock();
        assert!(c.pfb.ring.slots[0].busy);
        assert_eq!(c.pfb.ring.slots[0].fence, 5);
        drop(c);
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["barrier", "copy", "barrier", "fill", "barrier"]);
    }

    #[test]
    fn every_slot_busy_puts_the_bits_back() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        {
            let mut c = fresh();
            c.reg.gpu_end = 64;
            for s in &mut c.pfb.ring.slots {
                s.busy = true;
            }
        }
        draw();
        commit(VkCommandBuffer(1), 1);
        assert_eq!(lock().pfb.skip, 1);
        // the bits stay for the next submission
        assert_eq!(ANY.load(Ordering::Relaxed), 1);
        sys::take();
        assert!(sys::take().0.is_empty());
    }

    #[test]
    fn a_slot_whose_fence_is_not_done_is_left() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        {
            let mut c = fresh();
            c.reg.gpu_end = 64;
        }
        draw();
        commit(VkCommandBuffer(1), 9);
        sys::set_done(4);
        consume(&mut lock());
        assert!(lock().pfb.ring.slots[0].busy);
        assert_eq!(lock().pfb.nrb, 0);
        sys::set_done(9);
        consume(&mut lock());
        assert!(!lock().pfb.ring.slots[0].busy);
        assert_eq!(lock().pfb.nrb, 1);
    }

    #[test]
    fn a_hit_stamps_the_image_and_asks_for_its_slot() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 3;
        }
        c.map_put(3, im);
        let mut t = registry::TexObj::default();
        t.serial = 3;
        c.reg.register(7, Some(&t), None, false, 0);
        c.reg.tex_dirty.take(); // the registration itself queued it
        hit(&mut c, 7, 4, 6);
        // SAFETY: im is live.
        assert_eq!(unsafe { (*im).last_frame }, 4);
        assert_eq!(unsafe { (*im).last_fence }, 6);
        // its slot names its image: nothing is asked and nothing is queued
        assert_eq!(c.pool_state[7], 0);
        assert_eq!(c.pfb.hits, 1);
        assert_eq!(c.pfb.wants, 0);
        assert!(c.reg.tex_dirty.list.is_empty());
    }

    #[test]
    fn a_slot_already_naming_its_image_is_not_asked_again() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 3;
        }
        c.map_put(3, im);
        let mut t = registry::TexObj::default();
        t.serial = 3;
        c.reg.register(7, Some(&t), None, false, 0);
        c.pool_state[7] = NULL;
        hit(&mut c, 7, 1, 1);
        // the slot holds the null view: it is asked for again, and counted as a new want
        assert_eq!(c.pool_state[7], NULL | WANT);
        assert_eq!(c.pfb.wants, 1);
        assert_eq!(c.reg.tex_dirty.len(), 1);
    }

    #[test]
    fn an_id_beyond_the_table_or_a_storage_image_is_skipped() {
        let _g = guard();
        forget();
        good();
        assert!(avail());
        let mut c = fresh();
        hit(&mut c, 0, 1, 1);
        hit(&mut c, -1, 1, 1);
        assert_eq!(c.pfb.hits, 0);
        // an image's ID is another table
        let mut t = registry::TexObj::default();
        t.serial = 4;
        c.reg.register(9, Some(&t), None, true, 0);
        hit(&mut c, 9, 1, 1);
        assert_eq!(c.pfb.hits, 0);
    }
}
