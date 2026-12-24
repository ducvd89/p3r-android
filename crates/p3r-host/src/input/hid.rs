//! nn::hid as the game binds it: npad states, the controller applet, six-axis, vibration, and the
//! mouse and keyboard that are not there.

use super::npad::{NPAD, NPAD_HANDHELD, NpadState, STYLE_FULLKEY, STYLE_HANDHELD, STYLE_JOYDUAL, STYLE_JOYLEFT, STYLE_JOYRIGHT, connected_id};
use super::join::Arg;
use super::motion::{PERIOD_NS, SOURCES, SixAxisState};
use super::rumble::{HAPTICS, IDLE, Vibration};
use super::{PLAYERS, clock, control, launcher, lock};
use crate::hle::{NnResult, RES_OK};
use crate::{hle_force, hle_force_big};
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};

unsafe extern "C" {
    // hle_oe.c
    fn dm_opmode() -> c_int;
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
    // plat/front_android.c: the app's join screen; -2 when the app has none
    fn front_controller_support(arg: *const c_void, count: *mut c_int) -> c_int;
}

/// Handheld mode: the console's own screen, player 1 on the Handheld npad.
pub(crate) fn handheld() -> bool {
    // SAFETY: a plain query.
    unsafe { dm_opmode() == 0 }
}

/// Holds the game out of focus while a library applet is open.
struct Applet;

impl Applet {
    fn open(name: &std::ffi::CStr) -> Applet {
        // SAFETY: a NUL-terminated name that is only logged.
        unsafe { dm_applet_enter(name.as_ptr()) };
        Applet
    }
}

impl Drop for Applet {
    fn drop(&mut self) {
        // SAFETY: pairs with the enter above.
        unsafe { dm_applet_leave() };
    }
}

/// When the operation mode changed, while the controller applet has not been asked since.
static MODE_CHANGED: AtomicBool = AtomicBool::new(false);
static MODE_CHANGE_NS: AtomicU64 = AtomicU64::new(0);
const MODE_APPLET_NS: u64 = 5_000_000_000;

