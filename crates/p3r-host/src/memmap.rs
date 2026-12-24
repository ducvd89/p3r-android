//! The bookkeeping of the guest's address space: which 4 KiB pages of the alias region are mapped, which
//! ranges are borrowed by `MapMemory`, and what `QueryMemory` answers. No system calls; the kernel module
//! acts on what these say.

use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

pub const PAGE: u64 = 0x1000;

pub const RES_UNALIGNED: u32 = 0xCC01;
pub const RES_BAD_SIZE: u32 = 0xCA01;
pub const RES_BAD_RANGE: u32 = 0xD401;
pub const RES_BAD_REGION: u32 = 0xDC01;

/// `svc::MemoryState` values the guest sees.
pub mod state {
    pub const FREE: u32 = 0;
    pub const CODE: u32 = 3;
    pub const CODE_DATA: u32 = 4;
    pub const HEAP: u32 = 5;
    pub const STACK: u32 = 0x0B;
}

/// Whether `[addr, addr + size)` lies inside `[base, base + capacity)`, without overflow.
pub fn contains(base: u64, capacity: u64, addr: u64, size: u64) -> bool {
    addr >= base && size <= capacity && addr - base <= capacity - size
}

/// The pages an offset and size touch.
pub fn page_span(off: u64, size: u64) -> (u64, u64) {
    (off / PAGE, (off + size).div_ceil(PAGE))
}

// ---- a bit per page ----

/// A bitmap that threads read without a lock; changes are made by one writer at a time.
pub struct PageBits(Box<[AtomicU64]>);

fn mask(shift: u64, n: u64) -> u64 {
    (if n == 64 { u64::MAX } else { (1u64 << n) - 1 }) << shift
}

/// The words of `[first, end)` as (word index, mask of the range's bits in it).
fn words(first: u64, end: u64) -> impl Iterator<Item = (usize, u64)> {
    let mut p = first;
    std::iter::from_fn(move || {
        if p >= end {
            return None;
        }
        let shift = p & 63;
        let n = (end - p).min(64 - shift);
        let item = ((p >> 6) as usize, mask(shift, n));
        p += n;
        Some(item)
    })
}

impl PageBits {
    pub fn new(pages: u64) -> Self {
        // vec![0; n] comes from calloc: the words of a 64 GiB region cost memory only once touched
        let words = vec![0u64; (pages / 64 + 1) as usize].into_boxed_slice();
        // SAFETY: AtomicU64 has the size and alignment of u64 (64-bit targets).
        Self(unsafe { Box::from_raw(Box::into_raw(words) as *mut [AtomicU64]) })
    }

    pub fn get(&self, p: u64) -> bool {
        self.0[(p >> 6) as usize].load(SeqCst) >> (p & 63) & 1 != 0
    }

    /// Sets or clears `[first, end)`; how many bits changed.
    pub fn change(&self, first: u64, end: u64, set: bool) -> u64 {
        words(first, end)
            .map(|(i, m)| {
                let old = if set { self.0[i].fetch_or(m, SeqCst) } else { self.0[i].fetch_and(!m, SeqCst) };
                u64::from(((if set { !old } else { old }) & m).count_ones())
            })
            .sum()
    }

    /// How many bits of `[first, end)` are clear.
    pub fn count_clear(&self, first: u64, end: u64) -> u64 {
        words(first, end).map(|(i, m)| u64::from((!self.0[i].load(SeqCst) & m).count_ones())).sum()
    }

    /// The first page after `p`, below `end`, whose bit is not `value`; `end` when there is none.
    pub fn run_end(&self, p: u64, end: u64, value: bool) -> u64 {
        for (i, m) in words(p + 1, end) {
            let bits = self.0[i].load(SeqCst);
            let other = (if value { !bits } else { bits }) & m;
            if other != 0 {
                return i as u64 * 64 + u64::from(other.trailing_zeros());
            }
        }
        end
    }

