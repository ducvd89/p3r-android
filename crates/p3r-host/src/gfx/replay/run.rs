//! The command loop (`vka_exec.c`'s `exec`, and the records' five decisions before its work).
//!
//! A submission's handles are walked here, record by record, into one command buffer. Before a record's
//! work the loop makes the same five decisions the C does, in the same order: a multi-draw's later record
//! is passed over, the listed records settle the submission's dispatches, the listed ones flush the
//! deferred inline uniform updates when no pass is open, a draw ends a part first, and the open pass is
//! closed by anything that is not a draw or a state record.
//!
//! The records lie in the game's memory and another thread of the game may write there: every one is read
//! unaligned through a raw pointer, never through a `&`.

use super::buffers::{self, Bufs};
use super::clears::{self, Clears};
use super::copy_buffer::{self, B2T};
use super::copy_depth::Pipelines as DepthPipelines;
use super::copy_texture::{self, T2T};
use super::clear_draws::Pipelines;
use super::conditions::{RCK_CONST, RCK_OQ, RCK_TS};
use super::post::Post;
use super::queues::{active_state, QState};
use super::scratch_images::Cache;
use super::submission::Replay;
use super::sys::Sys;
use crate::gfx::nvn::obj::{counter, Sync};
use crate::gfx::nvn::rec::{op, draw_idx_rec, draw_rec, ClearBuf, ClearColor, ClearDs, ClearTex, CopyB2T, CopyStride, CopyT2T, Dispatch, Draw, DrawIdx, OpHdr, Scissor, SetRt};
use std::ffi::c_int;
use std::ptr;

pub use crate::gfx::worker::sched::{Cont, NRET as QS_NRET};

/// The depth a command list may be called to.
pub const MAX_DEPTH: usize = 16;

/// Everything the command loop calls outside itself. The transfers and the clears keep their own traits,
/// as in the targets before, so the whole loop runs on the Mac under a recording stand-in.
pub struct Loop<'a> {
    pub sys: &'a mut dyn Sys,
    pub clears: &'a mut dyn Clears,
    pub bufs: &'a mut dyn Bufs,
    pub b2t: &'a mut dyn B2T,
    pub t2t: &'a mut dyn T2T,
    pub pipes: &'a mut Pipelines,
    pub dcp: &'a mut DepthPipelines,
    pub sconv: &'a mut Cache,
}

/// What the open render pass does before a record's work (`vka_exec.c` 1758-1766).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pass {
    /// The pass stays open across this record.
    Keep,
    /// A SET_RT: the pass ends unless it is kept, and then the targets are noted.
    SetRt,
    /// A game barrier: taken inside the pass or the pass ends.
    Barrier,
    /// A state record: `vka_state_op` takes it, and the pass ends when it is not one.
    State,
}

/// (1) A later record of an indirect-count multi-draw that its first record makes whole: nothing of its own
/// to record, so the loop goes past it.
pub fn mdi_rest(op_: u32, a: *const u8, size: u32, s: &mut dyn Sys) -> bool {
    match op_ {
        op::DRAW => {
            if size.wrapping_sub(8) < std::mem::size_of::<Draw>() as u32 {
                return false;
            }
            // SAFETY: the record holds a whole p_draw.
            let d = unsafe { &*a.cast::<Draw>() };
            d.mdi_cnt != 0 && d.mdi_i > 0 && s.mdi_gpu(0, d.prim, u32::from(d.mdi_n), u32::from(d.mdi_stride))
        }
        op::DRAW_IDX => {
            if size.wrapping_sub(8) < std::mem::size_of::<DrawIdx>() as u32 {
                return false;
            }
            // SAFETY: the record holds a whole p_draw_idx.
            let d = unsafe { &*a.cast::<DrawIdx>() };
            d.mdi_cnt != 0 && d.mdi_i > 0 && s.mdi_gpu(1, d.prim, u32::from(d.mdi_n), u32::from(d.mdi_stride))
        }
        _ => false,
    }
}

/// (2) The records after which the submission's last dispatches are settled: the GPU work other than a
/// dispatch, and a counter report.
pub fn settles(op_: u32) -> bool {
    matches!(
        op_,
        op::DRAW
            | op::DRAW_IDX
            | op::DRAW_TEX
            | op::CLEAR_COLOR
            | op::CLEAR_DS
            | op::CLEAR_TEX
            | op::CLEAR_BUF
            | op::COPY_B2B
            | op::COPY_B2T
            | op::COPY_T2B
            | op::COPY_T2T
            | op::REPORT_COUNTER
    )
}

/// (3) The records after which the deferred inline uniform updates are flushed when no pass is open. A
/// signal, a fence, a condition and a counter report publish only on GPU completion, so they do not.
pub fn flushes_ub(op_: u32) -> bool {
    matches!(
        op_,
        op::DRAW
            | op::DRAW_IDX
            | op::DRAW_TEX
            | op::CLEAR_COLOR
            | op::CLEAR_DS
            | op::CLEAR_TEX
            | op::CLEAR_BUF
            | op::COPY_B2B
            | op::COPY_B2T
            | op::COPY_T2B
            | op::COPY_T2T
            | op::DISPATCH
            | op::DLSS
            | op::BARRIER
            | op::WAIT_EVENT
            | op::WAIT_SYNC
    )
}

