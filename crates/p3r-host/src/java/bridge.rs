//! What the second screen reads.

use p3r_jni::{Env, Object};
use std::ffi::c_void;

// SAFETY: the JVM calls it with this thread's env.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_p3r_Host_snapshot(env: *mut c_void, _: Object) -> Object {
    Env::from_raw(env).new_string(&crate::guide::snapshot())
}