    /// The run of equal bits around `p` within `[0, total)`, and its value.
    pub fn run_around(&self, p: u64, total: u64) -> (u64, u64, bool) {
        let value = self.get(p);
        let mut lo = p;
        while lo > 0 {
            let first = (lo - 1) & !63;
            let bits = self.0[(first >> 6) as usize].load(SeqCst);
            let other = (if value { !bits } else { bits }) & mask(0, lo - first);
            if other != 0 {
                lo = first + 64 - u64::from(other.leading_zeros());
                break;
            }
            lo = first;
        }
        (lo, self.run_end(p, total, value), value)
    }
}

/// Before `[off, off + size)` of the alias region is marked mapped: hands `zero` the page ranges that are
/// not mapped now but lie in host pages opened before (they may hold old bytes), then marks the host pages
/// opened. Host pages never opened are zero already and are not touched, so they stay uncommitted.
/// `ratio` is guest pages in a host page.
pub fn initialize(mapped: &PageBits, opened: &PageBits, off: u64, size: u64, ratio: u64, mut zero: impl FnMut(u64, u64)) {
    let (first, end) = page_span(off, size);
    let mut p = first;
    while p < end {
        let value = mapped.get(p);
        let next = mapped.run_end(p, end, value);
        if !value {
            let (mut clear, mut q) = (p, p);
            while q < next {
                let host = q / ratio;
                let stop = ((host + 1) * ratio).min(next);
                if !opened.get(host) {
                    if clear < q {
                        zero(clear, q);
                    }
                    clear = stop;
                }
                q = stop;
            }
            if clear < next {
                zero(clear, next);
            }
        }
        p = next;
    }
    opened.change(first / ratio, (end - 1) / ratio + 1, true);
}

/// The host pages `UnmapPhysicalMemory` of `[off, off + size)` may give back: the range rounded out to host
/// pages of `host` bytes, without an edge page on which a mapped guest page outside the range lives.
pub fn release_span(mapped: &PageBits, off: u64, size: u64, host: u64) -> (u64, u64) {
    let (end, mut lo) = (off + size, off & !(host - 1));
    let mut hi = (end + host - 1) & !(host - 1);
    if (off - lo) / PAGE != mapped.count_clear(lo / PAGE, off / PAGE) {
        lo += host;
    }
    if (hi - end) / PAGE != mapped.count_clear(end / PAGE, hi / PAGE) {
        hi -= host;
    }
    (lo, hi)
}

// ---- borrowed ranges ----

/// One `MapMemory`: `size` bytes of `src` seen at `base` (in the stack region).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mapping {
    pub base: u64,
    pub size: u64,
    pub src: u64,
}

fn overlaps(a: u64, an: u64, b: u64, bn: u64) -> bool {
    a < b.wrapping_add(bn) && b < a.wrapping_add(an)
}

pub fn mapping_at(maps: &[Mapping], addr: u64, size: u64) -> Option<usize> {
    maps.iter().position(|m| overlaps(addr, size, m.base, m.size))
}

pub fn source_busy(maps: &[Mapping], addr: u64, size: u64) -> bool {
    maps.iter().any(|m| overlaps(addr, size, m.src, m.size))
}

/// The argument checks `MapMemory` and `UnmapMemory` share; 0 when they pass.
pub fn map_arguments(stack: u64, stack_cap: u64, dst: u64, src: u64, size: u64) -> u32 {
    if (dst | src) & (PAGE - 1) != 0 {
        return RES_UNALIGNED;
    }
    if size == 0 || size & (PAGE - 1) != 0 {
        return RES_BAD_SIZE;
    }
    if size > u64::MAX - src || size > u64::MAX - dst {
        return RES_BAD_RANGE;
    }
    if contains(stack, stack_cap, dst, size) { 0 } else { RES_BAD_REGION }
}

// ---- QueryMemory ----

/// The guest block and its regions, in address order: alias, stack, heap.
#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub base: u64,
    pub reserve: u64,
    pub alias: u64,
    pub alias_cap: u64,
    pub stack: u64,
    pub stack_cap: u64,
    pub heap: u64,
    pub heap_cap: u64,
}

