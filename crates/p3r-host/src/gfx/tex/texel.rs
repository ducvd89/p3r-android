//! How a buffer texture bound to a texel buffer slot is read (`vka_tbuf.h`), and how changes in linear
//! buffer storage become rectangles in its row-wrapped image (`vka_tbuf_ranges.h`).
//!
//! A read-only buffer texture of up to 1 MiB is read through a copy of the CPU's bytes taken when its
//! draw is recorded. That copy is wrong for a buffer the GPU itself writes earlier in the same work, so a
//! store through a storage texel buffer is kept as a GPU write of that range, and while such a write is
//! not done a read-only texel buffer over the range is not read through the CPU's copy.

/// `VKTB_COPY_MAX`: the largest buffer read through a copy where it could be viewed in place.
const COPY_MAX: u64 = 1 << 20;
/// `VKTS_QUIET` / `VKTS_WRITES` / `VKTS_STALE`.
const QUIET: u16 = 8;
const WRITES: u8 = 4;
const STALE: u64 = 64;
/// `VKTR_MAX`.
const RANGES_MAX: u32 = 32;

/// How a texel buffer is read: an empty texel buffer; a view of guest memory; a view of the CPU's copy;
/// a view of a copy the GPU makes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Path {
    None,
    Place,
    Cpu,
    Gpu,
}

/// `vka_tbuf_gw_pending`: whether a GPU write is such a write, overlaps [a, b) and is not done (done:
/// the newest completed fence). `tb`: a storage texel buffer's stores.
pub fn gw_pending(lo: u64, hi: u64, fence: u64, tb: bool, a: u64, b: u64, done: u64) -> bool {
    tb && (fence == 0 || fence > done) && lo < b && hi > a
}

/// `vka_tbuf_path`: how a texel buffer binding is read. `storage`: a storage texel buffer binding;
/// `placed`: all of it is in placed guest memory; `aligned`: its offset there is one the device can view;
/// `copy_sw`: DM_VK_TBUF_COPY; `gw`: a storage texel buffer's write over it is pending; `in_pass`: a draw
/// pass is open.
pub fn path(storage: bool, bytes: u64, placed: bool, aligned: bool, copy_sw: bool, gw: bool, in_pass: bool) -> Path {
    let viewable = placed && aligned;
    let copyable = !storage && bytes != 0 && bytes <= COPY_MAX;
    if copyable && gw {
        return if viewable {
            Path::Place
        } else if placed && !in_pass {
            Path::Gpu
        } else {
            Path::Cpu
        };
    }
    if copyable && (!viewable || copy_sw) {
        return Path::Cpu;
    }
    if viewable {
        return Path::Place;
    }
    // a read-only buffer over 1 MiB that cannot be viewed is read through the CPU's copy as well
    if !storage && bytes != 0 {
        Path::Cpu
    } else {
        Path::None
    }
}

/// `vka_tbuf_img_choice`: whether a buffer texture read through an image binding uses upstream's copy the
/// GPU makes. `cls` is the format's numeric class (0 or not) in the C.
pub fn img_choice(switches: bool, shape: bool, cls: bool, fits: bool, gw: bool, placed: bool, grid: bool) -> bool {
    switches && gw && shape && cls && fits && placed && grid
}

/// One memo entry: the answer for a texture ID and shape.
#[derive(Clone, Copy, Default)]
struct MemoEntry {
    tid: i32,
    dim: u8,
    gpu: bool,
    fresh: bool,
}

const MEMO_N: usize = 64;

/// The answers of one draw or dispatch, by texture ID and shape. A full memo answers the row image for
/// what it cannot hold; no allocation.
pub struct Memo {
    n: usize,
    e: [MemoEntry; MEMO_N],
}

impl Default for Memo {
    fn default() -> Memo {
        Memo { n: 0, e: [MemoEntry::default(); MEMO_N] }
    }
}

impl Memo {
    pub fn reset(&mut self) {
        self.n = 0;
    }

    /// The entry of (tid, dim), or None.
    pub fn find(&self, tid: i32, dim: u8) -> Option<usize> {
        (0..self.n).find(|&i| self.e[i].tid == tid && self.e[i].dim == dim)
    }

    /// Whether the entry at `at` is a GPU copy.
    pub fn gpu(&self, at: usize) -> bool {
        self.e.get(at).map_or(false, |e| e.gpu)
    }

    /// Record (tid, dim) as a GPU copy: the entry's index, or None when the memo is full.
    pub fn put(&mut self, tid: i32, dim: u8, gpu: bool) -> Option<usize> {
        if self.n == MEMO_N {
            return None;
        }
        self.e[self.n] = MemoEntry { tid, dim, gpu, fresh: false };
        let i = self.n;
        self.n += 1;
        Some(i)
    }

