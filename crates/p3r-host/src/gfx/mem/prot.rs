//! The protection of a range page by page as `/proc/self/maps` has it (`vka_mem.c`, the note above
//! `prun`). Runs of one protection, -1 for unmapped.
//!
//! The text is generated from the first mapping on and the process has thousands: one read took 1-5 ms,
//! which was 75 % of all placement time. So the text is read once into a snapshot of the guest address
//! space's runs, and a read answers from it while no protection in its range changed since. Changes are
//! seen where they are made: this library's mmap, munmap, mprotect and mremap mark the 256 KiB blocks
//! they touch with a new generation after the call. A range any of whose blocks changed after the
//! snapshot began is read again. Nothing else maps into the guest block.
//!
//! Hits (answers from a snapshot that was not read again for them) are checked against the text: the
//! first 16, then every 64th; a difference turns the snapshot off for the run.

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::Range;

/// `PROT_READ`.
pub const READ: i32 = 1;
/// `PROT_WRITE`.
pub const WRITE: i32 = 2;
/// `PROT_EXEC`.
pub const EXEC: i32 = 4;

/// One run of one protection, or -1 where nothing is mapped.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub lo: u64,
    pub hi: u64,
    pub prot: i32,
}

const UNMAPPED: Run = Run { lo: 0, hi: 0, prot: -1 };

/// The text of `/proc/self/maps`, so a test can give it and change it under a snapshot.
pub trait Text {
    type Read: std::io::Read;
    /// The text from its start. `None`: it could not be opened.
    fn open(&self) -> Option<Self::Read>;
    /// The pause of 50 us between two looks.
    fn settle(&self);
}

/// One 256 KiB block of the guest address space.
const PBLK_SHIFT: u32 = 18;
const PBLK: u64 = 1 << PBLK_SHIFT;
/// The guest block and a generation per block of it.
struct Table {
    guest: Range,
    cells: Vec<AtomicU64>,
}

/// The generation of every block of the guest address space, marked where a mapping changes.
pub struct Marks {
    gen_: AtomicU64,
    /// Made once and never freed. Looking at it is one acquire load, which a signal handler may do.
    table: OnceLock<Table>,
}

impl Marks {
    pub const fn new() -> Self {
        Marks {
            gen_: AtomicU64::new(1),
            table: OnceLock::new(),
        }
    }

    /// A change at `a` of `n` bytes: the blocks it touches take a new generation.
    ///
    /// Async-signal-safe: atomics only, no lock, no allocation, nothing that can panic. The block's
    /// generation only rises, so a thread that took an older one and stores late cannot hide a newer
    /// change.
    pub fn mark(&self, a: u64, n: u64) {
        let g = self.gen_.fetch_add(1, AcqRel) + 1;
        let Some(t) = self.table.get() else { return };
        if n == 0 {
            return;
        }
        let b = t.guest;
        let end = a.wrapping_add(n).min(b.hi);
        let mut x = if a > b.lo { a } else { b.lo };
        while x < end {
            let i = ((x - b.lo) >> PBLK_SHIFT) as usize;
            if let Some(e) = t.cells.get(i) {
                let mut o = e.load(Relaxed);
                while o < g {
                    // the compare-exchange puts the value it found back in o
                    match e.compare_exchange_weak(o, g, Release, Relaxed) {
                        Ok(_) => break,
                        Err(v) => o = v,
                    }
                }
            }
            x = ((x >> PBLK_SHIFT) + 1) << PBLK_SHIFT;
        }
    }

    /// The table for the guest block, one generation per block, made at the first call. `false`: no
    /// memory for it.
    pub fn cover(&self, guest: Range) -> bool {
        if self.table.get().is_some() {
            return true;
        }
        let guest = Range { lo: guest.lo & !(PBLK - 1), hi: guest.hi };
        let n = (guest.hi.saturating_sub(guest.lo) >> PBLK_SHIFT) as usize + 1;
        let mut cells = Vec::new();
        if cells.try_reserve_exact(n).is_err() {
            return false;
        }
        cells.resize_with(n, || AtomicU64::new(0));
        // two first calls at once: one table stays, and both were given the same guest block
        let _ = self.table.set(Table { guest, cells });
        true
    }

