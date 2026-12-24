//! The record of the GPU's writes into guest memory (`vka_tex.c` `gw_t` to `vka_tex_gw_read`, and the
//! part of `vka_tex_prepare` that drops done writes). A GPU write is not a CPU write: it does not fault,
//! and the CPU sees its bytes only when the submission holding it completes. Each write is kept in
//! recording order (seq) with its submission's fence, so an upload reads the storage as the GPU will see
//! it and a done write re-uploads the images over its range.
//!
//! Everything is pure: guest memory and the newest done fence come in as arguments. The log itself is
//! under the texture lock; [`Quick`] is what is read without it.

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

/// `GW_BM_BITS` / `GW_BM_WORDS` / `GW_WIDE_MAX` / `GW_WIDE_BYTES`.
const BM_BITS: usize = 4096;
const BM_WORDS: usize = BM_BITS / 64;
const WIDE_MAX: usize = 16;
const WIDE_BYTES: u64 = 4u64 << 20;
/// How many of the newest writes are searched for the same range again (twice that for a write log's).
const SEARCH: usize = 16;

/// `gw_filt`: a lock-free 64-KiB chunk bloom filter plus a wide-range table. The wide table's lo/hi are
/// written before nwide with a release; they are relaxed atomics, not an UnsafeCell.
pub struct Filter {
    bm: [AtomicU64; BM_WORDS],
    wlo: [AtomicU64; WIDE_MAX],
    whi: [AtomicU64; WIDE_MAX],
    nwide: AtomicI32,
    ovf: AtomicI32,
}

impl Filter {
    pub const fn new() -> Filter {
        Filter {
            bm: [const { AtomicU64::new(0) }; BM_WORDS],
            wlo: [const { AtomicU64::new(0) }; WIDE_MAX],
            whi: [const { AtomicU64::new(0) }; WIDE_MAX],
            nwide: AtomicI32::new(0),
            ovf: AtomicI32::new(0),
        }
    }

    /// `gwf_add`: the caller holds the texture lock.
    pub fn add(&self, lo: u64, hi: u64) {
        if hi <= lo {
            return;
        }
        if hi - lo <= WIDE_BYTES {
            let c0 = lo >> 16;
            let c1 = (hi - 1) >> 16;
            let mut c = c0;
            while c <= c1 {
                let b = (c & (BM_BITS as u64 - 1)) as usize;
                let w = self.bm[b >> 6].load(Ordering::Relaxed) | (1u64 << (b & 63));
                self.bm[b >> 6].store(w, Ordering::Release);
                c += 1;
            }
        } else {
            let nw = self.nwide.load(Ordering::Relaxed);
            for i in 0..nw as usize {
                if self.wlo[i].load(Ordering::Relaxed) <= lo && self.whi[i].load(Ordering::Relaxed) >= hi {
                    return;
                }
            }
            if (nw as usize) < WIDE_MAX {
                self.wlo[nw as usize].store(lo, Ordering::Relaxed);
                self.whi[nw as usize].store(hi, Ordering::Relaxed);
                self.nwide.store(nw + 1, Ordering::Release);
            } else {
                self.ovf.store(1, Ordering::Release);
            }
        }
    }

    /// `gwf_clear`: the caller holds the texture lock.
    pub fn clear(&self) {
        for i in 0..BM_WORDS {
            self.bm[i].store(0, Ordering::Relaxed);
        }
        self.nwide.store(0, Ordering::Relaxed);
        self.ovf.store(0, Ordering::Release);
    }

