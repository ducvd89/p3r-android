//! The driver constant segments and raw global memory's table, kept from the last draw of this submission
//! that filled them: a draw whose segment holds the same bytes binds the same scratch span, so its pushes
//! match the earlier ones. A span lives until the submission's fence, so all is forgotten at each
//! submission's start.

use crate::gfx::bind::{vka_drv_fill, vka_drv_size, NSTAGE};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::shader::types::Span;
use crate::gfx::tex::gmlog;
use crate::gfx::vk::*;

const DRV_SIZE: usize = 0xA00;
const PUSH_BANK: i32 = 24;
const POOL_DYN: i32 = 2;
/// The support buffer's size.
const SUPPORT_SIZE: u64 = super::statics::SUPPORT_SIZE;
/// Entries of the global memory table, and the bytes of one.
pub const MAP_ENTRIES: usize = 8192;
pub const MAP_ENTRY: usize = 32;
const INDEX_BITS: u32 = 13;
const HINT_WORD: usize = 6;
const HINT_SHIFT: u32 = 21;

const _: () = assert!(MAP_ENTRIES == 1 << INDEX_BITS);

pub trait Api {
    fn scratch(&mut self, n: u64, align: u64) -> Option<Span>;
    /// The segments' and the sparse pools' generations.
    fn gmem_gen(&mut self) -> (u64, u64);
    /// Where an access in no pool goes.
    fn mem_sink(&mut self) -> u64;
    /// The placed segments by address, at most as many as the slices hold; the count.
    fn mem_chunks(&mut self, lo: &mut [u64], hi: &mut [u64], bda: &mut [u64]) -> usize;
    /// A write log whose stores the texture cache reads when the submission is done.
    fn gml_take(&mut self) -> Option<VkDescriptorBufferInfo>;
    fn lib_differs(&mut self) -> u32;
}

/// The span a compute dispatch's c0 was filled into: the GPU copies an indirect dispatch's counts there.
#[derive(Clone, Copy, Default)]
pub struct C0At {
    pub buf: VkBuffer,
    pub off: VkDeviceSize,
}

/// The push dedupe's counts, which the statistics line shows.
#[derive(Default)]
pub struct PushCounts {
    pub skip_all: u64,
    pub push_all: u64,
    /// Descriptors the partial pushes wrote, and the descriptors of those draws.
    pub delta_w: u64,
    pub delta_all: u64,
}

struct Slot {
    valid: bool,
    span: Span,
    /// What the bytes were filled from.
    key: [u64; 3],
    bytes: [u8; DRV_SIZE],
}

/// Valid as zero bytes.
pub struct Memo {
    slots: [[Slot; 3]; NSTAGE],
    tmp: [u8; DRV_SIZE],
    gm_valid: bool,
    gm_gen: (u64, u64),
    gm_at: (VkBuffer, VkDeviceSize),
    lo: [u64; MAP_ENTRIES],
    hi: [u64; MAP_ENTRIES],
    bda: [u64; MAP_ENTRIES],
    /// The support buffer's copy with the last alpha test reference.
    sm_valid: bool,
    sm_ref: u32,
    sm_at: (VkBuffer, VkDeviceSize),
    /// Segments bound again, by stamp or by bytes; `stamp` counts the former alone.
    pub hit: u64,
    pub miss: u64,
    pub stamp: u64,
    /// The statistics line's last readings: hit, miss, skipped and pushed sets.
    last: [u64; 4],
    last_lock: (u64, u64),
}

fn info(buffer: VkBuffer, offset: VkDeviceSize, range: usize) -> VkDescriptorBufferInfo {
    VkDescriptorBufferInfo { buffer, offset, range: range as u64 }
}

/// What a graphics segment is filled from, as stamps and values: c0, c2, the pushed bank.
pub fn key(d: &DState, st: usize, slot: usize, pool: i32) -> [u64; 3] {
    match slot {
        0 => [d.s_ssbo[st], u64::from(d.b.base_instance), u64::from(d.b.samples)],
        1 => [d.s_tex[st], (pool & POOL_DYN) as u64, 0],
        _ => [d.s_push, 0, 0],
    }
}

