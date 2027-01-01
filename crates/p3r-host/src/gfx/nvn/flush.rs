//! The textures the CPU fills in place, and the ranges it flushed.
//!
//! Two lists beside the texture objects:
//!
//! * [`Tracked`] (`g_ft`): a texture whose storage the CPU can write, registered by address range at
//!   Initialize. A flush that touches its storage marks the texture CPU-written and drops the entry;
//! * [`Spans`] (`g_fl`): every range the CPU published with `nvnMemoryPoolFlushMappedRange`, disjoint
//!   and sorted by start, touching spans merged, dropped with their pool.
//!
//! [`Spans`] holds no lock of its own, so a test can compare the whole structure with the C's; the
//! statics around the two lists do. The mark in [`Tracked::flush`] is made with that list's lock held,
//! as in the C: the order is this lock and then vka_tex.c's image table lock, which `mtl_tex_flushed`
//! takes. Nothing of `gfx/tex` takes this lock back — `nvn_ft_tracked` is called before the image table
//! lock is taken, never under it.

use super::obj::{pool_flags, tex_flags, Tex};
use super::sys;
use crate::gfx::tex_layout::TARGET_BUFFER;
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// A mutex over a list that holds raw pointers: the lock is the only way in.
pub(super) struct Shared<T>(Mutex<T>);
// SAFETY: every access goes through the lock.
unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub(super) const fn new(t: T) -> Shared<T> {
        Shared(Mutex::new(t))
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ---- the flushed ranges ----

/// A half open range of the guest's memory the CPU published.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Span {
    pub lo: u64,
    pub hi: u64,
}

/// The flushed ranges: disjoint, sorted by start, touching spans merged. No lock inside.
#[derive(Default)]
pub struct Spans {
    t: Vec<Span>,
}

impl Spans {
    pub fn new() -> Spans {
        Spans { t: Vec::new() }
    }

    /// The spans as they are, for a test.
    pub fn spans(&self) -> &[Span] {
        &self.t
    }

    /// `fl_find`: the first span that ends after `a` (touch: or at `a`).
    fn find(&self, a: u64, touch: bool) -> usize {
        let (mut l, mut h) = (0, self.t.len());
        while l < h {
            let m = (l + h) / 2;
            if self.t[m].hi < a || (!touch && self.t[m].hi == a) {
                l = m + 1;
            } else {
                h = m;
            }
        }
        l
    }

    /// `fl_add`: a range the CPU published, merged into the spans it overlaps or touches.
    pub fn add(&mut self, mut a: u64, n: u64) {
        if a == 0 || n == 0 {
            return;
        }
        let mut b = a.wrapping_add(n);
        let i = self.find(a, true);
        let mut j = i;
        if i < self.t.len() && self.t[i].lo <= a && b <= self.t[i].hi {
            return; // already covered: a buffer flushed every frame
        }
        // Spans i .. j-1 overlap or touch [a, b): merged into one.
        while j < self.t.len() && self.t[j].lo <= b {
            if self.t[j].lo < a {
                a = self.t[j].lo;
            }
            if self.t[j].hi > b {
                b = self.t[j].hi;
            }
            j += 1;
        }
        if i != j {
            self.t.drain(i..j);
        }
        self.t.insert(i, Span { lo: a, hi: b });
    }

    /// `fl_drop`: a pool goes, so its part of every span leaves it. Spans of neighbouring pools may have
    /// merged with it.
    pub fn drop_span(&mut self, a: u64, n: u64) {
        let b = a.wrapping_add(n);
        let mut i = self.find(a, false);
        while i < self.t.len() && self.t[i].lo < b {
            let s = self.t[i];
            if s.lo < a && s.hi > b {
                // The pool lies inside the span: split it.
                self.t.insert(i + 1, Span { lo: b, hi: s.hi });
                self.t[i].hi = a;
                break;
            }
            if s.lo < a {
                self.t[i].hi = a;
                i += 1;
            } else if s.hi > b {
                self.t[i].lo = b;
                break;
            } else {
                self.t.remove(i);
            }
        }
    }

    /// `nvn_flushed`: whether the CPU flushed any of `[a, a + n)`.
    pub fn any(&self, a: u64, n: u64) -> bool {
        let i = self.find(a, false);
        i < self.t.len() && self.t[i].lo < a.wrapping_add(n)
    }
}

/// `g_fl`: the flushed ranges, under their own lock.
static FL: Mutex<Spans> = Mutex::new(Spans { t: Vec::new() });

/// `fl_add`.
pub fn add(a: u64, n: u64) {
    FL.lock().unwrap_or_else(|e| e.into_inner()).add(a, n);
}

