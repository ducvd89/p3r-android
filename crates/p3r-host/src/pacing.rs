//! Frame cap arithmetic: which rates a limit in the game's memory can hold, what is written there, and the
//! frame limiter's schedule.

/// The caps offered, frames a second; a mask of them has bit i for the i-th.
pub const RATES: [i32; 6] = [15, 20, 30, 40, 45, 60];

/// A cap the host accepts: 0 (the game's own) or one of `RATES`.
pub fn valid(cap: i32) -> bool {
    cap == 0 || RATES.contains(&cap)
}

/// Unreal's two limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `t.MaxFPS`, a float: any rate.
    MaxFps,
    /// `rhi.SyncInterval`, vsyncs of the 60 Hz tick per frame: only rates that divide 60.
    SyncInterval,
}

pub fn holds(kind: Kind, cap: i32) -> bool {
    kind == Kind::MaxFps || (cap > 0 && 60 % cap == 0)
}

/// Which rates any of the limits holds.
pub fn rates_mask(kinds: &[Kind]) -> i32 {
    RATES.iter().enumerate().filter(|&(_, &r)| kinds.iter().any(|&k| holds(k, r))).map(|(i, _)| 1 << i).sum()
}

/// At a cap that is not whole vsyncs (40, 45) the interval is set to 1 so that the frame rate limit sets
/// the pace; left at the game's 2 it would hold 30.
pub fn free_interval(cap: i32, kind: Kind, all: &[Kind]) -> bool {
    cap > 0 && 60 % cap != 0 && kind == Kind::SyncInterval && all.contains(&Kind::MaxFps)
}

/// The word to write over `current` at a cap; None when there is nothing to write: already there, or the
/// game has not set it yet (t.MaxFPS is 0 until its config is read).
pub fn wanted(kind: Kind, cap: i32, current: u32) -> Option<u32> {
    let want = match kind {
        Kind::MaxFps => {
            if !(10.0..=120.0).contains(&f32::from_bits(current)) {
                return None;
            }
            (cap as f32).to_bits()
        }
        Kind::SyncInterval => {
            if !(1..=4).contains(&current) {
                return None;
            }
            (60 / cap) as u32
        }
    };
    (want != current).then_some(want)
}

/// The limiter's schedule. `next` is the deadline of the coming frame (0: none yet). Returns when to sleep
/// to (0: not at all) and moves `next` on by one period.
pub fn pace(next: &mut u64, mut now: u64, period: u64) -> u64 {
    let mut wake = 0;
    // a deadline more than a period ahead is left over from a longer period: kept, the frames would never
    // reach it again and the limit would be lost
    if *next > now + period {
        *next = now + period;
    }
    if *next > now {
        wake = *next;
        now = *next;
    }
    // keep the phase through small lateness, start again after a long frame
    let keep = *next > now || (*next != 0 && now - *next < period / 2);
    *next = if keep { *next } else { now } + period;
    wake
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: [Kind; 2] = [Kind::MaxFps, Kind::SyncInterval];

    #[test]
    fn rates_each_limit_holds() {
        assert_eq!(rates_mask(&BOTH), 0b11_1111);
        assert_eq!(rates_mask(&[Kind::SyncInterval]), 0b10_0111);
        assert_eq!(rates_mask(&[]), 0);
        assert!(valid(0) && valid(45) && !valid(50) && !valid(-1));
    }

    #[test]
    fn the_interval_is_freed_only_where_a_rate_limit_holds() {
        for cap in RATES {
            assert_eq!(free_interval(cap, Kind::SyncInterval, &BOTH), cap == 40 || cap == 45);
            assert!(!free_interval(cap, Kind::SyncInterval, &[Kind::SyncInterval]));
            assert!(!free_interval(cap, Kind::MaxFps, &BOTH));
        }
        assert!(!free_interval(0, Kind::SyncInterval, &BOTH));
    }

    #[test]
    fn what_is_written() {
        let f = |x: f32| x.to_bits();
        assert_eq!(wanted(Kind::MaxFps, 60, f(30.0)), Some(f(60.0)));
        assert_eq!(wanted(Kind::MaxFps, 60, f(60.0)), None);
        assert_eq!(wanted(Kind::MaxFps, 60, f(0.0)), None);
        assert_eq!(wanted(Kind::MaxFps, 60, f(f32::NAN)), None);
        assert_eq!(wanted(Kind::SyncInterval, 60, 2), Some(1));
        assert_eq!(wanted(Kind::SyncInterval, 15, 2), Some(4));
        assert_eq!(wanted(Kind::SyncInterval, 40, 2), Some(1));
        assert_eq!(wanted(Kind::SyncInterval, 30, 2), None);
        assert_eq!(wanted(Kind::SyncInterval, 30, 0), None);
        assert_eq!(wanted(Kind::SyncInterval, 30, 9), None);
    }

    #[test]
    fn the_schedule_holds_the_rate() {
        let period = 25_000_000u64;
        let (mut next, mut now, mut waited) = (0, 1_000_000_000u64, 0);
        let start = now;
        for i in 0..400 {
            // frames of 10 to 26 ms of work
            now += 10_000_000 + (i % 5) * 4_000_000;
            let wake = pace(&mut next, now, period);
            if wake != 0 {
                assert!(wake > now && wake <= now + period);
                (waited, now) = (waited + 1, wake);
            }
        }
        assert!(waited > 300);
        let average = (now - start) / 400;
        assert!(average.abs_diff(period) < 600_000, "{average}");
    }

    #[test]
    fn a_shorter_period_is_taken_at_once() {
        let mut next = 0;
        pace(&mut next, 100, 33_000);
        next += 33_000;
        let wake = pace(&mut next, 200, 16_000);
        assert_eq!((wake, next), (16_200, 32_200));
        // a long frame starts a new schedule
        assert_eq!(pace(&mut next, 1_000_000, 16_000), 0);
        assert_eq!(next, 1_016_000);
    }
}