/// (4) A draw ends the part in progress before it opens a new pass.
pub fn chunks(op_: u32) -> bool {
    op_ == op::DRAW || op_ == op::DRAW_IDX
}

/// (5) Whether the open pass is closed before the record's work. A pass a draw opened stays open across
/// draws and state; anything else closes it first.
pub fn pass_of(op_: u32) -> Pass {
    match op_ {
        op::END | op::BEGIN | op::JUMP | op::CALL | op::SIGNAL_EVENT | op::REPORT_COUNTER | op::FENCE_SYNC | op::RENDER_COND | op::RESET_COUNTER | op::WAIT_EVENT | op::WAIT_SYNC | op::SCISSOR | op::COPY_STRIDE | op::UPDATE_UB | op::DRAW | op::DRAW_IDX | op::CLEAR_COLOR | op::CLEAR_DS => Pass::Keep,
        op::SET_RT => Pass::SetRt,
        op::BARRIER => Pass::Barrier,
        _ => Pass::State,
    }
}

/// `S`: the active queue's state.
fn q() -> &'static mut QState {
    // SAFETY: the replay thread alone touches it, and no borrow of the queues is alive across a call.
    unsafe { &mut *active_state() }
}

/// A byte further into the stream.
fn add(p: *const u8, n: usize) -> *const u8 {
    // SAFETY: the stream holds the record at `p`, and every record's size lies inside it.
    unsafe { p.add(n) }
}

