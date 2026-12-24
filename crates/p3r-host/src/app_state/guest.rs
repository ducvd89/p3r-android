//! `nn::oe` as the game calls it, and what the front end changes: focus, operation mode, graphics scale.

use super::*;
use crate::{env, hle_force, hle_force_big, profile};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

unsafe extern "C" {
    // hle_audio.c
    fn dm_audio_suspend(on: c_int);
    // hle_hid.c
    fn dm_hid_opmode_changed();
    // plat_android.c
    fn plat_after_ns(ns: u64, f: extern "C" fn(*mut c_void), arg: *mut c_void);
    // sdk/diag.rs
    fn diag_flush_repeats(try_only: c_int);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// Operation mode (0 handheld, 1 docked) and graphics scale setting; -1 until read from the environment.

static OPMODE: AtomicI32 = AtomicI32::new(-1);
static SCALE: AtomicI32 = AtomicI32::new(-1);

fn read_once(cell: &AtomicI32, read: impl FnOnce() -> i32) -> i32 {
    if cell.load(SeqCst) < 0 {
        let _ = cell.compare_exchange(-1, read(), SeqCst, SeqCst);
    }
    cell.load(SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_opmode() -> c_int {
    read_once(&OPMODE, || env::int("DM_OPMODE", profile::OPMODE))
}

fn scale_setting() -> i32 {
    read_once(&SCALE, || match env::non_empty("DM_GRAPHICS_SCALE").as_deref() {
        Some(e @ ("0" | "1" | "2")) => {
            log!("oe: graphics scale {e} in every operation mode (DM_GRAPHICS_SCALE)");
            env::atoi(e)
        }
        Some(e) => {
            log!("[RED] DM_GRAPHICS_SCALE={e}: must be 0, 1 or 2; the scale follows the operation mode");
            SCALE_FOLLOWS_MODE
        }
        None => SCALE_FOLLOWS_MODE,
    })
}

// Set by the game's Set*NotificationEnabled: a change is pushed only once it has asked.
static NOTIFY_OPMODE: AtomicBool = AtomicBool::new(false);
static NOTIFY_PERFMODE: AtomicBool = AtomicBool::new(false);

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());

fn push(msg: u32) {
    lock(&QUEUE).push(msg);
}

/// The front end's change of mode and scale: the whole new state first, then one notification per query
/// whose answer changed, so a game that queries again on the first one already sees all of it.
fn set_state(mode: i32, setting: i32) {
    static STATE: Mutex<()> = Mutex::new(()); // two changes do not interleave their read and store
    let (old_mode, old_setting) = {
        let _g = lock(&STATE);
        let old = (dm_opmode(), scale_setting());
        OPMODE.store(mode, SeqCst);
        SCALE.store(setting, SeqCst);
        old
    };
    if mode != old_mode {
        log!("oe operation mode {old_mode} → {mode}");
    }
    let scale = graphics_scale(setting, mode);
    if setting != old_setting {
        log!("oe: graphics scale setting {old_setting} → {setting} (3: following the operation mode), the game's scale {scale}");
    }
    if mode != old_mode {
        if NOTIFY_OPMODE.load(SeqCst) {
            push(MSG_OPMODE);
        }
        if NOTIFY_PERFMODE.load(SeqCst) {
            push(MSG_PERFMODE); // the performance mode is the operation mode
        }
        // Player 1's controller moves between No1 and Handheld with the mode
        // SAFETY: no arguments.
        unsafe { dm_hid_opmode_changed() };
    }
    // The scale's own notification (300) is one the game never turns on.
}

/// The in-game panel's Game resolution, while the game runs. `scale` -1 follows the mode, `mode` -1 is the
/// profile's.
pub fn set_graphics_mode(scale: c_int, mode: c_int) {
    log!("main: Game resolution from the launcher's in-game panel: graphics scale {scale}, operation mode {mode} (-1: the game's own)");
    let mode = if mode < 0 { profile::OPMODE } else { mode };
    set_state(mode, if (0..=2).contains(&scale) { scale } else { SCALE_FOLLOWS_MODE });
}

// Focus.

static FRONT_FOCUS: AtomicI32 = AtomicI32::new(1);
static SEEN_FOCUS: AtomicI32 = AtomicI32::new(1);
static APPLETS: Mutex<u32> = Mutex::new(0);
/// -1 until the game sets one. 1 and 2 ask for focus notifications; under 0 and 3 the console suspends the
/// application out of focus, and it must never see message 15.
static FOCUS_MODE: AtomicI32 = AtomicI32::new(-1);

fn focus_notifies() -> bool {
    !matches!(FOCUS_MODE.load(SeqCst), 0 | 3)
}

/// `applets`: +1 an applet opens, -1 one closes, 0 the front end's state changed.
fn focus_sync(applets: i32) {
    let (seen, changed) = {
        let mut n = lock(&APPLETS);
        *n = n.checked_add_signed(applets).unwrap_or_else(|| die!("dm_applet_leave without dm_applet_enter"));
        let seen = seen_focus(FRONT_FOCUS.load(SeqCst), *n);
        (seen, SEEN_FOCUS.swap(seen, SeqCst) != seen)
    };
    if !changed {
        return;
    }
    // Pushed outside the lock: 15 only says "query again", so two threads' pushes need no order
    let why = match applets {
        1.. => " (library applet open)",
        0 => "",
        _ => " (library applet closed)",
    };
    log!("oe focus state → {seen}{why}");
    if focus_notifies() {
        push(MSG_FOCUS);
    }
}

/// A library applet stand-in opens: on the console it takes the application's focus until it closes, and
/// the game sees that pair of changes around its Show call.
#[unsafe(no_mangle)]
pub extern "C" fn dm_applet_enter(name: *const c_char) {
    // SAFETY: the caller's C string.
    log!("oe library applet: {}", unsafe { CStr::from_ptr(name) }.to_string_lossy());
    focus_sync(1);
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_applet_leave() {
    focus_sync(-1);
}

/// The front end's lifecycle changes (input_android.c).
#[unsafe(no_mangle)]
pub extern "C" fn dm_focus_set(state: c_int) {
    if !(1..=3).contains(&state) {
        die!("dm_focus_set: invalid state {state}");
    }
    if FRONT_FOCUS.swap(state, SeqCst) != state {
        focus_sync(0);
    }
}

hle_force!(c"_ZN2nn2oe20GetCurrentFocusStateEv", c"the front end's focus, out while an applet is open", fn get_focus() -> c_int {
    SEEN_FOCUS.load(SeqCst)
});
hle_force_big!(c"_ZN2nn2oe20SetFocusHandlingModeENS0_17FocusHandlingModeE", c"1 and 2 get focus notifications, 0 and 3 none", fn set_focus_mode(mode: c_int) {
    FOCUS_MODE.store(mode, SeqCst);
    let what = if focus_notifies() { "focus notifications" } else { "suspended out of focus, no focus notifications" };
    log!("oe::SetFocusHandlingMode {mode} ({what})");
});

// Notifications.

// Returns bool.
hle_force_big!(c"_ZN2nn2oe25TryPopNotificationMessageEPj", c"the front end's state changes", fn try_pop_message(out: *mut u32) -> u32 {
    let Some(msg) = lock(&QUEUE).pop() else { return 0 };
    // SAFETY: the game's message.
    unsafe { out.write(msg) };
    log!("oe notification popped by the game: {msg}");
    1
});
// bool arguments: only the low 8 bits mean anything.
hle_force!(c"_ZN2nn2oe42SetOperationModeChangedNotificationEnabledEb", c"operation mode notification switch", fn set_notify_opmode(on: u32) {
    NOTIFY_OPMODE.store(on & 0xff != 0, SeqCst);
});
hle_force!(c"_ZN2nn2oe44SetPerformanceModeChangedNotificationEnabledEb", c"performance mode notification switch", fn set_notify_perfmode(on: u32) {
    NOTIFY_PERFMODE.store(on & 0xff != 0, SeqCst);
});
hle_force!(c"_ZN2nn2oe28SetResumeNotificationEnabledEb", c"resume is focus notification 15", fn set_notify_resume() {});

// Mode queries.

hle_force!(c"_ZN2nn2oe16GetOperationModeEv", c"0 handheld, 1 docked", fn get_operation_mode() -> c_int {
    dm_opmode()
});
hle_force!(c"_ZN2nn2oe18GetPerformanceModeEv", c"the operation mode", fn get_performance_mode() -> c_int {
    dm_opmode()
});
// The SDK maps 10 / 20 / 30 to graphics scale 0 / 1 / 2.
hle_force!(c"_ZN2nn2oe28GetGraphicsScalingParametersEv", c"10 / 20 / 30 for graphics scale 0 / 1 / 2", fn scaling_parameters() -> u32 {
    10 * (graphics_scale(scale_setting(), dm_opmode()) + 1) as u32
});
// SDK 20's OpenAudioRenderer aborts on an applet resource user ID of 0.
hle_force!(c"_ZN2nn6applet23GetAppletResourceUserIdEv", c"a fixed non-zero applet resource user ID", fn resource_user_id() -> u64 {
    0x80
});
// The console has a graphics server to tell; the host paces by the present interval.
hle_force_big!(c"_ZN2nn2gs3sdk26SetGraphicsFrameLengthModeENS1_23GraphicsFrameLengthModeE", c"target frame length: noted", fn frame_length_mode(mode: c_int) {
    static LAST: AtomicI32 = AtomicI32::new(-1);
    if LAST.swap(mode, SeqCst) != mode {
        log!("gs: graphics frame length mode {mode} (0 auto, 1 30 fps, 2 60 fps, 3 120 fps)");
    }
});

// No boot logo, screen capture, idle timer or store demo to switch.

hle_force!(c"_ZN2nn2oe17FinishStartupLogoEv", c"no boot screen", fn finish_startup_logo() {});
hle_force!(c"_ZN2nn2oe16EnableScreenShotEv", c"no system screenshot", fn enable_screenshot() {});
hle_force!(c"_ZN2nn2oe17DisableScreenShotEv", c"no system screenshot", fn disable_screenshot() {});
hle_force!(c"_ZN2nn2oe38SetUserInactivityDetectionTimeExtendedEb", c"the host never turns the screen off", fn set_inactivity_extended() {});
hle_force!(c"_ZN2nn2oe24IsInStoreDemoModeEnabledEv", c"never a store demo", fn store_demo_mode() -> u32 {
    0
});

// Language and device.

/// `nn::settings::LanguageCode`, 8 bytes returned by value: `DM_LANG`, en-US when unset.
fn desired_language() -> u64 {
    let Some(tag) = env::non_empty("DM_LANG") else { return u64::from_le_bytes(*b"en-US\0\0\0") };
    let found = language_code(&tag);
    let (Ok(code) | Err(code)) = found;
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, SeqCst) {
        let n = code.iter().position(|&c| c == 0).unwrap_or(8);
        let name = std::str::from_utf8(&code[..n]).unwrap_or("");
        if found.is_err() {
            log!("[RED] DM_LANG={tag}: no console language for it: en-US (the codes: ja, en-US, en-GB, fr, fr-CA, de, it, es, es-419, nl, pt, pt-BR, ru, ko, zh-Hans, zh-Hant, pl, th, tr)");
        } else if tag != name {
            log!("language: DM_LANG={tag} is {name}");
        }
    }
    u64::from_le_bytes(code)
}
hle_force_big!(c"_ZN2nn2oe18GetDesiredLanguageEv", c"DM_LANG", fn get_desired_language() -> u64 {
    desired_language()
});

// Only used to tell devices apart over a local network.
hle_force!(c"_ZN2nn2oe17GetPseudoDeviceIdEPNS_4util4UuidE", c"a fixed host value", fn pseudo_device_id(uuid: *mut [u8; 16]) {
    // SAFETY: the game's Uuid.
    unsafe { uuid.write(*b"xbl\0SWNATIVE1001") };
});

// ExecuteProgram: another program (or this one again) needs a new process, which only the launcher can
// start. It is asked on a host thread once audio and graphics are stopped.

/// hle_svc.c's ExitProcess of a program other than 0, which this game does not have.
#[unsafe(no_mangle)]
pub extern "C" fn dm_program_return(_index: c_int) -> c_int {
    0
}

#[derive(Clone, Copy, PartialEq)]
enum Exec {
    Idle,
    Asking,
    Taken,
}
static EXEC: (Mutex<Exec>, Condvar) = (Mutex::new(Exec::Idle), Condvar::new());

fn exec_answer(state: Exec) {
    *lock(&EXEC.0) = state;
    EXEC.1.notify_all();
}

/// The process is on its way out.
fn park() -> ! {
    loop {
        // SAFETY: pause has no preconditions.
        unsafe { libc::pause() };
    }
}

extern "C" fn exit_late(_: *mut c_void) {
    log!("[RED] oe::ExecuteProgram: the exit did not finish in 1.5 s, exiting at once");
    // SAFETY: ends the process.
    unsafe { libc::_exit(0) };
}

// On the console it never returns.
hle_force_big!(c"_ZN2nn2oe14ExecuteProgramEiPKvm", c"another program: a new process through the launcher", fn execute_program(index: c_int, param: *const u8, size: usize) {
    if !crate::java::screens::can_execute_program() {
        log!("[RED] oe::ExecuteProgram({index}, {size} bytes of parameters): the host runs only this program; the game carries on");
        return;
    }
    if !(0..=15).contains(&index) {
        log!("[RED] oe::ExecuteProgram({index}, {size} bytes): not a program index; the game carries on");
        return;
    }
    {
        let mut state = lock(&EXEC.0);
        if *state != Exec::Idle {
            // A second caller waits for the first one's answer
            while *state == Exec::Asking {
                state = EXEC.1.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
            let taken = *state == Exec::Taken;
            drop(state);
            if taken {
                park();
            }
            log!("[RED] oe::ExecuteProgram({index}, {size} bytes): came while another call was asked, which the launcher refused; the game carries on");
            return;
        }
        *state = Exec::Asking;
    }
    let n = if param.is_null() { 0 } else { size.min(4096) };
    if n < size && !param.is_null() {
        log!("[RED] oe::ExecuteProgram({index}): parameter cut from {size} to 4096 bytes");
    }
    log!("oe::ExecuteProgram({index}, {n} bytes): handing off to the launcher");
    // SAFETY: the game's parameter holds `size` bytes, `n` of which are copied.
    let buf = if n > 0 { unsafe { std::slice::from_raw_parts(param, n) }.to_vec() } else { Vec::new() };
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().spawn(move || {
        // SAFETY: each takes plain values. Audio stops before graphics.
        unsafe {
            diag_flush_repeats(1);
            dm_audio_suspend(1);
            crate::gfx::nvn::lifecycle::dm_gfx_suspend(1);
        };
        let taken = crate::java::screens::execute_program(index, &buf);
        if taken {
            // SAFETY: exit_late takes no argument.
            unsafe { plat_after_ns(1_500_000_000, exit_late, std::ptr::null_mut()) };
        } else {
            log!("[RED] oe::ExecuteProgram({index}): the launcher refused the switch; the game carries on");
            // SAFETY: resumed in the reverse order.
            unsafe {
                crate::gfx::nvn::lifecycle::dm_gfx_suspend(0);
                dm_audio_suspend(0);
            }
        }
        let _ = tx.send(taken);
        if taken {
            // SAFETY: ends the process.
            unsafe { libc::_exit(0) };
        }
    });
    if thread.is_err() {
        log!("[RED] oe::ExecuteProgram({index}): no thread; the game carries on");
    }
    let taken = rx.recv().unwrap_or(false);
    exec_answer(if taken { Exec::Taken } else { Exec::Idle });
    if taken {
        park();
    }
});
