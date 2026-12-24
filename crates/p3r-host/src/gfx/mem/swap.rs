//! The swap (`vka_mem.c`, "Swaps and the threads that meet them", the memory calls below it, and the
//! protection snapshot over it).
//!
//! A swap takes a range of guest memory away and puts other pages there while the game's threads run.
//! Threads that touch the range meanwhile fault and wait in a hook until the swap ends. The range being
//! swapped and the last few finished ones are read in the fault handler with atomics, the clock and
//! `sched_yield` only.
//!
//! This library's own `mmap`, `mmap64`, `munmap`, `mprotect` and `mremap` are defined here over the raw
//! system calls, so every caller in the host binds to them and each marks the 256 KiB blocks it touched
//! with a new generation after the call. A swap makes its calls through [`super::sys`] instead, which
//! do not mark, and marks its whole range at its end only when the end state may differ from what a
//! snapshot holds.

use std::ffi::{c_char, c_int, c_void, c_long};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Once;

use super::prot::{self, Run, Said, SNAPSHOTS};
use super::sys;
use super::Range;
use crate::gfx::dirty::Line;
use crate::{mlog, mred};

const MAP_PRIVATE: i32 = libc::MAP_PRIVATE;
const MAP_ANONYMOUS: i32 = libc::MAP_ANONYMOUS;
const MAP_FIXED: i32 = libc::MAP_FIXED;
const MAP_NORESERVE: i32 = libc::MAP_NORESERVE;
const MREMAP_FIXED: i32 = 0x02;
const PROT_READ: i32 = super::prot::READ;
const PROT_WRITE: i32 = super::prot::WRITE;
/// What a failed `mmap`, `mmap64` or `mremap` returns: all ones, never null.
const MAP_FAILED: *mut c_void = !0 as *mut c_void;

/// One swap at a time. A `pthread` lock in a static, taken in one function and let go in another. The
/// cell keeps the static out of read-only memory.
struct SwapMu(std::cell::UnsafeCell<libc::pthread_mutex_t>);
// SAFETY: the mutex is made to be shared, and only the pthread calls touch it.
unsafe impl Sync for SwapMu {}

static SWMU: SwapMu = SwapMu(std::cell::UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER));

fn lock() {
    // SAFETY: a static mutex this thread does not hold already.
    unsafe { libc::pthread_mutex_lock(SWMU.0.get()) };
}

fn unlock() {
    // SAFETY: this thread holds it.
    unsafe { libc::pthread_mutex_unlock(SWMU.0.get()) };
}

// ---- the range being swapped, and the last few finished ones ----

const NRECENT: usize = 8;
/// A fault in a range that finished less than this ago is retried.
const RECENT_NS: u64 = 50_000_000;

static SW_LO: AtomicUsize = AtomicUsize::new(0);
static SW_HI: AtomicUsize = AtomicUsize::new(0);
/// The thread that runs the swap, 0 when none.
static SW_OWNER: AtomicUsize = AtomicUsize::new(0);
/// Names what runs the swap, a `'static` C string.
static SW_WHO: AtomicUsize = AtomicUsize::new(0);

struct Recent {
    lo: AtomicUsize,
    hi: AtomicUsize,
    /// 0 while an entry is written: 0 never matches.
    end: AtomicU64,
}

static RECENT: [Recent; NRECENT] = [const {
    Recent { lo: AtomicUsize::new(0), hi: AtomicUsize::new(0), end: AtomicU64::new(0) }
}; NRECENT];
static NRECENT_N: AtomicUsize = AtomicUsize::new(0);

fn in_swap(a: usize, b: usize) -> bool {
    let lo = SW_LO.load(SeqCst);
    let hi = SW_HI.load(SeqCst);
    lo < hi && a < hi && b > lo
}

// ---- the history of the last swaps, for the crash report ----

const NHIST: usize = 64;

struct Hist {
    lo: AtomicUsize,
    hi: AtomicUsize,
    end: AtomicU64,
    who: AtomicUsize,
}