/// `fl_drop`.
pub fn drop_span(a: u64, n: u64) {
    FL.lock().unwrap_or_else(|e| e.into_inner()).drop_span(a, n);
}

/// `nvn_flushed`: whether the CPU flushed any of `[a, a + n)`.
pub fn any(a: u64, n: u64) -> bool {
    FL.lock().unwrap_or_else(|e| e.into_inner()).any(a, n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_flushed(p: *const c_void, n: u64) -> c_int {
    c_int::from(any(p as u64, n))
}

// ---- the textures the CPU fills in place ----

/// One registered texture and the storage it was registered over. The texture object is read only where
/// the texture side exists to mark it.
#[derive(Clone, Copy)]
struct FlushTex {
    mem: u64,
    size: u64,
    t: Tex,
}

/// `g_ft`: the textures the CPU fills in place, under [`FT`].
static FT: Shared<Filled> = Shared::new(Filled { v: Vec::new(), at: BTreeMap::new() });

/// The registered textures and where each serial is: thousands are registered, and the game makes and
/// drops more than a hundred a frame.
struct Filled {
    v: Vec<FlushTex>,
    at: BTreeMap<u64, usize>,
}

impl Filled {
    fn push(&mut self, e: FlushTex) {
        self.remove(e.t.serial);
        self.at.insert(e.t.serial, self.v.len());
        self.v.push(e);
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.v.clear();
        self.at.clear();
    }

    fn remove(&mut self, serial: u64) {
        let Some(i) = self.at.remove(&serial) else { return };
        // the last entry moves into its place
        self.v.swap_remove(i);
        if let Some(e) = self.v.get(i) {
            self.at.insert(e.t.serial, i);
        }
    }
}

/// `g_ft_marks`: flushes that marked a registered texture.
static FT_MARKS: AtomicU64 = AtomicU64::new(0);

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    /// vka_tex.c: the texture follow rule's checks against GPU-written storage.
    fn mtl_tex_flushed(t: *const Tex);
}

/// `ft_on`: the texture follow rule, asked every time (vka_tex.c, on for every game).
fn ft_on() -> bool {
    sys::tex_follow() != 0
}

/// `ft_add`: register a texture whose storage the CPU can write. A buffer texture is a view onto the pool
/// buffer the GPU reads directly, an upload would push it through the texture descriptor's shape; a
/// sparse pool's addresses are no memory the CPU writes or flushes.
pub fn add_tex(t: &Tex) {
    if !ft_on() || t.mem.is_null() || t.pool.is_null() {
        return;
    }
    // SAFETY: t.pool is a pool object the texture was built over.
    let p = unsafe { &*t.pool };
    if !p.vp.is_null()
        || t.has_layout != 0
        || t.d.target == TARGET_BUFFER
        || p.flags & pool_flags::CPU_NO_ACCESS as u32 != 0
        || t.d.flags & (tex_flags::FLAGS_LINEAR | tex_flags::COMPRESSIBLE) != 0
    {
        return;
    }
    FT.lock().push(FlushTex { mem: t.mem as u64, size: t.l.size, t: *t });
}

/// `ft_del`: a texture object goes, by its serial. Any mode: an entry registered before a live change of
/// the rule goes too.
pub fn del(serial: u64) {
    if serial == 0 {
        return;
    }
    FT.lock().remove(serial);
}

/// `nvn_ft_tracked`: registered and not resolved yet, so its storage holds whatever the CPU has written.
fn tracked(serial: u64) -> bool {
    if !ft_on() || serial == 0 {
        return false;
    }
    FT.lock().at.contains_key(&serial)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_ft_tracked(serial: u64) -> c_int {
    c_int::from(tracked(serial))
}

/// `ft_flush`: a flush marks every registered texture whose storage it covers, and drops it. The mark is
/// made under the list's lock, as in the C.
pub fn flush(a: u64, n: u64) {
    if a == 0 || n == 0 || !ft_on() {
        return;
    }
    let b = a.wrapping_add(n);
    let mut g = FT.lock();
    let mut i = 0;
    while i < g.v.len() {
        if g.v[i].mem < b && a < g.v[i].mem.wrapping_add(g.v[i].size) {
            #[cfg(all(target_os = "android", not(test)))]
            // SAFETY: the entry owns its texture object.
            unsafe { mtl_tex_flushed(&g.v[i].t) };
            FT_MARKS.fetch_add(1, Relaxed);
            // The last entry moves into its place and that place is looked at again.
            let serial = g.v[i].t.serial;
            g.remove(serial);
        } else {
            i += 1;
        }
    }
}

/// `nvn_ft_stats`: textures registered now, and flushes that marked one so far.
pub fn stats() -> (u64, u64) {
    (FT.lock().v.len() as u64, FT_MARKS.load(Relaxed))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_ft_stats(registered: *mut u64, marks: *mut u64) {
    let (r, m) = stats();
    // SAFETY: the C writes both without testing them, and so does its one caller.
    unsafe {
        *registered = r;
        *marks = m;
    }
}

/// Whether a texture is registered at all, whatever the rule says: [`add_tex`] decided that once.
#[cfg(test)]
pub fn registered(mem: u64, size: u64, serial: u64) -> bool {
    FT.lock().v.iter().any(|e| e.mem == mem && e.size == size && e.t.serial == serial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{MAGIC_POOL, MAGIC_TEX, Pool};
    use crate::gfx::nvn::sys::SERIAL;

    /// A texture over a pool at `mem`, as Initialize leaves it.
    fn tex(mem: u64, size: u64, serial: u64, pool: *mut Pool) -> Tex {
        let mut t = Tex::new();
        t.magic = MAGIC_TEX;
        t.mem = mem as *mut u8;
        t.l.size = size;
        t.serial = serial;
        t.pool = pool;
        t
    }

    fn pool(mem: u64, flags: u32) -> Pool {
        Pool { magic: MAGIC_POOL, flags, mem: mem as *mut u8, size: 0x1000, vp: std::ptr::null_mut(), vmode: 0 }
    }

    #[test]
    fn a_texture_is_registered_only_when_the_cpu_can_write_its_storage() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_tex_follow(1);
        FT.lock().clear();
        let p = pool(0x9000, 0);
        let mut t = tex(0x9000, 0x100, 7, &raw const p as *mut Pool);
        add_tex(&t);
        assert!(registered(0x9000, 0x100, 7));
        // A linear texture, a buffer texture, one with a packaged layout, one in a pool the CPU cannot
        // write and one in a sparse pool are not.
        for f in [tex_flags::LINEAR, tex_flags::LINEAR_RENDER_TARGET, tex_flags::COMPRESSIBLE] {
            FT.lock().clear();
            t.d.flags = f;
            add_tex(&t);
            assert!(!registered(0x9000, 0x100, 7), "{f:#x}");
        }
        t.d.flags = 0;
        t.d.target = TARGET_BUFFER;
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        t.d.target = 1;
        t.has_layout = 1;
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        t.has_layout = 0;
        let ro = pool(0x9000, pool_flags::CPU_NO_ACCESS as u32);
        t.pool = &raw const ro as *mut Pool;
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        let sp = Pool { vp: 1 as *mut _, ..ro };
        t.pool = &raw const sp as *mut Pool;
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        // No storage, no pool, or the rule off.
        t.pool = &raw const p as *mut Pool;
        t.mem = std::ptr::null_mut();
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        t.mem = 0x9000 as *mut u8;
        t.pool = std::ptr::null_mut();
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        t.pool = &raw const p as *mut Pool;
        sys::set_tex_follow(0);
        add_tex(&t);
        assert!(!registered(0x9000, 0x100, 7));
        sys::set_tex_follow(1);
        FT.lock().clear();
    }

    #[test]
    fn a_flush_marks_every_entry_the_range_touches_and_removes_it() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_tex_follow(1);
        FT.lock().clear();
        let p = pool(0xA000, 0);
        // Three entries whose ranges touch, so the swap-remove has to look at the place again.
        for (i, s) in [1u64, 2, 3].iter().enumerate() {
            FT.lock().push(FlushTex { mem: 0xA000 + (s * 0x100), size: 0x100, t: tex(0, 0, 100 + i as u64, &raw const p as *mut Pool) });
        }
        let before = FT_MARKS.load(Relaxed);
        flush(0xA000 + 0x150, 0x10); // touches the third only
        assert_eq!(FT_MARKS.load(Relaxed), before + 1);
        assert_eq!(FT.lock().v.len(), 2);
        // A flush over the other two: the last entry moves into the first's place and is looked at again.
        flush(0xA100, 0x300);
        assert_eq!(FT_MARKS.load(Relaxed), before + 3);
        assert!(FT.lock().v.is_empty());
        // A flush outside every entry marks nothing.
        FT.lock().push(FlushTex { mem: 0xB000, size: 0x100, t: tex(0, 0, 9, &raw const p as *mut Pool) });
        flush(0xC000, 0x10);
        assert_eq!(FT_MARKS.load(Relaxed), before + 3);
        assert_eq!(FT.lock().v.len(), 1);
        // The rule off: nothing is marked and nothing is removed.
        sys::set_tex_follow(0);
        flush(0xB000, 0x100);
        assert_eq!(FT_MARKS.load(Relaxed), before + 3);
        assert_eq!(FT.lock().v.len(), 1);
        sys::set_tex_follow(1);
        FT.lock().clear();
    }

    #[test]
    fn a_texture_is_found_by_its_serial_and_gone_when_deleted() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_tex_follow(1);
        FT.lock().clear();
        let p = pool(0xD000, 0);
        let t = tex(0xD000, 0x100, 11, &raw const p as *mut Pool);
        add_tex(&t);
        assert!(tracked(11));
        assert!(!tracked(12));
        assert!(!tracked(0), "serial 0 is never registered");
        del(11);
        assert!(!tracked(11));
        del(0); // nothing to do
        del(999);
        sys::set_tex_follow(0);
        assert!(!tracked(11), "the rule off: nothing is tracked");
        sys::set_tex_follow(1);
        FT.lock().clear();
    }

    #[test]
    fn the_stats_count_what_is_registered_and_what_was_marked() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_tex_follow(1);
        FT.lock().clear();
        let p = pool(0xE000, 0);
        add_tex(&tex(0xE000, 0x100, 21, &raw const p as *mut Pool));
        add_tex(&tex(0xE100, 0x100, 22, &raw const p as *mut Pool));
        let (r, m) = stats();
        assert_eq!(r, 2);
        flush(0xE000, 0x200);
        let (r, m2) = stats();
        assert_eq!(r, 0);
        assert_eq!(m2, m + 2);
        FT.lock().clear();
    }

    #[test]
    fn a_flushed_range_is_found_and_dropped_with_its_pool() {
        let mut s = Spans::new();
        s.add(0x1000, 0x100);
        s.add(0x1080, 0x100); // touches the first: one span
        assert_eq!(s.spans(), &[Span { lo: 0x1000, hi: 0x1180 }]);
        s.drop_span(0x1080, 0x80); // the pool lies inside: split
        assert_eq!(s.spans(), &[Span { lo: 0x1000, hi: 0x1080 }, Span { lo: 0x1100, hi: 0x1180 }]);
        s.drop_span(0x1000, 0x80);
        assert_eq!(s.spans(), &[Span { lo: 0x1100, hi: 0x1180 }]);
        s.drop_span(0x1100, 0x80);
        assert!(s.spans().is_empty());
    }

    #[test]
    fn a_flush_that_is_already_covered_changes_nothing() {
        let mut s = Spans::new();
        s.add(0x2000, 0x1000);
        s.add(0x2100, 0x100);
        assert_eq!(s.spans(), &[Span { lo: 0x2000, hi: 0x3000 }]);
        // Nothing and nowhere: no span.
        s.add(0, 0x100);
        s.add(0x3000, 0);
        assert_eq!(s.spans().len(), 1);
    }

    #[test]
    fn any_answers_for_a_range_the_cpu_published() {
        let mut s = Spans::new();
        s.add(0x4000, 0x100);
        assert!(s.any(0x4000, 1));
        assert!(s.any(0x40ff, 1));
        assert!(!s.any(0x4100, 1), "one past the end");
        assert!(!s.any(0x3fff, 1), "one before the start");
        // A span that ends at a is not one that starts at a.
        assert!(!s.any(0x4000 + 0x100, 0));
    }

    /// The spans against a plain set of bytes: after every step they are exactly the bitmap's runs.
    #[test]
    fn the_spans_are_exactly_the_runs_of_a_bitmap() {
        let mut s = Spans::new();
        let mut bits = [0u8; 4096];
        let mut r = 0x243F_6A88_85A3_08D3u64;
        for step in 0..20_000u32 {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let x = (r >> 33) as usize % 4096;
            let n = 1 + (r >> 45) as usize % 96;
            let n = n.min(4096 - x); // the range stays inside the bitmap
            let a = 0x1_0000 + x as u64;
            if step % 2 == 0 {
                for k in x..x + n {
                    bits[k] = 1;
                }
                s.add(a, n as u64);
            } else {
                for k in x..x + n {
                    bits[k] = 0;
                }
                s.drop_span(a, n as u64);
            }
            // The runs of the bitmap: maximal blocks of 1s.
            let mut want = Vec::new();
            let mut k = 0;
            while k < 4096 {
                if bits[k] == 0 {
                    k += 1;
                    continue;
                }
                let l = k;
                while k < 4096 && bits[k] != 0 {
                    k += 1;
                }
                want.push(Span { lo: 0x1_0000 + l as u64, hi: 0x1_0000 + k as u64 });
            }
            assert_eq!(s.spans(), want.as_slice(), "step {step}");
        }
    }
}
