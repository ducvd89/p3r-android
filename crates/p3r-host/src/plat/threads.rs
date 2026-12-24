//! Threads of this process by their kernel ID: names, stacks, stopping one to read its registers, CPU
//! time and priority.

use crate::procfs;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Once;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

type ThreadId = usize; // plat_thread_t

unsafe extern "C" {
    // Bionic
    fn pthread_gettid_np(t: libc::pthread_t) -> libc::pid_t;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_of(t: libc::pthread_t) -> ThreadId {
    pthread_gettid_np(t) as ThreadId
}

#[unsafe(no_mangle)]
pub extern "C" fn plat_thread_self() -> ThreadId {
    // SAFETY: no arguments.
    unsafe { libc::gettid() as ThreadId }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_set_name(name: *const c_char) {
    let name = if name.is_null() { c"" } else { CStr::from_ptr(name) };
    let b = procfs::thread_name_ascii(name.to_bytes());
    libc::pthread_setname_np(libc::pthread_self(), b.as_ptr().cast());
}

/// This thread's stack without its guard page. Bionic's range includes the guard below the stack; the
/// game is told this range as its main thread's stack and its garbage collector scans all of it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_stack(top: *mut u64, size: *mut u64) {
    let mut a: libc::pthread_attr_t = std::mem::zeroed();
    let mut lo: *mut c_void = std::ptr::null_mut();
    let (mut n, mut guard) = (0usize, 0usize);
    if libc::pthread_getattr_np(libc::pthread_self(), &mut a) == 0 {
        libc::pthread_attr_getstack(&a, &mut lo, &mut n);
        libc::pthread_attr_getguardsize(&a, &mut guard);
        libc::pthread_attr_destroy(&mut a);
    }
    if guard < n {
        lo = lo.byte_add(guard);
        n -= guard;
    }
    top.write((lo as usize + n) as u64);
    size.write(n as u64);
}

// ---- stopping a thread ----
//
// No ptrace: a real-time signal stops the thread in its handler, which saves the registers of its
// context and waits on a futex until the resume. One thread at a time. Between suspend and resume the
// stopped thread may hold any lock, so the caller only reads memory: no allocation, no stdio. The
// handler runs on the signal stack: the game's rewritten code parks registers below sp.

/// `plat_regs_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Regs {
    pub x: [u64; 29],
    pub fp: u64,
    pub lr: u64,
    pub sp: u64,
    pub pc: u64,
    pub cpsr: u64,
}

const IDLE: i32 = 0;
const ASKED: i32 = 1;
const STOPPED: i32 = 2;
const RESUME: i32 = 3;
const LEFT: i32 = 4;

struct Stop {
    state: AtomicI32,
    tid: AtomicI32,
    regs: UnsafeCell<Regs>,
}
// SAFETY: `regs` is written by the one thread asked, before it publishes STOPPED, and read only then.
unsafe impl Sync for Stop {}

static STOP: Stop = Stop {
    state: AtomicI32::new(IDLE),
    tid: AtomicI32::new(0),
    regs: UnsafeCell::new(Regs { x: [0; 29], fp: 0, lr: 0, sp: 0, pc: 0, cpsr: 0 }),
};
/// Held from a successful suspend to its resume.
static mut STOP_LOCK: libc::pthread_mutex_t = libc::PTHREAD_MUTEX_INITIALIZER;

fn stop_signal() -> c_int {
    // Past Bionic's reserved signals already.
    libc::SIGRTMIN() + 2
}

fn futex_wait(a: &AtomicI32, value: i32, timeout: Option<&libc::timespec>) {
    let t = timeout.map_or(std::ptr::null(), |t| t as *const libc::timespec);
    // SAFETY: an aligned futex word and a NULL or valid relative timeout.
    unsafe { libc::syscall(libc::SYS_futex, a.as_ptr(), libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG, value, t, 0usize, 0) };
}

fn futex_wake(a: &AtomicI32) {
    // SAFETY: an aligned futex word.
    unsafe { libc::syscall(libc::SYS_futex, a.as_ptr(), libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, i32::MAX, 0usize, 0usize, 0) };
}

unsafe extern "C" fn on_stop(_: c_int, _: *mut libc::siginfo_t, uc: *mut c_void) {
    let errno = *libc::__errno();
    if STOP.tid.load(SeqCst) == libc::gettid() {
        let m = &(*uc.cast::<libc::ucontext_t>()).uc_mcontext;
        let r = &mut *STOP.regs.get();
        r.x.copy_from_slice(&m.regs[..29]);
        (r.fp, r.lr, r.sp, r.pc, r.cpsr) = (m.regs[29], m.regs[30], m.sp, m.pc, m.pstate);
        // Lost to the requester's timeout when it fails: nothing waits for this thread.
        if STOP.state.compare_exchange(ASKED, STOPPED, SeqCst, SeqCst).is_ok() {
            futex_wake(&STOP.state);
            loop {
                let s = STOP.state.load(SeqCst);
                if s == RESUME {
                    break;
                }
                futex_wait(&STOP.state, s, None);
            }
            STOP.state.store(LEFT, SeqCst);
            futex_wake(&STOP.state);
        }
    }
    *libc::__errno() = errno;
}

