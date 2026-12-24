//! The crash report, the page-fault hooks the write-protect dirty tracking relies on, and the watchdog.
//!
//! The report runs in a signal handler: it takes no lock of the host, allocates nothing and writes with
//! `write(2)` from the stack. The parts that are C (the thread dump, the memory owners) print through
//! stdio, and are only called while stderr's lock can be had.

mod pac;
mod report;
#[cfg(test)]
mod tests;

pub use pac::dm_host_has_pac;

use crate::plat::{context, process::plat_abs_time};
use crate::{env, sys};
use report::{Hex, Out, address, module_at, out, read_words};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Release, Ordering::SeqCst};
use std::sync::{Mutex, Once, OnceLock, PoisonError};
use std::{ptr, thread};

unsafe extern "C" {
    // hle_sdk16.c: the game log's pending "last message repeated" count; with `try_only`, never blocks.
    fn diag_flush_repeats(try_only: c_int);
    // Bionic
    static stderr: *mut libc::FILE;
    fn ftrylockfile(f: *mut libc::FILE) -> c_int;
    fn funlockfile(f: *mut libc::FILE);
}

// ---- hooks ----

const MAX_HOOKS: usize = 8;

/// Function pointers registered at start-up and read in the signal handler, in registration order.
struct Hooks {
    n: AtomicUsize,
    f: [AtomicUsize; MAX_HOOKS],
}

impl Hooks {
    const fn new() -> Hooks {
        Hooks { n: AtomicUsize::new(0), f: [const { AtomicUsize::new(0) }; MAX_HOOKS] }
    }

    fn add(&self, f: *const ()) -> bool {
        static ADDING: Mutex<()> = Mutex::new(());
        let _one = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
        let n = self.n.load(Acquire);
        if n >= MAX_HOOKS {
            return false;
        }
        self.f[n].store(f as usize, Release);
        self.n.store(n + 1, Release);
        true
    }

    fn all(&self) -> impl Iterator<Item = usize> + '_ {
        self.f[..self.n.load(Acquire)].iter().map(|f| f.load(Acquire))
    }
}

type FaultHook = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;
type Explain = unsafe extern "C" fn(*mut c_void);
type WritePrep = unsafe extern "C" fn(*mut c_void, usize);
type ThreadLine = unsafe extern "C" fn(*mut c_char, usize) -> c_int;
type Dump = unsafe extern "C" fn();

static FAULT_HOOKS: Hooks = Hooks::new();
static EXPLAINERS: Hooks = Hooks::new();
static WRITE_PREPS: Hooks = Hooks::new();
static DUMP: AtomicUsize = AtomicUsize::new(0);
static WAIT_DUMP: AtomicUsize = AtomicUsize::new(0);
static THREAD_LINE: AtomicUsize = AtomicUsize::new(0);

/// A hook gets each SIGSEGV and SIGBUS before the report, in registration order; 1 = handled, and the
/// instruction runs again. It runs in the signal handler: table lookups, atomics and `mprotect` only.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fault_hook_register(f: FaultHook) {
    if !FAULT_HOOKS.add(f as *const ()) {
        die!("too many page fault hooks");
    }
}

/// What an owner of guest memory knows about a fault address no hook claimed, for the report.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fault_explain_register(f: Explain) {
    EXPLAINERS.add(f as *const ());
}

/// A hook run before the host writes guest memory itself.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_write_prep_register(f: WritePrep) {
    if !WRITE_PREPS.add(f as *const ()) {
        die!("too many host pre-write hooks");
    }
}

