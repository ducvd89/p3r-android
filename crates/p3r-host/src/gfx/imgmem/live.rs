//! Image memory: small images share 64 MiB blocks instead of a VkDeviceMemory each. An image under
//! [`IMEM_MAX`] whose memory requirements neither require nor prefer a dedicated allocation takes
//! space in a block of its memory type, exactly the units its size needs at its alignment; larger
//! images, the ones the driver wants dedicated and an image whose block could not be allocated keep a
//! dedicated allocation. Only optimal-tiling images live in the blocks, so bufferImageGranularity does
//! not apply between them. A block with no image left is freed, except one empty block a memory type
//! keeps for the next images.

use super::{extents, family, zshare};
use crate::cstr;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v, Imem};
use crate::vred_once;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::*};

const UNIT: u64 = 256;
const BLOCK: u64 = 64 << 20;
/// Images of at least this many bytes keep their own allocation.
const IMEM_MAX: u64 = 4 << 20;
const MIB: f64 = 1048576.0;

/// One 64 MiB block of one memory type. The C's `next` link is the order of [`State::blocks`]: a new
/// block goes to the front and the first block with room is taken.
struct Block {
    dm: VkDeviceMemory,
    free: extents::Extents,
}

/// Blocks, images in blocks (count, units' bytes, the images' own sizes), dedicated allocations
/// (count, bytes), blocks freed, block allocations that failed.
#[derive(Default)]
struct Stats {
    blocks: u64,
    runs: u64,
    run_bytes: u64,
    req_bytes: u64,
    ded: u64,
    ded_bytes: u64,
    freed: u64,
    fail: u64,
}

struct State {
    blocks: [Vec<Box<Block>>; VK_MAX_MEMORY_TYPES as usize],
    s: Stats,
    z: zshare::Table,
    f: family::Heaps,
    /// Images bound to a family allocation they did not make, and the bytes they would have taken.
    fam_images: u64,
    fam_saved: u64,
    /// Allocations zeroed whole, and images cleared over their own extent.
    fam_zeroed: u64,
    fam_own: u64,
}

const EMPTY: Vec<Box<Block>> = Vec::new();

static ST: Mutex<State> = Mutex::new(State {
    blocks: [EMPTY; VK_MAX_MEMORY_TYPES as usize],
    s: Stats { blocks: 0, runs: 0, run_bytes: 0, req_bytes: 0, ded: 0, ded_bytes: 0, freed: 0, fail: 0 },
    z: zshare::Table::new(),
    f: family::Heaps::new(),
    fam_images: 0,
    fam_saved: 0,
    fam_zeroed: 0,
    fam_own: 0,
});

/// The bytes of the zero-shared and family allocations, for the log line that reads them without the
/// lock while another thread may change the tables. Updated under the lock.
static ZBYTES: AtomicU64 = AtomicU64::new(0);

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

/// After a table changed under the lock.
fn sync_zbytes(st: &State) {
    ZBYTES.store(st.z.stats().bytes.wrapping_add(st.f.bytes()), Relaxed);
}

/// Whether the driver has `vkGetImageMemoryRequirements2`, which the dedicated-allocation checks need.
fn has_req2() -> bool {
    // SAFETY: the table is written once by vka_dev, before any thread that uses the device runs.
    unsafe { (*addr_of!(vka::vk)).vkGetImageMemoryRequirements2 }.is_some()
}

/// The dedicated requirements of an image, as the C asks them.
fn dedicated_reqs(img: VkImage) -> VkMemoryDedicatedRequirements {
    let mut dr = VkMemoryDedicatedRequirements::default();
    let mut r2 = VkMemoryRequirements2 { pNext: (&raw mut dr).cast(), ..Default::default() };
    let ri = VkImageMemoryRequirementsInfo2 { image: img, ..Default::default() };
    // SAFETY: the structs outlive the call and the driver writes through pNext.
    unsafe { vka::vkGetImageMemoryRequirements2(dev(), &ri, &mut r2) };
    dr
}

/// The device.
fn dev() -> VkDevice {
    // SAFETY: the device is up before any thread that uses the image memory runs.
    unsafe { v().dev }
}