    /// No block of `r` has a generation `gen_` or later. `false` without a table, and when `r` is not
    /// inside the guest block.
    pub fn clean(&self, r: Range, gen_: u64) -> bool {
        let Some(t) = self.table.get() else { return false };
        let b = t.guest;
        if r.lo < b.lo || r.hi > b.hi {
            return false;
        }
        let mut x = r.lo;
        while x < r.hi {
            let i = ((x - b.lo) >> PBLK_SHIFT) as usize;
            // a block the table lacks counts as changed
            if t.cells.get(i).is_none_or(|e| e.load(Acquire) >= gen_) {
                return false;
            }
            x = ((x >> PBLK_SHIFT) + 1) << PBLK_SHIFT;
        }
        true
    }

    /// The generation the next mark takes.
    pub fn now(&self) -> u64 {
        self.gen_.load(Acquire)
    }
}

/// A line of the text: at most 511 bytes of it, as `fgets` into 512 gives, the rest skipped.
pub const LINE: usize = 512;
const BUF: usize = 16 * 1024;

/// The text, read a buffer at a time. Lines are cut anywhere.
pub struct Lines<R> {
    r: R,
    buf: Vec<u8>,
    at: usize,
    end: usize,
    eof: bool,
    err: bool,
}

impl<R: std::io::Read> Lines<R> {
    pub fn new(r: R) -> Self {
        Lines { r, buf: vec![0; BUF], at: 0, end: 0, eof: false, err: false }
    }

    fn fill(&mut self) -> bool {
        if self.at > 0 {
            self.buf.copy_within(self.at..self.end, 0);
            self.end -= self.at;
            self.at = 0;
        }
        if self.end >= self.buf.len() {
            self.buf.resize(self.buf.len() * 2, 0);
        }
        match self.r.read(&mut self.buf[self.end..]) {
            Ok(0) => {
                self.eof = true;
                false
            }
            Ok(n) => {
                self.end += n;
                true
            }
            Err(_) => {
                self.err = true;
                self.eof = true;
                false
            }
        }
    }

    /// The next line, without its newline, or `None` at the end of the text. A line of more than 511
    /// bytes is cut and the rest skipped, as `fgets` into 512 does.
    pub fn line(&mut self, out: &mut [u8; LINE]) -> Option<usize> {
        loop {
            if let Some(k) = self.buf[self.at..self.end].iter().position(|&c| c == b'\n') {
                let n = k + 1;
                if n <= LINE - 1 {
                    out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
                    self.at += n;
                    return Some(n);
                }
                // the line is longer than the buffer: its start, the rest skipped
                let m = LINE - 1;
                out[..m].copy_from_slice(&self.buf[self.at..self.at + m]);
                self.at += m;
                self.skip_rest();
                return Some(m);
            }
            if self.end - self.at >= LINE - 1 || self.eof || !self.fill() {
                break;
            }
        }
        // an error in the middle of a line leaves no line
        if self.err || self.at >= self.end {
            return None;
        }
        // longer than the line buffer: its start, the rest skipped
        let n = (self.end - self.at).min(LINE - 1);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        self.skip_rest();
        (!self.err).then_some(n)
    }

    fn skip_rest(&mut self) {
        loop {
            if self.at >= self.end && !self.eof && !self.fill() {
                return;
            }
            if self.at >= self.end {
                return;
            }
            for i in self.at..self.end {
                if self.buf[i] == b'\n' {
                    self.at = i + 1;
                    return;
                }
            }
            self.at = self.end;
        }
    }
}

fn digit(c: u8) -> Option<u64> {
    match c {
        b'0'..=b'9' => Some(u64::from(c - b'0')),
        b'a'..=b'f' => Some(u64::from(c - b'a') + 10),
        b'A'..=b'F' => Some(u64::from(c - b'A') + 10),
        _ => None,
    }
}