/// Before a system call writes into guest memory: to the kernel a write-protected page is EFAULT, not a
/// fault the hooks would see.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_guest_write_prepare(addr: *mut c_void, len: usize) {
    for f in WRITE_PREPS.all() {
        std::mem::transmute::<usize, WritePrep>(f)(addr, len);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn crash_set_dump_hook(f: Dump) {
    DUMP.store(f as *const () as usize, Release);
}

#[unsafe(no_mangle)]
pub extern "C" fn crash_set_wait_dump(f: Dump) {
    WAIT_DUMP.store(f as *const () as usize, Release);
}

#[unsafe(no_mangle)]
pub extern "C" fn crash_set_thread_line(f: ThreadLine) {
    THREAD_LINE.store(f as *const () as usize, Release);
}

/// Whether stderr's stdio lock can be had within a second: a stuck thread may hold it, and the C parts
/// of a report would hang on it.
fn stdio_free() -> bool {
    for _ in 0..100 {
        // SAFETY: the C library's stderr. The lock is recursive, so holding it already is fine.
        unsafe {
            if ftrylockfile(stderr) == 0 {
                funlockfile(stderr);
                return true;
            }
            libc::usleep(10_000);
        }
    }
    false
}

/// The thread states and the graphics side's wait points.
fn run_dumps() {
    if !stdio_free() {
        out!(&mut Out::new(2), "[dm] no thread dump: stderr has been held for 1 s\n");
        return;
    }
    for hook in [&DUMP, &WAIT_DUMP] {
        let f = hook.load(Acquire);
        if f != 0 {
            // SAFETY: stored from a `Dump`.
            unsafe { std::mem::transmute::<usize, Dump>(f)() };
        }
    }
}

// ---- the watchdog ----

static LAST_PROGRESS_NS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicBool = AtomicBool::new(false);

fn stage() -> &'static str {
    if FRAMES.load(SeqCst) == 0 { "startup" } else { "present frame" }
}

/// A frame was presented.
#[unsafe(no_mangle)]
pub extern "C" fn crash_watch_frame() {
    FRAMES.fetch_add(1, SeqCst);
    LAST_PROGRESS_NS.store(plat_abs_time(), SeqCst);
}

/// While the app is suspended nothing progresses on purpose: no stall is counted, and counting starts
/// again at the resume.
#[unsafe(no_mangle)]
pub extern "C" fn crash_watch_hold(on: c_int) {
    HELD.store(on != 0, SeqCst);
    LAST_PROGRESS_NS.store(plat_abs_time(), SeqCst);
}

/// The state on demand, without ending the process: what each guest thread waits on and the graphics
/// wait points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crash_dump_now(why: *const c_char) {
    let why = CStr::from_ptr(why).to_bytes();
    let mut o = Out::new(2);
    out!(&mut o, "[dm] state dump (");
    o.bytes(why);
    out!(&mut o, "): stage {}\n", stage());
    drop(o);
    run_dumps();
}

struct Watch {
    /// Seconds without a presented frame after which the process ends; 0 = never.
    end_after: u64,
    /// `DM_STALL_DUMP`: seconds after which the state is dumped, without ending; 0 = never.
    dump_after: u64,
}

fn watchdog(w: Watch) {
    // Which stall the dumps belong to, and how many it has had.
    let (mut armed_for, mut dumps) = (0, 0);
    loop {
        thread::sleep(std::time::Duration::from_millis(250));
        // The last progress first, then the time: the other way round, progress made between the two
        // reads would be later than "now" and read as an endless stall.
        let last = LAST_PROGRESS_NS.load(SeqCst);
        let now = plat_abs_time();
        if last > now {
            continue;
        }
        if HELD.load(SeqCst) {
            LAST_PROGRESS_NS.store(now, SeqCst);
            continue;
        }
        let idle = (now - last) / 1_000_000_000;
        // Again 10 s and 40 s into the same stall, so dumps can be compared: a spinning thread's counts
        // rise, a thread waiting for a signal nobody sends stays as it was. Loading before the first
        // frame is not a stall.
        if w.dump_after != 0 && FRAMES.load(SeqCst) > 0 {
            if armed_for != last {
                (armed_for, dumps) = (last, 0);
            }
            if dumps < 3 && idle >= w.dump_after + [0, 10, 40][dumps] {
                dumps += 1;
                log!("[RED] stall: no frame presented for {idle} s (dump {dumps} of 3)");
                // SAFETY: a literal.
                unsafe { crash_dump_now(c"stall".as_ptr()) };
            }
        }
        if w.end_after != 0 && idle >= w.end_after {
            log!("[RED] watchdog: no progress since second {idle}, stuck at stage {}", stage());
            run_dumps();
            // SAFETY: ends the process at once.
            unsafe { libc::_exit(128 + libc::SIGALRM) };
        }
    }
}

