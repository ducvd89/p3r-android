//! Memory: copies that cannot fault, the guest's address block, what the process has mapped, and the
//! heap the game's Unreal allocator is answered with.

use crate::procfs;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::hash::{BuildHasherDefault, Hasher};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Copies `len` bytes at `addr` through the kernel: 0 when every byte was copied; a page that is not
/// mapped or not readable gives -1 instead of a fault. Safe in a signal handler and while other threads
/// are stopped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int {
    if len == 0 {
        return 0;
    }
    let local = libc::iovec { iov_base: out, iov_len: len };
    let remote = libc::iovec { iov_base: addr as *mut c_void, iov_len: len };
    let n = libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0);
    if n == len as isize {
        return 0;
    }
    if n < 0 && matches!(*libc::__errno(), libc::ENOSYS | libc::EPERM) {
        return pipe_read(addr, out.cast(), len);
    }
    -1
}

/// Where seccomp refuses `process_vm_readv`: a pipe copies through the kernel too.
unsafe fn pipe_read(addr: u64, out: *mut u8, len: usize) -> c_int {
    let mut p = [0; 2];
    if libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
        return -1;
    }
    let mut done = 0;
    while done < len {
        let k = (len - done).min(4096);
        if libc::write(p[1], (addr as usize + done) as *const c_void, k) != k as isize
            || libc::read(p[0], out.add(done).cast(), k) != k as isize
        {
            break;
        }
        done += k;
    }
    libc::close(p[0]);
    libc::close(p[1]);
    if done == len { 0 } else { -1 }
}

/// The mapping that holds `addr`, or else the next one above it; -1 when there is none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_mem_region(addr: u64, start: *mut u64, size: *mut u64, prot: *mut c_int) -> c_int {
    let mut found = -1;
    // Called from the game's allocator, on guest stacks.
    let mut buf = [0u8; 256];
    procfs::file_lines(c"/proc/self/maps", &mut buf, |line| {
        let Some(m) = procfs::parse_map_line(line).filter(|m| m.end > addr) else { return true };
        start.write(m.start);
        size.write(m.end - m.start);
        let bit = |on, v| if on { v } else { 0 };
        prot.write(bit(m.read, libc::PROT_READ) | bit(m.write, libc::PROT_WRITE) | bit(m.exec, libc::PROT_EXEC));
        found = 0;
        false
    });
    found
}

/// Only runs with a hook module map a writable view of code, and this game has none: there is no shared
/// backing, and no view.
#[unsafe(no_mangle)]
pub extern "C" fn plat_mem_reserve_shared(_size: usize) -> *mut c_void {
    null_mut()
}

/// `svcMapProcessMemory`'s view: -1, there is none to give (see [`plat_mem_reserve_shared`]).
#[unsafe(no_mangle)]
pub extern "C" fn plat_mem_alias_at(_at: *mut c_void, _addr: *mut c_void, _len: usize) -> c_int {
    -1
}

