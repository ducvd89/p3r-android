//! The syncs a submission fences and the waits it holds, taken before it is queued (`vka_worker.c`
//! `fence_syncs`).
//!
//! A submission's command lists are walked as the replay walks them (jumps, calls to depth 16), over the
//! game's memory: another thread may write there, so every record is read unaligned through a raw
//! pointer. On the way, each `OP_FENCE_SYNC`'s sync is given the submission's fence now, and each
//! `OP_WAIT_SYNC`'s sync as it stands at that point (a fence earlier in the same submission included) is
//! snapshotted: that is what the replay's wait looks at (`sched`'s [`Wsnap`]).
//!
//! The first wait of the submission is noted too, when no event signal comes before it: it is asked
//! before any of the submission is replayed, so it may park the whole submission without a cut. A
//! signal after it ends that: another queue may wait for that signal, so the submission is cut at the
//! wait instead.

use crate::gfx::nvn::obj::Sync;
use crate::gfx::nvn::rec::{op, OpHdr, WaitEvent};
use crate::gfx::replay::run::MAX_DEPTH;
use crate::gfx::worker::sched::{Wsnap, WaitKind, Word};
use std::ptr;

/// What the walk of one submission's command lists found.
pub struct Walk {
    /// Its `WAIT_SYNC` snapshots in replay order.
    pub ws: Vec<Wsnap>,
    pub w0done: bool,
    pub w0kind: WaitKind,
    pub w0word: Word,
    pub w0mode: u32,
    pub w0value: u32,
    pub w0fence: u64,
}

impl Default for Walk {
    fn default() -> Walk {
        Walk { ws: Vec::new(), w0done: false, w0kind: WaitKind::None, w0word: std::ptr::null(), w0mode: 0, w0value: 0, w0fence: 0 }
    }
}

