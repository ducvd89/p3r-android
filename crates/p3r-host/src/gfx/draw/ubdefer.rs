//! Inline uniform updates kept while a render pass is open (a copy is not allowed inside one) and written
//! to guest memory by the GPU at the pass's end.

use super::ubq::{Kept, Ubq, MEMO_N};
use super::unplaced::hex;
use crate::gfx::shader::types::Span;
use crate::gfx::vk::*;
use crate::vred_once;

/// The largest update kept.
const MAX_UPDATE: u64 = 65536;
/// The largest staging block taken for all the entries at once.
const BATCH_MAX: u64 = 262_144;

/// What the queue needs of the rest of the host.
pub trait Api {
    fn barrier(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32);
    fn scratch(&mut self, n: u64, align: u64) -> Option<Span>;
    /// How many bytes from `addr`, at most `n`, lie in one buffer (0: not placed), with the buffer and the
    /// offset in it.
    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize);
    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, region: VkBufferCopy);
    /// The texture cache's record of the write.
    fn gw_update(&mut self, dst: u64, data: &[u8]);
    fn unplaced_update(&mut self, addr: u64);
}

/// Valid as zero bytes but for `q`.
pub struct Pending {
    pub q: Ubq,
    /// The scratch shadow of each memo slot of `q`.
    pub spans: [Span; MEMO_N],
}

fn round16(n: u64) -> u64 {
    (n + 15) & !15
}

impl Pending {
    /// `vka_rp_ub_defer`: 1 = the update is kept for the pass's uniform buffers. Every byte must be placed.
    pub fn defer(&mut self, api: &mut impl Api, cb: VkCommandBuffer, dst: u64, data: &[u8]) -> bool {
        let n = data.len() as u64;
        if cb.is_null() || n == 0 || n > MAX_UPDATE {
            return false;
        }
        let mut done = 0;
        while done < n {
            let (k, _, _) = api.addr_run(dst.wrapping_add(done), n - done);
            if k == 0 {
                return false;
            }
            done += k;
        }
        match self.q.defer(dst, data) {
            Kept::No => false,
            Kept::Same => true,
            Kept::Changed => {
                api.gw_update(dst, data);
                true
            }
        }
    }

