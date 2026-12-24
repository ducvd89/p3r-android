//! nn::time: the console asks its time service; the host reads its own clocks and time zone.

use crate::calendar::{self, AdditionalInfo, CalendarTime};
use crate::clock::guest_ns;
use crate::env;
use crate::hle::{NnResult, RES_OK};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

unsafe extern "C" {
    // bionic
    fn localtime(t: *const libc::time_t) -> *mut libc::tm;
}

/// The steady clock's source ID. Saves hold time points with it: a span between two sources is unknown.
const STEADY_SOURCE: [u8; 16] = *b"dmhost-steady-02";

fn clock_ns(id: libc::clockid_t) -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

/// The real time of the run's first reading, carried on by the clock that counts sleep. So it never goes
/// back within a run, as the console's steady clock does not, whatever sets the phone's clock meanwhile.
fn host_ns() -> i64 {
    static ANCHOR: OnceLock<(i64, i64)> = OnceLock::new();
    let &(real, boot) = ANCHOR.get_or_init(|| (clock_ns(libc::CLOCK_REALTIME), clock_ns(libc::CLOCK_BOOTTIME)));
    real + (clock_ns(libc::CLOCK_BOOTTIME) - boot)
}

/// What a custom time (the launcher's "Time of day", `DM_TIME`) adds to the host's clock.
fn custom_offset() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let now = host_ns() / 1_000_000_000;
        let Some(t) = env::non_empty("DM_TIME") else { return 0 };
        let Some(fields) = calendar::parse_custom(&t) else {
            crate::log!("[RED] DM_TIME={t}: want YYYY-MM-DDTHH:MM[:SS]");
            return 0;
        };
        let start = calendar::custom_start(fields);
        crate::log!("DM_TIME={t}: the user clock starts there and advances (epoch {start}, local time)");
        start - now
    })
}

/// A steady clock time point: seconds and the source ID.
#[repr(C)]
#[derive(Clone, Copy)]
struct TimePoint {
    seconds: i64,
    source: [u8; 16],
}

/// The user time (seconds, nanoseconds) and the steady time point of one reading, so that the two never
/// fall in different seconds.
fn now() -> (i64, i64, TimePoint) {
    let offset = custom_offset();
    let ns = host_ns();
    let s = ns / 1_000_000_000;
    (s + offset, ns % 1_000_000_000, TimePoint { seconds: s, source: STEADY_SOURCE })
}

crate::hle_force!(
    c"_ZN2nn4time10InitializeEv",
    c"the time service; the clocks are the host's",
    fn initialize() -> NnResult {
        RES_OK
    }
);

crate::hle_force!(
    c"_ZN2nn4time13IsInitializedEv",
    c"the time service is taken over, always initialized",
    fn is_initialized() -> i32 {
        1
    }
);

crate::hle_force!(
    c"_ZN2nn4time38GetStandardSteadyClockCurrentTimePointEPNS0_20SteadyClockTimePointE",
    c"steady clock: the host's real time in seconds, one fixed source",
    fn steady_time_point(out: *mut TimePoint) -> NnResult {
        // SAFETY: the guest's out parameter.
        unsafe { out.write_unaligned(now().2) };
        RES_OK
    }
);

crate::hle_force!(
    c"_ZN2nn4time23StandardUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE",
    c"user clock: the host's time",
    fn user_current_time(out: *mut i64) -> NnResult {
        // SAFETY: the guest's out parameter.
        unsafe { out.write_unaligned(now().0) };
        RES_OK
    }
);

crate::hle_force!(
    c"_ZN2nn4time23StandardUserSystemClock3nowEv",
    c"user clock: the host's time",
    fn user_now() -> i64 {
        now().0
    }
);

fn timespec(out: *mut i64) -> i32 {
    let (s, ns, _) = now();
    // SAFETY: the guest's timespec.
    unsafe { out.cast::<[i64; 2]>().write_unaligned([s, ns]) };
    0
}

