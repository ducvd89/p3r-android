//! The C interface and what ties the scheduler to the rest of the host: thread creation, the main
//! thread, and the calls other files make.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::SeqCst};

use super::pause::{self, NativeCtx};
use super::sched::*;
use super::svc::{self, Regs};
use super::{events, service, sync, yields};
use crate::env;
use crate::sys;

unsafe extern "C" {
    // thread.c: the thread's gate slot and SVC stack, its thread-local slots and its ID in them
    fn guest_thread_init();
    fn guest_thread_set_id(id: u64);
    fn guest_gate_stack(own_stack: c_int);
    // entry.S
    fn dm_thread_enter(entry: u64, arg: u64, sp: u64);
    // crash.c: the signal stack
    fn crash_thread_init();
    // hle_bigstack.c: the guest registers of a call that runs on the big stack
    fn dm_bigstack_guest_ctx(cur_sp: usize, sp: *mut u64, fp: *mut u64, lr: *mut u64, x19_28: *mut u64) -> c_int;
    // hle_os.c: where a thread stops while the app is suspended
    fn dm_guest_suspend_wait();
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // native/tls.c
    fn dm_host_work_ptr() -> *mut AtomicI32;
    // plat_android.c
    fn plat_thread_set_name(name: *const c_char);
    fn plat_qos_set_self(q: c_int) -> c_int;
}

/// `PLAT_QOS_USER_INTERACTIVE`: every guest thread runs at it, whatever its guest priority.
const QOS_INTERACTIVE: c_int = 0x21;
const GUEST_PTHREAD_STACK: usize = 1 << 20;

fn in_module(pc: u64) -> bool {
    // The patch area counts too, after the image or before the base.
    sys::modules().iter().any(|m| {
        let b = m.base_addr();
        (pc >= b && pc < b + m.size as u64)
            || (m.patch_off < 0 && {
                let p = b.wrapping_add_signed(m.patch_off);
                pc >= p && pc < p + m.patch_len
            })
    })
}

/// The guest registers of the HLE call that is about to block.
#[inline(never)]
fn capture() -> NativeCtx {
    let sp: usize;
    // SAFETY: reads the stack pointer.
    unsafe { std::arch::asm!("mov {}, sp", out(reg) sp) };
    let mut c = NativeCtx::default();
    // SAFETY: the outputs are `c`'s fields; x19_28 has room for 10.
    if unsafe { dm_bigstack_guest_ctx(sp, &mut c.sp, &mut c.fp, &mut c.lr, c.x19_28.as_mut_ptr()) } != 0 {
        c.ok = true;
        c.x18 = pause::slot18();
    }
    c
}

/// The SDK's name of a thread: `ThreadType` (CreateThread's argument) holds a pointer to it at 0x1a0.
pub fn thread_name(arg: u64, handle: u32, buf: &mut [u8; 48]) -> &str {
    if arg == 0 {
        return if handle == MAIN_HANDLE { "main thread" } else { "?" };
    }
    let mut p = [0u8; 8];
    if !sys::mem_read(arg.wrapping_add(0x1a0), &mut p)
        || u64::from_le_bytes(p) == 0
        || !sys::mem_read(u64::from_le_bytes(p), &mut buf[..47])
    {
        return "?";
    }
    buf[47] = 0;
    let n = buf.iter().position(|&c| c == 0).unwrap_or(47);
    match std::str::from_utf8(&buf[..n]) {
        Ok(s) => s,
        // A name cut in a character, or not UTF-8: what reads.
        Err(e) => std::str::from_utf8(&buf[..e.valid_up_to()]).unwrap_or("?"),
    }
}

/// The host's own view of a new thread: visible to Android's tools by the guest's name, which is set
/// before StartThread.
fn set_host_name(handle: u32, arg: u64) {
    use std::io::Write;
    let mut nb = [0u8; 48];
    let mut out = [0u8; 64];
    let _ = write!(&mut out[..63], "{handle:#x} {}", thread_name(arg, handle, &mut nb));
    // SAFETY: NUL-terminated: the last byte is never written.
    unsafe { plat_thread_set_name(out.as_ptr().cast()) };
}

extern "C" fn thread_main(p: *mut c_void) -> *mut c_void {
    // SAFETY: the record `create_thread` made; it is freed only after this thread exits.
    let me = unsafe { &*p.cast::<Shared>() };
    set_current(me);
    {
        let mut l = lock();
        // SAFETY: plain calls on the calling thread.
        unsafe {
            plat_qos_set_self(QOS_INTERACTIVE);
            l.me(me.tid).sys_tid = libc::gettid();
            me.host_work.store(dm_host_work_ptr(), SeqCst);
        }
    }
    // SAFETY: the start-up of a guest thread, on that thread, in the C's order. guest_gate_stack
    // gives the rest of this pthread stack, below its frame, to the thread's SVCs: nothing here may
    // be live below this function's frame once the guest runs.
    unsafe {
        crash_thread_init();
        guest_thread_init();
        guest_thread_set_id(me.tid.id());
        guest_gate_stack(1);
    }
    svc::wait_start(me);
    set_host_name(me.handle, me.arg);
    // SAFETY: the SDK's entry, argument and stack. It does not return: the guest ends with ExitThread.
    unsafe { dm_thread_enter(me.entry, me.arg, me.stack_top) };
    die!("guest thread entry returned");
}

