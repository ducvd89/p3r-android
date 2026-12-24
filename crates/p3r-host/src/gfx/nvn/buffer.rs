//! The game's buffer objects.
//!
//! A buffer is a pool plus an offset and a size: its GPU address and its CPU mapping are both the pool's
//! host pointer plus the offset, as `nvnMemoryPoolGetBufferAddress` is. They record no commands and take
//! no lock. A pool the CPU has no access to maps to null, as in NVN, though the host's storage is CPU
//! memory: a renderer that takes a buffer's GPU address as GetAddress + (its data pointer - Map) would
//! otherwise make the copy's destination address 0.

use super::code::{self, Kind};
use super::obj::{pool_flags, Buf, BufBuilder, Pool, MAGIC_BUF};
use super::sys;
use std::ffi::{c_char, c_uint, c_void};
use std::mem::{offset_of, size_of};

const _: () = {
    // SetDefaults clears exactly sizeof(buf_builder_t) and Initialize exactly NVNbuffer's bytes.
    assert!(size_of::<BufBuilder>() == 32);
    assert!(size_of::<Buf>() == 40);
    // The guest's ring allocators write the offset and the size at +0x18 and +0x20 themselves, so a
    // reader must not cache them.
    assert!(offset_of!(Buf, off) == 0x18);
    assert!(offset_of!(Buf, size) == 0x20);
};

/// `nvnBufferBuilderSetDefaults`: the device survives the clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderSetDefaults(b: *mut BufBuilder) {
    // SAFETY: b is the builder the game gave.
    let dev = unsafe { (*b).dev };
    // SAFETY: b is the builder the game gave; the whole record is cleared.
    unsafe {
        *b = BufBuilder::default();
        (*b).dev = dev;
    }
}

/// `nvnBufferBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderSetDevice(b: *mut BufBuilder, d: *mut super::obj::Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnBufferBuilderSetStorage`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderSetStorage(b: *mut BufBuilder, p: *mut Pool, off: i64, n: u64) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).pool = p;
        (*b).off = off;
        (*b).size = n;
    }
}

/// `nvnBufferInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferInitialize(buf: *mut Buf, b: *const BufBuilder) -> c_uint {
    // SAFETY: b is the builder the game filled.
    let bb = unsafe { &*b };
    // SAFETY: bb.pool is the pool the builder names, or null.
    let pool = bb.pool.as_ref();
    if pool.is_none_or(|p| p.mem.is_null()) {
        crate::log!(
            "[RED] BufferInitialize: pool has no storage (pool {p:p} flags {f} offset {o} size {s})",
            p = bb.pool,
            f = hx(pool.map_or(0, |p| p.flags as u32).into()),
            o = hx(bb.off as u64),
            s = hx(bb.size)
        );
        return 0;
    }
    let pool = pool.unwrap();
    // The NVN driver does not check a buffer's range against its pool, and the host's own GPU access
    // never goes by the buffer: it takes an address and a length from the command. A buffer that reaches
    // past the pool is not an error by itself: one line.
    if (bb.off as u64).wrapping_add(bb.size) > pool.size {
        once_past_end(bb.off as u64, bb.size, pool.size);
    }
    let a = pool.mem.wrapping_add(bb.off as usize) as u64;
    // SAFETY: buf is the buffer object the game gave.
    unsafe {
        buf.write_bytes(0, 1); // the padding too
        *buf = Buf { magic: MAGIC_BUF, pool: bb.pool, reserved: [0; 8], off: bb.off, size: bb.size };
    }
    // The GPU reaches a buffer by its address.
    if !code::skip(Kind::BufObj, a, bb.size) {
        sys::pool_need((a as *const c_void).cast_mut(), bb.size, c"a buffer");
    }
    1
}

/// A buffer that reaches past the end of its pool, said once for the whole run.
static PAST_END: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn once_past_end(off: u64, size: u64, pool_size: u64) {
    if PAST_END.swap(1, std::sync::atomic::Ordering::Relaxed) == 0 {
        crate::log!(
            "[nvn] BufferInitialize: a buffer reaches past the end of its pool (offset {o} size {s} pool {z}); only an access that leaves the pool is an error, and it is reported where it happens",
            o = hx(off),
            s = hx(size),
            z = hx(pool_size),
        );
    }
}

