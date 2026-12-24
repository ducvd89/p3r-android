//! The queues.
//!
//! The host keeps one queue of its own behind every NVN queue: the builder's sizes are only what the game
//! allocates, and a queue object holds its device, its raster flip and a serial the replay keys its state
//! by. Finalize drops that state under the submit lock, as the submission that may still be replaying it
//! does.

use super::obj::{origin, Dev, Queue, QueueBuilder, MAGIC_QUEUE};
use super::{sub, sys};
use std::ffi::{c_int, c_uint, c_void};

/// `nvnQueueBuilderSetDefaults`: the device's defaults, kept with the device the builder was given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetDefaults(b: *mut QueueBuilder) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        let dev = (*b).dev;
        *b = QueueBuilder::default();
        (*b).dev = dev;
        (*b).cmd_sz = 65536;
        (*b).comp_sz = 262144;
        (*b).ctl_sz = 16384;
        (*b).flush = 4096;
    }
}

/// `nvnQueueBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetDevice(b: *mut QueueBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnQueueBuilderSetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetFlags(b: *mut QueueBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).flags = f as u32 };
}

/// `nvnQueueBuilderSetCommandMemorySize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetCommandMemorySize(b: *mut QueueBuilder, n: usize) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).cmd_sz = n as u64 };
}

/// `nvnQueueBuilderSetComputeMemorySize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetComputeMemorySize(b: *mut QueueBuilder, n: usize) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).comp_sz = n as u64 };
}

/// `nvnQueueBuilderSetControlMemorySize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetControlMemorySize(b: *mut QueueBuilder, n: usize) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).ctl_sz = n as u64 };
}

/// `nvnQueueBuilderSetCommandFlushThreshold`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetCommandFlushThreshold(b: *mut QueueBuilder, n: usize) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).flush = n as u64 };
}

/// `nvnQueueBuilderGetQueueMemorySize`: the sum of the command, compute and control blocks rounded up to
/// 4 KiB. The host does not use it; the game only needs to allocate this size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderGetQueueMemorySize(b: *const QueueBuilder) -> usize {
    // SAFETY: b is the builder the game gave.
    unsafe { ((*b).cmd_sz + (*b).comp_sz + (*b).ctl_sz + 4095) as usize & !4095 }
}

/// `nvnQueueBuilderSetQueueMemory`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetQueueMemory(b: *mut QueueBuilder, m: *mut c_void, n: usize) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).mem = m;
        (*b).mem_sz = n as u64;
    }
}

/// `nvnQueueInitialize`. NVN emits SET_WINDOW_ORIGIN / FLIP_Y into the queue's initial GPU state, and
/// changing the device's origin later does not rewrite it: the queue keeps the origin it was made with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueInitialize(q: *mut Queue, b: *const QueueBuilder) -> c_uint {
    // SAFETY: q is the queue object and b the builder the game filled.
    unsafe {
        let d = (*b).dev;
        *q = Queue {
            magic: MAGIC_QUEUE,
            dev: d,
            submits: 0,
            origin_ll: i32::from(d.is_null() || (*d).origin == origin::LOWER_LEFT),
            serial: sys::new_serial(),
        };
    }
    1
}

/// `nvnQueueFinalize`: the queue's state, including guest object pointers, goes under the submit lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueFinalize(q: *mut Queue) {
    let _g = sub::lock();
    // SAFETY: q is the queue object the game gave.
    let serial = unsafe { (*q).serial };
    sys::queue_forget(serial);
    // SAFETY: q is the queue object the game gave.
    unsafe { (*q).magic = 0 };
}

/// `nvnQueueGetError`: the host has no error to report, and the info is cleared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueGetError(_q: *mut Queue, info: *mut c_void) -> c_int {
    if !info.is_null() {
        // SAFETY: NVNqueueErrorInfo is one byte.
        unsafe { info.cast::<u8>().write_volatile(0) };
    }
    0
}

/// `nvnQueueFlush`: the host submits at the end of the frame, there is nothing to flush.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueFlush(_q: *mut Queue) {}

/// `nvnQueueResetMemoryUsageCounts`: the host keeps no queue memory totals, so there is nothing to reset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueResetMemoryUsageCounts(_q: *mut Queue) {}

/// `nvnQueueFinish`: wait for all submitted commands to complete.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueFinish(_q: *mut Queue) {
    super::sync::SYNC_WAIT_N[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    sys::finish();
}

#[cfg(test)]
mod tests {
    use super::sys::SERIAL;
    use super::*;
    use crate::gfx::nvn::sync;

    #[test]
    fn the_defaults_are_the_devices_and_keep_the_device() {
        let mut b = QueueBuilder { dev: 0x1234 as *mut Dev, flags: 7, cmd_sz: 1, comp_sz: 2, ctl_sz: 3, flush: 4, mem: std::ptr::null_mut(), mem_sz: 5 };
        // SAFETY: b is the test's.
        unsafe { nvnQueueBuilderSetDefaults(&mut b) };
        assert_eq!(b.dev, 0x1234 as *mut Dev);
        assert_eq!((b.flags, b.cmd_sz, b.comp_sz, b.ctl_sz, b.flush), (0, 65536, 262144, 16384, 4096));
        assert!(b.mem.is_null() && b.mem_sz == 0);
    }