static HIST: [Hist; NHIST] = [const {
    Hist { lo: AtomicUsize::new(0), hi: AtomicUsize::new(0), end: AtomicU64::new(0), who: AtomicUsize::new(0) }
}; NHIST];
static NHIST_N: AtomicUsize = AtomicUsize::new(0);

/// `g_snap_reads` at the swap's start: a swap marks when it moved since.
static SW_READS: AtomicU64 = AtomicU64::new(0);
/// A call of the swap failed.
static SW_FAIL: AtomicUsize = AtomicUsize::new(0);

// ---- the hooks ----

/// The page-fault hook. Runs in a signal handler with any address: `a + 1` wraps, as the C's does.
///
/// # Safety
/// `addr` is the faulting address, `uc` the signal's ucontext.
unsafe extern "C" fn swap_fault(addr: *mut c_void, _is_write: c_int, _uc: *mut c_void) -> c_int {
    let a = addr as usize;
    if in_swap(a, a.wrapping_add(1)) {
        // the swap's own thread is never held back: nothing would end the swap, and it holds the
        // table's lock and the tracker's hold, so every other thread that needs them would stop too
        if SW_OWNER.load(SeqCst) == sys::tid() as usize {
            return 0;
        }
        while in_swap(a, a.wrapping_add(1)) {
            sys::yield_now();
        }
        return 1;
    }
    let t = sys::now_ns();
    for r in RECENT.iter() {
        let e = r.end.load(SeqCst);
        if e != 0 && t.wrapping_sub(e) < RECENT_NS && a >= r.lo.load(SeqCst) && a < r.hi.load(SeqCst) {
            return 1;
        }
    }
    0
}

/// Before the host writes `[a, a + len)` itself. Runs in a signal handler: `a + len` wraps.
///
/// # Safety
/// `addr` and `len` are the write's range.
unsafe extern "C" fn swap_prep(addr: *mut c_void, len: usize) {
    let a = addr as usize;
    if SW_OWNER.load(SeqCst) == sys::tid() as usize {
        return;
    }
    while len != 0 && in_swap(a, a.wrapping_add(len)) {
        sys::yield_now();
    }
}

/// For the crash report. Runs in a crash: no allocation, no locks, no `log!`, one `write` per line.
///
/// # Safety
/// `addr` is the faulting address.
unsafe extern "C" fn fault_explain(addr: *mut c_void) {
    super::capi::vkm_explain_segment(addr);
    let a = addr as usize;
    let now = sys::now_ns();
    let n = NHIST_N.load(SeqCst);
    let mut shown = 0;
    for i in 0..NHIST.min(n) {
        let h = &HIST[(n - 1 - i) % NHIST];
        let lo = h.lo.load(SeqCst);
        let hi = h.hi.load(SeqCst);
        if a < lo || a >= hi {
            continue;
        }
        // another thread may be writing this entry: a null name is not followed
        let who = h.who.load(SeqCst);
        let mut l = Line::<384>::new();
        let _ = writeln!(
            l,
            "[dm] fault placed: swap {} of the last {} over it: {:#x}-{:#x}, {:.1} s ago, run by {}",
            i + 1,
            n.min(NHIST),
            lo,
            hi,
            (now.wrapping_sub(h.end.load(SeqCst)) as f64) / 1e9,
            if who == 0 { "" } else { name(who) }
        );
        l.send();
        shown += 1;
        if shown >= 6 {
            break;
        }
    }
    if shown == 0 {
        let mut l = Line::<384>::new();
        let _ = writeln!(l, "[dm] fault placed: none of the last {} swaps (of {}) covered it", n.min(NHIST), n);
        l.send();
    }
}

/// A `'static` name stored by [`begin`], as text. No allocation: the buffer takes what it takes.
fn name(who: usize) -> &'static str {
    // SAFETY: begin stored a 'static C string here.
    unsafe { std::ffi::CStr::from_ptr(who as *const c_char) }.to_str().unwrap_or("")
}

