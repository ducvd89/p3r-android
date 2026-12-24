//! Clocks and power (`nn::oe`), parental controls, the error applet and the one amiibo call the game has.

use crate::hle::NnResult;
use crate::{hle_force, hle_force_big};
use std::ffi::c_char;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

unsafe extern "C" {
    // hle_os.c, main.c
    fn now_ns() -> u64;
    static g_t0_ns: u64;
    // app_state/guest.rs
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
}

answer! { c"the host scales no clocks and exits through the lifecycle";
    c"_ZN2nn2oe15SetCpuBoostModeENS0_12CpuBoostModeE" cpu_boost
    c"_ZN2nn2oe31EnterExitRequestHandlingSectionEv" enter_exit_section
    c"_ZN2nn2oe31LeaveExitRequestHandlingSectionEv" leave_exit_section
}
// nn::TimeSpan, nanoseconds.
hle_force!(c"_ZN2nn2oe25GetProgramTotalActiveTimeEv", c"time since the host started", fn active_time() -> i64 {
    // SAFETY: g_t0_ns is set at start-up, before the game runs.
    unsafe { (now_ns() - g_t0_ns) as i64 }
});

// Both return bool: no free communication, no 3D view.
answer! { c"parental controls: never"; u32 = 0;
    c"_ZN2nn4pctl25TryBeginFreeCommunicationEb" free_communication
    c"_ZN2nn4pctl27CheckStereoVisionPermissionEb" stereo_vision
}

fn error_applet(what: std::fmt::Arguments<'_>) {
    // SAFETY: entered and left in pairs.
    unsafe { dm_applet_enter(c"error".as_ptr()) };
    log!("{what}");
    // SAFETY: as above.
    unsafe { dm_applet_leave() };
}
hle_force_big!(c"_ZN2nn3err9ShowErrorENS_6ResultE", c"error applet: logged", fn show_result(r: NnResult) {
    error_applet(format_args!("err::ShowError Result={r:#x} (module {}, description {})", r & 0x1ff, (r >> 9) & 0x1fff));
});
hle_force_big!(c"_ZN2nn3err9ShowErrorENS0_9ErrorCodeE", c"error applet: logged", fn show_code(code: u64) {
    error_applet(format_args!("game asks to show an error: {:04}-{:04}", code as u32, code >> 32));
});

// The host has no NFC: no tag is ever found.
hle_force_big!(c"_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeENS0_11MountTargetE", c"no amiibo tag", fn mount_tag() -> NnResult {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Relaxed) {
        log!("nfp: Mount → no tag found (the host has no NFC)");
    }
    115 | (97 << 9)
});