    /// `gwf_may_hit`: whether a write may overlap [addr, addr + n).
    pub fn may_hit(&self, addr: u64, n: u64) -> bool {
        if n == 0 || n > WIDE_BYTES || self.ovf.load(Ordering::Acquire) != 0 {
            return true;
        }
        let nw = self.nwide.load(Ordering::Acquire);
        let end = addr.wrapping_add(n);
        for i in 0..nw as usize {
            if self.wlo[i].load(Ordering::Relaxed) < end && addr < self.whi[i].load(Ordering::Relaxed) {
                return true;
            }
        }
        let c0 = addr >> 16;
        let c1 = end.wrapping_sub(1) >> 16;
        let mut c = c0;
        while c <= c1 {
            let b = (c & (BM_BITS as u64 - 1)) as usize;
            if self.bm[b >> 6].load(Ordering::Acquire) & (1u64 << (b & 63)) != 0 {
                return true;
            }
            c += 1;
        }
        false
    }
}

/// What is read without the texture lock: the two filters and the lock-free mirrors of the log's count
/// and sequence.
pub struct Quick {
    pub all: Filter,
    pub tbuf: Filter,
    seq: AtomicU64,
    ngw: AtomicI32,
    tb: AtomicI32,
    other: AtomicU64,
}

impl Quick {
    pub const fn new() -> Quick {
        Quick { all: Filter::new(), tbuf: Filter::new(), seq: AtomicU64::new(1), ngw: AtomicI32::new(0), tb: AtomicI32::new(0), other: AtomicU64::new(0) }
    }

    /// `g_gw_tb`: the storage texel buffers' stores kept.
    pub fn tb(&self) -> i32 {
        self.tb.load(Ordering::Relaxed)
    }
    /// `vka_tex_gw_has`.
    pub fn has(&self) -> bool {
        self.ngw.load(Ordering::Acquire) != 0
    }
    /// `vka_tex_gw_other`.
    pub fn other(&self) -> u64 {
        self.other.load(Ordering::Relaxed)
    }
    /// `gw_add`'s note of a write that is not an inline update, before the lock.
    pub fn bump_other(&self) {
        self.other.fetch_add(1, Ordering::Relaxed);
    }
    /// `vka_tex_gw_seq`: the newest write's sequence number now.
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire).wrapping_sub(1)
    }

    /// `vka_tex_gw_overlay`'s lock-free tests: false when no pending write can touch the range, so memory
    /// is what the GPU sees.
    pub fn may_overlay(&self, addr: u64, n: u64) -> bool {
        n != 0 && self.has() && self.all.may_hit(addr, n)
    }
    /// `vka_tex_gw_tbuf_pending`'s lock-free tests.
    pub fn may_tbuf(&self, addr: u64, n: u64) -> bool {
        self.tb() != 0 && self.tbuf.may_hit(addr, n)
    }
    /// `vka_tex_gw_since`'s lock-free tests.
    pub fn may_since(&self, addr: u64, n: u64, seq: u64) -> bool {
        self.seq() > seq && self.has() && self.all.may_hit(addr, n)
    }
}

/// `GW_COPY` / `GW_FILL` / `GW_UPDATE` / `GW_OPAQUE`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Copy,
    Fill,
    Update,
    Opaque,
}

/// The cache's own log's half that is read without the lock.
pub static GW: Quick = Quick::new();

/// `gw_t`: one GPU write.
pub struct Write {
    pub lo: u64,
    pub hi: u64,
    pub src: u64,
    pub seq: u64,
    pub fence: u64,
    pub kind: Kind,
    pub value: u32,
    pub data: Option<Box<[u8]>>,
    pub queued: bool,
}

/// The log, under the texture lock.
pub struct Log<'a> {
    q: &'a Quick,
    writes: Vec<Write>,
    done: u64,
    /// `g_gwseq`: the next write's number. Its mirror in [`Quick`] moves only once the write is in the log
    /// and the filters: a reader that took a copy "at" a number it could not yet find would keep it stale.
    seq: u64,
}

impl<'a> Log<'a> {
    pub fn new(q: &'a Quick) -> Log<'a> {
        Log { q, writes: Vec::new(), done: 0, seq: q.seq.load(Ordering::Relaxed) }
    }

    pub fn len(&self) -> usize {
        self.writes.len()
    }

    /// The writes in recording order, as the mirror check walks them.
    pub fn iter(&self) -> impl Iterator<Item = &Write> + '_ {
        self.writes.iter()
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq - 1
    }