impl Memo {
    /// `drv_memo_reset`.
    pub fn reset(&mut self) {
        for s in self.slots.iter_mut().flatten() {
            s.valid = false;
        }
        self.gm_valid = false;
        self.sm_valid = false;
    }

    /// `drv_seg`: driver segment `bank` of stage `st`. None: no staging memory. `c0` receives the span of
    /// a c0 that is not kept (compute).
    #[allow(clippy::too_many_arguments)]
    pub fn seg(&mut self, api: &mut impl Api, ub_align: u64, d: &DState, st: usize, bank: i32, pool: i32, c0: Option<&mut C0At>) -> Option<VkDescriptorBufferInfo> {
        let sz = vka_drv_size(bank);
        // One slot per segment kind. Another driver bank takes the fill below: sharing the push bank's
        // slot, an all-zero push block would match it and the short span would be bound at full size.
        let slot = match bank {
            0 => Some(0),
            2 => Some(1),
            PUSH_BANK => Some(2),
            _ => None,
        };
        if let Some(slot) = slot.filter(|_| st != 5 && sz <= DRV_SIZE) {
            let k = key(d, st, slot, pool);
            let m = &mut self.slots[st][slot];
            if m.valid && m.key == k {
                self.hit += 1;
                self.stamp += 1;
                return Some(info(m.span.buf, m.span.off, sz));
            }
            // SAFETY: a state, a stage, and tmp holds the largest segment.
            unsafe { vka_drv_fill(&d.b, st as i32, bank, pool, self.tmp.as_mut_ptr()) };
            if m.valid && m.bytes[..sz] == self.tmp[..sz] {
                m.key = k;
                self.hit += 1;
                return Some(info(m.span.buf, m.span.off, sz));
            }
            let s = api.scratch(sz as u64, ub_align)?;
            // SAFETY: the scratch block holds sz bytes.
            unsafe { std::ptr::copy_nonoverlapping(self.tmp.as_ptr(), s.ptr, sz) };
            m.bytes[..sz].copy_from_slice(&self.tmp[..sz]);
            m.key = k;
            let r = info(s.buf, s.off, sz);
            m.span = s;
            m.valid = true;
            self.miss += 1;
            return Some(r);
        }
        let s = api.scratch(sz as u64, ub_align)?;
        // SAFETY: the scratch block holds sz bytes, the size of this bank.
        unsafe { vka_drv_fill(&d.b, st as i32, bank, pool, s.ptr) };
        if let Some(c0) = c0.filter(|_| bank == 0) {
            *c0 = C0At { buf: s.buf, off: s.off };
        }
        Some(info(s.buf, s.off, sz))
    }

    /// The support buffer (`base`: the plain one) with the alpha test's reference in word 0: the copy of
    /// the last alpha tested draw is bound again for the same reference.
    pub fn alpha_support(&mut self, api: &mut impl Api, ub_align: u64, base: *const u8, alpha_ref: f32) -> Option<VkDescriptorBufferInfo> {
        let bits = alpha_ref.to_bits();
        if !(self.sm_valid && self.sm_ref == bits) {
            let s = api.scratch(SUPPORT_SIZE, ub_align)?;
            // SAFETY: both blocks hold SUPPORT_SIZE bytes; the reference fits in the first word.
            unsafe {
                std::ptr::copy_nonoverlapping(base, s.ptr, SUPPORT_SIZE as usize);
                std::ptr::copy_nonoverlapping(bits.to_le_bytes().as_ptr(), s.ptr, 4);
            }
            self.sm_valid = true;
            self.sm_ref = bits;
            self.sm_at = (s.buf, s.off);
        }
        Some(info(self.sm_at.0, self.sm_at.1, SUPPORT_SIZE as usize))
    }

