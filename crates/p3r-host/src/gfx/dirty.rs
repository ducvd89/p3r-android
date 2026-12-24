//! Write-protect tracking of guest memory.
//!
//! Textures live in the game's memory pools and the console's GPU reads whatever the pool holds, so the
//! game writes streamed assets into storage that is still being sampled. After an upload a texture's
//! pages are made read-only; the game's write faults, stamps the pages with a generation and makes them
//! writable again, and before the next use the texture is uploaded again if a page under it is newer than
//! the upload.
//!
//! The fault path runs in a signal handler: atomics, `mprotect` and raw writes only. No allocation, no
//! lock, no `log!`, no thread-local, no panic path (page states are reached with `get`), errno put back.
//!
//! Order of a page's state and its protection: whoever changes a protection first makes the state BUSY and
//! sets the final state only after `mprotect` has returned; others wait while they see BUSY. So a page in
//! NONE is always writable and one in PROT always read-only. With the state set first, another thread's
//! unprotect could slip in between and leave a read-only page marked NONE: a game thread writing it then
//! faults forever, and a system call reading into it fails with EFAULT.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void};
use std::fmt::Write;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize};
use std::{ptr, slice};

const NONE: u8 = 0;
const PROT: u8 = 1;
const BUSY: u8 = 2;
/// BUSY lasts one `mprotect`; past this the fault is reported as not ours, so the crash report tells.
const BUSY_WAIT_NS: u64 = 2_000_000_000;
/// The generation of a page whose protection failed: it is writable and never faults, so every texture
/// over it counts as written at every check, until a later protection succeeds and stamps it.
const UNPROTECTED: u64 = u64::MAX;

/// Ranges are kept in blocks of slots that are never moved or freed, so the handler reads them unlocked.
const BLOCK_SHIFT: u32 = 10;
const BLOCK: usize = 1 << BLOCK_SHIFT;
const BLOCKS: usize = 256;
const MAX_RANGES: usize = BLOCK * BLOCKS;

/// How the tracker trades upload volume against the number of memory maps.
pub struct Config {
    /// The size protection changes in once `block_at` regions have been protected. The GPU driver's
    /// maps never merge again once split, and page by page a game reaches the system's limit of 65,530;
    /// in blocks, splits land on block boundaries only. 0, or not above a page: always by the page.
    pub block: usize,
    /// Separate regions protected for the first time before blocks start (they cost extra uploads).
    pub block_at: u64,
    /// How far a write fault releases the run of protected pages around it, each way, in one
    /// `mprotect`: releasing one page in the middle of a protected run adds two maps.
    pub fault_run: usize,
}

const CONFIG: Config = Config { block: 64 << 10, block_at: 8192, fault_run: 128 << 10 };

struct Pages {
    state: Box<[AtomicU8]>,
    gen_: Box<[AtomicU64]>,
    /// Protected at least once: counts regions for `block_at`.
    ever: Box<[AtomicU8]>,
}

impl Pages {
    fn new(n: usize) -> Pages {
        Pages {
            state: (0..n).map(|_| AtomicU8::new(NONE)).collect(),
            gen_: (0..n).map(|_| AtomicU64::new(0)).collect(),
            ever: (0..n).map(|_| AtomicU8::new(0)).collect(),
        }
    }
}

/// One registered memory pool. Ranges are whole host pages but pools are only 4 KB aligned, so
/// neighbours can share their first and last page and one address can lie in several ranges.
pub struct Range {
    base: AtomicUsize,
    end: AtomicUsize,
    /// The pool's exact start: what tells it from a neighbour with the same rounded base.
    mem: AtomicUsize,
    /// A replaced array is leaked: the handler may still be reading it.
    pages: AtomicPtr<Pages>,
    live: AtomicU32,
    /// A protection in it failed and that has been logged.
    red: AtomicBool,
    /// The clock at registration. Generations start at 0, so a stamp older than this (content checked in
    /// an earlier pool this memory held) would miss writes made in between: it counts as written.
    born: AtomicU64,
}

impl Range {
    fn new() -> Range {
        Range {
            base: AtomicUsize::new(0),
            end: AtomicUsize::new(0),
            mem: AtomicUsize::new(0),
            pages: AtomicPtr::new(ptr::null_mut()),
            live: AtomicU32::new(0),
            red: AtomicBool::new(false),
            born: AtomicU64::new(0),
        }
    }

    fn live(&self) -> bool {
        self.live.load(Acquire) != 0
    }

    /// Call only after `live` was seen: its release store publishes these.
    fn view(&self) -> Option<View<'_>> {
        let p = self.pages.load(Acquire);
        // SAFETY: a published `Pages` is never freed.
        let pages = unsafe { p.as_ref() }?;
        Some(View { base: self.base.load(Relaxed), end: self.end.load(Relaxed), pages })
    }

    fn covers(&self, a: usize, len: usize) -> bool {
        self.live() && a >= self.base.load(Relaxed) && a.wrapping_add(len) <= self.end.load(Relaxed)
    }
}

#[derive(Clone, Copy)]
struct View<'a> {
    base: usize,
    end: usize,
    pages: &'a Pages,
}

/// Failed `mprotect` calls: how many, and the last one.
struct Failures {
    n: AtomicU64,
    errno: AtomicI32,
    prot: AtomicI32,
    addr: AtomicUsize,
    len: AtomicUsize,
}