/// CreateThread(_, entry, arg, stack top, priority, core) -> handle.
fn create_thread(regs: Regs) {
    let x = |i| regs.get(i);
    // Core -2 is the process's default ideal core, 0 for this game; the mask is that core alone, as
    // on Horizon.
    let core = (x(5) as i32).max(0);
    let (sh, handle, tid) = {
        let mut l = lock();
        let r = l.new_thread(x(1), x(2), x(3) & !0xF, x(4) as i32, core, 1u64.wrapping_shl(core as u32));
        (std::ptr::from_ref(r.sh()), r.sh().handle, r.tid)
    };
    // SAFETY: attribute calls on a local; the thread gets its record, which outlives it. Detached:
    // the guest waits on the handle, nobody joins.
    unsafe {
        let mut a: libc::pthread_attr_t = std::mem::zeroed();
        libc::pthread_attr_init(&mut a);
        libc::pthread_attr_setstacksize(&mut a, GUEST_PTHREAD_STACK);
        libc::pthread_attr_setdetachstate(&mut a, libc::PTHREAD_CREATE_DETACHED);
        let mut pt: libc::pthread_t = 0;
        if libc::pthread_create(&mut pt, &a, thread_main, sh.cast_mut().cast()) != 0 {
            die!("pthread_create");
        }
        libc::pthread_attr_destroy(&mut a);
        // The handle is not with the guest yet: nothing has asked for this pthread.
        lock().me(tid).pt = pt;
    }
    regs.set(0, 0);
    regs.set(1, u64::from(handle));
}

fn life(num: u32, regs: Regs) {
    if num == 0x08 {
        create_thread(regs);
    } else {
        // No logging: some guest threads exit on a dozen KiB of stack. No value that needs dropping
        // is live here or above: pthread_exit does not return.
        svc::retire(cur());
        // SAFETY: ends the calling thread.
        unsafe { libc::pthread_exit(std::ptr::null_mut()) };
    }
}

/// Answers a thread or synchronization SVC; 0 when the number is not one. Every SVC comes through.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn svc_thread(num: c_int, regs: *mut u64) -> c_int {
    // SAFETY: the gate frame.
    let regs = unsafe { Regs::new(regs) };
    // SAFETY: hle_os.c's gate takes no argument.
    c_int::from(svc::svc(num as u32, regs, || unsafe { dm_guest_suspend_wait() }, life))
}