static HOOKS: Once = Once::new();

unsafe extern "C" {
    // dm.h
    fn dm_fault_hook_register(f: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int);
    fn dm_fault_explain_register(f: unsafe extern "C" fn(*mut c_void));
    fn dm_guest_write_prep_register(f: unsafe extern "C" fn(*mut c_void, usize));
}

/// The swap's hooks go in before the dirty tracker's: hooks run in the order they were registered.
pub fn hooks() {
    HOOKS.call_once(|| {
        // SAFETY: the functions live as long as the process.
        unsafe {
            dm_fault_hook_register(swap_fault);
            dm_guest_write_prep_register(swap_prep);
            dm_fault_explain_register(fault_explain);
        }
    });
}

// ---- the swap ----

/// The range being swapped. `who` names what runs it, a `'static` C string.
///
/// # Safety
/// `who` lives for the process.
pub unsafe fn begin(lo: usize, hi: usize, who: *const c_char) {
    hooks();
    lock();
    // the order is the protocol: hi goes to 0 first, so a fault seen meanwhile reads no range
    SW_HI.store(0, SeqCst);
    SW_LO.store(lo, SeqCst);
    SW_OWNER.store(sys::tid() as usize, SeqCst);
    SW_HI.store(hi, SeqCst);
    SW_WHO.store(who as usize, SeqCst);
    SW_READS.store(prot::reads(), SeqCst);
    SW_FAIL.store(0, Relaxed);
}

/// The swap ends: the finished ring first, then the range, then the lock.
pub fn end() {
    let k = NRECENT_N.fetch_add(1, SeqCst) % NRECENT;
    let lo = SW_LO.load(SeqCst);
    let hi = SW_HI.load(SeqCst);
    let now = sys::now_ns();
    RECENT[k].end.store(0, SeqCst);
    RECENT[k].lo.store(lo, SeqCst);
    RECENT[k].hi.store(hi, SeqCst);
    RECENT[k].end.store(now, SeqCst);
    let h = NHIST_N.fetch_add(1, SeqCst) % NHIST;
    HIST[h].lo.store(lo, SeqCst);
    HIST[h].hi.store(hi, SeqCst);
    HIST[h].end.store(now, SeqCst);
    HIST[h].who.store(SW_WHO.load(SeqCst), SeqCst);
    SW_HI.store(0, SeqCst);
    SW_LO.store(0, SeqCst);
    SW_OWNER.store(0, SeqCst);
    unlock();
}

/// Marks when the end state may differ from what a snapshot holds: not exact, a call failed, a
/// snapshot read ran during the swap, or one runs now.
///
/// # Safety
/// The range is the one [`begin`] took.
pub unsafe fn end_ok(exact: bool) {
    let lo = SW_LO.load(SeqCst);
    let hi = SW_HI.load(SeqCst);
    let r = prot::reads();
    if !exact || SW_FAIL.load(Relaxed) != 0 || r != SW_READS.load(SeqCst) || r & 1 != 0 {
        prot::mark(lo as u64, (hi.wrapping_sub(lo)) as u64);
    }
}

// ---- the swap's own memory calls: the system calls without the mark ----

/// # Safety
/// As `mprotect`.
pub unsafe fn sw_mprotect(a: usize, n: usize, prot: i32) -> c_long {
    match sys::mprotect(a, n, prot) {
        Ok(()) => 0,
        Err(e) => {
            SW_FAIL.store(1, Relaxed);
            -(e as c_long)
        }
    }
}

unsafe extern "C" {
    // plat.h
    fn plat_mem_name_guest(p: *mut c_void, n: usize);
}

