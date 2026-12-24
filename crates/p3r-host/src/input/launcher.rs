//! What the app drives and the host asks of it: controllers, on-screen controls, the join screen, the
//! app's input box and pickers, motion, rumble, the frame cap and the app's life. Every function may be
//! called from any thread, before or after the host has started.

use super::join::{Arg, Owner};
use super::lifecycle::{Lifecycle, System};
use super::motion::SOURCES;
use super::npad::NPAD;
use super::pads::{Controllers, Host};
use super::rumble::{HAPTICS, Motors, level};
use super::touch::{Control, Feel, MAX_CONTROLS};
use crate::java::screens;
use super::{PLAYERS, clock, hid, input_map::Map, lock};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Condvar, LazyLock, Mutex, Once};

unsafe extern "C" {
    // hle_oe.c
    fn dm_focus_set(state: c_int);
    // hle_os.c
    fn guest_clock_freeze_for(reason: c_int, on: c_int);
    fn dm_guest_suspend(on: c_int);
    // hle_thread.c
    fn dm_thread_native_wait(entering: c_int);
    // hle_audio.c
    fn dm_audio_suspend(on: c_int);
    fn dm_audio_reset();
    // crash.c
    fn crash_watch_hold(on: c_int);
    // gfx/vk_android
    fn vka_pso_pause(on: c_int);
    // hle_fpslock.c
    fn dm_fps_target_set(fps: c_int, source: *const c_char);
    fn dm_fps_target() -> c_int;
    fn dm_fps_lock_rates() -> c_int;
}

fn base_map() -> Option<Map> {
    let spec = crate::env::non_empty("DM_PAD_MAP")?;
    let (map, took, bad) = Map::parse(&spec);
    crate::log!("input: DM_PAD_MAP {spec}: {took} button(s) remapped");
    if let Some(bad) = bad {
        crate::log!("[RED] input: DM_PAD_MAP: \"{bad}\" is not <Android button>=<Switch button>: left out");
    }
    Some(map)
}

static CONTROLLERS: LazyLock<Mutex<Controllers>> = LazyLock::new(|| {
    let mut c = Controllers::new();
    if let Some(m) = base_map() {
        c.set_base_map(m);
    }
    Mutex::new(c)
});
/// The join screen's thread waits here.
static JOINED: Condvar = Condvar::new();

fn host() -> Host<'static> {
    Host { npad: &NPAD, motion: &SOURCES }
}

fn with<T>(f: impl FnOnce(&mut Controllers, &Host) -> T) -> T {
    f(&mut lock(&CONTROLLERS), &host())
}

/// The game's supported npads changed, or its controller applet opened.
pub(crate) fn usable_changed() {
    with(|c, h| c.fill(h, None));
}

// ---- controllers ----

fn player_number(p: Option<usize>) -> c_int {
    p.map_or(-1, |p| p as c_int)
}

/// The environment changed: the button map is read again.
pub fn env_changed() {
    let map = base_map().unwrap_or_default();
    with(|c, _| c.set_base_map(map));
}

/// The player (0..7) a newly connected gamepad drives, -1 when every player is taken.
pub fn device_added(device: c_int, name: Option<&str>, labelled: bool) -> c_int {
    player_number(with(|c, h| c.take(h, device, name, labelled.into(), clock::now_ns())))
}

pub fn device_removed(device: c_int) {
    with(|c, h| c.removed(h, device, clock::now_ns()));
    JOINED.notify_all();
}

pub fn device_player(device: c_int) -> c_int {
    player_number(with(|c, _| c.player(device)))
}

/// What a controller's key means on the app's own screens: `Controllers::meaning`.
pub fn key_meaning(device: c_int, code: c_int) -> c_int {
    with(|c, _| c.meaning(device, code))
}

/// The gamepad becomes player 1.
pub fn device_first(device: c_int, name: Option<&str>) -> c_int {
    player_number(with(|c, h| c.first(h, device, name, clock::now_ns())))
}

/// True when the key is a pad button.
pub fn key(device: c_int, keycode: c_int, down: bool) -> bool {
    let used = with(|c, h| c.key(h, device, keycode, down, clock::now_ns()));
    JOINED.notify_all();
    used
}