/// The image's memory fits a block, or it takes a dedicated allocation.
fn sharable(img: VkImage, mtype: u32, mr: &VkMemoryRequirements) -> bool {
    // SAFETY: as above.
    if mr.size >= IMEM_MAX || mr.alignment > IMEM_MAX || mtype >= VK_MAX_MEMORY_TYPES || BLOCK > unsafe { v().max_alloc } || !has_req2() {
        return false;
    }
    let dr = dedicated_reqs(img);
    dr.prefersDedicatedAllocation == 0 && dr.requiresDedicatedAllocation == 0
}

/// As before: one allocation for the image.
fn dedicated(img: VkImage, mtype: u32, mr: &VkMemoryRequirements, m: *mut Imem) -> VkResult {
    let mut dai = VkMemoryDedicatedAllocateInfo { image: img, ..Default::default() };
    let ai = VkMemoryAllocateInfo { pNext: (&raw mut dai).cast(), allocationSize: mr.size, memoryTypeIndex: mtype, ..Default::default() };
    let mut dm = VkDeviceMemory::NULL;
    // SAFETY: the caller's m, and the structs outlive the calls.
    let r = unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut dm) };
    if r != VK_SUCCESS {
        unsafe { (*m).dm = VkDeviceMemory::NULL };
        return r;
    }
    // SAFETY: as above.
    let r = unsafe { vka::vkBindImageMemory(dev(), img, dm, 0) };
    if r != VK_SUCCESS {
        unsafe { vka::vkFreeMemory(dev(), dm, null()) };
        unsafe { (*m).dm = VkDeviceMemory::NULL };
        return r;
    }
    unsafe { (*m).dm = dm };
    unsafe { (*m).size = mr.size };
    let mut st = lock();
    st.s.ded = st.s.ded.wrapping_add(1);
    st.s.ded_bytes = st.s.ded_bytes.wrapping_add(mr.size);
    VK_SUCCESS
}

/// `n` units of a block (the caller holds the lock): whether they fitted.
fn take(b: &mut Box<Block>, n: u32, al: u32, mr: &VkMemoryRequirements, m: *mut Imem, s: &mut Stats) -> bool {
    let Some(u) = b.free.alloc(n, al) else { return false };
    s.runs = s.runs.wrapping_add(1);
    s.run_bytes = s.run_bytes.wrapping_add((n as u64).wrapping_mul(UNIT));
    s.req_bytes = s.req_bytes.wrapping_add(mr.size);
    // SAFETY: the caller's m.
    let m = unsafe { &mut *m };
    m.dm = b.dm;
    m.off = (u as u64) * UNIT;
    // The block's address, which stays the same while its Box moves inside the Vec.
    m.blk = (&raw const **b) as *mut c_void;
    m.units = n;
    m.size = mr.size;
    true
}

/// The first block of the memory type with room for `n` units at `al`.
fn first_fit(
    blocks: &mut [Vec<Box<Block>>; VK_MAX_MEMORY_TYPES as usize],
    s: &mut Stats,
    mtype: usize,
    n: u32,
    al: u32,
    mr: &VkMemoryRequirements,
    m: *mut Imem,
) -> bool {
    for i in 0..blocks[mtype].len() {
        if take(&mut blocks[mtype][i], n, al, mr, m, s) {
            return true;
        }
    }
    false
}

