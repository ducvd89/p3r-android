//! The table of placed segments and the lookups over it (`vka_mem.c`, `g_sg` and `g_rw`).
//!
//! A segment is a range of guest memory the GPU can reach: one `VkDeviceMemory` mapped placed over it,
//! with the buffer and its device address. Segments are sorted by `lo` and disjoint. The table is guarded
//! by a reader-writer lock against the lookups, which run about ten times a draw call.
//!
//! The generation is the whole safety of a lookup's cache. It is bumped under the write lock and BEFORE
//! the list changes, so a reader that takes it before reading the list sees a generation at least as new
//! as anything in it. A cached answer is used only when the cache's generation equals the one read before
//! the lock was taken; a miss reads the generation again UNDER the read lock and stores that one with the
//! answer. Neither half may move.

use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// CLOCK_MONOTONIC in nanoseconds, for the lookups' wait counters.
fn mono_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid timespec and a valid clock id.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(t.tv_nsec as u64)
}

/// One placed segment. Vulkan handles as `u64`: this file knows no Vulkan.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Seg {
    pub lo: u64,
    pub hi: u64,
    pub mem: u64,
    pub buf: u64,
    pub bda: u64,
    pub refs: i32,
    pub fd_alias: bool,
}

impl Seg {
    /// The empty entry of a cache: no segment holds any address.
    pub const ZERO: Seg = Seg { lo: 0, hi: 0, mem: 0, buf: 0, bda: 0, refs: 0, fd_alias: false };
}

/// The blocks of an address a cache entry stands for: 64 KiB, direct mapped.
pub const NLC: usize = 1024;

/// One thread's cache of the segments it found, by address block.
pub struct Cache {
    /// The generation the entries stand for.
    pub gen_: u64,
    pub s: [Seg; NLC],
}

impl Cache {
    /// An empty cache.
    pub const fn new() -> Cache {
        Cache { gen_: 0, s: [Seg::ZERO; NLC] }
    }

    fn slot(&self, a: u64) -> usize {
        ((a >> 16) as usize) & (NLC - 1)
    }
}

/// What lies at an address, for `cover`: the segment holding it, or the free range before the next one.
pub enum Gap {
    In(Seg),
    Free {
        /// The next segment's start, or `hi` when none starts before it.
        end: u64,
        /// The next segment's start at all, `u64::MAX` when there is none.
        next: u64,
    },
}

/// The table, its generation, the bytes placed and the two wait counters of the lookups.
pub struct Segs {
    list: RwLock<Vec<Seg>>,
    /// Bumped under the write lock whenever a segment comes or goes, before the list changes.
    gen_: AtomicU64,
    /// The bytes placed. An atomic, so that a caller that holds the write lock already needs no lock.
    bytes: AtomicU64,
    peak: AtomicU64,
    /// A lookup that waited for the table's lock: the recording thread's, and the others'.
    wait_rec: AtomicU64,
    wait_oth: AtomicU64,
}

impl Segs {
    /// A const, so that the table can be a static.
    pub const fn new() -> Segs {
        Segs {
            list: RwLock::new(Vec::new()),
            gen_: AtomicU64::new(1),
            bytes: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            wait_rec: AtomicU64::new(0),
            wait_oth: AtomicU64::new(0),
        }
    }

    /// The last segment with `lo <= a`.
    pub fn find(segs: &[Seg], a: u64) -> Option<usize> {
        let k = segs.partition_point(|s| s.lo <= a);
        k.checked_sub(1)
    }