impl Space {
    /// The block at `base`: 256 MiB that stay unused, the alias region, the stack region, the heap region.
    pub const fn at(base: u64, reserve: u64, alias_cap: u64, stack_cap: u64) -> Self {
        let alias = base + 0x1000_0000;
        let stack = alias + alias_cap;
        let heap = stack + stack_cap;
        Space { base, reserve, alias, alias_cap, stack, stack_cap, heap, heap_cap: reserve - (heap - base) }
    }
}

/// Where one loaded module's parts lie (offsets from `base`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Image {
    pub base: u64,
    pub size: u64,
    pub text_end: u64,
    pub ro_off: u64,
    pub data_off: u64,
    pub key_page_off: u64,
    pub key_page_size: u64,
    /// Negative: the rewriter's patch area lies before the module. Positive: after it.
    pub patch_off: i64,
    pub patch_len: u64,
    pub back_off: u64,
    pub back_len: u64,
}

impl Image {
    fn holds(&self, addr: u64) -> bool {
        let before = self.base.wrapping_add_signed(self.patch_off);
        (addr >= self.base && addr < self.base + self.size)
            || (self.patch_off < 0 && addr >= before && addr < before + self.patch_len)
    }

    /// Narrows `[lo, hi)` around `off` inside the data part so that the pages the loader sealed read-only
    /// are their own regions; the permission of `off` (3 RW, 1 R).
    fn data_query(&self, off: u64, lo: &mut u64, hi: &mut u64) -> u32 {
        // the loader seals at 16 KiB boundaries whatever the host's page size
        const SEAL: u64 = 0x3FFF;
        let mut perm = 3;
        let mut run = |start: u64, end: u64| {
            if start >= end {
                return;
            }
            if off < start {
                *hi = (*hi).min(start);
            } else if off >= end {
                *lo = (*lo).max(end);
            } else {
                *lo = (*lo).max(start);
                *hi = (*hi).min(end);
                perm = 1;
            }
        };
        run(0, (self.text_end + SEAL) & !SEAL);
        if self.patch_off > 0 {
            run(self.patch_off as u64 & !SEAL, self.size);
        }
        if self.back_len != 0 {
            run(self.back_off, self.back_off + self.back_len);
        }
        run(self.key_page_off, self.key_page_off + self.key_page_size);
        perm
    }

    fn ro(&self) -> u64 {
        if self.ro_off != 0 { self.ro_off } else { self.text_end }
    }

    /// Whether `[addr, addr + size)` is writable data of this module: valid backing for `MapMemory`.
    pub fn data_backs(&self, addr: u64, size: u64) -> bool {
        if !contains(self.base, self.size, addr, size) {
            return false;
        }
        let mut lo = if self.data_off != 0 { self.data_off } else { self.ro() };
        let mut hi = if self.patch_off > 0 {
            self.patch_off as u64
        } else if self.back_len != 0 {
            self.back_off
        } else {
            self.size
        };
        let off = addr - self.base;
        let perm = self.data_query(off, &mut lo, &mut hi);
        perm == 3 && hi >= lo && contains(lo, hi - lo, off, size)
    }

    /// Horizon's layout of a module: code (RX), read-only data (R), data and bss (RW). The SDK's unwinder
    /// walks back over "code RX" regions to find a module's start and forward over code and data to find its
    /// end, so the rewriter's patch areas are reported as data RX: as code they would join the module before.
    fn region(&self, addr: u64) -> (u64, u64, u32, u32) {
        use state::{CODE, CODE_DATA};
        let mb = self.base;
        if addr < mb {
            return (mb.wrapping_add_signed(self.patch_off), self.patch_len, CODE_DATA, 5);
        }
        let off = addr - mb;
        let ro = self.ro();
        let data = if self.data_off != 0 { self.data_off } else { ro };
        let patch = if self.patch_off > 0 {
            self.patch_off as u64
        } else if self.back_len != 0 {
            self.back_off
        } else {
            self.size
        };
        if off < ro {
            (mb, ro, CODE, 5)
        } else if off < data {
            (mb + ro, data - ro, CODE, 1)
        } else if off < patch {
            let (mut lo, mut hi) = (data, patch);
            let perm = self.data_query(off, &mut lo, &mut hi);
            (mb + lo, hi - lo, CODE_DATA, perm)
        } else {
            (mb + patch, self.size - patch, CODE_DATA, 5)
        }
    }
}