    /// `gmem_map`: the pool table, kept while no segment comes or goes. Entry 0 is empty and holds the
    /// sink; then the placed chunks by address with delta = device address - guest address; unused
    /// entries are all ones.
    pub fn gmem_map(&mut self, api: &mut impl Api, sb_align: u64) -> Option<VkDescriptorBufferInfo> {
        let n = MAP_ENTRIES * MAP_ENTRY;
        let gen_ = api.gmem_gen();
        if self.gm_valid && self.gm_gen == gen_ {
            return Some(info(self.gm_at.0, self.gm_at.1, n));
        }
        let s = api.scratch(n as u64, sb_align)?;
        // SAFETY: a scratch block of n mapped bytes that nothing else holds.
        let table = unsafe { std::slice::from_raw_parts_mut(s.ptr, n) };
        table.fill(0xff);
        table[..MAP_ENTRY].fill(0);
        table[24..32].copy_from_slice(&api.mem_sink().to_le_bytes());
        let k = api.mem_chunks(&mut self.lo[..MAP_ENTRIES - 1], &mut self.hi[..MAP_ENTRIES - 1], &mut self.bda[..MAP_ENTRIES - 1]).min(MAP_ENTRIES - 1);
        for i in 0..k {
            let e = [self.lo[i], self.hi[i], self.bda[i].wrapping_sub(self.lo[i]), 0];
            for (w, v) in e.iter().enumerate() {
                let at = (i + 1) * MAP_ENTRY + 8 * w;
                table[at..at + 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        hints(table, &self.lo[..k], &self.hi[..k]);
        // a segment that came between the read of the generation and the table gives a new generation
        // at the next draw
        self.gm_valid = true;
        self.gm_gen = gen_;
        self.gm_at = (s.buf, s.off);
        Some(info(s.buf, s.off, n))
    }

    /// `vka_drv_memo_stats`, since the last line; `lock`: the descriptor lock's calls and waits, when on.
    pub fn stats(&mut self, p: &mut PushCounts, lock: Option<(u64, u64)>) -> String {
        let now = [self.hit, self.miss, p.skip_all, p.push_all];
        let [h, m, sk, pu] = std::array::from_fn(|i| now[i].wrapping_sub(self.last[i]));
        self.last = now;
        if h == 0 && m == 0 && sk == 0 && pu == 0 {
            return String::new();
        }
        let pct = |a: u64, all: u64| if all != 0 { 100.0 * a as f64 / all as f64 } else { 0.0 };
        let mut line = format!(
            "descriptors: driver segments {:.0} % the same bytes as the draw before (bound again: DM_VK_DRV_MEMO); push descriptor sets {:.0} % skipped as the same; partial pushes (DM_VK_PUSH_DELTA) wrote {:.0} % of their descriptors",
            pct(h, h.wrapping_add(m)),
            pct(sk, sk.wrapping_add(pu)),
            pct(p.delta_w, p.delta_all)
        );
        p.delta_w = 0;
        p.delta_all = 0;
        if let Some((c, w)) = lock {
            line.push_str(&format!(
                "; descriptor writes one at a time (DM_VK_DESC_LOCK): {}, {} waited for the other thread",
                c.wrapping_sub(self.last_lock.0),
                w.wrapping_sub(self.last_lock.1)
            ));
            self.last_lock = (c, w);
        }
        line
    }
}

/// `vka_gmem_hints`: word 6 of entry (chunk & (entries - 1)) names the entry that holds that whole 2 MiB
/// chunk, tagged with the chunk. Entry 0 gets none: its words 6 and 7 are the sink. Every other hint word
/// is 0 first, as an unused entry's all-ones word would read as a hint.
fn hints(table: &mut [u8], lo: &[u64], hi: &[u64]) {
    for e in 1..MAP_ENTRIES {
        let at = e * MAP_ENTRY + HINT_WORD * 4;
        table[at..at + 4].fill(0);
    }
    for (i, (&lo, &hi)) in lo.iter().zip(hi).enumerate().take(MAP_ENTRIES - 1) {
        let first = lo.wrapping_add((1 << HINT_SHIFT) - 1) >> HINT_SHIFT;
        let last = (hi >> HINT_SHIFT).min(1 << (32 - INDEX_BITS));
        for c in first..last {
            let e = (c & (MAP_ENTRIES as u64 - 1)) as usize;
            if e == 0 {
                continue;
            }
            let hint = (c << INDEX_BITS | (i as u64 + 1)) as u32;
            let at = e * MAP_ENTRY + HINT_WORD * 4;
            table[at..at + 4].copy_from_slice(&hint.to_le_bytes());
        }
    }
}

/// `gmem_log`: a write log; when none is free, a cleared one nobody reads, of the playing library's format.
pub fn gmem_log(api: &mut impl Api, sb_align: u64) -> Option<VkDescriptorBufferInfo> {
    if let Some(bi) = api.gml_take() {
        return Some(bi);
    }
    let n = gmlog::bytes(api.lib_differs()) as usize;
    let s = api.scratch(n as u64, sb_align)?;
    // SAFETY: the scratch block holds n bytes.
    unsafe { std::ptr::write_bytes(s.ptr, 0, n) };
    Some(info(s.buf, s.off, n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::draw::Draw;

    #[derive(Default)]
    struct Fake {
        blocks: Vec<Box<[u8]>>,
        gen_: (u64, u64),
        sink: u64,
        chunks: Vec<(u64, u64, u64)>,
        max_asked: usize,
        gml: Option<u64>,
        differs: u32,
        fail: bool,
    }

    impl Api for Fake {
        fn scratch(&mut self, n: u64, _align: u64) -> Option<Span> {
            if self.fail {
                return None;
            }
            self.blocks.push(vec![0xaa; n as usize].into_boxed_slice());
            let ptr = self.blocks.last_mut().unwrap().as_mut_ptr();
            Some(Span { buf: VkBuffer(self.blocks.len() as u64), ptr, off: 0 })
        }
        fn gmem_gen(&mut self) -> (u64, u64) {
            self.gen_
        }
        fn mem_sink(&mut self) -> u64 {
            self.sink
        }
        fn mem_chunks(&mut self, lo: &mut [u64], hi: &mut [u64], bda: &mut [u64]) -> usize {
            self.max_asked = lo.len();
            let k = self.chunks.len().min(lo.len());
            for (i, c) in self.chunks[..k].iter().enumerate() {
                (lo[i], hi[i], bda[i]) = *c;
            }
            k
        }
        fn gml_take(&mut self) -> Option<VkDescriptorBufferInfo> {
            self.gml.map(|b| VkDescriptorBufferInfo { buffer: VkBuffer(b), offset: 0, range: 4 })
        }
        fn lib_differs(&mut self) -> u32 {
            self.differs
        }
    }

    fn state() -> Box<DState> {
        // SAFETY: integers, floats, arrays of those and raw pointers, all valid as zero bytes.
        Box::new(unsafe { std::mem::zeroed() })
    }

    #[test]
    fn keys() {
        let mut d = state();
        (d.s_ssbo[1], d.s_tex[1], d.s_push) = (11, 12, 13);
        (d.b.base_instance, d.b.samples) = (3, 4);
        assert_eq!(key(&d, 1, 0, 3), [11, 3, 4]);
        assert_eq!(key(&d, 1, 1, 3), [12, 2, 0]);
        assert_eq!(key(&d, 1, 1, 1), [12, 0, 0]);
        assert_eq!(key(&d, 1, 2, 3), [13, 0, 0]);
    }

    #[test]
    fn a_segment_is_bound_again_by_stamp_or_by_bytes() {
        let (mut f, mut dr, mut d) = (Fake::default(), Draw::boxed(), state());
        let m = &mut dr.guest.segs;
        let a = m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap();
        assert_eq!((a.buffer.0, a.range, m.hit, m.miss, m.stamp), (1, 0x100, 0, 1, 0));
        // same stamp: not filled, so a change without a stamp is not seen
        d.b.push[0][0] = 5;
        assert_eq!(m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap().buffer.0, 1);
        assert_eq!((m.hit, m.miss, m.stamp), (1, 1, 1));
        // new stamp, new bytes
        d.s_push = 1;
        assert_eq!(m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap().buffer.0, 2);
        assert_eq!(f.blocks[1][0], 5);
        assert_eq!((m.hit, m.miss, m.stamp), (1, 2, 1));
        // new stamp, same bytes: bound again, and the key is kept
        d.s_push = 2;
        assert_eq!(m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap().buffer.0, 2);
        assert_eq!((m.hit, m.miss, m.stamp), (2, 2, 1));
        m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap();
        assert_eq!((m.hit, m.stamp), (3, 2));
        // forgotten at a submission's start
        m.reset();
        assert_eq!(m.seg(&mut f, 64, &d, 0, 24, 0, None).unwrap().buffer.0, 3);
    }

    #[test]
    fn compute_and_other_banks_are_filled_each_time() {
        let (mut f, mut dr, d) = (Fake::default(), Draw::boxed(), state());
        let m = &mut dr.guest.segs;
        let mut c0 = C0At::default();
        assert_eq!(m.seg(&mut f, 64, &d, 5, 0, 0, Some(&mut c0)).unwrap().range, 0xA00);
        assert_eq!(c0.buf.0, 1);
        assert_eq!(m.seg(&mut f, 64, &d, 5, 0, 0, Some(&mut c0)).unwrap().buffer.0, 2);
        // c2 of compute does not give a c0
        let mut c0 = C0At::default();
        m.seg(&mut f, 64, &d, 5, 2, 0, Some(&mut c0)).unwrap();
        assert_eq!(c0.buf.0, 0);
        m.seg(&mut f, 64, &d, 0, 17, 0, None).unwrap();
        assert_eq!(m.seg(&mut f, 64, &d, 0, 17, 0, None).unwrap().buffer.0, 5);
        assert_eq!((m.hit, m.miss), (0, 0));
        f.fail = true;
        assert!(m.seg(&mut f, 64, &d, 0, 24, 0, None).is_none());
        assert_eq!(m.miss, 0);
    }

    #[test]
    fn the_alpha_copy_is_reused_for_the_same_reference() {
        let (mut f, mut dr) = (Fake::default(), Draw::boxed());
        let m = &mut dr.guest.segs;
        let base = vec![7u8; 2048];
        let a = m.alpha_support(&mut f, 64, base.as_ptr(), 0.5).unwrap();
        assert_eq!((a.buffer.0, a.range), (1, 2048));
        assert_eq!(&f.blocks[0][..6], [0, 0, 0, 0x3f, 7, 7]);
        assert_eq!(m.alpha_support(&mut f, 64, base.as_ptr(), 0.5).unwrap().buffer.0, 1);
        assert_eq!(m.alpha_support(&mut f, 64, base.as_ptr(), 0.25).unwrap().buffer.0, 2);
        m.reset();
        assert_eq!(m.alpha_support(&mut f, 64, base.as_ptr(), 0.25).unwrap().buffer.0, 3);
    }

    /// The table with no chunk: entry 0 zero but for the sink, all ones but for the hint words.
    fn empty_table(sink: u64) -> Vec<u8> {
        let mut t = vec![0xffu8; 262144];
        t[..32].fill(0);
        t[24..32].copy_from_slice(&sink.to_le_bytes());
        for e in 1..8192 {
            t[e * 32 + 24..e * 32 + 28].fill(0);
        }
        t
    }

    fn entry(t: &mut [u8], i: usize, lo: u64, hi: u64, delta: u64) {
        let w: Vec<u8> = [lo, hi, delta, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        t[i * 32..i * 32 + 32].copy_from_slice(&w);
    }

    fn hint(t: &mut [u8], e: usize, v: u32) {
        t[e * 32 + 24..e * 32 + 28].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn the_table_with_no_chunk_and_the_generation() {
        let (mut f, mut dr) = (Fake { sink: 0x1122334455, ..Fake::default() }, Draw::boxed());
        let m = &mut dr.guest.segs;
        let a = m.gmem_map(&mut f, 64).unwrap();
        assert_eq!((a.buffer.0, a.range), (1, 262144));
        assert!(f.blocks[0][..] == empty_table(0x1122334455)[..]);
        assert_eq!(f.max_asked, 8191);
        assert_eq!(m.gmem_map(&mut f, 64).unwrap().buffer.0, 1);
        f.gen_ = (0, 1);
        assert_eq!(m.gmem_map(&mut f, 64).unwrap().buffer.0, 2);
        f.gen_ = (1, 1);
        assert_eq!(m.gmem_map(&mut f, 64).unwrap().buffer.0, 3);
        m.reset();
        assert_eq!(m.gmem_map(&mut f, 64).unwrap().buffer.0, 4);
        m.reset();
        f.fail = true;
        assert!(m.gmem_map(&mut f, 64).is_none());
    }

    #[test]
    fn one_chunk_with_hints() {
        let (mut f, mut dr) = (Fake { sink: 0x4000, ..Fake::default() }, Draw::boxed());
        let (lo, hi) = (5 << 21, 7 << 21);
        f.chunks = vec![(lo, hi, 0x100)];
        dr.guest.segs.gmem_map(&mut f, 64).unwrap();
        let mut t = empty_table(0x4000);
        entry(&mut t, 1, lo, hi, 0x100u64.wrapping_sub(lo));
        hint(&mut t, 5, 5 << 13 | 1);
        hint(&mut t, 6, 6 << 13 | 1);
        assert!(f.blocks[0][..] == t[..]);
    }

    #[test]
    fn partial_chunks_entry_zero_and_the_tag_limit_get_no_hint() {
        let (mut f, mut dr) = (Fake { sink: 0x4000, ..Fake::default() }, Draw::boxed());
        // chunk 5 is cut at its start; 8192 maps to entry 0; chunk 2^19 has no tag
        f.chunks = vec![((5 << 21) + 1, 7 << 21, 0), (8192 << 21, 8193 << 21, 0), (((1 << 19) - 1) << 21, ((1 << 19) + 1) << 21, 0)];
        dr.guest.segs.gmem_map(&mut f, 64).unwrap();
        let mut t = empty_table(0x4000);
        for (i, &(lo, hi, bda)) in f.chunks.iter().enumerate() {
            entry(&mut t, i + 1, lo, hi, bda.wrapping_sub(lo));
        }
        hint(&mut t, 6, 6 << 13 | 1);
        hint(&mut t, 8191, ((1u32 << 19) - 1) << 13 | 3);
        assert!(f.blocks[0][..] == t[..]);
    }

    #[test]
    fn a_full_table() {
        let (mut f, mut dr) = (Fake { sink: 0x2000, ..Fake::default() }, Draw::boxed());
        f.chunks = (1..8192u64).map(|c| (c << 21, (c + 1) << 21, c << 30)).collect();
        dr.guest.segs.gmem_map(&mut f, 64).unwrap();
        let mut t = empty_table(0x2000);
        for c in 1..8192u64 {
            entry(&mut t, c as usize, c << 21, (c + 1) << 21, (c << 30) - (c << 21));
        }
        for c in 1..8192u64 {
            hint(&mut t, c as usize, (c << 13 | c) as u32);
        }
        assert!(f.blocks[0][..] == t[..]);
    }

    #[test]
    fn a_write_log_or_a_cleared_one() {
        let mut f = Fake { gml: Some(9), ..Fake::default() };
        assert_eq!(gmem_log(&mut f, 64).unwrap().buffer.0, 9);
        f.gml = None;
        let a = gmem_log(&mut f, 64).unwrap();
        assert_eq!(a.range, 1024);
        assert!(f.blocks[0].iter().all(|&b| b == 0));
        f.differs = 1;
        assert_eq!(gmem_log(&mut f, 64).unwrap().range, 4100);
        f.fail = true;
        assert!(gmem_log(&mut f, 64).is_none());
    }

    #[test]
    fn the_statistics_line() {
        let mut dr = Draw::boxed();
        let m = &mut dr.guest.segs;
        let mut p = PushCounts::default();
        assert_eq!(m.stats(&mut p, Some((1, 1))), "");
        (m.hit, m.miss) = (3, 1);
        p = PushCounts { skip_all: 1, push_all: 1, delta_w: 1, delta_all: 4 };
        assert_eq!(
            m.stats(&mut p, None),
            "descriptors: driver segments 75 % the same bytes as the draw before (bound again: DM_VK_DRV_MEMO); push descriptor sets 50 % skipped as the same; partial pushes (DM_VK_PUSH_DELTA) wrote 25 % of their descriptors"
        );
        assert_eq!((p.delta_w, p.delta_all), (0, 0));
        // nothing since: empty
        assert_eq!(m.stats(&mut p, None), "");
        m.hit = 4;
        let line = m.stats(&mut p, Some((10, 2)));
        assert!(line.starts_with("descriptors: driver segments 100 %"));
        assert!(line.ends_with("wrote 0 % of their descriptors; descriptor writes one at a time (DM_VK_DESC_LOCK): 10, 2 waited for the other thread"), "{line}");
        m.hit = 5;
        assert!(m.stats(&mut p, Some((13, 3))).ends_with("3, 1 waited for the other thread"));
    }
}
