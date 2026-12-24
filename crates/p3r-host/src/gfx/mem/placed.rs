//! Placing and giving back (`vka_mem.c`, "Placing and giving back", and `compact`).
//!
//! A pool becomes placed memory when the GPU is first given an address in it: its pages are swapped for
//! one `VkDeviceMemory` of the guest type mapped placed over the range, and the range turns into
//! anonymous memory when the last pool that names it is finalized.
//!
//! Locks, in the order they are taken: the host's map lock, then `PL`, then the table's lock, then
//! `PEND`'s. Nothing here logs under the table's lock. The table's lock is never held across a Vulkan
//! call, a copy, a wait or a swap.

use std::ffi::{c_int, c_void};
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::pend::Pending;
use super::prot::Run;
use super::segs::{self, Gap, Seg, Segs};
use super::swap;
use super::{held_log, sys, Range};
use crate::gfx::device::probe::{fd_create, FdMem};
use crate::gfx::vk::*;
use crate::gfx::vka;
use crate::{mred, vred, vlog};

/// `g_pl`: table changes and placements, one at a time. What only its holder touches.
pub struct Placing {
    pf_ns: u64,
    pf_bytes: u64,
    pf_nlog: u64,
    pf_refused: i32,
    /// The time in `pend_wait`, as the C counts it in its thread's own (`t_pend_ns`).
    pend_ns: u64,
    /// The bytes placed so far, as the C counts them in its thread's own (`t_place_bytes`).
    placed_bytes: u64,
    /// The placed total the last line was made at (`g_placed_logged`).
    logged: u64,
}

pub static PL: Mutex<Placing> =
    Mutex::new(Placing { pf_ns: 0, pf_bytes: 0, pf_nlog: 0, pf_refused: 0, pend_ns: 0, placed_bytes: 0, logged: 0 });
/// The table of placed segments.
pub static SEGS: Segs = Segs::new();
/// The give-backs that have not ended.
pub static PEND: Pending = Pending::new();
/// Bumped whenever a segment's buffer is destroyed: views made over segment buffers are made again.
/// vka.h's `vka_seg_gen`, which `gfx/tbuf` reads by name.
#[unsafe(no_mangle)]
pub static vka_seg_gen: AtomicU32 = AtomicU32::new(0);
/// The step of the placed-total line.
pub const STEP: u64 = 256 << 20;
/// The time in placements, the bytes and the count of them, and the time in give-backs.
pub static PLACE_NS: AtomicU64 = AtomicU64::new(0);
pub static PLACE_BYTES: AtomicU64 = AtomicU64::new(0);
pub static PLACE_N: AtomicU64 = AtomicU64::new(0);
pub static GIVE_NS: AtomicU64 = AtomicU64::new(0);

/// The segment holding `addr`, from this thread's cache.
pub fn addr(addr: u64, len: u64) -> Option<(u64, u64, u64)> {
    // SAFETY: the cache is this thread's, and `SEGS` outlives it.
    let c = unsafe { &mut *segs::cache_of() };
    SEGS.addr(c, addr, len)
}

const PROT_READ: i32 = super::prot::READ;
const PROT_WRITE: i32 = super::prot::WRITE;
const MAP_PRIVATE: i32 = libc::MAP_PRIVATE;
const MAP_ANONYMOUS: i32 = libc::MAP_ANONYMOUS;
const MAP_SHARED: i32 = libc::MAP_SHARED;
const MAP_FIXED: i32 = libc::MAP_FIXED;
const MREMAP_MAYMOVE: i32 = 0x01;
const MREMAP_FIXED: i32 = 0x02;
/// One segment's runs, as `vkm_prot_runs` takes them.
const MAXRUN: usize = 64;

/// [`PL`], as the pools take it.
pub fn lock() -> MutexGuard<'static, Placing> {
    PL.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" {
    /// vka.h: the bytes placed grew, and its log line outside the table's lock.
    fn vka_mem_grew(bytes: u64);
    /// vka_dev.c: a GPU hang was declared, nothing more is submitted.
    fn vka_hung() -> c_int;
    /// vka_dev.c: how long a fence may make no progress before it is a hang.
    fn vka_hang_ns() -> u64;
    /// vka_fence.c: the last fence reserved, its submission may still be recording.
    fn vka_fence_last() -> u64;
    /// plat.h: names an anonymous map of the guest block, so that it merges with its neighbours.
    fn plat_mem_name_guest(p: *mut c_void, n: usize);
    /// nvn_dirty.c: the dirty tracker's hold over a range.
    fn nvn_dirty_hold(addr: *const c_void, len: usize);
    fn nvn_dirty_unhold();
    /// vka_fence.c: waits for a fence, 1 when it was reached.
    fn vka_wait_done(fence: u64, timeout_ns: u64) -> c_int;
}

// ---- the pieces of a placement ----