unsafe extern "C" {
    // compiler runtime
    fn __clear_cache(start: *mut c_char, end: *mut c_char);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_icache_invalidate(p: *mut c_void, len: usize) {
    __clear_cache(p.cast(), p.cast::<c_char>().add(len));
}

#[unsafe(no_mangle)]
pub extern "C" fn plat_page_size() -> usize {
    // SAFETY: no arguments.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

// ---- the guest address block ----

/// The end of the 39-bit user space, which is what the game's address arithmetic is made for.
const GUEST_VA_END: u64 = 1 << 39;
/// The block starts on a multiple of this, so that the heap and alias regions begin where placed Vulkan
/// memory can be mapped.
const GUEST_ALIGN: u64 = 0x20_0000;
/// Where placed Vulkan memory was found free and usable.
const GUEST_WANT: u64 = 0x40_0000_0000;
const GUEST_STEP: u64 = 0x10_0000_0000;
/// The flags of every anonymous mapping inside the block. Linux merges neighbours only when their flags
/// and names match; a map made inside without MAP_NORESERVE stays a mapping of its own for good, until
/// the process hits `vm.max_map_count` (`plat_guestmap.h`).
const GUEST_MAP: c_int = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;

/// `mman.h`; `libc` does not have it for Android.
const MAP_FIXED_NOREPLACE: c_int = 0x10_0000;

/// The fixed starts to try: the wanted one, the 64 GiB steps above it, then those below.
fn starts(size: u64) -> impl Iterator<Item = u64> {
    let up = (0..).map(|i| GUEST_WANT + i * GUEST_STEP).take_while(move |a| a.saturating_add(size) <= GUEST_VA_END);
    let down = (1..GUEST_WANT / GUEST_STEP).map(|i| GUEST_WANT - i * GUEST_STEP);
    up.chain(down)
}

unsafe fn reserve_at(at: u64, size: usize) -> Option<*mut c_void> {
    let flags = GUEST_MAP | MAP_FIXED_NOREPLACE;
    let p = libc::mmap(at as *mut c_void, size, libc::PROT_NONE, flags, -1, 0);
    if p == libc::MAP_FAILED {
        return None;
    }
    // A kernel without MAP_FIXED_NOREPLACE takes the address as a hint only.
    if p as u64 != at {
        libc::munmap(p, size);
        return None;
    }
    Some(p)
}

/// `size` bytes of inaccessible address space, no memory; NULL when it cannot be had.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_mem_reserve(size: usize) -> *mut c_void {
    let align = GUEST_ALIGN as usize;
    let p = match starts(size as u64).find_map(|a| reserve_at(a, size)) {
        Some(p) => {
            if p as u64 != GUEST_WANT {
                log!("guest block: {GUEST_WANT:#x} was taken, reserved at {:#x}", p as u64);
            }
            p
        }
        None => {
            let raw = libc::mmap(null_mut(), size + align, libc::PROT_NONE, GUEST_MAP, -1, 0);
            if raw == libc::MAP_FAILED {
                return null_mut();
            }
            let head = (raw as usize).next_multiple_of(align) - raw as usize;
            let p = raw.byte_add(head);
            if head > 0 {
                libc::munmap(raw, head);
            }
            libc::munmap(p.byte_add(size), align - head);
            log!("[RED] guest block: no room at a fixed address below {GUEST_VA_END:#x}; the kernel gave {p:p}");
            p
        }
    };
    if p as u64 + size as u64 > GUEST_VA_END {
        log!("[RED] guest block {p:p}+{size:#x} ends above {GUEST_VA_END:#x} (the 39-bit user space)");
    }
    plat_mem_name_guest(p, size);
    p
}

/// Names a range of the block again after a fixed map replaced part of it, so that it merges with the
/// rest. Fails quietly on a kernel without anonymous mapping names.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_mem_name_guest(p: *mut c_void, n: usize) {
    libc::prctl(libc::PR_SET_VMA, libc::PR_SET_VMA_ANON_NAME, p, n, c"nxnative guest".as_ptr());
}

/// The process's mapping count, and in `max` (when not NULL) the most it may have. -1 when unknown. No
/// allocation: it is also asked at the limit, where the heap may need a new mapping itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_maps_count(max: *mut c_int) -> c_int {
    static MAX: AtomicI32 = AtomicI32::new(0);
    if !max.is_null() {
        let mut m = MAX.load(Relaxed);
        if m == 0 {
            let mut b = [0u8; 32];
            let text = procfs::read_small(c"/proc/sys/vm/max_map_count", &mut b);
            m = text.and_then(|t| std::str::from_utf8(t).ok()?.trim().parse().ok()).filter(|&v| v > 0).unwrap_or(65530);
            MAX.store(m, Relaxed);
        }
        max.write(m);
    }
    let Some(fd) = procfs::Fd::open(c"/proc/self/maps") else { return -1 };
    let mut b = [0u8; 1024];
    let mut n = 0;
    loop {
        match procfs::read_fd(fd.0, &mut b) {
            0 => return n,
            k => n += b[..k].iter().filter(|&&c| c == b'\n').count() as c_int,
        }
    }
}

/// The resident set in bytes, -1 when unknown.
#[unsafe(no_mangle)]
pub extern "C" fn plat_footprint_bytes() -> i64 {
    let mut b = [0u8; 128];
    let resident = procfs::read_small(c"/proc/self/statm", &mut b)
        .and_then(|t| std::str::from_utf8(t).ok()?.split_ascii_whitespace().nth(1)?.parse::<i64>().ok());
    resident.map_or(-1, |pages| pages * plat_page_size() as i64)
}

// ---- the allocation "zone" of Unreal's heap: the process heap ----

static ZONE: u8 = 0;

