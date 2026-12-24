//! Counter timestamps by segment (`vka_exec.c`'s `seg_ts`, `sh_save`, `sh_get`).
//!
//! A timestamp report also writes a GPU timestamp where it is recorded, and once the submission is done each
//! report gets the completion time less the GPU time from it to the submission's last report, so two reports
//! of one submission bracket the GPU work between them. Without it every report of a submission reads the
//! same time.
//!
//! Segment timestamps are read when a submission's effects run, which for a report carried to a later signal
//! can be after its slot has been reused and its queries reset — a frame has more submissions than there are
//! slots. A slot therefore keeps the results of its last [`SHN`] uses, saved at the reuse once its work is
//! done; a report knows its slot's use.
//!
//! The replay thread saves and takes; the completion thread reads ([`Self::get`]). What crosses is `SeqCst`,
//! as the C's plain `atomic_load` / `atomic_store` are: a saved use before its results, or the slot's use
//! before the query is read.

use super::atomics;
use super::Driver;
use crate::gfx::vk::{VkQueryPool, VK_QUERY_RESULT_64_BIT, VK_SUCCESS};
use std::sync::atomic::{AtomicI32, AtomicI8, AtomicU32, AtomicU64, Ordering::*};

/// Queries per submission slot.
pub const SEGQ: usize = 128;
/// Uses of a slot whose results are kept.
const SHN: usize = 4;
/// Command buffer slots (`vka_exec.c`'s `NSLOT`).
const NSLOT: usize = 8;

/// The segment timestamps of one submission slot: [`SHN`] saves of [`SEGQ`] results each.
struct Slot {
    sh: [[AtomicU64; SEGQ]; SHN],
    sh_use: [AtomicU32; SHN],
    use_: AtomicU32,
    nq: AtomicI32,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            sh: [atomics::<SEGQ>(), atomics::<SEGQ>(), atomics::<SEGQ>(), atomics::<SEGQ>()],
            sh_use: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
            use_: AtomicU32::new(0),
            nq: AtomicI32::new(0),
        }
    }
}

/// The segment timestamp state, shared by every slot.
pub struct Segments {
    pool: AtomicU64,
    /// Nanoseconds a tick, as its bits.
    ns_per_tick: AtomicU64,
    /// Decided once, at the first submission that timestamps: -1 not yet, 0 per submission, 1 per segment.
    on: AtomicI8,
    slots: [Slot; NSLOT],
    /// The segment queries this submission has used, and the first query of its slot's range.
    sq_n: AtomicI32,
    sq_base: AtomicI32,
}

impl Segments {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> Segments {
        Segments {
            pool: AtomicU64::new(0),
            ns_per_tick: AtomicU64::new(0),
            on: AtomicI8::new(-1),
            slots: [Slot::new(), Slot::new(), Slot::new(), Slot::new(), Slot::new(), Slot::new(), Slot::new(), Slot::new()],
            sq_n: AtomicI32::new(0),
            sq_base: AtomicI32::new(0),
        }
    }

    /// `seg_ts`: the profile does not force either way for this game, so it is the host's default — one
    /// report per place in the submission. Decided once, and said once.
    pub fn on(&self) -> bool {
        let now = self.on.load(Relaxed);
        if now >= 0 {
            return now != 0;
        }
        self.on.store(1, Relaxed);
        crate::vlog!("counter timestamps: GPU time of their place in the submission (the host's default; DM_NVN_GPU_TS=segment / submission)");
        true
    }

    /// The query pool, when there is one.
    pub fn pool(&self) -> bool {
        self.pool.load(SeqCst) != 0
    }

    pub fn set_pool(&self, pool: VkQueryPool, ns_per_tick: f64) {
        self.pool.store(pool.0, SeqCst);
        self.ns_per_tick.store(ns_per_tick.to_bits(), SeqCst);
    }

    /// The pool could not be made: the segment stamps are off for good (`vka_rp_sub_begin`, line 590).
    pub fn off(&self) {
        self.on.store(0, SeqCst);
    }

    pub fn ns_per_tick(&self) -> f64 {
        f64::from_bits(self.ns_per_tick.load(SeqCst))
    }

