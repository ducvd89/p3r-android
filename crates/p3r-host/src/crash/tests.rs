//! On the phone: real faults, taken by hooks or reported by a forked child.

use super::*;
use std::sync::atomic::AtomicI32;

static PAGE: AtomicUsize = AtomicUsize::new(0);
static ORDER: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" fn declines(addr: *mut c_void, _: c_int, _: *mut c_void) -> c_int {
    if addr as usize == PAGE.load(SeqCst) + 8 {
        ORDER.fetch_add(1, SeqCst);
    }
    0
}

unsafe extern "C" fn opens_the_page(addr: *mut c_void, write: c_int, uc: *mut c_void) -> c_int {
    let page = PAGE.load(SeqCst);
    if addr as usize != page + 8 {
        return 0;
    }
    ORDER.fetch_add(10 * ORDER.load(SeqCst), SeqCst);
    WRITES.fetch_add(write, SeqCst);
    // The registers are where the context says, and the SIMD record is found.
    // SAFETY: the context of this signal.
    unsafe {
        assert!((*uc.cast::<libc::ucontext_t>()).uc_mcontext.pc != 0);
        assert_eq!((*context::plat_uc_fpsimd(uc)).magic, context::FPSIMD_MAGIC);
        libc::mprotect(page as *mut c_void, 4096, libc::PROT_READ | libc::PROT_WRITE);
        *libc::__errno() = libc::EINVAL;
    }
    1
}

/// The dirty tracker's shape: a write-protected page, hooks in order, the store run again.
#[test]
fn a_fault_hook_claims_a_write() {
    // SAFETY: a page of this test alone.
    unsafe {
        let size = libc::sysconf(libc::_SC_PAGESIZE) as usize;
        let p = libc::mmap(ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        PAGE.store(p as usize, SeqCst);
        dm_fault_hook_register(declines);
        dm_fault_hook_register(opens_the_page);
        crash_install();
        *libc::__errno() = 0;
        p.cast::<u64>().add(1).write_volatile(42);
        assert_eq!(*libc::__errno(), 0, "errno is the faulting code's");
        assert_eq!((p.cast::<u64>().add(1).read_volatile(), ORDER.load(SeqCst), WRITES.load(SeqCst)), (42, 11, 1));
        libc::mprotect(p, size, libc::PROT_NONE);
        assert_eq!(p.cast::<u64>().add(1).read_volatile(), 42);
        assert_eq!(WRITES.load(SeqCst), 1, "a read is not a write");
    }
}

/// Runs `f` in a forked child and returns what it wrote to stderr and how it ended.
fn in_child(f: fn()) -> (String, c_int) {
    // SAFETY: the child only faults and exits; it shares nothing back but the pipe.
    unsafe {
        let mut p = [0; 2];
        assert_eq!(libc::pipe(p.as_mut_ptr()), 0);
        let pid = libc::fork();
        if pid == 0 {
            libc::dup2(p[1], 2);
            // A child that hangs must not outlive the test.
            libc::signal(libc::SIGALRM, libc::SIG_DFL);
            libc::alarm(30);
            f();
            libc::_exit(0);
        }
        libc::close(p[1]);
        let mut text = Vec::new();
        let mut b = [0u8; 4096];
        loop {
            match crate::procfs::read_fd(p[0], &mut b) {
                0 => break,
                n => text.extend_from_slice(&b[..n]),
            }
        }
        libc::close(p[0]);
        let mut status = 0;
        libc::waitpid(pid, &mut status, 0);
        (String::from_utf8_lossy(&text).into_owned(), status)
    }
}

#[test]
fn a_crash_prints_its_report_and_dies_by_its_signal() {
    fn fault() {
        // SAFETY: installs the handlers in the child, then faults on purpose.
        unsafe {
            crash_install();
            ptr::without_provenance_mut::<u64>(16).write_volatile(1);
        }
    }
    let (text, status) = in_child(fault);
    for want in [
        "[dm] CRASH sig=11 addr=0x10 pc=",
        "\nx0=",
        "[dm] fault: code 1 (SEGV_MAPERR: nothing mapped there), write, ",
        "[dm] fault maps: ",
        "[dm] crash thread: not a guest thread; main build -",
        "[dm] bt:",
        "[dm] fp=",
        "[dm] stack scan sp=",
    ] {
        assert!(text.contains(want), "no {want:?} in:\n{text}");
    }
    // Handed on to the handler before ours: the default one, or the system's, which ends by the signal.
    assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSEGV, "{status:#x}\n{text}");
}

#[test]
fn an_abort_is_reported_and_raised_again() {
    fn abort() {
        // SAFETY: installs the handlers in the child, then aborts.
        unsafe {
            crash_install();
            libc::abort();
        }
    }
    let (text, status) = in_child(abort);
    assert!(text.contains("[dm] CRASH sig=6 "), "{text}");
    assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGABRT, "{status:#x}\n{text}");
}

#[test]
fn the_time_limits_end_a_run() {
    fn alarm() {
        // SAFETY: the child's own environment.
        unsafe {
            crash_install();
            libc::sigaction(libc::SIGALRM, &action(), ptr::null_mut());
            libc::setenv(c"DM_WATCH".as_ptr(), c"1".as_ptr(), 1);
            start_watchdogs();
            loop {
                libc::pause();
            }
        }
    }
    fn stall() {
        // SAFETY: as above.
        unsafe {
            crash_install();
            libc::setenv(c"DM_WATCH_STALL".as_ptr(), c"1".as_ptr(), 1);
            start_watchdogs();
            thread::sleep(std::time::Duration::from_secs(8));
        }
    }
    let ended_with = |status| libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 128 + libc::SIGALRM;
    let (text, status) = in_child(alarm);
    assert!(text.contains("[dm] CRASH sig=14 ") && ended_with(status), "{status:#x}\n{text}");
    let (text, status) = in_child(stall);
    let line = "[dm] [RED] watchdog: no progress since second 1, stuck at stage startup";
    assert!(text.contains(line) && ended_with(status), "{status:#x}\n{text}");
}
