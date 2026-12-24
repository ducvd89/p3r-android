//! The background pipeline compiles' gate (`vka_psogate.h`).
//!
//! Three kinds of thread compile pipelines off the frame path: the asynchronous threads (a pipeline a
//! draw is waiting for), the optimizer (the optimized twin of a pipeline that already draws) and the
//! prewarm threads. They shared one mutex at a time whatever the phone's memory, so a frame's pipeline
//! queued behind hundreds of prewarm keys. The gate instead admits as many compiles as the phone's
//! memory allows, serves the frame's first, and lets a shader known to compile long run alone.

/// A build this long makes its shader a long compile (the `.heavy` list).
pub const HEAVY_MS: u64 = 1000;
/// `DM_VK_PSO_SLOTS` default: compiles at once at most.
pub const CAP: i32 = 4;
/// ... and the most it may ask for.
pub const CAP_MAX: i32 = 8;
/// MemAvailable under which only one compile runs (the share the game and the system keep).
pub const MEM_FREE_MB: u64 = 2048;
/// ... and above it one more for each of these (a compile's share of the driver's memory).
pub const MEM_PER_MB: u64 = 512;
/// The memory maps' budget, where compaction starts.
pub const MAPS_BUDGET_PCT: i64 = 75;
/// ... and the maps one more compile may take below it.
pub const MAPS_PER: i64 = 10000;
/// How long the oldest job waits before it takes turns with the cheapest.
pub const FAIR_MS: u64 = 2000;
pub const FAIR_NS: u64 = FAIR_MS * 1_000_000;

/// Compiles that may run at once: at least 1 (the frame's pipelines must go on), at most `cap`.
/// `avail_mb` 0: MemAvailable not known; `maps_max` <= 0 or `maps` < 0: the maps not known, that
/// bound is not applied.
pub fn slots(avail_mb: u64, maps: i64, maps_max: i64, cap: i32) -> i32 {
    let cap = cap.clamp(1, CAP_MAX);
    let mut n = cap;
    if avail_mb != 0 {
        let m = if avail_mb <= MEM_FREE_MB {
            1
        } else {
            1 + ((avail_mb - MEM_FREE_MB) / MEM_PER_MB) as i32
        };
        if m < n {
            n = m;
        }
    }
    if maps_max > 0 && maps >= 0 {
        let room = maps_max * MAPS_BUDGET_PCT / 100 - maps;
        let m = if room <= 0 { 1 } else { 1 + room / MAPS_PER };
        if (m as i32) < n {
            n = m as i32;
        }
    }
    if n < 1 {
        1
    } else {
        n
    }
}

/// `DM_VK_PSO_SLOTS`'s default by driver: one on Turnip, where more lost the device, four elsewhere.
pub fn cap_default(turnip: bool) -> i32 {
    if turnip {
        1
    } else {
        CAP
    }
}

/// The asynchronous threads' queue: which job a thread takes next. A thread takes the job of least
/// predicted cost, except that the oldest job takes its turn once it has waited `fair_ns` and the
/// cheapest picks have had at least as much compile time as the oldest ones (`credit`).
pub fn take_oldest(wait_ns: u64, fair_ns: u64, credit: i64) -> bool {
    wait_ns >= fair_ns && credit >= 0
}

/// The gate's state, under the caller's lock: compiles running, how many of them are of a known long
/// shader, and the threads waiting (not counting the one asking).
#[derive(Clone, Copy, Default)]
pub struct State {
    pub busy: i32,
    pub heavy_busy: i32,
    pub frame_wait: i32,
    pub frame_heavy_wait: i32,
    pub spec_wait: i32,
    pub spec_heavy_wait: i32,
}

