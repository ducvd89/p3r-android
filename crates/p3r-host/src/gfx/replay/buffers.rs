//! Buffer copies, fills and inline updates (`vka_exec.c`'s `buf_copy`, `buf_fill`, `buf_update`).
//!
//! A guest address is not a Vulkan buffer: each of these walks the range in runs of placed guest memory
//! (`vka_gpu_addr_run`) and records one command per run. The note of the write (`vka_tex_gw_*`) comes
//! FIRST, before any command and also when the copy then fails: the texture that shares the memory must be
//! known to be overwritten even when the copy is dropped.
//!
//! A run of 0 ends the walk with the C's red line and its limit: eight lines for the copy, once for the
//! other two.

use crate::gfx::vk::{VkBuffer, VkCommandBuffer, VkDeviceSize};
use std::sync::atomic::{AtomicI32, Ordering::*};

/// `vka_span`: a range of scratch memory, as a buffer, a host pointer and an offset.
pub struct Span {
    pub buf: VkBuffer,
    pub ptr: *mut u8,
    pub off: VkDeviceSize,
}

pub trait Bufs {
    /// `vka_tex_gw_copy`: the copy's GPU writes are noted before they are made.
    fn tex_gw_copy(&mut self, src: u64, dst: u64, n: u64);
    /// `vka_tex_gw_fill`.
    fn tex_gw_fill(&mut self, dst: u64, n: u64, value: u32);
    /// `vka_tex_gw_update`.
    fn tex_gw_update(&mut self, dst: u64, n: u64, data: *const u8);
    /// `vka_gpu_addr_run`: the run of guest memory at `addr` as a buffer and an offset, and its length; 0 is
    /// "not in placed guest RAM".
    fn gpu_addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, VkDeviceSize);
    /// `vka_scratch`: `None` is the failure.
    fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<Span>;
    /// `vkCmdCopyBuffer`.
    fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize);
    /// `vkCmdFillBuffer`.
    fn cmd_fill_buffer(&mut self, cb: VkCommandBuffer, buf: VkBuffer, off: VkDeviceSize, n: VkDeviceSize, value: u32);
}

/// `buf_copy`: one `vkCmdCopyBuffer` per run of placed guest memory, on either side.
pub fn copy(s: &mut dyn Bufs, cb: VkCommandBuffer, mut src: u64, mut dst: u64, mut n: u64) {
    s.tex_gw_copy(src, dst, n);
    while n != 0 {
        let (a, sb, so) = s.gpu_addr_run(src, n);
        let (b, db, dof) = s.gpu_addr_run(dst, n);
        let k = a.min(b);
        if k == 0 {
            // Said at most eight times: a game that copies into memory that is not placed says so once.
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, Relaxed) < 8 {
                crate::vred!(
                    "buffer copy {:#x} → {:#x} ({} bytes): {} is not in placed guest RAM",
                    src,
                    dst,
                    n,
                    if a != 0 { "the destination" } else { "the source" }
                );
            }
            return;
        }
        s.cmd_copy_buffer(cb, sb, so, db, dof, k);
        src = src.wrapping_add(k);
        dst = dst.wrapping_add(k);
        n -= k;
    }
}

/// `buf_fill`: `vkCmdFillBuffer` per run. The fill's length is cut to whole 32-bit words, but the walk
/// still advances by the whole run, as the C does.
pub fn fill(s: &mut dyn Bufs, cb: VkCommandBuffer, mut dst: u64, mut n: u64, value: u32) {
    s.tex_gw_fill(dst, n, value);
    if (dst | n) & 3 != 0 {
        crate::vred_once!("buffer fill at {:#x} of {} bytes is not 4-byte aligned", dst, n);
        return;
    }
    while n != 0 {
        let (k, b, o) = s.gpu_addr_run(dst, n);
        if k == 0 {
            crate::vred_once!("buffer fill at {:#x} is not in placed guest RAM", dst);
            return;
        }
        s.cmd_fill_buffer(cb, b, o, k & !3, value);
        dst = dst.wrapping_add(k);
        n -= k;
    }
}

