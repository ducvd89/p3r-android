//! `dev.nxnative.android.Native`. Each entry point is one line; the JVM calls them with this thread's
//! env and live references of the types `Native.java` declares.

use super::{env_list, placement, screens, start, window::Held};
use crate::gfx::vk::ANativeWindow;
use crate::gfx::{framegen, present};
use crate::input::{launcher, sensors, touch};
use p3r_jni::{Env, Object};
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

type Jni = *mut c_void;

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: Jni, surface: Object) -> *mut ANativeWindow;
    fn ANativeWindow_release(window: *mut ANativeWindow);
}

/// A window's address: the reference is owned by [`Held`].
static WINDOW: Mutex<Held<usize>> = Mutex::new(Held::new());

fn held() -> std::sync::MutexGuard<'static, Held<usize>> {
    WINDOW.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_window(w: Option<usize>) {
    present::live::set_window(w.map_or(std::ptr::null_mut(), |w| w as *mut _));
}

pub(super) fn window_ready() {
    held().ready(host_window);
}

unsafe fn set_surface(env: Jni, surface: Object) {
    // a reference of the app's own, released when the next surface replaces it
    let window = (!surface.is_null()).then(|| ANativeWindow_fromSurface(env, surface)).filter(|w| !w.is_null());
    held().set(window.map(|w| w as usize), host_window, |old| ANativeWindow_release(old as *mut _));
}

/// Sets the game's environment, as the start will, and describes the driver it gives: the check makes the
/// process's first Vulkan device, and a driver reads some variables only then.
fn readiness(env: Env, entries: Object) -> Object {
    env_list::apply(&env.strings(entries), |_, _| {});
    env.new_string(&crate::gfx::device::readiness::report())
}

fn axes(env: Env, device: i32, axes: Object, values: Object) -> bool {
    let (a, v) = (env.ints(axes, 64), env.floats(values, 64));
    launcher::axes(device, &a, &v)
}

/// Six floats a control: kind, buttons, stick, x, y, r.
fn touch_controls_set(env: Env, floats: Object) -> i32 {
    let floats = env.floats(floats, touch::MAX_CONTROLS * 6);
    let controls: Vec<touch::Control> = floats
        .chunks_exact(6)
        .map(|c| touch::Control { kind: c[0] as i32, buttons: c[1] as u64, stick: c[2] as i32, x: c[3], y: c[4], r: c[5], label: [0; 8] })
        .collect();
    launcher::touch_controls_set(&controls) as i32
}

fn touch_controls_state(env: Env, pressed: Object, sticks: Object) {
    let (held, tilt) = launcher::touch_controls_state();
    let held: Vec<i64> = held.iter().map(|&b| b as i64).chain(std::iter::repeat(0)).take(touch::MAX_CONTROLS).collect();
    env.set_longs(pressed, &held);
    if env.array_length(sticks) >= tilt.len() {
        env.set_floats(sticks, &tilt);
    }
}

fn frame_rates(env: Env, out: Object) -> bool {
    if out.is_null() {
        return false;
    }
    let mut v = [0.0, 0.0, 0.0, 0.0, 0.0, -1.0];
    let n = env.array_length(out).min(v.len());
    let fresh = crate::gfx::fps::read(&mut v[..n]);
    env.set_floats(out, &v[..n]);
    fresh
}

/// The overlay's block in a direct buffer; null, or a size the buffer cannot hold, empties the slot.
fn overlay_set(env: Env, slot: i32, pixels: Object, w: i32, h: i32, stride: i32) -> bool {
    let fits = |capacity: usize| w > 0 && h > 0 && i64::from(stride) >= i64::from(w) * 4 && i64::from(stride) * i64::from(h) <= capacity as i64;
    match env.direct_buffer(pixels).filter(|&(_, capacity)| fits(capacity)) {
        Some((p, _)) => present::overlay::Ovl::nxhost_overlay_set(slot, p, w, h, stride),
        None => present::overlay::Ovl::nxhost_overlay_set(slot, std::ptr::null(), 0, 0, stride),
    }
}

fn frame_gen_status(env: Env) -> Object {
    let (state, reason) = framegen::status();
    env.new_string(&format!("{state} {reason}"))
}

macro_rules! export {
    ($(fn $name:ident($($arg:ident: $type:ty),*) $(-> $ret:ty)? $body:block)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name($($arg: $type),*) $(-> $ret)? $body
    )*};
}

