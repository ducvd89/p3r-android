//! What each thread was doing when a run failed: the crash report's line for the crashed thread, and
//! the dump the watchdog and the crash handler print.

use std::ffi::{CStr, c_char, c_int};
use std::fmt::{self, Write};
use std::sync::atomic::Ordering::SeqCst;

use super::host::thread_name;
use super::sched::*;
use super::sync::{guest_handle, ld32};
use crate::sys;

#[repr(C)]
struct PlatRegs {
    x: [u64; 29],
    fp: u64,
    lr: u64,
    sp: u64,
    pc: u64,
    cpsr: u64,
}

unsafe extern "C" {
    // plat_android.c. Between suspend and resume only memory reads may run: the stopped thread may
    // hold any lock.
    fn plat_thread_suspend(t: usize) -> c_int;
    fn plat_thread_get_regs(t: usize, r: *mut PlatRegs) -> c_int;
    fn plat_thread_resume(t: usize);
    fn plat_thread_cpu_us(t: usize) -> i64;
    fn plat_threads(list: *mut *mut usize, n: *mut u32) -> c_int;
    fn plat_threads_release(list: *mut usize, n: u32);
    // hle_audren.c: the audio renderer's state; a stalled audio clock hangs on its render thread
    fn dm_audren_dump();
}

/// A line built without allocating; what does not fit is cut.
struct Line {
    b: [u8; 900],
    n: usize,
}

impl Line {
    fn new() -> Self {
        Line { b: [0; 900], n: 0 }
    }
    fn text(&self) -> &str {
        match std::str::from_utf8(&self.b[..self.n]) {
            Ok(s) => s,
            Err(e) => std::str::from_utf8(&self.b[..e.valid_up_to()]).unwrap_or(""),
        }
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let k = s.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        Ok(())
    }
}

macro_rules! add {
    ($l:expr, $($a:tt)*) => { let _ = write!($l, $($a)*); };
}

/// An address as module+offset where it is in one.
fn address(out: &mut Line, a: u64) {
    match sys::modules().iter().find(|m| a >= m.base_addr() && a < m.base_addr() + m.size as u64) {
        Some(m) => {
            add!(out, "{}+{:#x}", m.name(), a - m.base_addr());
        }
        None => {
            // SAFETY: dladdr only looks the address up; the strings it gives live with their library.
            unsafe {
                let mut i: libc::Dl_info = std::mem::zeroed();
                let found = libc::dladdr(a as *const _, &mut i) != 0;
                if found && !i.dli_sname.is_null() {
                    let s = CStr::from_ptr(i.dli_sname).to_str().unwrap_or("?");
                    add!(out, "{s}+{:#x}", a.wrapping_sub(i.dli_saddr as u64));
                } else if found && !i.dli_fname.is_null() {
                    // A stripped library: its offset, for addr2line on the unstripped one.
                    let s = CStr::from_ptr(i.dli_fname).to_str().unwrap_or("?");
                    let s = s.rsplit('/').next().unwrap_or(s);
                    add!(out, "{s}+{:#x}", a.wrapping_sub(i.dli_fbase as u64));
                } else {
                    add!(out, "{a:#x}");
                }
            }
        }
    }
}

/// The pc, lr and frame-pointer chain of a thread, stopped for as long as the reading takes.
fn backtrace(tid: usize, pcs: &mut [u64; 24]) -> usize {
    // SAFETY: a thread ID; nothing but memory reads runs until the resume.
    unsafe {
        if tid == 0 || plat_thread_suspend(tid) != 0 {
            return 0;
        }
        let mut r: PlatRegs = std::mem::zeroed();
        let mut n = 0;
        if plat_thread_get_regs(tid, &mut r) == 0 {
            pcs[0] = r.pc;
            pcs[1] = r.lr;
            n = 2;
            let mut fp = r.fp;
            while n < pcs.len() && fp != 0 {
                let mut f = [0u8; 16];
                if !sys::mem_read(fp, &mut f) {
                    break;
                }
                let next = u64::from_le_bytes(f[..8].try_into().unwrap_or_default());
                pcs[n] = u64::from_le_bytes(f[8..].try_into().unwrap_or_default());
                n += 1;
                if next <= fp {
                    break;
                }
                fp = next;
            }
        }
        plat_thread_resume(tid);
        n
    }
}

fn log_frames(mut head: Line, pcs: &[u64]) {
    for &pc in pcs {
        // A return address signed by pointer authentication: user addresses have 39 bits.
        let pc = pc & ((1 << 39) - 1);
        if head.n > head.b.len() - 120 {
            break;
        }
        add!(head, " ");
        address(&mut head, pc);
    }
    log!("{}", head.text());
}

