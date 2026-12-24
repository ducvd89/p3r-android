//! The process and the phone: clocks, delayed and signal-driven work, the host's import tables, the
//! phone's model, and a stable sort for C.

use crate::procfs;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};

// ---- time: CLOCK_MONOTONIC in nanoseconds ----

pub fn timespec(ns: u64) -> libc::timespec {
    libc::timespec { tv_sec: (ns / 1_000_000_000) as _, tv_nsec: (ns % 1_000_000_000) as _ }
}

#[unsafe(no_mangle)]
pub extern "C" fn plat_clock_ns(clock: libc::clockid_t) -> u64 {
    let mut ts = timespec(0);
    // SAFETY: a valid out pointer.
    unsafe { libc::clock_gettime(clock, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Also what the NVN thunks' `mach_absolute_time` becomes.
#[unsafe(no_mangle)]
pub extern "C" fn plat_abs_time() -> u64 {
    plat_clock_ns(libc::CLOCK_MONOTONIC)
}

/// `plat_timebase_t`: ticks are nanoseconds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_timebase(tb: *mut [u32; 2]) {
    tb.write([1, 1]);
}

#[unsafe(no_mangle)]
pub extern "C" fn plat_wait_until(abs: u64) {
    let ts = timespec(abs);
    // SAFETY: a valid absolute time. The call returns its error number.
    while unsafe { libc::clock_nanosleep(libc::CLOCK_MONOTONIC, libc::TIMER_ABSTIME, &ts, std::ptr::null_mut()) } == libc::EINTR {}
}

/// How long ago the process was created, -1 unknown.
#[unsafe(no_mangle)]
pub extern "C" fn plat_process_age_ns() -> i64 {
    let mut b = [0u8; 1024];
    // Field 22: the start, in clock ticks after boot.
    let start = procfs::read_small(c"/proc/self/stat", &mut b)
        .and_then(|s| std::str::from_utf8(procfs::stat_field(s, 22)?).ok()?.parse::<u64>().ok());
    // SAFETY: no arguments of ours.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    match start {
        Some(start) if hz > 0 => plat_clock_ns(libc::CLOCK_BOOTTIME) as i64 - (start * (1_000_000_000 / hz as u64)) as i64,
        _ => -1,
    }
}

// ---- work on host threads ----

type Callback = unsafe extern "C" fn(*mut c_void);

/// A detached pthread. Not `std::thread`: callers may be on a guest thread's small stack.
unsafe fn spawn(f: extern "C" fn(*mut c_void) -> *mut c_void, arg: *mut c_void) -> bool {
    let mut t = 0;
    if libc::pthread_create(&mut t, std::ptr::null(), f, arg) != 0 {
        return false;
    }
    libc::pthread_detach(t);
    true
}

struct After {
    ns: u64,
    f: Callback,
    ctx: *mut c_void,
}

extern "C" fn run_after(p: *mut c_void) -> *mut c_void {
    // SAFETY: the box plat_after_ns made for this thread.
    let j = unsafe { Box::from_raw(p.cast::<After>()) };
    plat_wait_until(plat_abs_time().saturating_add(j.ns));
    // SAFETY: the caller's function and its argument.
    unsafe { (j.f)(j.ctx) };
    std::ptr::null_mut()
}

/// `f(ctx)` on a host thread after `ns`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_after_ns(ns: u64, f: Callback, ctx: *mut c_void) {
    let j = Box::into_raw(Box::new(After { ns, f, ctx }));
    if !spawn(run_after, j.cast()) {
        drop(Box::from_raw(j));
    }
}

const MAX_SIGNALS: usize = 8;
struct OnSignal {
    signal: AtomicI32,
    f: AtomicUsize,
    ctx: AtomicUsize,
}
static SIGNALS: [OnSignal; MAX_SIGNALS] =
    [const { OnSignal { signal: AtomicI32::new(0), f: AtomicUsize::new(0), ctx: AtomicUsize::new(0) } }; MAX_SIGNALS];
static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