/// `nvnBufferFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferFinalize(buf: *mut Buf) {
    // SAFETY: buf is the buffer object the game gave.
    unsafe { (*buf).magic = 0 };
}

/// `nvnBufferSetDebugLabel`: only for NVN debugging tools.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferSetDebugLabel(_buf: *mut Buf, _s: *const c_char) {}

/// `nvnBufferGetAddress`: asked again on every call, a virtual pool's storage may have moved since the
/// buffer was made.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferGetAddress(buf: *const Buf) -> u64 {
    // SAFETY: buf is the buffer object the game gave.
    let o = unsafe { &*buf };
    // SAFETY: o.pool is the pool the buffer was built over.
    let p = unsafe { &*o.pool };
    let a = p.mem.wrapping_add(o.off as usize) as u64;
    if !code::skip(Kind::BufObj, a, o.size) {
        sys::pool_need((a as *const c_void).cast_mut(), o.size, c"a buffer's address");
    }
    a
}

/// `nvnBufferMap`: null without CPU access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferMap(buf: *const Buf) -> *mut u8 {
    // SAFETY: buf is the buffer object the game gave.
    let o = unsafe { &*buf };
    // SAFETY: o.pool is the pool the buffer was built over.
    let p = unsafe { &*o.pool };
    if p.flags & pool_flags::CPU_NO_ACCESS as u32 != 0 {
        std::ptr::null_mut()
    } else {
        p.mem.wrapping_add(o.off as usize)
    }
}

/// `nvnBufferGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferGetSize(buf: *const Buf) -> u64 {
    // SAFETY: buf is the buffer object the game gave.
    unsafe { (*buf).size }
}

/// `nvnBufferGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferGetMemoryPool(buf: *const Buf) -> *mut Pool {
    // SAFETY: buf is the buffer object the game gave.
    unsafe { (*buf).pool.cast_mut() }
}

/// `nvnBufferGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferGetMemoryOffset(buf: *const Buf) -> i64 {
    // SAFETY: buf is the buffer object the game gave.
    unsafe { (*buf).off }
}

/// `nvnBufferFlushMappedRange`: unified memory, nothing to flush.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferFlushMappedRange(_buf: *const Buf, _off: i64, _n: u64) {}

/// `nvnBufferInvalidateMappedRange`: unified memory, nothing to invalidate.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferInvalidateMappedRange(_buf: *const Buf, _off: i64, _n: u64) {}

