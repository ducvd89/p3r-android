//! The entry points of `dev.p3r.touch.Layouts`.

use super::{COUNT, ROW, Screen, arrange, carry, decode, encode, host_controls};
use p3r_jni::{Env, Object};
use std::ffi::c_void;

const LEN: usize = COUNT * ROW;

/// `static native void arrange(float[] screen, int sizePercent, float[] change, float[] placed)`: the screen
/// is width, height, density, the four insets (left, top, right, bottom) and the corner radius.
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_touch_Layouts_arrange(env: *mut c_void, _: Object, screen: Object, size: i32, change: Object, out: Object) {
    let env = Env::from_raw(env);
    let s = env.floats(screen, 8);
    let at = |i: usize| s.get(i).copied().unwrap_or(0.0);
    let s = Screen {
        width: at(0),
        height: at(1),
        density: at(2),
        left: at(3),
        top: at(4),
        right: at(5),
        bottom: at(6),
        corner: at(7),
    };
    env.set_floats(out, &arrange(s, size, &env.floats(change, LEN)));
}

/// `static native int host(float[] placed, float width, float height, float[] controls)`: how many floats
/// of `controls` it filled.
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_touch_Layouts_host(env: *mut c_void, _: Object, placed: Object, w: f32, h: f32, out: Object) -> i32 {
    let env = Env::from_raw(env);
    let controls = host_controls(&env.floats(placed, LEN), w, h);
    env.set_floats(out, &controls);
    controls.len() as i32
}

/// `static native String encode(float[] change)`
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_touch_Layouts_encode(env: *mut c_void, _: Object, change: Object) -> Object {
    let env = Env::from_raw(env);
    env.new_string(&encode(&env.floats(change, LEN)))
}

/// `static native void decode(String text, float[] change)`
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_touch_Layouts_decode(env: *mut c_void, _: Object, text: Object, out: Object) {
    let env = Env::from_raw(env);
    env.set_floats(out, &decode(&env.string(text).unwrap_or_default()));
}

/// `static native boolean carry(String own, String all, float width, float height, float[] change)`: false
/// when the earlier app's layout has nothing for this screen.
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_touch_Layouts_carry(env: *mut c_void, _: Object, own: Object, all: Object, w: f32, h: f32, out: Object) -> u8 {
    let env = Env::from_raw(env);
    let text = |o| env.string(o).unwrap_or_default();
    let carried = carry(&text(own), &text(all), w, h);
    if let Some(v) = &carried {
        env.set_floats(out, v);
    }
    carried.is_some().into()
}
