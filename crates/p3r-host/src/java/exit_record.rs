//! The run's exit record (`ExitWatch.java`): the launcher writes `state=running` before the start, and how
//! the process ends is appended here, so that the launcher can tell the player what happened.
//!
//! The signal handler goes in before the host's own crash handler, which takes it as the handler before
//! its own: that one prints the crash into the log, then this one records it and hands on to debuggerd for
//! the tombstone. The handler makes only async-signal-safe calls.

use std::cell::UnsafeCell;
use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const SIGNALS: [c_int; 6] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGTRAP, libc::SIGABRT, libc::SIGFPE];
/// Above the highest of [`SIGNALS`].
const SLOTS: usize = 32;
const PATH_MAX: usize = 1024;

/// Written by [`install`] before the handler exists, read by it and by later threads.
struct Once<T>(UnsafeCell<T>);
// SAFETY: see above; the writer is alone.
unsafe impl<T> Sync for Once<T> {}

static PATH: Once<[u8; PATH_MAX]> = Once(UnsafeCell::new([0; PATH_MAX]));
static PREVIOUS: Once<[MaybeUninit<libc::sigaction>; SLOTS]> = Once(UnsafeCell::new([const { MaybeUninit::uninit() }; SLOTS]));
static CLAIMED: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// The first end wins: a crash after the game asked to stop says nothing new, nor does a second thread's.
static WRITTEN: AtomicBool = AtomicBool::new(false);

/// One record built without the heap.
struct Record {
    bytes: [u8; 160],
    len: usize,
}

impl Record {
    fn new() -> Record {
        Record { bytes: [0; 160], len: 0 }
    }

    fn text(mut self, s: &str) -> Record {
        for &b in s.as_bytes() {
            if self.len < self.bytes.len() {
                self.bytes[self.len] = b;
                self.len += 1;
            }
        }
        self
    }

    fn number(mut self, mut v: u64, base: u64) -> Record {
        let mut digits = [0u8; 20];
        let mut k = digits.len();
        loop {
            k -= 1;
            digits[k] = b"0123456789abcdef"[(v % base) as usize];
            v /= base;
            if v == 0 {
                break;
            }
        }
        if base == 16 {
            self = self.text("0x");
        }
        for &d in &digits[k..] {
            if self.len < self.bytes.len() {
                self.bytes[self.len] = d;
                self.len += 1;
            }
        }
        self
    }

    fn signed(self, v: i32) -> Record {
        let r = if v < 0 { self.text("-") } else { self };
        r.number(u64::from(v.unsigned_abs()), 10)
    }

    fn append(&self) {
        if !INSTALLED.load(SeqCst) {
            return;
        }
        // SAFETY: the path is written and NUL-terminated once INSTALLED is set; open, write and close are
        // async-signal-safe and get valid buffers.
        unsafe {
            let fd = libc::open(PATH.0.get().cast(), libc::O_WRONLY | libc::O_APPEND | libc::O_CLOEXEC);
            if fd < 0 {
                return;
            }
            libc::write(fd, self.bytes.as_ptr().cast(), self.len);
            libc::close(fd);
        }
    }
}

/// Remembers the record's file and takes the fault signals. False for an empty or too long path, or when
/// already installed.
pub fn install(path: &str) -> bool {
    if path.is_empty() || path.len() >= PATH_MAX || path.contains('\0') || CLAIMED.swap(true, SeqCst) {
        return false;
    }
    // SAFETY: claimed, so this is the only writer, and nothing reads before INSTALLED; the actions are
    // zeroed and then filled in as sigaction wants them.
    unsafe {
        std::ptr::copy_nonoverlapping(path.as_ptr(), PATH.0.get().cast(), path.len());
        INSTALLED.store(true, SeqCst);
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigemptyset(&mut action.sa_mask);
        for sig in SIGNALS {
            libc::sigaction(sig, &action, (*PREVIOUS.0.get())[sig as usize].as_mut_ptr());
        }
    }
    true
}

/// The host returned from the game.
pub fn host_exit(code: i32) {
    Record::new().text("state=host_exit\nrc=").signed(code).text("\n").append();
}

/// The game asked for this end: no unexpected-exit notice.
pub fn stopped() {
    if !WRITTEN.swap(true, SeqCst) {
        Record::new().text("state=stopped\n").append();
    }
}

unsafe fn fault_address(info: *mut libc::siginfo_t) -> u64 {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    return (*info).si_addr() as u64;
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    return (*info).si_addr as u64;
}

unsafe extern "C" fn on_signal(sig: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    if !WRITTEN.swap(true, SeqCst) {
        let record = Record::new().text("state=native\nsig=").signed(sig).text("\naddr=").number(fault_address(info), 16);
        #[cfg(all(target_os = "android", target_arch = "aarch64"))]
        let record = record.text("\npc=").number((*context.cast::<libc::ucontext_t>()).uc_mcontext.pc, 16);
        record.text("\n").append();
    }
    let _ = context;
    // On to the handler before this one. A fault returns and runs the instruction again into it; an
    // abort has to be raised again.
    libc::sigaction(sig, (*PREVIOUS.0.get())[sig as usize].as_ptr(), std::ptr::null_mut());
    if sig != libc::SIGABRT {
        return;
    }
    let mut unblock: libc::sigset_t = std::mem::zeroed();
    libc::sigemptyset(&mut unblock);
    libc::sigaddset(&mut unblock, sig);
    libc::pthread_sigmask(libc::SIG_UNBLOCK, &unblock, std::ptr::null_mut());
    libc::raise(sig);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(r: &Record) -> &str {
        std::str::from_utf8(&r.bytes[..r.len]).unwrap()
    }

    #[test]
    fn numbers_are_written_by_hand() {
        let r = Record::new().number(0, 10).text(" ").number(0xdead_beef, 16).text(" ").signed(-7).text(" ").number(u64::MAX, 10);
        assert_eq!(text(&r), "0 0xdeadbeef -7 18446744073709551615");
        assert_eq!(Record::new().text(&"x".repeat(500)).number(12, 10).len, 160);
    }

    /// In a child process: the handler records the fault and the process still dies of the same signal.
    #[test]
    fn an_abort_is_recorded_and_handed_on() {
        let path = std::env::temp_dir().join(format!("p3r-exit-record-{}", std::process::id()));
        std::fs::write(&path, "state=running\n").unwrap();
        let name = path.to_str().unwrap();
        // SAFETY: the child makes only async-signal-safe calls (install and raise) and never returns.
        let child = unsafe { libc::fork() };
        if child == 0 {
            install(name);
            // SAFETY: ends the child.
            unsafe {
                libc::signal(libc::SIGALRM, libc::SIG_DFL);
                libc::alarm(10);
                libc::raise(libc::SIGABRT);
                libc::_exit(0);
            }
        }
        assert!(child > 0);
        let mut status = 0;
        // SAFETY: waits for the child just made.
        assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
        assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGABRT, "status {status}");
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(written.starts_with(&format!("state=running\nstate=native\nsig={}\naddr=0x", libc::SIGABRT)), "{written}");
    }
}
