//! A gate at a wait of the submission being replayed (`vka_exec.c`'s `vka_rp_gate`, `gate_ev_wait`).
//!
//! What the submission recorded so far goes to the queue as a part of its own, when a part is left, so only
//! the commands after the wait wait for the gate. At a submission's first wait nothing is recorded yet and
//! its first submission waits. Of two gates before one submission the later one wins, as gates open in
//! order.
//!
//! The event is waited for outside a pass: a wait with the host stage may not be in one.

use super::submission::Replay;
use super::sys::Sys;
use super::times::NCHUNK;
use crate::gfx::vk::{VkCommandBuffer, VkEvent};

impl Replay {
    /// `vka_rp_gate`: the replay's next submission to the queue waits for `g`, and the commands after the
    /// wait wait for the gate's event too, with the host's writes before it in scope.
    pub fn rp_gate(&mut self, s: &mut dyn Sys, g: u64, ev: VkEvent) {
        // A part of its own only when something was recorded since the submission began, and a part is left.
        if !self.cb.is_null() && self.nx() < NCHUNK && s.draw_stats().1 > self.sub_ops0() {
            s.disp_settle(self.cb);
            s.rp_end();
            self.chunk(s);
        }
        // Two gates before a submission: the later one.
        if g > self.gate_next {
            self.gate_next = g;
        }
        if !self.cb.is_null() && !ev.is_null() {
            s.rp_end();
            if !s.enc_gate_wait(self.cb, ev) {
                gate_ev_wait(s, self.cb, ev);
            }
        }
    }
}

/// `gate_ev_wait`: on the encoder thread when it is on, so in order with the calls before.
pub fn gate_ev_wait(s: &mut dyn Sys, cb: VkCommandBuffer, ev: VkEvent) {
    s.wait_events(cb, ev);
}

#[cfg(test)]
mod tests {
    use super::super::sys::mock::Rec;
    use super::super::submission::Replay;
    use super::*;
    use crate::gfx::vk::VkEvent;

    fn begun(draws: u64, ops: u64) -> (Replay, Rec) {
        let mut r = Replay::new();
        let mut s = Rec::new();
        r.begin(&mut s, 5);
        s.draws = draws;
        s.ops = ops;
        s.clear();
        (r, s)
    }

    #[test]
    fn a_gate_after_work_goes_to_the_queue_as_a_part_of_its_own() {
        let (mut r, mut s) = begun(0, 1);
        r.rp_gate(&mut s, 4, VkEvent(9));
        // the part ends and goes to the queue; the gate is set after it, so that part waits for none
        assert!(s.has("rp_end"));
        assert!(s.calls.iter().any(|c| c == "submit 100 gate 0"));
        assert_eq!(r.gate_next, 4);
        // and the commands after the wait wait for the event, outside the pass
        assert!(s.has("enc_gate_wait 108 9"));
    }

    #[test]
    fn a_gate_before_any_work_leaves_the_first_submission_to_wait() {
        let (mut r, mut s) = begun(0, 0);
        r.rp_gate(&mut s, 4, VkEvent(9));
        // nothing was recorded since the submission began: no part of its own goes to the queue
        assert!(!s.calls.iter().any(|c| c.starts_with("submit ")));
        assert!(!s.has("disp_settle 100"));
        assert_eq!(r.gate_next, 4);
        // the event is still waited for
        assert!(s.has("enc_gate_wait 100 9"));
    }

    #[test]
    fn the_later_of_two_gates_wins() {
        let (mut r, mut s) = begun(0, 0);
        r.rp_gate(&mut s, 3, VkEvent::NULL);
        r.rp_gate(&mut s, 7, VkEvent::NULL);
        assert_eq!(r.gate_next, 7);
        r.rp_gate(&mut s, 2, VkEvent::NULL);
        assert_eq!(r.gate_next, 7);
    }

    #[test]
    fn a_gate_with_no_event_waits_for_nothing() {
        let (mut r, mut s) = begun(0, 1);
        r.rp_gate(&mut s, 4, VkEvent::NULL);
        assert!(!s.has("enc_gate_wait 108 0"));
        // the part still went
        assert!(s.calls.iter().any(|c| c == "submit 100 gate 0"));
    }

    #[test]
    fn a_gate_with_no_part_left_still_sets_the_gate() {
        let (mut r, mut s) = begun(0, 1);
        r.set_nx(NCHUNK);
        r.rp_gate(&mut s, 4, VkEvent::NULL);
        assert_eq!(r.gate_next, 4);
        assert!(!s.has("rp_end"));
    }

    #[test]
    fn the_event_wait_goes_through_the_encoder_when_it_is_on() {
        let (mut r, mut s) = begun(0, 0);
        s.enc = true;
        r.rp_gate(&mut s, 4, VkEvent(9));
        assert!(s.has("enc_gate_wait 100 9"));
        assert!(!s.has("wait_events 100 9"));
    }
}