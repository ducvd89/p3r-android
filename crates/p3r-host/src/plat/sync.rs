//! Waits: a counting semaphore and a condition wait, both against the monotonic clock.

use super::process::{plat_abs_time, timespec};
use std::ffi::{c_int, c_long};

unsafe extern "C" {
    // Bionic
    fn sem_clockwait(s: *mut libc::sem_t, clock: libc::clockid_t, abs: *const libc::timespec) -> c_int;
    fn pthread_cond_clockwait(
        cv: *mut libc::pthread_cond_t,
        mu: *mut libc::pthread_mutex_t,
        clock: libc::clockid_t,
        abs: *const libc::timespec,
    ) -> c_int;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sem_create(value: c_long) -> *mut libc::sem_t {
    let s = libc::malloc(size_of::<libc::sem_t>()).cast::<libc::sem_t>();
    if !s.is_null() && libc::sem_init(s, 0, value as u32) != 0 {
        libc::free(s.cast());
        return std::ptr::null_mut();
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sem_signal(s: *mut libc::sem_t) {
    libc::sem_post(s);
}

/// 0 = taken. A negative `ns` waits for ever.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sem_wait_ns(s: *mut libc::sem_t, ns: i64) -> c_int {
    let deadline = (ns >= 0).then(|| timespec(plat_abs_time().saturating_add(ns as u64)));
    loop {
        let r = match &deadline {
            None => libc::sem_wait(s),
            Some(t) => sem_clockwait(s, libc::CLOCK_MONOTONIC, t),
        };
        if r == 0 {
            return 0;
        }
        if *libc::__errno() != libc::EINTR {
            return -1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sem_destroy(s: *mut libc::sem_t) {
    if !s.is_null() {
        libc::sem_destroy(s);
        libc::free(s.cast());
    }
}

/// `pthread_cond_timedwait` for a time from now; returns its error number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_cond_timedwait_rel(
    cv: *mut libc::pthread_cond_t,
    mu: *mut libc::pthread_mutex_t,
    rel: *const libc::timespec,
) -> c_int {
    let rel = (*rel).tv_sec as u64 * 1_000_000_000 + (*rel).tv_nsec as u64;
    let t = timespec(plat_abs_time().saturating_add(rel));
    pthread_cond_clockwait(cv, mu, libc::CLOCK_MONOTONIC, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semaphore_and_condition_time_out() {
        // SAFETY: objects of this test alone.
        unsafe {
            let s = plat_sem_create(1);
            assert_eq!(plat_sem_wait_ns(s, -1), 0);
            let t = plat_abs_time();
            assert_eq!(plat_sem_wait_ns(s, 20_000_000), -1);
            assert!(plat_abs_time() - t >= 20_000_000);
            plat_sem_signal(s);
            assert_eq!(plat_sem_wait_ns(s, 0), 0);
            plat_sem_destroy(s);
            let mut cv = libc::PTHREAD_COND_INITIALIZER;
            let mut mu = libc::PTHREAD_MUTEX_INITIALIZER;
            libc::pthread_mutex_lock(&mut mu);
            let rel = libc::timespec { tv_sec: 0, tv_nsec: 5_000_000 };
            assert_eq!(plat_cond_timedwait_rel(&mut cv, &mut mu, &rel), libc::ETIMEDOUT);
            libc::pthread_mutex_unlock(&mut mu);
        }
    }
}