impl Failures {
    const fn new() -> Failures {
        Failures {
            n: AtomicU64::new(0),
            errno: AtomicI32::new(0),
            prot: AtomicI32::new(0),
            addr: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
        }
    }
}

pub struct Tracker {
    blocks: [AtomicPtr<Range>; BLOCKS],
    /// Slots in use, live or retired.
    nr: AtomicUsize,
    /// 0 until [`Tracker::init`].
    page: AtomicUsize,
    shift: AtomicU32,
    /// The block size in force less one; 0 = by the page.
    block_mask: AtomicUsize,
    /// Pages a write fault releases each way.
    fault_pages: AtomicUsize,
    block_wanted: AtomicUsize,
    block_at: AtomicU64,
    /// Regions protected for the first time (under `mu`).
    regions: AtomicU64,
    /// The write generation.
    clock: AtomicU64,
    faults: AtomicU64,
    preps: AtomicU64,
    overflow_logged: AtomicBool,
    busy_logged: AtomicBool,
    /// Serializes registration, retirement and protection. The fault path never takes it. A pthread
    /// mutex because `hold` and `unhold` lock and unlock it in separate calls.
    mu: UnsafeCell<libc::pthread_mutex_t>,
    mp_calls: AtomicU64,
    mp_pages: AtomicU64,
    mp_ns: AtomicU64,
    failed: Failures,
}

// SAFETY: every field is an atomic but the pthread mutex, which is made to be shared.
unsafe impl Sync for Tracker {}

fn errno_ptr() -> *mut c_int {
    // SAFETY: returns this thread's errno; async-signal-safe.
    #[cfg(target_os = "android")]
    return unsafe { libc::__errno() };
    // SAFETY: as above.
    #[cfg(not(target_os = "android"))]
    return unsafe { libc::__error() };
}

fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid out pointer; clock_gettime is async-signal-safe.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(t.tv_nsec as u64)
}

/// Text built on the stack and written with one `write(2)`: for the signal handler. `N` is the buffer.
pub(crate) struct Line<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Write for Line<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for (d, &c) in self.b.iter_mut().skip(self.n).zip(s.as_bytes()) {
            *d = c;
            self.n += 1;
        }
        Ok(())
    }
}

impl<const N: usize> Line<N> {
    pub(crate) fn new() -> Line<N> {
        Line { b: [0; N], n: 0 }
    }

    pub(crate) fn send(&self) {
        // SAFETY: the first `n` bytes of the buffer (`n` never passes its length).
        unsafe { libc::write(2, self.b.as_ptr().cast(), self.n.min(self.b.len())) };
    }
}

impl Tracker {
    pub const fn new() -> Tracker {
        Tracker {
            blocks: [const { AtomicPtr::new(ptr::null_mut()) }; BLOCKS],
            nr: AtomicUsize::new(0),
            page: AtomicUsize::new(0),
            shift: AtomicU32::new(0),
            block_mask: AtomicUsize::new(0),
            fault_pages: AtomicUsize::new(0),
            block_wanted: AtomicUsize::new(0),
            block_at: AtomicU64::new(0),
            regions: AtomicU64::new(0),
            clock: AtomicU64::new(1),
            faults: AtomicU64::new(0),
            preps: AtomicU64::new(0),
            overflow_logged: AtomicBool::new(false),
            busy_logged: AtomicBool::new(false),
            mu: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
            mp_calls: AtomicU64::new(0),
            mp_pages: AtomicU64::new(0),
            mp_ns: AtomicU64::new(0),
            failed: Failures::new(),
        }
    }

    /// Before the first range and before any hook can run.
    pub fn init(&self, c: &Config) {
        // SAFETY: a plain query.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        let shift = page.trailing_zeros();
        self.shift.store(shift, SeqCst);
        let wanted = if c.block > page && c.block.is_power_of_two() { c.block - 1 } else { 0 };
        self.block_wanted.store(wanted, SeqCst);
        self.block_at.store(c.block_at, SeqCst);
        if c.block_at == 0 {
            self.block_mask.store(wanted, SeqCst);
        }
        self.fault_pages.store(c.fault_run >> shift, SeqCst);
        self.page.store(page, SeqCst);
    }

    fn lock(&self) {
        // SAFETY: a statically initialized mutex.
        unsafe { libc::pthread_mutex_lock(self.mu.get()) };
    }

    fn unlock(&self) {
        // SAFETY: as above, held by this thread.
        unsafe { libc::pthread_mutex_unlock(self.mu.get()) };
    }

    fn range(&self, i: usize) -> Option<&Range> {
        let block = self.blocks.get(i >> BLOCK_SHIFT)?.load(Acquire);
        // SAFETY: a published block holds `BLOCK` ranges and is never freed.
        (!block.is_null()).then(|| unsafe { &*block.add(i & (BLOCK - 1)) })
    }

    fn ranges(&self) -> impl Iterator<Item = &Range> {
        (0..self.nr.load(SeqCst)).map_while(|i| self.range(i))
    }

    fn live_ranges(&self) -> impl Iterator<Item = &Range> {
        self.ranges().filter(|r| r.live())
    }