/// The image's memory (mtype: the memory type the caller picked from mr's memoryTypeBits): space in a
/// block, or a dedicated allocation as before; bound to the image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_bind(img: VkImage, mtype: u32, mr: *const VkMemoryRequirements, m: *mut Imem) -> VkResult {
    // SAFETY: the caller's m and mr.
    unsafe {
        m.write(Imem::EMPTY);
    }
    let mr = unsafe { &*mr };
    if !sharable(img, mtype, mr) {
        return dedicated(img, mtype, mr, m);
    }
    let n = ((mr.size + UNIT - 1) / UNIT) as u32;
    let al = if mr.alignment > UNIT { (mr.alignment / UNIT) as u32 } else { 1 };
    if al & al.wrapping_sub(1) != 0 {
        return dedicated(img, mtype, mr, m); // (Vulkan alignments are powers of two)
    }
    let ty = mtype as usize;
    let mut got = {
        let mut st = lock();
        let State { blocks, s, .. } = &mut *st;
        first_fit(blocks, s, ty, n, al, mr, m)
    };
    if !got {
        // A new block, allocated without the lock; another thread may have added one meanwhile, which
        // is tried first.
        let mut nb = Some(Box::new(Block { dm: VkDeviceMemory::NULL, free: extents::Extents::new((BLOCK / UNIT) as u32) }));
        let ai = VkMemoryAllocateInfo { allocationSize: BLOCK, memoryTypeIndex: mtype, ..Default::default() };
        let ok = unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut nb.as_mut().unwrap().dm) } == VK_SUCCESS;
        if !ok {
            nb.as_mut().unwrap().dm = VkDeviceMemory::NULL;
        }
        {
            let mut st = lock();
            let State { blocks, s, .. } = &mut *st;
            got = first_fit(blocks, s, ty, n, al, mr, m);
            if !got && ok {
                blocks[ty].insert(0, nb.take().unwrap());
                s.blocks = s.blocks.wrapping_add(1);
                let b = &mut blocks[ty][0];
                got = take(b, n, al, mr, m, s);
            }
            if !ok {
                s.fail = s.fail.wrapping_add(1);
            }
        }
        // Not needed (another thread's block had room) or not allocated.
        if let Some(b) = nb {
            if b.dm != VkDeviceMemory::NULL {
                unsafe { vka::vkFreeMemory(dev(), b.dm, null()) };
            }
        }
        if !got {
            return dedicated(img, mtype, mr, m); // the block could not be allocated: this image as before
        }
    }
    // SAFETY: the caller's m.
    let (dm, off) = unsafe { ((*m).dm, (*m).off) };
    let r = unsafe { vka::vkBindImageMemory(dev(), img, dm, off) };
    if r != VK_SUCCESS {
        unsafe { vka_imem_free(m) };
        return r;
    }
    VK_SUCCESS
}

/// Zero-shared memory: the image is bound at offset 0 of the allocation its key names, made (size
/// mr.size, mtype) at the key's first image. *fresh: 1 when this call made it. An image the driver
/// requires a dedicated allocation for is refused: a dedicated allocation names one image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_bind_zero(
    img: VkImage,
    mtype: u32,
    mr: *const VkMemoryRequirements,
    key: *const c_void,
    klen: u32,
    m: *mut Imem,
    fresh: *mut c_int,
) -> VkResult {
    // SAFETY: the caller's m, mr, key and fresh.
    unsafe {
        m.write(Imem::EMPTY);
        *fresh = 0;
    }
    let mr = unsafe { &*mr };
    if klen as usize > zshare::KEY {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    let key = unsafe { std::slice::from_raw_parts(key.cast::<u8>(), klen as usize) };
    if has_req2() && dedicated_reqs(img).requiresDedicatedAllocation != 0 {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    let mut dm = {
        let mut st = lock();
        st.z.take(key).map_or(VkDeviceMemory::NULL, VkDeviceMemory)
    };
    if dm == VkDeviceMemory::NULL {
        // The key's first image: its allocation (the caller holds vka_tex.c's table lock, so no other
        // image of the key comes meanwhile).
        let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: mtype, ..Default::default() };
        let mut made = VkDeviceMemory::NULL;
        let r = unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut made) };
        if r != VK_SUCCESS {
            return r;
        }
        let r = unsafe { vka::vkBindImageMemory(dev(), img, made, 0) };
        if r != VK_SUCCESS {
            unsafe { vka::vkFreeMemory(dev(), made, null()) };
            return r;
        }
        let mut st = lock();
        let added = st.z.add(key, made.0, mr.size);
        sync_zbytes(&st);
        if !added {
            // No room in the table: the allocation is this image's own (size 0: freed outside the stats).
            unsafe { (*m).dm = made };
            return VK_SUCCESS;
        }
        unsafe { *fresh = 1 };
        dm = made;
    } else {
        let r = unsafe { vka::vkBindImageMemory(dev(), img, dm, 0) };
        if r != VK_SUCCESS {
            let mut st = lock();
            st.z.release(dm.0); // (not the last: the entry's other images hold it)
            sync_zbytes(&st);
            return r;
        }
    }
    // SAFETY: the caller's m.
    let m = unsafe { &mut *m };
    m.dm = dm;
    m.size = mr.size;
    m.mark_z();
    VK_SUCCESS
}

