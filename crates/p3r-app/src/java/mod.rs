//! The entry points of `dev.p3r.Core` and `dev.p3r.Tools`: one line each, the work in the plain functions
//! above them. Strings cross as `p3r-jni` passes them; a null result is "nothing".

use p3r_jni::{Env, Object};

/// An entry point of `dev.p3r.Core`.
macro_rules! core {
    ($name:ident($env:ident $(, $arg:ident: $ty:ty)*) -> $result:ty $body:block) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(env: *mut ::std::ffi::c_void, _: ::p3r_jni::Object $(, $arg: $ty)*) -> $result {
            let $env = ::p3r_jni::Env::from_raw(env);
            $body
        }
    };
}

mod drivers;
mod game_files;
mod guide;
mod menu;
mod pads;
mod saves;
mod caller;
mod folder;
mod steam;
mod tools;
mod update;

/// A null string is empty.
fn text(env: Env, s: Object) -> String {
    env.string(s).unwrap_or_default()
}

fn optional(env: Env, s: Option<String>) -> Object {
    s.map_or(std::ptr::null_mut(), |s| env.new_string(&s))
}
