//! The table of reports a render condition reads (`vka_exec.c`'s `rcm_find`, `rc_note`, `rc_sub_done`).
//!
//! A report reaches memory only when its submission completes, so the replay keeps, per report address, the
//! latest report recorded there: its kind and the number of the submission that recorded it. While that
//! submission is being recorded or still on the GPU, a timestamp report's counter reads 0 and a counted
//! samples-passed report is unknown; once it is done, memory holds the answer. A report the replay writes as
//! a constant is unknown for as long as it is the latest at its address.
//!
//! An unknown condition keeps drawing: right for occlusion culling, which only saves work.

use super::Driver;
use std::collections::HashMap;

/// A timestamp report.
pub const RCK_TS: u32 = 1;
/// A counter written as a constant.
pub const RCK_CONST: u32 = 2;
/// A counted samples-passed report.
pub const RCK_OQ: u32 = 3;

/// Addresses kept at most: past it a condition on a report reads memory.
pub const RCM_MAX: usize = 1 << 20;
/// Submissions whose fences are kept, by number mod this.
const NSUBF: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ent {
    pub sub: u64,
    pub kind: u32,
}

/// The latest report per address, and the fences of the latest submissions by number.
pub struct Table {
    m: HashMap<u64, Ent>,
    n_sub: u64,
    /// A submission is being recorded: from its start to its commit.
    rec: bool,
    subf: [(u64, u64); NSUBF],
}

impl Default for Table {
    fn default() -> Self {
        Table { m: HashMap::new(), n_sub: 0, rec: false, subf: [(0, 0); NSUBF] }
    }
}

impl Table {
    /// `rcm_find`: the latest report at `a`, or none.
    pub fn find(&self, a: u64) -> Option<Ent> {
        if a == 0 {
            return None;
        }
        self.m.get(&a).copied()
    }

    /// `rc_note`: a report recorded at `a`. The table holds at most [`RCM_MAX`] addresses; past it a
    /// condition on a report at a new address reads memory.
    pub fn note(&mut self, a: u64, kind: u32) {
        if a == 0 {
            return;
        }
        if self.m.len() >= RCM_MAX && !self.m.contains_key(&a) {
            crate::vred_once!(
                "render conditions: the report table cannot grow past {} addresses: conditions on reports at new addresses read memory",
                self.m.len()
            );
            return;
        }
        self.m.insert(a, Ent { sub: self.n_sub, kind });
    }

    /// A submission's start: its number is taken and it is being recorded (`vka_rp_sub_begin`).
    pub fn sub_begin(&mut self) {
        self.n_sub += 1;
        self.rec = true;
    }

    /// A submission's commit: its fence is kept for [`Self::sub_done`] (`vka_rp_sub_commit`).
    /// A start that has not come to its command buffer yet, or never does (`g_rc_rec = 0`).
    pub fn sub_none(&mut self) {
        self.rec = false;
    }

    pub fn sub_commit(&mut self, fence: u64) {
        if self.rec {
            let k = (self.n_sub % NSUBF as u64) as usize;
            self.subf[k] = (self.n_sub, fence);
            self.rec = false;
        }
    }

    /// `rc_sub_done`: submission `s` has completed, so its reports are in memory.
    pub fn sub_done(&self, s: u64, drv: &dyn Driver) -> bool {
        if self.rec && s == self.n_sub {
            return false;
        }
        let k = (s % NSUBF as u64) as usize;
        if self.subf[k].0 == s {
            return self.subf[k].1 <= drv.done();
        }
        // 64 or more submissions old: done (a slot's fence is waited for before it is reused, and there are
        // eight slots).
        true
    }

    pub fn n_sub(&self) -> u64 {
        self.n_sub
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Mock;
    use super::*;

    #[test]
    fn a_report_is_kept_by_its_address_and_replaced() {
        let mut t = Table::default();
        t.sub_begin();
        t.note(0x1000, RCK_TS);
        assert_eq!(t.find(0x1000), Some(Ent { sub: 1, kind: RCK_TS }));
        // a second report at the same address replaces it, at the new submission
        t.sub_begin();
        t.note(0x1000, RCK_OQ);
        assert_eq!(t.find(0x1000), Some(Ent { sub: 2, kind: RCK_OQ }));
        // address 0 is never kept
        t.note(0, RCK_CONST);
        assert_eq!(t.find(0), None);
        // an address never reported is not there
        assert_eq!(t.find(0x2000), None);
    }

    #[test]
    fn a_submission_being_recorded_is_not_done_and_an_old_one_is() {
        let mut m = Mock::new();
        let mut t = Table::default();
        t.sub_begin();
        assert_eq!(t.n_sub(), 1);
        // being recorded: not done
        assert!(!t.sub_done(1, &m));
        t.sub_commit(50);
        // committed, its fence not reached: not done
        m.done_at = 49;
        assert!(!t.sub_done(1, &m));
        m.done_at = 50;
        assert!(t.sub_done(1, &m));
        // 64 or more submissions old: done, whatever its fence
        t.sub_begin();
        t.sub_commit(9);
        assert!(t.sub_done(1 + NSUBF as u64, &m));
    }

    #[test]
    fn the_table_stops_at_its_limit_and_says_so() {
        let mut t = Table::default();
        t.sub_begin();
        for i in 0..RCM_MAX {
            t.note((i as u64 + 1) * 16, RCK_CONST);
        }
        assert_eq!(t.m.len(), RCM_MAX);
        // a new address past it is not kept; one already there still is
        t.note((RCM_MAX as u64 + 1) * 16, RCK_CONST);
        assert_eq!(t.m.len(), RCM_MAX);
        t.note(16, RCK_OQ);
        assert_eq!(t.find(16), Some(Ent { sub: 1, kind: RCK_OQ }));
    }
}