    fn read(&self) -> RwLockReadGuard<'_, Vec<Seg>> {
        self.list.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Vec<Seg>> {
        self.list.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a segment, sorted in. The caller holds the write lock.
    fn insert_locked(&self, segs: &mut Vec<Seg>, s: Seg) {
        self.gen_.fetch_add(1, SeqCst);
        let i = Self::find(segs, s.lo).map_or(0, |k| k + 1);
        segs.insert(i, s);
        let n = s.hi - s.lo;
        let b = self.bytes.fetch_add(n, SeqCst) + n;
        self.peak.fetch_max(b, SeqCst);
    }

    /// A segment comes: the generation moves first, then the list.
    pub fn insert(&self, s: Seg) {
        let mut segs = self.write();
        self.insert_locked(&mut segs, s);
    }

    /// One more reference on the segment at exactly `lo`. Nothing happens when no segment starts there.
    pub fn add_ref(&self, lo: u64) {
        let mut segs = self.write();
        if let Some(k) = Self::find(&segs, lo).filter(|&k| segs[k].lo == lo) {
            segs[k].refs += 1;
        }
    }

    /// One reference off the segment at exactly `lo`. The segment that reaches 0 leaves the table and is
    /// returned; its bytes come off. `None` when no segment starts there.
    pub fn drop_ref(&self, lo: u64) -> Option<Seg> {
        let mut segs = self.write();
        self.drop_one(&mut segs, lo, &mut |_| {})
    }

    /// The segment at exactly `lo`, one reference off, and the detach when it reaches 0. The caller holds
    /// the write lock.
    fn drop_one(&self, segs: &mut Vec<Seg>, lo: u64, on_detach: &mut impl FnMut(&Seg)) -> Option<Seg> {
        let Some(k) = Self::find(segs, lo).filter(|&k| segs[k].lo == lo) else { return None };
        segs[k].refs -= 1;
        if segs[k].refs > 0 {
            return None;
        }
        let s = segs[k];
        self.bytes.fetch_sub(s.hi - s.lo, SeqCst);
        // the generation moves before the list changes, as in an insert
        self.gen_.fetch_add(1, SeqCst);
        on_detach(&s);
        segs.remove(k);
        Some(s)
    }

    /// A whole list of references, under ONE write lock. `on_detach` runs under that lock, before the
    /// segment leaves it (the caller notes it as pending there).
    pub fn drop_refs(&self, los: &[u64], mut on_detach: impl FnMut(&Seg)) -> Vec<Seg> {
        let mut segs = self.write();
        let mut out = Vec::new();
        for &lo in los {
            if let Some(s) = self.drop_one(&mut segs, lo, &mut on_detach) {
                out.push(s);
            }
        }
        out
    }

    /// What lies at `a`, for `cover`.
    pub fn next_gap(&self, a: u64, hi: u64) -> Gap {
        let segs = self.read();
        match Self::find(&segs, a).filter(|&k| segs[k].lo <= a && a < segs[k].hi) {
            Some(k) => Gap::In(segs[k]),
            None => {
                let next = segs.get(segs.partition_point(|s| s.lo <= a)).map_or(u64::MAX, |s| s.lo);
                Gap::Free { end: next.min(hi), next }
            }
        }
    }

    /// The segments that touch `[lo, hi)`, in order.
    pub fn over(&self, lo: u64, hi: u64) -> Vec<Seg> {
        let segs = self.read();
        let from = Self::find(&segs, lo).unwrap_or(0);
        segs.iter().skip(from).take_while(|s| s.lo < hi).filter(|s| s.hi > lo).copied().collect()
    }

    /// [`Segs::with`] for the crash report: `None` instead of waiting when the list is being changed (perhaps by the
    /// thread that crashed).
    pub fn try_with<R>(&self, f: impl FnOnce(&[Seg]) -> R) -> Option<R> {
        match self.list.try_read() {
            Ok(g) => Some(f(&g)),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(f(&p.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// The whole table.
    pub fn with<R>(&self, f: impl FnOnce(&[Seg]) -> R) -> R {
        f(&self.read())
    }

    /// The bytes placed now.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(SeqCst)
    }

    /// The most bytes placed at once.
    pub fn peak(&self) -> u64 {
        self.peak.load(SeqCst)
    }

    /// The generation, as a lookup takes it before it reads the table.
    pub fn generation(&self) -> u64 {
        self.gen_.load(Acquire)
    }

    /// A lookup that waited for the table's lock: the recording thread's, and the others'.
    pub fn waits(&self) -> (u64, u64) {
        (self.wait_rec.load(SeqCst), self.wait_oth.load(SeqCst))
    }

    /// The segment holding `a`, from the cache when it stands, else from the table.
    ///
    /// A hit needs the cache's generation to equal the one read before the lock and the address to lie in
    /// the entry. On a miss the generation is read again UNDER the read lock, and that one is stored with
    /// the answer; when it moved, the whole cache is cleared first. Not found: nothing is stored.
    pub fn lookup(&self, cache: &mut Cache, a: u64) -> Option<Seg> {
        let i = cache.slot(a);
        let gen_ = self.generation();
        let e = cache.s[i];
        if cache.gen_ == gen_ && e.lo <= a && a < e.hi {
            return Some(e);
        }
        // contended: a table edit holds the lock. The wait is counted, and only when it would have to
        // block is the clock read at all.
        let Ok(g) = self.list.try_read() else {
            let t0 = mono_ns();
            let g = self.read();
            let dt = mono_ns().wrapping_sub(t0);
            if is_rec() {
                self.wait_rec.fetch_add(dt, Relaxed);
            } else {
                self.wait_oth.fetch_add(dt, Relaxed);
            }
            return self.lookup_locked(g, cache, a, i);
        };
        self.lookup_locked(g, cache, a, i)
    }

    fn lookup_locked(&self, g: RwLockReadGuard<'_, Vec<Seg>>, cache: &mut Cache, a: u64, i: usize) -> Option<Seg> {
        // read again under the lock: this is the generation the answer stands for
        let gen_ = self.gen_.load(Relaxed);
        let Some(k) = Self::find(&g, a).filter(|&k| g[k].lo <= a && a < g[k].hi) else { return None };
        let s = g[k];
        if cache.gen_ != gen_ {
            cache.s.fill(Seg::ZERO);
            cache.gen_ = gen_;
        }
        cache.s[i] = s;
        Some(s)
    }

    /// The device address of `addr`, with its offset in the buffer. `None` when no segment holds it or
    /// `addr + len` (wrapping, as the C's does) lies past its end.
    #[inline]
    pub fn addr(&self, cache: &mut Cache, addr: u64, len: u64) -> Option<(u64, u64, u64)> {
        let g = self.lookup(cache, addr)?;
        if addr.wrapping_add(len) > g.hi {
            return None;
        }
        let off = addr - g.lo;
        Some((g.buf, off, if g.bda != 0 { g.bda.wrapping_add(off) } else { 0 }))
    }

    /// How much of `[addr, addr + len)` one segment holds, with the buffer and the offset.
    #[inline]
    pub fn addr_run(&self, cache: &mut Cache, addr: u64, len: u64) -> Option<(u64, u64, u64)> {
        let g = self.lookup(cache, addr)?;
        let n = (g.hi - addr).min(len);
        Some((g.buf, addr - g.lo, n))
    }

    /// The segments that have a device address, in order, at most the slices' length. The second value:
    /// not all of them fit.
    pub fn chunks(&self, lo: &mut [u64], hi: &mut [u64], bda: &mut [u64]) -> (usize, bool) {
        let segs = self.read();
        let max = lo.len().min(hi.len()).min(bda.len());
        let mut n = 0;
        for s in segs.iter() {
            if n == max {
                break;
            }
            if s.bda == 0 {
                continue;
            }
            lo[n] = s.lo;
            hi[n] = s.hi;
            bda[n] = s.bda;
            n += 1;
        }
        (n, n == max && n < segs.len())
    }

    /// The segment holding `a` and its neighbours, as the C's text, cut at the buffer's end and always
    /// ended with a 0.
    pub fn describe(&self, a: u64, out: &mut [u8]) {
        use std::fmt::Write as _;
        struct W<'a> {
            b: &'a mut [u8],
            n: usize,
        }
        impl std::fmt::Write for W<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                for (d, &c) in self.b.iter_mut().skip(self.n).zip(s.as_bytes()) {
                    *d = c;
                    self.n += 1;
                }
                Ok(())
            }
        }
        let segs = self.read();
        // the C's sg_find gives -1 for no segment, and its loop starts at i - 1
        let i = Self::find(&segs, a).map_or(-1, |k| k as i32);
        let n = out.len();
        let mut w = W { b: out, n: 0 };
        let _ = write!(w, "{} segments; ", segs.len());
        let mut k = i - 1;
        while k <= i + 1 && w.n < n {
            if k >= 0 && (k as usize) < segs.len() {
                let s = segs[k as usize];
                let _ = write!(w, "{}[{:#x}-{:#x} refs {} mem {:#x}] ", if k == i { "*" } else { "" }, s.lo, s.hi, s.refs, s.mem);
            }
            k += 1;
        }
        let end = w.n.min(n.saturating_sub(1));
        if let Some(b) = out.get_mut(end) {
            *b = 0;
        }
    }
}

// ---- whose cache ----

/// The thread pointer, as the C's `__builtin_thread_pointer()`: a thread-local of a loaded library costs
/// a function call at every access, and the lookups run about ten times a draw.
fn thread_ptr() -> usize {
    #[cfg(all(target_arch = "aarch64", target_os = "android"))]
    {
        let p: usize;
        // SAFETY: no operands but the register.
        unsafe { std::arch::asm!("mrs {}, tpidr_el0", out(reg) p) };
        p
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        let p: usize;
        // SAFETY: no operands but the register.
        unsafe { std::arch::asm!("mrs {}, tpidrro_el0", out(reg) p) };
        p
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        std::thread::current().id().as_u64() as usize
    }
}

/// The recording thread's cache, outside any thread-local. Only its owner touches it.
struct Rec(UnsafeCell<Cache>);
// SAFETY: `rec_thread` makes the first caller its owner and no other thread reaches this cell.
unsafe impl Sync for Rec {}

static RLC: Rec = Rec(UnsafeCell::new(Cache::new()));
/// The owner's thread pointer. Only the first caller sets it.
static RLC_TP: AtomicUsize = AtomicUsize::new(0);

/// This thread is the one that owns the static cache.
fn is_rec() -> bool {
    thread_ptr() == RLC_TP.load(Relaxed)
}

/// The first thread that records a submission owns the static cache for the life of the process.
pub fn rec_thread() {
    let tp = thread_ptr();
    if RLC_TP.load(Relaxed) == 0 {
        let _ = RLC_TP.compare_exchange(0, tp, Relaxed, Relaxed);
    }
}

thread_local! {
    /// Another thread's cache, allocated at its first use and never freed (a handful of threads).
    static TLS: Cell<*mut Cache> = const { Cell::new(std::ptr::null_mut()) };
}

/// This thread's cache: the static one for its owner, a heap one for everyone else.
pub fn cache_of() -> *mut Cache {
    if is_rec() {
        return RLC.0.get();
    }
    TLS.with(|c| {
        let mut p = c.get();
        if p.is_null() {
            // SAFETY: a zeroed Cache, which is what an empty cache is.
            p = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::new::<Cache>()) }.cast();
            c.set(p);
        }
        p
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(lo: u64, hi: u64, buf: u64) -> Seg {
        Seg { lo, hi, mem: 0, buf, bda: 0, refs: 1, fd_alias: false }
    }

    /// A table with one segment at [LO, HI) and one reference on it.
    fn one() -> (Segs, Seg) {
        let s = seg(0x1000, 0x2000, 7);
        let t = Segs::new();
        t.insert(s);
        (t, s)
    }

    #[test]
    fn inserted_in_any_order_the_table_is_sorted_and_disjoint() {
        let t = Segs::new();
        // 0x3000, 0x1000, 0x2000: not in order
        for (lo, hi) in [(0x3000, 0x4000), (0x1000, 0x2000), (0x2000, 0x3000)] {
            t.insert(seg(lo, hi, lo));
        }
        assert_eq!(t.with(|s| s.iter().map(|x| x.lo).collect::<Vec<_>>()), vec![0x1000, 0x2000, 0x3000]);
        assert_eq!(t.bytes(), 0x3000);
        // a lookup at the start, one before the end, and at the end itself
        let mut c = Cache::new();
        assert_eq!(t.lookup(&mut c, 0x1000).map(|s| s.lo), Some(0x1000));
        assert_eq!(t.lookup(&mut c, 0x1fff).map(|s| s.hi), Some(0x2000));
        assert_eq!(t.lookup(&mut c, 0x2000).map(|s| s.lo), Some(0x2000));
        assert_eq!(t.lookup(&mut c, 0x3fff).map(|s| s.hi), Some(0x4000));
        assert_eq!(t.lookup(&mut c, 0x4000), None);
        assert_eq!(t.lookup(&mut c, 0), None);
    }

    #[test]
    fn a_segment_replaced_at_the_same_address_is_not_seen_again() {
        let (t, _) = one();
        let mut c = Cache::new();
        assert_eq!(t.lookup(&mut c, 0x1500).map(|s| s.buf), Some(7));
        // the reference goes to 0 and another segment takes its place
        assert_eq!(t.drop_ref(0x1000).map(|s| s.buf), Some(7));
        t.insert(seg(0x1000, 0x2000, 9));
        assert_eq!(t.lookup(&mut c, 0x1500).map(|s| s.buf), Some(9));
        assert_eq!(t.bytes(), 0x1000);
    }

    #[test]
    fn a_reference_dropped_to_zero_leaves_the_table() {
        let t = Segs::new();
        t.insert(seg(0x1000, 0x2000, 7));
        t.add_ref(0x1000);
        t.add_ref(0x1000);
        assert_eq!(t.with(|s| s[0].refs), 3);
        // a reference on an address no segment starts at does nothing
        t.add_ref(0x9000);
        assert_eq!(t.drop_ref(0x9000), None);
        assert_eq!(t.drop_ref(0x1000), None);
        assert_eq!(t.with(|s| s[0].refs), 2);
        assert_eq!(t.drop_ref(0x1000), None);
        assert_eq!(t.with(|s| s[0].refs), 1);
        let gone = t.drop_ref(0x1000);
        assert_eq!(gone.map(|s| s.buf), Some(7));
        assert!(t.with(|s| s.is_empty()));
        assert_eq!(t.bytes(), 0);
    }

    #[test]
    fn a_whole_list_of_references_goes_under_one_lock() {
        let t = Segs::new();
        for (lo, hi) in [(0x1000, 0x2000), (0x3000, 0x4000), (0x5000, 0x6000)] {
            t.insert(seg(lo, hi, lo));
        }
        let mut seen = Vec::new();
        let gone = t.drop_refs(&[0x1000, 0x3000, 0x7000], |s| seen.push(s.lo));
        // 0x7000 is no segment's start: nothing is detached for it
        assert_eq!(gone.len(), 2);
        assert_eq!(seen, vec![0x1000, 0x3000]);
        assert_eq!(t.with(|s| s.iter().map(|x| x.lo).collect::<Vec<_>>()), vec![0x5000]);
        assert_eq!(t.bytes(), 0x1000);
    }

    #[test]
    fn addr_needs_the_whole_length_inside_the_segment() {
        let (t, _) = one();
        let mut c = Cache::new();
        // the segment is [0x1000, 0x2000): a length that ends at its end fits, one past it does not
        assert_eq!(t.addr(&mut c, 0x1000, 0x1000), Some((7, 0, 0)));
        assert_eq!(t.addr(&mut c, 0x1800, 0x800), Some((7, 0x800, 0)));
        assert_eq!(t.addr(&mut c, 0x1800, 0x801), None);
        assert_eq!(t.addr(&mut c, 0x2000, 1), None);
        // a segment with a device address answers with it plus the offset
        t.insert(Seg { bda: 0xdead0000, ..seg(0x3000, 0x4000, 8) });
        assert_eq!(t.addr(&mut c, 0x3100, 16), Some((8, 0x100, 0xdead0100)));
        // and a run is what the segment holds of the ask, never more
        assert_eq!(t.addr_run(&mut c, 0x1f00, 0x400), Some((7, 0xf00, 0x100)));
        assert_eq!(t.addr_run(&mut c, 0x1000, 0x100), Some((7, 0, 0x100)));
    }

    #[test]
    fn the_gap_at_an_address_is_the_segment_or_the_free_range() {
        let t = Segs::new();
        t.insert(seg(0x1000, 0x2000, 7));
        t.insert(seg(0x4000, 0x5000, 8));
        match t.next_gap(0x1500, 0x9000) {
            Gap::In(s) => assert_eq!(s.lo, 0x1000),
            Gap::Free { .. } => panic!("0x1500 lies in a segment"),
        }
        // a next segment past the asked range does not stretch the gap
        match t.next_gap(0x2000, 0x2800) {
            Gap::Free { end, next } => assert!(end == 0x2800 && next > 0x2800),
            Gap::In(_) => panic!("0x2000 lies in no segment"),
        }
        match t.next_gap(0x3000, 0x9000) {
            Gap::Free { end, next } => {
                assert_eq!(end, 0x4000);
                assert_eq!(next, 0x4000);
            }
            Gap::In(_) => panic!("0x3000 lies in no segment"),
        }
        // past the last segment: the range runs to hi, and there is no next segment
        match t.next_gap(0x6000, 0x9000) {
            Gap::Free { end, next } => {
                assert_eq!(end, 0x9000);
                assert_eq!(next, u64::MAX);
            }
            Gap::In(_) => panic!("0x6000 lies in no segment"),
        }
    }

    #[test]
    fn chunks_list_the_segments_that_have_a_device_address() {
        let t = Segs::new();
        t.insert(seg(0x1000, 0x2000, 7));
        t.insert(Seg { bda: 0xaa, ..seg(0x3000, 0x4000, 8) });
        t.insert(Seg { bda: 0xbb, ..seg(0x5000, 0x6000, 9) });
        let (mut lo, mut hi, mut bda) = ([0; 4], [0; 4], [0; 4]);
        let (n, full) = t.chunks(&mut lo, &mut hi, &mut bda);
        assert_eq!(n, 2);
        assert!(!full);
        assert_eq!(&lo[..n], &[0x3000, 0x5000]);
        assert_eq!(&bda[..n], &[0xaa, 0xbb]);
        // two of three fit: not all of them did
        let (mut lo, mut hi, mut bda) = ([0; 2], [0; 2], [0; 2]);
        let (n, full) = t.chunks(&mut lo, &mut hi, &mut bda);
        assert_eq!(n, 2);
        assert!(full);
    }

    #[test]
    fn describe_is_the_cs_text_cut_at_the_buffers_end() {
        let (t, _) = one();
        let mut out = [0u8; 128];
        t.describe(0x1500, &mut out);
        let s = std::str::from_utf8(&out[..out.iter().position(|&b| b == 0).unwrap()]).unwrap();
        assert_eq!(s, "1 segments; *[0x1000-0x2000 refs 1 mem 0x0] ");
        // a short buffer cuts the text and still ends with a 0
        let mut dirty = [0xffu8; 128];
        t.describe(0x1500, &mut dirty);
        assert_eq!(dirty[s.len()], 0);
        let mut small = [0xffu8; 12];
        t.describe(0x1500, &mut small);
        assert_eq!(small[11], 0);
        assert_eq!(&small[..11], b"1 segments;");
    }

    #[test]
    fn a_lookup_never_sees_a_buffer_older_than_its_generation() {
        let t = Segs::new();
        // the largest buffer inserted so far, so that a lookup can be told whether its answer is old
        let t = std::sync::Arc::new(t);
        let latest = std::sync::Arc::new(AtomicU64::new(0));
        let stop = std::sync::Arc::new(AtomicU64::new(0));
        let (w_t, w_latest, w_stop) = (std::sync::Arc::clone(&t), std::sync::Arc::clone(&latest), std::sync::Arc::clone(&stop));
        let writer = std::thread::spawn(move || {
            let mut buf = 1;
            while w_stop.load(Relaxed) == 0 {
                w_latest.store(buf, Relaxed);
                w_t.insert(seg(0x8000, 0x9000, buf));
                w_t.drop_ref(0x8000);
                buf += 1;
            }
        });
        let mut c = Cache::new();
        let mut seen = 0;
        // (on a busy machine the writer may start late: go on until the segment was seen often enough)
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut n = 0;
        while n < 20000 || (seen < 1000 && std::time::Instant::now() < end) {
            n += 1;
            let m = latest.load(Relaxed);
            let g = t.generation();
            if let Some(s) = t.lookup(&mut c, 0x8500) {
                // the answer stands for a generation at or after the one read, so its buffer is one that
                // was inserted at or after `m` was stored
                assert!(s.buf >= m, "buf {} is older than {}", s.buf, m);
                seen += 1;
                assert_eq!(s.lo, 0x8000);
            }
            assert!(g <= t.generation());
        }
        stop.store(1, Relaxed);
        writer.join().unwrap();
        assert!(seen >= 1000, "the lookup saw the segment {seen} times in {n} lookups");
    }
}