/// `buf_update`: inline data, in GPU order, through scratch memory.
pub fn update(s: &mut dyn Bufs, cb: VkCommandBuffer, data: *const u8, dst: u64, n: u64) {
    s.tex_gw_update(dst, n, data);
    if n == 0 {
        return;
    }
    let sp = match s.scratch(n, 16) {
        Some(sp) => sp,
        None => return,
    };
    // SAFETY: the scratch is n bytes at sp.ptr and data is n bytes of the record.
    unsafe { std::ptr::copy_nonoverlapping(data, sp.ptr, n as usize) };
    let mut done = 0u64;
    while done < n {
        let (k, b, o) = s.gpu_addr_run(dst.wrapping_add(done), n - done);
        if k == 0 {
            crate::vred_once!(
                "inline buffer update at {:#x} is not in placed guest RAM",
                dst.wrapping_add(done)
            );
            return;
        }
        s.cmd_copy_buffer(cb, sp.buf, sp.off.wrapping_add(done), b, o, k);
        done += k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vk::{VkBuffer, VkCommandBuffer};

    /// A pretend buffer side: every call is written down, and the runs of placed guest memory are chosen
    /// here. `runs` is what `vka_gpu_addr_run` answers, in order; a length of 0 is "not placed".
    struct Rec {
        calls: Vec<String>,
        runs: Vec<(u64, VkBuffer, u64)>,
        at: usize,
        scratch_ok: bool,
        /// What `vka_scratch` hands out: this memory, at this offset.
        buf: [u8; 64],
    }

    impl Rec {
        fn new(runs: Vec<(u64, VkBuffer, u64)>) -> Rec {
            Rec { calls: Vec::new(), runs, at: 0, scratch_ok: true, buf: [0; 64] }
        }
    }

    impl Bufs for Rec {
        fn tex_gw_copy(&mut self, src: u64, dst: u64, n: u64) {
            self.calls.push(format!("gw_copy {src:#x} {dst:#x} {n:#x}"));
        }
        fn tex_gw_fill(&mut self, dst: u64, n: u64, value: u32) {
            self.calls.push(format!("gw_fill {dst:#x} {n:#x} {value:#x}"));
        }
        fn tex_gw_update(&mut self, dst: u64, n: u64, _data: *const u8) {
            self.calls.push(format!("gw_update {dst:#x} {n:#x}"));
        }
        fn gpu_addr_run(&mut self, _addr: u64, _len: u64) -> (u64, VkBuffer, u64) {
            let r = self.runs.get(self.at).copied().unwrap_or((0, VkBuffer::NULL, 0));
            self.at += 1;
            r
        }
        fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<Span> {
            self.calls.push(format!("scratch {n} {align}"));
            if self.scratch_ok {
                Some(Span { buf: VkBuffer(9), ptr: self.buf.as_mut_ptr(), off: 0x40 })
            } else {
                None
            }
        }
        fn cmd_copy_buffer(&mut self, _cb: VkCommandBuffer, src: VkBuffer, src_off: u64, dst: VkBuffer, dst_off: u64, n: u64) {
            self.calls.push(format!("copy {}+{src_off:#x} -> {}+{dst_off:#x} {n:#x}", src.0, dst.0));
        }
        fn cmd_fill_buffer(&mut self, _cb: VkCommandBuffer, buf: VkBuffer, off: u64, n: u64, value: u32) {
            self.calls.push(format!("fill {}+{off:#x} {n:#x} {value:#x}", buf.0));
        }
    }

    const CB: VkCommandBuffer = VkCommandBuffer(1);

    #[test]
    fn a_copy_notes_the_write_first_and_then_copies_each_run() {
        // two runs per iteration: one for the source, then one for the destination
        let mut r = Rec::new(vec![
            (0x100, VkBuffer(2), 0x10),
            (0x100, VkBuffer(3), 0x20),
            (0x100, VkBuffer(2), 0x110),
            (0x100, VkBuffer(3), 0x120),
        ]);
        copy(&mut r, CB, 0x1000, 0x2000, 0x200);
        assert_eq!(
            r.calls,
            vec![
                "gw_copy 0x1000 0x2000 0x200",
                "copy 2+0x10 -> 3+0x20 0x100",
                "copy 2+0x110 -> 3+0x120 0x100",
            ]
        );
    }

    #[test]
    fn a_copy_that_meets_memory_that_is_not_placed_stops_there() {
        // the source is placed and the destination is not: the copy is dropped, and so is the rest
        let mut r = Rec::new(vec![(0x100, VkBuffer(2), 0), (0, VkBuffer::NULL, 0), (0x100, VkBuffer(3), 0)]);
        copy(&mut r, CB, 0x1000, 0x2000, 0x200);
        assert_eq!(r.calls, vec!["gw_copy 0x1000 0x2000 0x200"]);
        // the source is not placed: both sides are asked, and the walk stops on the shorter run
        let mut r = Rec::new(vec![(0, VkBuffer::NULL, 0), (0x100, VkBuffer(3), 0)]);
        copy(&mut r, CB, 0x1000, 0x2000, 0x100);
        assert_eq!(r.at, 2);
        assert_eq!(r.calls, vec!["gw_copy 0x1000 0x2000 0x100"]);
    }

    #[test]
    fn a_fill_is_cut_to_whole_bytes_and_still_walks_the_whole_run() {
        let mut r = Rec::new(vec![(8, VkBuffer(4), 0), (0x100, VkBuffer(4), 8)]);
        fill(&mut r, CB, 0x1000, 0x108, 0xab);
        assert_eq!(r.calls, vec!["gw_fill 0x1000 0x108 0xab", "fill 4+0x0 0x8 0xab", "fill 4+0x8 0x100 0xab"]);
    }

    #[test]
    fn a_fill_of_memory_that_is_not_four_byte_aligned_is_said_once() {
        let mut r = Rec::new(vec![(0x100, VkBuffer(4), 0)]);
        fill(&mut r, CB, 0x1001, 0x100, 0);
        assert_eq!(r.calls, vec!["gw_fill 0x1001 0x100 0x0"]);
        let mut r = Rec::new(vec![(0x100, VkBuffer(4), 0)]);
        fill(&mut r, CB, 0x1000, 0x101, 0);
        assert_eq!(r.calls, vec!["gw_fill 0x1000 0x101 0x0"]);
    }

    #[test]
    fn an_update_goes_through_scratch_and_copies_each_run() {
        let data = [1u8, 2, 3, 4];
        let mut r = Rec::new(vec![(4, VkBuffer(5), 0x80)]);
        update(&mut r, CB, data.as_ptr(), 0x3000, 4);
        assert_eq!(r.calls, vec!["gw_update 0x3000 0x4", "scratch 4 16", "copy 9+0x40 -> 5+0x80 0x4"]);
    }

    #[test]
    fn an_update_of_no_bytes_takes_no_scratch_and_one_that_cannot_be_made_is_dropped() {
        let data = [1u8; 4];
        let mut r = Rec::new(vec![]);
        update(&mut r, CB, data.as_ptr(), 0x3000, 0);
        assert_eq!(r.calls, vec!["gw_update 0x3000 0x0"]);
        let mut r = Rec::new(vec![]);
        r.scratch_ok = false;
        update(&mut r, CB, data.as_ptr(), 0x3000, 4);
        assert_eq!(r.calls, vec!["gw_update 0x3000 0x4", "scratch 4 16"]);
        let mut r = Rec::new(vec![(0, VkBuffer::NULL, 0)]);
        update(&mut r, CB, data.as_ptr(), 0x3000, 4);
        assert_eq!(r.calls, vec!["gw_update 0x3000 0x4", "scratch 4 16"]);
    }
}
