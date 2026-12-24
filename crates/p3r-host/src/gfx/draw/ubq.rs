//! Deferred inline uniform buffer updates (`vka_ub_defer.h`): updates are coalesced, later ones win, and
//! the CPU reads them back over guest memory until they are written. Several shadows made for uniform
//! bindings stay current while no changed update touched their range (the update log).

/// Entries of the queue.
pub const MAX: usize = 256;
/// Shadows remembered.
pub const MEMO_N: usize = 8;
/// Changed updates the log remembers.
pub const LOG_N: usize = 128;

/// What [`Ubq::defer`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The queue is full, the range wraps or the memory is out: the caller writes it itself.
    No,
    /// The bytes are already there.
    Same,
    /// The bytes or the bounds changed.
    Changed,
}

#[derive(Default)]
struct Entry {
    dst: u64,
    /// The bytes; its length is the entry's. The storage is kept when the queue is reset.
    data: Vec<u8>,
}

#[derive(Clone, Copy, Default)]
struct Shadow {
    addr: u64,
    size: u64,
    seq: u64,
    other: u64,
    valid: bool,
}

pub struct Ubq {
    n: usize,
    /// The bounds of the entries.
    lo: u64,
    hi: u64,
    /// Changed updates so far, never reset: the log's clock.
    seq: u64,
    /// Update number s (from 1) is at s % LOG_N: its own range, not the entry's.
    log: [(u64, u64); LOG_N],
    memo: [Shadow; MEMO_N],
    memo_next: usize,
    e: Vec<Entry>,
}

/// The end of `[addr, addr + size)`, held at the top of the address space.
fn end(addr: u64, size: u64) -> u64 {
    addr.saturating_add(size)
}

impl Default for Ubq {
    fn default() -> Ubq {
        Ubq::new()
    }
}

impl Ubq {
    pub fn new() -> Ubq {
        Ubq { n: 0, lo: 0, hi: 0, seq: 0, log: [(0, 0); LOG_N], memo: [Shadow::default(); MEMO_N], memo_next: 0, e: Vec::new() }
    }

    /// The entries held.
    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Entry `i`: its address and bytes. Good for any `i` below the length before the last [`reset`](Ubq::reset),
    /// until the next [`defer`](Ubq::defer).
    pub fn entry(&self, i: usize) -> (u64, &[u8]) {
        (self.e[i].dst, &self.e[i].data)
    }

    pub fn memo_clear(&mut self) {
        for m in &mut self.memo {
            m.valid = false;
        }
    }

    pub fn reset(&mut self) {
        self.n = 0;
        self.lo = 0;
        self.hi = 0;
        self.memo_clear();
    }

    /// Whether a changed update after number `since` touched `[addr, addr + size)`; too many since to look
    /// at counts as yes.
    pub fn touched_since(&self, since: u64, addr: u64, size: u64) -> bool {
        if self.seq.wrapping_sub(since) > LOG_N as u64 {
            return true;
        }
        let b = end(addr, size);
        (since.wrapping_add(1)..=self.seq).any(|s| {
            let (lo, hi) = self.log[(s % LOG_N as u64) as usize];
            lo < b && addr < hi
        })
    }

    /// The slot holding the shadow of exactly `[addr, addr + size)` that is still current.
    pub fn memo_find(&self, addr: u64, size: u64, other: u64) -> Option<usize> {
        self.memo.iter().position(|m| {
            m.valid && m.addr == addr && m.size == size && m.other == other && !self.touched_since(m.seq, addr, size)
        })
    }

    /// A slot for a shadow made now (the oldest one's), already marked current.
    pub fn memo_put(&mut self, addr: u64, size: u64, other: u64) -> usize {
        let i = self.memo_next;
        self.memo_next = (i + 1) % MEMO_N;
        self.memo[i] = Shadow { addr, size, seq: self.seq, other, valid: true };
        i
    }

    pub fn overlaps(&self, addr: u64, size: u64) -> bool {
        let b = end(addr, size);
        if self.n == 0 || size == 0 || b <= self.lo || addr >= self.hi {
            return false;
        }
        self.e[..self.n].iter().any(|e| e.dst < b && addr < e.dst + e.data.len() as u64)
    }