    /// The mirrors, last: after the entry and the filters.
    fn publish(&self) {
        self.q.seq.store(self.seq, Ordering::Release);
        self.q.ngw.store(self.writes.len() as i32, Ordering::Release);
    }

    /// `gw_add` from the `if (!n)` on. `vka_tbuf_wrote` and the note of the other kinds are the
    /// caller's, before this.
    pub fn add(&mut self, kind: Kind, dst: u64, n: u64, src: u64, value: u32, data: Option<&[u8]>) {
        if n == 0 {
            return;
        }
        let hi = dst.wrapping_add(n);
        if kind == Kind::Opaque {
            // the same range again in this submission: one entry, at the newest place
            let mut i = self.writes.len();
            while i > 0 {
                i -= 1;
                if i + SEARCH < self.writes.len() {
                    break;
                }
                if self.writes[i].fence != 0 {
                    break;
                }
                if self.writes[i].kind == Kind::Opaque && self.writes[i].lo == dst && self.writes[i].hi == hi {
                    let mut w = self.writes.remove(i);
                    w.seq = self.next_seq();
                    if value != 0 && w.value == 0 {
                        self.q.tb.fetch_add(1, Ordering::Relaxed);
                        self.q.tbuf.add(dst, hi);
                    }
                    w.value |= value;
                    self.writes.push(w);
                    self.publish();
                    return;
                }
            }
        }
        if kind == Kind::Update {
            // the same inline update range again: overwrite in place
            let mut i = self.writes.len();
            while i > 0 {
                i -= 1;
                if i + SEARCH < self.writes.len() {
                    break;
                }
                if self.writes[i].fence != 0 {
                    break;
                }
                if self.writes[i].kind == Kind::Copy {
                    break;
                }
                if self.writes[i].kind == Kind::Update && self.writes[i].lo == dst && self.writes[i].hi == hi && self.writes[i].data.is_some() {
                    let d = data.unwrap_or(&[]);
                    self.writes[i].data = Some(d.to_vec().into_boxed_slice());
                    let mut w = self.writes.remove(i);
                    w.seq = self.next_seq();
                    self.writes.push(w);
                    self.publish();
                    return;
                }
                if self.writes[i].lo < hi && dst < self.writes[i].hi {
                    break;
                }
            }
        }
        // an update always has data here (an allocation cannot fail)
        let cp = if kind == Kind::Update { data.map(|d| d.to_vec().into_boxed_slice()) } else { None };
        let seq = self.next_seq();
        self.writes.push(Write { lo: dst, hi, src, seq, fence: 0, kind, value, data: cp, queued: false });
        self.q.all.add(dst, hi);
        if kind == Kind::Opaque && value != 0 {
            self.q.tbuf.add(dst, hi);
            self.q.tb.fetch_add(1, Ordering::Relaxed);
        }
        self.publish();
    }

    /// `gml_entry`: the entry the bitmap's table entry k adds. Returns the pages it counted, or 0 when
    /// an opaque one already covers the range.
    pub fn store(&mut self, lo: u64, hi: u64, fence: u64) -> u64 {
        let mut j = self.writes.len();
        while j > 0 {
            j -= 1;
            if j + 2 * SEARCH < self.writes.len() {
                break;
            }
            if self.writes[j].kind == Kind::Opaque && self.writes[j].lo <= lo && self.writes[j].hi >= hi {
                return 0;
            }
        }
        self.q.other.fetch_add(1, Ordering::Relaxed);
        let seq = self.next_seq();
        self.writes.push(Write { lo, hi, src: 0, seq, fence, kind: Kind::Opaque, value: 0, data: None, queued: false });
        self.q.all.add(lo, hi);
        self.publish();
        (hi.wrapping_sub(lo)) >> 12
    }