/// Anonymous pages over `[a, a + n)` of the guest block, named so that they merge with their
/// neighbours. `usize::MAX` for MAP_FAILED.
///
/// # Safety
/// `a` is in the guest block.
pub unsafe fn sw_mmap_fixed(a: usize, n: usize) -> usize {
    match sys::mmap(a, n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED, -1, 0) {
        Ok(r) if r == a => {
            // SAFETY: the pages are mapped at a.
            unsafe { plat_mem_name_guest(a as *mut c_void, n) };
            r
        }
        _ => {
            SW_FAIL.store(1, Relaxed);
            usize::MAX
        }
    }
}

// ---- the hole check ----

/// The driver after a free: -1 not known yet, 0 takes the range down, 1 keeps its reservation.
static RESV: AtomicUsize = AtomicUsize::new(usize::MAX);
static RESV_N: AtomicUsize = AtomicUsize::new(0);

/// Four give-backs after a free that all find the whole range PROT_NONE: the driver keeps its
/// reservations, no hole can open, and the rest of the run takes the msync shortcut.
const RESV_LEARN: usize = 4;

/// The line of the text that holds `a`, without its newline, or nothing.
fn maps_line_of(a: usize) -> String {
    let Some(f) = sys::maps() else { return String::new() };
    let mut t = super::prot::Lines::new(f);
    let mut ln = [0u8; super::prot::LINE];
    while let Some(k) = t.line(&mut ln) {
        let Some((lo, hi, _)) = super::prot::parse(&ln[..k]) else { continue };
        if a as u64 >= lo && (a as u64) < hi {
            let mut s = String::from_utf8_lossy(&ln[..k]).into_owned();
            if s.ends_with('\n') {
                s.pop();
            }
            return s;
        }
    }
    String::new()
}

/// How many odd ranges have been said: the [RED] line is printed for the first eight only.
static ODD_N: AtomicUsize = AtomicUsize::new(0);

/// A range reserved with MAP_FIXED_NOREPLACE before a swap maps it again where the driver may have
/// taken it down. `freed`: the Vulkan memory was freed.
///
/// # Safety
/// `what` is a `'static` C string.
pub unsafe fn hole_check(lo: usize, n: usize, freed: bool, what: *const c_char) {
    const MAP_FIXED_NOREPLACE: i32 = 0x100000;
    const EEXIST: i32 = libc::EEXIST;
    const MS_ASYNC: i32 = libc::MS_ASYNC;
    let freed_in = freed;
    let mut freed = freed;
    match sys::mmap(lo, n, 0, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0) {
        Ok(r) if r == lo => {
            if freed && RESV.load(Relaxed) == usize::MAX {
                RESV.store(0, Relaxed);
                mlog!("placed memory: the driver's vkFreeMemory takes a pool's range down: each give-back checks the range against the text when it finds it occupied");
            }
            return;
        }
        Ok(r) => {
            // a kernel before 4.17 took the flag as a hint
            let _ = sys::munmap(r, n);
            return;
        }
        Err(e) if e != EEXIST => return,
        Err(_) => {}
    }
    if freed && RESV.load(Relaxed) == 1 {
        freed = false; // the driver keeps its reservations: no hole after a free
    }
    // msync answers ENOMEM when a page of the range is unmapped: without a free, a range that is mapped
    // whole is what the driver left, and there is nothing to look at
    if !freed && sys::msync(lo, n, MS_ASYNC).is_ok() {
        return;
    }
    let mut out = [Run { lo: 0, hi: 0, prot: -1 }; 64];
    let k = prot::from_text(&TextOfMaps, &SNAPSHOTS.lines, Range { lo: lo as u64, hi: (lo + n) as u64 }, &mut out);
    // after a free only the driver's reservation may be there, all of the range and PROT_NONE; before
    // one any mapped piece passes
    let mut i = 0;
    while i < k && (!freed || out[i].prot == 0) && out[i].prot >= 0 {
        i += 1;
    }
    if k != 0 && i == k {
        if freed_in && RESV.load(Relaxed) == usize::MAX && k == 1 {
            let c = RESV_N.fetch_add(1, Relaxed) + 1;
            if c >= RESV_LEARN {
                RESV.store(1, Relaxed);
                let ln = maps_line_of(lo);
                mlog!(
                    "placed memory: the driver keeps a pool's range reserved after vkFreeMemory ({c} give-backs; its line: {ln}): no hole can open, the range is no longer checked against the text"
                );
            }
        }
        return;
    }
    SW_FAIL.store(1, Relaxed);
    // An intruder after a free, seen while still learning the driver: the run keeps the text check.
    if freed_in && k > 0 && RESV.load(Relaxed) == usize::MAX {
        RESV.store(0, Relaxed);
        mlog!("placed memory: another mapping was found in a pool's range after vkFreeMemory while learning the driver: each give-back keeps checking the range against the text");
    }
    if ODD_N.fetch_add(1, SeqCst) < 8 {
        let odd = if i < k { (out[i].lo, out[i].hi, out[i].prot) } else { (0, 0, -2) };
        mred!(
            "{} {:#x}+{:#x}: the range is not as the driver left it (another mapping took all or part of it while it was not mapped; first odd piece {:#x}-{:#x} prot {}, {} pieces): the guest's pages replace it",
            name(what as usize),
            lo,
            n,
            odd.0,
            odd.1,
            odd.2,
            k
        );
    }
}