// The C library's real-time clock, which std::chrono::system_clock reads and throws on failure.
crate::hle_force!(
    c"_ZN2nn4time41GetStandardUserSystemClockCurrentTimespecEP8timespec",
    c"C library real-time clock from the user clock",
    fn user_timespec(out: *mut i64) -> i32 {
        timespec(out)
    }
);

crate::hle_force!(
    c"_ZN2nn4time43GetAdjustableUserSystemClockCurrentTimespecEP8timespec",
    c"C library real-time clock from the adjustable user clock",
    fn adjustable_timespec(out: *mut i64) -> i32 {
        timespec(out)
    }
);

/// `SystemClockContext`: user time = offset + a steady time point of the same source.
#[repr(C)]
#[derive(Clone, Copy)]
struct Context {
    offset: i64,
    at: TimePoint,
}

/// As on the console the context stays the same until the user clock moves against the guest's ticks by
/// more than a second (the ticks stop in sleep and while frozen): games compare it to notice a new time.
fn user_context() -> Context {
    static LAST: Mutex<Option<(Context, i64)>> = Mutex::new(None);
    // read under the lock, so an older reading never replaces a newer one
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let (user, _, at) = now();
    let drift = user - (guest_ns() / 1_000_000_000) as i64;
    match *last {
        Some((context, was)) if (drift - was).abs() <= 1 => context,
        old => {
            if let Some((_, was)) = old {
                crate::log!("time: host clock moved {:+} s against the guest ticks, new user clock context", drift - was);
            }
            let context = Context { offset: user - at.seconds, at };
            *last = Some((context, drift));
            context
        }
    }
}

crate::hle_force!(
    c"_ZN2nn4time23StandardUserSystemClock21GetSystemClockContextEPNS0_18SystemClockContextE",
    c"user clock context: the host's user clock over its steady clock",
    fn system_clock_context(out: *mut Context) -> NnResult {
        // SAFETY: the guest's out parameter.
        unsafe { out.write_unaligned(user_context()) };
        RES_OK
    }
);

fn to_calendar_time(ct: *mut CalendarTime, ai: *mut AdditionalInfo, t: *const i64) -> NnResult {
    // SAFETY: the guest's in and out parameters; the outs may be NULL.
    unsafe {
        let t = t.read_unaligned();
        let (c, a) = calendar::to_calendar(t);
        static ONCE: AtomicU32 = AtomicU32::new(0);
        if ONCE.fetch_add(1, Relaxed) == 0 {
            crate::log!(
                "ToCalendarTime: first conversion {t} → {:04}-{:02}-{:02} {:02}:{:02} (offset {} s)",
                c.year, c.month, c.day, c.hour, c.minute, a.offset
            );
        }
        if !ct.is_null() {
            ct.write_unaligned(c);
        }
        if !ai.is_null() {
            ai.write_unaligned(a);
        }
    }
    RES_OK
}

crate::hle_force!(
    c"_ZN2nn4time14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeE",
    c"time zone rules of the time service; the host's localtime",
    fn to_calendar_device(ct: *mut CalendarTime, ai: *mut AdditionalInfo, t: *const i64) -> NnResult {
        to_calendar_time(ct, ai, t)
    }
);

crate::hle_force!(
    c"_ZN2nn4time14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeERKNS0_12TimeZoneRuleE",
    c"conversion with an explicit time zone rule; the host's zone",
    fn to_calendar_rule(ct: *mut CalendarTime, ai: *mut AdditionalInfo, t: *const i64, _rule: *const c_void) -> NnResult {
        to_calendar_time(ct, ai, t)
    }
);

crate::hle_force!(
    c"_ZN2nn4time16LoadTimeZoneRuleEPNS0_12TimeZoneRuleERKNS0_12LocationNameE",
    c"time zone rule from the time service; the host converts with its own zone",
    fn load_time_zone_rule(_rule: *mut c_void, name: *const c_char) -> NnResult {
        // SAFETY: NULL or a LocationName, 36 bytes with its NUL.
        let len = if name.is_null() { 0 } else { unsafe { libc::strnlen(name, 36) } };
        let name = if len == 0 { &b"?"[..] } else { unsafe { std::slice::from_raw_parts(name.cast::<u8>(), len) } };
        crate::log!("time::LoadTimeZoneRule {} (host time zone used instead)", String::from_utf8_lossy(name));
        RES_OK
    }
);