/// A buffer of `n` bytes the placed memory can be bound to.
fn seg_buffer(n: u64) -> VkBuffer {
    let d = unsafe { vka::v() };
    let bi = VkBufferCreateInfo {
        size: n,
        usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT
            | VK_BUFFER_USAGE_TRANSFER_DST_BIT
            | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
            | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
            | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
            | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
            | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT
            | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
            | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
            | if d.bda != 0 { VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT } else { 0 },
        ..Default::default()
    };
    let mut b = VkBuffer::NULL;
    // SAFETY: the device is up and `bi` is complete.
    if unsafe { vka::vkCreateBuffer(d.dev, &bi, null(), &mut b) } != VK_SUCCESS {
        return VkBuffer::NULL;
    }
    b
}

/// Takes the CPU map of a placed memory down, keeping the range reserved when the driver does.
fn unmap_placed(mem: VkDeviceMemory) {
    let d = unsafe { vka::v() };
    let ui = VkMemoryUnmapInfoKHR {
        flags: if d.unmap_reserve != 0 { VK_MEMORY_UNMAP_RESERVE_BIT_EXT } else { 0 },
        memory: mem,
        ..Default::default()
    };
    // SAFETY: the memory is this library's and is mapped.
    unsafe { vka::vkUnmapMemory2KHR(d.dev, &ui) };
}

/// The readable runs of `[lo, ...)` into `to`; the rest zero.
fn copy_readable(to: *mut u8, lo: u64, r: &[Run]) {
    for x in r {
        let d = unsafe { to.add((x.lo - lo) as usize) };
        let k = (x.hi - x.lo) as usize;
        // SAFETY: the runs lie in `[lo, hi)` and do not overlap, so `to` has room for each.
        unsafe {
            if x.prot >= 0 && x.prot & PROT_READ != 0 {
                std::ptr::copy_nonoverlapping(x.lo as *const u8, d, k);
            } else {
                std::ptr::write_bytes(d, 0, k);
            }
        }
    }
}

/// The protections of `[lo, hi)` and whether they are all known: `vkm_prot_runs` fills `pr` and answers
/// its count, which goes into `vkm_prot_known` and comes back changed (with none read, one read-write run
/// is made up). The slice is that many runs.
fn runs(lo: u64, hi: u64, pr: &mut [Run; MAXRUN]) -> (&[Run], bool) {
    // SAFETY: `pr` holds MAXRUN runs.
    let mut nr = unsafe { swap::vkm_prot_runs(lo as usize, hi as usize, pr.as_mut_ptr(), MAXRUN as c_int) };
    // SAFETY: `pr` holds `nr` runs, and `nr` is at most MAXRUN.
    let exact = unsafe { swap::vkm_prot_known(pr.as_mut_ptr(), &mut nr, lo as usize, hi as usize) } != 0;
    (&pr[..nr.max(0) as usize], exact)
}

/// Every page of a new placed map is faulted in at once, while the map is still one mapping. On refusal
/// the pages are touched one by one. No log line here: it runs inside the swap, with the tracker held.
fn prefault(p: &mut Placing, lo: u64, hi: u64) {
    const MADV_POPULATE_READ: i32 = 22;
    let t0 = sys::now_ns();
    // SAFETY: the range is placed memory this library mapped.
    if let Err(e) = unsafe { sys::madvise(lo as usize, (hi - lo) as usize, MADV_POPULATE_READ) } {
        p.pf_refused = if e != 0 { e } else { -1 };
        let mut a = lo;
        while a < hi {
            // SAFETY: the page is mapped.
            unsafe { std::ptr::read_volatile(a as *const u8) };
            a += 4096;
        }
    }
    p.pf_ns = p.pf_ns.wrapping_add(sys::now_ns().wrapping_sub(t0));
    p.pf_bytes += hi - lo;
    p.pf_nlog += 1;
}

/// The prefault's line, after the swap: a log line takes stderr's lock, which another thread may hold
/// while it waits for the tracker.
fn prefault_line(p: &mut Placing) {
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if p.pf_refused != 0 && SAID.fetch_add(1, Relaxed) == 0 {
        vlog!("placed memory: MADV_POPULATE_READ refused (errno {}): pages touched one by one", p.pf_refused);
    }
    if p.pf_nlog < 4 || p.pf_nlog & 255 == 0 {
        vlog!("placed memory: {:.1} MiB faulted in so far, {:.1} ms", p.pf_bytes as f64 / 1048576.0, p.pf_ns as f64 / 1e6);
    }
}

// ---- placing ----

/// What came of a placement.
pub enum Placed {
    /// Placed: the bytes it holds.
    Done(u64),
    /// The driver wants more than the range: that many bytes.
    Grow(u64),
    /// Failed: the range is as it was.
    Failed,
}