    /// The live range holding all of `[a, a+len)`.
    fn find(&self, a: usize, len: usize) -> Option<&Range> {
        self.ranges().find(|r| r.covers(a, len))
    }

    fn page_of(&self, v: &View<'_>, a: usize) -> usize {
        a.wrapping_sub(v.base) >> self.shift.load(SeqCst)
    }

    fn address(&self, v: &View<'_>, p: usize) -> usize {
        v.base.wrapping_add(p << self.shift.load(SeqCst))
    }

    /// `mprotect`, counted; the errno when it failed. errno is put back: this runs in the fault handler
    /// and the interrupted code may be reading it.
    fn mprotect(&self, a: usize, len: usize, prot: c_int) -> Result<(), c_int> {
        let e = errno_ptr();
        // SAFETY: this thread's errno.
        let saved = unsafe { *e };
        let t = now_ns();
        // SAFETY: whole pages of a registered pool; a bad address only makes the call fail.
        let failed = unsafe { libc::mprotect(a as *mut c_void, len, prot) } != 0;
        let mut r = Ok(());
        if failed {
            // SAFETY: as above.
            let err = match unsafe { *e } {
                0 => -1,
                n => n,
            };
            let f = &self.failed;
            f.errno.store(err, SeqCst);
            f.addr.store(a, SeqCst);
            f.len.store(len, SeqCst);
            f.prot.store(prot, SeqCst);
            f.n.fetch_add(1, SeqCst);
            r = Err(err);
        }
        self.mp_ns.fetch_add(now_ns().wrapping_sub(t), SeqCst);
        self.mp_calls.fetch_add(1, SeqCst);
        self.mp_pages.fetch_add((len >> self.shift.load(SeqCst)) as u64, SeqCst);
        // SAFETY: as above.
        unsafe { *e = saved };
        r
    }

    fn writable(&self, a: usize, len: usize) -> bool {
        self.mprotect(a, len, libc::PROT_READ | libc::PROT_WRITE).is_ok()
    }

    fn stamp(&self, v: &View<'_>, p: usize) {
        let Some(g) = v.pages.gen_.get(p) else { return };
        g.store(self.clock.fetch_add(1, SeqCst).wrapping_add(1), SeqCst);
        // The clock moves again once the generation is stored: a checker may have found "clean" at the
        // value the first increment made, and the page stays writable until the next upload.
        self.clock.fetch_add(1, SeqCst);
    }

    /// Spins until page `p` leaves BUSY; false when it did not in time.
    fn wait_busy(&self, v: &View<'_>, p: usize) -> bool {
        let Some(state) = v.pages.state.get(p) else { return false };
        let (mut t0, mut n) = (0u64, 1u32);
        while state.load(SeqCst) == BUSY {
            if n & 0x3ff == 0 {
                let now = now_ns();
                if t0 == 0 {
                    t0 = now;
                }
                if now.wrapping_sub(t0) > BUSY_WAIT_NS {
                    if !self.busy_logged.swap(true, SeqCst) {
                        let mut l = Line::<384>::new();
                        let _ = writeln!(
                            l,
                            "[dm] [RED] dirty-page tracking: page {:#x} stuck 'busy' for over {} ms, no longer waiting",
                            self.address(v, p),
                            BUSY_WAIT_NS / 1_000_000
                        );
                        l.send();
                    }
                    return false;
                }
                // SAFETY: a plain system call.
                unsafe { libc::sched_yield() };
            }
            n = n.wrapping_add(1);
        }
        true
    }

    /// Makes page `p`, which the caller took from PROT to BUSY, writable. When that fails it is still
    /// read-only and stays PROT (NONE is always writable), so that a fault on it reaches the crash report
    /// instead of running the write again forever.
    fn unprotect_one(&self, v: &View<'_>, p: usize) -> bool {
        let Some(state) = v.pages.state.get(p) else { return false };
        if !self.writable(self.address(v, p), self.page.load(SeqCst)) {
            state.store(PROT, SeqCst);
            return false;
        }
        self.stamp(v, p);
        state.store(NONE, SeqCst);
        true
    }

    /// Releases one page. A page another thread is changing is waited for and looked at again: if that
    /// thread was protecting it, it is PROT afterwards and still has to be released (a host write never
    /// reaches the fault handler). False when the page is not the tracker's or stayed read-only.
    fn release_one(&self, v: &View<'_>, p: usize, count: Option<&AtomicU64>) -> bool {
        let (Some(state), Some(generation)) = (v.pages.state.get(p), v.pages.gen_.get(p)) else { return false };
        loop {
            match state.compare_exchange(PROT, BUSY, SeqCst, SeqCst) {
                Ok(_) => {
                    if !self.unprotect_one(v, p) {
                        return false;
                    }
                    if let Some(c) = count {
                        c.fetch_add(1, SeqCst);
                    }
                    return true;
                }
                // Released by another thread between the fault and here: run the write again. A page
                // never protected (generation 0) is not ours.
                Err(s) if s != BUSY => return generation.load(SeqCst) != 0,
                Err(_) => {
                    if !self.wait_busy(v, p) {
                        return false;
                    }
                }
            }
        }
    }

