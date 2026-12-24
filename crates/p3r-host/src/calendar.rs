//! nn::time's calendar forms over the host's C library, and the custom clock's text.

use std::ffi::CStr;

/// `nn::time::CalendarTime`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct CalendarTime {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: i8,
    pub minute: i8,
    pub second: i8,
    pub pad: i8,
}

/// `nn::time::CalendarAdditionalInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct AdditionalInfo {
    pub weekday: u32,
    pub yearday: u32,
    pub zone: [u8; 8],
    pub dst: u32,
    pub offset: i32,
}

fn empty_tm() -> libc::tm {
    // SAFETY: a plain C struct for which all zeros is a value.
    unsafe { std::mem::zeroed() }
}

/// The local calendar of an instant in the host's time zone.
pub fn to_calendar(t: i64) -> (CalendarTime, AdditionalInfo) {
    let mut tm = empty_tm();
    let t = t as libc::time_t;
    // SAFETY: in and out parameters.
    unsafe { libc::localtime_r(&t, &mut tm) };
    let ct = CalendarTime {
        year: (tm.tm_year + 1900) as i16,
        month: (tm.tm_mon + 1) as i8,
        day: tm.tm_mday as i8,
        hour: tm.tm_hour as i8,
        minute: tm.tm_min as i8,
        second: tm.tm_sec as i8,
        pad: 0,
    };
    let mut zone = [0u8; 8];
    // SAFETY: tm_zone is NULL or a NUL-terminated name the C library keeps.
    let name = if tm.tm_zone.is_null() { &b"UTC"[..] } else { unsafe { CStr::from_ptr(tm.tm_zone) }.to_bytes() };
    let n = name.len().min(zone.len() - 1);
    zone[..n].copy_from_slice(&name[..n]);
    let ai = AdditionalInfo {
        weekday: tm.tm_wday as u32,
        yearday: tm.tm_yday as u32,
        zone,
        dst: u32::from(tm.tm_isdst > 0),
        offset: tm.tm_gmtoff as i32,
    };
    (ct, ai)
}

fn tm_of(c: &CalendarTime) -> libc::tm {
    let mut tm = empty_tm();
    tm.tm_year = i32::from(c.year) - 1900;
    tm.tm_mon = i32::from(c.month) - 1;
    tm.tm_mday = i32::from(c.day);
    tm.tm_hour = i32::from(c.hour);
    tm.tm_min = i32::from(c.minute);
    tm.tm_sec = i32::from(c.second);
    tm
}

/// The instant of a local calendar time. Around a clock change one local time is 0 or 2 instants; the C
/// library picks one.
pub fn from_local(c: &CalendarTime) -> i64 {
    let mut tm = tm_of(c);
    tm.tm_isdst = -1;
    // SAFETY: an in-out parameter.
    unsafe { libc::mktime(&mut tm) as i64 }
}

pub fn from_utc(c: &CalendarTime) -> i64 {
    let mut tm = tm_of(c);
    // SAFETY: an in-out parameter.
    unsafe { libc::timegm(&mut tm) as i64 }
}

/// `YYYY-MM-DDTHH:MM[:SS]`, read as `sscanf("%d-%d-%dT%d:%d:%d")` does: at least up to the minutes.
pub fn parse_custom(s: &str) -> Option<[i32; 6]> {
    let mut v = [0i32; 6];
    let mut rest = s;
    for (i, sep) in ["", "-", "-", "T", ":", ":"].iter().enumerate() {
        let number = rest.strip_prefix(sep).and_then(|r| {
            let r = r.trim_start();
            let digits = r.strip_prefix(['-', '+']).unwrap_or(r);
            let n = digits.bytes().take_while(u8::is_ascii_digit).count();
            let len = r.len() - digits.len() + n;
            (n > 0).then(|| (r[..len].parse::<i32>().ok(), &r[len..]))
        });
        match number {
            Some((Some(x), r)) => (v[i], rest) = (x, r),
            _ if i >= 5 => break,
            _ => return None,
        }
    }
    Some(v)
}