// ---- the report ----

/// The thread that is printing the report. Others that crash meanwhile wait for the process to end, so
/// reports do not interleave.
static OWNER: AtomicUsize = AtomicUsize::new(0);

unsafe fn gate(sig: c_int) {
    // A time limit after the report started: whichever thread it reaches, the report had its time.
    if sig == libc::SIGALRM && OWNER.load(SeqCst) != 0 {
        libc::_exit(128 + sig);
    }
    let me = libc::pthread_self() as usize;
    match OWNER.compare_exchange(0, me, SeqCst, SeqCst) {
        Ok(_) => {
            libc::alarm(15);
        }
        Err(owner) if owner == me => libc::_exit(128 + sig),
        Err(_) => loop {
            libc::pause();
        },
    }
}

/// The signals the handler takes and hands on.
const CAUGHT: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGTRAP, libc::SIGABRT];

/// The handlers before ours, for the tombstone.
static PREVIOUS: [OnceLock<libc::sigaction>; CAUGHT.len()] = [const { OnceLock::new() }; CAUGHT.len()];

/// The kernel's reason, and whether the access was a write: a write into a page a hook should have
/// released and one into unmapped memory look the same in pc and the registers.
unsafe fn fault_where(o: &mut Out, sig: c_int, si: &libc::siginfo_t, write: bool) {
    let code = match (sig, si.si_code) {
        (libc::SIGSEGV, 1) => "SEGV_MAPERR: nothing mapped there",
        (libc::SIGSEGV, 2) => "SEGV_ACCERR: mapped, no permission",
        (libc::SIGBUS, 1) => "BUS_ADRALN",
        (libc::SIGBUS, 2) => "BUS_ADRERR",
        (libc::SIGBUS, 3) => "BUS_OBJERR",
        _ => "other",
    };
    out!(
        o,
        "[dm] fault: code {} ({code}), {}, {} fault hooks did not claim it\n",
        si.si_code,
        if write { "write" } else { "read" },
        FAULT_HOOKS.n.load(Acquire)
    );
    report::maps_around(o, si.si_addr() as u64);
    o.flush();
    if stdio_free() {
        for f in EXPLAINERS.all() {
            std::mem::transmute::<usize, Explain>(f)(si.si_addr());
        }
    }
}