crate::hle_force!(
    c"_ZN2nn4time18ToPosixTimeFromUtcERKNS0_12CalendarTimeE",
    c"UTC calendar to seconds",
    fn posix_from_utc(ct: *const CalendarTime) -> i64 {
        // SAFETY: the guest's CalendarTime.
        let ct = unsafe { ct.read_unaligned() };
        calendar::from_utc(&ct)
    }
);

// ---- clock snapshots ----
// 0xD0 bytes: +0x00 user clock context, +0x40 user time, +0x48 network time (0, offline), +0x90 steady
// time point, +0xcc automatic correction.

fn field<const N: usize>(s: *const u8, at: usize) -> [u8; N] {
    // SAFETY: inside the guest's 0xD0-byte snapshot.
    unsafe { s.add(at).cast::<[u8; N]>().read() }
}

fn seconds(s: *const u8, at: usize) -> i64 {
    i64::from_le_bytes(field(s, at))
}

/// Whether the steady time points at `+at` of two snapshots are of one source.
fn same_source(a: *const u8, b: *const u8, at: usize) -> bool {
    field::<16>(a, at + 8) == field::<16>(b, at + 8)
}

// Returns bool: true when the span was stored.
crate::hle_force!(
    c"_ZN2nn4time20CalculateSpanBetweenEPNS_8TimeSpanERKNS0_13ClockSnapshotES5_",
    c"span between two snapshots: their steady time points, else their network times",
    fn span_between(out: *mut i64, a: *const u8, b: *const u8) -> u32 {
        let span = if same_source(a, b, 0x90) {
            seconds(b, 0x90) - seconds(a, 0x90)
        } else if seconds(a, 0x48) != 0 && seconds(b, 0x48) != 0 {
            seconds(b, 0x48) - seconds(a, 0x48)
        } else {
            crate::log!("time: CalculateSpanBetween: two steady clocks and no network time, the span is unknown");
            return 0;
        };
        // SAFETY: the guest's TimeSpan, in nanoseconds.
        unsafe { out.write_unaligned(span.wrapping_mul(1_000_000_000)) };
        1
    }
);

// The change of the user clock's offset: a custom time set or changed. 0 across steady clock sources, or when
// both snapshots have automatic correction on.
crate::hle_force!(
    c"_ZN2nn4time48CalculateStandardUserSystemClockDifferenceByUserERKNS0_13ClockSnapshotES3_",
    c"user clock change between two snapshots",
    fn difference_by_user(a: *const u8, b: *const u8) -> i64 {
        if !same_source(a, b, 0x08) || (field::<1>(a, 0xCC) != [0] && field::<1>(b, 0xCC) != [0]) {
            return 0;
        }
        let d = seconds(b, 0).wrapping_sub(seconds(a, 0));
        if d != 0 {
            crate::log!("time: the user clock was moved {d:+} s between two snapshots");
        }
        d.wrapping_mul(1_000_000_000)
    }
);

// The SDK's own local time functions have no time zone data and always answer UTC.
crate::hle_force!(
    c"localtime",
    c"local time in the system time zone",
    fn local_time(t: *const libc::time_t) -> *mut libc::tm {
        // SAFETY: the guest's time_t; struct tm has one layout on both sides.
        unsafe { localtime(t) }
    }
);

crate::hle_force!(
    c"localtime_r",
    c"local time in the system time zone",
    fn local_time_r(t: *const libc::time_t, out: *mut libc::tm) -> *mut libc::tm {
        // SAFETY: as local_time.
        unsafe { libc::localtime_r(t, out) }
    }
);

crate::hle_force!(
    c"mktime",
    c"local calendar to seconds in the system time zone",
    fn make_time(tm: *mut libc::tm) -> i64 {
        // SAFETY: as local_time.
        unsafe { libc::mktime(tm) as i64 }
    }
);
