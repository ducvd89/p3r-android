//! `dev.p3r.Tools`. Its strings cross as UTF-8 byte arrays, a list's items separated by NUL.

use crate::tools;
use p3r_jni::{Env, Object};
use std::ffi::{c_int, c_void};
use std::fs::File;
use std::os::fd::FromRawFd;
use std::path::Path;
use std::ptr::null_mut;

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `static native int run(byte[] args, int fd)`: takes `fd` over.
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_Tools_run(env: *mut c_void, _: Object, args: Object, fd: c_int) -> c_int {
    let out = File::from_raw_fd(fd);
    let args: Vec<String> = Env::from_raw(env).bytes(args, usize::MAX).split(|b| *b == 0).map(text).collect();
    tools::run(&args, out)
}

/// `static native void cancel()`
#[unsafe(no_mangle)]
extern "C" fn Java_dev_p3r_Tools_cancel(_: *mut c_void, _: Object) {
    tools::cancel();
}

/// `static native byte[] packKeys(byte[] plans)`: null when the plans cannot be read.
#[unsafe(no_mangle)]
unsafe extern "C" fn Java_dev_p3r_Tools_packKeys(env: *mut c_void, _: Object, plans: Object) -> Object {
    let env = Env::from_raw(env);
    match tools::pack_keys(Path::new(&text(&env.bytes(plans, usize::MAX)))) {
        Some(rows) => env.new_bytes(rows.as_bytes()),
        None => null_mut(),
    }
}
