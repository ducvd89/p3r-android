//! The names the rest of the program calls of the placed memory. Every one is a thin call over
//! [`super::placed`], [`super::pools`] and [`super::segs`]; the arithmetic is theirs.
//!
//! An `out` pointer is written only where the C tests it, and never tested here where the C does not.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::fmt::Write as _;
use std::ptr::write;
use std::sync::atomic::Ordering::*;

use super::pools;
use super::segs::Segs;
use super::placed;
use crate::gfx::dirty::Line;
use crate::gfx::vk::{VkBuffer, VkDeviceAddress, VkDeviceSize};
use crate::sys::Module;

unsafe extern "C" {
    /// vka_tex.c: the textures a pool's range holds go with it.
    fn vka_tex_drop_pool(pool: *const c_void);
    /// dm.h: the module that holds an address, its patch area included.
    fn module_of(p: *const c_void) -> *const Module;
}

/// The segments' generation: a lookup cache holds while it stands.
#[unsafe(no_mangle)]
pub extern "C" fn vka_mem_gen() -> u64 {
    placed::SEGS.generation()
}

/// The pair generation of `vka_gmem_gen`: the segments' and the virtual pools'. Only the first is
/// ported; the second is 0 until the sparse pools come.
#[repr(C)]
pub struct GmemGen {
    pub seg: u64,
    pub sparse: u64,
}

// ---- the lookups ----

/// 1 = `[addr, addr + len)` lies in one placed segment.
///
/// # Safety
/// `buf`, `off` and `bda` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_addr(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize, bda: *mut VkDeviceAddress) -> c_int {
    let Some((b, o, d)) = placed::addr(addr, len) else { return 0 };
    if !buf.is_null() {
        write(buf, VkBuffer(b));
    }
    if !off.is_null() {
        write(off, o);
    }
    if !bda.is_null() {
        write(bda, d);
    }
    1
}

/// Bytes from `addr` (at most `len`) in the segment that holds it, 0 = none.
///
/// # Safety
/// `buf` and `off` are written when a segment holds `addr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_addr_run(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> u64 {
    let Some((b, o, n)) = segs_run(addr, len) else { return 0 };
    write(buf, VkBuffer(b));
    write(off, o);
    n
}

/// As [`vka_addr_run`]. The virtual pools' windows are not ported: a range of one is its first run.
///
/// # Safety
/// As [`vka_addr_run`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gpu_addr_run(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> u64 {
    vka_addr_run(addr, len, buf, off)
}

/// 1 = the whole of `[addr, addr + len)` is in one segment's buffer.
///
/// # Safety
/// As [`vka_addr_run`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gpu_addr(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> c_int {
    c_int::from(len != 0 && vka_gpu_addr_run(addr, len, buf, off) == len)
}

/// Reads `[addr, addr + n)` through placed guest memory. 0 = no segment holds it.
///
/// # Safety
/// `out` may be null; `n` bytes of guest memory are read when it is not.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_cpu_read_gpu(addr: u64, n: u64, out: *mut c_void) -> c_int {
    if n == 0 {
        return 1;
    }
    if placed::addr(addr, n).is_none() {
        return 0;
    }
    if !out.is_null() {
        // SAFETY: the range is placed memory this library mapped, and `out` holds `n` bytes.
        unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.cast(), n as usize) };
    }
    1
}

/// The segments' generation and 0: what a binding is made again when it moves.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gmem_gen() -> GmemGen {
    GmemGen { seg: placed::SEGS.generation(), sparse: 0 }
}

/// A line naming the segment at `addr` and its neighbours, ended with a 0 inside the buffer.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_describe(addr: u64, out: *mut c_char, n: usize) {
    // SAFETY: the caller's buffer.
    placed::SEGS.describe(addr, unsafe { std::slice::from_raw_parts_mut(out.cast(), n) });
}

