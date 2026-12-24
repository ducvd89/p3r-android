//! `nn::time`: the calendar from the phone's clock and time zone; no network clock.

use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::hle_force;
use std::ffi::{c_char, c_void};

unsafe extern "C" {
    // libc
    fn tzset();
    static tzname: [*const c_char; 2];
    // hle_thread.c
    fn hle_signal_system_event(g: *mut c_void);
}

// CalendarTime {i16 year; i8 month, day, hour, minute, second}, returned in x0.
hle_force!(c"_ZN2nn4time19ToCalendarTimeInUtcERKNS0_9PosixTimeE", c"seconds to a UTC calendar", fn to_utc(seconds: *const i64) -> u64 {
    // SAFETY: the game's PosixTime; gmtime_r fills `tm`.
    let tm = unsafe {
        let t = *seconds as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&t, &mut tm);
        tm
    };
    let byte = |v: i32, at: u32| u64::from(v as u8) << at;
    u64::from((tm.tm_year + 1900) as u16) | byte(tm.tm_mon + 1, 16) | byte(tm.tm_mday, 24) | byte(tm.tm_hour, 32) | byte(tm.tm_min, 40) | byte(tm.tm_sec, 48)
});
hle_force!(c"_ZN2nn4time21GetDeviceLocationNameEPNS0_12LocationNameE", c"the phone's time zone", fn location_name(out: *mut [u8; 0x24]) -> NnResult {
    // SAFETY: tzset fills tzname with C strings; `out` is the game's LocationName.
    unsafe {
        tzset();
        let zone = tzname[0];
        let name = if zone.is_null() || *zone == 0 { b"UTC" } else { std::ffi::CStr::from_ptr(zone).to_bytes() };
        let mut b = [0; 0x24];
        crate::cstr::put(&mut b, name);
        out.write(b);
    }
    RES_OK
});
answer! { c"no network clock"; NnResult = RES_FAIL;
    c"_ZN2nn4time26StandardNetworkSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" network_time
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask9GetResultEv" task_result
}
answer! { c"no session to close"; NnResult = RES_OK;
    c"_ZN2nn4time8FinalizeEv" finalize
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask10InitializeENS_2os14EventClearModeE" task_initialize
}

// The task that would ask for the network clock: it finishes at once, and failed. Its event is the host's.
#[repr(C, align(16))]
struct Event([u8; 0x100]);
static mut EVENT: Event = Event([0; 0x100]);

fn signalled() -> *mut c_void {
    let event = (&raw mut EVENT).cast::<c_void>();
    // SAFETY: storage for a SystemEvent that lives as long as the process.
    unsafe { hle_signal_system_event(event) };
    event
}
hle_force!(c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTaskC1Ev", c"no session", fn task_new() {});
hle_force!(c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTaskD1Ev", c"no session", fn task_drop() {});
hle_force!(c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask9StartTaskEv", c"finished at once", fn task_start() -> NnResult {
    signalled();
    RES_OK
});
hle_force!(c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask14GetFinishEventEv", c"already signalled", fn task_event() -> *mut c_void {
    signalled()
});
