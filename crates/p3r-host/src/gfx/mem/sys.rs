//! The raw system calls a swap makes, and nothing else (`vka_mem.c`).
//!
//! This library defines `mmap`, `mmap64`, `munmap`, `mprotect` and `mremap` over these, so every
//! caller in the host binds to them and each marks the blocks it touched. A swap must not mark: it
//! makes its calls here, and marks its whole range at its end only when the end state may differ
//! from what a snapshot holds.

/// This thread's errno, as the C's `errno`.
pub fn errno() -> i32 {
    // SAFETY: the call that just failed set it.
    unsafe { *libc::__errno() }
}

/// `Err(errno)`.
pub unsafe fn mmap(a: usize, n: usize, prot: i32, flags: i32, fd: i32, off: i64) -> Result<usize, i32> {
    // SAFETY: the arguments are plain integers and the call returns one.
    let r = unsafe { libc::syscall(libc::SYS_mmap, a, n, prot, flags, fd, off) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(r as usize)
    }
}

pub unsafe fn munmap(a: usize, n: usize) -> Result<(), i32> {
    // SAFETY: as mmap.
    let r = unsafe { libc::syscall(libc::SYS_munmap, a, n) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(())
    }
}

pub unsafe fn mprotect(a: usize, n: usize, prot: i32) -> Result<(), i32> {
    // SAFETY: as mmap.
    let r = unsafe { libc::syscall(libc::SYS_mprotect, a, n, prot) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(())
    }
}

pub unsafe fn msync(a: usize, n: usize, flags: i32) -> Result<(), i32> {
    // SAFETY: as mmap.
    let r = unsafe { libc::syscall(libc::SYS_msync, a, n, flags) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(())
    }
}

pub unsafe fn mremap(a: usize, n: usize, nn: usize, flags: i32, to: usize) -> Result<usize, i32> {
    // SAFETY: as mmap.
    let r = unsafe { libc::syscall(libc::SYS_mremap, a, n, nn, flags, to) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(r as usize)
    }
}

/// `Err(errno)`.
pub unsafe fn madvise(a: usize, n: usize, advice: i32) -> Result<(), i32> {
    // SAFETY: as mmap.
    let r = unsafe { libc::syscall(libc::SYS_madvise, a, n, advice) };
    if r == -1 {
        Err(errno())
    } else {
        Ok(())
    }
}

/// The thread's id, as the swap's owner is compared.
pub fn tid() -> i64 {
    // SAFETY: no arguments.
    unsafe { libc::syscall(libc::SYS_gettid) as i64 }
}

/// CLOCK_MONOTONIC in nanoseconds.
pub fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid timespec and a valid clock id.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(t.tv_nsec as u64)
}

pub fn yield_now() {
    // SAFETY: no arguments.
    unsafe { libc::sched_yield() };
}

/// `/proc/self/maps` as a reader.
pub type Maps = std::fs::File;

/// `/proc/self/maps` as a reader, or `None` when it cannot be opened.
pub fn maps() -> Option<Maps> {
    std::fs::File::open("/proc/self/maps").ok()
}

/// The 50 us pause between two looks at the text, while another thread's call may still be in it.
pub fn settle() {
    let ts = libc::timespec { tv_sec: 0, tv_nsec: 50_000 };
    // SAFETY: a valid timespec and no remainder.
    unsafe { libc::nanosleep(&ts, std::ptr::null_mut()) };
}