    /// Releases pages `p..=q` with one `mprotect` per run of protected pages. A page another thread holds
    /// BUSY is handled after the run so far is finished, so no BUSY page is held while waiting.
    ///
    /// Every page's state is looked at: skipping a range on a per-range count of protected pages drew
    /// textures as noise.
    fn release(&self, v: &View<'_>, p: usize, q: usize, count: Option<&AtomicU64>) {
        let q = q.min(v.pages.state.len().wrapping_sub(1));
        let done = |first: usize, n: usize| {
            for k in first..first + n {
                if let Some(state) = v.pages.state.get(k) {
                    self.stamp(v, k);
                    state.store(NONE, SeqCst);
                }
            }
            if let Some(c) = count {
                c.fetch_add(n as u64, SeqCst);
            }
        };
        let mut run = None;
        for i in p..=q.wrapping_add(1) {
            let state = if i <= q { v.pages.state.get(i) } else { None };
            let mut seen = state.map_or(NONE, |s| s.load(SeqCst));
            let mut took = false;
            if seen == PROT
                && let Some(s) = state
            {
                match s.compare_exchange(PROT, BUSY, SeqCst, SeqCst) {
                    Ok(_) => took = true,
                    Err(now) => seen = now,
                }
            }
            if took {
                run.get_or_insert(i);
                continue;
            }
            if let Some(first) = run.take() {
                let shift = self.shift.load(SeqCst);
                if self.writable(self.address(v, first), (i - first) << shift) {
                    done(first, i - first);
                } else {
                    // Protection changes map by map, so part of the run may have become writable: page
                    // by page, each state as it ends up.
                    for k in first..i {
                        if self.writable(self.address(v, k), self.page.load(SeqCst)) {
                            done(k, 1);
                        } else if let Some(s) = v.pages.state.get(k) {
                            s.store(PROT, SeqCst);
                        }
                    }
                }
            }
            if seen == BUSY {
                self.release_one(v, i, count);
            }
        }
    }

    /// Pages `p..=q` widened to their blocks, within the range.
    fn widen(&self, v: &View<'_>, p: usize, q: usize) -> (usize, usize) {
        let mask = self.block_mask.load(SeqCst);
        if mask == 0 {
            return (p, q);
        }
        let a = (self.address(v, p) & !mask).max(v.base);
        let mut b = self.address(v, q) | mask;
        if b >= v.end {
            b = v.end.wrapping_sub(1);
        }
        (self.page_of(v, a), self.page_of(v, b))
    }

    /// The protected pages next to `p..=q`, up to the fault run each way. A run is what one protection
    /// call covered, so releasing all of it splits no map.
    fn fault_run(&self, v: &View<'_>, p: usize, q: usize) -> (usize, usize) {
        let np = v.end.wrapping_sub(v.base) >> self.shift.load(SeqCst);
        let max = self.fault_pages.load(SeqCst);
        let protected = |i: usize| v.pages.state.get(i).is_some_and(|s| s.load(SeqCst) == PROT);
        let (mut s, mut e) = (p, q);
        while s > 0 && p - s < max && protected(s - 1) {
            s -= 1;
        }
        while e + 1 < np && e - q < max && protected(e + 1) {
            e += 1;
        }
        (s, e)
    }

    /// The page-fault hook: true when the write can run again.
    pub fn on_fault(&self, a: usize, is_write: bool) -> bool {
        if !is_write {
            return false;
        }
        let e = errno_ptr();
        // SAFETY: this thread's errno.
        let saved = unsafe { *e };
        let mut ours = false;
        // Every range that shares the page is released: one left PROT would see no more faults and miss
        // the later writes.
        for r in self.live_ranges() {
            let Some(v) = r.view() else { continue };
            if a < v.base || a >= v.end {
                continue;
            }
            let f = self.page_of(&v, a);
            // A page this range never protected releases nothing around it.
            if v.pages.state.get(f).is_some_and(|s| s.load(SeqCst) == PROT) {
                let (p, q) = self.widen(&v, f, f);
                let (p, q) = self.fault_run(&v, p, q);
                self.release(&v, p, q, Some(&self.faults));
            }
            // Writable now (by us or another thread) claims the fault; still PROT tries the page alone.
            ours |= self.release_one(&v, f, Some(&self.faults));
        }
        // SAFETY: as above.
        unsafe { *e = saved };
        ours
    }

    /// Before the host writes `[a, a+len)` itself: a system call fails on a read-only page instead of
    /// faulting.
    pub fn prepare_write(&self, a: usize, len: usize) {
        if len == 0 {
            return;
        }
        let end = a.wrapping_add(len);
        for r in self.live_ranges() {
            let Some(v) = r.view() else { continue };
            if end <= v.base || a >= v.end {
                continue;
            }
            let p = self.page_of(&v, a.max(v.base));
            let q = self.page_of(&v, end.min(v.end) - 1);
            let (p, q) = self.widen(&v, p, q);
            self.release(&v, p, q, Some(&self.preps));
        }
    }