/// The maps, as the snapshot's text.
struct TextOfMaps;

impl prot::Text for TextOfMaps {
    type Read = sys::Maps;
    fn open(&self) -> Option<sys::Maps> {
        sys::maps()
    }
    fn settle(&self) {
        sys::settle();
    }
}

// ---- the library's own memory calls ----

/// # Safety
/// As the C's `mmap`. Fails with MAP_FAILED, never null; errno is the system's, and a successful call
/// leaves it untouched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mmap(a: *mut c_void, n: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void {
    match sys::mmap(a as usize, n, prot, flags, fd, off) {
        Ok(r) => {
            prot::mark(r as u64, n as u64);
            r as *mut c_void
        }
        Err(_) => {
            // a failed fixed map may have unmapped its target already
            if flags & MAP_FIXED != 0 {
                prot::mark(a as u64, n as u64);
            }
            MAP_FAILED
        }
    }
}

/// # Safety
/// As the C's `mmap64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mmap64(a: *mut c_void, n: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void {
    mmap(a, n, prot, flags, fd, off)
}

/// # Safety
/// As the C's `munmap`. Fails with -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn munmap(a: *mut c_void, n: usize) -> c_int {
    let r = sys::munmap(a as usize, n);
    prot::mark(a as u64, n as u64);
    if r.is_err() {
        -1
    } else {
        0
    }
}

/// # Safety
/// As the C's `mprotect`. Fails with -1. Called inside the dirty tracker's signal handler.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mprotect(a: *mut c_void, n: usize, prot: i32) -> c_int {
    let r = sys::mprotect(a as usize, n, prot);
    prot::mark(a as u64, n as u64);
    if r.is_err() {
        -1
    } else {
        0
    }
}

/// # Safety
/// As the C's `mremap`: five fixed parameters, the variadic one in the same register on arm64. The
/// flags go to the system as they came. Fails with MAP_FAILED.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mremap(a: *mut c_void, n: usize, nn: usize, flags: i32, to: *mut c_void) -> *mut c_void {
    let to = if flags & MREMAP_FIXED != 0 { to as usize } else { 0 };
    match sys::mremap(a as usize, n, nn, flags, to) {
        Ok(r) => {
            prot::mark(a as u64, n as u64);
            // the new range is marked whether the map moved or not
            prot::mark(r as u64, nn as u64);
            r as *mut c_void
        }
        Err(_) => {
            prot::mark(a as u64, n as u64);
            if to != 0 {
                prot::mark(to as u64, nn as u64);
            }
            MAP_FAILED
        }
    }
}

// ---- the protection snapshot ----