#[unsafe(no_mangle)]
pub extern "C" fn dm_hid_opmode_changed() {
    MODE_CHANGE_NS.store(clock::now_ns(), SeqCst);
    MODE_CHANGED.store(true, SeqCst);
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_hid_connected_npad() -> u32 {
    connected_id(handheld())
}

/// Starts the input the host runs itself: the live control file.
#[unsafe(no_mangle)]
pub extern "C" fn hid_keys_init() {
    control::start();
}

/// The host records no input; the exit paths still call this.
#[unsafe(no_mangle)]
pub extern "C" fn dm_rec_finish() {}

// ---- npads ----

hle_force!(c"_ZN2nn3hid14InitializeNpadEv", c"connect to the hid service; the host takes input from the front-end state",
    fn init_npad() {});

hle_force!(c"_ZN2nn3hid22SetSupportedNpadIdTypeEPKjm", c"supported controller ids; further players are reported only on supported ids",
    fn set_ids(ids: *const u32, n: u64) {
        let n = if ids.is_null() { 0 } else { n };
        // SAFETY: the game's array of n ids.
        if NPAD.set_ids((0..n as usize).map(|i| unsafe { ids.add(i).read_unaligned() })) {
            let mut h = lock(&HAPTICS);
            for p in 0..PLAYERS {
                h.clear(p);
            }
            drop(h);
            // controllers on players the game no longer reads move to free ones it reads
            launcher::usable_changed();
        }
    });

hle_force!(c"_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
    c"supported controller styles; the reported style is picked from them",
    fn set_styles(styles: u32) { NPAD.set_styles(styles) });

hle_force!(c"_ZN2nn3hid24GetSupportedNpadStyleSetEv", c"supported controller styles",
    fn get_styles() -> u32 { NPAD.styles() });

hle_force!(c"_ZN2nn3hid15GetNpadStyleSetERKj", c"controller style query; follows the operation mode",
    fn style_set(id: *const u32) -> u32 {
        // SAFETY: the game's reference to an npad id.
        NPAD.style_of(unsafe { id.read_unaligned() }, handheld())
    });

static HOLD_TYPE: AtomicU32 = AtomicU32::new(0);

hle_force!(c"_ZN2nn3hid18SetNpadJoyHoldTypeENS0_15NpadJoyHoldTypeE", c"Joy-Con hold orientation; only recorded",
    fn set_hold(t: u32) { HOLD_TYPE.store(t, SeqCst) });

hle_force!(c"_ZN2nn3hid18GetNpadJoyHoldTypeEv", c"Joy-Con hold orientation: the value that was set",
    fn get_hold() -> u32 { HOLD_TYPE.load(SeqCst) });

/// # Safety
/// `out` is the game's state and `id` its npad id.
unsafe fn read_state(out: *mut NpadState, id: *const u32, style: u32) {
    // SAFETY: as the caller promises.
    unsafe { out.write_unaligned(NPAD.fill(id.read_unaligned(), style, handheld())) }
}

hle_force!(c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", c"full-key controller current state",
    fn state_full_key(s: *mut NpadState, id: *const u32) { unsafe { read_state(s, id, STYLE_FULLKEY) } });
hle_force!(c"_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", c"handheld controller current state",
    fn state_handheld(s: *mut NpadState, id: *const u32) { unsafe { read_state(s, id, STYLE_HANDHELD) } });
hle_force!(c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyDualStateERKj", c"dual Joy-Con current state (never connected)",
    fn state_joy_dual(s: *mut NpadState, id: *const u32) { unsafe { read_state(s, id, STYLE_JOYDUAL) } });
hle_force!(c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyLeftStateERKj", c"left Joy-Con current state (never connected)",
    fn state_joy_left(s: *mut NpadState, id: *const u32) { unsafe { read_state(s, id, STYLE_JOYLEFT) } });
hle_force!(c"_ZN2nn3hid12GetNpadStateEPNS0_17NpadJoyRightStateERKj", c"right Joy-Con current state (never connected)",
    fn state_joy_right(s: *mut NpadState, id: *const u32) { unsafe { read_state(s, id, STYLE_JOYRIGHT) } });

// ---- controller applet ----
// ControllerSupportResultInfo is { int playerCount; uint32_t selectedId }.

const RES_CTRL_CANCELED: NnResult = 202 | 3101 << 9;

/// # Safety
/// `info` is null or the game's result; `arg` null or its ControllerSupportArg.
unsafe fn controller_support(info: *mut i32, arg: *const u8) -> NnResult {
    let _applet = Applet::open(c"controller support");
    let a = if arg.is_null() {
        Arg::default_arg()
    } else {
        // SAFETY: `Arg::read` stays inside what the game's SDK passes.
        Arg::read(|i| unsafe { arg.add(i).read() })
    };
    let answer = |count: i32| {
        if !info.is_null() {
            // SAFETY: two words of the game's.
            unsafe {
                info.write_unaligned(count);
                info.add(1).write_unaligned(connected_id(handheld()) as i32);
            }
        }
    };
    let (min, max) = (i32::from(a.min), i32::from(a.max));
    let limit = if a.single { 1 } else { max };
    // A game asks for controllers again right after the app changed the operation mode, because player
    // 1's moved between No1 and Handheld. Nothing changed about who plays: answer if they are enough.
    if MODE_CHANGED.swap(false, SeqCst) && clock::now_ns().saturating_sub(MODE_CHANGE_NS.load(SeqCst)) < MODE_APPLET_NS {
        launcher::usable_changed();
        let mut have = NPAD.reported_count() as i32;
        if have >= min && have >= 1 {
            if limit > 0 {
                have = have.min(limit);
            }
            crate::log!("hid controller applet: {min} to {limit} players wanted right after an operation mode change: answered with the {have} connected, no join screen");
            answer(have);
            return RES_OK;
        }
    }
    // one player wanted and one controller there: nothing to choose on a join screen
    if !arg.is_null() && limit == 1 && min <= 1 && NPAD.alone() {
        crate::log!("hid controller applet: one player wanted and one controller connected: answered with player 1, no join screen");
        answer(1);
        return RES_OK;
    }
    let mut joined: c_int = 0;
    // SAFETY: front_android.c hands the pointer back to android_controller_support, which reads it as
    // the `Arg` it is, during this call.
    let r = unsafe { front_controller_support(std::ptr::from_ref(&a).cast(), &mut joined) };
    if r != -2 {
        crate::log!(
            "hid controller applet: {min} to {limit} players wanted{}{}: {}, {joined} player{}",
            if a.single { ", single mode" } else { "" },
            if a.take_over { "" } else { ", no take over" },
            if r == 1 { "OK" } else { "canceled" },
            if joined == 1 { "" } else { "s" }
        );
        answer(if r == 1 { joined } else { 0 });
        return if r == 1 { RES_OK } else { RES_CTRL_CANCELED };
    }
    // without a join screen: the connected players, or canceled with fewer than the minimum
    launcher::usable_changed();
    let mut count = NPAD.reported_count() as i32;
    let canceled = !arg.is_null() && min > count;
    if !arg.is_null() {
        let note = if canceled { ": too few, closed as the player would (canceled)" } else { "" };
        crate::log!("hid controller applet: {min} to {max} players wanted, {count} connected{note}");
        if max > 0 {
            count = count.min(max);
        }
    }
    answer(count);
    if canceled { RES_CTRL_CANCELED } else { RES_OK }
}

hle_force_big!(c"_ZN2nn3hid21ShowControllerSupportEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgE",
    c"controller applet: the app's join screen",
    fn show_controller_support(info: *mut i32, arg: *const u8) -> NnResult { unsafe { controller_support(info, arg) } });

hle_force_big!(c"_ZN2nn3hid28ShowControllerFirmwareUpdateERKNS0_27ControllerFirmwareUpdateArgE",
    c"controller firmware update applet; not shown",
    fn show_firmware_update() -> NnResult {
        let _applet = Applet::open(c"controller firmware update");
        RES_OK
    });

// ---- six-axis ----
// A handle: byte 0 the style's bit number, byte 1 the npad id, byte 2 the device (the two Joy-Cons of
// handheld and dual have a sensor each).

hle_force!(c"_ZN2nn3hid23GetSixAxisSensorHandlesEPNS0_19SixAxisSensorHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
    c"six-axis sensor handles: two for handheld / dual Joy-Cons, one otherwise",
    fn six_handles(out: *mut u32, n: c_int, id: *const u32, style: u32) -> c_int {
        let k = if style & (STYLE_HANDHELD | STYLE_JOYDUAL) != 0 { 2 } else { 1 }.min(n).max(0);
        // SAFETY: the game's id, and room for n handles.
        unsafe {
            let id = id.read_unaligned();
            let bit = if style != 0 { style.trailing_zeros() } else { 0 };
            for i in 0..k {
                out.add(i as usize).write_unaligned(bit | (id & 0xff) << 8 | (i as u32) << 16);
            }
        }
        k
    });

hle_force!(c"_ZN2nn3hid18StartSixAxisSensorERKNS0_19SixAxisSensorHandleE", c"six-axis sensor; always sampling",
    fn six_start() {});
hle_force!(c"_ZN2nn3hid17StopSixAxisSensorERKNS0_19SixAxisSensorHandleE", c"six-axis sensor; always sampling",
    fn six_stop() {});
hle_force!(c"_ZN2nn3hid25SetGyroscopeZeroDriftModeERKNS0_19SixAxisSensorHandleERKNS0_22GyroscopeZeroDriftModeE",
    c"gyroscope zero-drift mode; ignored", fn set_gyro_mode() {});

hle_force!(c"_ZN2nn3hid22GetSixAxisSensorStatesEPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE",
    c"six-axis sensor states: every requested entry, newest first",
    fn six_states(out: *mut SixAxisState, n: c_int, handle: *const u32) -> c_int {
        static SAID: AtomicBool = AtomicBool::new(false);
        if n <= 0 {
            return 0;
        }
        if !SAID.swap(true, SeqCst) {
            crate::log!("hid: the game reads {n} six-axis state(s) at a time");
        }
        // SAFETY: the game's handle.
        let h = unsafe { handle.read_unaligned() };
        let (bit, id) = (h & 0xff, h >> 8 & 0xff);
        let handheld = handheld();
        if bit >= 32 || NPAD.style_of(id, handheld) >> bit & 1 == 0 {
            // SAFETY: room for n states; all zero is a state that is not connected.
            unsafe { out.write_bytes(0, n as usize) };
            return 0;
        }
        let player = NPAD.player_of(id, handheld);
        // only player 1's controller shakes
        let shake = (player == Some(0)).then_some(&NPAD.shake);
        let src = player.map_or(0, |p| if p == 0 { 1 | NPAD.merged() } else { 1 << p });
        let samp = (clock::guest_ns() / PERIOD_NS) as i64;
        SOURCES.states(player, src, clock::now_ns(), samp, shake, n as usize, |i, s| {
            // SAFETY: i < n.
            unsafe { out.add(i).write_unaligned(s) }
        });
        n
    });

// ---- vibration ----
// A handle: byte 0 the SDK's style index (FullKey 3, Handheld 4), byte 1 the npad id, byte 2 the motor.

/// The players whose vibrators a handle drives.
fn targets(h: u32) -> u32 {
    let (kind, id, motor) = (h & 0xff, h >> 8 & 0xff, h >> 16 & 0xff);
    if h >> 24 != 0 || motor > 1 || (kind != 3 && kind != 4) {
        return 0;
    }
    let handheld = handheld();
    let Some(p) = NPAD.player_of(id, handheld) else { return 0 };
    if NPAD.style_of(id, handheld) != 1 << (kind - 3) {
        return 0;
    }
    lock(&HAPTICS).available() & if p == 0 { 1 | NPAD.merged() } else { 1 << p }
}

/// # Safety
/// `handles` and `values` are null or hold `n` entries.
unsafe fn vibrate(handles: *const u32, values: *const Vibration, n: c_int) {
    if handles.is_null() || values.is_null() || n <= 0 {
        return;
    }
    // by player and motor: a later value for the same motor wins
    let mut updates = [None; PLAYERS * 2];
    for i in 0..n as usize {
        // SAFETY: entry i < n of both arrays.
        let (h, v) = unsafe { (handles.add(i).read_unaligned(), values.add(i).read_unaligned()) };
        let t = targets(h);
        for p in 0..PLAYERS {
            if t >> p & 1 != 0 {
                updates[p * 2 + (h >> 16 & 1) as usize] = Some(v);
            }
        }
    }
    lock(&HAPTICS).send(updates.iter().enumerate().filter_map(|(k, v)| v.map(|v| (k / 2, k % 2, v))));
}

hle_force!(c"_ZN2nn3hid25GetVibrationDeviceHandlesEPNS0_21VibrationDeviceHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
    c"vibration devices of the connected controller",
    fn vibration_handles(out: *mut u32, n: c_int, id: *const u32, style: u32) -> c_int {
        if out.is_null() || id.is_null() || n <= 0 {
            return 0;
        }
        // SAFETY: the game's id.
        let id = unsafe { id.read_unaligned() };
        // handles exist whether or not a vibrator is routed yet: games ask once and keep the answer
        if style & NPAD.style_of(id, handheld()) == 0 || !lock(&HAPTICS).enabled() {
            return 0;
        }
        let base = id << 8 | if id == NPAD_HANDHELD { 4 } else { 3 };
        let count = n.min(2);
        for i in 0..count {
            // SAFETY: room for n handles.
            unsafe { out.add(i as usize).write_unaligned(base | (i as u32) << 16) };
        }
        count
    });

hle_force!(c"_ZN2nn3hid25InitializeVibrationDeviceERKNS0_21VibrationDeviceHandleE", c"vibration: initialize one channel",
    fn init_vibration(h: *const u32) { unsafe { vibrate(h, &IDLE, 1) } });

hle_force!(c"_ZN2nn3hid18SendVibrationValueERKNS0_21VibrationDeviceHandleERKNS0_14VibrationValueE", c"vibration: update one channel",
    fn send_vibration(h: *const u32, v: *const Vibration) { unsafe { vibrate(h, v, 1) } });

hle_force!(c"_ZN2nn3hid6detail19SendVibrationValuesEPKNS0_21VibrationDeviceHandleEPKNS0_14VibrationValueEi",
    c"vibration batch: update all channels at once",
    fn send_vibrations(h: *const u32, v: *const Vibration, n: c_int) -> NnResult {
        unsafe { vibrate(h, v, n) };
        RES_OK
    });

hle_force!(c"_ZN2nn3hid22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE",
    c"vibration: linear resonant actuator, left or right",
    fn vibration_info(info: *mut u32, handle: *const u32) {
        // SAFETY: the game's handle, if it gave one.
        let h = (!handle.is_null()).then(|| unsafe { handle.read_unaligned() }).filter(|&h| targets(h) != 0);
        // SAFETY: VibrationDeviceInfo is two words.
        unsafe {
            info.write_unaligned(u32::from(h.is_some()));
            info.add(1).write_unaligned(h.map_or(0, |h| 1 + (h >> 16 & 1)));
        }
    });

hle_force!(c"_ZN2nn3hid23GetActualVibrationValueEPNS0_14VibrationValueERKNS0_21VibrationDeviceHandleE",
    c"vibration: last accepted channel value",
    fn actual_vibration(v: *mut Vibration, handle: *const u32) {
        // SAFETY: the game's handle, if it gave one.
        let h = if handle.is_null() { 0 } else { unsafe { handle.read_unaligned() } };
        let t = targets(h);
        let value = if t == 0 { IDLE } else { lock(&HAPTICS).actual(t.trailing_zeros() as usize, (h >> 16 & 1) as usize) };
        // SAFETY: the game's value.
        unsafe { v.write_unaligned(value) };
    });

// ---- mouse and keyboard: not connected ----

/// A zeroed state of `len` bytes that starts with its sampling number.
///
/// # Safety
/// `s` holds `len` bytes.
unsafe fn not_connected(s: *mut u8, len: usize) {
    // SAFETY: as the caller promises.
    unsafe {
        s.write_bytes(0, len);
        s.cast::<i64>().write_unaligned(NPAD.next_sample());
    }
}

hle_force!(c"_ZN2nn3hid15InitializeMouseEv", c"mouse; not provided", fn init_mouse() {});
hle_force!(c"_ZN2nn3hid13GetMouseStateEPNS0_10MouseStateE", c"mouse state: not connected (0x28 bytes)",
    fn mouse_state(s: *mut u8) { unsafe { not_connected(s, 0x28) } });
hle_force!(c"_ZN2nn3hid18InitializeKeyboardEv", c"keyboard; not provided", fn init_keyboard() {});
hle_force!(c"_ZN2nn3hid16GetKeyboardStateEPNS0_13KeyboardStateE", c"keyboard state: not connected (0x30 bytes)",
    fn keyboard_state(s: *mut u8) { unsafe { not_connected(s, 0x30) } });
