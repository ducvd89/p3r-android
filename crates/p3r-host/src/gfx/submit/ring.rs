//! The ring between the submitting threads and the thread that signals the timelines (`vka_tlsig.h`).
//!
//! A submission that would signal a timeline value from the GPU is given a fence instead, in queue
//! order, and the signal thread waits for each fence and then signals the value on the host. The ring
//! is that queue: the submitting threads push under the queue's lock, so the entries come out in queue
//! order. Each timeline also keeps the last value signalled on it, so a value at or below one already
//! signalled there is skipped: a timeline's values must increase.

use crate::gfx::vk::{VkFence, VkSemaphore};

/// Entries in the ring.
pub const N: usize = 256;
/// Timelines whose last signalled value is kept. A fifth is not recorded, and its values are still
/// signalled.
pub const TIMELINES: usize = 4;

/// One submission whose timeline value the host signals.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ent {
    pub sem: VkSemaphore,
    pub v: u64,
    pub fence: VkFence,
}

/// The last value signalled on one timeline.
#[derive(Clone, Copy)]
struct Seen {
    sem: VkSemaphore,
    last: u64,
}

/// The ring and the last value signalled on each timeline. One mutex holds it.
pub struct Ring {
    e: [Ent; N],
    /// The oldest entry is at `head % N`; `tail - head` entries are in, both wrapping as u32.
    head: u32,
    tail: u32,
    seen: [Seen; TIMELINES],
    nseen: usize,
}

impl Ring {
    pub const fn new() -> Ring {
        Ring {
            e: [Ent { sem: VkSemaphore::NULL, v: 0, fence: VkFence::NULL }; N],
            head: 0,
            tail: 0,
            seen: [Seen { sem: VkSemaphore::NULL, last: 0 }; TIMELINES],
            nseen: 0,
        }
    }

    /// No room for another entry.
    pub fn full(&self) -> bool {
        self.tail.wrapping_sub(self.head) >= N as u32
    }

    /// `false`: full.
    pub fn push(&mut self, ent: Ent) -> bool {
        if self.full() {
            return false;
        }
        let i = (self.tail % N as u32) as usize;
        self.e[i] = ent;
        self.tail = self.tail.wrapping_add(1);
        true
    }

    /// `None`: empty.
    pub fn pop(&mut self) -> Option<Ent> {
        if self.tail == self.head {
            return None;
        }
        let i = (self.head % N as u32) as usize;
        let e = self.e[i];
        self.head = self.head.wrapping_add(1);
        Some(e)
    }

    /// `true`: signal `v` on `sem` now, and it becomes that timeline's last value. `false`: an equal or
    /// higher value was already signalled there.
    pub fn take(&mut self, sem: VkSemaphore, v: u64) -> bool {
        for s in self.seen.iter_mut().take(self.nseen) {
            if s.sem == sem {
                if v <= s.last {
                    return false;
                }
                s.last = v;
                return true;
            }
        }
        if self.nseen < TIMELINES {
            self.seen[self.nseen] = Seen { sem, last: v };
            self.nseen += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(sem: u64, v: u64, fence: u64) -> Ent {
        Ent { sem: VkSemaphore(sem), v, fence: VkFence(fence) }
    }

    #[test]
    fn entries_come_out_in_the_order_they_went_in() {
        let mut r = Ring::new();
        assert_eq!(r.pop(), None);
        assert!(r.push(ent(1, 10, 100)));
        assert!(r.push(ent(2, 20, 200)));
        assert!(r.push(ent(1, 30, 300)));
        assert_eq!(r.pop(), Some(ent(1, 10, 100)));
        assert_eq!(r.pop(), Some(ent(2, 20, 200)));
        assert_eq!(r.pop(), Some(ent(1, 30, 300)));
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn a_full_ring_takes_no_more_until_an_entry_is_taken() {
        let mut r = Ring::new();
        for i in 0..N as u64 {
            assert!(r.push(ent(1, i, i)));
        }
        assert!(r.full());
        assert!(!r.push(ent(1, 999, 999)));
        assert_eq!(r.pop(), Some(ent(1, 0, 0)));
        assert!(!r.full());
        assert!(r.push(ent(1, 999, 999)));
        assert_eq!(r.pop().map(|e| e.v), Some(1));
    }

    #[test]
    fn the_counters_wrap_past_u32_max() {
        let mut r = Ring::new();
        r.head = u32::MAX;
        r.tail = u32::MAX;
        // One entry in, at index u32::MAX % 256, and both counters wrap past it.
        assert!(r.push(ent(1, 7, 7)));
        assert_eq!(r.tail, 0);
        assert_eq!(r.pop(), Some(ent(1, 7, 7)));
        assert_eq!(r.head, 0);
        // Full again across the wrap: 256 entries in, the 257th refused.
        r.head = u32::MAX - 100;
        r.tail = u32::MAX - 100;
        for i in 0..N as u32 {
            assert!(r.push(ent(1, i as u64, 0)), "entry {i}");
        }
        assert!(r.full());
        assert!(!r.push(ent(1, 1, 0)));
        assert_eq!(r.pop(), Some(ent(1, 0, 0)));
        assert!(!r.full());
    }

    #[test]
    fn a_value_at_or_below_the_last_one_is_skipped() {
        let mut r = Ring::new();
        let s = VkSemaphore(9);
        assert!(r.take(s, 5));
        assert!(!r.take(s, 5)); // equal
        assert!(!r.take(s, 4)); // lower
        assert!(r.take(s, 6));
        assert!(!r.take(s, 6));
        // Another timeline is unaffected.
        assert!(r.take(VkSemaphore(8), 1));
    }

    #[test]
    fn a_fifth_timeline_is_not_recorded_but_still_signals() {
        let mut r = Ring::new();
        for i in 0..TIMELINES as u64 {
            assert!(r.take(VkSemaphore(i), 100 + i));
        }
        let fifth = VkSemaphore(99);
        assert!(r.take(fifth, 1));
        // Not recorded: a lower value on it is still signalled, and so is a higher one.
        assert!(r.take(fifth, 1));
        assert!(r.take(fifth, 50));
        // The four that were recorded still skip.
        assert!(!r.take(VkSemaphore(0), 100));
        assert!(r.take(VkSemaphore(0), 101));
    }
}
