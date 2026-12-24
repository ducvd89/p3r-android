//! `nn::vi::GetDisplayVsyncEvent`: a host thread signals the game's event at the display's rate, which the
//! game paces its frames on.

use crate::env;
use crate::hle::{NnResult, RES_OK};
use crate::hle_force_big;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, PoisonError};

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(g: *mut c_void, autoclear: i32);
    fn hle_system_event_binding(g: *mut c_void) -> u64;
    fn hle_signal_system_event_binding(binding: u64) -> i32;
    // hle_os.c
    fn now_ns() -> u64;
}

/// The bindings that have a thread. One thread per binding lifetime, so that asking twice does not double
/// the rate, and a rebound event at the same address and handle is a new one.
static RUNNING: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn running() -> MutexGuard<'static, Vec<u64>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ticks(binding: u64, event: usize) {
    let set = env::get("DM_VSYNC_HZ");
    let hz = set.as_deref().map_or(60.0, |v| v.trim().parse::<f64>().unwrap_or(0.0));
    let nominal = (1e9 / if hz > 0.0 { hz } else { 60.0 }) as u64;
    let mut period = nominal;
    // SAFETY: no arguments.
    let now = || unsafe { now_ns() };
    let mut next = now() + period;
    loop {
        std::thread::sleep(std::time::Duration::from_nanos(next.saturating_sub(now())));
        // SAFETY: a binding ID; 0 once its handle is closed.
        if unsafe { hle_signal_system_event_binding(binding) } == 0 {
            break;
        }
        if set.is_none() {
            // SAFETY: a plain value. So that a game that also waits on frames does not see the two drift
            period = crate::gfx::present::live::vka_panel_tick(nominal);
        }
        next += period;
        if now() > next + 4 * period {
            next = now() + period; // far behind: no catching up
        }
    }
    running().retain(|&b| b != binding);
    log!("vi: vsync event {event:#x} destroyed by the game, its thread ends");
}

hle_force_big!(c"_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE", c"vsync event: a host thread signals it", fn vsync_event(event: *mut c_void) -> NnResult {
    // SAFETY: the game's SystemEvent, bound on the game's thread.
    let binding = unsafe {
        hle_bind_system_event(event, 1);
        hle_system_event_binding(event)
    };
    let mut list = running();
    let had = list.contains(&binding);
    if !had {
        list.push(binding);
        let at = event as usize;
        if std::thread::Builder::new().spawn(move || ticks(binding, at)).is_err() {
            die!("cannot start the vsync thread");
        }
    }
    log!("vi::GetDisplayVsyncEvent: {event:p} signalled by the host{}", if had { " (its thread already runs)" } else { "" });
    RES_OK
});
