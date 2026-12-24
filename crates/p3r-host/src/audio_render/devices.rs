//! The audio device calls: one built-in speaker, stereo.

use crate::hle::{NnResult, RES_OK};
use crate::hle_force;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
}

/// `AudioDeviceName` is 0x100 bytes.
const NAME: &[u8] = b"AudioBuiltInSpeakerOutput";

hle_force!(c"_ZN2nn5audio24GetActiveAudioDeviceNameEPNS0_15AudioDeviceNameE", c"active output device: built-in speaker",
    fn active_device(out: *mut c_char) {
        std::ptr::write_bytes(out, 0, 0x100);
        std::ptr::copy_nonoverlapping(NAME.as_ptr(), out.cast::<u8>(), NAME.len());
    });

hle_force!(c"_ZN2nn5audio41GetActiveAudioDeviceChannelCountForOutputEv", c"output channel count: 2",
    fn channel_count() -> c_int {
        2
    });

// The result is 0x499 when the notification is already acquired, before which nothing is bound.
hle_force!(c"_ZN2nn5audio39AcquireAudioDeviceNotificationForOutputEPNS_2os11SystemEventE", c"output device change notification: bound, never signaled",
    fn acquire_notification(event: *mut c_void) -> NnResult {
        static ACQUIRED: AtomicBool = AtomicBool::new(false);
        if ACQUIRED.swap(true, SeqCst) {
            return 0x499;
        }
        hle_bind_system_event(event, 0);
        RES_OK
    });