    /// `vka_tex_gw_part`: mark the unfenced, unqueued writes as queued.
    pub fn part(&mut self) {
        let mut i = self.writes.len();
        while i > 0 {
            i -= 1;
            if self.writes[i].fence != 0 || self.writes[i].queued {
                break;
            }
            self.writes[i].queued = true;
        }
    }

    /// `vka_tex_gw_commit`, the writes only: the trailing unfenced run belongs to this submission.
    pub fn commit(&mut self, fence: u64) {
        let mut i = self.writes.len();
        while i > 0 {
            i -= 1;
            if self.writes[i].fence != 0 {
                break;
            }
            self.writes[i].fence = fence;
        }
    }

    /// `gw_src_overwritten`: whether a write after i over its source is on the GPU.
    fn src_overwritten(&self, i: usize, s: u64, n: u64, done: u64) -> bool {
        for x in &self.writes[i + 1..] {
            if x.fence != 0 {
                if x.fence <= done {
                    continue;
                }
            } else if !x.queued {
                continue;
            }
            if x.lo < s.wrapping_add(n) && x.hi > s {
                return true;
            }
        }
        false
    }

    /// `gw_content`: the storage [mem, mem + n) as the GPU sees it, and the newest write the content
    /// includes. `read(addr, out)` reads guest memory; it is called first for the whole range, once, then
    /// for each copy's source in order. None = memory as it is.
    pub fn content(&self, mem: u64, n: u64, done: u64, read: &mut dyn FnMut(u64, &mut [u8])) -> (Option<Vec<u8>>, u64) {
        let a = mem;
        let b = a.wrapping_add(n);
        let mut cap = self.seq - 1;
        let mut c: Option<Vec<u8>> = None;
        for i in 0..self.writes.len() {
            let w = &self.writes[i];
            if w.fence != 0 && w.fence <= done {
                continue;
            }
            if w.hi <= a || w.lo >= b {
                continue;
            }
            if w.kind == Kind::Opaque {
                if w.seq - 1 < cap {
                    cap = w.seq - 1;
                }
                continue;
            }
            if c.is_none() {
                let mut v = vec![0u8; n as usize];
                read(a, &mut v);
                c = Some(v);
            }
            let c = c.as_mut().unwrap();
            let lo = w.lo.max(a);
            let hi = w.hi.min(b);
            match w.kind {
                Kind::Fill => {
                    let vb = w.value.to_le_bytes();
                    let mut k = lo;
                    while k < hi {
                        c[(k - a) as usize] = vb[((k - w.lo) & 3) as usize];
                        k += 1;
                    }
                }
                Kind::Update => {
                    let d = w.data.as_ref().unwrap();
                    let s = (lo - w.lo) as usize;
                    c[(lo - a) as usize..(hi - a) as usize].copy_from_slice(&d[s..s + (hi - lo) as usize]);
                }
                _ => {
                    let so = w.src.wrapping_add(lo - w.lo);
                    for x in &self.writes[..i] {
                        if (x.fence == 0 || x.fence > done) && x.lo < w.src.wrapping_add(hi - w.lo) && x.hi > w.src.wrapping_add(lo - w.lo) {
                            if w.seq - 1 < cap {
                                cap = w.seq - 1;
                            }
                            break; // copied from memory all the same, and uploaded again once it lands
                        }
                    }
                    if self.src_overwritten(i, so, hi - lo, done) {
                        if w.seq - 1 < cap {
                            cap = w.seq - 1;
                        }
                        continue;
                    }
                    read(so, &mut c[(lo - a) as usize..(hi - a) as usize]);
                }
            }
        }
        (c, cap)
    }