/// `svc::MemoryInfo` less the fields that are always 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub base: u64,
    pub size: u64,
    pub state: u32,
    pub attr: u32,
    pub perm: u32,
}

/// `[b, b + n)` as a neighbour of `addr`: an end at or below `addr` raises `lo`, a start above it lowers
/// `hi` (0: the end of the address space).
fn span_edge(addr: u64, lo: &mut u64, hi: &mut u64, b: u64, n: u64) {
    if n == 0 {
        return;
    }
    if b.wrapping_add(n) <= addr {
        *lo = (*lo).max(b.wrapping_add(n));
    } else if b > addr && (*hi == 0 || b < *hi) {
        *hi = b;
    }
}

/// What the process holds, as `QueryMemory` sees it.
pub struct View<'a> {
    pub space: Space,
    pub heap_len: u64,
    pub maps: &'a [Mapping],
    pub alias: &'a PageBits,
    pub images: &'a [Image],
}

impl View<'_> {
    /// The mapped or unmapped run of the alias region around `addr`.
    fn alias_run(&self, addr: u64) -> (u64, u64, bool) {
        let s = &self.space;
        let (lo, hi, mapped) = self.alias.run_around((addr - s.alias) / PAGE, s.alias_cap / PAGE);
        (s.alias + lo * PAGE, (hi - lo) * PAGE, mapped)
    }

    /// The answer for `addr`; `stack` is the calling host thread's stack (top, size).
    pub fn query(&self, addr: u64, stack: (u64, u64)) -> Info {
        let mut i = self.region(addr, stack);
        // What MapMemory borrows is reported locked and without access, as its own region.
        // Wrapping: the last free region ends at 2^64.
        let (mut lo, mut left) = (i.base, i.size);
        for m in self.maps {
            let (src, end) = (m.src, m.src + m.size);
            let (mut lower, mut upper) = (lo, left);
            if addr >= src && addr < end {
                lower = lower.max(src);
                upper = upper.min(end.wrapping_sub(lo));
                i.attr = 1;
                i.perm = 0;
            } else if end <= addr && end > lower {
                lower = end;
            } else if src > addr && src.wrapping_sub(lo) < upper {
                upper = src.wrapping_sub(lo);
            }
            left = upper.wrapping_sub(lower.wrapping_sub(lo));
            lo = lower;
        }
        i.base = lo;
        i.size = left;
        i
    }

    fn region(&self, addr: u64, (top, stack_size): (u64, u64)) -> Info {
        let s = &self.space;
        let info = |base, size, state, perm| Info { base, size, state, attr: 0, perm };
        if addr >= s.heap && addr < s.heap + self.heap_len {
            return info(s.heap, self.heap_len, state::HEAP, 3);
        }
        if let Some(k) = mapping_at(self.maps, addr, 1) {
            let m = &self.maps[k];
            return info(m.base, m.size, state::STACK, 3);
        }
        let alias_end = s.alias + s.alias_cap;
        let in_alias = addr >= s.alias && addr < alias_end;
        let (mut rb, mut rn) = (0, 0);
        if in_alias {
            let mapped;
            (rb, rn, mapped) = self.alias_run(addr);
            if mapped {
                return info(rb, rn, state::HEAP, 3);
            }
        }
        if addr >= s.base && addr < s.base + s.reserve {
            // free: up to the next mapping or the heap's edge
            let (mut lo, mut hi) = (s.base, s.base + s.reserve);
            if addr >= s.heap {
                lo = s.heap + self.heap_len;
            } else {
                hi = hi.min(s.heap);
            }
            if in_alias {
                if rb > s.alias {
                    lo = lo.max(rb);
                }
                if rb + rn < alias_end {
                    hi = hi.min(rb + rn);
                }
            } else if s.alias_cap != 0 && addr < s.alias {
                let (rb, rn, mapped) = self.alias_run(s.alias);
                let edge = if mapped { s.alias } else { rb + rn };
                if mapped || edge < alias_end {
                    hi = hi.min(edge);
                }
            } else if s.alias_cap != 0 {
                let (rb, _, mapped) = self.alias_run(alias_end - 1);
                let edge = if mapped { alias_end } else { rb };
                if mapped || edge > s.alias {
                    lo = lo.max(edge);
                }
            }
            for m in self.maps {
                span_edge(addr, &mut lo, &mut hi, m.base, m.size);
            }
            return info(lo, hi - lo, state::FREE, 0);
        }
        if let Some(m) = self.images.iter().find(|m| m.holds(addr)) {
            let (base, size, st, perm) = m.region(addr);
            return info(base, size, st, perm);
        }
        // The SDK asks about the sp of its main thread and later asserts that sp is still inside what it was
        // told: the host thread's whole stack, not a page of it.
        if addr < top && addr >= top - stack_size {
            return info(top - stack_size, stack_size, state::STACK, 3);
        }
        // Other host memory: free, from the region below to the one above, as Horizon answers a free region
        // whole. A walk of the address space ends where base + size wraps to 0.
        let (mut lo, mut hi) = (0, 0);
        span_edge(addr, &mut lo, &mut hi, s.base, s.reserve);
        span_edge(addr, &mut lo, &mut hi, top - stack_size, stack_size);
        for m in self.images {
            span_edge(addr, &mut lo, &mut hi, m.base, m.size);
            if m.patch_off < 0 {
                span_edge(addr, &mut lo, &mut hi, m.base.wrapping_add_signed(m.patch_off), m.patch_len);
            }
        }
        info(lo, u64::wrapping_sub(hi, lo), state::FREE, 0)
    }
}