impl Replay {
    /// `exec`: one command list. `true` = parked at a wait that does not hold, where [`Replay::park`] says
    /// where it goes on.
    pub fn exec(&mut self, l: &mut Loop, p: *const u8, depth: usize) -> bool {
        let mut p = p;
        loop {
            // SAFETY: the stream holds a header at every record it reaches.
            let h = unsafe { (p as *const OpHdr).read_unaligned() };
            let a = add(p, 8);
            let s: &mut dyn Sys = l.sys;
            if (h.op == op::DRAW || h.op == op::DRAW_IDX) && h.size >= 8 && mdi_rest(h.op, a, h.size, s) {
                p = add(p, h.size as usize);
                continue;
            }
            if settles(h.op) {
                s.disp_settle(self.cb);
            }
            if h.op != op::UPDATE_UB && flushes_ub(h.op) && !s.rp_is_open() {
                s.ub_flush();
            }
            if chunks(h.op) {
                self.chunk_check(s);
            }
            // A game barrier taken inside the open pass: no pass end, no full barrier.
            let mut bar_kept = false;
            match pass_of(h.op) {
                Pass::Keep => {}
                Pass::SetRt => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_set_rt.
                        s.rp_set_rt(unsafe { &*a.cast::<SetRt>() });
                    }
                }
                Pass::Barrier => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds four bytes of pipeline stage bits.
                        let bits = unsafe { (a as *const u32).read_unaligned() };
                        bar_kept = s.rp_game_barrier(bits);
                        if !bar_kept {
                            s.rp_end();
                        }
                    }
                }
                Pass::State => {
                    // With a command buffer the pass ends when the record is not a state record; without
                    // one it is taken all the same.
                    let taken = s.state_op(&mut q().d, h.op, a);
                    if !self.cb.is_null() && !taken {
                        s.rp_end();
                    }
                }
            }
            match h.op {
                op::END => return false,
                op::BEGIN => {}
                op::JUMP => {
                    // SAFETY: a JUMP is 16 bytes, so its target lies after the header.
                    p = unsafe { (a as *const *const u8).read_unaligned() };
                    continue;
                }
                op::CALL => {
                    if depth < MAX_DEPTH {
                        // SAFETY: a CALL is 16 bytes, so its target lies after the header.
                        let t = unsafe { (a as *const *const u8).read_unaligned() };
                        self.ret_push(add(p, h.size as usize));
                        let pk = self.exec(l, t, depth + 1);
                        self.ret_pop();
                        if pk {
                            return true;
                        }
                    } else {
                        crate::vred_once!("command lists nested deeper than {}", MAX_DEPTH);
                    }
                }
                op::SIGNAL_EVENT => {
                    // SAFETY: the record holds the event's address and its two words.
                    let (val, m, v) = unsafe { ((a as *const u64).read_unaligned(), (a.add(8) as *const u32).read_unaligned(), (a.add(12) as *const u32).read_unaligned()) };
                    self.posts.push(Post::Event { addr: val as *mut u32, mode: m, value: v });
                    s.event_replayed(val as *mut u32, m, v);
                }
                op::WAIT_EVENT | op::WAIT_SYNC => {
                    if !self.pk.is_null() && !s.wait_pass(h.op, a, p) {
                        if self.nret > QS_NRET {
                            // More return points than there are: the wait is passed, as the C's break does.
                            crate::vred_once!("a wait inside command lists nested deeper than {}: passed", QS_NRET);
                        } else {
                            // SAFETY: pk is the caller's qs_cont, whole, and nret of its own.
                            unsafe {
                                (*self.pk).p = add(p, h.size as usize);
                                (*self.pk).nret = self.nret;
                                ptr::copy_nonoverlapping(self.xret.as_ptr(), (*self.pk).ret.as_mut_ptr(), self.nret);
                            }
                            return true;
                        }
                    }
                }
                op::REPORT_COUNTER => self.report_counter(l, a),
                op::FENCE_SYNC => {
                    // SAFETY: the record holds a pointer to the game's sync object.
                    let sp = unsafe { (a as *const *const Sync).read_unaligned() } as *mut Sync;
                    let f = if self.cur_fence != 0 { self.cur_fence } else { s.fence_last().wrapping_add(1) };
                    // SAFETY: sp is the sync the record named; the fence is written before the flag, so a
                    // thread that sees it fenced also sees the fence.
                    unsafe {
                        ptr::write_unaligned(&mut (*sp).fence, f);
                        ptr::write_unaligned(&mut (*sp).fenced, 1);
                    }
                }
                op::RENDER_COND => {
                    // SAFETY: the record holds the mode and the counters' address.
                    let (mode, addr) = unsafe { ((a as *const c_int).read_unaligned(), (a.add(8) as *const u64).read_unaligned()) };
                    let qx = q();
                    if mode >= 2 {
                        qx.rc_skip = (mode == 3) as c_int;
                    } else {
                        let mut x = 0u64;
                        let mut y = 0u64;
                        let known = self.rc_known(s, addr, &mut x) && self.rc_known(s, addr.wrapping_add(16), &mut y);
                        qx.rc_skip = (known && (if mode != 0 { x == y } else { x != y })) as c_int;
                    }
                }
                op::RESET_COUNTER => {
                    // SAFETY: the record holds the counter type.
                    let t = unsafe { (a as *const u64).read_unaligned() };
                    if t == counter::SAMPLES_PASSED {
                        self.sh.oq.reset(&mut self.posts, s, !self.cb.is_null());
                    }
                }
                op::CLEAR_BUF => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_clear_buf.
                        let c = unsafe { &*a.cast::<ClearBuf>() };
                        buffers::fill(l.bufs, self.cb, c.addr, c.size, c.value);
                        s.barrier(self.cb);
                    }
                }
                op::COPY_B2B => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds three addresses.
                        let (src, dst, n) = unsafe {
                            (
                                (a as *const u64).read_unaligned(),
                                (a.add(8) as *const u64).read_unaligned(),
                                (a.add(16) as *const u64).read_unaligned(),
                            )
                        };
                        buffers::copy(l.bufs, self.cb, src, dst, n);
                        s.barrier(self.cb);
                    }
                }
                op::UPDATE_UB => {
                    let v = self.sh.clocks.ubs.load(std::sync::atomic::Ordering::Relaxed);
                    self.sh.clocks.ubs.store(v.wrapping_add(1), std::sync::atomic::Ordering::Relaxed);
                    if !self.cb.is_null() {
                        // SAFETY: the record holds the destination, the size and the bytes after them.
                        let (d, n) = unsafe { ((a as *const u64).read_unaligned(), (a.add(8) as *const u64).read_unaligned()) };
                        if n != 0 {
                            let data = add(a, 16);
                            if !s.ub_defer(d, n, data) {
                                s.rp_end();
                                s.ub_flush();
                                s.disp_settle(self.cb);
                                buffers::update(l.bufs, self.cb, data, d, n);
                                s.barrier(self.cb);
                            }
                        }
                    }
                }
                op::SET_RT => {
                    // SAFETY: the record holds a whole p_set_rt.
                    let rt = unsafe { &*a.cast::<SetRt>() };
                    let qx = q();
                    qx.rt = *rt;
                    qx.has_rt = 1;
                }
                op::SCISSOR => {
                    // SAFETY: the record holds a whole p_scissor.
                    let sc = unsafe { &*a.cast::<Scissor>() };
                    let qx = q();
                    qx.sc = *sc;
                    qx.has_sc = 1;
                }
                op::COPY_STRIDE => {
                    // SAFETY: the record holds a whole p_copy_stride.
                    let cs = unsafe { &*a.cast::<CopyStride>() };
                    let qx = q();
                    if cs.image != 0 {
                        qx.copy_img_stride = cs.stride;
                    } else {
                        qx.copy_stride = cs.stride;
                    }
                }
                op::CLEAR_COLOR => {
                    if q().rc_skip == 0 && !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_clear_color.
                        let c = unsafe { &*a.cast::<ClearColor>() };
                        clears::clear_color(l.clears, self.cb, q(), c, l.pipes);
                    }
                }
                op::CLEAR_DS => {
                    if q().rc_skip == 0 && !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_clear_ds.
                        let c = unsafe { &*a.cast::<ClearDs>() };
                        clears::clear_ds(l.clears, self.cb, q(), c, l.pipes);
                    }
                }
                op::CLEAR_TEX => {
                    if q().rc_skip == 0 && !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_clear_tex.
                        let c = unsafe { &*a.cast::<ClearTex>() };
                        clears::clear_tex(l.clears, self.cb, q(), c, l.pipes);
                    }
                }
                op::COPY_B2T => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_copy_b2t.
                        let c = unsafe { &*a.cast::<CopyB2T>() };
                        let qx = q();
                        copy_buffer::copy(l.b2t, self.cb, c, true, qx.copy_stride, qx.copy_img_stride);
                    }
                }
                op::COPY_T2B => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_copy_b2t, its src the destination buffer.
                        let c = unsafe { &*a.cast::<CopyB2T>() };
                        let qx = q();
                        copy_buffer::copy(l.b2t, self.cb, c, false, qx.copy_stride, qx.copy_img_stride);
                    }
                }
                op::COPY_T2T => {
                    if !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_copy_t2t.
                        let c = unsafe { &*a.cast::<CopyT2T>() };
                        copy_texture::record(l.t2t, self.cb, c, l.dcp, l.sconv);
                    }
                }
                op::DLSS => {
                    // The network has no Vulkan counterpart and this game never records one.
                    if q().rc_skip == 0 && !self.cb.is_null() {
                        crate::vred_once!("DLSS (op {}) is not on Vulkan yet: skipped from now on", h.op);
                    }
                }
                op::BARRIER => {
                    if !self.cb.is_null() && !bar_kept {
                        // SAFETY: the record holds four bytes of pipeline stage bits.
                        let bits = unsafe { (a as *const u32).read_unaligned() };
                        if !s.gbar_game(self.cb, bits) {
                            s.barrier(self.cb);
                        }
                    }
                }
                op::DRAW => {
                    let qx = q();
                    if qx.rc_skip == 0 && !self.cb.is_null() {
                        let mut t = Draw::default();
                        let d = draw_rec(a, h.size, &mut t);
                        s.stat_draw();
                        let counting = self.sh.oq.counting();
                        let sk0 = if counting { s.draws_skipped() } else { 0 };
                        s.draw(&mut qx.d, &qx.rt, qx.has_rt, &qx.sc, qx.has_sc, Some(d), None);
                        self.sh.oq.lost_draw(sk0, s.draws_skipped());
                    } else if qx.rc_skip == 0 && self.sh.oq.counting() {
                        self.sh.oq.lost_add();
                    }
                }
                op::DRAW_IDX => {
                    let qx = q();
                    if qx.rc_skip == 0 && !self.cb.is_null() {
                        let mut t = DrawIdx::default();
                        let d = draw_idx_rec(a, h.size, &mut t);
                        s.stat_draw();
                        let counting = self.sh.oq.counting();
                        let sk0 = if counting { s.draws_skipped() } else { 0 };
                        s.draw(&mut qx.d, &qx.rt, qx.has_rt, &qx.sc, qx.has_sc, None, Some(d));
                        self.sh.oq.lost_draw(sk0, s.draws_skipped());
                    } else if qx.rc_skip == 0 && self.sh.oq.counting() {
                        self.sh.oq.lost_add();
                    }
                }
                op::DISPATCH => {
                    if q().rc_skip == 0 && !self.cb.is_null() {
                        // SAFETY: the record holds a whole p_dispatch.
                        let dp = unsafe { &*a.cast::<Dispatch>() };
                        s.dispatch(&mut q().d, dp);
                    }
                }
                op::DRAW_TEX => {
                    s.stat_skip();
                    crate::vred_once!("DrawTexture (op {}) is not on Vulkan yet: skipped from now on", h.op);
                    if q().rc_skip == 0 && self.sh.oq.counting() {
                        self.sh.oq.lost_skip();
                    }
                }
                _ => {} // state: taken by vka_state_op above
            }
            if h.size < 8 {
                crate::vred!("command record of size {} at {:p} (op {}): the list is cut here", h.size, p, h.op);
                return false;
            }
            p = add(p, h.size as usize);
        }
    }

    /// `OP_REPORT_COUNTER`: a timestamp takes a query of the submission's slot and writes it where it is
    /// recorded; a samples-passed report is counted; every other one posts a constant.
    fn report_counter(&mut self, l: &mut Loop, a: *const u8) {
        let s: &mut dyn Sys = l.sys;
        // SAFETY: the record holds the counter type and the report's address.
        let (t, ad) = unsafe { ((a as *const u64).read_unaligned(), (a.add(8) as *const u64).read_unaligned()) };
        let ts = t == counter::TIMESTAMP || t == counter::TIMESTAMP_TOP;
        let mut q = 0u32;
        if ts && !self.cb.is_null() {
            if let Some(qi) = self.sh.seg.take_query() {
                q = qi.wrapping_add(1);
                let top = t == counter::TIMESTAMP_TOP;
                let pool = self.sh.seg.pool_of();
                if !s.enc_seg_write(self.cb, pool, top, qi) {
                    s.write_timestamp(self.cb, top, pool, qi);
                }
            }
        }
        let counted = t == counter::SAMPLES_PASSED && self.sh.oq.report(&mut self.posts, ad, s, !self.cb.is_null());
        if !counted {
            // An occlusion report that was counted posts nothing: its record is written by oq_done.
            let stamp = if q != 0 { Some((q - 1, self.sh.seg.use_of(q - 1))) } else { None };
            self.posts.push(Post::Report { addr: ad as *mut u64, kind: t, stamp });
        }
        self.rc.note(ad, if ts { RCK_TS } else if counted { RCK_OQ } else { RCK_CONST });
    }

    /// `rc_known`: a counter at `a`. `true` = known (`v`), `false` = unknown, and the condition draws.
    fn rc_known(&self, s: &dyn Sys, a: u64, v: &mut u64) -> bool {
        if let Some(e) = self.rc.find(a) {
            if e.kind == RCK_CONST {
                return false;
            }
            if !self.rc.sub_done(e.sub, s) {
                if e.kind != RCK_TS {
                    return false;
                }
                *v = 0;
                return true;
            }
        }
        if !s.addr_ok(a, 8) {
            return false;
        }
        // SAFETY: the address is the game's counter, eight bytes of it.
        *v = unsafe { (a as *const u64).read_unaligned() };
        true
    }
}