    /// Registers a memory pool.
    pub fn add(&self, mem: usize, size: usize) {
        self.lock();
        let n = self.nr.load(SeqCst);
        let slot = (0..n).find(|&i| self.range(i).is_some_and(|r| !r.live())).unwrap_or(n);
        if slot >= MAX_RANGES {
            if !self.overflow_logged.swap(true, SeqCst) {
                // Untracked textures count as written and are uploaded at every use.
                log!("[RED] dirty-page tracking ranges are full ({MAX_RANGES}), pool {mem:#x} not tracked");
            }
            self.unlock();
            return;
        }
        if let Some(block) = self.blocks.get(slot >> BLOCK_SHIFT)
            && block.load(Acquire).is_null()
        {
            // Published before `nr` counts the slot: the scans read `nr` first.
            let new: Vec<Range> = (0..BLOCK).map(|_| Range::new()).collect();
            block.store(new.leak().as_mut_ptr(), Release);
        }
        let Some(r) = self.range(slot) else {
            self.unlock();
            return;
        };
        let page = self.page.load(SeqCst);
        let base = mem & !(page - 1);
        let end = (mem + size + page - 1) & !(page - 1);
        let np = (end - base) >> self.shift.load(SeqCst);
        match r.view() {
            Some(v) if v.pages.state.len() >= np => {
                for i in 0..np {
                    if let (Some(s), Some(g), Some(e)) = (v.pages.state.get(i), v.pages.gen_.get(i), v.pages.ever.get(i)) {
                        s.store(NONE, SeqCst);
                        g.store(0, SeqCst);
                        e.store(0, SeqCst);
                    }
                }
            }
            _ => r.pages.store(Box::into_raw(Box::new(Pages::new(np))), Release),
        }
        r.base.store(base, Relaxed);
        r.end.store(end, Relaxed);
        r.mem.store(mem, Relaxed);
        r.red.store(false, SeqCst);
        // Published by the release store of `live`; stamps taken from now on are past it.
        r.born.store(self.clock.fetch_add(1, SeqCst) + 1, Relaxed);
        self.clock.fetch_add(1, SeqCst);
        if slot == n {
            self.nr.store(n + 1, SeqCst);
        }
        r.live.store(1, Release);
        self.unlock();
    }

    /// The pool is destroyed: its memory may serve something else, so it is made writable first.
    pub fn remove(&self, mem: usize) {
        self.lock();
        // By the exact start: a neighbour that shares a page may have the same rounded base.
        if let Some(r) = self.live_ranges().find(|r| r.mem.load(Relaxed) == mem) {
            let base = r.base.load(Relaxed);
            self.prepare_write(base, r.end.load(Relaxed) - base);
            r.live.store(0, Release);
        }
        self.unlock();
    }

    /// The tracked range holding the span, as a handle to keep.
    pub fn span(&self, a: usize, len: usize) -> Option<&Range> {
        if len == 0 { None } else { self.find(a, len) }
    }

    /// Makes the pages of `[a, a+len)` read-only.
    pub fn protect(&self, a: usize, len: usize) {
        // The range stays live through the last mprotect: retirement restores its pages under this same
        // lock and must not finish between the lookup and BUSY.
        self.lock();
        let found = self.span(a, len).and_then(|r| r.view().map(|v| (r, v)));
        let Some((r, v)) = found else {
            self.unlock();
            return;
        };
        let p = self.page_of(&v, a);
        let q = self.page_of(&v, a + len - 1);
        let (p, q) = self.widen(&v, p, q);
        let shift = self.shift.load(SeqCst);
        // Consecutive pages take one mprotect. A page already PROT ends the run. A BUSY one is waited
        // for (with the run so far protected first, so none of ours is BUSY meanwhile) and looked at
        // again: an unprotect in progress leaves it writable with a generation the caller's stamp may
        // cover, so skipped it would never fault and its texture would stay stale.
        let (mut run, mut fresh, mut blocks_from) = (None, false, None);
        let (mut failures, mut first_failure, mut stuck) = (0u32, (0, 0, 0), 0u32);
        let mut i = p;
        while i <= q + 1 {
            let state = if i <= q { v.pages.state.get(i) } else { None };
            let (took, seen) = match state.map(|s| s.compare_exchange(NONE, BUSY, SeqCst, SeqCst)) {
                Some(Ok(_)) => (true, NONE),
                Some(Err(s)) => (false, s),
                None => (false, NONE),
            };
            if took && v.pages.ever.get(i).is_some_and(|e| e.swap(1, SeqCst) == 0) {
                if !fresh {
                    fresh = true;
                    let regions = self.regions.fetch_add(1, SeqCst) + 1;
                    let wanted = self.block_wanted.load(SeqCst);
                    if regions == self.block_at.load(SeqCst) && wanted != 0 && self.block_mask.load(SeqCst) != wanted {
                        self.block_mask.store(wanted, SeqCst);
                        blocks_from = Some((regions, wanted + 1));
                    }
                }
            } else {
                fresh = false;
            }
            if took {
                run.get_or_insert(i);
            } else if let Some(first) = run.take() {
                let (ra, rn) = (self.address(&v, first), (i - first) << shift);
                let pages = (first..i).filter_map(|k| Some((k, v.pages.state.get(k)?, v.pages.gen_.get(k)?)));
                match self.mprotect(ra, rn, libc::PROT_READ) {
                    Ok(()) => {
                        for (k, state, generation) in pages {
                            if generation.load(SeqCst) == UNPROTECTED {
                                self.stamp(&v, k);
                            }
                            state.store(PROT, SeqCst);
                        }
                    }
                    // Not protected (ENOMEM at the map limit), though part may have become read-only:
                    // make the run writable again. Its pages count as written at every check. One that
                    // cannot be made writable stays PROT, so that its first write faults.
                    Err(err) => {
                        let all = self.writable(ra, rn);
                        for (k, state, generation) in pages {
                            let w = all || self.writable(self.address(&v, k), self.page.load(SeqCst));
                            generation.store(UNPROTECTED, SeqCst);
                            state.store(if w { NONE } else { PROT }, SeqCst);
                            stuck += u32::from(!w);
                        }
                        // The next check runs only if the clock moved.
                        self.clock.fetch_add(1, SeqCst);
                        if failures == 0 {
                            first_failure = (ra, rn, err);
                        }
                        failures += 1;
                    }
                }
            }
            if !took && i <= q && seen == BUSY && self.wait_busy(&v, i) {
                continue; // this page again
            }
            i += 1;
        }
        let red = failures != 0 && !r.red.swap(true, SeqCst);
        let (pool, base, end) = (r.mem.load(Relaxed), v.base, v.end);
        self.unlock();
        if let Some((regions, size)) = blocks_from {
            log!("dirty-page tracking: {regions} regions protected so far, from now on in blocks of {} KiB", size >> 10);
        }
        if red {
            // The process's mappings and their limit: each protection splits one.
            let maps = std::fs::read_to_string("/proc/self/maps").map_or(-1, |s| s.lines().count() as i64);
            let max = std::fs::read_to_string("/proc/sys/vm/max_map_count").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(-1i64);
            let (fa, fn_, err) = first_failure;
            log!(
                "[RED] dirty-page tracking: mprotect(read-only) of {fa:#x}+{fn_:#x} failed ({}; {failures} runs in this call, {} mprotect \
                 failures so far) in pool {pool:#x} (range {base:#x}-{end:#x}); process mappings {maps}, vm.max_map_count {max}: those pages \
                 stay writable and their textures upload again at every check{}",
                std::io::Error::from_raw_os_error(err),
                self.failed.n.load(SeqCst),
                if stuck != 0 { "; some could not be made writable again and stay protected (their first write unprotects them)" } else { "" }
            );
        }
    }