/// The runs of `[lo, hi)` from the snapshot, or from the text when it is off or stale. 0: it could not
/// be read.
///
/// # Safety
/// `out` holds `max` runs.
pub unsafe extern "C" fn vkm_prot_runs(lo: usize, hi: usize, out: *mut Run, max: c_int) -> c_int {
    let mut said = |s: Said| match s {
        Said::GaveUp => mred!("placed memory: the protections snapshot could not be read 8 times in a row: read from the text from now on"),
        Said::Differs { ours, text, at, a, b } => mred!(
            "placed memory: the protections snapshot of {lo:#x}-{hi:#x} ({ours} runs) differs from /proc/self/maps ({text} runs) from run {at} on: snapshot {alo:#x}-{ahi:#x} prot {aprot}, text {blo:#x}-{bhi:#x} prot {bprot}; read from the text from now on",
            lo = lo,
            hi = hi,
            ours = ours,
            text = text,
            at = at,
            alo = a.map_or(0, |x| x.lo),
            ahi = a.map_or(0, |x| x.hi),
            aprot = a.map_or(-2, |x| x.prot),
            blo = b.map_or(0, |x| x.lo),
            bhi = b.map_or(0, |x| x.hi),
            bprot = b.map_or(-2, |x| x.prot)
        ),
        Said::Count { reads, answers, hits } => mlog!(
            "placed memory: protections from the snapshot, {reads} reads of the text for {answers} answers ({hits} hits)"
        ),
    };
    let n = SNAPSHOTS.runs(
        &TextOfMaps,
        || {
            let mut base = std::ptr::null_mut();
            let mut size = 0;
            // SAFETY: the caller's two out parameters.
            crate::kernel::svc_guest_range(&mut base, &mut size);
            (size != 0).then(|| Range { lo: base as u64, hi: (base as u64) + size as u64 })
        },
        Range { lo: lo as u64, hi: hi as u64 },
        // SAFETY: the caller's array of `max` runs.
        unsafe { std::slice::from_raw_parts_mut(out, max as usize) },
        &mut said,
    );
    n as c_int
}

/// 1 = the runs were read and all are mapped. With none read, `[lo, hi)` is taken as read-write (0).
///
/// # Safety
/// `runs` holds `*n` runs and `*n` is at most MAXRUN.
pub unsafe extern "C" fn vkm_prot_known(runs: *mut Run, n_ptr: *mut c_int, lo: usize, hi: usize) -> c_int {
    let mut n = (*n_ptr).max(0) as usize;
    // SAFETY: the caller's array.
    let ok = unsafe { prot::known(std::slice::from_raw_parts_mut(runs, n.max(1)), &mut n, Range { lo: lo as u64, hi: hi as u64 }) };
    unsafe { std::ptr::write(n_ptr, n as c_int) };
    c_int::from(ok)
}

/// Puts the protections back through the swap's own calls, which do not mark.
///
/// # Safety
/// `runs` holds `n` runs.
pub unsafe extern "C" fn vkm_prot_apply(runs: *const Run, n: c_int) {
    // SAFETY: the caller's array.
    for r in unsafe { std::slice::from_raw_parts(runs, n as usize) } {
        if r.prot >= 0 && r.prot != PROT_READ | PROT_WRITE {
            let _ = sw_mprotect(r.lo as usize, (r.hi - r.lo) as usize, r.prot);
        }
    }
}

/// Takes the write protection off, through the swap's own calls.
///
/// # Safety
/// `runs` holds `n` runs.
pub unsafe extern "C" fn vkm_prot_readonly(runs: *const Run, n: c_int) {
    // SAFETY: the caller's array.
    for r in unsafe { std::slice::from_raw_parts(runs, n as usize) } {
        if r.prot >= 0 && r.prot & PROT_WRITE != 0 {
            let _ = sw_mprotect(r.lo as usize, (r.hi - r.lo) as usize, r.prot & !PROT_WRITE);
        }
    }
}
