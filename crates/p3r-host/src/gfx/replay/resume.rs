//! The three ways into the command loop (`vka_exec.c`'s `vka_rp_exec`, `vka_rp_exec_pk`,
//! `vka_rp_resume`).
//!
//! A replay outside the worker passes every wait, so it has nowhere to park: [`exec`] runs with no park
//! and returns when the list ends. The worker's replay may park, and then [`Cont`] says where it goes on.
//!
//! A park stops in the innermost list. Going on runs the rest of that list first, then each caller's rest,
//! outermost last, at the depth the C gives each.

use super::run::{Cont, Loop};
use super::submission::Replay;

impl Replay {
    /// `vka_rp_exec`: a whole submission's handle, outside the worker. `fence` is the submission's, or 0.
    pub fn exec_handle(&mut self, l: &mut Loop, handle: *const u8, fence: u64) {
        if fence != 0 {
            self.cur_fence = fence;
        }
        if handle.is_null() {
            return;
        }
        self.pk = std::ptr::null_mut();
        self.nret = 0;
        self.exec(l, handle, 0);
    }

    /// `vka_rp_exec_pk`: the worker's replay of one handle. `true` = it stopped at a wait that does not
    /// hold yet, and `out` says where it goes on.
    pub fn exec_pk(&mut self, l: &mut Loop, handle: *const u8, fence: u64, out: *mut Cont) -> bool {
        if fence != 0 {
            self.cur_fence = fence;
        }
        if handle.is_null() {
            return false;
        }
        self.pk = out;
        self.nret = 0;
        let r = self.exec(l, handle, 0);
        self.pk = std::ptr::null_mut();
        self.nret = 0;
        r
    }