    /// `ub_flush`: records the copies of every entry into `cb`, which has no pass open.
    pub fn flush(&mut self, api: &mut impl Api, cb: VkCommandBuffer) {
        if self.q.is_empty() {
            return;
        }
        // the entries stay readable after the reset
        let n = self.q.len();
        self.q.reset();
        api.barrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT);
        let mut batch = None;
        if n > 1 {
            let total: u64 = (0..n).map(|i| round16(self.q.entry(i).1.len() as u64)).sum();
            if total != 0 && total <= BATCH_MAX {
                batch = api.scratch(total, 16);
            }
        }
        let mut boff = 0;
        for i in 0..n {
            let (dst, data) = self.q.entry(i);
            let sz = data.len() as u64;
            if sz == 0 {
                continue;
            }
            // copies to the same bytes must keep their order
            let overlaps = (0..i).any(|j| {
                let (d, e) = self.q.entry(j);
                d < dst + sz && dst < d + e.len() as u64
            });
            if overlaps {
                api.barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT);
            }
            let s = match &batch {
                Some(b) => {
                    // SAFETY: the block holds the rounded sizes of all entries, and boff is their sum so far.
                    let s = Span { buf: b.buf, off: b.off + boff, ptr: unsafe { b.ptr.add(boff as usize) } };
                    boff += round16(sz);
                    s
                }
                None => match api.scratch(sz, 16) {
                    Some(s) => s,
                    None => {
                        vred_once!("inline uniform update at {} ({sz} bytes): no staging memory, the update is lost", hex(dst));
                        continue;
                    }
                },
            };
            // SAFETY: the staging block holds sz bytes from s.ptr.
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), s.ptr, data.len()) };
            let mut done = 0;
            while done < sz {
                let (k, b, o) = api.addr_run(dst.wrapping_add(done), sz - done);
                if k == 0 {
                    api.unplaced_update(dst.wrapping_add(done));
                    vred_once!("inline buffer update at {} is not in placed guest RAM", hex(dst.wrapping_add(done)));
                    break;
                }
                api.copy(cb, s.buf, b, VkBufferCopy { srcOffset: s.off + done, dstOffset: o, size: k });
                done += k;
            }
        }
        api.barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Clone)]
    enum Call {
        Barrier(u32, u32, u32, u32),
        Scratch(u64, u64),
        Copy(u64, u64, u64, u64),
        Gw(u64, Vec<u8>),
        Unplaced(u64),
    }

    /// Placed memory is `[0x1000, 0x2000)` in buffers of 0x100 bytes: buffer 1 at 0x1000, 2 at 0x1100...
    struct Fake {
        calls: Vec<Call>,
        scratches: usize,
        fail_scratch: Vec<usize>,
        blocks: Vec<Vec<u8>>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake { calls: Vec::new(), scratches: 0, fail_scratch: Vec::new(), blocks: Vec::new() }
        }
    }

    impl Api for Fake {
        fn barrier(&mut self, _cb: VkCommandBuffer, a: u32, b: u32, c: u32, d: u32) {
            self.calls.push(Call::Barrier(a, b, c, d));
        }
        fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
            self.scratches += 1;
            self.calls.push(Call::Scratch(n, align));
            if self.fail_scratch.contains(&self.scratches) {
                return None;
            }
            self.blocks.push(vec![0; n as usize]);
            let ptr = self.blocks.last_mut().unwrap().as_mut_ptr();
            Some(Span { buf: VkBuffer(1000 + self.blocks.len() as u64), ptr, off: 64 })
        }
        fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, u64) {
            if !(0x1000..0x2000).contains(&addr) {
                return (0, VkBuffer::NULL, 0);
            }
            let o = addr % 0x100;
            (n.min(0x100 - o), VkBuffer((addr - 0x1000) / 0x100 + 1), o)
        }
        fn copy(&mut self, _cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, r: VkBufferCopy) {
            assert_eq!(src.0 > 1000, true);
            self.calls.push(Call::Copy(r.srcOffset, dst.0, r.dstOffset, r.size));
        }
        fn gw_update(&mut self, dst: u64, data: &[u8]) {
            self.calls.push(Call::Gw(dst, data.to_vec()));
        }
        fn unplaced_update(&mut self, addr: u64) {
            self.calls.push(Call::Unplaced(addr));
        }
    }

    const CB: VkCommandBuffer = VkCommandBuffer(7);
    // the C's barriers: all commands / memory read | write, transfer / transfer write
    const FIRST: Call = Call::Barrier(0x10000, 0x8000 | 0x10000, 0x1000, 0x1000);
    const BETWEEN: Call = Call::Barrier(0x1000, 0x1000, 0x1000, 0x1000);
    const LAST: Call = Call::Barrier(0x1000, 0x1000, 0x10000, 0x8000 | 0x10000);

    fn flush(d: &mut crate::gfx::draw::Draw, f: &mut Fake) -> Vec<Call> {
        f.calls.clear();
        d.ub.flush(f, CB);
        f.calls.clone()
    }

    #[test]
    fn an_update_is_kept_only_when_every_byte_is_placed() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        assert!(!d.ub.defer(&mut f, VkCommandBuffer::NULL, 0x1000, &[1; 4]));
        assert!(!d.ub.defer(&mut f, CB, 0x1000, &[]));
        assert!(!d.ub.defer(&mut f, CB, 0x1000, &vec![0; 65537]));
        assert!(!d.ub.defer(&mut f, CB, 0x1ffe, &[1; 4]));
        assert!(d.ub.q.is_empty() && f.calls.is_empty());
        assert!(d.ub.defer(&mut f, CB, 0x10fe, &[1; 4]));
        assert!(d.ub.defer(&mut f, CB, 0x10fe, &[1; 4])); // the same bytes: kept, not noted again
        assert_eq!(f.calls, [Call::Gw(0x10fe, vec![1; 4])]);
    }

    #[test]
    fn entries_apart_share_one_block_and_two_barriers() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        assert!(flush(&mut d, &mut f).is_empty());
        d.ub.defer(&mut f, CB, 0x1000, &[1; 20]);
        d.ub.defer(&mut f, CB, 0x10f8, &[2; 16]); // crosses into the next buffer
        let got = flush(&mut d, &mut f);
        assert_eq!(
            got,
            [FIRST, Call::Scratch(48, 16), Call::Copy(64, 1, 0, 20), Call::Copy(96, 1, 0xf8, 8), Call::Copy(104, 2, 0, 8), LAST]
        );
        assert_eq!(f.blocks[0][..20], [1; 20]);
        assert_eq!(f.blocks[0][32..48], [2; 16]);
        assert!(d.ub.q.is_empty());
        assert!(flush(&mut d, &mut f).is_empty());
    }

    #[test]
    fn one_entry_takes_its_own_block_and_a_reset_clears_the_memo() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        d.ub.defer(&mut f, CB, 0x1010, &[5; 8]);
        d.ub.q.memo_put(0x1010, 8, 0);
        assert_eq!(flush(&mut d, &mut f), [FIRST, Call::Scratch(8, 16), Call::Copy(64, 1, 0x10, 8), LAST]);
        assert_eq!(d.ub.q.memo_find(0x1010, 8, 0), None);
    }

    #[test]
    fn an_entry_overlapping_any_earlier_one_waits_once() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        d.ub.defer(&mut f, CB, 0x1000, &[1; 16]);
        d.ub.defer(&mut f, CB, 0x1040, &[2; 16]);
        d.ub.defer(&mut f, CB, 0x1012, &[3; 46]); // grows the second over [0x1012, 0x1050)
        d.ub.defer(&mut f, CB, 0x100c, &[4; 6]); // touches both: the last one takes it
        assert_eq!(d.ub.q.len(), 2);
        assert_eq!(
            flush(&mut d, &mut f),
            [FIRST, Call::Scratch(96, 16), Call::Copy(64, 1, 0, 16), BETWEEN, Call::Copy(80, 1, 0x0c, 68), LAST]
        );
    }

    #[test]
    fn without_a_batch_each_entry_asks_and_a_refusal_skips_only_it() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        d.ub.defer(&mut f, CB, 0x1000, &[1; 4]);
        d.ub.defer(&mut f, CB, 0x1100, &[2; 4]);
        d.ub.defer(&mut f, CB, 0x1200, &[3; 4]);
        f.fail_scratch = vec![1, 3];
        assert_eq!(
            flush(&mut d, &mut f),
            [FIRST, Call::Scratch(48, 16), Call::Scratch(4, 16), Call::Copy(64, 1, 0, 4), Call::Scratch(4, 16), Call::Scratch(4, 16), Call::Copy(64, 3, 0, 4), LAST]
        );
    }

    #[test]
    fn entries_past_the_batch_limit_ask_each() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        // placed memory of the fake is small: queue directly
        for i in 0..5u64 {
            assert_eq!(d.ub.q.defer(0x1000 + i * 0x20000, &vec![1; 65536]), Kept::Changed);
        }
        let got = flush(&mut d, &mut f);
        assert_eq!(got[1], Call::Scratch(65536, 16));
        assert_eq!(f.scratches, 5);
        // exactly the limit is one block
        let mut f = Fake::new();
        for i in 0..4u64 {
            d.ub.q.defer(0x1000 + i * 0x20000, &vec![1; 65536]);
        }
        assert_eq!(flush(&mut d, &mut f)[1], Call::Scratch(262_144, 16));
        assert_eq!(f.scratches, 1);
    }

    #[test]
    fn an_address_that_is_not_placed_ends_only_its_entry() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake::new();
        d.ub.q.defer(0x1ff8, &[1; 16]);
        d.ub.q.defer(0x1000, &[2; 4]);
        assert_eq!(
            flush(&mut d, &mut f),
            [FIRST, Call::Scratch(32, 16), Call::Copy(64, 16, 0xf8, 8), Call::Unplaced(0x2000), Call::Copy(80, 1, 0, 4), LAST]
        );
    }
}