pub fn axes(device: c_int, axes: &[c_int], values: &[f32]) -> bool {
    if axes.is_empty() || values.is_empty() {
        return false;
    }
    with(|c, h| c.axes(h, device, axes.iter().copied().zip(values.iter().copied()), clock::now_ns()))
}

/// One controller's own button map, dead zones and stick ranges.
pub fn device_setup(device: c_int, map: &str, dead_zone: [f32; 2], range: [f32; 2]) {
    with(|c, h| c.setup(h, device, map, dead_zone, range));
}

// ---- on-screen controls ----

pub fn touch(action: c_int, id: c_int, x: f32, y: f32, size: f32) {
    with(|c, h| c.touch_event(h, action, id, x, y, size));
}

pub fn touch_tune(feel: Feel) {
    with(|c, _| c.touch.tune(feel));
}

pub fn touch_screen(view_w: f32, view_h: f32) {
    with(|c, _| c.touch.screen(view_w, view_h));
}

pub fn touch_controls_enable(on: bool) {
    with(|c, h| c.touch_enable(h, on));
}

/// The app's layout, or the default one for none; returns how many controls were kept.
pub fn touch_controls_set(controls: &[Control]) -> usize {
    let c = &controls[..controls.len().min(MAX_CONTROLS)];
    let kept = with(|t, h| t.touch_layout(h, c));
    crate::log!("input: on-screen controls: {kept}, {} layout", if c.is_empty() { "the default" } else { "the launcher's" });
    kept
}

/// What each control holds, and the two sticks.
pub fn touch_controls_state() -> (Vec<u64>, [f32; 4]) {
    with(|c, _| (c.touch.pressed().to_vec(), c.touch.tilt()))
}

// ---- the app's input box and user picker ----
// Each takes the window's focus, so the game screen never gets the release of what opened it.

/// A C string's bytes, empty for null.
///
/// # Safety
/// `s` is null or NUL-terminated.
unsafe fn bytes(s: *const c_char) -> Vec<u8> {
    // SAFETY: as the caller promises.
    if s.is_null() { Vec::new() } else { unsafe { CStr::from_ptr(s) }.to_bytes().to_vec() }
}

/// The keyboard applet (front_android.c): -1 without an input box, 1 confirmed, 0 canceled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_text_input(
    title: *const c_char,
    sub: *const c_char,
    guide: *const c_char,
    initial: *const c_char,
    max_chars: c_int,
    min_chars: c_int,
    out: *mut c_char,
    cap: c_int,
) -> c_int {
    // SAFETY: the caller's strings.
    let request = unsafe {
        screens::TextRequest { title: bytes(title), subtitle: bytes(sub), guide: bytes(guide), initial: bytes(initial), max_chars, min_chars }
    };
    with(|c, h| c.hold(h, true));
    let typed = screens::text_input(request);
    with(|c, h| c.hold(h, false));
    match typed {
        screens::Typed::Unavailable => -1,
        screens::Typed::Cancelled => 0,
        screens::Typed::Text(_) if cap <= 0 => 0,
        screens::Typed::Text(text) => {
            let n = text.len().min(cap as usize - 1);
            // SAFETY: the buffer holds cap bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), n);
                out.add(n).write(0);
            }
            1
        }
    }
}

/// The user selector (front_android.c): -2 without a picker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_user_select(names: *const *const c_char, offered: *const c_int, n: c_int, def: c_int) -> c_int {
    let n = usize::try_from(n).unwrap_or(0);
    // SAFETY: the caller's n names and flags.
    let (names, offered): (Vec<_>, &[c_int]) = unsafe {
        ((0..n).map(|i| bytes(*names.add(i))).collect(), if n == 0 { &[] } else { std::slice::from_raw_parts(offered, n) })
    };
    with(|c, h| c.hold(h, true));
    // a native wait: a stop of all threads does not wait the screen out
    // SAFETY: the enter and its leave.
    unsafe { dm_thread_native_wait(1) };
    let picked = screens::user_select(&names, offered, def);
    // SAFETY: as above.
    unsafe { dm_thread_native_wait(0) };
    with(|c, h| c.hold(h, false));
    picked.unwrap_or(-2)
}

// ---- the controller applet's join screen ----