    /// Writes the queued bytes of `[addr, addr + out.len())` over `out`, in the order of the entries.
    pub fn apply(&self, addr: u64, out: &mut [u8]) {
        let size = out.len() as u64;
        let b = end(addr, size);
        if self.n == 0 || size == 0 || b <= self.lo || addr >= self.hi {
            return;
        }
        for e in &self.e[..self.n] {
            let lo = e.dst.max(addr);
            let hi = (e.dst + e.data.len() as u64).min(b);
            if lo < hi {
                let n = (hi - lo) as usize;
                let (to, from) = ((lo - addr) as usize, (lo - e.dst) as usize);
                out[to..to + n].copy_from_slice(&e.data[from..from + n]);
            }
        }
    }

    /// Coalesces an update of `data` at `dst` into the queue, keeping the order of writes.
    pub fn defer(&mut self, dst: u64, data: &[u8]) -> Kept {
        let n = data.len() as u64;
        if n == 0 || dst > u64::MAX - n {
            return Kept::No;
        }
        let top = dst + n;
        let mut slot = None;
        for i in (0..self.n).rev() {
            let lo = self.e[i].dst;
            let hi = lo + self.e[i].data.len() as u64;
            if lo <= dst && top <= hi {
                let at = (dst - lo) as usize;
                if self.e[i].data[at..at + data.len()] == *data {
                    return Kept::Same;
                }
                slot = Some(i);
                break;
            }
            // neighbours count: they merge
            if lo <= top && dst <= hi {
                slot = Some(i);
                break;
            }
        }
        if let Some(i) = slot {
            let e = &mut self.e[i];
            let lo = e.dst;
            let old = e.data.len();
            let new_lo = dst.min(lo);
            let new_hi = top.max(lo + old as u64);
            let need = (new_hi - new_lo) as usize;
            if need > old {
                if e.data.try_reserve(need - old).is_err() {
                    return Kept::No;
                }
                e.data.resize(need, 0);
            }
            if new_lo < lo {
                e.data.copy_within(0..old, (lo - new_lo) as usize);
            }
            e.dst = new_lo;
            let at = (dst - new_lo) as usize;
            e.data[at..at + data.len()].copy_from_slice(data);
            self.lo = self.lo.min(new_lo);
            self.hi = self.hi.max(new_hi);
        } else {
            if self.n == MAX {
                return Kept::No;
            }
            let i = self.n;
            if i == self.e.len() {
                if self.e.try_reserve(1).is_err() {
                    return Kept::No;
                }
                self.e.push(Entry::default());
            }
            let e = &mut self.e[i];
            e.data.clear();
            if e.data.try_reserve(data.len()).is_err() {
                return Kept::No;
            }
            e.data.extend_from_slice(data);
            e.dst = dst;
            if self.n == 0 {
                self.lo = dst;
                self.hi = top;
            } else {
                self.lo = self.lo.min(dst);
                self.hi = self.hi.max(top);
            }
            self.n += 1;
        }
        self.seq = self.seq.wrapping_add(1);
        self.log[(self.seq % LOG_N as u64) as usize] = (dst, top);
        Kept::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(q: &Ubq, addr: u64, n: usize) -> Vec<u8> {
        let mut out = vec![0; n];
        q.apply(addr, &mut out);
        out
    }

    #[test]
    fn neighbours_and_contained_updates_merge() {
        let mut q = Ubq::new();
        assert_eq!(q.defer(100, &[1; 4]), Kept::Changed);
        assert_eq!(q.defer(104, &[2; 4]), Kept::Changed); // touching above
        assert_eq!(q.defer(96, &[3; 4]), Kept::Changed); // touching below
        assert_eq!(q.len(), 1);
        assert_eq!(q.entry(0).0, 96);
        assert_eq!(read(&q, 96, 12), [3, 3, 3, 3, 1, 1, 1, 1, 2, 2, 2, 2]);
        assert_eq!(q.defer(101, &[1; 2]), Kept::Same);
        assert_eq!(q.defer(101, &[9; 2]), Kept::Changed);
        assert_eq!(q.defer(113, &[4]), Kept::Changed); // one byte apart: its own entry
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn the_search_goes_from_the_last_entry_and_entries_may_overlap() {
        let mut q = Ubq::new();
        q.defer(0, &[1; 10]);
        q.defer(20, &[2; 10]);
        // touches only the second, which grows over the first
        q.defer(8, &[3; 14]);
        assert_eq!(q.len(), 2);
        assert_eq!(q.entry(1).0, 8);
        assert_eq!(read(&q, 0, 12), [1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3]);
        // both contain [8, 9): the later one takes it
        q.defer(8, &[7]);
        assert_eq!(q.entry(0).1[8], 1);
        assert_eq!(q.entry(1).1[0], 7);
    }

    #[test]
    fn a_wrapping_range_an_empty_one_and_a_full_queue_are_not_kept() {
        let mut q = Ubq::new();
        assert_eq!(q.defer(0, &[]), Kept::No);
        assert_eq!(q.defer(u64::MAX - 1, &[0; 2]), Kept::No);
        assert_eq!(q.defer(u64::MAX - 2, &[0; 2]), Kept::Changed);
        q.reset();
        for i in 0..256u64 {
            assert_eq!(q.defer(i * 10, &[1; 2]), Kept::Changed);
        }
        assert_eq!(q.defer(10_000, &[1; 2]), Kept::No);
        assert_eq!(q.defer(0, &[5; 2]), Kept::Changed); // a held range still updates
    }

    #[test]
    fn the_log_wraps_after_128_changed_updates() {
        let mut q = Ubq::new();
        q.defer(0, &[1]);
        let since = q.seq;
        for i in 0..128u8 {
            q.defer(1000, &[i.wrapping_add(1)]);
        }
        assert!(!q.touched_since(since, 0, 10));
        assert!(q.touched_since(since, 1000, 1));
        q.defer(1000, &[200]);
        assert!(q.touched_since(since, 0, 10)); // 129 since: cannot tell
        assert!(!q.touched_since(q.seq, 1000, 1));
        assert!(!q.touched_since(q.seq - 1, 999, 1));
        assert!(!q.touched_since(q.seq - 1, 1001, 1));
    }

    #[test]
    fn a_shadow_stays_current_until_its_range_or_the_other_count_moves() {
        let mut q = Ubq::new();
        let i = q.memo_put(100, 16, 3);
        assert_eq!(q.memo_find(100, 16, 3), Some(i));
        assert_eq!(q.memo_find(100, 16, 4), None);
        assert_eq!(q.memo_find(100, 15, 3), None);
        assert_eq!(q.memo_find(101, 16, 3), None);
        q.defer(116, &[1]);
        assert_eq!(q.memo_find(100, 16, 3), Some(i));
        q.defer(115, &[1]);
        assert_eq!(q.memo_find(100, 16, 3), None);
        // the slots go round: eight later ones push the first out
        let mut q = Ubq::new();
        for k in 0..8u64 {
            assert_eq!(q.memo_put(k * 100, 4, 0), k as usize);
        }
        assert_eq!(q.memo_put(900, 4, 0), 0);
        assert_eq!(q.memo_find(0, 4, 0), None);
        assert_eq!(q.memo_find(100, 4, 0), Some(1));
        q.reset();
        assert_eq!(q.memo_find(100, 4, 0), None);
    }

    #[test]
    fn random_runs_read_as_a_byte_array_written_in_order() {
        let mut rng = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |m: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % m
        };
        let mut q = Ubq::new();
        let base = 0x1000u64;
        for _ in 0..2000 {
            // what each byte holds since the last reset
            let mut model = [None::<u8>; 400];
            q.reset();
            for _ in 0..next(40) {
                let at = next(360) as usize;
                let n = 1 + next(32) as usize;
                let data: Vec<u8> = (0..n).map(|_| next(3) as u8).collect();
                let changed = (0..n).any(|k| model[at + k] != Some(data[k]));
                let kept = q.defer(base + at as u64, &data);
                assert_ne!(kept, Kept::No);
                if changed {
                    assert_eq!(kept, Kept::Changed);
                }
                for k in 0..n {
                    model[at + k] = Some(data[k]);
                }
                let ra = next(400) as usize;
                let rn = next((400 - ra) as u64 + 1) as usize;
                assert_eq!(q.overlaps(base + ra as u64, rn as u64), model[ra..ra + rn].iter().any(Option::is_some));
                let mut out = vec![0xaa; rn];
                q.apply(base + ra as u64, &mut out);
                let want: Vec<u8> = model[ra..ra + rn].iter().map(|b| b.unwrap_or(0xaa)).collect();
                assert_eq!(out, want);
            }
        }
    }
}
