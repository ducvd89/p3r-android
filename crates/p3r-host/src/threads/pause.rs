//! Pausing threads (SetThreadActivity, GetThreadContext3) and what makes it exact: the SVC gate's
//! entry and exit, the pause signal and the native HLE waits.
//!
//! A garbage collector stops the world with these: it pauses each thread, reads its registers for
//! roots and resumes it. A thread is stopped
//! - inside an SVC: at once, its context is the gate frame; if still paused when the SVC ends it
//!   waits at the exit;
//! - in guest code: `SIGUSR2`'s handler saves the registers and waits there for the resume (guest
//!   code holds no host locks, so the handler may take ours);
//! - in a native HLE wait whose guest registers are known: at once, and it waits before it returns;
//! - elsewhere in host code: not stopped; the signal is sent again until it is in one of the above.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use super::sched::*;
use super::sync::{hand_leave, handoff_changed};

/// `svc::ThreadContext` (arm64).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct HzContext {
    pub r: [u64; 29],
    pub fp: u64,
    pub lr: u64,
    pub sp: u64,
    pub pc: u64,
    pub pstate: u32,
    pub pad: u32,
    pub v: [u128; 32],
    pub fpcr: u32,
    pub fpsr: u32,
    pub tpidr: u64,
}
const _: () = assert!(std::mem::size_of::<HzContext>() == 0x320);

/// The guest registers at the entry of a native HLE wait. `ok` when they are exact: the wait was
/// entered on the host's big stack, which saved them at the guest's call. Registers read later in C or
/// Rust would be the host's, and a collector would miss a pointer held only in a callee-saved one, so
/// a thread in another native wait is not reported as paused.
#[derive(Clone, Copy, Default, Debug)]
pub struct NativeCtx {
    pub ok: bool,
    pub sp: u64,
    pub fp: u64,
    pub lr: u64,
    pub x18: u64,
    pub x19_28: [u64; 10],
}

/// Signalled when a thread becomes paused.
static PAUSED_CV: Cond = Cond::new();
/// `fn(u64) -> bool`: whether a program counter is in guest code.
static IN_GUEST: AtomicUsize = AtomicUsize::new(0);

/// The guest's x18: the rewriter keeps it in the thread's first slot (`plat_slots_t`), found through
/// Bionic's `TLS_SLOT_APP`. 0 on a thread that never set one. Reading never allocates.
pub fn slot18() -> u64 {
    let tp: *const *const u64;
    // SAFETY: tpidr_el0 is Bionic's thread pointer array; its third entry is null or this thread's
    // live slot block, whose first word is slot 18.
    unsafe {
        std::arch::asm!("mrs {}, tpidr_el0", out(reg) tp);
        let s = *tp.add(2);
        if s.is_null() { 0 } else { *s }
    }
}

fn now_paused(l: &mut Locked, t: Tid) {
    l.me(t).paused = true;
    PAUSED_CV.broadcast();
}

/// The gate: an SVC (or a spin wait's pass) is entered with its register frame.
pub fn svc_enter(me: &Shared, regs: *mut u64, pc: u64) {
    me.svc_pc.store(pc, SeqCst);
    me.svc_x18.store(slot18(), SeqCst);
    me.svc_regs.store(regs, SeqCst);
    me.svc_state.fetch_or(1, SeqCst);
    if me.pause_req.load(SeqCst) {
        let mut l = lock();
        if me.pause_req.load(SeqCst) && !l.me(me.tid).paused {
            now_paused(&mut l, me.tid);
        }
    }
}

fn stamp_return(me: &Shared) {
    if me.wake_ts_pending.swap(false, SeqCst) {
        me.hand_epoch_ns.store(now_ns(), SeqCst);
    }
    me.svc_gen.fetch_add(1, SeqCst);
    me.svc_regs.store(std::ptr::null_mut(), SeqCst);
}

/// The gate: the SVC returns to the guest. A paused thread waits here.
pub fn svc_leave(me: &Shared) {
    // Without a pause no lock: every other thread's SVC takes it.
    if me.svc_state.compare_exchange(1, 0, SeqCst, SeqCst).is_ok() {
        stamp_return(me);
        return;
    }
    let mut l = lock();
    while me.pause_req.load(SeqCst) {
        now_paused(&mut l, me.tid);
        l.wait(&me.pcv);
    }
    l.me(me.tid).paused = false;
    me.svc_state.fetch_and(!1, SeqCst);
    stamp_return(me);
}

// ---- native HLE waits ----