/// C's `%#llx`: a plain 0 for zero.
fn hx(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::query::{nvnBufferBuilderGetMemoryOffset, nvnBufferBuilderGetMemoryPool, nvnBufferBuilderGetSize};
    use crate::gfx::nvn::obj::Dev;
    use crate::gfx::nvn::sys;
    use std::ptr::null_mut;

    fn pool(mem: *mut u8, size: u64, flags: u32) -> Pool {
        Pool { magic: super::super::obj::MAGIC_POOL, flags, mem, size, vp: null_mut(), vmode: 0 }
    }

    #[test]
    fn the_builder_keeps_its_device_and_answers_what_it_was_given() {
        let d = 0x1 as *mut Dev;
        let mut b = BufBuilder { dev: d, pool: 0x2 as *const Pool, off: 7, size: 9 };
        let mut p = pool(0x9000 as *mut u8, 0x1000, 0);
        // SAFETY: b is the test's.
        unsafe {
            nvnBufferBuilderSetDefaults(&mut b);
            assert_eq!(b.dev, d, "the device survives the clear");
            assert!(b.pool.is_null() && b.off == 0 && b.size == 0);
            assert_eq!(b.dev, d);
            nvnBufferBuilderSetStorage(&mut b, &raw mut p, 0x40, 0x100);
            assert_eq!(b.pool, &raw const p);
            assert_eq!(b.off, 0x40);
            assert_eq!(b.size, 0x100);
            assert_eq!(nvnBufferBuilderGetSize(&b), 0x100);
            assert_eq!(nvnBufferBuilderGetMemoryOffset(&b), 0x40);
            assert_eq!(nvnBufferBuilderGetMemoryPool(&b), &raw mut p);
        }
    }

    #[test]
    fn initialize_places_the_buffer_and_reads_back_what_it_holds() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = pool(0xA000 as *mut u8, 0x1000, 0);
        let mut b = BufBuilder::default();
        // SAFETY: b and p are the test's.
        unsafe {
            nvnBufferBuilderSetStorage(&mut b, &raw mut p, 0x80, 0x100);
            let mut buf = Buf { magic: 0xdead, pool: null_mut(), reserved: [0xff; 8], off: -1, size: 0 };
            assert_eq!(nvnBufferInitialize(&mut buf, &b), 1);
            assert_eq!(buf.magic, MAGIC_BUF);
            assert_eq!(buf.reserved, [0; 8], "the driver's bytes are cleared, not kept");
            assert_eq!(buf.off, 0x80);
            assert_eq!(buf.size, 0x100);
            assert_eq!(nvnBufferGetAddress(&buf), 0xA080);
            assert_eq!(nvnBufferMap(&buf), 0xA080 as *mut u8);
            assert_eq!(nvnBufferGetSize(&buf), 0x100);
            assert_eq!(nvnBufferGetMemoryOffset(&buf), 0x80);
            assert_eq!(nvnBufferGetMemoryPool(&buf), &raw mut p);
            nvnBufferFinalize(&mut buf);
            assert_eq!(buf.magic, 0);
        }
        // Initialize asks once, and GetAddress at line 229 asks again with its own words.
        assert_eq!(
            sys::calls(),
            vec![sys::Call::PoolNeed(0xA080, 0x100, "a buffer"), sys::Call::PoolNeed(0xA080, 0x100, "a buffer's address")]
        );
        // GetAddress asks again on every call.
        sys::clear();
        // SAFETY: buf is the test's.
        unsafe { assert_eq!(nvnBufferGetAddress(&Buf { magic: MAGIC_BUF, pool: &raw mut p, reserved: [0; 8], off: 0x80, size: 0x100 }), 0xA080) };
        assert_eq!(sys::calls(), vec![sys::Call::PoolNeed(0xA080, 0x100, "a buffer's address")]);
    }

    #[test]
    fn a_pool_without_storage_is_a_red_line_and_no_buffer() {
        let mut p = pool(null_mut(), 0x1000, 0);
        let mut b = BufBuilder::default();
        // SAFETY: b and p are the test's.
        unsafe {
            nvnBufferBuilderSetStorage(&mut b, &raw mut p, 0, 0x10);
            let mut buf = Buf { magic: 0xdead, pool: null_mut(), reserved: [0; 8], off: 0, size: 0 };
            assert_eq!(nvnBufferInitialize(&mut buf, &b), 0);
            assert_eq!(buf.magic, 0xdead, "nothing was written");
            // No pool at all.
            nvnBufferBuilderSetStorage(&mut b, null_mut(), 0, 0x10);
            assert_eq!(nvnBufferInitialize(&mut buf, &b), 0);
        }
    }

    #[test]
    fn a_buffer_without_cpu_access_maps_to_nothing_and_its_address_is_the_pool_s() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0xB000 as *mut u8, 0x1000, pool_flags::CPU_NO_ACCESS as u32);
        let buf = Buf { magic: MAGIC_BUF, pool: &raw const p, reserved: [0; 8], off: 0x10, size: 0x10 };
        // SAFETY: buf and p are the test's.
        unsafe {
            assert!(nvnBufferMap(&buf).is_null());
            assert_eq!(nvnBufferGetAddress(&buf), 0xB010);
        }
    }

    #[test]
    fn a_buffer_that_reaches_past_its_pool_is_one_line_and_not_an_error() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = pool(0xC000 as *mut u8, 0x100, 0);
        let mut b = BufBuilder::default();
        // SAFETY: b and p are the test's.
        unsafe {
            nvnBufferBuilderSetStorage(&mut b, &raw mut p, 0x80, 0x100);
            let mut buf = Buf { magic: 0, pool: null_mut(), reserved: [0; 8], off: 0, size: 0 };
            assert_eq!(nvnBufferInitialize(&mut buf, &b), 1);
        }
        // The line is said once for the whole run, and the buffer is made.
        assert_eq!(sys::calls(), vec![sys::Call::PoolNeed(0xC080, 0x100, "a buffer")]);
    }
}