    /// Protection changes in blocks of at least `bytes` from now on (a power of two above a page; only
    /// grows). A coarser boundary is also a finer one, so no earlier split lies where the new blocks
    /// would not make one. Returns the block size in force (0 = by the page).
    pub fn block_at_least(&self, bytes: usize) -> usize {
        self.lock();
        let mask = self.block_mask.load(SeqCst);
        let mut cur = if mask != 0 { mask + 1 } else { 0 };
        let page = self.page.load(SeqCst);
        let grown = page != 0 && bytes > cur && bytes > page && bytes.is_power_of_two();
        if grown {
            self.block_wanted.store(bytes - 1, SeqCst);
            self.block_mask.store(bytes - 1, SeqCst);
            cur = bytes;
        }
        let regions = self.regions.load(SeqCst);
        self.unlock();
        if grown {
            log!("dirty-page tracking: in blocks of {} KiB from now on ({regions} regions protected so far)", bytes >> 10);
        }
        cur
    }

    pub fn block_bytes(&self) -> usize {
        match self.block_mask.load(SeqCst) {
            0 => 0,
            m => m + 1,
        }
    }

    /// Releases the block-aligned pages inside a destroyed texture, so that the allocator's reuse of them
    /// neither faults nor releases a live neighbour's run.
    pub fn unprotect_unused(&self, a: usize, len: usize) {
        let page = self.page.load(SeqCst);
        if a == 0 || len == 0 || page == 0 {
            return;
        }
        self.lock();
        if let Some(v) = self.span(a, len).and_then(Range::view) {
            let block = self.block_bytes().max(page);
            let from = ((a + block - 1) & !(block - 1)).max(v.base);
            let to = ((a + len) & !(block - 1)).min(v.end);
            if to > from {
                self.release(&v, self.page_of(&v, from), self.page_of(&v, to - 1), None);
            }
        }
        self.unlock();
    }

    /// For a swap of the pages under the tracker (a pool being placed in GPU memory): releases them and
    /// keeps the lock, so that nothing is protected until [`Tracker::unhold`]. A protection changed
    /// meanwhile would end up wrong on the new pages. The holder must not wait for anything that waits
    /// for [`Tracker::protect`]'s callers.
    pub fn hold(&self, a: usize, len: usize) {
        self.lock();
        if self.page.load(SeqCst) != 0 {
            self.prepare_write(a, len);
        }
    }

    pub fn unhold(&self) {
        self.unlock();
    }

    /// Releases every page, which lets the system merge the split maps again.
    pub fn release_all(&self) {
        self.lock();
        for v in self.live_ranges().filter_map(Range::view) {
            let np = (v.end - v.base) >> self.shift.load(SeqCst);
            if np > 0 {
                self.release(&v, 0, np - 1, None);
            }
        }
        self.unlock();
    }

    /// The current generation: a content's stamp, taken before protecting and before reading it.
    pub fn now(&self) -> u64 {
        self.clock.load(SeqCst)
    }

    /// The range to answer from: the kept handle while it still holds the span, else a new scan.
    fn holding<'a>(&'a self, kept: Option<&'a Range>, a: usize, len: usize) -> Option<&'a Range> {
        kept.filter(|r| r.covers(a, len)).or_else(|| self.find(a, len))
    }