/// The lines about one record, made while the record cannot go away; the thread ID for a backtrace.
fn describe(s: &Sched, r: &Rec, state: &mut Line, wait: &mut Line, sched: &mut Line) -> usize {
    const KINDS: [&str; 5] = ["running/not waiting", "mutex", "condvar", "address", "sync object"];
    let sh = r.sh();
    let mut nb = [0u8; 48];
    add!(state, "thread {:#x} '{}'", sh.handle, thread_name(sh.arg, sh.handle, &mut nb));
    if r.host_owned {
        add!(state, " (host-created)");
    }
    // SAFETY: a thread ID; an exited one is not asked.
    let cpu = if r.exited { -1 } else { unsafe { plat_thread_cpu_us(r.sys_tid as usize) } };
    add!(state, " priority {} core {} mask {:#x} CPU {:.2}s svc {}", r.prio, r.core, r.mask, cpu as f64 / 1e6, sh.nsvc.load(SeqCst));
    if r.exited {
        add!(state, " exited");
    }
    if !r.started {
        add!(state, " not started");
    }
    add!(state, " waits: {} addr={:#x}", KINDS[r.wait as usize], r.waddr);
    // The words the wait is about: a lock's owner, a condition variable's key.
    let mut w = [0u8; 4];
    if r.wait == Wait::Mutex && sys::mem_read(r.waddr, &mut w) {
        add!(state, " owner {:#x}", u32::from_le_bytes(w) & !WAITERS_BIT);
    }
    if r.wait == Wait::CondVar {
        let mut k = [0u8; 4];
        if sys::mem_read(r.waddr, &mut w) && sys::mem_read(r.wkey, &mut k) {
            add!(state, " lock word {:#x} key {:#x}={:#x} wait #{}", u32::from_le_bytes(w), r.wkey, ld32(r.wkey), r.wseq);
        }
    }
    add!(state, " last svc {:#x} lr=", sh.last_svc.load(SeqCst));
    address(state, sh.last_lr.load(SeqCst));

    if r.exited || !r.started {
        return 0;
    }
    if r.wait != Wait::None {
        add!(wait, "waiting {:.3} s, timeout ", now_ns().saturating_sub(r.wait_since) as f64 / 1e9);
        if r.wait_ns < 0 {
            add!(wait, "none");
        } else {
            add!(wait, "{:.3} ms", r.wait_ns as f64 / 1e6);
        }
        // A waiter parked on a signalled object is a lost wake-up, and shows here.
        if r.wait == Wait::Sync {
            let mut b = [0u8; 4];
            for i in 0..r.whn.min(16) {
                if !sys::mem_read(r.whs + 4 * i as u64, &mut b) {
                    break;
                }
                let h = guest_handle(r.whs, i);
                match s.handle(h) {
                    Handle::EventR(e) => {
                        add!(wait, "; handle {h:#x} event signalled {}", u8::from(s.events[e as usize].signaled));
                    }
                    Handle::Thread(t) => {
                        add!(wait, "; handle {h:#x} thread exited {}", u8::from(s.rec(t).is_none_or(|t| t.exited)));
                    }
                    _ => {
                        add!(wait, "; handle {h:#x} of no waitable kind");
                    }
                }
            }
        }
    }
    let pause = sh.pause_req.load(SeqCst);
    if r.wait != Wait::None || !r.runnable() || r.nhand > 0 || r.cancel {
        add!(sched, "{}", if r.runnable() { "runnable" } else { "not runnable" });
        if sh.sleeping.load(SeqCst) {
            add!(sched, ", sleeping");
        }
        if r.native_wait > 0 {
            add!(sched, ", in a native wait (depth {})", r.native_wait);
        }
        if pause {
            add!(sched, ", pause asked for ({})", if r.paused { "stopped" } else { "not stopped yet" });
        }
        if r.cancel {
            add!(sched, ", a cancel is pending");
        }
        for &(by, epoch) in &r.hand[..r.nhand] {
            if let Some(b) = s.rec(by) {
                let live = b.sh().hand_epoch.load(SeqCst) == epoch;
                add!(sched, ", in the handoff of {:#x} ({})", b.sh().handle, if live { "under way" } else { "over" });
            }
        }
    }
    r.sys_tid as usize
}