#[unsafe(no_mangle)]
pub extern "C" fn plat_zone_create(_name: *const c_char) -> *const u8 {
    &ZONE
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_zone_malloc(_z: *const u8, n: usize) -> *mut c_void {
    libc::malloc(n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_zone_memalign(_z: *const u8, align: usize, n: usize) -> *mut c_void {
    let mut p = null_mut();
    if libc::posix_memalign(&mut p, align.max(size_of::<usize>()), n) == 0 { p } else { null_mut() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_zone_realloc(_z: *const u8, p: *mut c_void, n: usize) -> *mut c_void {
    libc::realloc(p, n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_zone_free(_z: *const u8, p: *mut c_void) {
    libc::free(p);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_malloc_size(p: *const c_void) -> usize {
    libc::malloc_usable_size(p)
}

/// The system heap has no such question; asking for exactly `n` is always right.
#[unsafe(no_mangle)]
pub extern "C" fn plat_malloc_good_size(n: usize) -> usize {
    n
}

// ---- a pointer-keyed table; the caller holds its own lock ----

#[derive(Default)]
struct PtrHasher(u64);

impl Hasher for PtrHasher {
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_usize(b.into()));
    }
    fn write_usize(&mut self, v: usize) {
        let mut x = self.0 ^ v as u64;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        self.0 = x ^ (x >> 33);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

pub struct PtrMap(HashMap<usize, *mut c_void, BuildHasherDefault<PtrHasher>>);

#[unsafe(no_mangle)]
pub extern "C" fn plat_ptrmap_create() -> *mut PtrMap {
    Box::into_raw(Box::new(PtrMap(HashMap::default())))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_ptrmap_get(m: *const PtrMap, k: *const c_void) -> *mut c_void {
    (*m).0.get(&(k as usize)).copied().unwrap_or(null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_ptrmap_set(m: *mut PtrMap, k: *const c_void, v: *mut c_void) {
    (*m).0.insert(k as usize, v);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_ptrmap_remove(m: *mut PtrMap, k: *const c_void) {
    (*m).0.remove(&(k as usize));
}

/// The path an open descriptor names; 0 = found, cut to `n - 1` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_fd_path(fd: c_int, out: *mut c_char, n: usize) -> c_int {
    // Formatted by hand: no allocation on a guest's small stack.
    let mut p = [0u8; 32];
    let _ = std::io::Write::write_fmt(&mut &mut p[..31], format_args!("/proc/self/fd/{fd}"));
    let p = CStr::from_bytes_until_nul(&p).unwrap_or(c"");
    let k = libc::readlink(p.as_ptr(), out.cast(), n.saturating_sub(1));
    if k <= 0 {
        return -1;
    }
    *out.add(k as usize) = 0;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_read_fails_instead_of_faulting() {
        let v = [1u8, 2, 3, 4];
        let mut out = [0u8; 4];
        // SAFETY: the kernel checks the source; the destination holds 4 bytes.
        unsafe {
            assert_eq!(plat_mem_read(v.as_ptr() as u64, out.as_mut_ptr().cast(), 4), 0);
            assert_eq!(out, v);
            assert_eq!(plat_mem_read(16, out.as_mut_ptr().cast(), 4), -1);
            assert_eq!(pipe_read(v.as_ptr() as u64, out.as_mut_ptr(), 4), 0);
            assert_eq!(pipe_read(16, out.as_mut_ptr(), 4), -1);
        }
    }

    #[test]
    fn regions_and_counts() {
        let here = 0u8;
        let (mut s, mut n, mut prot, mut max) = (0, 0, 0, 0);
        // SAFETY: valid out pointers.
        unsafe {
            assert_eq!(plat_mem_region(&raw const here as u64, &mut s, &mut n, &mut prot), 0);
            assert!(s <= &raw const here as u64 && (&raw const here as u64) < s + n);
            assert_eq!(prot, libc::PROT_READ | libc::PROT_WRITE);
            assert!(plat_maps_count(&mut max) > 10);
        }
        assert!(max >= 1000 && plat_footprint_bytes() > 0);
    }

    #[test]
    fn guest_block_starts() {
        let size = 32 << 30;
        let all: Vec<u64> = starts(size).collect();
        assert_eq!(all[0], GUEST_WANT);
        assert_eq!(all[1], GUEST_WANT + GUEST_STEP);
        assert!(all.contains(&(GUEST_WANT - GUEST_STEP)) && !all.contains(&0));
        assert!(all.iter().all(|a| a % GUEST_ALIGN == 0 && a + size <= GUEST_VA_END));
        // SAFETY: reserves address space only, given back at once.
        unsafe {
            let p = plat_mem_reserve(1 << 30);
            assert!(!p.is_null() && p as u64 % GUEST_ALIGN == 0);
            libc::munmap(p, 1 << 30);
        }
    }

    #[test]
    fn fd_path_and_ptrmap() {
        let fd = procfs::Fd::open(c"/proc/version").unwrap();
        let mut out = [0 as c_char; 64];
        // SAFETY: a buffer of the length given; the map is used from this thread only.
        unsafe {
            assert_eq!(plat_fd_path(fd.0, out.as_mut_ptr(), out.len()), 0);
            assert_eq!(CStr::from_ptr(out.as_ptr()), c"/proc/version");
            assert_eq!(plat_fd_path(-1, out.as_mut_ptr(), out.len()), -1);
            let m = plat_ptrmap_create();
            let k = |i: usize| (i * 16) as *const c_void;
            for i in 1..1000 {
                plat_ptrmap_set(m, k(i), (i + 1) as *mut c_void);
            }
            plat_ptrmap_remove(m, k(7));
            assert!(plat_ptrmap_get(m, k(7)).is_null());
            assert_eq!(plat_ptrmap_get(m, k(999)) as usize, 1000);
            drop(Box::from_raw(m));
        }
    }
}