/// Whether a thread may start its compile now. `frame`: a pipeline a draw waits for; `heavy`: its
/// shader is known to compile long.
///  - a known long compile runs alone: none starts beside it, and it starts only once the others are
///    done; no new compile starts while one of the frame's waits for that;
///  - a frame compile starts while a slot is free;
///  - a speculative one only while no frame compile waits and no long one waits to run alone.
impl State {
    pub fn may_enter(&self, slots: i32, frame: bool, heavy: bool) -> bool {
        let slots = if slots < 1 { 1 } else { slots };
        if self.heavy_busy > 0 {
            return false;
        }
        if !frame && (self.frame_wait > 0 || self.frame_heavy_wait > 0) {
            return false;
        }
        if heavy {
            return self.busy == 0;
        }
        if self.frame_heavy_wait > 0 {
            return false;
        }
        if !frame && self.spec_heavy_wait > 0 {
            return false;
        }
        self.busy < slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_follow_memory_and_maps() {
        // No memory or maps known: the cap, at most CAP_MAX.
        assert_eq!(slots(0, -1, 0, 4), 4);
        assert_eq!(slots(0, -1, 0, 0), 1);
        assert_eq!(slots(0, -1, 0, 99), CAP_MAX);
        // Memory: one under the free share, one more per share above it.
        assert_eq!(slots(1, -1, 0, 4), 1);
        assert_eq!(slots(MEM_FREE_MB, -1, 0, 4), 1);
        assert_eq!(slots(MEM_FREE_MB + MEM_PER_MB, -1, 0, 4), 2);
        assert_eq!(slots(MEM_FREE_MB + 3 * MEM_PER_MB, -1, 0, 4), 4);
        assert_eq!(slots(MEM_FREE_MB + 3 * MEM_PER_MB, -1, 0, 8), 4);
        // Maps: one below the budget, one more per budget's worth of room.
        assert_eq!(slots(0, 60_000, 65_530, 4), 1);
        assert_eq!(slots(0, 40_000, 65_530, 4), 1);
        assert_eq!(slots(0, 39_000, 65_530, 4), 2);
        assert_eq!(slots(0, 0, 65_530, 4), 4);
        // The lesser of the two.
        assert_eq!(slots(MEM_FREE_MB + MEM_PER_MB, 39_000, 65_530, 4), 2);
        // Never none.
        assert_eq!(slots(0, i64::MAX, 65_530, 4), 1);
    }

    #[test]
    fn cap_default_is_one_on_turnip() {
        assert_eq!(cap_default(true), 1);
        assert_eq!(cap_default(false), CAP);
    }

    #[test]
    fn the_oldest_job_takes_its_turn_on_credit() {
        assert!(!take_oldest(0, FAIR_NS, 0));
        assert!(!take_oldest(FAIR_NS - 1, FAIR_NS, 100));
        assert!(take_oldest(FAIR_NS, FAIR_NS, 0));
        assert!(take_oldest(FAIR_NS + 1, FAIR_NS, 5));
        assert!(!take_oldest(FAIR_NS, FAIR_NS, -1));
    }

    #[test]
    fn a_long_compile_runs_alone() {
        let s = State { busy: 1, ..Default::default() };
        assert!(!s.may_enter(4, false, true));
        assert!(!s.may_enter(4, true, true));
        let s = State { busy: 0, heavy_busy: 1, ..Default::default() };
        assert!(!s.may_enter(4, false, false));
        assert!(!s.may_enter(4, true, true));
        let s = State::default();
        assert!(s.may_enter(4, true, true));
        assert!(s.may_enter(0, true, false));
    }

    #[test]
    fn the_frames_compiles_go_first() {
        let s = State { frame_wait: 1, ..Default::default() };
        assert!(!s.may_enter(4, false, false));
        assert!(s.may_enter(4, true, false));
        let s = State { frame_heavy_wait: 1, ..Default::default() };
        assert!(!s.may_enter(4, false, false));
        assert!(!s.may_enter(4, false, true));
        // Draining for the frame's long one holds every new compile, the frame's too.
        assert!(!s.may_enter(4, true, false));
        let s = State { spec_heavy_wait: 1, ..Default::default() };
        assert!(!s.may_enter(4, false, false));
        assert!(s.may_enter(4, true, false));
    }

    #[test]
    fn a_slot_is_free_before_one_takes_it() {
        let s = State { busy: 3, ..Default::default() };
        assert!(s.may_enter(4, true, false));
        assert!(!s.may_enter(3, true, false));
        assert!(!s.may_enter(0, true, false));
        assert!(State::default().may_enter(1, true, false));
        // A slot of none is still one.
        assert!(State::default().may_enter(0, true, false));
    }
}