    #[test]
    fn the_setters_take_their_own_field() {
        let mut b = QueueBuilder::default();
        // SAFETY: b is the test's.
        unsafe {
            nvnQueueBuilderSetDevice(&mut b, 0x9 as *mut Dev);
            nvnQueueBuilderSetFlags(&mut b, 3);
            nvnQueueBuilderSetCommandMemorySize(&mut b, 11);
            nvnQueueBuilderSetComputeMemorySize(&mut b, 13);
            nvnQueueBuilderSetControlMemorySize(&mut b, 17);
            nvnQueueBuilderSetCommandFlushThreshold(&mut b, 19);
            nvnQueueBuilderSetQueueMemory(&mut b, 0x20 as *mut c_void, 23);
        }
        assert_eq!(b.dev, 0x9 as *mut Dev);
        assert_eq!(b.flags, 3);
        assert_eq!((b.cmd_sz, b.comp_sz, b.ctl_sz, b.flush), (11, 13, 17, 19));
        assert_eq!(b.mem, 0x20 as *mut c_void);
        assert_eq!(b.mem_sz, 23);
    }

    #[test]
    fn the_queue_memory_is_the_three_blocks_rounded_up_to_4k() {
        let mut b = QueueBuilder::default();
        // SAFETY: b is the test's.
        unsafe {
            nvnQueueBuilderSetDefaults(&mut b);
            // 65536 + 262144 + 16384 = 344064, already a multiple of 4096.
            assert_eq!(nvnQueueBuilderGetQueueMemorySize(&b), 344_064);
            // One more byte of command memory pushes it past the next 4 KiB.
            nvnQueueBuilderSetCommandMemorySize(&mut b, 1);
            assert_eq!(nvnQueueBuilderGetQueueMemorySize(&b), 282_624);
            nvnQueueBuilderSetCommandMemorySize(&mut b, 0);
            nvnQueueBuilderSetComputeMemorySize(&mut b, 0);
            nvnQueueBuilderSetControlMemorySize(&mut b, 0);
            assert_eq!(nvnQueueBuilderGetQueueMemorySize(&b), 0);
            nvnQueueBuilderSetControlMemorySize(&mut b, 1);
            assert_eq!(nvnQueueBuilderGetQueueMemorySize(&b), 4096);
        }
    }

    #[test]
    fn initialize_takes_the_devices_origin_and_a_serial() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = Dev { magic: 0, flags: 0, origin: origin::UPPER_LEFT, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        let b = QueueBuilder { dev: &raw mut d, flags: 0, cmd_sz: 0, comp_sz: 0, ctl_sz: 0, flush: 0, mem: std::ptr::null_mut(), mem_sz: 0 };
        let mut q = Queue { magic: 0, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 0 };
        // SAFETY: q and b are the test's.
        unsafe {
            assert_eq!(nvnQueueInitialize(&mut q, &b), 1);
            assert_eq!(q.magic, MAGIC_QUEUE);
            assert_eq!(q.dev, &raw mut d);
            assert_eq!(q.submits, 0);
            assert_eq!(q.origin_ll, 0);
            assert_ne!(q.serial, 0);
            // A device with the lower-left origin makes a lower-left queue.
            let mut d2 = d;
            d2.origin = origin::LOWER_LEFT;
            let b2 = QueueBuilder { dev: &raw mut d2, ..b };
            nvnQueueInitialize(&mut q, &b2);
            assert_eq!(q.origin_ll, 1);
            // And so does no device at all.
            let b3 = QueueBuilder { dev: std::ptr::null_mut(), ..b };
            nvnQueueInitialize(&mut q, &b3);
            assert_eq!(q.origin_ll, 1);
        }
    }

    #[test]
    fn finalize_forgets_the_queue_under_the_submit_lock() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut q = Queue { magic: MAGIC_QUEUE, dev: std::ptr::null_mut(), submits: 0, origin_ll: 0, serial: 4 };
        sys::clear();
        // SAFETY: q is the test's.
        unsafe { nvnQueueFinalize(&mut q) };
        assert_eq!(q.magic, 0);
        assert_eq!(sys::calls(), vec![sys::Call::QueueForget(4)], "{:?}", sys::calls());
    }

    #[test]
    fn get_error_clears_the_info_and_answers_no_error() {
        let mut info = 0xffu8;
        // SAFETY: info is the test's.
        unsafe {
            assert_eq!(nvnQueueGetError(std::ptr::null_mut(), &raw mut info as *mut c_void), 0);
        }
        assert_eq!(info, 0);
        // SAFETY: a null info is allowed.
        unsafe { assert_eq!(nvnQueueGetError(std::ptr::null_mut(), std::ptr::null_mut()), 0) };
    }

    #[test]
    fn finish_counts_the_call_and_waits() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = sync::SYNC_WAIT_N[4].load(std::sync::atomic::Ordering::Relaxed);
        sys::clear();
        // SAFETY: the queue pointer is not read.
        unsafe { nvnQueueFinish(std::ptr::null_mut()) };
        assert_eq!(sync::SYNC_WAIT_N[4].load(std::sync::atomic::Ordering::Relaxed), before + 1);
        assert_eq!(sys::calls(), vec![sys::Call::Finish], "{:?}", sys::calls());
    }
}