/// Runs the join screen (front_android.c, from the guest thread): 1 OK, 0 canceled, -2 without one.
/// `arg` is the `join::Arg` hid.rs passed to front_controller_support.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_controller_support(arg: *const c_void, count: *mut c_int) -> c_int {
    if !screens::has_controller_screen() || arg.is_null() {
        return -2;
    }
    // SAFETY: the only caller is hid.rs through front_controller_support, with an `Arg` it keeps.
    let arg = unsafe { &*arg.cast::<Arg>() }.clone();
    let handheld = hid::handheld();
    with(|c, h| {
        c.hold(h, true);
        c.open_join(h, arg, handheld, clock::now_ns());
    });
    if !screens::controller_screen(true) {
        join_button(0); // nothing to show: cancel
    }
    // SAFETY: the waits are the guest thread's.
    unsafe { dm_thread_native_wait(1) };
    let mut c = lock(&CONTROLLERS);
    while c.join.done == 0 {
        c = JOINED.wait(c).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    drop(c);
    // left without the lock: leaving waits out a stop under way
    // SAFETY: pairs with the enter above.
    unsafe { dm_thread_native_wait(0) };
    let players = with(|c, h| c.close_join(h, clock::now_ns()));
    if let Some(n) = players
        && !count.is_null()
    {
        // SAFETY: the caller's count.
        unsafe { count.write(n as c_int) };
    }
    screens::controller_screen(false);
    with(|c, h| c.hold(h, false));
    c_int::from(players.is_some())
}

/// The screen's state as text.
pub fn join_state() -> Vec<u8> {
    with(|c, _| c.join_state())
}

/// The screen's own buttons: 0 cancel, 1 OK, 2 the on-screen controls join.
pub fn join_button(what: c_int) {
    with(|c, _| {
        if !c.joining {
            return;
        }
        match what {
            0 => c.join.cancel(),
            1 => c.join.finish(),
            2 if c.join.first(Owner::Handheld) => crate::log!("controller applet: the on-screen controls join as player 1"),
            _ => {}
        }
    });
    JOINED.notify_all();
}

// ---- motion ----

/// DM_MOTION_SENS, the app's "Motion sensitivity", read once.
pub(crate) fn motion_env() {
    static READ: Once = Once::new();
    READ.call_once(|| {
        if let Some(f) = crate::env::get("DM_MOTION_SENS").and_then(|v| v.trim().parse().ok()) {
            SOURCES.set_sens(f);
        }
    });
}

/// One sample of a controller's own sensors (m/s², rad/s). A device without a player is dropped; the
/// phone's sensors stay player 1's fallback while no controller's motion arrives.
pub fn pad_motion(device: c_int, acc: [f32; 3], gyro: [f32; 3]) {
    with(|c, h| c.motion(h, device, acc, gyro, clock::now_ns()));
}

pub(crate) fn phone_shake(on: bool) {
    with(|c, h| c.shake(h, on));
}

// ---- rumble ----

/// Takes (player, intensity, sharpness).
type Vibrate = Box<dyn FnMut(c_int, f32, f32)>;
static LISTENING: AtomicBool = AtomicBool::new(false);
/// The motors to put out, and which players changed.
static PENDING: Mutex<([Motors; PLAYERS], u32)> = Mutex::new(([[super::rumble::IDLE; 2]; PLAYERS], 0));
static CHANGED: Condvar = Condvar::new();