/// Image families: the image is bound at offset 0 of an allocation of its family key that holds
/// mr.size bytes, or of a new one of cap bytes. *fresh: 1 when this call made it; *grew: the bytes
/// this call allocated. The allocation is zeroed whole at the first use of any of its images, through
/// a buffer over it made here. An image the driver requires a dedicated allocation for is refused, as
/// for zero-shared memory, and so is one whose key has no room in the table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_bind_fam(
    img: VkImage,
    mtype: u32,
    mr: *const VkMemoryRequirements,
    cap: u64,
    key: *const c_void,
    klen: u32,
    m: *mut Imem,
    fresh: *mut c_int,
    grew: *mut u64,
) -> VkResult {
    // SAFETY: the caller's m, mr, key, fresh and grew.
    unsafe {
        m.write(Imem::EMPTY);
        *fresh = 0;
        *grew = 0;
    }
    let mr = unsafe { &*mr };
    if klen as usize > family::KEY {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    let key = unsafe { std::slice::from_raw_parts(key.cast::<u8>(), klen as usize) };
    if has_req2() && dedicated_reqs(img).requiresDedicatedAllocation != 0 {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    let mut dm;
    let plan = {
        let mut st = lock();
        let p = st.f.plan(key, mr.size, cap);
        dm = match p {
            family::Plan::Join(i) => VkDeviceMemory(st.f.heaps()[i].h),
            _ => VkDeviceMemory::NULL,
        };
        p
    };
    if let family::Plan::Full = plan {
        return VK_ERROR_FEATURE_NOT_PRESENT; // (the image's own memory, as before)
    }
    match plan {
        family::Plan::New(size) => {
            // The family's first image, or larger than its allocations.
            let ai = VkMemoryAllocateInfo { allocationSize: size, memoryTypeIndex: mtype, ..Default::default() };
            let mut made = VkDeviceMemory::NULL;
            let r = unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut made) };
            if r != VK_SUCCESS {
                return r;
            }
            let r = unsafe { vka::vkBindImageMemory(dev(), img, made, 0) };
            if r != VK_SUCCESS {
                unsafe { vka::vkFreeMemory(dev(), made, null()) };
                return r;
            }
            // The buffer the allocation is zeroed through at its first use (none: each image is
            // cleared over its own extent where it reaches past the bytes cleared).
            let mut zb = VkBuffer::NULL;
            let bsize = size & !3;
            if bsize != 0 {
                let bi = VkBufferCreateInfo { size: bsize, usage: VK_BUFFER_USAGE_TRANSFER_DST_BIT, sharingMode: VK_SHARING_MODE_EXCLUSIVE, ..Default::default() };
                if unsafe { vka::vkCreateBuffer(dev(), &bi, null(), &mut zb) } == VK_SUCCESS {
                    let mut br = VkMemoryRequirements::default();
                    unsafe { vka::vkGetBufferMemoryRequirements(dev(), zb, &mut br) };
                    if br.memoryTypeBits >> mtype & 1 == 0 || br.size > size || unsafe { vka::vkBindBufferMemory(dev(), zb, made, 0) } != VK_SUCCESS {
                        unsafe { vka::vkDestroyBuffer(dev(), zb, null()) };
                        zb = VkBuffer::NULL;
                    }
                } else {
                    zb = VkBuffer::NULL;
                }
            }
            let mut st = lock();
            let k = st.f.add(key, made.0, size);
            if let Some(i) = k {
                st.f.set_zb(i, zb.0);
            } else {
                // (cannot happen: the plan saw room) the allocation is this image's own, counted as dedicated
                st.s.ded = st.s.ded.wrapping_add(1);
                st.s.ded_bytes = st.s.ded_bytes.wrapping_add(size);
            }
            sync_zbytes(&st);
            drop(st);
            unsafe { *grew = size };
            if k.is_none() {
                if zb != VkBuffer::NULL {
                    unsafe { vka::vkDestroyBuffer(dev(), zb, null()) };
                }
                let m = unsafe { &mut *m };
                m.dm = made;
                m.size = size;
                return VK_SUCCESS;
            }
            unsafe { *fresh = 1 };
            dm = made;
        }
        family::Plan::Join(_) => {
            let r = unsafe { vka::vkBindImageMemory(dev(), img, dm, 0) };
            if r != VK_SUCCESS {
                let mut st = lock();
                st.f.bind_fail(dm.0);
                sync_zbytes(&st);
                return r;
            }
            let mut st = lock();
            st.fam_images = st.fam_images.wrapping_add(1);
            st.fam_saved = st.fam_saved.wrapping_add(mr.size);
        }
        family::Plan::Full => return VK_ERROR_FEATURE_NOT_PRESENT,
    }
    // SAFETY: the caller's m.
    let m = unsafe { &mut *m };
    m.dm = dm;
    m.size = mr.size;
    m.mark_fam();
    VK_SUCCESS
}