    /// The pool, as the submission's own reset and read take it.
    pub fn pool_of(&self) -> VkQueryPool {
        VkQueryPool(self.pool.load(SeqCst))
    }

    /// The first query of the submission in progress' slot.
    pub fn base(&self) -> i32 {
        self.sq_base.load(Relaxed)
    }

    /// A submission's start in slot `slot`: its segment queries are reset and its use raised
    /// (`vka_rp_sub_begin`).
    pub fn begin_slot(&self, slot: usize) {
        self.sq_n.store(0, Relaxed);
        self.sq_base.store(slot as i32 * SEGQ as i32, Relaxed);
        self.slots[slot].nq.store(0, Relaxed);
        self.slots[slot].use_.fetch_add(1, SeqCst);
    }

    /// The slot of a query index.
    pub fn slot_of(qi: u32) -> usize {
        (qi / SEGQ as u32) as usize
    }

    /// The query a timestamp report is recorded at, or none: the slot's range is full, or there is no pool.
    /// The slot's count is stored after the number is taken (`vka_exec.c` 1785-1791).
    pub fn take_query(&self) -> Option<u32> {
        if self.pool.load(Relaxed) == 0 {
            return None;
        }
        let n = self.sq_n.load(Relaxed);
        if n as usize >= SEGQ {
            return None;
        }
        let qi = (self.sq_base.load(Relaxed) + n) as u32;
        self.sq_n.store(n + 1, Relaxed);
        let slot = Self::slot_of(qi);
        if slot < NSLOT {
            self.slots[slot].nq.store(n + 1, Relaxed);
        }
        Some(qi)
    }

    /// The use a query's slot is in: a report keeps it with its query, and [`Self::get`] reads by both.
    pub fn use_of(&self, qi: u32) -> u32 {
        self.slots[Self::slot_of(qi) % NSLOT].use_.load(SeqCst)
    }

    /// `sh_save`: the slot's last use is done, so its segment timestamps are read before its queries are
    /// reset. Called at the reuse, before [`Self::begin_slot`].
    pub fn save(&self, slot: usize, drv: &mut dyn Driver) {
        let s = &self.slots[slot];
        let use_ = s.use_.load(SeqCst);
        let nq = s.nq.load(Relaxed);
        if self.pool.load(SeqCst) == 0 || use_ == 0 || nq <= 0 {
            return;
        }
        let j = (use_ % SHN as u32) as usize;
        s.sh_use[j].store(0, SeqCst);
        for i in 0..nq.min(SEGQ as i32) {
            let mut t = [0u64; 1];
            let r = drv.get_query_pool_results(
                self.pool_of(),
                (slot * SEGQ + i as usize) as u32,
                1,
                8,
                &mut t,
                VK_QUERY_RESULT_64_BIT,
            );
            s.sh[j][i as usize].store(if r != VK_SUCCESS { 0 } else { t[0] }, SeqCst);
        }
        s.sh_use[j].store(use_, SeqCst);
        s.nq.store(0, Relaxed);
    }