// ---- reads on the host's behalf ----

/// Copies `[addr, addr + len)` into `dst` without touching a page the guest has not mapped: those read as
/// zeros. `copy(off, len)` copies from `addr + off` and returns how much it could: a page unmapped during the
/// copy also reads as zeros. Returns the number of pages zeroed.
pub fn read_mapped(dst: &mut [u8], addr: u64, mapped: impl Fn(u64) -> bool, mut copy: impl FnMut(&mut [u8], u64) -> usize) -> u64 {
    let end = addr + dst.len() as u64;
    let page_end = |p: u64| ((p & !(PAGE - 1)) + PAGE).min(end);
    let (mut p, mut zeroed) = (addr, 0);
    while p < end {
        let mut e = page_end(p);
        if !mapped(p & !(PAGE - 1)) {
            dst[(p - addr) as usize..(e - addr) as usize].fill(0);
            zeroed += 1;
            p = e;
            continue;
        }
        while e < end && mapped(e) {
            e = page_end(e);
        }
        let got = copy(&mut dst[(p - addr) as usize..(e - addr) as usize], p) as u64;
        if got == e - p {
            p = e;
            continue;
        }
        // the readable prefix stays, the page the copy stopped in is zeros, the rest is looked at again
        let next = page_end(p + got);
        dst[(p + got - addr) as usize..(next - addr) as usize].fill(0);
        zeroed += 1;
        p = next;
    }
    zeroed
}

/// What one more address region may take: the alias region past the regions made so far, less 256 MiB for
/// later ones, in 32 MiB steps. `regions` are (offset, size) in the alias region.
pub fn alias_room(alias_cap: u64, regions: &[(u64, u64)]) -> u64 {
    // the SDK's node area, which it takes first
    const NODES: u64 = 0x3E0_0000;
    const LATER: u64 = 0x1000_0000;
    let reach = regions.iter().map(|&(off, size)| off + size).fold(NODES, u64::max);
    if alias_cap > reach + LATER { (alias_cap - reach - LATER) & !0x1FF_FFFF } else { 0 }
}

#[cfg(test)]
mod tests;