    /// Mark (tid, dim)'s copy fresh: it was made, or found made this frame and not written over since.
    pub fn fresh(&mut self, tid: i32, dim: u8) {
        if let Some(i) = self.find(tid, dim) {
            if self.e[i].gpu {
                self.e[i].fresh = true;
            }
        }
    }

    /// Whether (tid, dim) binds a fresh GPU copy.
    pub fn bind_gpu(&self, tid: i32, dim: u8) -> bool {
        match self.find(tid, dim) {
            Some(i) => self.e[i].gpu && self.e[i].fresh,
            None => false,
        }
    }
}

/// The state of a watched static range.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Watch,
    Static,
    Dynamic,
}

/// A copy of the CPU's bytes kept for the submission, watched with the dirty tracker.
#[derive(Clone, Copy)]
pub struct Static {
    pub addr: u64,
    pub n: u64,
    pub stamp: u64,
    pub sub: u64,
    pub gseq: u64,
    pub quiet: u16,
    pub writes: u8,
    pub state: State,
}

impl Static {
    fn empty() -> Static {
        Static { addr: 0, n: 0, stamp: 0, sub: 0, gseq: 0, quiet: 0, writes: 0, state: State::Watch }
    }

    /// A range seen for the first time in submission sub: watched from now on. The caller stamps it and
    /// protects its pages.
    pub fn start(&mut self, addr: u64, n: u64, sub: u64) {
        self.addr = addr;
        self.n = n;
        self.stamp = 0;
        self.sub = sub;
        self.gseq = 0;
        self.quiet = 0;
        self.writes = 0;
        self.state = State::Watch;
    }

    /// The range bound again in submission sub; `wrote`: the CPU wrote it since its stamp; `gpu`: a GPU
    /// write is over the range, which counts as a write at once. Returns (view it in place, protect: the
    /// caller stamps it again and protects its pages).
    pub fn step(&mut self, sub: u64, wrote: bool, gpu: bool) -> (bool, bool) {
        if self.sub == sub && !gpu {
            return (self.state == State::Static, false);
        }
        self.sub = sub;
        let wrote = wrote || gpu;
        match self.state {
            State::Static => {
                if wrote {
                    self.state = State::Dynamic;
                    (false, false)
                } else {
                    (true, false)
                }
            }
            State::Watch => {
                if wrote {
                    self.quiet = 0;
                    self.writes = self.writes.wrapping_add(1);
                    if self.writes >= WRITES {
                        self.state = State::Dynamic;
                        (false, false)
                    } else {
                        (false, true)
                    }
                } else {
                    self.quiet = self.quiet.wrapping_add(1);
                    if self.quiet >= QUIET {
                        self.state = State::Static;
                        (true, false)
                    } else {
                        (false, false)
                    }
                }
            }
            State::Dynamic => (false, false),
        }
    }
}

/// The table of watched ranges (open addressing by address and size, linear probing). A game that binds
/// texel buffers sub-allocated from a ring would fill it for the session; when it is full the table is
/// rebuilt (at most once a submission) without the ranges not looked at in STALE submissions, and without
/// the refilled ones.
pub struct Statics {
    e: Vec<Static>,
    cap: u32,
    max: u32,
    /// The ranges in the table.
    pub n: u32,
    rebuilt_sub: u64,
    /// Ranges refused because the table is full of ranges looked at lately.
    pub full: u64,
    pub rebuilds: u64,
    pub dropped: u64,
}

impl Statics {
    /// `cap` is a power of two.
    pub fn new(cap: u32, max: u32) -> Statics {
        Statics { e: vec![Static::empty(); cap as usize], cap, max, n: 0, rebuilt_sub: 0, full: 0, rebuilds: 0, dropped: 0 }
    }

    fn hash(&self, addr: u64, n: u64) -> u32 {
        (((addr ^ (n << 24)).wrapping_mul(0x9e3779b97f4a7c15) >> 32) as u32) & (self.cap - 1)
    }

    /// The entry of (addr, n) or the empty slot it would take; None: neither (no empty slot).
    fn slot(&self, addr: u64, n: u64) -> Option<usize> {
        let h = self.hash(addr, n) as usize;
        for step in 0..self.cap as usize {
            let i = (h + step) & (self.cap as usize - 1);
            let e = &self.e[i];
            if e.n == 0 || (e.addr == addr && e.n == n) {
                return Some(i);
            }
        }
        None
    }