/// Printed by the watchdog and the crash handler. The lock is taken if it can be; a process stuck
/// holding it is read without it.
#[unsafe(no_mangle)]
pub extern "C" fn svc_thread_dump() {
    let held = try_lock_for(200_000_000).is_some();
    let with = |f: &mut dyn FnMut(&Sched)| {
        match try_lock_for(if held { 200_000_000 } else { 0 }) {
            Some(l) => f(&l),
            // SAFETY: a best effort on a process that is failing: whoever holds the lock is stuck.
            None => f(unsafe { peek_unlocked() }),
        }
    };
    let mut slots = 0;
    with(&mut |s| {
        slots = s.threads.len();
        log!("handle table use {} / {MAX_H}, threads created so far {}", s.handles_used(), s.threads_made());
    });
    // SAFETY: no arguments; it prints.
    unsafe { dm_audren_dump() };
    // SAFETY: the calling thread's ID.
    let own = unsafe { libc::gettid() } as usize;
    for slot in 0..slots {
        let (mut state, mut wait, mut sched) = (Line::new(), Line::new(), Line::new());
        let (mut tid, mut handle) = (0, 0);
        with(&mut |s| {
            if let Some(r) = s.threads.get(slot).and_then(Option::as_deref) {
                handle = r.sh().handle;
                tid = describe(s, r, &mut state, &mut wait, &mut sched);
            }
        });
        if state.n == 0 {
            continue;
        }
        log!("{}", state.text());
        if wait.n > 0 {
            log!("  {handle:#x} wait: {}", wait.text());
        }
        if sched.n > 0 {
            log!("  {handle:#x} sched: {}", sched.text());
        }
        let mut pcs = [0; 24];
        let n = if tid != own { backtrace(tid, &mut pcs) } else { 0 };
        if n > 0 {
            let mut head = Line::new();
            add!(head, "  {handle:#x} at:");
            log_frames(head, &pcs[..n]);
        }
    }
    // The host's own threads: graphics, audio, movie decoding.
    let (mut list, mut count) = (std::ptr::null_mut::<usize>(), 0u32);
    // SAFETY: outputs are locals; the list is released below.
    if unsafe { plat_threads(&mut list, &mut count) } != 0 {
        return;
    }
    // SAFETY: `count` entries.
    for &t in unsafe { std::slice::from_raw_parts(list, count as usize) } {
        let mut guest = false;
        with(&mut |s| guest = s.records().any(|r| r.sys_tid as usize == t));
        if guest || t == own {
            continue;
        }
        let mut head = Line::new();
        add!(head, "host thread {t}");
        let mut path = [0u8; 48];
        let _ = std::io::Write::write_fmt(&mut &mut path[..47], format_args!("/proc/self/task/{t}/comm"));
        let mut name = [0u8; 32];
        // SAFETY: NUL-terminated path, a local buffer.
        let k = unsafe {
            let fd = libc::open(path.as_ptr().cast(), libc::O_RDONLY | libc::O_CLOEXEC);
            let k = if fd >= 0 { libc::read(fd, name.as_mut_ptr().cast(), name.len()) } else { 0 };
            if fd >= 0 {
                libc::close(fd);
            }
            k.max(0) as usize
        };
        if let Ok(s) = std::str::from_utf8(&name[..k]) {
            add!(head, " '{}'", s.trim_end());
        }
        let mut pcs = [0; 24];
        let n = backtrace(t, &mut pcs);
        if n > 0 {
            add!(head, ":");
            log_frames(head, &pcs[..n]);
        }
    }
    // SAFETY: the list `plat_threads` gave.
    unsafe { plat_threads_release(list, count) };
}

/// The crash report's line for the thread that crashed: its handle and name, the guest code that
/// called the host last and its last eight SVCs. 0 on a thread that is no guest thread. Takes no lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn svc_thread_crashed(b: *mut c_char, n: usize) -> c_int {
    let Some(me) = current() else { return 0 };
    let mut l = Line::new();
    let mut nb = [0u8; 48];
    add!(l, "thread {:#x} '{}', last svc {:#x} from ", me.handle, thread_name(me.arg, me.handle, &mut nb), me.last_svc.load(SeqCst));
    address(&mut l, me.last_lr.load(SeqCst));
    add!(l, ", last svcs");
    let count = me.nsvc.load(SeqCst);
    for i in count.saturating_sub(8)..count {
        add!(l, " {:#x}", me.svcs[(i & 7) as usize].load(SeqCst));
    }
    if count == 0 {
        add!(l, " none");
    }
    if n > 0 {
        let k = l.n.min(n - 1);
        // SAFETY: the caller's buffer of `n` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(l.b.as_ptr(), b.cast(), k);
            b.add(k).write(0);
        }
    }
    1
}