/// One line of the text: its two addresses and its protection. `None`: not a line of that shape.
pub fn parse(ln: &[u8]) -> Option<(u64, u64, i32)> {
    let mut a = 0u64;
    let mut i = 0;
    while i < ln.len() {
        let Some(d) = digit(ln[i]) else { break };
        a = a.wrapping_shl(4) | d;
        i += 1;
    }
    if i == 0 || i >= ln.len() || ln[i] != b'-' {
        return None;
    }
    let mut b = 0u64;
    let mut j = i + 1;
    while j < ln.len() {
        let Some(d) = digit(ln[j]) else { break };
        b = b.wrapping_shl(4) | d;
        j += 1;
    }
    if j == i + 1 {
        return None;
    }
    while j < ln.len() && ln[j] == b' ' {
        j += 1;
    }
    let s = j;
    while j < ln.len() && ln[j] != b' ' {
        j += 1;
    }
    if j == s {
        return None;
    }
    let pm = &ln[s..j];
    let p = i32::from(pm.first() == Some(&b'r')) * READ
        | i32::from(pm.get(1) == Some(&b'w')) * WRITE
        | i32::from(pm.get(2) == Some(&b'x')) * EXEC;
    Some((a, b, p))
}

/// The runs of `[lo, hi)` from the text. 0: it could not be read, or there are more runs than `out`
/// holds. `lines` counts the lines read.
pub fn from_text<T: Text>(text: &T, lines: &AtomicU64, r: Range, out: &mut [Run]) -> usize {
    let Some(rd) = text.open() else { return 0 };
    let mut t = Lines::new(rd);
    let mut ln = [0u8; LINE];
    let mut n = 0;
    let mut at = r.lo;
    while at < r.hi {
        let Some(k) = t.line(&mut ln) else { break };
        lines.fetch_add(1, Relaxed);
        let Some((a, b, p)) = parse(&ln[..k]) else { continue };
        if b <= at {
            continue;
        }
        if a >= r.hi {
            break;
        }
        if a > at {
            if n == out.len() {
                break;
            }
            out[n] = Run { lo: at, hi: a, prot: -1 };
            n += 1;
            at = a;
        }
        let e = b.min(r.hi);
        if n > 0 && out[n - 1].prot == p && out[n - 1].hi == at {
            out[n - 1].hi = e;
        } else {
            if n == out.len() {
                break;
            }
            out[n] = Run { lo: at, hi: e, prot: p };
            n += 1;
        }
        at = e;
    }
    if t.err {
        return 0;
    }
    if at < r.hi && n < out.len() {
        out[n] = Run { lo: at, hi: r.hi, prot: -1 };
        n += 1;
    }
    if at >= r.hi || (n > 0 && out[n - 1].hi == r.hi) {
        n
    } else {
        0
    }
}

/// The runs of `[lo, hi)` from the snapshot. 0: more runs than `out` holds.
fn snap_runs(tab: &[Run], r: Range, out: &mut [Run]) -> usize {
    let mut a = 0;
    let mut z = tab.len(); // the first run ending after lo
    while a < z {
        let m = (a + z) / 2;
        if tab[m].hi <= r.lo {
            a = m + 1;
        } else {
            z = m;
        }
    }
    let mut n = 0;
    let mut at = r.lo;
    for i in a..tab.len() {
        if at >= r.hi {
            break;
        }
        let x = tab[i];
        if x.lo >= r.hi {
            break;
        }
        if x.lo > at {
            if n == out.len() {
                return 0;
            }
            out[n] = Run { lo: at, hi: x.lo, prot: -1 };
            n += 1;
            at = x.lo;
        }
        let e = x.hi.min(r.hi);
        if n > 0 && out[n - 1].prot == x.prot && out[n - 1].hi == at {
            out[n - 1].hi = e;
        } else {
            if n == out.len() {
                return 0;
            }
            out[n] = Run { lo: at, hi: e, prot: x.prot };
            n += 1;
        }
        at = e;
    }
    if at < r.hi {
        if n == out.len() {
            return 0;
        }
        out[n] = Run { lo: at, hi: r.hi, prot: -1 };
        n += 1;
    }
    n
}

