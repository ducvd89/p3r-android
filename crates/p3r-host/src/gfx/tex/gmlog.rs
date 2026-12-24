//! The raw global memory write log (`vka_tex.c` 1112-1160 and 1195, `vka_gml.h`): each draw or dispatch
//! with a store through raw global memory gets a log of its own, bound at the playing library's format's
//! size and read once its submission is done. Its pools become writes of unknown bytes, so the images over
//! them are uploaded again at the next prepare.
//!
//! Two formats share one buffer size: the bitmap of this host's ABI (bit i of word i / 32 set when a store
//! went through table entry i) and the page-hash set of an older one (word 0 an overflow flag, then
//! 1 << 10 slots of guest pages). The log's own bytes are static memory asked for once, at the first take.

use super::gwlog;
use super::mirror;
use super::sys;
use super::sys::Span;
use crate::gfx::vk::*;
use std::ffi::c_int;

/// `GML_N`: the logs in flight.
pub const N: usize = 256;
/// `DMSH_GMEM_MAP_ENTRIES`.
const MAP_ENTRIES: usize = 8192;
/// `VKA_GML_BITMAP_BYTES`.
pub const BITMAP_BYTES: usize = MAP_ENTRIES / 8;
/// `VKA_GML_PAGES_LOG2`.
const PAGES_LOG2: u32 = 10;
/// `VKA_GML_PAGES_BYTES`.
pub const PAGES_BYTES: usize = (1 + (1 << PAGES_LOG2)) * 4;
/// `VKA_GML_MAX_BYTES`: one buffer size for both formats.
pub const MAX_BYTES: usize = if PAGES_BYTES > BITMAP_BYTES { PAGES_BYTES } else { BITMAP_BYTES };
/// `VKA_ABI_LOG_PAGES`: the log is the page-hash set.
const ABI_LOG_PAGES: u32 = 1;

/// What a log holds: a table entry of the bitmap, or a guest page of the page set.
#[derive(Clone, Copy)]
pub enum Hit {
    Entry(usize),
    Page(u64),
}

/// One log: its static memory, the fence of the submission that holds its stores and whether it is taken.
struct Entry {
    span: Span,
    fence: u64,
    used: bool,
    differs: u32,
}

impl Default for Entry {
    fn default() -> Entry {
        Entry { span: Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 }, fence: 0, used: false, differs: 0 }
    }
}

/// `g_gml`, `g_gml_init`, `g_gml_pages`, `g_gml_full` and `g_gml_none`. Under the cache's lock.
#[derive(Default)]
pub struct Log {
    entries: Vec<Entry>,
    init: bool,
    /// `g_gml_pages`: the pages the logs' stores wrote.
    pub pages: u64,
    /// `g_gml_full`: the logs that ran out of slots.
    pub full: u64,
    /// `g_gml_none`: the takes that found no free log.
    pub none: u64,
    /// `gml_ctx`: the pool table, read once a poll at its first entry.
    lo: Vec<u64>,
    hi: Vec<u64>,
    bda: Vec<u64>,
    nchunks: c_int,
}

/// `vka_gml_bytes`: the bytes a log of a library with these differences is bound with.
pub fn bytes(differs: u32) -> u32 {
    if differs & ABI_LOG_PAGES != 0 {
        PAGES_BYTES as u32
    } else {
        BITMAP_BYTES as u32
    }
}

/// `vka_gml_walk`: a done log of that format. `Hit::Entry(k)` for each table entry k >= 1 of the bitmap,
/// `Hit::Page(address)` for each 4 KiB guest page of the page set. True = the page set ran out of slots.
pub fn walk(words: &[u32], differs: u32, mut f: impl FnMut(Hit)) -> bool {
    if differs & ABI_LOG_PAGES != 0 {
        for k in 1..=(1 << PAGES_LOG2) {
            if words[k] != 0 {
                f(Hit::Page((words[k] as u64) << 12));
            }
        }
        return words[0] != 0;
    }
    for wd in 0..BITMAP_BYTES / 4 {
        let mut bits = words[wd];
        while bits != 0 {
            let k = wd * 32 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if k > 0 {
                f(Hit::Entry(k));
            }
        }
    }
    false
}

impl Log {
    pub fn new() -> Log {
        Log { entries: (0..N).map(|_| Entry::default()).collect(), ..Default::default() }
    }