/// The placed segments by address, at most `max` of them; the count.
///
/// # Safety
/// `lo`, `hi` and `bda` hold `max` entries each when `max` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_chunks(lo: *mut u64, hi: *mut u64, bda: *mut u64, max: c_int) -> c_int {
    if max <= 0 {
        return 0;
    }
    let m = max as usize;
    // SAFETY: the caller's three arrays of `m` entries.
    let (l, h, b) = unsafe {
        (
            std::slice::from_raw_parts_mut(lo, m),
            std::slice::from_raw_parts_mut(hi, m),
            std::slice::from_raw_parts_mut(bda, m),
        )
    };
    placed::SEGS.chunks(l, h, b).0 as c_int
}

/// Raw global memory's sink for accesses in no pool; 0 if none.
#[unsafe(no_mangle)]
pub extern "C" fn vka_mem_sink() -> u64 {
    placed::sink()
}

/// The bytes of placed Vulkan memory now, and the peak when `peak` is not null.
///
/// # Safety
/// `peak` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_placed_bytes(peak: *mut u64) -> u64 {
    if !peak.is_null() {
        write(peak, placed::SEGS.peak());
    }
    placed::SEGS.bytes()
}

/// The placed bytes, for a caller that already holds the table's lock.
#[unsafe(no_mangle)]
pub extern "C" fn vka_mem_placed_nolock() -> u64 {
    placed::SEGS.bytes()
}

/// The first thread that records a submission owns the static lookup cache for the life of the process.
#[unsafe(no_mangle)]
pub extern "C" fn vka_mem_rec_thread() {
    super::segs::rec_thread();
}

/// Where the placements and the give-backs spent their time, and the lookups that waited for the
/// table's lock: the recording thread's, and the others'.
///
/// # Safety
/// All six pointers are written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_waits(
    place_ns: *mut u64,
    place_bytes: *mut u64,
    place_n: *mut u64,
    give_ns: *mut u64,
    wait_rec_ns: *mut u64,
    wait_other_ns: *mut u64,
) {
    let (rec, oth) = placed::SEGS.waits();
    write(place_ns, placed::PLACE_NS.load(SeqCst));
    write(place_bytes, placed::PLACE_BYTES.load(SeqCst));
    write(place_n, placed::PLACE_N.load(SeqCst));
    write(give_ns, placed::GIVE_NS.load(SeqCst));
    write(wait_rec_ns, rec);
    write(wait_other_ns, oth);
}

/// The device address of a pool byte; 0 when no segment holds it or it has no device address.
///
/// # Safety
/// `bda` is written on 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pool_bda(addr: u64, bda: *mut VkDeviceAddress) -> c_int {
    let d = placed::addr(addr, 1).map_or(0, |(_, _, d)| d);
    if d == 0 {
        return 0;
    }
    write(bda, d);
    1
}

/// The live memory pools, at most `max` of them; the count of them all.
///
/// # Safety
/// `lo` and `size` hold `max` entries each when `max` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_pools(lo: *mut u64, size: *mut u64, max: c_int) -> c_int {
    if max <= 0 {
        return pools::list(&mut [], &mut []) as c_int;
    }
    let m = max as usize;
    // SAFETY: the caller's two arrays of `m` entries.
    let (l, s) = unsafe { (std::slice::from_raw_parts_mut(lo, m), std::slice::from_raw_parts_mut(size, m)) };
    pools::list(l, s) as c_int
}

/// A guest code address as module and offset; 0 = in no module.
///
/// # Safety
/// `name` and `off` are written on 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mod_off(addr: u64, name: *mut *const c_char, off: *mut u64) -> c_int {
    let m = if addr != 0 {
        // SAFETY: module_of takes any address.
        unsafe { module_of(addr as *const c_void) }.as_ref()
    } else {
        None
    };
    let Some(m) = m else { return 0 };
    write(name, m.name.as_ptr());
    write(off, addr.wrapping_sub(m.base as u64));
    1
}

// ---- the pools ----