/// The handler only writes the signal's number to a pipe.
extern "C" fn signal_to_pipe(sig: c_int) {
    // SAFETY: write is async-signal-safe; errno is put back.
    unsafe {
        let errno = *libc::__errno();
        let b = sig as u8;
        libc::write(SIGNAL_PIPE.load(Relaxed), (&raw const b).cast(), 1);
        *libc::__errno() = errno;
    }
}

extern "C" fn run_signals(read_end: *mut c_void) -> *mut c_void {
    // SAFETY: a NUL-terminated name.
    unsafe { super::threads::plat_thread_set_name(c"dm signals".as_ptr()) };
    let mut b = [0u8; 1];
    while procfs::read_fd(read_end as c_int, &mut b) == 1 {
        for s in &SIGNALS {
            let f = s.f.load(Acquire);
            if f != 0 && s.signal.load(Relaxed) == c_int::from(b[0]) {
                // SAFETY: stored by plat_on_signal as a Callback with its argument.
                unsafe { std::mem::transmute::<usize, Callback>(f)(s.ctx.load(Relaxed) as *mut c_void) };
            }
        }
    }
    std::ptr::null_mut()
}

/// `f(ctx)` on a host thread, where any call is allowed, whenever `sig` arrives.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_on_signal(sig: c_int, f: Callback, ctx: *mut c_void) {
    static LOCK: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
    let mut n = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if SIGNAL_PIPE.load(Relaxed) < 0 {
        let mut p = [0; 2];
        let ok = libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) == 0 && spawn(run_signals, p[0] as usize as *mut c_void);
        if !ok {
            die!("signal thread: cannot start");
        }
        SIGNAL_PIPE.store(p[1], Relaxed);
    }
    let Some(s) = SIGNALS.get(*n) else { die!("too many signal handlers") };
    s.signal.store(sig, Relaxed);
    s.ctx.store(ctx as usize, Relaxed);
    s.f.store(f as *const () as usize, Release);
    *n += 1;
    let mut sa: libc::sigaction = std::mem::zeroed();
    sa.sa_sigaction = signal_to_pipe as *const () as usize;
    sa.sa_flags = libc::SA_RESTART | libc::SA_ONSTACK;
    libc::sigemptyset(&mut sa.sa_mask);
    libc::sigaction(sig, &sa, std::ptr::null_mut());
}

// ---- the tables the loader reads ----

/// The bounds the linker puts around the sections `swhle`, `swforce` (`hle.h`, `hle.rs`) and `swnvn`.
#[cfg(not(test))]
fn table(name: &[u8]) -> Option<(*const u8, *const u8)> {
    unsafe extern "C" {
        static __start_swhle: u8;
        static __stop_swhle: u8;
        static __start_swforce: u8;
        static __stop_swforce: u8;
        static __start_swnvn: u8;
        static __stop_swnvn: u8;
    }
    match name {
        b"swhle" => Some((&raw const __start_swhle, &raw const __stop_swhle)),
        b"swforce" => Some((&raw const __start_swforce, &raw const __stop_swforce)),
        b"swnvn" => Some((&raw const __start_swnvn, &raw const __stop_swnvn)),
        _ => None,
    }
}

/// The tests link none of the C that fills the tables.
#[cfg(test)]
fn table(_name: &[u8]) -> Option<(*const u8, *const u8)> {
    None
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_table(name: *const c_char, size: *mut std::ffi::c_ulong) -> *const u8 {
    let (start, end) = table(CStr::from_ptr(name).to_bytes()).unwrap_or((std::ptr::null(), std::ptr::null()));
    let n = (end as usize).saturating_sub(start as usize);
    size.write(n as _);
    if n != 0 { start } else { std::ptr::null() }
}

// ---- the phone ----

unsafe fn put_str(out: *mut c_char, n: usize, s: &[u8]) {
    if n != 0 {
        let k = s.len().min(n - 1);
        std::ptr::copy_nonoverlapping(s.as_ptr(), out.cast(), k);
        *out.add(k) = 0;
    }
}

/// "maker model".
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_device_model(out: *mut c_char, n: usize) {
    let prop = |key: &CStr| {
        let mut v = [0 as c_char; libc::PROP_VALUE_MAX as usize];
        libc::__system_property_get(key.as_ptr(), v.as_mut_ptr());
        CStr::from_ptr(v.as_ptr()).to_bytes().to_vec()
    };
    let mut s = prop(c"ro.product.manufacturer");
    let model = prop(c"ro.product.model");
    if !s.is_empty() && !model.is_empty() {
        s.push(b' ');
    }
    s.extend(model);
    put_str(out, n, &s);
}

/// The commit the app was built from, as the launcher passes it; `out` is left alone without one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_build_commit(out: *mut c_char, n: usize) {
    if let Some(c) = crate::env::non_empty("DM_BUILD_COMMIT") {
        put_str(out, n, c.as_bytes());
    }
}