/// A family image's first use: [`family::Use::All`] with the buffer and bytes to zero (the whole
/// allocation), [`family::Use::Own`] or [`family::Use::Keep`]. The numbers are the C's VKIF_USE_*.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_fam_use(m: *const Imem, zb: *mut VkBuffer, zn: *mut u64) -> c_int {
    // SAFETY: the caller's m, zb and zn.
    unsafe {
        *zb = VkBuffer::NULL;
        *zn = 0;
    }
    let m = unsafe { &*m };
    let mut st = lock();
    let i = st.f.find(m.dm.0);
    let b = i.map_or(0, |i| st.f.heaps()[i].zb);
    let u = st.f.use_(m.dm.0, m.size, b != 0);
    if u == family::Use::All {
        // SAFETY: the caller's zb and zn.
        unsafe {
            *zb = VkBuffer(b);
            *zn = st.f.heaps()[i.unwrap()].size & !3;
        }
        st.fam_zeroed = st.fam_zeroed.wrapping_add(1);
    } else if u == family::Use::Own {
        st.fam_own = st.fam_own.wrapping_add(1);
    }
    u as c_int
}

/// Bytes of the zero-shared and family allocations (each counted once, not by its images).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_zbytes() -> u64 {
    let st = lock();
    st.z.stats().bytes.wrapping_add(st.f.bytes())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_zbytes_nolock() -> u64 {
    ZBYTES.load(Relaxed)
}

/// A zero-shared image got memory of its own: counted for the stats line.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_zowned() {
    lock().z.note_own();
}

/// The memory back (after vkDestroyImage of the image bound to it, once the GPU is done with it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_free(m: *mut Imem) {
    // SAFETY: the caller's m.
    let m = unsafe { &mut *m };
    if m.dm == VkDeviceMemory::NULL {
        return;
    }
    if m.fam() {
        let (last, zb) = {
            let mut st = lock();
            let r = st.f.release(m.dm.0);
            sync_zbytes(&st);
            match r {
                family::Release::Last { zb } => (1, zb),
                family::Release::Held => (0, 0),
                family::Release::Unknown => (-1, 0),
            }
        };
        if last < 0 {
            vred_once!("family image memory given back twice or never taken (left as it is)");
        }
        if last == 1 {
            if zb != 0 {
                unsafe { vka::vkDestroyBuffer(dev(), VkBuffer(zb), null()) };
            }
            unsafe { vka::vkFreeMemory(dev(), m.dm, null()) };
        }
        *m = Imem::EMPTY;
        return;
    }
    if m.z() {
        let last = {
            let mut st = lock();
            let r = st.z.release(m.dm.0);
            sync_zbytes(&st);
            match r {
                zshare::Release::Last => 1,
                zshare::Release::Held => 0,
                zshare::Release::Unknown => -1,
            }
        };
        if last < 0 {
            vred_once!("zero-shared image memory given back twice or never taken (left as it is)");
        }
        if last == 1 {
            unsafe { vka::vkFreeMemory(dev(), m.dm, null()) };
        }
        *m = Imem::EMPTY;
        return;
    }
    if m.blk.is_null() {
        unsafe { vka::vkFreeMemory(dev(), m.dm, null()) };
        if m.size != 0 {
            // (size 0: an allocation made elsewhere, gfx/framegen)
            let mut st = lock();
            st.s.ded = st.s.ded.wrapping_sub(1);
            st.s.ded_bytes = st.s.ded_bytes.wrapping_sub(m.size);
        }
        *m = Imem::EMPTY;
        return;
    }
    // The block is named by m.blk and never read through: two threads may free images of it at once,
    // and its Box moves inside the Vec.
    let mut gone: Option<Box<Block>> = None;
    {
        let mut st = lock();
        let State { blocks, s, .. } = &mut *st;
        let pos = (0..blocks.len()).find_map(|ty| blocks[ty].iter().position(|x| (&raw const **x).cast::<c_void>() == m.blk).map(|p| (ty, p)));
        match pos {
            Some((ty, p)) => {
                let b = &mut blocks[ty][p];
                let fr = b.free.free((m.off / UNIT) as u32, m.units);
                if fr.is_err() {
                    vred_once!("image memory block: units {}+{} given back twice or never given (left as they are)", m.off / UNIT, m.units);
                }
                if fr.is_ok() {
                    s.runs = s.runs.wrapping_sub(1); // a bad free was never a run
                    s.run_bytes = s.run_bytes.wrapping_sub((m.units as u64).wrapping_mul(UNIT));
                    s.req_bytes = s.req_bytes.wrapping_sub(m.size);
                }
                if b.free.is_empty() {
                    // Freed unless it is the memory type's only empty block.
                    let empties = blocks[ty].iter().filter(|x| x.free.is_empty()).count();
                    if empties > 1 {
                        gone = Some(blocks[ty].remove(p));
                        s.blocks = s.blocks.wrapping_sub(1);
                        s.freed = s.freed.wrapping_add(1);
                    }
                }
            }
            // No block has that address: memory given back after its block went, where the C reads
            // freed memory.
            None => vred_once!("image memory block: units {}+{} given back twice or never given (left as they are)", m.off / UNIT, m.units),
        }
    }
    if let Some(b) = gone {
        unsafe { vka::vkFreeMemory(dev(), b.dm, null()) };
    }
    *m = Imem::EMPTY;
}

