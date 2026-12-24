//! What the app's Java calls in libnxhost.so (`dev.p3r.Host`), and
//! what the host calls in the app's Java. `native` and `bridge` hold the entry points, one line each.

// the Mac builds only what its tests run
#![cfg_attr(any(not(target_os = "android"), test), allow(dead_code, unused_macros))]

/// A line of the run's log under the launcher's own tag, in one `write` so that another thread's line
/// cannot land inside it.
macro_rules! say {
    ($($a:tt)*) => { $crate::java::write_line(::core::format_args!($($a)*)) };
}

fn write_line(args: std::fmt::Arguments<'_>) {
    let line = format!("[nxlaunch] {args}\n");
    // SAFETY: a plain write of an initialized buffer to stderr.
    unsafe { libc::write(2, line.as_ptr().cast(), line.len()) };
}

mod env_list;
mod exit_record;
mod log_file;
mod placement;
mod window;

#[cfg(all(target_os = "android", not(test)))]
mod bridge;
#[cfg(all(target_os = "android", not(test)))]
mod native;
#[cfg(all(target_os = "android", not(test)))]
pub mod screens;
#[cfg(all(target_os = "android", not(test)))]
mod start;