    /// The written byte range since `stamp`, by pages, as offsets into the span: `None` when nothing was
    /// written. Untracked memory counts as written: better to upload more than to show stale content.
    pub fn bounds_since(&self, kept: Option<&Range>, a: usize, len: usize, stamp: u64) -> Option<(usize, usize)> {
        if len == 0 {
            return None;
        }
        let all = Some((0, len));
        let Some(r) = self.holding(kept, a, len) else { return all };
        if stamp < r.born.load(Relaxed) {
            return all;
        }
        let Some(v) = r.view() else { return all };
        let shift = self.shift.load(SeqCst);
        let (p, q) = (a.wrapping_sub(v.base) >> shift, (a + len - 1).wrapping_sub(v.base) >> shift);
        let Some(pages) = v.pages.gen_.get(p..=q) else { return all };
        let newer = |g: &AtomicU64| g.load(SeqCst) > stamp;
        let first = pages.iter().position(newer)?;
        let last = pages.iter().rposition(newer).unwrap_or(first);
        let (b0, b1) = (v.base + ((p + first) << shift), v.base + ((p + last + 1) << shift));
        Some((b0.saturating_sub(a), (b1 - a).min(len)))
    }

    /// Whether a page under the span was written after `stamp`.
    pub fn since(&self, kept: Option<&Range>, a: usize, len: usize, stamp: u64) -> bool {
        if len == 0 {
            return false;
        }
        let Some(r) = self.holding(kept, a, len) else { return true };
        if stamp < r.born.load(Relaxed) {
            return true;
        }
        let Some(v) = r.view() else { return true };
        let shift = self.shift.load(SeqCst);
        let (p, q) = (a.wrapping_sub(v.base) >> shift, (a + len - 1).wrapping_sub(v.base) >> shift);
        v.pages.gen_.get(p..=q).is_none_or(|g| g.iter().any(|g| g.load(SeqCst) > stamp))
    }

    /// For the crash report of a write fault no hook claimed: every range, live or retired, over `a`.
    /// Runs in the signal handler.
    pub fn explain(&self, a: usize) {
        let mut covering = 0;
        for (i, r) in self.ranges().enumerate() {
            let Some(v) = r.view() else { continue };
            if a < v.base || a >= v.end {
                continue;
            }
            let p = self.page_of(&v, a);
            let mut l = Line::<384>::new();
            let _ = writeln!(
                l,
                "[dm] fault dirty: range {i} {} pool {:#x} ({:#x}-{:#x}): page state {} (0 none, 1 protected, 2 busy), generation {} \
                 (clock {}), ever protected {}",
                if r.live() { "live" } else { "retired" },
                r.mem.load(Relaxed),
                v.base,
                v.end,
                v.pages.state.get(p).map_or(-1, |s| i32::from(s.load(SeqCst))),
                v.pages.gen_.get(p).map_or(0, |g| g.load(SeqCst)),
                self.now(),
                v.pages.ever.get(p).map_or(-1, |e| i32::from(e.load(SeqCst))),
            );
            l.send();
            covering += 1;
            if covering >= 8 {
                break;
            }
        }
        let f = &self.failed;
        let mut l = Line::<384>::new();
        let _ = writeln!(
            l,
            "[dm] fault dirty: {covering} ranges cover it; blocks of {} KiB; mprotect failures {}, the last errno {} on {:#x}+{:#x} to prot {}",
            self.block_bytes() >> 10,
            f.n.load(SeqCst),
            f.errno.load(SeqCst),
            f.addr.load(SeqCst),
            f.len.load(SeqCst),
            f.prot.load(SeqCst)
        );
        l.send();
    }

    /// The kept range, the range now, page states and generations, for `vka_tex.c`'s upload checks.
    fn describe(&self, kept: Option<&Range>, a: usize, len: usize, stamp: u64) -> String {
        let now = self.find(a, len);
        let (mut states, mut newest, mut pages, mut unprotected) = ([0u32; 3], 0, 0, 0);
        if let Some(v) = now.and_then(Range::view) {
            for i in self.page_of(&v, a)..=self.page_of(&v, a + len.max(1) - 1) {
                let (Some(s), Some(g)) = (v.pages.state.get(i), v.pages.gen_.get(i)) else { break };
                if let Some(c) = states.get_mut(usize::from(s.load(SeqCst))) {
                    *c += 1;
                }
                let g = g.load(SeqCst);
                newest = newest.max(g);
                unprotected += u32::from(g == UNPROTECTED);
                pages += 1;
            }
        }
        let bounds = |r: Option<&Range>| r.map_or((0, 0, 0), |r| (r.base.load(Relaxed), r.end.load(Relaxed), r.mem.load(Relaxed)));
        let f = &self.failed;
        let (kb, ke, _) = bounds(kept);
        let (nb, ne, nm) = bounds(now);
        format!(
            "mprotect failures {} (errno {}, last {:#x}+{:#x} prot {}); {unprotected} pages whose protection failed; kept range {} \
             ({kb:#x}-{ke:#x}), range now {nb:#x}-{ne:#x} (base mem {nm:#x}); {pages} pages: {} protected, {} writable, {} busy; newest \
             page generation {newest}, stamp {stamp}, clock {}",
            f.n.load(SeqCst),
            f.errno.load(SeqCst),
            f.addr.load(SeqCst),
            f.len.load(SeqCst),
            f.prot.load(SeqCst),
            if kept.is_some_and(Range::live) { "live" } else { "dead" },
            states[usize::from(PROT)],
            states[usize::from(NONE)],
            states[usize::from(BUSY)],
            self.now()
        )
    }
}