/// A blocking native wait is a guest blocking boundary, like a kernel wait.
pub fn native_enter(l: &mut Locked, me: &Shared, c: &NativeCtx) {
    let r = l.me(me.tid);
    if r.native_wait == 0 {
        r.nat = *c;
    }
    r.native_wait += 1;
    hand_leave(l, me);
    let r = l.me(me.tid);
    if r.nat.ok && me.pause_req.load(SeqCst) && !r.paused {
        now_paused(l, me.tid);
    }
}

/// The caller holds no other host mutex when this leaves an exact outermost wait: it may park here.
pub fn native_leave(l: &mut Locked, me: &Shared) {
    let r = l.me(me.tid);
    if r.native_wait == 0 {
        die!("unbalanced native HLE wait");
    }
    if r.native_wait > 1 {
        r.native_wait -= 1;
        return;
    }
    if r.nat.ok {
        while me.pause_req.load(SeqCst) {
            now_paused(l, me.tid);
            l.wait(&me.pcv);
        }
        let in_svc = me.svc_state.load(SeqCst) & 1 != 0;
        let r = l.me(me.tid);
        if !r.ctx_ok && !in_svc {
            r.paused = false;
        }
    }
    let r = l.me(me.tid);
    r.native_wait = 0;
    r.nat.ok = false;
}

// ---- SetThreadActivity and GetThreadContext3 ----

/// SetThreadActivity(thread, paused). Returns once a paused thread is stopped.
pub fn set_activity(me: &Shared, h: u32, pause: bool) -> u64 {
    let mut l = lock();
    let Some(t) = l.get_thread(h) else { return R_BAD_HANDLE };
    if t == me.tid {
        return R_BAD_STATE;
    }
    if !pause {
        let r = l.me(t);
        let sh = r.sh();
        sh.pause_req.store(false, SeqCst);
        sh.svc_state.fetch_and(!2, SeqCst);
        sh.pcv.broadcast();
        if !r.ctx_ok {
            r.paused = false;
        }
        return 0;
    }
    l.me(t).sh().pause_req.store(true, SeqCst);
    // A paused peer is no longer runnable for those waiting on a handoff.
    handoff_changed(&mut l);
    let r = l.me(t);
    let st = r.sh().svc_state.fetch_or(2, SeqCst);
    // Set from what holds now, not left as an earlier pause had it: an SVC's exit clears `paused`
    // only on its slow path. `ctx_ok`: still held in the signal's handler by an earlier pause.
    r.paused = !r.started || r.exited || st & 1 != 0 || r.ctx_ok || (r.native_wait > 0 && r.nat.ok);
    let t0 = now_ns();
    let mut warned = false;
    loop {
        // Looked up again after every wait: it may exit, and be freed, meanwhile.
        let Some(r) = l.rec(t) else { break };
        if r.paused || r.exited {
            break;
        }
        // Signalled under the lock, where a thread that has not exited is still there to signal.
        // SAFETY: the pthread of a live detached thread: its exit takes this lock first.
        unsafe { libc::pthread_kill(r.pt, libc::SIGUSR2) };
        l.wait_for(&PAUSED_CV, 100_000);
        if !warned && now_ns() - t0 > 1_000_000_000 {
            warned = true;
            log!("[RED] thread {h:#x} still not suspended after more than 1 second (stuck in host code?)");
        }
    }
    0
}

/// The registers of a stopped thread.
fn context(l: &Locked, t: Tid) -> HzContext {
    let mut o = HzContext::default();
    let Some(r) = l.rec(t) else { return o };
    let sh = r.sh();
    let frame = sh.svc_regs.load(SeqCst);
    if !frame.is_null() {
        // The gate frame: x0..x30, q0..q31 at +256, nzcv / fpsr / fpcr at +768 / +776 / +784 and
        // the gate block's sp at +792.
        // SAFETY: the frame of a thread stopped inside its SVC, at least 100 words. Read volatile:
        // the thread may still be writing its result registers.
        let g = |i: usize| unsafe { frame.add(i).read_volatile() };
        for i in 0..29 {
            o.r[i] = g(i);
        }
        // The frame's x18 is the host's.
        o.r[18] = sh.svc_x18.load(SeqCst);
        o.fp = g(29);
        o.lr = g(30);
        o.sp = g(99);
        o.pc = sh.svc_pc.load(SeqCst);
        o.pstate = g(96) as u32;
        for i in 0..32 {
            o.v[i] = u128::from(g(32 + 2 * i)) | u128::from(g(33 + 2 * i)) << 64;
        }
        o.fpsr = g(97) as u32;
        o.fpcr = g(98) as u32;
    } else if r.ctx_ok {
        o = r.ctx;
    } else if r.native_wait > 0 && r.nat.ok {
        o.r[18] = r.nat.x18;
        o.r[19..29].copy_from_slice(&r.nat.x19_28);
        o.fp = r.nat.fp;
        o.lr = r.nat.lr;
        o.sp = r.nat.sp;
        o.pc = r.nat.lr;
    }
    o
}