/// What a run of answers says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    /// The text could not be read 8 times in a row: from the text from now on.
    GaveUp,
    /// A snapshot answer differs from the text: the snapshot is off from now on.
    Differs {
        ours: usize,
        text: usize,
        at: usize,
        a: Option<Run>,
        b: Option<Run>,
    },
    Count { reads: u64, answers: u64, hits: u64 },
}

struct Inner {
    runs: Vec<Run>,
    gen_: u64,
    ok: bool,
    off: bool,
    nuse: u64,
    nread: u64,
    nhit: u64,
    nfail: i64,
}

/// The snapshot of the guest address space's runs, and the marks that make it stale.
pub struct Snapshots {
    pub marks: Marks,
    /// Snapshot reads begun and ended (+1 each: odd while one runs).
    pub reads: AtomicU64,
    pub lines: AtomicU64,
    inner: Mutex<Inner>,
}

impl Snapshots {
    pub const fn new() -> Self {
        Snapshots {
            marks: Marks::new(),
            reads: AtomicU64::new(0),
            lines: AtomicU64::new(0),
            inner: Mutex::new(Inner {
                runs: Vec::new(),
                gen_: 0,
                ok: false,
                off: false,
                nuse: 0,
                nread: 0,
                nhit: 0,
                nfail: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The guest block's runs from the text. `false`: no snapshot (none is used until a read succeeds).
    fn snap_read<T: Text>(&self, inner: &mut Inner, text: &T, guest: &dyn Fn() -> Option<Range>) -> bool {
        inner.ok = false;
        inner.runs.clear();
        if self.marks.table.get().is_none() {
            let Some(g) = guest() else { return false };
            if !self.marks.cover(g) {
                return false;
            }
        }
        let Some(b) = self.marks.table.get().map(|t| t.guest) else { return false };
        // sequentially consistent, all of them: a swap compares this count at its begin and its end
        // to know whether a read ran meanwhile
        self.reads.fetch_add(1, SeqCst);
        // A mark of a generation at or below g0 took its number before g0 was loaded, after its call,
        // so the text read after the load already shows that change: only marks above g0 are stale.
        let g0 = self.marks.now();
        let mut t = match text.open() {
            Some(r) => Lines::new(r),
            None => {
                self.reads.fetch_add(1, SeqCst);
                return false;
            }
        };
        let mut ln = [0u8; LINE];
        while let Some(k) = t.line(&mut ln) {
            let Some((a, e, p)) = parse(&ln[..k]) else { continue };
            if e <= b.lo {
                continue;
            }
            if a >= b.hi {
                break;
            }
            if let Some(last) = inner.runs.last_mut() {
                if last.prot == p && last.hi == a {
                    last.hi = e;
                    continue;
                }
            }
            inner.runs.push(Run { lo: a, hi: e, prot: p });
        }
        self.reads.fetch_add(1, SeqCst);
        if t.err {
            inner.runs.clear();
            return false;
        }
        inner.gen_ = g0 + 1;
        inner.ok = true;
        true
    }

    /// The protection of `[lo, hi)`: from the snapshot while no block of it changed, else from the
    /// text. 0: it could not be read.
    pub fn runs<T: Text>(
        &self,
        text: &T,
        guest: impl Fn() -> Option<Range>,
        r: Range,
        out: &mut [Run],
        said: &mut dyn FnMut(Said),
    ) -> usize {
        let mut inner = self.lock();
        if inner.off {
            drop(inner);
            return from_text(text, &self.lines, r, out);
        }
        let mut hit = true;
        if !(inner.ok && self.marks.clean(r, inner.gen_)) {
            let rd = self.snap_read(&mut inner, text, &guest);
            if rd {
                inner.nfail = 0;
            } else {
                inner.nfail += 1;
                if inner.nfail >= 8 {
                    inner.off = true;
                    said(Said::GaveUp);
                }
            }
            if !rd || !(inner.ok && self.marks.clean(r, inner.gen_)) {
                drop(inner);
                return from_text(text, &self.lines, r, out);
            }
            inner.nread += 1;
            hit = false;
        }
        let mut n = snap_runs(&inner.runs, r, out);
        inner.nuse += 1;
        // The check against the text, on hits only (a fresh read cannot be stale): the first 16, then
        // every 64th. A difference is looked at up to 3 more times: another thread's call can be in
        // the text before its mark, and a later look finds it marked, which is no fault.
        if hit {
            inner.nhit += 1;
            if inner.nhit <= 16 || inner.nhit % 64 == 0 {
                let mut o2 = [UNMAPPED; 64];
                // no more than the caller has room for: its answer may be taken
                let room = out.len().min(o2.len());
                let mut n2 = 0;
                let mut d = 0;
                let mut differs = false;
                for pass in 0..4 {
                    if pass > 0 {
                        text.settle();
                    }
                    n2 = from_text(text, &self.lines, r, &mut o2[..room]);
                    d = 0;
                    while d < n && d < n2 && out[d] == o2[d] {
                        d += 1;
                    }
                    differs = n2 != 0 && (d < n || d < n2);
                    if !differs || !(inner.ok && self.marks.clean(r, inner.gen_)) {
                        break;
                    }
                }
                let clean = inner.ok && self.marks.clean(r, inner.gen_);
                if differs && !clean {
                    // changed meanwhile: the text's answer
                    out[..n2].copy_from_slice(&o2[..n2]);
                    n = n2;
                } else if differs {
                    inner.off = true;
                    said(Said::Differs {
                        ours: n,
                        text: n2,
                        at: d,
                        a: (d < n).then(|| out[d]),
                        b: (d < n2).then(|| o2[d]),
                    });
                    out[..n2].copy_from_slice(&o2[..n2]);
                    n = n2;
                }
            }
        }
        if inner.nuse == 64 || inner.nuse % 4096 == 0 {
            said(Said::Count { reads: inner.nread, answers: inner.nuse, hits: inner.nhit });
        }
        drop(inner);
        n
    }
}

/// 1 = the runs were read and all are mapped. With none read, `[lo, hi)` is taken as read-write (0).
pub fn known(runs: &mut [Run], n: &mut usize, r: Range) -> bool {
    if *n == 0 {
        runs[0] = Run { lo: r.lo, hi: r.hi, prot: READ | WRITE };
        *n = 1;
        return false;
    }
    !runs[..*n].iter().any(|x| x.prot < 0)
}

/// The one snapshot of the process's guest address space.
pub static SNAPSHOTS: Snapshots = Snapshots::new();

/// Snapshot reads begun and ended: odd while one runs.
pub fn reads() -> u64 {
    SNAPSHOTS.reads.load(SeqCst)
}

/// The lines of the text read so far.
pub fn lines() -> u64 {
    SNAPSHOTS.lines.load(Relaxed)
}

/// A change at `a` of `n` bytes: the blocks it touches take a new generation.
pub fn mark(a: u64, n: u64) {
    SNAPSHOTS.marks.mark(a, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Result};
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};

    const GLO: u64 = 0x4000_0000_0000;
    const GHI: u64 = GLO + (16 << 20);
    const G: Range = Range { lo: GLO, hi: GHI };

    fn r(lo: u64, hi: u64) -> Range {
        Range { lo, hi }
    }

    fn line(lo: u64, hi: u64, pm: &str) -> String {
        format!("{lo:x}-{hi:x} {pm} 00000000 00:00 0\n")
    }

    /// A reader that gives a few bytes at a time, so a line is cut anywhere.
    struct Chunky {
        data: Vec<u8>,
        at: usize,
        step: usize,
    }

    impl Read for Chunky {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            if self.at >= self.data.len() {
                return Ok(0);
            }
            let want = if self.step == 0 { buf.len() } else { self.step };
            let n = want.min(buf.len()).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    /// The text of the maps, which a test changes under a snapshot. `fails`: the next this many opens
    /// give nothing.
    struct Maps {
        text: Mutex<String>,
        step: usize,
        fails: AtomicUsize,
        opens: AtomicUsize,
    }

    impl Maps {
        fn new(text: &str) -> Arc<Maps> {
            Arc::new(Maps {
                text: Mutex::new(text.to_string()),
                step: 0,
                fails: AtomicUsize::new(0),
                opens: AtomicUsize::new(0),
            })
        }

        fn with_step(text: &str, step: usize) -> Maps {
            Maps {
                text: Mutex::new(text.to_string()),
                step,
                fails: AtomicUsize::new(0),
                opens: AtomicUsize::new(0),
            }
        }

        fn set(&self, text: &str) {
            *self.text.lock().unwrap_or_else(|e| e.into_inner()) = text.to_string();
        }

        fn opened(&self) -> usize {
            self.opens.load(Relaxed)
        }
    }

    impl Text for Maps {
        type Read = Chunky;
        fn open(&self) -> Option<Chunky> {
            self.opens.fetch_add(1, Relaxed);
            if self.fails.load(Relaxed) > 0 {
                self.fails.fetch_sub(1, Relaxed);
                return None;
            }
            Some(Chunky {
                data: self.text.lock().unwrap_or_else(|e| e.into_inner()).as_bytes().to_vec(),
                at: 0,
                step: self.step,
            })
        }
        fn settle(&self) {}
    }

    /// A text whose pause marks the snapshot's own blocks, as a thread that changes it would.
    struct LateMark {
        inner: Arc<Maps>,
        marks: &'static Marks,
    }

    impl Text for LateMark {
        type Read = Chunky;
        fn open(&self) -> Option<Chunky> {
            self.inner.open()
        }
        fn settle(&self) {
            self.marks.mark(GLO, 1 << 20);
        }
    }

    fn guest() -> impl Fn() -> Option<Range> {
        || Some(G)
    }

    fn quiet(_: Said) {}

    #[test]
    fn a_mark_during_the_read_makes_the_snapshot_stale_at_once() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        let mut out = [UNMAPPED; 64];
        assert_eq!(S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet), 1);
        assert_eq!(out[0], Run { lo: GLO, hi: GLO + (1 << 20), prot: READ | WRITE });
        assert_eq!(t.opened(), 1);

        S.marks.mark(GLO, 1 << 20);
        t.set(&line(GLO, GLO + (4 << 20), "r--p"));
        let n = S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        assert_eq!(n, 1);
        assert_eq!(out[0].prot, READ); // the text's answer, read again
        assert_eq!(t.opened(), 2);
    }

    #[test]
    fn a_mark_before_the_read_does_not_make_it_stale() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        let mut out = [UNMAPPED; 64];
        S.marks.mark(GLO, 1 << 20);
        assert_eq!(S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet), 1);
        let after = S.reads.load(Relaxed);
        // the same answer again comes from the snapshot: the text is not read a second time
        assert_eq!(S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet), 1);
        assert_eq!(S.reads.load(Relaxed), after);
        // the text is read once more, by the check of the first hit
        assert_eq!(t.opened(), 2);
    }

    #[test]
    fn a_change_without_a_mark_is_found_and_turns_the_snapshot_off() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        let mut out = [UNMAPPED; 64];
        S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        t.set(&line(GLO, GLO + (4 << 20), "---p"));
        let mut said = Vec::new();
        let mut f = |x: Said| said.push(x);
        let n = S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut f);
        assert_eq!(n, 1);
        assert_eq!(out[0].prot, 0);
        assert_eq!(said.len(), 1);
        match said[0] {
            Said::Differs { ours, text, at, a, b } => {
                assert_eq!((ours, text, at), (1, 1, 0));
                assert_eq!(a.map(|x| x.prot), Some(READ | WRITE));
                assert_eq!(b.map(|x| x.prot), Some(0));
            }
            other => panic!("{other:?}"),
        }
        // off: from the text from now on, whatever the snapshot holds
        t.set(&line(GLO, GLO + (4 << 20), "rw-p"));
        let before = t.opened();
        assert_eq!(S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet), 1);
        assert_eq!(t.opened(), before + 1);
    }

    #[test]
    fn one_that_is_marked_late_is_not_a_fault() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        let lm = LateMark { inner: Arc::clone(&t), marks: &S.marks };
        let mut out = [UNMAPPED; 64];
        S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        t.set(&line(GLO, GLO + (4 << 20), "---p"));
        let mut said = Vec::new();
        let mut f = |x: Said| said.push(x);
        let n = S.runs(&lm, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut f);
        assert_eq!(n, 1);
        assert_eq!(out[0].prot, 0); // the text's answer
        assert!(said.is_empty()); // and no fault: the snapshot is not turned off
    }

    #[test]
    fn reads_is_even_after_every_way_out() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        let mut out = [UNMAPPED; 64];
        S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        assert_eq!(S.reads.load(Relaxed), 2);

        // the text cannot be opened: one +1 for the beginning, one for the end. The snapshot is made
        // stale first, or the answer would come from it and the text would not be read at all
        t.fails.store(1, Relaxed);
        S.marks.mark(GLO, 1 << 20);
        S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        assert_eq!(S.reads.load(Relaxed), 4);

        // and with no guest block at all: no snapshot, so the text answers and no read is counted
        static S2: Snapshots = Snapshots::new();
        assert_eq!(S2.runs(&*t, || None, r(GLO, GLO + (1 << 20)), &mut out, &mut quiet), 1);
        assert_eq!(S2.reads.load(Relaxed), 0);
    }

    #[test]
    fn eight_failed_reads_in_a_row_turn_the_snapshot_off() {
        static S: Snapshots = Snapshots::new();
        let t = Maps::new(&line(GLO, GLO + (4 << 20), "rw-p"));
        t.fails.store(20, Relaxed);
        let mut out = [UNMAPPED; 64];
        let mut said = Vec::new();
        let mut f = |x: Said| said.push(x);
        for _ in 0..8 {
            S.marks.mark(GLO, 1 << 20); // stale, or the answer would come from the snapshot
            S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut f);
        }
        assert_eq!(S.reads.load(Relaxed), 16); // two per read, on every way out
        assert_eq!(said.iter().filter(|x| **x == Said::GaveUp).count(), 1);
        // off: the text is read and the snapshot is not tried again
        let before = t.opened();
        S.runs(&*t, guest(), r(GLO, GLO + (1 << 20)), &mut out, &mut quiet);
        assert_eq!(t.opened(), before + 1);
        assert_eq!(S.reads.load(Relaxed), 16);
    }

    #[test]
    fn more_runs_than_out_holds_is_no_answer() {
        let t = Maps::new(&format!("{}{}{}\n", line(GLO, GLO + 4096, "rw-p"), line(GLO + 4096, GLO + 8192, "r--p"), line(GLO + 8192, GLO + 12288, "--xp")));
        let mut out = [UNMAPPED; 2];
        assert_eq!(from_text(&*t, &AtomicU64::new(0), r(GLO, GLO + 12288), &mut out), 0);
        // and it fits when out is long enough
        let mut out = [UNMAPPED; 3];
        assert_eq!(from_text(&*t, &AtomicU64::new(0), r(GLO, GLO + 12288), &mut out), 3);
    }

    #[test]
    fn neighbours_of_one_protection_are_one_run_and_a_gap_is_unmapped() {
        let t = Maps::new(&format!(
            "{}{}{}\n",
            line(GLO, GLO + 4096, "rw-p"),
            line(GLO + 4096, GLO + 8192, "rw-p"),
            line(GLO + 12288, GLO + 16384, "r--p")
        ));
        let mut out = [UNMAPPED; 8];
        let n = from_text(&*t, &AtomicU64::new(0), r(GLO, GLO + 16384), &mut out);
        assert_eq!(n, 3);
        assert_eq!(out[0], Run { lo: GLO, hi: GLO + 8192, prot: READ | WRITE });
        assert_eq!(out[1], Run { lo: GLO + 8192, hi: GLO + 12288, prot: -1 });
        assert_eq!(out[2], Run { lo: GLO + 12288, hi: GLO + 16384, prot: READ });
    }

    #[test]
    fn a_line_cut_anywhere_is_still_one_line() {
        let text = format!("{}{}", line(GLO, GLO + 4096, "rw-p"), line(GLO + 4096, GLO + 8192, "r--p"));
        for step in [1, 2, 3, 7, 0] {
            let t = Maps::with_step(&text, step);
            let mut out = [UNMAPPED; 8];
            assert_eq!(from_text(&t, &AtomicU64::new(0), r(GLO, GLO + 8192), &mut out), 2, "step {step}");
            assert_eq!(out[0].prot, READ | WRITE);
            assert_eq!(out[1].prot, READ);
        }
    }

    #[test]
    fn a_line_longer_than_the_buffer_is_cut_and_the_rest_skipped() {
        let mut text = format!("{:x}-{:x} rw-p 00000000 00:00 0 ", GLO, GLO + 4096);
        text.push_str(&"x".repeat(600));
        text.push('\n');
        text.push_str(&line(GLO + 4096, GLO + 8192, "r--p"));
        let t = Maps::new(&text);
        let mut out = [UNMAPPED; 8];
        let n = from_text(&*t, &AtomicU64::new(0), r(GLO, GLO + 8192), &mut out);
        // the cut line still gives its two addresses and its protection
        assert_eq!(n, 2);
        assert_eq!(out[1], Run { lo: GLO + 4096, hi: GLO + 8192, prot: READ });
    }

    #[test]
    fn a_line_that_is_not_a_line_is_skipped() {
        let t = Maps::new(&format!("nonsense\n{}\n", line(GLO, GLO + 4096, "rw-p")));
        let mut out = [UNMAPPED; 8];
        assert_eq!(from_text(&*t, &AtomicU64::new(0), r(GLO, GLO + 4096), &mut out), 1);
    }

    #[test]
    fn two_threads_marking_one_block_leave_the_newer_generation() {
        static M: Marks = Marks::new();
        M.cover(G);
        let a = M.now();
        let (t1, t2) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (c1, c2) = (Arc::clone(&t1), Arc::clone(&t2));
        let th1 = std::thread::spawn(move || {
            M.mark(GLO, 1 << 18);
            c1.store(M.now(), Relaxed);
        });
        let th2 = std::thread::spawn(move || {
            M.mark(GLO + (1 << 18), 1 << 18);
            c2.store(M.now(), Relaxed);
        });
        th1.join().unwrap();
        th2.join().unwrap();
        let newest = t1.load(Relaxed).max(t2.load(Relaxed));
        assert!(newest > a);
        // the generation only rises: neither thread's store hides the other's
        assert!(!M.clean(r(GLO, GLO + (1 << 18)), a + 1));
        assert!(M.clean(r(GLO, GLO + (2 << 18)), newest + 1));
    }

    #[test]
    fn a_mark_outside_the_guest_block_changes_nothing() {
        static M: Marks = Marks::new();
        M.cover(G);
        let before = M.now();
        M.mark(GHI, 1 << 18); // past the end: clamped to it, so no block
        assert!(M.clean(G, before + 1));
        M.mark(0, 1 << 18); // before the start: clamped to it
        assert!(M.clean(G, before + 1));
        assert!(!M.clean(r(GLO - 1, GLO), before + 1)); // not inside the block
    }

    #[test]
    fn known_takes_an_unread_range_as_read_write() {
        let mut runs = [UNMAPPED; 4];
        let mut n = 0;
        assert!(!known(&mut runs, &mut n, r(GLO, GLO + 4096)));
        assert_eq!(n, 1);
        assert_eq!(runs[0], Run { lo: GLO, hi: GLO + 4096, prot: READ | WRITE });
        runs[0].prot = -1;
        assert!(!known(&mut runs, &mut n, r(GLO, GLO + 4096)));
        runs[0].prot = READ | WRITE;
        assert!(known(&mut runs, &mut n, r(GLO, GLO + 4096)));
    }

}