    /// `sh_get`: a report's GPU time. The slot's saved results first, then the query itself only while the
    /// slot has not been reused, then the saved ones again. `qi` is the query's index, as the C's `v - 1`.
    pub fn get(&self, qi: u32, use_: u32, drv: &mut dyn Driver) -> Option<u64> {
        if use_ == 0 {
            return None; // a use of 0 is never a valid use: it would match a slot never used
        }
        let slot = Self::slot_of(qi);
        if slot >= NSLOT {
            return None;
        }
        let s = &self.slots[slot];
        let idx = (qi % SEGQ as u32) as usize;
        for j in 0..SHN {
            if s.sh_use[j].load(SeqCst) == use_ {
                return Some(s.sh[j][idx].load(SeqCst));
            }
        }
        if s.use_.load(SeqCst) != use_ || self.pool.load(SeqCst) == 0 {
            return None;
        }
        let mut t = [0u64; 1];
        if drv.get_query_pool_results(self.pool_of(), qi, 1, 8, &mut t, VK_QUERY_RESULT_64_BIT) != VK_SUCCESS {
            return None;
        }
        for j in 0..SHN {
            if s.sh_use[j].load(SeqCst) == use_ {
                return Some(s.sh[j][idx].load(SeqCst)); // reused meanwhile
            }
        }
        Some(t[0])
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Mock;
    use super::*;

    fn seg() -> (Segments, Mock) {
        let mut m = Mock::new();
        let s = Segments::new();
        s.set_pool(VkQueryPool(3), 2.5);
        (s, m)
    }

    #[test]
    fn a_query_is_taken_as_its_index_and_counts_the_slot() {
        let (s, mut m) = seg();
        s.begin_slot(2);
        assert_eq!(s.sq_n.load(Relaxed), 0);
        // the index itself, not the index plus one: post::run reads it with get, which the C gives v - 1
        assert_eq!(s.take_query(), Some(2 * SEGQ as u32));
        assert_eq!(s.take_query(), Some(2 * SEGQ as u32 + 1));
        assert_eq!(s.sq_n.load(Relaxed), 2);
        // the slot's count is stored after the number is taken
        assert_eq!(s.slots[2].nq.load(Relaxed), 2);
        let _ = &mut m;
    }

    #[test]
    fn a_full_slot_range_takes_no_more() {
        let (s, _m) = seg();
        s.begin_slot(0);
        for i in 0..SEGQ {
            assert_eq!(s.take_query(), Some(i as u32));
        }
        assert_eq!(s.take_query(), None);
    }

    #[test]
    fn a_saved_use_is_read_back_and_a_new_one_is_not() {
        let (s, mut m) = seg();
        s.begin_slot(1);
        let use_ = s.slots[1].use_.load(SeqCst);
        s.take_query();
        s.take_query();
        m.set(SEGQ as u32, 111, true);
        m.set(SEGQ as u32 + 1, 222, true);
        s.save(1, &mut m);
        assert_eq!(s.slots[1].nq.load(Relaxed), 0);
        // the saved results, at the use they were saved at
        assert_eq!(s.get(SEGQ as u32, use_, &mut m), Some(111));
        assert_eq!(s.get(SEGQ as u32 + 1, use_, &mut m), Some(222));
        // a use of another slot, or of none, reads nothing
        assert_eq!(s.get(SEGQ as u32, use_ + 1, &mut m), None);
        assert_eq!(s.get(SEGQ as u32, 0, &mut m), None);
    }

    #[test]
    fn a_query_is_read_only_while_its_slot_has_not_been_reused() {
        let (s, mut m) = seg();
        s.begin_slot(0);
        let use_ = s.slots[0].use_.load(SeqCst);
        s.take_query();
        m.set(0, 77, true);
        // the slot has not been used again: the query itself is read
        assert_eq!(s.get(0, use_, &mut m), Some(77));
        // once it has, and nothing was saved at that use, there is nothing to read
        s.begin_slot(0);
        assert_eq!(s.get(0, use_, &mut m), None);
    }

    #[test]
    fn a_saved_result_that_was_not_ready_is_zero() {
        let (s, mut m) = seg();
        s.begin_slot(0);
        let use_ = s.slots[0].use_.load(SeqCst);
        s.take_query();
        m.not_ready = true;
        s.save(0, &mut m);
        assert_eq!(s.get(0, use_, &mut m), Some(0));
    }

    #[test]
    fn a_slot_that_was_never_used_saves_nothing() {
        let (s, mut m) = seg();
        s.save(0, &mut m); // use 0: never a valid use
        assert!(m.resets.is_empty());
        assert_eq!(s.slots[0].sh_use[0].load(SeqCst), 0);
    }

    #[test]
    fn the_stamps_go_off_for_good_when_the_pool_could_not_be_made() {
        let (s, _m) = seg();
        assert!(s.on());
        s.off();
        assert!(!s.on());
        assert!(!s.on());
    }

    #[test]
    fn the_stamps_are_on_for_this_game_and_decided_once() {
        let s = Segments::new();
        assert!(s.on());
        assert!(s.on());
    }
}