    /// `vka_tex_gw_overlay` after its lock-free tests: apply the pending writes over out (or validate
    /// readability when out is None). With out None no memory is read.
    pub fn overlay(&self, addr: u64, n: u64, done: u64, mut out: Option<&mut [u8]>, read: &mut dyn FnMut(u64, &mut [u8])) -> bool {
        let a = addr;
        let b = a.wrapping_add(n);
        let mut ok = true;
        for i in 0..self.writes.len() {
            let w = &self.writes[i];
            if w.fence != 0 && w.fence <= done {
                continue;
            }
            if w.hi <= a || w.lo >= b {
                continue;
            }
            if w.kind == Kind::Opaque {
                ok = false;
                break;
            }
            let lo = w.lo.max(a);
            let hi = w.hi.min(b);
            if w.kind == Kind::Copy {
                let mut bad = false;
                for x in &self.writes[..i] {
                    if (x.fence == 0 || x.fence > done) && x.lo < w.src.wrapping_add(hi - w.lo) && x.hi > w.src.wrapping_add(lo - w.lo) {
                        bad = true;
                        break;
                    }
                }
                if bad || self.src_overwritten(i, w.src.wrapping_add(lo - w.lo), hi - lo, done) {
                    ok = false;
                    break;
                }
                if let Some(c) = out.as_deref_mut() {
                    let so = w.src.wrapping_add(lo - w.lo);
                    read(so, &mut c[(lo - a) as usize..(hi - a) as usize]);
                }
            } else if let Some(c) = out.as_deref_mut() {
                match w.kind {
                    Kind::Fill => {
                        let vb = w.value.to_le_bytes();
                        let mut k = lo;
                        while k < hi {
                            c[(k - a) as usize] = vb[((k - w.lo) & 3) as usize];
                            k += 1;
                        }
                    }
                    Kind::Update => {
                        let d = w.data.as_ref().unwrap();
                        let s = (lo - w.lo) as usize;
                        c[(lo - a) as usize..(hi - a) as usize].copy_from_slice(&d[s..s + (hi - lo) as usize]);
                    }
                    _ => {}
                }
            }
        }
        ok
    }

    /// The locked part of `vka_tex_gw_tbuf_pending`, against self.done.
    pub fn tbuf_pending(&self, addr: u64, n: u64) -> bool {
        let done = self.done;
        let mut r = false;
        for w in self.writes.iter().rev() {
            r = crate::gfx::tex::texel::gw_pending(w.lo, w.hi, w.fence, w.kind == Kind::Opaque && w.value != 0, addr, addr.wrapping_add(n), done);
            if r {
                break;
            }
        }
        r
    }

    /// The locked part of `vka_tex_gw_since`.
    pub fn since(&self, addr: u64, n: u64, seq: u64) -> bool {
        let mut r = false;
        for w in self.writes.iter().rev() {
            if w.seq <= seq {
                break;
            }
            r = w.lo < addr.wrapping_add(n) && addr < w.hi;
            if r {
                break;
            }
        }
        r
    }