impl Replay {
    fn ret_push(&mut self, p: *const u8) {
        self.xret[self.nret] = p;
        self.nret += 1;
    }
    fn ret_pop(&mut self) {
        self.nret -= 1;
    }
    /// The return points, innermost last.
    pub fn xret(&self) -> &[*const u8; QS_NRET] {
        &self.xret
    }
    /// How many return points there are.
    pub fn nret(&self) -> usize {
        self.nret
    }
    /// The return points of a resumed list, and how many there are.
    pub fn set_nret(&mut self, n: usize, from: &[*const u8; QS_NRET]) {
        self.nret = n;
        self.xret[..n].copy_from_slice(&from[..n]);
    }
    /// Where a park is written, null when no one may park.
    pub fn pk(&self) -> *mut Cont {
        self.pk
    }
    pub fn set_pk(&mut self, p: *mut Cont) {
        self.pk = p;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every op, in the C's declaration order.
    const ALL: [u32; op::COUNT as usize] = {
        let mut a = [0u32; op::COUNT as usize];
        let mut i = 0;
        while i < op::COUNT as usize {
            a[i] = i as u32;
            i += 1;
        }
        a
    };

    #[test]
    fn the_five_decisions_are_the_c_s_for_every_op() {
        for o in ALL {
            // (2) and (3): the two lists are the C's, and OP_UPDATE_UB is out of (3) only
            assert_eq!(settles(o), matches!(o, 25 | 26 | 51 | 9 | 10 | 38 | 39 | 6 | 31 | 34 | 36 | 5), "settles {}", o);
            assert_eq!(flushes_ub(o), matches!(o, 25 | 26 | 51 | 9 | 10 | 38 | 39 | 6 | 31 | 34 | 36 | 27 | 56 | 28 | 54 | 55), "flushes_ub {}", o);
            // (4)
            assert_eq!(chunks(o), o == 25 || o == 26, "chunks {}", o);
            // (5)
            let keep = matches!(o, 0 | 2 | 1 | 3 | 4 | 5 | 42 | 41 | 37 | 54 | 55 | 12 | 32 | 7 | 25 | 26 | 9 | 10);
            let want = if keep { Pass::Keep } else if o == 8 { Pass::SetRt } else if o == 28 { Pass::Barrier } else { Pass::State };
            assert_eq!(pass_of(o), want, "pass_of {}", o);
        }
    }

    #[test]
    fn a_multi_draw_s_later_record_is_passed_over_only_when_its_first_makes_it_whole() {
        let mut s = super::super::sys::mock::Rec::new();
        let mut b = [0u8; 64];
        // a plain draw: no multi-draw at all
        assert!(!mdi_rest(op::DRAW, b.as_ptr(), 32, &mut s));
        // a multi-draw whose first record is not index 0
        b[32..40].copy_from_slice(&2u64.to_le_bytes()); // mdi_cnt
        b[40..44].copy_from_slice(&1i32.to_le_bytes()); // mdi_i
        b[44..46].copy_from_slice(&3u16.to_le_bytes()); // mdi_n
        b[46..48].copy_from_slice(&8u16.to_le_bytes()); // mdi_stride
        s.mdi = true;
        assert!(mdi_rest(op::DRAW, b.as_ptr(), 56, &mut s));
        assert!(s.calls.iter().any(|c| c == "mdi_gpu 3"));
        // a record that stops before mdi_cnt is never passed over
        assert!(!mdi_rest(op::DRAW, b.as_ptr(), 40, &mut s));
        // and an indexed draw is asked the same, indexed: its multi-draw fields lie 8 bytes further in
        s.clear();
        b[40..48].copy_from_slice(&2u64.to_le_bytes()); // mdi_cnt
        b[48..52].copy_from_slice(&1i32.to_le_bytes()); // mdi_i
        b[52..54].copy_from_slice(&3u16.to_le_bytes()); // mdi_n
        b[54..56].copy_from_slice(&8u16.to_le_bytes()); // mdi_stride
        assert!(mdi_rest(op::DRAW_IDX, b.as_ptr(), 64, &mut s));
        assert!(s.calls.iter().any(|c| c == "mdi_gpu 3"));
        // another op is never passed over
        assert!(!mdi_rest(op::DISPATCH, b.as_ptr(), 64, &mut s));
    }

    // ---- the loop itself ----

    use super::super::submission::Replay;
    use super::super::sys::mock::Ctx;
    use super::{Cont, QS_NRET};

    /// A record of `op` with a payload of `n` zero bytes after the header.
    fn rec(op_: u32, size: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&op_.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.resize(v.len() + size as usize - 8, 0);
        v
    }

    /// The active queue's render-condition skip.
    fn rc_skip() -> i32 {
        // SAFETY: the replay thread alone touches the queues, and no borrow is alive here.
        unsafe { &*q() }.rc_skip
    }

    /// A stream of the given records, and a submission begun so there is a command buffer to record into.
    fn begun() -> (Replay, Ctx) {
        let mut r = Replay::new();
        let mut c = Ctx::new();
        r.begin(&mut c.sys, 5);
        c.sys.clear();
        (r, c)
    }

    #[test]
    fn a_stream_of_every_op_makes_its_calls_in_the_c_s_order() {
        let (mut r, mut c) = begun();
        // one of each op that does work, in the C's order, with the two records that name an address
        // given one: a sync object and the counters a condition reads
        let mut sync = [0u32; 4];
        let mut ctr = [0u64; 4];
        let mut s = Vec::new();
        // a record's size counts its header and its payload, rounded up to 8
        let mut at = |v: &mut Vec<u8>, size: u32| v.len();
        s.extend(rec(op::SET_RT, 248));
        s.extend(rec(op::SCISSOR, 24));
        s.extend(rec(op::COPY_STRIDE, 24));
        s.extend(rec(op::CLEAR_COLOR, 32));
        s.extend(rec(op::CLEAR_DS, 24));
        s.extend(rec(op::CLEAR_TEX, 80));
        s.extend(rec(op::CLEAR_BUF, 32));
        s.extend(rec(op::COPY_B2B, 32));
        s.extend(rec(op::COPY_B2T, 72));
        s.extend(rec(op::COPY_T2B, 72));
        s.extend(rec(op::COPY_T2T, 112));
        s.extend(rec(op::UPDATE_UB, 40));
        s.extend(rec(op::DISPATCH, 40));
        s.extend(rec(op::DRAW, 56));
        s.extend(rec(op::DRAW_IDX, 64));
        s.extend(rec(op::BARRIER, 16));
        s.extend(rec(op::SIGNAL_EVENT, 24));
        s.extend(rec(op::REPORT_COUNTER, 24));
        s.extend(rec(op::RESET_COUNTER, 16));
        let fs = at(&mut s, 16);
        s.extend(rec(op::FENCE_SYNC, 16));
        let rc = at(&mut s, 24);
        s.extend(rec(op::RENDER_COND, 24));
        s.extend(rec(op::DRAW_TEX, 48));
        s.extend(rec(op::END, 8));
        // SAFETY: the stream is alive for the whole test, and both addresses lie in it.
        unsafe {
            let p = s.as_mut_ptr();
            (p.add(fs + 8) as *mut *mut u32).write_unaligned(sync.as_mut_ptr());
            (p.add(rc + 8) as *mut u32).write_unaligned(0);
            (p.add(rc + 16) as *mut u64).write_unaligned(ctr.as_ptr() as u64);
        }
        c.sys.addr_ok = true;
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        let calls: Vec<&str> = c.sys.calls.iter().map(|x| x.as_str()).collect();
        let at2 = |n: &str| calls.iter().position(|c| *c == n);
        // the order of the C's switches: settle, flush, chunk, the pass, the work
        assert!(at2("disp_settle 100").unwrap() < at2("ub_flush").unwrap());
        assert!(at2("ub_flush").unwrap() < at2("draw 1 1 0 0").unwrap());
        // a clear of a bound target is prepared for the pass, and a copy after it ends it
        assert!(c.cl.has("rp_prep_clear"));
        // the barrier outside a pass is a full one
        assert!(calls.contains(&"gbar_game 100 0"));
        // the event is posted and the replay says it is in flight
        assert!(calls.iter().any(|c| c.starts_with("event_replayed")));
        // the draw counted, with the targets and the scissor the records named
        assert_eq!(calls.iter().filter(|c| **c == "draw 1 1 0 0").count(), 2);
        assert!(c.sys.skipped > 0);
        // and the fence of the submission was written into the sync, the flag after it
        assert_eq!(sync[1], 1);
        assert_eq!(sync[2], 5);
    }

    #[test]
    fn a_jump_goes_to_its_target_and_never_comes_back() {
        let (mut r, mut c) = begun();
        let a = rec(op::CLEAR_BUF, 32);
        let mut b = rec(op::JUMP, 16);
        b.extend_from_slice(&rec(op::CLEAR_DS, 24));
        b.extend_from_slice(&rec(op::END, 8));
        let mut all = a.clone();
        all.extend_from_slice(&b);
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (all.as_ptr().add(a.len() + 8) as *mut *const u8).write_unaligned(all.as_ptr().add(a.len() + 16) as *const u8);
        }
        r.exec_handle(&mut c.loop_(), all.as_ptr(), 5);
        // the record after the JUMP was not run: the list ended at its END
        assert!(c.cl.has("rp_prep_clear"));
        assert_eq!(c.cl.count("rp_prep_clear"), 1);
    }