unsafe fn print_report(sig: c_int, si: &libc::siginfo_t, uc: *mut libc::ucontext_t) {
    let m = &(*uc).uc_mcontext;
    let addr = si.si_addr() as u64;
    diag_flush_repeats(1);
    let mut o = Out::new(2);
    let o = &mut o;
    out!(o, "[dm] CRASH sig={sig}");
    address(o, "addr", addr);
    address(o, "pc", m.pc);
    address(o, "lr", m.regs[30]);
    out!(o, " sp={}\n", Hex(m.sp));
    for (i, x) in m.regs[..29].iter().enumerate() {
        out!(o, "x{i}={}{}", Hex(*x), if i % 6 == 5 { "\n" } else { " " });
    }
    out!(o, "\n");
    if sig == libc::SIGSEGV || sig == libc::SIGBUS {
        fault_where(o, sig, si, context::was_write(uc));
    }
    // Which guest thread crashed and the game code it came from, and the build the game's offsets
    // belong to. The log digest reads this line.
    let mut line = [0u8; 200];
    let f = THREAD_LINE.load(Acquire);
    let guest = f != 0 && std::mem::transmute::<usize, ThreadLine>(f)(line.as_mut_ptr().cast(), line.len()) != 0;
    out!(o, "[dm] crash thread: ");
    match CStr::from_bytes_until_nul(&line) {
        Ok(l) if guest && !l.is_empty() => o.bytes(l.to_bytes()),
        _ => o.bytes(b"not a guest thread"),
    }
    let build = sys::module("main").map_or("", |m| m.build_id());
    out!(o, "; main build {}\n", if build.is_empty() { "-" } else { build });
    // The first words behind each register: a vtable prints as a module offset and names its class.
    for (i, &a) in m.regs[..29].iter().enumerate() {
        if a < 0x1_0000_0000 || a & 7 != 0 {
            continue;
        }
        let Some(words) = read_words::<6>(a) else { continue };
        out!(o, "[dm] *x{i}:");
        words.iter().for_each(|&w| address(o, "", w));
        out!(o, "\n");
    }
    report::backtrace(o, m.regs[29]);
    // What the frame chain misses when a return address was overwritten: the words around sp.
    let sp = if m.sp & 7 == 0 { m.sp } else { 0 };
    let word = |i: i64| read_words::<1>(sp.wrapping_add_signed(i * 8)).map(|w| w[0]);
    out!(o, "[dm] fp={}  0x100 bytes below sp:", Hex(m.regs[29]));
    for i in -32..0 {
        if sp == 0 {
            break;
        }
        out!(o, "{}{:x}", if (i + 32) % 4 == 0 { "\n[dm]   " } else { " " }, word(i).unwrap_or(0));
    }
    out!(o, "\n[dm] stack scan sp={}:", Hex(m.sp));
    let mut found = 0;
    for i in -32..512 {
        if sp == 0 || found >= 24 {
            break;
        }
        let Some(v) = word(i).filter(|&v| v >= 0x1_0000_0000 && v & 3 == 0) else { continue };
        if let Some(module) = module_at(v) {
            out!(o, " [{:+}]{}+{}", i * 8, module.name(), Hex(v.wrapping_sub(module.base_addr())));
            found += 1;
        }
    }
    out!(o, "\n");
    o.flush();
    run_dumps();
}

unsafe extern "C" fn on_crash(sig: c_int, si: *mut libc::siginfo_t, context_ptr: *mut c_void) {
    let errno = *libc::__errno();
    let uc = context_ptr.cast::<libc::ucontext_t>();
    let si = &*si;
    if sig == libc::SIGILL && dm_host_has_pac() == 0 {
        let m = &mut (*uc).uc_mcontext;
        if let Some([w]) = read_words::<1>(m.pc & !7) {
            let insn = (w >> ((m.pc & 4) * 8)) as u32;
            if pac::emulate(insn, &mut m.regs, &mut m.pc) {
                *libc::__errno() = errno;
                return;
            }
        }
    }
    if sig == libc::SIGSEGV || sig == libc::SIGBUS {
        let write = c_int::from(context::was_write(uc));
        for f in FAULT_HOOKS.all() {
            if std::mem::transmute::<usize, FaultHook>(f)(si.si_addr(), write, context_ptr) != 0 {
                *libc::__errno() = errno;
                return;
            }
        }
    }
    gate(sig);
    print_report(sig, si, uc);
    // Hand on to the handler that was there before (the system's, behind ART's libsigchain), so the
    // phone also writes a tombstone. A fault returns and runs the instruction again into it; abort is
    // raised again. SIGALRM, the time limits, ends here.
    let previous = CAUGHT.iter().position(|&s| s == sig).and_then(|i| PREVIOUS[i].get());
    if let Some(previous) = previous.filter(|p| p.sa_sigaction != libc::SIG_IGN) {
        libc::sigaction(sig, previous, ptr::null_mut());
        if sig != libc::SIGABRT {
            return;
        }
        let mut unblock: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut unblock);
        libc::sigaddset(&mut unblock, sig);
        // The handler runs with `sig` blocked.
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &unblock, ptr::null_mut());
        libc::raise(sig);
    }
    libc::_exit(128 + sig);
}

// ---- installing ----

const ALT_STACK: usize = 65536;