/// The game makes a pool of `[mem, mem + size)`.
///
/// # Safety
/// `mem` is the pool's guest address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pool_add(mem: *const c_void, size: u64) {
    pools::add(mem as u64, size);
}

/// The pool at `mem` is finalized.
///
/// # Safety
/// `mem` is a pool's guest address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pool_del(mem: *const c_void) {
    pools::del(mem as u64);
}

/// The GPU is given an address in the pool at `addr`: it becomes placed memory. `why` names the ask in
/// the log lines.
///
/// # Safety
/// `why` is a NUL terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pool_need(addr: *const c_void, len: u64, why: *const c_char) {
    // SAFETY: the caller gives a C string that lives for the call.
    let why = if why.is_null() { "" } else { &unsafe { CStr::from_ptr(why) }.to_string_lossy() };
    pools::need(addr as u64, len, || why);
}

/// As [`mtl_pool_need`]: a range the GPU never needs in one piece.
///
/// # Safety
/// As [`mtl_pool_need`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_pool_place(addr: *const c_void, len: u64, why: *const c_char) {
    mtl_pool_need(addr, len, why);
}

/// The textures a pool's range holds go with it.
///
/// # Safety
/// `pool` is a pool's guest address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_alias_drop_pool(pool: *const c_void) {
    // SAFETY: the pool is the one the caller owns.
    unsafe { vka_tex_drop_pool(pool) };
}

/// The segment's buffer and offset for a pool range, as the Metal host's alias takes them.
///
/// # Safety
/// `buf` and `off` may be null; `off` is written 0 on 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_addr(addr: u64, len: u64, buf: *mut *mut c_void, off: *mut u64) -> c_int {
    let Some((b, o, _)) = placed::addr(addr, len) else {
        if !off.is_null() {
            write(off, 0);
        }
        return 0;
    };
    if !buf.is_null() {
        write(buf, b as *mut c_void);
    }
    if !off.is_null() {
        write(off, o);
    }
    1
}

// ---- the host's hooks ----

/// The host gives `[lo, hi)` back. 0: the host releases the range itself.
///
/// # Safety
/// `hi >= lo` or not: the release does nothing when it is not.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_gfx_guest_release(lo: usize, hi: usize) -> c_int {
    placed::release(lo as u64, hi as u64);
    0
}

// ---- the crash report ----

/// What the placed segment holding `addr` knows about it, as the first two lines of the crash report's
/// explanation. Runs in a crash: no allocation, no `log!`, one `write` per line.
///
/// # Safety
/// `addr` is the faulting address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vkm_explain_segment(addr: *mut c_void) {
    let a = addr as u64;
    let told = placed::SEGS.try_with(|segs| {
        let mut l = Line::<384>::new();
        match Segs::find(segs, a).filter(|&k| a < segs[k].hi) {
            Some(k) => {
                let s = segs[k];
                let _ = writeln!(
                    l,
                    "[dm] fault placed: segment {:#x}-{:#x} ({:.1} MiB), {} references{}; {} segments",
                    s.lo,
                    s.hi,
                    (s.hi - s.lo) as f64 / 1048576.0,
                    s.refs,
                    if s.fd_alias { ", exported alias" } else { "" },
                    segs.len()
                );
            }
            None => {
                let _ = writeln!(l, "[dm] fault placed: in no placed segment ({} segments)", segs.len());
            }
        }
        l.send();
    });
    if told.is_none() {
        let mut l = Line::<384>::new();
        let _ = writeln!(l, "[dm] fault placed: the segments are being changed");
        l.send();
    }
}

/// How much of `[addr, addr + len)` one segment holds, as a lookup takes it.
fn segs_run(addr: u64, len: u64) -> Option<(u64, u64, u64)> {
    // SAFETY: the cache is this thread's, and `SEGS` outlives it.
    let c = unsafe { &mut *super::segs::cache_of() };
    placed::SEGS.addr_run(c, addr, len)
}