    /// Drop the stale and refilled ranges, keep the others.
    fn rebuild(&mut self, sub: u64) -> bool {
        let old = self.e.clone();
        for e in self.e.iter_mut() {
            *e = Static::empty();
        }
        let mut n = 0u32;
        for o in &old {
            if o.n == 0 {
                continue;
            }
            if o.state == State::Dynamic || sub.wrapping_sub(o.sub) > STALE {
                self.dropped += 1;
                continue;
            }
            if let Some(i) = self.slot(o.addr, o.n) {
                self.e[i] = *o;
                n += 1;
            }
        }
        self.n = n;
        self.rebuilds += 1;
        true
    }

    /// The entry of (addr, n) bound in submission sub: found (false), or a new one watched from now on
    /// (true: the caller stamps it and protects its pages), or None: the table is full of ranges looked
    /// at lately.
    pub fn get(&mut self, addr: u64, n: u64, sub: u64) -> Option<(&mut Static, bool)> {
        let mut idx = self.slot(addr, n);
        if let Some(i) = idx {
            if self.e[i].n != 0 {
                return Some((&mut self.e[i], false));
            }
        }
        if self.n >= self.max {
            if self.rebuilt_sub == sub || !self.rebuild(sub) || self.n >= self.max {
                self.rebuilt_sub = sub;
                self.full += 1;
                return None;
            }
            self.rebuilt_sub = sub;
            idx = self.slot(addr, n);
        }
        let Some(i) = idx else {
            self.full += 1;
            return None;
        };
        self.e[i].start(addr, n, sub);
        self.n += 1;
        Some((&mut self.e[i], true))
    }
}