/// Walks the command list at `p` for the submission of `fence`. `depth` counts the calls it is already
/// inside; a list called from one deeper than [`MAX_DEPTH`] is not walked.
pub fn fence_syncs(p: *const u8, fence: u64, depth: usize, j: &mut Walk) {
    let mut p = p;
    loop {
        // SAFETY: the stream holds a header at every record it reaches.
        let h = unsafe { (p as *const OpHdr).read_unaligned() };
        let a = unsafe { p.add(8) };
        if h.op == op::END {
            return;
        }
        if h.op == op::JUMP {
            // SAFETY: a JUMP is 16 bytes, so its target lies after the header.
            p = unsafe { (a as *const *const u8).read_unaligned() };
            continue;
        }
        if h.op == op::CALL && depth < MAX_DEPTH {
            // SAFETY: a CALL is 16 bytes, so its target lies after the header.
            let t = unsafe { (a as *const *const u8).read_unaligned() };
            fence_syncs(t, fence, depth + 1, j);
        }
        if h.op == op::FENCE_SYNC {
            // SAFETY: the record holds a pointer to the game's sync object.
            let s = unsafe { (a as *const *const Sync).read_unaligned() } as *mut Sync;
            // SAFETY: sp is the sync the record named; the fence is written before the flag, so a thread
            // that sees it fenced also sees the fence.
            unsafe {
                ptr::write_unaligned(&mut (*s).fence, fence);
                ptr::write_unaligned(&mut (*s).fenced, 1);
            }
        }
        if h.op == op::WAIT_SYNC {
            // SAFETY: the record holds a pointer to the game's sync object, or null.
            let s = unsafe { (a as *const *const Sync).read_unaligned() };
            let fenced = !s.is_null() && unsafe { (*s).fenced != 0 };
            let f = if fenced { unsafe { (*s).fence } } else { 0 };
            j.ws.push(Wsnap { rec: p, fence: f });
            if !j.w0done {
                j.w0done = true;
                j.w0kind = WaitKind::Fence;
                j.w0fence = f;
            }
        }
        if h.op == op::WAIT_EVENT && !j.w0done {
            // SAFETY: the record holds a whole p_wait_event.
            let w = unsafe { (a as *const WaitEvent).read_unaligned() };
            j.w0done = true;
            if !w.val.is_null() {
                j.w0kind = WaitKind::Event;
                j.w0word = w.val;
                j.w0mode = w.mode;
                j.w0value = w.value;
            }
        }
        // A wait after a signal of its own: another queue may wait for that signal, so the submission is
        // cut at the wait instead of being parked whole at it.
        if h.op == op::SIGNAL_EVENT {
            j.w0done = true;
        }
        if h.size < 8 {
            return;
        }
        p = unsafe { p.add(h.size as usize) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::Sync;

    /// One record: its op, its size, and `pad` of payload after the header, padded with zeros to `size`.
    fn rec(v: &mut Vec<u8>, o: u32, size: u32, pad: &[u8]) {
        v.extend_from_slice(&o.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(pad);
        let need = size as usize - 8;
        assert!(pad.len() <= need, "the payload does not fit the record");
        v.resize(v.len() + need - pad.len(), 0);
    }

    fn ptr8(v: &[u8], off: usize) -> *const u8 {
        // SAFETY: the stream is alive for the whole test.
        unsafe { v.as_ptr().add(off) }
    }

    /// A sync object the test owns, fenced or not.
    fn sync(fenced: bool, fence: u64) -> Sync {
        Sync { magic: 0, fenced: u32::from(fenced), fence }
    }

    #[test]
    fn a_jump_is_followed_and_an_end_stops_the_walk() {
        let mut s = Vec::new();
        let mut syn = sync(true, 0);
        let sp = &mut syn as *mut Sync;
        rec(&mut s, op::FENCE_SYNC, 16, &(sp as usize).to_le_bytes());
        let jump_at = s.len();
        rec(&mut s, op::JUMP, 16, &[0; 8]);
        let target = s.len();
        rec(&mut s, op::WAIT_SYNC, 16, &(sp as usize).to_le_bytes());
        rec(&mut s, op::END, 8, &[]);
        // the jump points at the wait, past the record that made it: an absolute address, as in the C
        let t = ptr8(&s, target) as usize;
        s[jump_at + 8..jump_at + 16].copy_from_slice(&t.to_le_bytes());
        let mut j = Walk::default();
        fence_syncs(ptr8(&s, 0), 9, 0, &mut j);
        // the fence went to the sync, and the wait after the jump was snapshotted
        assert_eq!(syn.fenced, 1);
        assert_eq!(syn.fence, 9);
        assert_eq!(j.ws.len(), 1);
        assert_eq!(j.ws[0].fence, 9);
        assert_eq!(j.ws[0].rec, ptr8(&s, target));
        assert_eq!(j.w0kind, WaitKind::Fence);
        assert_eq!(j.w0fence, 9);
    }

    #[test]
    fn a_call_is_walked_with_the_same_walk_and_the_list_goes_on_after_it() {
        let mut inner = Vec::new();
        let mut syn = sync(false, 0);
        let sp = &mut syn as *mut Sync;
        rec(&mut inner, op::FENCE_SYNC, 16, &(sp as usize).to_le_bytes());
        rec(&mut inner, op::WAIT_SYNC, 16, &(sp as usize).to_le_bytes());
        rec(&mut inner, op::END, 8, &[]);
        let mut s = Vec::new();
        let call_at = s.len();
        rec(&mut s, op::CALL, 16, &0u64.to_le_bytes());
        let after = s.len();
        rec(&mut s, op::WAIT_SYNC, 16, &(sp as usize).to_le_bytes());
        rec(&mut s, op::END, 8, &[]);
        let inner_at = s.len();
        s.extend_from_slice(&inner);
        let t = ptr8(&s, inner_at) as usize;
        s[call_at + 8..call_at + 16].copy_from_slice(&t.to_le_bytes());
        let mut j = Walk::default();
        fence_syncs(ptr8(&s, 0), 4, 0, &mut j);
        // the inner list's records first, then the outer list goes on after the call
        assert_eq!(j.ws.len(), 2);
        assert_eq!(j.ws[0].rec, ptr8(&s, inner_at + 16));
        assert_eq!(j.ws[1].rec, ptr8(&s, after));
        assert_eq!(j.ws[1].fence, 4);
        assert_eq!(syn.fence, 4);
        assert_eq!(syn.fenced, 1);
    }

    #[test]
    fn a_call_at_the_sixteenth_depth_is_not_walked() {
        let mut inner = Vec::new();
        let mut syn = sync(false, 0);
        let sp = &mut syn as *mut Sync;
        rec(&mut inner, op::WAIT_SYNC, 16, &(sp as usize).to_le_bytes());
        rec(&mut inner, op::END, 8, &[]);
        let mut s = Vec::new();
        let call_at = s.len();
        rec(&mut s, op::CALL, 16, &0u64.to_le_bytes());
        rec(&mut s, op::END, 8, &[]);
        let inner_at = s.len();
        s.extend_from_slice(&inner);
        let t = ptr8(&s, inner_at) as usize;
        s[call_at + 8..call_at + 16].copy_from_slice(&t.to_le_bytes());
        let mut j = Walk::default();
        // depth 16 is past the bound: the call's records are not walked
        fence_syncs(ptr8(&s, 0), 5, MAX_DEPTH, &mut j);
        assert_eq!(j.ws.len(), 0);
        // one deeper than that walks them
        let mut j2 = Walk::default();
        fence_syncs(ptr8(&s, 0), 5, MAX_DEPTH - 1, &mut j2);
        assert_eq!(j2.ws.len(), 1);
        assert_eq!(j2.ws[0].rec, ptr8(&s, inner_at));
    }

    #[test]
    fn a_wait_of_a_sync_fenced_earlier_in_the_same_submission_sees_its_fence() {
        let mut s = Vec::new();
        let mut syn = sync(false, 0);
        let sp = &mut syn as *mut Sync;
        let p = &(sp as usize).to_le_bytes();
        rec(&mut s, op::FENCE_SYNC, 16, p);
        rec(&mut s, op::WAIT_SYNC, 16, p);
        rec(&mut s, op::END, 8, &[]);
        let mut j = Walk::default();
        fence_syncs(ptr8(&s, 0), 7, 0, &mut j);
        assert_eq!(j.ws.len(), 1);
        assert_eq!(j.ws[0].fence, 7);
        // and a sync no record fenced keeps its own fence, not the submission's
        let mut syn2 = sync(true, 3);
        let sp2 = &mut syn2 as *mut Sync;
        let mut s2 = Vec::new();
        rec(&mut s2, op::WAIT_SYNC, 16, &(sp2 as usize).to_le_bytes());
        rec(&mut s2, op::END, 8, &[]);
        let mut j2 = Walk::default();
        fence_syncs(ptr8(&s2, 0), 7, 0, &mut j2);
        assert_eq!(j2.ws[0].fence, 3);
    }

    #[test]
    fn the_first_wait_is_the_one_before_any_signal_and_a_signal_ends_it() {
        let mut mem = [0u32; 4];
        let w = &mut mem[0] as *mut u32;
        let mut s = Vec::new();
        let wp = (w as usize).to_le_bytes();
        // a whole p_wait_event: the word, the mode and the value
        let we = |mode: u32, value: u32| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(&wp);
            v.extend_from_slice(&mode.to_le_bytes());
            v.extend_from_slice(&value.to_le_bytes());
            v
        };
        // a signal, then an event wait: the signal ends the first wait
        rec(&mut s, op::SIGNAL_EVENT, 24, &[0; 16]);
        rec(&mut s, op::WAIT_EVENT, 24, &we(1, 6));
        rec(&mut s, op::END, 8, &[]);
        let mut j = Walk::default();
        fence_syncs(ptr8(&s, 0), 1, 0, &mut j);
        assert!(j.w0done);
        assert_eq!(j.w0kind, WaitKind::None);
        // without the signal, the event wait is the first one
        let mut s2 = Vec::new();
        rec(&mut s2, op::WAIT_EVENT, 24, &we(1, 6));
        rec(&mut s2, op::WAIT_SYNC, 16, &[0; 8]);
        rec(&mut s2, op::END, 8, &[]);
        let mut j2 = Walk::default();
        fence_syncs(ptr8(&s2, 0), 1, 0, &mut j2);
        assert_eq!(j2.w0kind, WaitKind::Event);
        assert_eq!(j2.w0word, w);
        assert_eq!(j2.w0mode, 1);
        assert_eq!(j2.w0value, 6);
        assert_eq!(j2.ws.len(), 1);
        // a wait on no word at all is still the first wait, and holds nothing
        let mut s3 = Vec::new();
        rec(&mut s3, op::WAIT_EVENT, 24, &[0; 16]);
        rec(&mut s3, op::END, 8, &[]);
        let mut j3 = Walk::default();
        fence_syncs(ptr8(&s3, 0), 1, 0, &mut j3);
        assert!(j3.w0done);
        assert_eq!(j3.w0kind, WaitKind::None);
    }

    #[test]
    fn a_record_shorter_than_eight_ends_the_walk() {
        let mut syn = sync(false, 0);
        let sp = &mut syn as *mut Sync;
        // a WAIT_SYNC header that says its record is 4 bytes: the list is cut here
        let mut s = Vec::new();
        rec(&mut s, op::WAIT_SYNC, 16, &(sp as usize).to_le_bytes());
        s[4..8].copy_from_slice(&4u32.to_le_bytes());
        rec(&mut s, op::END, 8, &[]);
        let mut j = Walk::default();
        fence_syncs(ptr8(&s, 0), 2, 0, &mut j);
        // the short record's own op was still taken, and the walk stopped before the END
        assert_eq!(j.ws.len(), 1);
        assert_eq!(j.ws[0].fence, 0);
    }
}