export! {
    fn Java_dev_p3r_Host_start(e: Jni, _c: Object, args: Object, env: Object, log: Object, cwd: Object) -> i32 {
        let j = Env::from_raw(e);
        start::start(j, &j.strings(args), &j.strings(env), &j.string(log).unwrap_or_default(), &j.string(cwd).unwrap_or_default())
    }
    fn Java_dev_p3r_Host_note(e: Jni, _c: Object, line: Object) { say!("{}", Env::from_raw(e).string(line).unwrap_or_default()) }
    fn Java_dev_p3r_Host_readiness(e: Jni, _c: Object, env: Object) -> Object { readiness(Env::from_raw(e), env) }
    fn Java_dev_p3r_Host_setSurface(e: Jni, _c: Object, surface: Object) { set_surface(e, surface) }
    fn Java_dev_p3r_Host_deviceAdded(e: Jni, _c: Object, device: i32, name: Object, labelled: u8) -> i32 {
        launcher::device_added(device, Env::from_raw(e).string(name).as_deref(), labelled != 0)
    }
    fn Java_dev_p3r_Host_deviceRemoved(_e: Jni, _c: Object, device: i32) { launcher::device_removed(device) }
    fn Java_dev_p3r_Host_deviceSetup(e: Jni, _c: Object, device: i32, map: Object, dzl: f32, dzr: f32, rl: f32, rr: f32) {
        launcher::device_setup(device, &Env::from_raw(e).string(map).unwrap_or_default(), [dzl, dzr], [rl, rr])
    }
    fn Java_dev_p3r_Host_devicePlayer(_e: Jni, _c: Object, device: i32) -> i32 { launcher::device_player(device) }
    fn Java_dev_p3r_Host_keyMeaning(_e: Jni, _c: Object, device: i32, code: i32) -> i32 { launcher::key_meaning(device, code) }
    fn Java_dev_p3r_Host_deviceFirst(e: Jni, _c: Object, device: i32, name: Object) -> i32 {
        launcher::device_first(device, Env::from_raw(e).string(name).as_deref())
    }
    fn Java_dev_p3r_Host_key(_e: Jni, _c: Object, device: i32, code: i32, down: u8) -> u8 { launcher::key(device, code, down != 0).into() }
    fn Java_dev_p3r_Host_axes(e: Jni, _c: Object, device: i32, ids: Object, values: Object) -> u8 {
        axes(Env::from_raw(e), device, ids, values).into()
    }
    fn Java_dev_p3r_Host_touch2(_e: Jni, _c: Object, action: i32, pointer: i32, x: f32, y: f32, size: f32) {
        launcher::touch(action, pointer, x, y, size)
    }
    fn Java_dev_p3r_Host_touchTune(_e: Jni, _c: Object, pair: i32, diagonal: i32, slide: u8, method: i32, contact: i32) {
        launcher::touch_tune(touch::Feel { pair, diagonal, dpad_slide: slide != 0, method, contact })
    }
    // where the picture lies in the view matters only to touch-screen fingers, which the game lacks
    fn Java_dev_p3r_Host_touchLayout(_e: Jni, _c: Object, w: f32, h: f32, _px: f32, _py: f32, _pw: f32, _ph: f32) {
        launcher::touch_screen(w, h)
    }
    fn Java_dev_p3r_Host_touchControlsEnable(_e: Jni, _c: Object, on: u8) { launcher::touch_controls_enable(on != 0) }
    fn Java_dev_p3r_Host_touchControlsSet(e: Jni, _c: Object, controls: Object) -> i32 { touch_controls_set(Env::from_raw(e), controls) }
    fn Java_dev_p3r_Host_touchControlsState(e: Jni, _c: Object, pressed: Object, sticks: Object) {
        touch_controls_state(Env::from_raw(e), pressed, sticks)
    }
    fn Java_dev_p3r_Host_padMotion(_e: Jni, _c: Object, device: i32, ax: f32, ay: f32, az: f32, gx: f32, gy: f32, gz: f32) -> u8 {
        launcher::pad_motion(device, [ax, ay, az], [gx, gy, gz]);
        1
    }
    fn Java_dev_p3r_Host_motionStart(_e: Jni, _c: Object) -> u8 { sensors::start().into() }
    fn Java_dev_p3r_Host_motionStop(_e: Jni, _c: Object) { sensors::stop() }
    fn Java_dev_p3r_Host_motionRotation(_e: Jni, _c: Object, rotation: i32) { sensors::set_rotation(rotation) }
    fn Java_dev_p3r_Host_lifecycle(_e: Jni, _c: Object, event: i32) { launcher::lifecycle(event) }
    fn Java_dev_p3r_Host_paused(_e: Jni, _c: Object) -> i32 { launcher::paused().into() }
    fn Java_dev_p3r_Host_audioInterrupt(_e: Jni, _c: Object, on: u8) { launcher::audio_interrupt(on != 0) }
    fn Java_dev_p3r_Host_audioRouteChanged(_e: Jni, _c: Object) { launcher::audio_route_changed() }
    fn Java_dev_p3r_Host_fps(e: Jni, _c: Object, out: Object) -> u8 { frame_rates(Env::from_raw(e), out).into() }
    fn Java_dev_p3r_Host_overlaySet(e: Jni, _c: Object, slot: i32, px: Object, w: i32, h: i32, stride: i32) -> u8 {
        overlay_set(Env::from_raw(e), slot, px, w, h, stride).into()
    }
    fn Java_dev_p3r_Host_overlayState(_e: Jni, _c: Object) -> i32 { present::overlay::Ovl::nxhost_overlay_state() }
    fn Java_dev_p3r_Host_presentationDeadlineSet(_e: Jni, _c: Object, ns: i64) {
        present::live::set_presentation_deadline(ns.max(0) as u64)
    }
    fn Java_dev_p3r_Host_picturePlace(_e: Jni, _c: Object, x: f32, y: f32) { present::live::set_picture_place(x, y) }
    fn Java_dev_p3r_Host_frameGenSet(_e: Jni, _c: Object, on: u8, multiplier: i32, target: i32, flow: i32) {
        framegen::set(on != 0, multiplier, target, flow)
    }
    fn Java_dev_p3r_Host_frameGenStatus(e: Jni, _c: Object) -> Object { frame_gen_status(Env::from_raw(e)) }
    fn Java_dev_p3r_Host_frameGenEnabled(_e: Jni, _c: Object) -> i32 { framegen::enabled().into() }
    fn Java_dev_p3r_Host_fpsCapSet(_e: Jni, _c: Object, fps: i32) { launcher::fps_cap_set(fps) }
    fn Java_dev_p3r_Host_fpsCapStatus(e: Jni, _c: Object) -> Object { Env::from_raw(e).new_string(&launcher::fps_cap_status()) }
    fn Java_dev_p3r_Host_fpsLimitSet(_e: Jni, _c: Object, fps: i32) { crate::frame_cap::nxhost_fps_limit_set(fps) }
    fn Java_dev_p3r_Host_ctrlState(e: Jni, _c: Object) -> Object { Env::from_raw(e).new_bytes(&launcher::join_state()) }
    fn Java_dev_p3r_Host_ctrlButton(_e: Jni, _c: Object, what: i32) { launcher::join_button(what) }
    fn Java_dev_p3r_Host_setRumbleListener(e: Jni, _c: Object, listener: Object) -> u8 {
        screens::rumble_listener(Env::from_raw(e), listener).into()
    }
    fn Java_dev_p3r_Host_rumbleRoute(_e: Jni, _c: Object, player: i32, on: u8) { launcher::rumble_route(player, on != 0) }
    fn Java_dev_p3r_Host_pinThreads(_e: Jni, _c: Object, separate_main: u8) -> i32 { placement::pin(separate_main != 0) }
    fn Java_dev_p3r_Host_unpinThreads(_e: Jni, _c: Object) -> i32 { placement::unpin() }
    fn Java_dev_p3r_Host_skipStatus(e: Jni, _c: Object) -> Object { Env::from_raw(e).new_string(&crate::gfx::replay::capi::skip_status()) }
    fn Java_dev_p3r_Host_warmStatus(_e: Jni, _c: Object) -> i32 { crate::gfx::replay::capi::warm_status() }
    fn Java_dev_p3r_Host_title(_e: Jni, _c: Object) -> i32 { crate::game_code::title() }
    fn Java_dev_p3r_Host_prewarmProgress(_e: Jni, _c: Object) -> i64 { crate::gfx::pso::capi::prewarm_progress() }
    fn Java_dev_p3r_Host_prewarmSkip(_e: Jni, _c: Object) { crate::gfx::pso::capi::prewarm_skip() }
}