/// A rectangle in the row-wrapped image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// `vktr_ranges`: convert changes in linear buffer storage to non-overlapping rectangles in its
/// row-wrapped image. `bounds(offset, len)` stands for nvn_dirty_bounds_since: None = no change (skip),
/// Some((lo, hi)) = the changed byte range. `out` is cleared first; false (and `out` empty) where the C
/// returns 0 for an input it refuses, true otherwise, also with no range.
pub fn ranges(out: &mut Vec<Rect>, size: usize, width: u32, bpp: u32, first: u32, end: u32, mut bounds: impl FnMut(usize, usize) -> Option<(usize, usize)>) -> bool {
    out.clear();
    if width == 0 || bpp == 0 || (bpp & (bpp - 1)) != 0 || bpp > 16 || first >= end || (end - first) > RANGES_MAX {
        return false;
    }
    let pitch = (width as usize) * (bpp as usize);
    let bpp_us = bpp as usize;
    for y in first..end {
        let off = (y as usize).wrapping_mul(pitch);
        if off >= size {
            out.clear();
            return false;
        }
        let len = if size - off < pitch { size - off } else { pitch };
        if len % bpp_us != 0 {
            out.clear();
            return false;
        }
        let Some((lo, hi)) = bounds(off, len) else { continue };
        let x = (lo / bpp_us) as u32;
        let w = ((hi.wrapping_add(bpp_us - 1)) / bpp_us) as u32;
        let w = w.wrapping_sub(x);
        if let Some(last) = out.last_mut() {
            if x == 0 && w == width && last.w == width && last.y.wrapping_add(last.h) == y {
                last.h = last.h.wrapping_add(1);
                continue;
            }
        }
        out.push(Rect { x, y, w, h: 1 });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gw_pending_rules() {
        // a storage texel buffer's write, not done, overlapping [a, b)
        assert!(gw_pending(0, 100, 0, true, 50, 150, 10)); // fence 0: being recorded
        assert!(gw_pending(0, 100, 20, true, 50, 150, 10)); // fence > done
        assert!(!gw_pending(0, 100, 5, true, 50, 150, 10)); // fence <= done
        assert!(!gw_pending(0, 100, 0, false, 50, 150, 10)); // not a tb store
        assert!(!gw_pending(200, 300, 0, true, 50, 150, 10)); // no overlap
        assert!(!gw_pending(0, 40, 0, true, 50, 150, 10)); // hi <= a
    }

    #[test]
    fn path_rules() {
        // copyable, gw pending, viewable: place
        assert_eq!(path(false, 100, true, true, false, true, false), Path::Place);
        // copyable, gw, not viewable, placed, not in pass: gpu copy
        assert_eq!(path(false, 100, true, false, false, true, false), Path::Gpu);
        // copyable, gw, not viewable, in pass: cpu
        assert_eq!(path(false, 100, true, false, false, true, true), Path::Cpu);
        // copyable, not viewable, no gw: cpu
        assert_eq!(path(false, 100, false, false, false, false, false), Path::Cpu);
        // copyable, viewable, no gw: place
        assert_eq!(path(false, 100, true, true, false, false, false), Path::Place);
        // over 1 MiB, not viewable: cpu (read-only)
        assert_eq!(path(false, COPY_MAX + 1, false, false, false, false, false), Path::Cpu);
        // storage, over 1 MiB, not viewable: none
        assert_eq!(path(true, COPY_MAX + 1, false, false, false, false, false), Path::None);
        // zero bytes: none
        assert_eq!(path(false, 0, false, false, false, false, false), Path::None);
    }

    #[test]
    fn img_choice_rules() {
        assert!(img_choice(true, true, true, true, true, true, true));
        assert!(!img_choice(false, true, true, true, true, true, true));
        assert!(!img_choice(true, false, true, true, true, true, true));
        assert!(!img_choice(true, true, false, true, true, true, true));
        assert!(!img_choice(true, true, true, true, false, true, true));
    }

    #[test]
    fn memo_rules() {
        let mut m = Memo::default();
        assert_eq!(m.find(1, 0), None);
        let i = m.put(1, 0, true).unwrap();
        assert_eq!(i, 0);
        assert!(m.gpu(i));
        assert_eq!(m.find(1, 0), Some(0));
        assert!(!m.bind_gpu(1, 0)); // not fresh
        m.fresh(1, 0);
        assert!(m.bind_gpu(1, 0));
        // a non-gpu entry is never fresh-bound
        m.put(2, 0, false);
        m.fresh(2, 0);
        assert!(!m.bind_gpu(2, 0));
        // a full memo refuses one more
        m.reset();
        for k in 0..MEMO_N {
            assert!(m.put(100 + k as i32, 0, false).is_some());
        }
        assert!(m.put(999, 0, false).is_none());
        assert_eq!(m.find(1, 0), None);
    }

    #[test]
    fn static_step_rules() {
        let mut s = Static::empty();
        s.start(0x1000, 256, 1);
        // a new submission with no write advances quiet; QUIET of them turn it static
        for sub in 2..=9 {
            let (st, prot) = s.step(sub, false, false);
            assert_eq!(prot, false);
            assert_eq!(st, sub == 9);
        }
        assert_eq!(s.state, State::Static);
        // the same submission again: the early path answers static
        assert_eq!(s.step(9, false, false), (true, false));
        // a write sends it back to dynamic, and it stays
        assert_eq!(s.step(10, true, false), (false, false));
        assert_eq!(s.state, State::Dynamic);
        assert_eq!(s.step(11, false, false), (false, false));
    }

    #[test]
    fn static_watch_protects() {
        let mut s = Static::empty();
        s.start(0x1000, 256, 1);
        let mut sub = 2;
        // a write while watched protects and counts, up to WRITES
        for k in 1..WRITES {
            let (_, prot) = s.step(sub, true, false);
            sub += 1;
            assert!(prot);
            assert_eq!(s.writes, k as u8);
        }
        // the WRITES-th write turns it dynamic and stops protecting
        let (_, prot) = s.step(sub, true, false);
        assert!(!prot);
        assert_eq!(s.state, State::Dynamic);
    }

    #[test]
    fn statics_table() {
        let mut t = Statics::new(8, 4);
        let (e, fresh) = t.get(0x1000, 256, 1).unwrap();
        assert!(fresh);
        assert_eq!(e.addr, 0x1000);
        assert_eq!(t.n, 1);
        // found again: not fresh
        let (_, fresh) = t.get(0x1000, 256, 2).unwrap();
        assert!(!fresh);
        // fill to max
        t.get(0x2000, 256, 3).unwrap();
        t.get(0x3000, 256, 4).unwrap();
        t.get(0x4000, 256, 5).unwrap();
        assert_eq!(t.n, 4);
        // the table is full of ranges looked at lately: a new one is refused
        assert!(t.get(0x5000, 256, 6).is_none());
        assert_eq!(t.full, 1);
    }

    #[test]
    fn ranges_rules() {
        let mut out = Vec::new();
        // width 4, bpp 4, rows 0..2, every byte dirty
        let ok = ranges(&mut out, 64, 4, 4, 0, 2, |_off, _len| Some((0, 16)));
        assert!(ok);
        assert_eq!(out, vec![Rect { x: 0, y: 0, w: 4, h: 2 }]); // merged into one rectangle
        // a refused input
        assert!(!ranges(&mut out, 64, 0, 4, 0, 2, |_, _| Some((0, 16))));
        assert!(out.is_empty());
        // no range at all: true, empty
        assert!(ranges(&mut out, 64, 4, 4, 0, 2, |_, _| None));
        assert!(out.is_empty());
        // off >= size: false
        assert!(!ranges(&mut out, 4, 4, 4, 0, 2, |_, _| Some((0, 4))));
    }
}