// ---- sorting ----

type Compare = unsafe extern "C" fn(*const c_void, *const c_void) -> c_int;

/// A merge sort, not Rust's: a comparison that is not a total order must not end the process.
unsafe fn merge_sort(a: *mut u8, t: *mut u8, n: usize, size: usize, cmp: Compare) {
    if n < 2 {
        return;
    }
    let half = n / 2;
    merge_sort(a, t, half, size, cmp);
    merge_sort(a.add(half * size), t, n - half, size, cmp);
    let (mut i, mut j) = (0, half);
    for k in 0..n {
        // Equal keys keep their order.
        let right = j < n && (i >= half || cmp(a.add(j * size).cast(), a.add(i * size).cast()) < 0);
        let from = if right { &mut j } else { &mut i };
        std::ptr::copy_nonoverlapping(a.add(*from * size), t.add(k * size), size);
        *from += 1;
    }
    std::ptr::copy_nonoverlapping(t, a, n * size);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sort_stable(base: *mut u8, n: usize, size: usize, cmp: Compare) -> c_int {
    let t = libc::malloc((n * size).max(1)).cast::<u8>();
    if t.is_null() {
        return -1;
    }
    merge_sort(base, t, n, size, cmp);
    libc::free(t.cast());
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    unsafe extern "C" fn by_first(a: *const c_void, b: *const c_void) -> c_int {
        c_int::from(*a.cast::<u8>()) - c_int::from(*b.cast::<u8>())
    }

    #[test]
    fn sort_is_stable() {
        for n in 0..40usize {
            let mut v: Vec<[u8; 2]> = (0..n).map(|i| [(i * 7 % 5) as u8, i as u8]).collect();
            let mut want = v.clone();
            want.sort_by_key(|p| p[0]);
            // SAFETY: n elements of 2 bytes.
            assert_eq!(unsafe { plat_sort_stable(v.as_mut_ptr().cast(), n, 2, by_first) }, 0);
            assert_eq!(v, want);
        }
    }

    static HITS: AtomicU32 = AtomicU32::new(0);
    unsafe extern "C" fn hit(ctx: *mut c_void) {
        HITS.fetch_add(ctx as u32, Relaxed);
    }

    #[test]
    fn delayed_and_signalled_work() {
        let t = plat_abs_time();
        // SAFETY: `hit` takes its argument as a number.
        unsafe {
            plat_after_ns(10_000_000, hit, 1 as *mut c_void);
            plat_on_signal(libc::SIGUSR2, hit, 100 as *mut c_void);
            libc::raise(libc::SIGUSR2);
        }
        while HITS.load(Relaxed) != 101 {
            assert!(plat_abs_time() - t < 2_000_000_000, "{}", HITS.load(Relaxed));
            plat_wait_until(plat_abs_time() + 1_000_000);
        }
        assert!(plat_abs_time() - t >= 10_000_000);
    }

    #[test]
    fn process_and_phone() {
        assert!(plat_process_age_ns() > -20_000_000 && plat_process_age_ns() < 600_000_000_000);
        let mut m = [0 as c_char; 64];
        let mut small = [0x7f as c_char; 4];
        // SAFETY: buffers of the lengths given.
        unsafe {
            plat_device_model(m.as_mut_ptr(), m.len());
            assert!(!CStr::from_ptr(m.as_ptr()).is_empty());
            plat_device_model(small.as_mut_ptr(), small.len());
            assert_eq!(small[3], 0);
        }
    }
}