/// Registers the main thread and returns its handle, which nnosInitialize takes.
#[unsafe(no_mangle)]
pub extern "C" fn svc_thread_main_init() -> u32 {
    init_key();
    let notify = env::on("DM_MAIN_HANDOFF_NOTIFY", true);
    sync::set_handoff_notify(notify);
    if notify {
        log!("guest threads: notified same-core handoffs (DM_MAIN_HANDOFF_NOTIFY=1)");
    }
    pause::install(in_module);
    // Priority 44, core 0 and that core alone, as Horizon creates every thread.
    let me = svc::adopt(44, 0, 1);
    // SAFETY: plain calls on the calling thread; main.c ran guest_thread_init, and no guest code has
    // run yet.
    unsafe {
        plat_qos_set_self(QOS_INTERACTIVE);
        me.host_work.store(dm_host_work_ptr(), SeqCst);
        guest_thread_set_id(me.tid.id());
        plat_thread_set_name(c"0x1001 main thread".as_ptr());
    }
    log!("main guest thread {:#x} (priority 44)", me.handle);
    me.handle
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_thread_returned() {
    die!("guest thread entry function returned (Horizon requires ExitThread)");
}

/// The gate: an SVC or a spin pass begins, with its register frame.
#[unsafe(no_mangle)]
pub extern "C" fn thr_svc_enter(regs: *mut u64, pc: u64) {
    if let Some(me) = current() {
        pause::svc_enter(me, regs, pc);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn thr_svc_leave() {
    if let Some(me) = current() {
        pause::svc_leave(me);
    }
}

/// The calling guest thread's handle, 0 on a host thread. For signal handlers too.
#[unsafe(no_mangle)]
pub extern "C" fn thr_cur_handle() -> u32 {
    current().map_or(0, |c| c.handle)
}

/// The threads that count against the process's thread limit: created and not exited, not the host's.
#[unsafe(no_mangle)]
pub extern "C" fn thr_limit_used() -> c_int {
    lock().records().filter(|t| !t.exited && !t.host_owned).count() as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_is_guest_thread() -> c_int {
    c_int::from(current().is_some())
}

/// SleepThread's sleep, also for host hooks that stand for a call which blocks on hardware.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_sleep_ns(ns: i64) {
    if ns <= 0 {
        return;
    }
    // SAFETY: hle_os.c's gate: a suspended app does not sleep on host time.
    unsafe { dm_guest_suspend_wait() };
    yields::sleep(current(), ns as u64);
}

/// A gate's pass of a spin wait; the arguments name the loop, which nothing needs.
#[unsafe(no_mangle)]
pub extern "C" fn dm_spin_wait(_gate: u64, _site: u64) {
    if let Some(me) = current() {
        yields::spin_wait(me);
    }
}

/// hle_os.c calls it when its deterministic clock steps; no wait here runs on that clock.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_clock_advanced() {}

// ---- service calls ----

#[unsafe(no_mangle)]
pub extern "C" fn dm_thread_service_connect() {
    service::connect();
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_thread_service_request() {
    if let Some(me) = current() {
        service::request(me, &capture());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_thread_save_request() {
    if let Some(me) = current() {
        service::save_request(me, &capture());
    }
}

/// Brackets a blocking native HLE wait: 1 before it, 0 after. Leave without holding the wait's own
/// mutex: a paused thread parks here.
#[unsafe(no_mangle)]
pub extern "C" fn dm_thread_native_wait(entering: c_int) {
    let Some(me) = current() else { return };
    if entering != 0 {
        let c = capture();
        pause::native_enter(&mut lock(), me, &c);
    } else {
        pause::native_leave(&mut lock(), me);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_host_lock(m: *mut libc::pthread_mutex_t) {
    // SAFETY: the caller's mutex.
    unsafe { service::host_lock(m, capture) };
}

// ---- events ----

#[unsafe(no_mangle)]
pub extern "C" fn hle_new_event(write_end: *mut u32) -> u32 {
    let (r, w) = events::new_event(!write_end.is_null());
    if let Some(w) = w {
        // SAFETY: not null, by `new_event`'s argument; the caller's output.
        unsafe { write_end.write(w) };
    }
    r
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_dup_readable_handle(h: u32) -> u32 {
    events::dup_readable(h)
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_signal_event_handle(write_end: u32) -> c_int {
    c_int::from(events::signal_write_handle(write_end))
}

type CreateSystemEvent = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> u32;
type WritableHandle = unsafe extern "C" fn(*const c_void) -> u32;

fn sdk(at: &AtomicUsize, name: &CStr) -> usize {
    let mut p = at.load(SeqCst);
    if p == 0 {
        // SAFETY: a NUL-terminated symbol name.
        p = unsafe { guest_sym(name.as_ptr()) } as usize;
        if p == 0 {
            die!("the SDK has no {name:?}");
        }
        at.store(p, SeqCst);
    }
    p
}

/// Binds the guest SystemEvent at `ev` to a kernel event. On a guest thread: it runs SDK code.
#[unsafe(no_mangle)]
pub extern "C" fn hle_bind_system_event(ev: *mut c_void, autoclear: c_int) {
    if events::is_bound(ev as u64) {
        return;
    }
    if current().is_none() {
        die!("hle_bind_system_event must be called on a guest thread");
    }
    static CREATE: AtomicUsize = AtomicUsize::new(0);
    static HANDLE: AtomicUsize = AtomicUsize::new(0);
    let create = sdk(&CREATE, c"_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb");
    let handle = sdk(&HANDLE, c"_ZN2nn2os30GetWritableHandleOfSystemEventEPKNS0_15SystemEventTypeE");
    // SAFETY: the SDK's functions of these signatures, on a guest thread, not under our lock (they
    // make SVCs).
    let wh = unsafe {
        let create: CreateSystemEvent = std::mem::transmute(create);
        let handle: WritableHandle = std::mem::transmute(handle);
        let r = create(ev, autoclear, 1);
        if r != 0 {
            die!("CreateSystemEvent failed {r:#x}");
        }
        handle(ev)
    };
    events::bind(ev as u64, wh);
}

/// Signals a service-layer SystemEvent from any thread, binding it first (manual clear) on a guest one.
#[unsafe(no_mangle)]
pub extern "C" fn hle_signal_system_event(ev: *mut c_void) {
    if events::signal_bound(ev as u64) {
        return;
    }
    // A host thread signalling an event the game destroyed: binding needs SDK code, and the event is
    // gone anyway.
    if current().is_none() {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, SeqCst) {
            log!("[RED] SystemEvent {ev:p} signalled off a guest thread after the game destroyed it: skipped");
        }
        return;
    }
    hle_bind_system_event(ev, 0);
    if !events::signal_bound(ev as u64) {
        die!("SystemEvent {ev:p} still not found after binding");
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_signal_bound_system_event(ev: *mut c_void) -> c_int {
    c_int::from(events::signal_bound(ev as u64))
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_clear_system_event(ev: *mut c_void) {
    events::clear_bound(ev as u64);
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_system_event_binding(ev: *mut c_void) -> u64 {
    events::binding_id(ev as u64)
}

#[unsafe(no_mangle)]
pub extern "C" fn hle_signal_system_event_binding(binding: u64) -> c_int {
    c_int::from(events::signal_binding(binding))
}