/// Place `[r)`, no segment overlapping it. The caller holds `PL`.
pub fn place(p: &mut Placing, r: Range) -> Placed {
    let (lo, hi) = (r.lo, r.hi);
    let n = hi - lo;
    let mut s = Seg { lo, hi, refs: 1, ..Seg::ZERO };
    let d = unsafe { vka::v() };
    let mut exported = FdMem::new();
    let buf;
    let mut mem = VkDeviceMemory::NULL;
    if d.fd_alias != 0 {
        // SAFETY: the device is up and `exported` is empty.
        // SAFETY: the table is filled before the device is made and nothing writes it after.
        let t = unsafe { &*addr_of!(vka::vk) };
        let vr = fd_create(t, d.pd, d.dev, &d.memp, n, d.bda, &mut exported);
        if vr != VK_SUCCESS {
            vred!("pool memory {lo:#x}+{n:#x}: exported allocation {vr}");
            return Placed::Failed;
        }
        buf = exported.buf;
        mem = exported.mem;
        s.fd_alias = true;
    } else {
        let b = seg_buffer(n);
        if b.is_null() {
            vred!("pool memory {lo:#x}+{n:#x}: vkCreateBuffer failed");
            return Placed::Failed;
        }
        buf = b;
        let mut mr = VkMemoryRequirements::default();
        // SAFETY: the buffer was just made on this device.
        unsafe { vka::vkGetBufferMemoryRequirements(d.dev, buf, &mut mr) };
        if d.guest_type == u32::MAX || mr.memoryTypeBits >> d.guest_type & 1 == 0 {
            vred!("pool memory {lo:#x}+{n:#x}: the buffer takes types {:#x}, not the guest type {}", mr.memoryTypeBits, d.guest_type);
            // SAFETY: the buffer is this library's and is bound to nothing.
            unsafe { vka::vkDestroyBuffer(d.dev, buf, null()) };
            return Placed::Failed;
        }
        if mr.size > n && d.placed_range == 0 {
            // a whole-memory map would cover bytes past the range
            // SAFETY: the buffer is this library's and is bound to nothing.
            unsafe { vka::vkDestroyBuffer(d.dev, buf, null()) };
            return Placed::Grow(mr.size);
        }
        let af = VkMemoryAllocateFlagsInfo { flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, ..Default::default() };
        let ai = VkMemoryAllocateInfo {
            pNext: (d.bda != 0).then(|| &af as *const VkMemoryAllocateFlagsInfo).unwrap_or(null()).cast(),
            allocationSize: mr.size,
            memoryTypeIndex: d.guest_type,
            ..Default::default()
        };
        // SAFETY: the device is up and `ai` is complete.
        let vr = unsafe { vka::vkAllocateMemory(d.dev, &ai, null(), &mut mem) };
        if vr != VK_SUCCESS {
            if n <= d.max_alloc as u64 || d.max_alloc == 0 {
                vred!("pool memory {lo:#x}+{n:#x}: vkAllocateMemory {vr} ({:.2} GiB placed so far)", SEGS.bytes() as f64 / 1073741824.0);
            }
            // SAFETY: the buffer is this library's and is bound to nothing.
            unsafe { vka::vkDestroyBuffer(d.dev, buf, null()) };
            return Placed::Failed;
        }
        // SAFETY: the memory was just allocated and the buffer is unbound.
        unsafe { vka::vkBindBufferMemory(d.dev, buf, mem, 0) };
    }
    s.buf = buf.0;
    s.mem = mem.0;
    // SAFETY: the range is guest memory and no segment covers it.
    unsafe { nvn_dirty_hold(lo as *const c_void, n as usize) };
    let mut pr = [Run { lo: 0, hi: 0, prot: -1 }; MAXRUN];
    let (runs, exact) = runs(lo, hi, &mut pr);
    let npr = runs.len() as c_int;
    // SAFETY: `who` is a 'static string.
    unsafe { swap::begin(lo as usize, hi as usize, c"place".as_ptr()) };
    // SAFETY: `runs` holds `npr` runs.
    unsafe { swap::vkm_prot_readonly(runs.as_ptr(), npr) };
    let mut p_map: *mut c_void = null_mut();
    let mut vr = VK_SUCCESS;
    let mut ok = if d.fd_alias != 0 {
        p_map = exported.mapped;
        !p_map.is_null()
    } else {
        // SAFETY: the memory is this library's.
        vr = unsafe { vka::vkMapMemory(d.dev, VkDeviceMemory(s.mem), 0, VK_WHOLE_SIZE, 0, &mut p_map) };
        vr == VK_SUCCESS && !p_map.is_null()
    };
    if ok {
        // SAFETY: the map covers the range and `runs` lies in it.
        copy_readable(p_map as *mut u8, lo, runs);
        if d.fd_alias != 0 {
            // SAFETY: the fd is the exported allocation's and the range is free.
            let q = unsafe { sys::mmap(lo as usize, n as usize, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, exported.fd, 0) };
            ok = q == Ok(lo as usize);
            vr = if ok { VK_SUCCESS } else { VK_ERROR_MEMORY_MAP_FAILED };
            if !ok {
                // SAFETY: `what` is a 'static string.
                unsafe { swap::hole_check(lo as usize, n as usize, false, c"exported pool memory".as_ptr()) };
                // SAFETY: the range is free.
                if unsafe { swap::sw_mmap_fixed(lo as usize, n as usize) } != usize::MAX {
                    // SAFETY: the map holds the bytes and the range is mapped.
                    unsafe { std::ptr::copy_nonoverlapping(p_map as *const u8, lo as *mut u8, n as usize) };
                }
            }
        } else {
            // SAFETY: the memory is mapped.
            unsafe { vka::vkUnmapMemory(d.dev, VkDeviceMemory(s.mem)) };
            let pi = VkMemoryMapPlacedInfoEXT { pPlacedAddress: lo as *mut c_void, ..Default::default() };
            let mi = VkMemoryMapInfoKHR {
                pNext: &pi as *const VkMemoryMapPlacedInfoEXT as *const c_void,
                flags: VK_MEMORY_MAP_PLACED_BIT_EXT,
                memory: VkDeviceMemory(s.mem),
                offset: 0,
                size: if d.placed_range != 0 { n } else { VK_WHOLE_SIZE },
                ..Default::default()
            };
            let mut q = null_mut();
            // SAFETY: the memory is unmapped and `mi` is complete.
            vr = unsafe { vka::vkMapMemory2KHR(d.dev, &mi, &mut q) };
            ok = vr == VK_SUCCESS && q == lo as *mut c_void;
            if !ok {
                // the range may be gone now: put anonymous pages back with the bytes, which the memory still holds
                if vr == VK_SUCCESS {
                    unmap_placed(VkDeviceMemory(s.mem));
                }
                // SAFETY: `what` is a 'static string.
                unsafe { swap::hole_check(lo as usize, n as usize, false, c"pool memory".as_ptr()) };
                // SAFETY: the range is free.
                if unsafe { swap::sw_mmap_fixed(lo as usize, n as usize) } != usize::MAX {
                    // SAFETY: the memory is unmapped.
                    if unsafe { vka::vkMapMemory(d.dev, VkDeviceMemory(s.mem), 0, VK_WHOLE_SIZE, 0, &mut p_map) } == VK_SUCCESS {
                        // SAFETY: the map holds the bytes and the range is mapped.
                        unsafe { std::ptr::copy_nonoverlapping(p_map as *const u8, lo as *mut u8, n as usize) };
                        // SAFETY: the memory was mapped above.
                        unsafe { vka::vkUnmapMemory(d.dev, VkDeviceMemory(s.mem)) };
                    }
                }
            }
        }
    }
    if exported.fd >= 0 {
        // SAFETY: an fd this struct owns.
        unsafe { libc::close(exported.fd) };
    }
    if ok {
        prefault(p, lo, hi); // before any mprotect splits the mapping
    }
    if !ok {
        for x in runs {
            if x.prot >= 0 {
                // SAFETY: the run lies in the range.
                unsafe { swap::sw_mprotect(x.lo as usize, (x.hi - x.lo) as usize, x.prot) };
            }
        }
    } else {
        // SAFETY: `runs` holds `npr` runs.
        unsafe { swap::vkm_prot_apply(runs.as_ptr(), npr) };
    }
    // SAFETY: the range is the one `swap::begin` took.
    unsafe { swap::end_ok(ok && exact) };
    swap::end();
    // SAFETY: held above.
    unsafe { nvn_dirty_unhold() };
    if ok {
        prefault_line(p);
    }
    if !ok {
        vred!("pool memory {lo:#x}+{n:#x}: placed map {vr} at {p_map:p}");
        if d.fd_alias != 0 {
            // SAFETY: the memory is this library's.
            unsafe { vka::vkUnmapMemory(d.dev, VkDeviceMemory(s.mem)) };
        }
        // SAFETY: both are this library's and are not used again.
        unsafe {
            vka::vkDestroyBuffer(d.dev, VkBuffer(s.buf), null());
            vka::vkFreeMemory(d.dev, VkDeviceMemory(s.mem), null());
        }
        return Placed::Failed;
    }
    if d.bda != 0 {
        let bai = VkBufferDeviceAddressInfo { buffer: VkBuffer(s.buf), ..Default::default() };
        // SAFETY: the buffer is bound to the memory.
        s.bda = unsafe { vka::vkGetBufferDeviceAddress(d.dev, &bai) };
    }
    SEGS.insert(s);
    p.placed_bytes = p.placed_bytes.wrapping_add(n);
    // SAFETY: the bytes placed grew by `n`.
    unsafe { vka_mem_grew(n) };
    Placed::Done(n)
}