    /// `vka_rp_resume`: goes on where a park stopped. The rest of the innermost list first, then each
    /// caller's rest, outermost last. `true` = it parked again.
    pub fn resume(&mut self, l: &mut Loop, c: &Cont, fence: u64, out: *mut Cont) -> bool {
        if fence != 0 {
            self.cur_fence = fence;
        }
        // A copy: `out` may be the same record.
        let k = *c;
        let nret = k.nret;
        let mut r = false;
        self.pk = out;
        self.set_nret(nret, &k.ret);
        if self.exec(l, k.p, nret) {
            r = true;
        }
        // Each caller's rest, outermost last: the innermost return point is the last one pushed.
        let mut i = nret;
        while !r && i > 0 {
            i -= 1;
            self.nret = i;
            if self.exec(l, k.ret[i], i) {
                r = true;
            }
        }
        self.pk = std::ptr::null_mut();
        self.nret = 0;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::super::run::{Cont, QS_NRET};
    use super::*;
    use crate::gfx::nvn::rec::op;

    /// A stream of one record per call, with a payload of `n` zero bytes after the header.
    fn stream(recs: &[(u32, u32)]) -> Vec<u8> {
        let mut v = Vec::new();
        for &(o, size) in recs {
            v.extend_from_slice(&o.to_le_bytes());
            v.extend_from_slice(&size.to_le_bytes());
            v.resize(v.len() + size as usize - 8, 0);
        }
        v
    }

    fn addr(v: &[u8], off: usize) -> *const u8 {
        // SAFETY: the stream is alive for the whole test.
        unsafe { v.as_ptr().add(off) }
    }

    /// One stand-in per half of the loop, from the module's shared mock.
    fn ctx() -> super::super::sys::mock::Ctx {
        super::super::sys::mock::Ctx::new()
    }

    #[test]
    fn a_replay_outside_the_worker_passes_every_wait_and_ends_at_the_end() {
        let mut r = Replay::new();
        let mut c = ctx();
        let s = stream(&[(op::CLEAR_BUF, 32), (op::WAIT_EVENT, 16), (op::END, 8)]);
        c.sys.wait_holds = false;
        r.exec_handle(&mut c.loop_(), addr(&s, 0), 7);
        // no one may park, so the wait is not even asked: the list went on to its end
        assert!(!c.sys.has("wait_pass 54"));
        assert_eq!(r.pk(), std::ptr::null_mut());
        assert_eq!(r.nret(), 0);
        // the fence of this replay is the one it was given
        assert_eq!(r.cur_fence, 7);
    }

    #[test]
    fn a_park_says_where_it_goes_on() {
        let mut r = Replay::new();
        let mut c = ctx();
        let s = stream(&[(op::CLEAR_BUF, 32), (op::WAIT_EVENT, 16), (op::END, 8)]);
        let mut out = Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); QS_NRET] };
        c.sys.wait_holds = false;
        assert!(r.exec_pk(&mut c.loop_(), addr(&s, 0), 7, &mut out));
        // the record after the wait, and no return points
        assert_eq!(out.p, addr(&s, 32 + 16));
        assert_eq!(out.nret, 0);
        // and the park is let go once it is written
        assert_eq!(r.pk(), std::ptr::null_mut());
    }

    #[test]
    fn a_call_inside_a_call_parks_with_both_return_points() {
        let mut r = Replay::new();
        let mut c = ctx();
        // the outer list calls the inner one, which waits
        let outer = stream(&[(op::CALL, 16), (op::CLEAR_BUF, 32), (op::END, 8)]);
        let inner = stream(&[(op::WAIT_EVENT, 16), (op::END, 8)]);
        let mut all = outer.clone();
        all.extend_from_slice(&inner);
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (addr(&all, 8) as *mut u64).write_unaligned(addr(&all, outer.len()) as u64);
        }
        let mut out = Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); QS_NRET] };
        c.sys.wait_holds = false;
        assert!(r.exec_pk(&mut c.loop_(), addr(&all, 0), 7, &mut out));
        assert_eq!(out.nret, 1);
        // the innermost return point is the record after the CALL
        assert_eq!(out.ret[0], addr(&all, 16));
        assert_eq!(out.p, addr(&all, outer.len() + 16));
    }

    #[test]
    fn a_resume_runs_the_innermost_rest_first_and_each_caller_after() {
        let mut r = Replay::new();
        let mut c = ctx();
        let outer = stream(&[(op::CALL, 16), (op::STENCIL, 24), (op::END, 8)]);
        let inner = stream(&[(op::WAIT_EVENT, 16), (op::POLY_OFFSET, 16), (op::END, 8)]);
        let mut all = outer.clone();
        all.extend_from_slice(&inner);
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            (addr(&all, 8) as *mut u64).write_unaligned(addr(&all, outer.len()) as u64);
        }
        let mut out = Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); QS_NRET] };
        c.sys.wait_holds = false;
        assert!(r.exec_pk(&mut c.loop_(), addr(&all, 0), 7, &mut out));
        c.sys.clear();
        c.sys.wait_holds = true;
        let k = Cont { p: out.p, nret: out.nret, ret: out.ret };
        assert!(!r.resume(&mut c.loop_(), &k, 7, &mut out));
        // the inner list's rest, then the outer list's rest
        let ops: Vec<String> = c.sys.calls.iter().filter(|x| x.starts_with("state_op")).cloned().collect();
        assert_eq!(ops, vec!["state_op 24".to_string(), "state_op 23".to_string()]);
        let order: Vec<&str> = c.sys.calls.iter().map(|x| x.as_str()).collect();
        let at24 = order.iter().position(|x| *x == "state_op 24").unwrap();
        let at23 = order.iter().position(|x| *x == "state_op 23").unwrap();
        assert!(at24 < at23);
    }

    #[test]
    fn a_list_nested_deeper_than_sixteen_is_not_entered() {
        let mut r = Replay::new();
        let mut c = ctx();
        // seventeen nested calls, each a CALL to the next and an END; the wait stands at depth 17
        let mut all = Vec::new();
        let mut offs = Vec::new();
        for _ in 0..17 {
            offs.push(all.len());
            all.extend_from_slice(&op::CALL.to_le_bytes());
            all.extend_from_slice(&16u32.to_le_bytes());
            all.extend_from_slice(&0u64.to_le_bytes());
            all.extend_from_slice(&op::END.to_le_bytes());
            all.extend_from_slice(&8u32.to_le_bytes());
        }
        let deep = all.len();
        all.extend_from_slice(&op::WAIT_EVENT.to_le_bytes());
        all.extend_from_slice(&16u32.to_le_bytes());
        all.extend_from_slice(&0u32.to_le_bytes());
        all.extend_from_slice(&0u32.to_le_bytes());
        all.extend_from_slice(&op::END.to_le_bytes());
        all.extend_from_slice(&8u32.to_le_bytes());
        // SAFETY: the stream is alive for the whole test.
        unsafe {
            for (i, o) in offs.iter().enumerate() {
                let t = if i < 16 { offs[i + 1] } else { deep };
                (addr(&all, o + 8) as *mut u64).write_unaligned(addr(&all, t) as u64);
            }
        }
        let mut out = Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); QS_NRET] };
        c.sys.wait_holds = false;
        // the list at depth 17 is never entered, so its wait is never asked
        assert!(!r.exec_pk(&mut c.loop_(), addr(&all, 0), 7, &mut out));
        assert!(!c.sys.has("wait_pass 54"));
    }
}