fn install_stop_handler() {
    // SAFETY: a handler of the SA_SIGINFO shape.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_stop as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(stop_signal(), &sa, std::ptr::null_mut());
    }
}

fn give_up() {
    STOP.tid.store(0, SeqCst);
    STOP.state.store(IDLE, SeqCst);
    // SAFETY: locked by this thread.
    unsafe { libc::pthread_mutex_unlock(&raw mut STOP_LOCK) };
}

/// 0 = stopped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_suspend(t: ThreadId) -> c_int {
    static ONCE: Once = Once::new();
    if t == 0 || t == plat_thread_self() {
        return -1;
    }
    ONCE.call_once(install_stop_handler);
    libc::pthread_mutex_lock(&raw mut STOP_LOCK);
    STOP.state.store(ASKED, SeqCst);
    STOP.tid.store(t as i32, SeqCst);
    if libc::syscall(libc::SYS_tgkill, libc::getpid(), t as libc::pid_t, stop_signal()) != 0 {
        give_up();
        return -1;
    }
    // A thread that has the signal blocked never answers.
    let deadline = super::process::plat_abs_time() + 500_000_000;
    while STOP.state.load(SeqCst) == ASKED {
        let now = super::process::plat_abs_time();
        if now >= deadline {
            break;
        }
        let rel = libc::timespec { tv_sec: 0, tv_nsec: (deadline - now).min(10_000_000) as _ };
        futex_wait(&STOP.state, ASKED, Some(&rel));
    }
    if STOP.state.compare_exchange(ASKED, IDLE, SeqCst, SeqCst).is_ok() {
        give_up();
        return -1;
    }
    0
}