    /// The part of `vka_tex_prepare` that drops done writes: sets done when there is any write, takes the
    /// done writes out in their order, keeps the others in theirs, lowers the texel-buffer count for the
    /// stores taken out, and makes both filters again from what is left, publishing the count last.
    pub fn retire(&mut self, done: u64) -> Vec<Write> {
        if self.writes.is_empty() {
            return Vec::new();
        }
        self.done = done;
        let mut kept = Vec::with_capacity(self.writes.len());
        let mut taken = Vec::new();
        for w in self.writes.drain(..) {
            if w.fence == 0 || w.fence > done {
                kept.push(w);
            } else {
                taken.push(w);
            }
        }
        for w in &taken {
            if w.kind == Kind::Opaque && w.value != 0 {
                self.q.tb.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.writes = kept;
        self.q.all.clear();
        self.q.tbuf.clear();
        for w in &self.writes {
            self.q.all.add(w.lo, w.hi);
            if w.kind == Kind::Opaque && w.value != 0 {
                self.q.tbuf.add(w.lo, w.hi);
            }
        }
        self.publish();
        taken
    }
}

/// The bitmap half of `vka_gml_walk`: the set bits of the log's words as table entries, entry 0 left out.
pub fn log_entries(words: &[u32]) -> impl Iterator<Item = usize> {
    words.iter().enumerate().flat_map(move |(wd, &w)| {
        let mut bits = w;
        let base = wd * 32;
        std::iter::from_fn(move || loop {
            if bits == 0 {
                return None;
            }
            let k = base + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if k > 0 {
                return Some(k);
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_read(base: u64) -> impl Fn(u64, &mut [u8]) {
        move |addr: u64, out: &mut [u8]| {
            for (i, o) in out.iter_mut().enumerate() {
                *o = base.wrapping_add(addr as u64 + i as u64) as u8;
            }
        }
    }

    #[test]
    fn filter_bloom_and_wide() {
        let f = Filter::new();
        assert!(!f.may_hit(0, 64));
        f.add(0x10000, 0x11000); // one 64-KiB chunk
        assert!(f.may_hit(0x10000, 16));
        assert!(!f.may_hit(0x20000, 16));
        // a wide range goes to the table, and ovf once it is full
        let g = Filter::new();
        for i in 0..WIDE_MAX {
            g.add((i as u64) << 30, ((i as u64) << 30) + (8u64 << 20));
        }
        assert!(g.may_hit(0, 16));
        g.add(16u64 << 30, (16u64 << 30) + (8u64 << 20)); // 17th, not contained: overflow
        assert!(g.may_hit(123u64 << 20, 16)); // ovf: everything may hit
        g.clear();
        assert!(!g.may_hit(0, 16));
    }

    #[test]
    fn quick_counters() {
        let q = Quick::new();
        assert_eq!(q.seq(), 0);
        assert!(!q.has());
        assert_eq!(q.other(), 0);
        assert_eq!(q.tb(), 0);
        assert!(!q.may_overlay(0, 16)); // nothing kept
        let mut l = Log::new(&q);
        l.add(Kind::Fill, 0x1000, 16, 0, 7, None);
        assert!(q.may_overlay(0x1008, 1));
        assert!(!q.may_overlay(0x1008, 0)); // nothing asked
        assert!(!q.may_overlay(0x20_0000, 16)); // another chunk
        assert_eq!(q.seq(), 1);
    }

    /// A copy whose source an earlier pending write covers is made from memory all the same; only what
    /// the content counts as seen stops before it.
    #[test]
    fn a_covered_copy_is_still_made() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        l.add(Kind::Fill, 0x5000, 16, 0, 0, None);
        l.add(Kind::Copy, 0x1000, 16, 0x5000, 0, None);
        let (c, seen) = l.content(0x1000, 16, 0, &mut |a, out| out.fill((a >> 12) as u8));
        assert_eq!(c.unwrap(), vec![5u8; 16]);
        assert_eq!(seen, 1);
    }

    #[test]
    fn add_searches_last_sixteen() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        // 16 opaque writes at distinct ranges: all kept
        for i in 0..16u64 {
            l.add(Kind::Opaque, i * 0x1000, 0x1000, 0, 0, None);
        }
        assert_eq!(l.len(), 16);
        // the 16th back is found (last 16) and moved to the end
        l.add(Kind::Opaque, 0, 0x1000, 0, 0, None);
        assert_eq!(l.len(), 16);
        assert_eq!(l.writes[15].lo, 0);
        // a 17th distinct range is outside the last 16: a new entry
        l.add(Kind::Opaque, 16 * 0x1000, 0x1000, 0, 0, None);
        assert_eq!(l.len(), 17);
    }

    #[test]
    fn opaque_tb_flag_stays() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        l.add(Kind::Opaque, 0x1000, 0x1000, 0, 1, None); // a texel-buffer store
        assert_eq!(q.tb(), 1);
        l.add(Kind::Opaque, 0x1000, 0x1000, 0, 0, None); // same range, value 0: flag stays
        assert_eq!(q.tb(), 1);
        assert_eq!(l.writes[0].value, 1);
    }

    #[test]
    fn update_overwrites_in_place() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        l.add(Kind::Update, 0x1000, 4, 0, 0, Some(&[1, 2, 3, 4]));
        l.add(Kind::Update, 0x1000, 4, 0, 0, Some(&[9, 9, 9, 9]));
        assert_eq!(l.len(), 1);
        assert_eq!(l.writes[0].data.as_deref(), Some(&[9u8, 9, 9, 9][..]));
        // a copy in between ends the search
        l.add(Kind::Copy, 0x2000, 4, 0x3000, 0, None);
        l.add(Kind::Update, 0x1000, 4, 0, 0, Some(&[7, 7, 7, 7]));
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn store_counts_pages_and_skips_covered() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        assert_eq!(l.store(0x10000, 0x14000, 7), 4); // 16 KiB = 4 pages
        assert_eq!(l.len(), 1);
        // an opaque covering it: no entry, no pages
        assert_eq!(l.store(0x10000, 0x12000, 8), 0);
        assert_eq!(l.len(), 1);
        // one outside the covered range is added
        assert_eq!(l.store(0x15000, 0x16000, 8), 1);
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn content_applies_in_order() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        // a fill over [0x1000, 0x2000) with value 0x04030201
        l.add(Kind::Fill, 0x1000, 0x1000, 0, 0x04030201, None);
        let mut read = mem_read(0);
        let (c, _cap) = l.content(0x1000, 0x100, 0, &mut read);
        let c = c.unwrap();
        assert_eq!(c[0], 1);
        assert_eq!(c[3], 4);
        assert_eq!(c[4], 1); // repeats from the write's start
        // a copy whose source an earlier write covers: capped, source left as memory
        let mut l2 = Log::new(&q);
        l2.add(Kind::Fill, 0x5000, 0x10, 0, 0xFF, None);
        l2.add(Kind::Copy, 0x1000, 0x10, 0x5000, 0, None);
        let mut read2 = mem_read(0xAA);
        let (c2, cap2) = l2.content(0x1000, 0x10, 0, &mut read2);
        let c2 = c2.unwrap();
        assert_eq!(c2[0], 0xAA); // the source read from memory, not the fill
        assert!(cap2 < l2.q.seq());
    }

    #[test]
    fn overlay_and_since() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        l.add(Kind::Fill, 0x1000, 0x10, 0, 0x01020304, None);
        let mut out = [0u8; 16];
        let mut read = mem_read(0);
        assert!(l.overlay(0x1000, 16, 0, Some(&mut out), &mut read));
        assert_eq!(out[0], 4);
        // an opaque write makes it unreadable
        l.add(Kind::Opaque, 0x1000, 0x10, 0, 0, None);
        assert!(!l.overlay(0x1000, 16, 0, None, &mut read));
        // since: a write after seq over the range
        let seq = q.seq();
        assert!(l.since(0x1000, 16, seq - 1));
        assert!(!l.since(0x1000, 16, seq));
    }

    #[test]
    fn retire_drops_done_and_rebuilds() {
        let q = Quick::new();
        let mut l = Log::new(&q);
        l.add(Kind::Opaque, 0x1000, 0x1000, 0, 1, None);
        l.add(Kind::Fill, 0x2000, 0x1000, 0, 0, None);
        l.commit(5);
        let taken = l.retire(5);
        assert_eq!(taken.len(), 2);
        assert_eq!(l.len(), 0);
        assert_eq!(q.tb(), 0); // the texel-buffer store was taken out
        assert!(!q.has());
        // nothing done: filters still made again
        l.add(Kind::Fill, 0x3000, 0x10, 0, 0, None);
        l.commit(9);
        let taken = l.retire(1); // 9 > 1: not done
        assert!(taken.is_empty());
        assert_eq!(l.len(), 1);
        assert!(q.all.may_hit(0x3000, 16));
    }

    #[test]
    fn log_entries_skips_zero() {
        let words = [0b1u32, 0b10u32];
        let v: Vec<usize> = log_entries(&words).collect();
        assert_eq!(v, vec![33]); // entry 0 (wd0 bit0) left out
    }
}
