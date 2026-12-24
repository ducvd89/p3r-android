//! Controllers.

use super::text;
use crate::pads::calls;
use p3r_jni::Object;

core!(Java_dev_p3r_Core_padSetup(env, stored: Object, name: Object, descriptor: Object) -> Object {
    env.new_string(&calls::setup(&text(env, stored), &text(env, name), &text(env, descriptor)))
});
core!(Java_dev_p3r_Core_padOrder(env, stored: Object, pads: Object) -> Object { env.new_strings(&calls::order(&text(env, stored), &env.strings(pads))) });