    /// `vka_tex_gml_take`: a log for one draw or dispatch, or none free. The caller holds the cache's
    /// lock. `None` = no log free, so the caller binds an unread one.
    pub fn take(&mut self) -> Option<VkDescriptorBufferInfo> {
        let differs = sys::shader_lib_differs();
        let n = bytes(differs);
        // Static memory for all of them is asked for once, at the first take. A failure ends the loop:
        // the later logs stay without memory and are never given out.
        if !self.init {
            self.init = true;
            for e in &mut self.entries {
                let (r, s) = sys::vka_static(MAX_BYTES as u64, sys::sb_align());
                if r != VK_SUCCESS {
                    break;
                }
                e.span = s;
            }
        }
        for e in self.entries.iter_mut() {
            if e.used || e.span.ptr.is_null() {
                continue;
            }
            e.used = true;
            e.fence = 0;
            e.differs = differs;
            // SAFETY: the span is MAX_BYTES of host-visible memory.
            unsafe { std::ptr::write_bytes(e.span.ptr, 0, n as usize) };
            // A log in flight: no guest level is known not to overlap a store it has not consumed.
            mirror::set_gml_busy(true);
            return Some(VkDescriptorBufferInfo { buffer: e.span.buf, offset: e.span.off, range: n as u64 });
        }
        self.none += 1;
        crate::vred_once!("more than {N} raw global memory write logs in flight: stores of later draws are not followed into textures");
        None
    }

    /// `vka_tex_gw_commit`'s half over the logs: an entry with no fence yet belongs to this submission.
    pub fn commit(&mut self, fence: u64) {
        for e in &mut self.entries {
            if e.used && e.fence == 0 {
                e.fence = fence;
            }
        }
    }

    /// `gml_poll`: every taken log whose fence is done is read once and let go. The caller holds the
    /// cache's lock. Runs first in the prepare's walk of the GPU writes, always, also when the log of
    /// writes is empty.
    pub fn poll(&mut self, done: u64, gw: &mut gwlog::Log) {
        // The pool table and the write log are borrowed apart from the entries, which are read and let
        // go one by one.
        let Log { lo, hi, bda, nchunks, .. } = self;
        if lo.len() < MAP_ENTRIES {
            lo.resize(MAP_ENTRIES, 0);
            hi.resize(MAP_ENTRIES, 0);
            bda.resize(MAP_ENTRIES, 0);
        }
        *nchunks = -1; // the chunks are read once a poll, at the first entry
        let mut pages = 0u64;
        let mut full = 0u64;
        for i in 0..self.entries.len() {
            let (used, fence, differs, ptr) = {
                let e = &self.entries[i];
                (e.used, e.fence, e.differs, e.span.ptr)
            };
            // An entry without a fence yet (its submission is still being recorded) is never read.
            if !used || fence == 0 || fence > done {
                continue;
            }
            // SAFETY: the span is MAX_BYTES of host-visible memory, zeroed when it was taken.
            let words = unsafe { std::slice::from_raw_parts(ptr.cast::<u32>(), MAX_BYTES / 4) };
            let mut got = 0u64;
            let f = walk(words, differs, |h| {
                match h {
                    Hit::Entry(k) => {
                        if *nchunks < 0 {
                            *nchunks = sys::mem_chunks(lo.as_mut_ptr(), hi.as_mut_ptr(), bda.as_mut_ptr(), MAP_ENTRIES as c_int - 1);
                        }
                        if k as c_int - 1 >= *nchunks {
                            return;
                        }
                        // SAFETY: k - 1 is an index of the chunks.
                        let (a, b) = unsafe { (*lo.get_unchecked(k - 1), *hi.get_unchecked(k - 1)) };
                        got += gw.store(a, b, fence);
                    }
                    Hit::Page(a) => {
                        got += gw.store(a, a.wrapping_add(4096), fence);
                    }
                }
            });
            pages = pages.wrapping_add(got);
            full += u64::from(f);
            if f {
                crate::vred_once!("a raw global memory write log ran out of slots: some stores are not followed into textures");
            }
            self.entries[i].used = false;
        }
        self.pages = self.pages.wrapping_add(pages);
        self.full += full;
        // The mirror's flag follows the entries: true exactly while one is in use.
        mirror::set_gml_busy(self.entries.iter().any(|e| e.used));
    }

    /// Whether a log is in flight, for [`mirror`].
    pub fn busy(&self) -> bool {
        self.entries.iter().any(|e| e.used)
    }