/// GetThreadContext3(out, thread): for a stopped thread only.
pub fn get_context(out: u64, h: u32) -> u64 {
    let l = lock();
    let Some(t) = l.get_thread(h) else { return R_BAD_HANDLE };
    if !l.rec(t).is_some_and(|r| r.paused) {
        return R_BAD_STATE;
    }
    let c = context(&l, t);
    // SAFETY: the guest's ThreadContext buffer.
    unsafe { (out as *mut HzContext).write_unaligned(c) };
    0
}

// ---- the signal ----

/// The vector registers, fpsr and fpcr the kernel put after the general ones.
///
/// # Safety
/// `uc` is the context a signal handler was given.
unsafe fn fpsimd(uc: *const libc::ucontext_t, o: &mut HzContext) {
    const MAGIC: u32 = 0x4650_8001;
    // `__reserved` follows pstate at the next multiple of 16: 4096 bytes of {magic, size} records.
    let base = ((&raw const (*uc).uc_mcontext.pstate) as usize + 8 + 15) & !15;
    let mut at = 0;
    while at + 8 <= 4096 {
        let magic = ((base + at) as *const u32).read();
        let size = ((base + at + 4) as *const u32).read() as usize;
        if magic == MAGIC {
            o.fpsr = ((base + at + 8) as *const u32).read();
            o.fpcr = ((base + at + 12) as *const u32).read();
            for i in 0..32 {
                o.v[i] = ((base + at + 16 + 16 * i) as *const u128).read();
            }
            return;
        }
        if magic == 0 || size < 8 {
            return;
        }
        at += size;
    }
}

/// Allocates nothing; takes only the scheduler's lock, and only in guest code.
extern "C" fn on_pause_signal(_sig: i32, _info: *mut libc::siginfo_t, uc: *mut libc::c_void) {
    let Some(me) = current() else { return };
    if !me.pause_req.load(SeqCst) || !me.svc_regs.load(SeqCst).is_null() {
        return;
    }
    let uc = uc as *const libc::ucontext_t;
    // SAFETY: the kernel's context of this signal.
    let m = unsafe { &(*uc).uc_mcontext };
    let in_guest = IN_GUEST.load(SeqCst);
    // SAFETY: only `install` stores the pointer, and installs the handler after.
    let in_guest: fn(u64) -> bool = unsafe { std::mem::transmute::<usize, fn(u64) -> bool>(in_guest) };
    if !in_guest(m.pc) {
        return; // in host code: the requester sends the signal again
    }
    // SAFETY: errno of this thread, kept across the calls below.
    let errno = unsafe { *libc::__errno() };
    let mut l = lock();
    if me.pause_req.load(SeqCst) {
        let r = l.me(me.tid);
        let c = &mut r.ctx;
        for i in 0..29 {
            c.r[i] = m.regs[i];
        }
        // The guest's x18 is in its slot, and compiled game code may hold an object pointer there.
        c.r[18] = slot18();
        c.fp = m.regs[29];
        c.lr = m.regs[30];
        // The rewriter's x18 sequences park registers up to 24 bytes below sp for a few
        // instructions; a collector scans upward from the sp it is given.
        c.sp = m.sp - 32;
        c.pc = m.pc;
        c.pstate = m.pstate as u32;
        // SAFETY: as above.
        unsafe { fpsimd(uc, c) };
        r.ctx_ok = true;
        now_paused(&mut l, me.tid);
        while me.pause_req.load(SeqCst) {
            l.wait(&me.pcv);
        }
        let r = l.me(me.tid);
        r.paused = false;
        r.ctx_ok = false;
    }
    drop(l);
    // SAFETY: as above.
    unsafe { *libc::__errno() = errno };
}

/// Installs the pause signal. `in_guest` must be safe to call in a signal handler. Once.
pub fn install(in_guest: fn(u64) -> bool) {
    PAUSED_CV.init();
    IN_GUEST.store(in_guest as usize, SeqCst);
    // SAFETY: a zeroed sigaction filled in before use; the handler has the SA_SIGINFO signature.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_pause_signal as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGUSR2, &sa, std::ptr::null_mut());
    }
}
