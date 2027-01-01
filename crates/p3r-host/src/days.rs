//! The in-game calendar: days as the game counts them, against the real calendar.

/// Days from 1970-01-01 to the date (H. Hinnant's days_from_civil).
pub const fn from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - (m <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The month and day of a day counted from 1970-01-01.
pub const fn to_month_day(z: i64) -> (u32, u32) {
    let z = z + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (m as u32, d as u32)
}

/// 0 Sunday to 6 Saturday; 1970-01-01 was a Thursday.
pub const fn weekday(z: i64) -> u32 {
    (z + 4).rem_euclid(7) as u32
}

pub fn read_u32(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(p[at..at + 4].try_into().unwrap())
}

/// The game's date object: `{u32 days since the calendar's first day, u32 month, u32 day, u8 weekday}`.
/// Its month and day when all four fields agree with the real calendar counted from `epoch`.
pub fn agrees(epoch: i64, p: &[u8]) -> Option<(u32, u32)> {
    let (n, m, d, w) = (read_u32(p, 0), read_u32(p, 4), read_u32(p, 8), u32::from(p[12]));
    if n > 800 {
        return None;
    }
    let z = epoch + i64::from(n);
    (to_month_day(z) == (m, d) && weekday(z) == w).then_some((m, d))
}

/// Where the two words `mark` stand in the first `end` bytes of `b`, at multiples of 4. Memory without the
/// first word is passed 64 bytes at a time: a search goes through gigabytes.
pub fn marks(b: &[u8], end: usize, mark: [u32; 2]) -> Vec<usize> {
    let word = |w: &[u8]| u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
    let mut out = Vec::new();
    for (i, block) in b[..end.min(b.len())].chunks(64).enumerate() {
        if !block.chunks_exact(4).fold(false, |any, w| any | (word(w) == mark[0])) {
            continue;
        }
        for o in (i * 64..i * 64 + block.len()).step_by(4) {
            if b.len() >= o + 8 && read_u32(b, o) == mark[0] && read_u32(b, o + 4) == mark[1] {
                out.push(o);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_found_across_blocks_and_up_to_the_end() {
        let mut b = vec![0u8; 256];
        let mut put = |o: usize, v: [u32; 2]| {
            b[o..o + 4].copy_from_slice(&v[0].to_le_bytes());
            b[o + 4..o + 8].copy_from_slice(&v[1].to_le_bytes());
        };
        for o in [0, 60, 132, 200] {
            put(o, [7, 9]);
        }
        put(100, [7, 8]);
        assert_eq!(marks(&b, 200, [7, 9]), [0, 60, 132]);
        assert_eq!(marks(&b, 256, [7, 9]), [0, 60, 132, 200]);
        assert_eq!(marks(&b[..204], 256, [7, 9]), [0, 60, 132]);
    }

    #[test]
    fn dates_go_both_ways() {
        assert_eq!(from_civil(1970, 1, 1), 0);
        assert_eq!(from_civil(2000, 3, 1), 11_017);
        for z in -200_000..200_000 {
            let (m, d) = to_month_day(z);
            assert!((1..=12).contains(&m) && (1..=31).contains(&d));
        }
        let first = from_civil(2009, 4, 1);
        assert_eq!(to_month_day(first + 336), (3, 3));
    }

    #[test]
    fn the_hud_object_seen_on_the_thor_agrees() {
        let epoch = from_civil(2009, 4, 1);
        let mut o = [0u8; 16];
        // 8, 4, 9, 4: Thursday 9 April
        (o[0], o[4], o[8], o[12]) = (8, 4, 9, 4);
        assert_eq!(agrees(epoch, &o), Some((4, 9)));
        o[12] = 5;
        assert_eq!(agrees(epoch, &o), None);
        (o[12], o[8]) = (4, 10);
        assert_eq!(agrees(epoch, &o), None);
        o = [0; 16];
        assert_eq!(agrees(epoch, &o), None);
    }
}