    #[test]
    fn a_park_and_its_continuation_make_the_same_calls_as_without_it() {
        let (mut r, mut c) = begun();
        let s = [rec(op::CLEAR_BUF, 32), rec(op::WAIT_EVENT, 16), rec(op::CLEAR_DS, 24), rec(op::END, 8)].concat();
        let mut out = Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); QS_NRET] };
        c.sys.wait_holds = false;
        assert!(r.exec_pk(&mut c.loop_(), s.as_ptr(), 5, &mut out));
        let parked = c.bf.calls.clone();
        c.sys.clear();
        c.cl.clear();
        c.sys.wait_holds = true;
        let k = Cont { p: out.p, nret: out.nret, ret: out.ret };
        assert!(!r.resume(&mut c.loop_(), &k, 5, &mut out));
        // the rest of the list, in order: the record after the wait, then the end
        assert_eq!(c.cl.count("rp_prep_clear"), 1);
        // and the record before the park was run: its fill was made
        assert!(parked.iter().any(|x| x.starts_with("tex_gw_fill")));
    }

    /// Runs one RENDER_COND over the two counters `x` and `y`; the skip it leaves.
    fn cond(r: &mut Replay, c: &mut Ctx, mode: i32, addr: u64) -> i32 {
        let mut s = [rec(op::RENDER_COND, 24), rec(op::END, 8)].concat();
        s[8..12].copy_from_slice(&mode.to_le_bytes());
        s[16..24].copy_from_slice(&addr.to_le_bytes());
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        rc_skip()
    }

    #[test]
    fn a_condition_skips_only_when_both_counters_are_known() {
        use super::super::conditions::{RCK_CONST, RCK_OQ, RCK_TS};
        let (mut r, mut c) = begun();
        // the two counters lie sixteen bytes apart
        let (same, differ) = ([7u64, 0, 7, 0], [7u64, 0, 8, 0]);
        let (a, b) = (same.as_ptr() as u64, differ.as_ptr() as u64);
        // mode 0 draws when they are equal, mode 1 when they are not, 2 always, 3 never
        assert_eq!([cond(&mut r, &mut c, 0, a), cond(&mut r, &mut c, 1, a), cond(&mut r, &mut c, 0, b), cond(&mut r, &mut c, 1, b)], [0, 1, 1, 0]);
        assert_eq!([cond(&mut r, &mut c, 3, 0), cond(&mut r, &mut c, 2, 0)], [1, 0]);
        // memory that is not the game's is unknown: the condition draws
        c.sys.addr_ok = false;
        assert_eq!([cond(&mut r, &mut c, 1, a), cond(&mut r, &mut c, 0, b)], [0, 0]);
        c.sys.addr_ok = true;
        // a constant, and a count of this very submission, are unknown
        for k in [RCK_CONST, RCK_OQ] {
            r.rc.note(a, k);
            assert_eq!(cond(&mut r, &mut c, 1, a), 0);
        }
        // this submission's timestamps read 0: 0 and 7 differ, 0 and 0 do not
        r.rc.note(a, RCK_TS);
        assert_eq!([cond(&mut r, &mut c, 0, a), cond(&mut r, &mut c, 1, a)], [1, 0]);
        r.rc.note(a + 16, RCK_TS);
        assert_eq!([cond(&mut r, &mut c, 0, a), cond(&mut r, &mut c, 1, a)], [0, 1]);
    }

    #[test]
    fn a_timestamp_report_takes_a_query_of_its_slot_and_another_posts_a_constant() {
        let (mut r, mut c) = begun();
        let mut s = [rec(op::REPORT_COUNTER, 24), rec(op::REPORT_COUNTER, 24), rec(op::END, 8)].concat();
        // SAFETY: the stream is alive for the whole test; the two reports name their own addresses.
        unsafe {
            let p = s.as_mut_ptr();
            (p.add(8) as *mut u64).write_unaligned(0); // NVN_COUNTER_TYPE_TIMESTAMP
            (p.add(16) as *mut u64).write_unaligned(0x1000);
            (p.add(32) as *mut u64).write_unaligned(0x10); // NVN_COUNTER_TYPE_TIMESTAMP_TOP
            (p.add(40) as *mut u64).write_unaligned(0x2000);
        }
        r.sh.seg.set_pool(crate::gfx::vk::VkQueryPool(12), 1.0);
        r.sh.seg.begin_slot(0);
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        // the first is a timestamp at the bottom of the pipe, the second at the top
        assert!(c.sys.has("enc_seg_write 100 12 false 0"));
        assert!(c.sys.has("enc_seg_write 100 12 true 1"));
        // and both posted a report carrying their query's slot use
        let posts = r.posts.as_slice();
        assert_eq!(posts.len(), 2);
        assert!(matches!(posts[0], super::super::post::Post::Report { stamp: Some((0, 2)), .. }));
        assert!(matches!(posts[1], super::super::post::Post::Report { stamp: Some((1, 2)), .. }));
    }

    #[test]
    fn a_timestamp_report_without_a_free_query_posts_no_stamp() {
        let (mut r, mut c) = begun();
        let mut s = [rec(op::REPORT_COUNTER, 24), rec(op::END, 8)].concat();
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (s.as_mut_ptr().add(8) as *mut u64).write_unaligned(0);
            (s.as_mut_ptr().add(16) as *mut u64).write_unaligned(0x1000);
        }
        // the slot's range is full: no query is taken
        r.sh.seg.set_pool(crate::gfx::vk::VkQueryPool(12), 1.0);
        r.sh.seg.begin_slot(0);
        for i in 0..super::super::segments::SEGQ {
            r.sh.seg.take_query();
            let _ = i;
        }
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        assert!(!c.sys.calls.iter().any(|x| x.starts_with("enc_seg_write")));
        assert!(matches!(r.posts.as_slice()[0], super::super::post::Post::Report { stamp: None, .. }));
    }

    #[test]
    fn an_inline_uniform_update_is_kept_or_fallen_back_to_in_the_c_s_order() {
        let (mut r, mut c) = begun();
        let mut s = [rec(op::UPDATE_UB, 40), rec(op::END, 8)].concat();
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (s.as_mut_ptr().add(8) as *mut u64).write_unaligned(0x4000);
            (s.as_mut_ptr().add(16) as *mut u64).write_unaligned(16);
        }
        // kept for the pass's UBOs: nothing else is made
        c.sys.ub_deferred = true;
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        assert!(c.sys.has("ub_defer"));
        assert!(!c.sys.has("rp_end"));
        // not kept: the pass ends, the deferred ones are flushed, the dispatches settle, then the bytes
        c.sys.clear();
        c.sys.ub_deferred = false;
        r.exec_handle(&mut c.loop_(), s.as_ptr(), 5);
        let calls: Vec<&str> = c.sys.calls.iter().map(|x| x.as_str()).collect();
        let at = |n: &str| calls.iter().position(|c| *c == n).unwrap();
        assert!(at("rp_end") < at("ub_flush"));
        assert!(at("ub_flush") < at("disp_settle 100"));
        assert!(c.bf.has("tex_gw_update 16384 16"));
        // a size of 0 ends it: nothing is made and nothing is counted twice
        c.sys.clear();
        let mut z = [rec(op::UPDATE_UB, 40), rec(op::END, 8)].concat();
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (z.as_mut_ptr().add(16) as *mut u64).write_unaligned(0);
        }
        r.exec_handle(&mut c.loop_(), z.as_ptr(), 5);
        assert!(!c.sys.has("ub_defer"));
    }

    /// What the next samples-passed report says was lost.
    fn lost(r: &mut Replay, c: &mut Ctx) -> u32 {
        assert!(r.sh.oq.report(&mut r.posts, 0x9000, &mut c.sys, true));
        match r.posts.as_slice().last() {
            Some(super::super::post::Post::Samples { lost, .. }) => *lost,
            _ => panic!("no counted report"),
        }
    }

    #[test]
    fn a_draw_the_replay_loses_counts_one_and_one_a_condition_skips_counts_none() {
        let (mut r, mut c) = begun();
        c.sys.oq_on = true;
        r.sh.oq.reset(&mut r.posts, &mut c.sys, true);
        assert!(r.sh.oq.counting());
        let draws = [rec(op::DRAW, 56), rec(op::DRAW_IDX, 64), rec(op::END, 8)].concat();
        // drawn: nothing is lost, whatever else the submission recorded
        c.sys.ops += 5;
        r.exec_handle(&mut c.loop_(), draws.as_ptr(), 5);
        assert_eq!(lost(&mut r, &mut c), 0);
        // the draw path skipped both
        c.sys.draw_skips_one = true;
        r.exec_handle(&mut c.loop_(), draws.as_ptr(), 5);
        assert_eq!(lost(&mut r, &mut c), 2);
        // a draw texture is not drawn at all
        let t = [rec(op::DRAW_TEX, 48), rec(op::END, 8)].concat();
        r.exec_handle(&mut c.loop_(), t.as_ptr(), 5);
        assert_eq!(lost(&mut r, &mut c), 1);
        // a condition skips them: the GPU counts nothing there either
        assert_eq!(cond(&mut r, &mut c, 3, 0), 1);
        r.exec_handle(&mut c.loop_(), draws.as_ptr(), 5);
        r.exec_handle(&mut c.loop_(), t.as_ptr(), 5);
        assert_eq!(lost(&mut r, &mut c), 0);
    }
}