    /// A table entry of this log's bitmap, as a store through it leaves it. The host never writes the
    /// log's own bytes: the shader library does. The tests of [`super::prepare`] do, to have a store to read.
    #[cfg(test)]
    pub fn mark(&self, k: usize) {
        // SAFETY: the log's memory is MAX_BYTES of host-visible memory, zeroed at its take.
        let w = unsafe { std::slice::from_raw_parts_mut(self.entries[0].span.ptr.cast::<u32>(), BITMAP_BYTES / 4) };
        w[k / 32] |= 1u32 << (k % 32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::gwlog::{self, Kind, Quick};

    /// A log's words, as the modules write them.
    fn bitmap(entries: &[usize]) -> Vec<u32> {
        let mut w = vec![0u32; BITMAP_BYTES / 4];
        for &k in entries {
            w[k / 32] |= 1u32 << (k % 32);
        }
        w
    }

    /// A table entry of a taken log's bitmap, as a store through it would leave it.
    fn mark(l: &Log, k: usize) {
        l.mark(k);
    }

    fn page_set(overflow: bool, addrs: &[u64]) -> Vec<u32> {
        let mut w = vec![0u32; 1 + (1 << PAGES_LOG2)];
        w[0] = u32::from(overflow);
        for (i, &a) in addrs.iter().enumerate() {
            w[1 + i] = (a >> 12) as u32;
        }
        w
    }

    #[test]
    fn the_two_formats_take_their_own_bytes() {
        assert_eq!(bytes(0), BITMAP_BYTES as u32);
        assert_eq!(bytes(ABI_LOG_PAGES), PAGES_BYTES as u32);
        // one buffer size for both
        assert_eq!(MAX_BYTES, PAGES_BYTES);
    }

    #[test]
    fn the_bitmap_walk_skips_entry_zero() {
        let w = bitmap(&[0, 1, 33, 64]);
        let mut got = Vec::new();
        assert!(!walk(&w, 0, |h| {
            assert!(matches!(h, Hit::Entry(_)), "no page of a bitmap log");
            if let Hit::Entry(k) = h {
                got.push(k);
            }
        }));
        assert_eq!(got, vec![1, 33, 64]);
    }

    #[test]
    fn the_page_walk_reports_its_overflow() {
        let w = page_set(false, &[0x4000, 0x8000]);
        let mut got = Vec::new();
        assert!(!walk(&w, ABI_LOG_PAGES, |h| {
            assert!(matches!(h, Hit::Page(_)), "no entry of a page log");
            if let Hit::Page(a) = h {
                got.push(a);
            }
        }));
        assert_eq!(got, vec![0x4000, 0x8000]);
        assert!(walk(&page_set(true, &[0x4000]), ABI_LOG_PAGES, |_| {}));
    }

    /// A take asks for the static memory once, at the first one, and hands out the same block again.
    #[test]
    fn a_take_makes_the_memory_once() {
        sys::set_make(|m| m.static_ok = true);
        let mut l = Log::new();
        let a = l.take().expect("a log");
        assert_eq!(a.range, BITMAP_BYTES as u64);
        assert!(l.busy());
        let b = l.take().expect("a log");
        assert_eq!(b.buffer, a.buffer);
        // both in flight: the flag stays
        assert!(l.busy());
    }

    #[test]
    fn a_failure_leaves_the_logs_without_memory() {
        sys::set_make(|m| m.static_ok = false);
        let mut l = Log::new();
        assert!(l.take().is_none());
        assert_eq!(l.none, 1);
        assert!(!l.busy());
    }

    /// A poll reads a done log once and lets it go; an entry with no fence yet is never read.
    #[test]
    fn a_poll_reads_a_done_log_and_lets_it_go() {
        sys::set_make(|m| {
            m.static_ok = true;
            m.chunks.push((0x10_0000, 0x10_4000, 0));
            m.chunks.push((0x20_0000, 0x20_4000, 0));
        });
        let q = Quick::new();
        let mut gw = gwlog::Log::new(&q);
        let mut l = Log::new();
        let _ = l.take().expect("a log");
        mark(&l, 1);
        mark(&l, 2);
        // no fence yet: the submission is still being recorded
        l.poll(0, &mut gw);
        assert!(l.busy());
        assert_eq!(gw.len(), 0);
        // a fence beyond done: not read
        l.commit(5);
        l.poll(4, &mut gw);
        assert!(l.busy());
        // done: read once
        l.poll(5, &mut gw);
        assert!(!l.busy());
        assert_eq!(gw.len(), 2);
        assert_eq!(l.pages, 8); // two chunks of four 4 KiB pages
        assert_eq!(gw.iter().next().unwrap().kind, Kind::Opaque);
        // read once: a second poll of the same fence does nothing
        l.poll(5, &mut gw);
        assert_eq!(gw.len(), 2);
    }

    /// An entry a covering opaque write already holds is not added again, and counts no pages.
    #[test]
    fn a_covered_entry_adds_nothing() {
        sys::set_make(|m| {
            m.static_ok = true;
            m.chunks.push((0x10_0000, 0x10_4000, 0));
        });
        let q = Quick::new();
        let mut gw = gwlog::Log::new(&q);
        gw.add(Kind::Opaque, 0x10_0000, 0x4000, 0, 0, None);
        let mut l = Log::new();
        let _ = l.take().expect("a log");
        mark(&l, 1);
        l.commit(1);
        l.poll(1, &mut gw);
        assert_eq!(gw.len(), 1);
        assert_eq!(l.pages, 0);
    }

    /// The flag [`mirror`] asks: true while an entry is taken, false once the last one is let go.
    #[test]
    fn the_busy_flag_follows_the_entries() {
        sys::set_make(|m| {
            m.static_ok = true;
            m.chunks.push((0x10_0000, 0x10_4000, 0));
        });
        mirror::set_gml_busy(false);
        let q = Quick::new();
        let mut gw = gwlog::Log::new(&q);
        let mut l = Log::new();
        let _ = l.take().expect("a log");
        assert!(mirror::gml_busy());
        l.commit(1);
        l.poll(1, &mut gw);
        assert!(!mirror::gml_busy());
    }
}