impl Default for Tracker {
    fn default() -> Tracker {
        Tracker::new()
    }
}

/// The game's tracker.
static TRACKER: Tracker = Tracker::new();

// ---- the hooks (crash.rs) ----

#[cfg(target_os = "android")]
mod hooks {
    use super::{CONFIG, TRACKER};
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        // crash.rs
        fn dm_fault_hook_register(f: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int);
        fn dm_fault_explain_register(f: unsafe extern "C" fn(*mut c_void));
        fn dm_guest_write_prep_register(f: unsafe extern "C" fn(*mut c_void, usize));
    }

    unsafe extern "C" fn on_fault(addr: *mut c_void, is_write: c_int, _uc: *mut c_void) -> c_int {
        c_int::from(TRACKER.on_fault(addr as usize, is_write != 0))
    }

    unsafe extern "C" fn prepare_write(addr: *mut c_void, len: usize) {
        TRACKER.prepare_write(addr as usize, len);
    }

    unsafe extern "C" fn explain(addr: *mut c_void) {
        TRACKER.explain(addr as usize);
    }

    /// At the first pool. The hooks run in registration order, so the moment of this call matters.
    pub fn start() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // SAFETY: the functions live as long as the process.
            unsafe {
                dm_fault_explain_register(explain);
                TRACKER.init(&CONFIG);
                dm_fault_hook_register(on_fault);
                dm_guest_write_prep_register(prepare_write);
            }
        });
    }
}

#[cfg(not(target_os = "android"))]
mod hooks {
    pub fn start() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| super::TRACKER.init(&super::CONFIG));
    }
}

// ---- the C interface ----

fn kept<'a>(span: *const c_void) -> Option<&'a Range> {
    // SAFETY: NULL or a handle from `nvn_dirty_span`: ranges are never freed.
    unsafe { span.cast::<Range>().as_ref() }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_add_range(mem: *const c_void, size: usize) {
    hooks::start();
    TRACKER.add(mem as usize, size);
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_remove_range(mem: *const c_void) {
    TRACKER.remove(mem as usize);
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_protect(addr: *const c_void, len: usize) {
    TRACKER.protect(addr as usize, len);
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_unprotect_unused(addr: *const c_void, len: usize) {
    TRACKER.unprotect_unused(addr as usize, len);
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_hold(addr: *const c_void, len: usize) {
    TRACKER.hold(addr as usize, len);
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_unhold() {
    TRACKER.unhold();
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_release_all() {
    TRACKER.release_all();
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_block_at_least(bytes: usize) -> usize {
    TRACKER.block_at_least(bytes)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_block_bytes() -> usize {
    TRACKER.block_bytes()
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_now() -> u64 {
    TRACKER.now()
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_since(addr: *const c_void, len: usize, stamp: u64) -> c_int {
    c_int::from(TRACKER.since(None, addr as usize, len, stamp))
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_span(addr: *const c_void, len: usize) -> *const c_void {
    TRACKER.span(addr as usize, len).map_or(ptr::null(), |r| ptr::from_ref(r).cast())
}

#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_since_span(span: *const c_void, addr: *const c_void, len: usize, stamp: u64) -> c_int {
    c_int::from(TRACKER.since(kept(span), addr as usize, len, stamp))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dirty_bounds_since(
    span: *const c_void,
    addr: *const c_void,
    len: usize,
    stamp: u64,
    lo: *mut usize,
    hi: *mut usize,
) -> c_int {
    let found = TRACKER.bounds_since(kept(span), addr as usize, len, stamp);
    (*lo, *hi) = found.unwrap_or((0, len));
    c_int::from(found.is_some())
}

/// Cumulative: game writes that faulted, pages released before host writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dirty_stats(faults: *mut u64, preps: *mut u64) {
    (*faults, *preps) = (TRACKER.faults.load(SeqCst), TRACKER.preps.load(SeqCst));
}

/// Cumulative: `mprotect` calls, pages they covered, time in them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dirty_mp_stats(calls: *mut u64, pages: *mut u64, ns: *mut u64) {
    (*calls, *pages, *ns) = (TRACKER.mp_calls.load(SeqCst), TRACKER.mp_pages.load(SeqCst), TRACKER.mp_ns.load(SeqCst));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dirty_mp_fail(fails: *mut u64, err: *mut c_int) {
    (*fails, *err) = (TRACKER.failed.n.load(SeqCst), TRACKER.failed.errno.load(SeqCst));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dirty_debug(span: *const c_void, addr: *const c_void, len: usize, stamp: u64, out: *mut c_char, n: usize) {
    if n == 0 {
        return;
    }
    let s = TRACKER.describe(kept(span), addr as usize, len, stamp);
    let m = s.len().min(n - 1);
    // SAFETY: the caller's buffer of `n` bytes.
    let out = slice::from_raw_parts_mut(out.cast::<u8>(), n);
    out[..m].copy_from_slice(&s.as_bytes()[..m]);
    out[m] = 0;
}

#[cfg(test)]
mod tests;