fn stopped(t: ThreadId) -> bool {
    STOP.tid.load(SeqCst) == t as i32 && STOP.state.load(SeqCst) == STOPPED
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_get_regs(t: ThreadId, r: *mut Regs) -> c_int {
    if !stopped(t) {
        return -1;
    }
    r.write(*STOP.regs.get());
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_resume(t: ThreadId) {
    if !stopped(t) {
        return;
    }
    STOP.state.store(RESUME, SeqCst);
    futex_wake(&STOP.state);
    loop {
        let s = STOP.state.load(SeqCst);
        if s == LEFT {
            break;
        }
        futex_wait(&STOP.state, s, None);
    }
    give_up();
}

// ---- a thread's state ----

/// 1 running, 2 stopped, 3 waiting, 4 uninterruptible, 5 halted; -1 unknown.
#[unsafe(no_mangle)]
pub extern "C" fn plat_thread_run_state(t: ThreadId) -> c_int {
    let mut path = [0u8; 48];
    let _ = std::io::Write::write_fmt(&mut &mut path[..47], format_args!("/proc/self/task/{t}/stat"));
    let mut b = [0u8; 512];
    let Ok(path) = CStr::from_bytes_until_nul(&path) else { return -1 };
    match procfs::read_small(path, &mut b).and_then(|s| procfs::stat_field(s, 3)) {
        Some(b"R") => 1,
        Some(b"T" | b"t") => 2,
        Some(b"S") => 3,
        Some(b"D") => 4,
        Some(b"Z" | b"X") => 5,
        _ => -1,
    }
}

/// CPU time of any thread in microseconds, -1 unknown.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_cpu_us(t: ThreadId) -> i64 {
    // The kernel's per-thread CPU clock of a thread ID: (~tid << 3) | CPUCLOCK_PERTHREAD | CPUCLOCK_SCHED.
    let clock = ((!(t as u32) << 3) | 4 | 2) as libc::clockid_t;
    let mut ts: libc::timespec = std::mem::zeroed();
    if libc::clock_gettime(clock, &mut ts) != 0 {
        return -1;
    }
    ts.tv_sec as i64 * 1_000_000 + ts.tv_nsec as i64 / 1000
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_thread_self_system_ns() -> i64 {
    const RUSAGE_THREAD: c_int = 1; // sys/resource.h
    let mut ru: libc::rusage = std::mem::zeroed();
    if libc::getrusage(RUSAGE_THREAD, &mut ru) != 0 {
        return 0;
    }
    ru.ru_stime.tv_sec as i64 * 1_000_000_000 + ru.ru_stime.tv_usec as i64 * 1000
}

/// Every thread of the process, in a list `plat_threads_release` frees.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_threads(list: *mut *mut ThreadId, n: *mut u32) -> c_int {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else { return -1 };
    let ids: Vec<ThreadId> = dir.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    let l = libc::malloc(size_of_val(ids.as_slice()).max(1)).cast::<ThreadId>();
    if l.is_null() {
        return -1;
    }
    std::ptr::copy_nonoverlapping(ids.as_ptr(), l, ids.len());
    list.write(l);
    n.write(ids.len() as u32);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_threads_release(list: *mut ThreadId, _n: u32) {
    libc::free(list.cast());
}

// ---- priority: the classes of plat.h as nice values ----

const QOS_UNSPECIFIED: u32 = 0;
const QOS_UTILITY: u32 = 0x11;
const QOS_USER_INITIATED: u32 = 0x19;
const QOS_USER_INTERACTIVE: u32 = 0x21;

fn nice_of(class: u32) -> c_int {
    // Android's THREAD_PRIORITY_DISPLAY, DEFAULT and BACKGROUND.
    match class {
        QOS_USER_INTERACTIVE => -4,
        QOS_UTILITY => 10,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_qos_set_self(class: u32) -> c_int {
    if libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as _, nice_of(class)) == 0 { 0 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_qos_of(t: libc::pthread_t) -> u32 {
    *libc::__errno() = 0;
    let nice = libc::getpriority(libc::PRIO_PROCESS, pthread_gettid_np(t) as _);
    match nice {
        _ if *libc::__errno() != 0 => QOS_UNSPECIFIED,
        ..0 => QOS_USER_INTERACTIVE,
        0 => QOS_USER_INITIATED,
        _ => QOS_UTILITY,
    }
}

/// No priority lending between the threads of an app.
#[unsafe(no_mangle)]
pub extern "C" fn plat_qos_override_start(_t: libc::pthread_t, _class: u32) -> *mut c_void {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn plat_qos_override_end(_lent: *mut c_void) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
    use std::sync::mpsc;

    #[test]
    fn suspend_reads_registers_and_resume_lets_go() {
        let (stop, count) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let (tx, rx) = mpsc::channel();
        let (s, c) = (stop.clone(), count.clone());
        let t = std::thread::spawn(move || {
            let (mut top, mut size) = (0, 0);
            // SAFETY: valid out pointers.
            unsafe { plat_thread_stack(&mut top, &mut size) };
            tx.send((plat_thread_self(), top, size)).unwrap();
            while !s.load(SeqCst) {
                c.fetch_add(1, SeqCst);
            }
        });
        let (tid, top, size) = rx.recv().unwrap();
        // SAFETY: nothing but reads between suspend and resume.
        unsafe {
            let mut r: Regs = std::mem::zeroed();
            for _ in 0..100 {
                assert_eq!(plat_thread_suspend(tid), 0);
                let got = plat_thread_get_regs(tid, &mut r);
                let a = count.load(SeqCst);
                std::thread::yield_now();
                let b = count.load(SeqCst);
                plat_thread_resume(tid);
                assert_eq!((got, a), (0, b), "the thread ran while stopped");
                assert!(r.pc != 0 && r.sp > top - size && r.sp <= top);
            }
            assert_eq!(plat_thread_get_regs(tid, &mut r), -1);
            assert_eq!(plat_thread_suspend(plat_thread_self()), -1);
            assert!(matches!(plat_thread_run_state(tid), 1 | 3));
            assert!(plat_thread_cpu_us(tid) > 0);
        }
        let before = count.load(SeqCst);
        while count.load(SeqCst) == before {}
        stop.store(true, SeqCst);
        t.join().unwrap();
    }

    #[test]
    fn a_thread_that_blocks_the_signal_times_out() {
        let (tx, rx) = mpsc::channel();
        let (done, wait) = mpsc::channel::<()>();
        let t = std::thread::spawn(move || {
            // SAFETY: blocks every signal on this thread only.
            unsafe {
                let mut all: libc::sigset_t = std::mem::zeroed();
                libc::sigfillset(&mut all);
                libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
            }
            tx.send(plat_thread_self()).unwrap();
            wait.recv().unwrap();
        });
        let tid = rx.recv().unwrap();
        // SAFETY: a thread of this process.
        assert_eq!(unsafe { plat_thread_suspend(tid) }, -1);
        done.send(()).unwrap();
        t.join().unwrap();
        let mut list = std::ptr::null_mut();
        let mut n = 0;
        // SAFETY: valid out pointers; the list is released once.
        unsafe {
            assert_eq!(plat_threads(&mut list, &mut n), 0);
            assert!(std::slice::from_raw_parts(list, n as usize).contains(&plat_thread_self()));
            plat_threads_release(list, n);
        }
    }
}