unsafe extern "C" fn free_alt_stack(p: *mut c_void) {
    let off = libc::stack_t { ss_sp: ptr::null_mut(), ss_flags: libc::SS_DISABLE, ss_size: 0 };
    libc::sigaltstack(&off, ptr::null_mut());
    libc::free(p);
}

/// The signal stack is per thread: every guest thread calls this when it starts, so that a stack
/// overflow still prints. Freed when the thread exits (the game starts many short-lived ones).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crash_thread_init() {
    static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();
    let key = *KEY.get_or_init(|| {
        let mut k = 0;
        if libc::pthread_key_create(&mut k, Some(free_alt_stack)) != 0 {
            die!("cannot create the signal stack key");
        }
        k
    });
    if !libc::pthread_getspecific(key).is_null() {
        return;
    }
    let stack = libc::stack_t { ss_sp: libc::malloc(ALT_STACK), ss_flags: 0, ss_size: ALT_STACK };
    if stack.ss_sp.is_null() {
        die!("signal stack allocation failed");
    }
    libc::sigaltstack(&stack, ptr::null_mut());
    libc::pthread_setspecific(key, stack.ss_sp);
}

unsafe fn action() -> libc::sigaction {
    let mut sa: libc::sigaction = std::mem::zeroed();
    sa.sa_sigaction = on_crash as *const () as usize;
    sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    sa
}

/// The time limits the environment asks for.
unsafe fn start_watchdogs() {
    let limit = env::get("DM_WATCH");
    if let Some(s) = &limit {
        libc::alarm(env::atoi(s).max(0) as u32);
    }
    let stall = env::get("DM_WATCH_STALL");
    let end_after = match &stall {
        Some(s) if env::atoi(s) > 0 => env::atoi(s) as u64,
        _ if limit.is_some() || stall.is_some() => 15,
        _ => 0,
    };
    let w = Watch { end_after, dump_after: env::int("DM_STALL_DUMP", 0).max(0) as u64 };
    if w.end_after != 0 || w.dump_after != 0 {
        LAST_PROGRESS_NS.store(plat_abs_time(), SeqCst);
        if thread::Builder::new().spawn(move || watchdog(w)).is_err() {
            die!("watchdog thread");
        }
    }
}

/// The handlers, and the watchdogs when asked for: `DM_WATCH=<s>` ends the run after s seconds,
/// `DM_WATCH_STALL=<s>` after s seconds without a frame (15 with `DM_WATCH`), `DM_STALL_DUMP=<s>` only
/// dumps the state. A player's run has none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crash_install() {
    static ONCE: Once = Once::new();
    crash_thread_init();
    ONCE.call_once(|| {
        let sa = action();
        libc::sigaction(libc::SIGALRM, &sa, ptr::null_mut());
        start_watchdogs();
        // In an app ART's libsigchain keeps its own handler in front: it takes faults of its own code
        // and passes on those of the guest's plain pthreads, with SA_ONSTACK kept.
        for (i, &sig) in CAUGHT.iter().enumerate() {
            let mut previous: libc::sigaction = std::mem::zeroed();
            libc::sigaction(sig, ptr::null(), &mut previous);
            let _ = PREVIOUS[i].set(previous);
            libc::sigaction(sig, &sa, ptr::null_mut());
        }
    });
}

/// The frame chain from `fp` as a `[dm] bt:` line.
#[unsafe(no_mangle)]
pub extern "C" fn dm_backtrace(fp: u64) {
    report::backtrace(&mut Out::new(2), fp);
}

/// The tests link none of the C.
#[cfg(test)]
mod stand_in {
    #[unsafe(no_mangle)]
    extern "C" fn module_of(_: *const std::ffi::c_void) -> *const u8 {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn diag_flush_repeats(_: std::ffi::c_int) {}
    // loader.c's module table, for `sys::modules`.
    #[unsafe(no_mangle)]
    static g_mod: usize = 0;
    #[unsafe(no_mangle)]
    static g_nmod: std::ffi::c_int = 0;
}