/// For the stats line: the blocks, the bytes the images in them take, what rounding to units and the
/// blocks' free space leave unused, the dedicated allocations.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_stats(o: *mut c_char, n: usize) {
    // SAFETY: the caller's buffer of n bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(o.cast::<u8>(), n) };
    let st = lock();
    let head = format!(
        "image memory: {} blocks ({:.0} MiB, {} freed), used {:.1} MiB by {} images (wasted {:.2} MiB rounding to units, {:.1} MiB free in blocks), {} dedicated ({:.0} MiB)",
        st.s.blocks,
        st.s.blocks as f64 * BLOCK as f64 / MIB,
        st.s.freed,
        st.s.req_bytes as f64 / MIB,
        st.s.runs,
        st.s.run_bytes.wrapping_sub(st.s.req_bytes) as f64 / MIB,
        (st.s.blocks as f64 * BLOCK as f64 - st.s.run_bytes as f64) / MIB,
        st.s.ded,
        st.s.ded_bytes as f64 / MIB
    );
    let mut at = 0;
    put(out, &mut at, head.as_bytes());
    if st.s.fail != 0 {
        put(out, &mut at, format!("; {} block allocations failed (those images dedicated)", st.s.fail).as_bytes());
    }
    if st.z.made() != 0 {
        let s = st.z.stats();
        put(
            out,
            &mut at,
            format!("; zero-shared: {} images in {} allocations ({:.0} MiB, {:.0} MiB saved), {} made their own", s.images, s.allocs, s.bytes as f64 / MIB, s.saved as f64 / MIB, st.z.owned()).as_bytes(),
        );
    }
    if !st.f.heaps().is_empty() || st.fam_images != 0 {
        put(
            out,
            &mut at,
            format!("; image families: {} allocations ({:.0} MiB), {} images bound to one they did not make ({:.0} MiB they would have taken), {} allocations zeroed whole, {} images cleared over their own extent",
                    st.f.heaps().len(), st.f.bytes() as f64 / MIB, st.fam_images, st.fam_saved as f64 / MIB, st.fam_zeroed, st.fam_own)
                .as_bytes(),
        );
    }
}

/// VkDeviceMemory objects the images hold (blocks + dedicated).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_imem_allocations() -> u64 {
    let st = lock();
    st.s.blocks
        .wrapping_add(st.s.ded)
        .wrapping_add(st.z.stats().allocs)
        .wrapping_add(st.f.heaps().len() as u64)
}

/// `snprintf(o + at, n - at, s)`: cut to fit, always ended with 0.
fn put(out: &mut [u8], at: &mut usize, s: &[u8]) {
    cstr::put(&mut out[*at..], s);
    if !out.is_empty() {
        *at += s.len().min(out.len() - 1 - *at);
    }
}