/// The instant a custom time names: its fields read in the host's zone, as "set the time" means them.
pub fn custom_start([year, month, day, hour, minute, second]: [i32; 6]) -> i64 {
    let mut tm = empty_tm();
    (tm.tm_year, tm.tm_mon, tm.tm_mday) = (year - 1900, month - 1, day);
    (tm.tm_hour, tm.tm_min, tm.tm_sec) = (hour, minute, second);
    // timegm reads the fields as UTC; the zone's offset at that instant moves them back
    // SAFETY: in and out parameters.
    unsafe {
        let t = libc::timegm(&mut tm);
        let mut local = empty_tm();
        if libc::localtime_r(&t, &mut local).is_null() {
            return t as i64;
        }
        (t - local.tm_gmtoff as libc::time_t) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::days;

    unsafe extern "C" {
        fn tzset();
    }

    /// One test: TZ belongs to the whole process.
    #[test]
    fn conversions_and_time_zones_over_many_years() {
        for zone in ["UTC0", "Asia/Ho_Chi_Minh", "America/New_York", "Australia/Lord_Howe", "Asia/Kathmandu"] {
            // SAFETY: no other test reads the time zone.
            unsafe {
                std::env::set_var("TZ", zone);
                tzset();
            }
            // 1971 to 2099, a step that walks through every hour of the day
            for t in (31_536_000i64..4_070_000_000).step_by(1_000_003) {
                let (c, ai) = to_calendar(t);
                let local = t + i64::from(ai.offset);
                let day = local.div_euclid(86_400);
                assert_eq!(days::to_month_day(day), (c.month as u32, c.day as u32), "{zone} {t}");
                assert_eq!(days::weekday(day), ai.weekday);
                assert_eq!(u32::from(c.year as u16), {
                    let first = days::from_civil(i32::from(c.year), 1, 1);
                    assert_eq!(day - first, i64::from(ai.yearday));
                    c.year as u32
                });
                assert_eq!(i64::from(c.hour) * 3600 + i64::from(c.minute) * 60 + i64::from(c.second), local.rem_euclid(86_400));
                assert_eq!(from_utc(&c), local, "{zone} {t}");
                // the way back gives an instant with the same calendar (two instants where clocks go back)
                assert_eq!(to_calendar(from_local(&c)).0, c, "{zone} {t}");
                let back = custom_start([c.year.into(), c.month.into(), c.day.into(), c.hour.into(), c.minute.into(), c.second.into()]);
                assert!((back - t).abs() <= 3600, "{zone} {t} {back}");
            }
        }
        // SAFETY: as above.
        unsafe {
            std::env::set_var("TZ", "Asia/Ho_Chi_Minh");
            tzset();
        }
        let (c, ai) = to_calendar(0);
        assert_eq!((c.year, c.month, c.day, c.hour), (1970, 1, 1, ai.offset.div_euclid(3600) as i8));
        assert_eq!(ai.zone[7], 0);
        assert_eq!(custom_start([2009, 4, 1, 7, 0, 0]), days::from_civil(2009, 4, 1) * 86_400);
    }

    #[test]
    fn custom_times_read_as_sscanf_does() {
        assert_eq!(parse_custom("2026-12-22T23:05"), Some([2026, 12, 22, 23, 5, 0]));
        assert_eq!(parse_custom("2026-12-22T23:05:09"), Some([2026, 12, 22, 23, 5, 9]));
        assert_eq!(parse_custom("2026-1-2T3:4:5 more"), Some([2026, 1, 2, 3, 4, 5]));
        assert_eq!(parse_custom("2026-12-22T23"), None);
        assert_eq!(parse_custom("2026-12-22 23:05"), None);
        assert_eq!(parse_custom(""), None);
    }

    #[test]
    fn the_layouts_are_horizons() {
        assert_eq!(size_of::<CalendarTime>(), 8);
        assert_eq!(size_of::<AdditionalInfo>(), 24);
    }
}