/// Turns changes into vibrator calls, off the game's threads.
fn rumble_thread(gain: f32, mut vibrate: Vibrate) {
    let mut sent = [(0.0f32, 0.0f32); PLAYERS];
    loop {
        let mut pending = lock(&PENDING);
        while pending.1 == 0 {
            pending = CHANGED.wait(pending).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let (motors, dirty) = (pending.0, std::mem::take(&mut pending.1));
        drop(pending);
        for p in 0..PLAYERS {
            if dirty >> p & 1 == 0 {
                continue;
            }
            let l = level(&motors[p], gain);
            // no call for a change the vibrator cannot show
            if l.0 == sent[p].0 && (l.0 == 0.0 || l.1 == sent[p].1) {
                continue;
            }
            sent[p] = l;
            vibrate(p as c_int, l.0, l.1);
        }
    }
}

pub fn rumble_listening() -> bool {
    LISTENING.load(SeqCst)
}

/// Starts the rumble thread, once a process; `listener` makes the vibrator call on that thread.
pub fn rumble_listen(listener: impl FnOnce() -> Vibrate + Send + 'static) -> bool {
    if LISTENING.swap(true, SeqCst) {
        return false;
    }
    let gain = crate::env::get("DM_RUMBLE_GAIN")
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| v.clamp(0.0, 3.0));
    if std::thread::Builder::new().name("dm rumble".into()).spawn(move || rumble_thread(gain, listener())).is_err() {
        crate::log!("[RED] input: no rumble thread");
    }
    let on = crate::env::on("DM_RUMBLE", true);
    lock(&HAPTICS).init(
        Box::new(|p, m| {
            // under the haptics lock: copy and wake only
            let mut pending = lock(&PENDING);
            pending.0[p] = m;
            pending.1 |= 1 << p;
            CHANGED.notify_one();
        }),
        on,
    );
    let note = if on { "" } else { " (off: DM_RUMBLE=0)" };
    crate::log!("input: rumble goes to the launcher's vibrator callback{note}");
    true
}

/// Whether a player has a vibrator: that player's vibration is sent only while it has one.
pub fn rumble_route(player: c_int, on: bool) {
    if let Ok(p) = usize::try_from(player) {
        lock(&HAPTICS).route(p, on);
    }
}

// ---- the app's life ----

static LIFE: Mutex<Lifecycle> = Mutex::new(Lifecycle::new());

struct Android;

// SAFETY (all of them): plain calls into the host's C, made under the lifecycle lock as the only caller.
impl System for Android {
    fn focus(&mut self, state: i32) {
        unsafe { dm_focus_set(state) }
    }
    fn audio_suspend(&mut self, on: bool) {
        unsafe { dm_audio_suspend(on.into()) }
    }
    fn clock_freeze(&mut self, on: bool) {
        unsafe { guest_clock_freeze_for(1, on.into()) }
    }
    fn graphics_suspend(&mut self, on: bool) {
        crate::gfx::nvn::lifecycle::dm_gfx_suspend(on.into())
    }
    fn guest_suspend(&mut self, on: bool) {
        unsafe { dm_guest_suspend(on.into()) }
    }
    fn watchdog_hold(&mut self, on: bool) {
        unsafe { crash_watch_hold(on.into()) }
    }
    fn shaders_continue(&mut self) {
        unsafe { vka_pso_pause(0) }
    }
    fn input_release(&mut self) {
        with(|c, h| c.let_go(h));
    }
    fn rumble_suspend(&mut self, reason: u32, on: bool) {
        lock(&HAPTICS).suspend(reason, on);
    }
    fn memory_aside(&mut self, on: bool) {
        crate::asleep::background(on);
    }
}

pub fn lifecycle(event: c_int) {
    lock(&LIFE).event(&mut Android, event);
}

pub fn paused() -> bool {
    lock(&LIFE).paused().into()
}

pub fn audio_interrupt(on: bool) {
    lock(&LIFE).audio_interrupt(&mut Android, on);
}

pub fn audio_route_changed() {
    crate::log!("audio: the output device changed; opening the streams again");
    // SAFETY: callable from any thread.
    unsafe { dm_audio_reset() };
}

// ---- frame cap ----

pub fn fps_cap_set(fps: c_int) {
    // SAFETY: the source name lives for ever.
    unsafe { dm_fps_target_set(fps, c"the launcher's in-game panel".as_ptr()) };
}

/// "<cap> <rates> <game fps> <limit> 0". (The fifth was the heat cap, which this game does not have.)
pub fn fps_cap_status() -> String {
    // Only once the game is loaded: the limiters are looked for once, and a cap read before the
    // environment and profile are there would keep 0.
    let loaded = crate::sys::module("main").is_some_and(|m| !m.build_id().is_empty());
    let mut v = [0; 4];
    if loaded {
        // SAFETY: plain queries.
        v = unsafe { [dm_fps_target(), dm_fps_lock_rates(), crate::gfx::nvn::window::nvn_game_fps(), crate::frame_cap::nxhost_fps_limit_get()] };
    }
    format!("{} {} {} {} 0", v[0], v[1], v[2], v[3])
}