// ---- giving back ----

/// A segment's Vulkan memory and buffer, freed once the GPU is past it.
fn seg_free(s: &Seg, waited: bool, fence: u64) {
    vka_seg_gen.fetch_add(1, Relaxed);
    let d = unsafe { vka::v() };
    if waited {
        if s.fd_alias {
            // SAFETY: the memory is this library's and is mapped.
            unsafe { vka::vkUnmapMemory(d.dev, VkDeviceMemory(s.mem)) };
        }
        // SAFETY: both are this library's and are not used again.
        unsafe {
            vka::vkDestroyBuffer(d.dev, VkBuffer(s.buf), null());
            vka::vkFreeMemory(d.dev, VkDeviceMemory(s.mem), null());
        }
        return;
    }
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if SAID.fetch_add(1, Relaxed) < 8 {
        mred!(
            "giving back pool memory {:#x}+{:#x}: the GPU is not known to be done with it (fence {fence}{}): its Vulkan memory is kept, not freed",
            s.lo,
            s.hi - s.lo,
            if unsafe { vka_hung() } != 0 { ", GPU hang" } else { " not reached in the hang time" }
        );
    }
}

/// A segment leaves the table: anonymous memory with its bytes and protection over its range. Called
/// WITHOUT `PL`.
///
/// The C maps fresh pages over the range and then copies the bytes in, so for that moment the range is
/// writable and empty and another thread reads zeros there and its writes are overwritten. It is done in
/// one step here: the fresh map elsewhere gets the non-zero pages, then the hole check runs, then an
/// `mremap` moves it over the range.
pub fn unplace(sp: &Seg) {
    let s = *sp;
    let n = s.hi - s.lo;
    let (lo, hi) = (s.lo, s.hi);
    let fence = unsafe { vka_fence_last() };
    let waited = unsafe { vka_wait_done(fence, vka_hang_ns()) } != 0 && unsafe { vka_hung() } == 0;
    // SAFETY: the range is guest memory.
    unsafe { nvn_dirty_hold(lo as *const c_void, n as usize) };
    held_log::hold();
    let mut pr = [Run { lo: 0, hi: 0, prot: -1 }; MAXRUN];
    let (runs, exact) = runs(lo, hi, &mut pr);
    let npr = runs.len() as c_int;
    let t0 = sys::now_ns();
    // SAFETY: `who` is a 'static string.
    unsafe { swap::begin(lo as usize, hi as usize, c"unplace".as_ptr()) };
    // SAFETY: `runs` holds `npr` runs.
    unsafe { swap::vkm_prot_readonly(runs.as_ptr(), npr) };
    // SAFETY: a fresh map of the size, nowhere in particular.
    let t = unsafe { sys::mmap(0, n as usize, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
    let t = t.unwrap_or(usize::MAX);
    // A page copied is a page committed, so only a page with a non-zero word is copied: the rest stays
    // uncommitted and the kernel gives it fresh zeros
    let mut nz = 0u64;
    if t != usize::MAX {
        for x in runs {
            if x.prot < 0 || x.prot & PROT_READ == 0 {
                continue;
            }
            let mut a = x.lo;
            while a < x.hi {
                // SAFETY: the page lies in the range and is readable.
                let mut some = false;
                for j in 0..512 {
                    // SAFETY: the page is mapped and 4096 bytes long.
                    some |= unsafe { *(a as *const u64).add(j) } != 0;
                }
                if some {
                    nz += 1;
                    // SAFETY: the run lies in the range and `t` holds the whole of it.
                    unsafe { std::ptr::copy_nonoverlapping(a as *const u8, (t + (a - lo) as usize) as *mut u8, 4096) };
                }
                a += 4096;
            }
        }
    }
    if !s.fd_alias {
        unmap_placed(VkDeviceMemory(s.mem)); // the exported alias is replaced below before its driver map is freed
    }
    if !s.fd_alias {
        seg_free(&s, waited, fence);
    }
    // From the driver's vkFreeMemory, which takes the range down, to the mremap below the guest range has
    // a hole, and another thread's mmap(NULL) could be given part of it. The hole check reserves the range
    // and says so when another mapping took part of it, which the mremap then replaces.
    if !s.fd_alias && t != usize::MAX {
        // SAFETY: `what` is a 'static string.
        unsafe { swap::hole_check(lo as usize, n as usize, waited, c"giving back pool memory".as_ptr()) };
    }
    let mut moved = t != usize::MAX;
    static NOBYTES: AtomicUsize = AtomicUsize::new(0);
    static NOMOVE: AtomicUsize = AtomicUsize::new(0);
    if t == usize::MAX {
        if NOBYTES.fetch_add(1, Relaxed) == 0 {
            mred!("giving back pool memory {lo:#x}+{n:#x}: no anonymous pages with its bytes: they are lost");
        }
        // SAFETY: the range is free.
        unsafe { swap::sw_mmap_fixed(lo as usize, n as usize) };
    } else {
        // SAFETY: the map is this library's and the range is free.
        match unsafe { sys::mremap(t, n as usize, n as usize, MREMAP_MAYMOVE | MREMAP_FIXED, lo as usize) } {
            Ok(_) => {
                // SAFETY: the pages are now at the range.
                unsafe { plat_mem_name_guest(lo as *mut c_void, n as usize) };
            }
            Err(_) => {
                moved = false;
                if NOMOVE.fetch_add(1, Relaxed) == 0 {
                    mred!("giving back pool memory {lo:#x}+{n:#x}: the map could not be moved over the range");
                }
                // SAFETY: the range is free.
                if unsafe { swap::sw_mmap_fixed(lo as usize, n as usize) } != usize::MAX {
                    // SAFETY: `t` holds the bytes and the range is mapped.
                    unsafe { std::ptr::copy_nonoverlapping(t as *const u8, lo as *mut u8, n as usize) };
                }
                // SAFETY: `t` was mapped above and is no longer needed.
                let _ = unsafe { sys::munmap(t, n as usize) };
            }
        }
    }
    if s.fd_alias {
        seg_free(&s, waited, fence);
    }
    for x in runs {
        if x.prot >= 0 && x.prot != PROT_READ | PROT_WRITE {
            // SAFETY: the run lies in the range.
            unsafe { swap::sw_mprotect(x.lo as usize, (x.hi - x.lo) as usize, x.prot) };
        }
    }
    // SAFETY: the range is the one `swap::begin` took.
    unsafe { swap::end_ok(moved && exact) };
    swap::end();
    // SAFETY: held above.
    unsafe { nvn_dirty_unhold() };
    held_log::release();
    static N: AtomicU64 = AtomicU64::new(0);
    static PG: AtomicU64 = AtomicU64::new(0);
    static NZ: AtomicU64 = AtomicU64::new(0);
    static NS: AtomicU64 = AtomicU64::new(0);
    let c = N.fetch_add(1, Relaxed) + 1;
    let pg = PG.fetch_add(n >> 12, Relaxed) + (n >> 12);
    let nz_t = NZ.fetch_add(nz, Relaxed) + nz;
    let dt = sys::now_ns().wrapping_sub(t0);
    let ns = NS.fetch_add(dt, Relaxed) + dt;
    if c <= 4 || c & 31 == 0 {
        vlog!(
            "placed memory: {c} give-backs: {:.1} MiB non-zero of {:.1} MiB ({:.0}% skipped), {:.0} ms",
            nz_t as f64 / 256.0,
            pg as f64 / 256.0,
            if pg != 0 { 100.0 * (pg - nz_t) as f64 / pg as f64 } else { 0.0 },
            ns as f64 / 1e6
        );
    }
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if SAID.fetch_add(1, Relaxed) < 4 {
        vlog!("pool memory {lo:#x}+{n:#x} given back as anonymous memory ({:.2} GiB placed)", SEGS.bytes() as f64 / 1073741824.0);
    }
}

/// Each segment given back, then its range no longer pending.
pub fn unplace_all(v: Vec<Seg>) {
    for s in &v {
        unplace(s);
        PEND.done(Range { lo: s.lo, hi: s.hi });
    }
}

// ---- a pool's whole range ----

/// What came of placing a pool.
pub struct PlaceResult {
    /// Every byte of it is placed.
    pub placed: bool,
    /// The bytes placed now, whole.
    pub total: u64,
    /// The bytes this call placed.
    pub mine: u64,
    /// The placed total crossed a [`STEP`] since the last line.
    pub line: bool,
}

/// Place `[mem, mem + size)`, page aligned out: its segments into `l`, which may list some already (they
/// take no second reference). The caller holds `PL`. The time counted is the placement's own, less what
/// [`pend_wait`] waited for give-backs.
pub fn place_pool(g: MutexGuard<'static, Placing>, mem: u64, size: u64, l: &mut Vec<u64>) -> (MutexGuard<'static, Placing>, PlaceResult) {
    let d = unsafe { vka::v() };
    let al = if d.placed_align > 4096 { d.placed_align as u64 } else { 4096 };
    let lo = mem & !(al - 1);
    let hi = mem.wrapping_add(size).wrapping_add(al - 1) & !(al - 1);
    let mut g = g;
    let b0 = g.placed_bytes;
    let tw = sys::now_ns();
    g.pend_ns = 0;
    let (g2, placed) = cover(g, lo, hi, l);
    let mut g = g2;
    let total = SEGS.bytes();
    let mine = g.placed_bytes.wrapping_sub(b0);
    let waitns = g.pend_ns;
    let mut line = false;
    if total >= g.logged.wrapping_add(STEP) || total.wrapping_add(STEP) <= g.logged {
        g.logged = total;
        line = true;
    }
    if mine != 0 {
        PLACE_BYTES.fetch_add(mine, Relaxed);
        PLACE_N.fetch_add(1, Relaxed);
    }
    PLACE_NS.fetch_add(sys::now_ns().wrapping_sub(tw).wrapping_sub(waitns), Relaxed);
    (g, PlaceResult { placed, total, mine, line })
}

// ---- covering a range ----

/// Waits for the give-backs over `r`, letting `PL` go meanwhile. `true`: it waited, and the table may
/// have changed. The time waited is counted in `PL`, as the C counts it in its thread's own.
fn pend_wait(g: MutexGuard<'static, Placing>, r: Range, what: &str) -> (MutexGuard<'static, Placing>, bool) {
    if !PEND.busy(r) {
        return (g, false);
    }
    let t0 = sys::now_ns();
    drop(g);
    PEND.wait(r);
    let dt = sys::now_ns().wrapping_sub(t0);
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if SAID.fetch_add(1, Relaxed) < 8 {
        vlog!("pool memory {:#x}+{:#x}: waited {:.1} ms for the give-back of an overlapping segment {what}", r.lo, r.hi - r.lo, dt as f64 / 1e6);
    }
    let mut g = lock();
    g.pend_ns = g.pend_ns.wrapping_add(dt);
    (g, true)
}

/// Places `[lo, hi)` and counts the references, as the C's `cover` does without holes.
pub fn cover(g: MutexGuard<'static, Placing>, lo: u64, hi: u64, l: &mut Vec<u64>) -> (MutexGuard<'static, Placing>, bool) {
    let mut g = g;
    let mut ok = true;
    let mut a = lo;
    let d = unsafe { vka::v() };
    let align = if d.placed_align > 4096 { d.placed_align as u64 } else { 4096 };
    while a < hi {
        match SEGS.next_gap(a, hi) {
            Gap::In(s) => {
                // a segment the list already names takes no second reference
                if !l.contains(&s.lo) {
                    SEGS.add_ref(s.lo);
                    l.push(s.lo);
                }
                a = s.hi;
                continue;
            }
            Gap::Free { end, next } => {
                let e = end.min(hi);
                let (g2, waited) = pend_wait(g, Range { lo: a, hi: e }, "before placing");
                g = g2;
                if waited {
                    continue;
                }
                match place(&mut g, Range { lo: a, hi: e }) {
                    Placed::Done(_) => {
                        l.push(a);
                        a = e;
                        continue;
                    }
                    Placed::Grow(want) => {
                        // the driver wants more than the gap: take the bytes after it too, when nothing
                        // placed is there. `next` is the next segment's start at all, and the grow lies
                        // over placed memory when a segment starts before it or holds it
                        let grown = a.wrapping_add((want + align - 1) & !(align - 1));
                        if next < grown {
                            vred!("pool memory {a:#x}+{:#x}: the driver wants {want} bytes, which would overlap placed memory: not placed", e - a);
                            ok = false;
                            a = e;
                            continue;
                        }
                        let (g2, waited) = pend_wait(g, Range { lo: a, hi: grown }, "before placing");
                        g = g2;
                        if waited {
                            continue;
                        }
                        match place(&mut g, Range { lo: a, hi: grown }) {
                            Placed::Done(_) => {
                                l.push(a);
                                a = grown;
                                continue;
                            }
                            _ => {
                                vred!("pool memory {a:#x}+{:#x}: the driver wants {want} bytes, which would overlap placed memory: not placed", e - a);
                                ok = false;
                                a = e;
                                continue;
                            }
                        }
                    }
                    Placed::Failed => {
                        // larger than one allocation can be: pieces of maxMemoryAllocationSize (a lookup
                        // answers within one piece)
                        let piece = if d.max_alloc != 0 { (d.max_alloc as u64) & !(align - 1) } else { 0 };
                        if piece != 0 && e - a > piece {
                            vlog!("pool memory {a:#x}+{:#x} is larger than one allocation: placed in pieces of {} MiB", e - a, piece >> 20);
                            let mut b = a;
                            while b < e {
                                let end_b = if b + piece < e { b + piece } else { e };
                                // every piece that was placed goes into the list, whatever became of the
                                // one before: a piece left out would never be given back
                                if matches!(place(&mut g, Range { lo: b, hi: end_b }), Placed::Done(_)) {
                                    l.push(b);
                                } else {
                                    ok = false;
                                }
                                b = end_b;
                            }
                            a = e;
                            continue;
                        }
                        ok = false;
                        a = e;
                        continue;
                    }
                }
            }
        }
    }
    (g, ok)
}

/// Drops a pool's references; the segments no pool needs any more are noted as pending under the
/// table's lock and returned.
pub fn uncover(_p: &mut Placing, los: &[u64]) -> Vec<Seg> {
    SEGS.drop_refs(los, |s| {
        PEND.add(Range { lo: s.lo, hi: s.hi });
    })
}

// ---- the host gives a range back ----

/// The host gives `[lo, hi)` back. A segment the range touches STAYS in the table until its pool is
/// finalized: no give-back starts here.
pub fn release(lo: u64, hi: u64) {
    if hi <= lo {
        return;
    }
    let mut g = lock();
    loop {
        let (g2, waited) = pend_wait(g, Range { lo, hi }, "before the host gives the range back");
        g = g2;
        if !waited {
            break;
        }
    }
    drop(g);
    let over = SEGS.over(lo, hi);
    static SAID: AtomicUsize = AtomicUsize::new(0);
    if !over.is_empty() && SAID.fetch_add(1, Relaxed) < 8 {
        let s = over[0];
        vred!(
            "guest memory {lo:#x}+{n:#x} is given back under pool memory {slo:#x}+{shi:#x}: that memory stays in the table until its pool is finalized",
            n = hi - lo,
            slo = s.lo,
            shi = s.hi - s.lo
        );
    }
    super::pools::release_note(lo, hi);
}

// ---- one segment's map made again in one piece ----

/// The segment's CPU map made again in one piece. The caller holds `PL`. `false`: the segment is no
/// longer there as the caller saw it.
pub fn compact(p: &mut Placing, lo: u64, hi: u64) -> bool {
    let segs = SEGS.with(|s| s.to_vec());
    let Some(k) = Segs::find(&segs, lo) else { return false };
    if segs[k].lo != lo || segs[k].hi != hi {
        return false; // given back, or placed again, since the caller saw it
    }
    // An exported alias is the host's own mmap of the memory's fd, and the driver's map of it lives
    // elsewhere: unmap_placed would take that map down and a placed map is not what the alias is
    if segs[k].fd_alias {
        return false;
    }
    let mem = VkDeviceMemory(segs[k].mem);
    let n = hi - lo;
    // SAFETY: the range is guest memory and no protection of the tracker's is in it until the swap ends.
    unsafe { nvn_dirty_hold(lo as *const c_void, n as usize) };
    let mut pr = [Run { lo: 0, hi: 0, prot: -1 }; MAXRUN];
    let (runs, exact) = runs(lo, hi, &mut pr);
    let npr = runs.len() as c_int;
    let d = unsafe { vka::v() };
    // SAFETY: `who` is a 'static string.
    unsafe { swap::begin(lo as usize, hi as usize, c"compact".as_ptr()) };
    unmap_placed(mem); // the bytes stay in the memory: nothing to copy, and a write before this is not lost
    // SAFETY: `what` is a 'static string.
    unsafe { swap::hole_check(lo as usize, n as usize, false, c"compacting pool memory".as_ptr()) };
    let pi = VkMemoryMapPlacedInfoEXT { pPlacedAddress: lo as *mut c_void, ..Default::default() };
    let mi = VkMemoryMapInfoKHR {
        pNext: (&pi as *const VkMemoryMapPlacedInfoEXT).cast(),
        flags: VK_MEMORY_MAP_PLACED_BIT_EXT,
        memory: mem,
        offset: 0,
        size: if d.placed_range != 0 { n } else { VK_WHOLE_SIZE },
        ..Default::default()
    };
    let mut ok = false;
    let mut vr = VK_SUCCESS;
    for _ in 0..2 {
        let mut q = null_mut();
        // SAFETY: the memory is unmapped and `mi` is complete.
        vr = unsafe { vka::vkMapMemory2KHR(d.dev, &mi, &mut q) };
        if vr == VK_SUCCESS && q == lo as *mut c_void {
            ok = true;
            break;
        }
        if vr == VK_SUCCESS {
            unmap_placed(mem);
        }
    }
    // The memory was mapped at this address before; without its map the GPU and the CPU would see
    // different bytes (the segment's lookups still name it)
    if !ok {
        crate::die!("compacting pool memory {lo:#x}+{n:#x}: the placed map at the same address failed ({vr})");
    }
    prefault(p, lo, hi); // before any protection splits it
    // SAFETY: `runs` holds `npr` runs.
    unsafe { swap::vkm_prot_apply(runs.as_ptr(), npr) };
    // SAFETY: the range is the one `swap::begin` took.
    unsafe { swap::end_ok(exact) };
    swap::end();
    // SAFETY: held above.
    unsafe { nvn_dirty_unhold() };
    true
}

// ---- raw global memory's sink ----

/// The device address of a buffer of its own that the library's branchless helpers load from and store
/// to when an address lies in no pool. Made once, under a lock, so that a second thread that comes while
/// the first makes it waits for it instead of getting 0; 0 without buffer device addresses.
pub fn sink() -> u64 {
    static BDA: Mutex<Option<u64>> = Mutex::new(None);
    let mut g = BDA.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(b) = *g {
        return b;
    }
    let made = sink_make();
    *g = Some(made);
    made
}

fn sink_make() -> u64 {
    let d = unsafe { vka::v() };
    if d.bda == 0 {
        return 0;
    }
    // 8 KiB aligned, so its low word never reads as a hint
    const SINK_ALIGN: u64 = 1 << 13;
    let mut b = VkBuffer::NULL;
    let bi = VkBufferCreateInfo {
        size: 2 * SINK_ALIGN,
        usage: VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT,
        ..Default::default()
    };
    // SAFETY: the device is up and `bi` is complete.
    if unsafe { vka::vkCreateBuffer(d.dev, &bi, null(), &mut b) } != VK_SUCCESS {
        vred!("raw global memory sink: vkCreateBuffer failed");
        return 0;
    }
    let mut mr = VkMemoryRequirements::default();
    // SAFETY: the buffer was just made on this device.
    unsafe { vka::vkGetBufferMemoryRequirements(d.dev, b, &mut mr) };
    let mut t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0) };
    if t == u32::MAX {
        t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, 0, 0) };
    }
    let af = VkMemoryAllocateFlagsInfo { flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, ..Default::default() };
    let ai = VkMemoryAllocateInfo { pNext: (&af as *const VkMemoryAllocateFlagsInfo).cast(), allocationSize: mr.size, memoryTypeIndex: t, ..Default::default() };
    let mut mem = VkDeviceMemory::NULL;
    // SAFETY: the device is up and `ai` is complete.
    if t == u32::MAX || unsafe { vka::vkAllocateMemory(d.dev, &ai, null(), &mut mem) } != VK_SUCCESS {
        vred!("raw global memory sink: no memory");
        // SAFETY: the buffer is this library's and is bound to nothing.
        unsafe { vka::vkDestroyBuffer(d.dev, b, null()) };
        return 0;
    }
    // SAFETY: the memory was just allocated and the buffer is unbound.
    unsafe { vka::vkBindBufferMemory(d.dev, b, mem, 0) };
    let bdi = VkBufferDeviceAddressInfo { buffer: b, ..Default::default() };
    let raw = unsafe { vka::vkGetBufferDeviceAddress(d.dev, &bdi) };
    (raw + SINK_ALIGN - 1) & !(SINK_ALIGN - 1)
}
