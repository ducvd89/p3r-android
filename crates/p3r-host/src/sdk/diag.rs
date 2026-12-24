//! `nn::diag`: the game's log lines go into the host's, repeats counted; an abort says where it came from
//! and ends the process.

use crate::{hle_force, hle_force_big, sys};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, TryLockError};

unsafe extern "C" {
    // hle_os.c, loader.c, crash.c
    fn now_ns() -> u64;
    fn module_of(p: *const c_void) -> *const sys::Module;
    fn dm_backtrace(fp: u64);
}

/// The last line and how often it came again.
struct Repeat {
    last: [u8; 512],
    len: usize,
    count: u64,
    flushed_ns: u64,
}

static REPEAT: Mutex<Repeat> = Mutex::new(Repeat { last: [0; 512], len: 0, count: 0, flushed_ns: 0 });

impl Repeat {
    fn flush(&mut self) {
        if self.count != 0 {
            log!("[game] (last message repeated {} times)", self.count);
        }
        self.count = 0;
    }
}

/// Prints a pending repeat count before the log ends: at an abort, at exit, and in the crash handler,
/// which must not wait for the lock (`try_only`).
#[unsafe(no_mangle)]
pub extern "C" fn diag_flush_repeats(try_only: c_int) {
    let lock = if try_only != 0 {
        match REPEAT.try_lock() {
            Ok(g) => Some(g),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    } else {
        Some(REPEAT.lock().unwrap_or_else(|p| p.into_inner()))
    };
    if let Some(mut r) = lock {
        r.flush();
    }
}

extern "C" fn flush_at_exit() {
    diag_flush_repeats(1); // other threads still run: never wait
}

hle_force_big!(c"_ZN2nn4diag6detail7PutImplERKNS0_11LogMetaDataEPKcm", c"the game's log", fn put(_meta: *const c_void, s: *const u8, n: usize) {
    if s.is_null() {
        return;
    }
    // SAFETY: the game's line of `n` bytes.
    let mut line = unsafe { std::slice::from_raw_parts(s, n) };
    while let [rest @ .., b'\n' | 0] = line {
        line = rest;
    }
    if line.is_empty() {
        return;
    }
    let mut r = REPEAT.lock().unwrap_or_else(|p| p.into_inner());
    // SAFETY: no arguments.
    let now = unsafe { now_ns() };
    if r.len == line.len() && r.last[..r.len] == *line {
        // The first repeat: a count can now be pending when the process exits
        static AT_EXIT: AtomicBool = AtomicBool::new(false);
        if !AT_EXIT.swap(true, Relaxed) {
            // SAFETY: a function that lives as long as the process.
            unsafe { libc::atexit(flush_at_exit) };
        }
        r.count += 1;
        if now.saturating_sub(r.flushed_ns) >= 10_000_000_000 {
            r.flush();
            r.flushed_ns = now;
        }
        return;
    }
    r.flush();
    r.len = if line.len() <= r.last.len() { line.len() } else { 0 };
    let len = r.len;
    r.last[..len].copy_from_slice(&line[..len]);
    r.flushed_ns = now;
    let shown = &line[..line.iter().position(|&c| c == 0).unwrap_or(line.len())];
    log!("[game] {}", String::from_utf8_lossy(shown));
});

/// `lr` and `fp` are the game's, taken at the take-over's entry.
fn abort(result: u32, lr: u64, fp: u64) -> ! {
    diag_flush_repeats(0);
    // SAFETY: module_of takes any address; a module lives as long as the process.
    let module = unsafe { module_of(lr as *const c_void).as_ref() };
    let (name, at) = module.map_or(("?", lr), |m| (m.name(), lr - m.base_addr()));
    log!("game called nn::diag abort: Result {result:#x}, call site {name}+{at:#x}");
    // SAFETY: the walk checks every frame it reads.
    unsafe { dm_backtrace(fp) };
    die!("game aborted")
}

/// A take-over that needs its caller's return address and frame: `$moves` puts them into argument
/// registers, then `$inner` runs on the big stack.
macro_rules! with_caller {
    ($sym:literal, $why:literal, $inner:ident, $($moves:literal),+) => {
        const _: () = {
            #[unsafe(naked)]
            unsafe extern "C" fn entry() {
                ::core::arch::naked_asm!($($moves,)+ "adrp x16, {f}", "add x16, x16, :lo12:{f}", "b dm_bigstack_enter", f = sym $inner)
            }
            #[used]
            #[unsafe(link_section = "swforce")]
            static E: crate::hle::ForceEntry =
                crate::hle::ForceEntry { name: $sym.as_ptr(), f: entry as *const c_void, why: $why.as_ptr() };
        };
    };
}

/// # Safety
/// `result` is NULL or the game's Result.
unsafe extern "C" fn aborted(result: *const u32, lr: u64, fp: u64) {
    // SAFETY: the caller's promise.
    abort(unsafe { result.as_ref() }.copied().unwrap_or(0), lr, fp);
}
with_caller!(c"_ZN2nn4diag6detail9AbortImplEv", c"game aborted", aborted, "mov x0, xzr", "mov x1, x30", "mov x2, x29");
with_caller!(c"_ZN2nn4diag6detail9AbortImplEPKNS_6ResultE", c"game aborted (with Result)", aborted, "mov x1, x30", "mov x2, x29");

// An assert, an uncaught C++ exception or an SDK check. The message's format names the failure on its own;
// its arguments are in a va_list the host cannot format.
/// # Safety
/// The strings are NULL or C strings, `result` NULL or a Result.
unsafe extern "C" fn assertion(func: *const c_char, expr: *const c_char, file: *const c_char, line: c_int, result: *const u32, lr: u64, format: *const c_char, fp: u64) {
    let text = |p: *const c_char| {
        // SAFETY: the caller's promise.
        if p.is_null() { "?".into() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy() }
    };
    log!("[diag] abort at {}: {} ({}:{line}) message format {}", text(func), text(expr), text(file), text(format));
    // SAFETY: the caller's promise.
    abort(unsafe { result.as_ref() }.copied().unwrap_or(0), lr, fp);
}
with_caller!(c"_ZN2nn4diag6detail10VAbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_RSt9__va_list", c"SDK abort message", assertion, "mov x5, x30", "mov x7, x29");

hle_force!(c"_ZN2nn4diag12GetBacktraceEPmi", c"no frames", fn backtrace() -> c_int { 0 });
