//! The present pacer, pure.
//!
//! Semantics as vsync: the present slot is the previous present's slot plus the period. Early, or exactly
//! on time, wait until the slot and keep the phase; late by less than one period, present at once and keep
//! the original phase; behind by one period or more (a stutter), restart the cadence from the current time
//! so no burst of presents catches up. A period of 0 is no wait, and the slot follows the current time.

/// The pacer's one field: the next present's slot, 0 when it is not set yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pacer {
    pub target: u64,
}

impl Pacer {
    /// The ns to wait (0: present at once), and the new target.
    pub fn step(&mut self, now: u64, period: u64) -> u64 {
        if period == 0 || self.target == 0 {
            self.target = now;
            return 0;
        }
        let next = self.target.wrapping_add(period);
        if now <= next {
            self.target = next;
            return next - now;
        }
        // Late by less than one period keeps the phase; a stutter restarts it from now.
        self.target = if now - next < period { next } else { now };
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The C's three cases, written out again.
    fn model(p: &mut Pacer, now: u64, period: u64) -> u64 {
        if period == 0 || p.target == 0 {
            p.target = now;
            return 0;
        }
        let next = p.target.wrapping_add(period);
        if now <= next {
            p.target = next;
            return next.wrapping_sub(now);
        }
        p.target = if now.wrapping_sub(next) < period { next } else { now };
        0
    }

    #[test]
    fn the_pacer_agrees_with_the_model_over_twenty_thousand_steps() {
        // A fixed-seed splitmix64, so the run is the same every time.
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut a = Pacer::default();
        let mut b = Pacer::default();
        let mut now = 1_000_000u64;
        for i in 0..20_000u32 {
            // Mostly on time, sometimes early, sometimes a stutter of several periods.
            let period = if i % 50 == 0 { 0 } else { 16_666_666 + next() % 1_000_000 };
            now += match i % 7 {
                0 => period + next() % (period + 1),
                1 => period * (2 + next() % 5),
                2 => next() % period.max(1),
                _ => period / 2,
            };
            let wa = a.step(now, period);
            let wb = model(&mut b, now, period);
            assert_eq!(wa, wb, "step {i} at {now} with period {period}");
            assert_eq!(a, b, "target after step {i}");
        }
    }

    #[test]
    fn no_period_and_no_target_wait_nothing_and_take_the_current_time() {
        let mut p = Pacer::default();
        assert_eq!(p.step(500, 0), 0);
        assert_eq!(p.target, 500);
        // A target of 0 is "not set yet", whatever the period.
        p.target = 0;
        assert_eq!(p.step(900, 1_000), 0);
        assert_eq!(p.target, 900);
    }

    #[test]
    fn on_time_waits_until_the_slot_and_keeps_the_phase() {
        let mut p = Pacer { target: 1_000 };
        assert_eq!(p.step(1_000, 500), 500);
        assert_eq!(p.target, 1_500);
        // Exactly on the slot waits nothing and moves on by one period.
        assert_eq!(p.step(1_500, 500), 500);
        assert_eq!(p.target, 2_000);
    }

    #[test]
    fn late_by_less_than_a_period_keeps_the_phase_and_waits_nothing() {
        let mut p = Pacer { target: 1_000 };
        // Past the slot by 100 of a 500 period: present at once, and the phase is kept.
        assert_eq!(p.step(1_600, 500), 0);
        assert_eq!(p.target, 1_500);
        // The next one is then measured from the old slot, not from now.
        assert_eq!(p.step(1_500, 500), 500);
    }

    #[test]
    fn a_stutter_restarts_the_cadence_from_now() {
        let mut p = Pacer { target: 1_000 };
        // Late by exactly one period: behind by one period or more.
        assert_eq!(p.step(1_500, 500), 0);
        assert_eq!(p.target, 1_500);
        assert_eq!(p.step(1_600, 500), 400);
        assert_eq!(p.target, 2_000);
    }

    #[test]
    fn the_target_wraps_as_the_c_unsigned_arithmetic_does() {
        let mut p = Pacer { target: u64::MAX - 100 };
        // next wraps to 100 - 100 + period; now is past it, so the cadence restarts.
        assert_eq!(p.step(u64::MAX - 50, 200), 0);
        assert_eq!(p.target, u64::MAX - 50);
    }
}