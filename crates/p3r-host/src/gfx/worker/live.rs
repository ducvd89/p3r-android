//! The replay worker's thread and the calls of the host's submit (`vka_worker.c`).
//!
//! The game's submissions and presents are replayed on a thread of their own, so the game's thread goes
//! on to its next frame while the Vulkan commands of this one are recorded. What the game sees stays
//! what NVN promises: one FIFO, one thread, in the order the game made them; a submission's fence is
//! reserved when the game submits; a sync fenced inside a command buffer is given it before the
//! submission is queued ([`super::walk`]); a present's ticket is reserved when the game presents and its
//! frame is filled when the worker reaches it, after every submission before it was handed to the queue.
//!
//! The scheduler ([`super::sched`]) belongs to the worker's thread and lives on its stack. The replay
//! calls back into it at a wait or a signal: [`CUR`] then holds the pointers to the scheduler, the
//! submission and the worker, taken from the very borrows the replay was started with (as the C's
//! `t_worker` and `g_qs.cur`).
//!
//! The five kinds of job: a submission, a present, a queue's end, a program's end and a queue-level
//! wait. A present, a queue's end and a program's end release every park first, with their own reason.
//!
//! The `mtl_*` calls run on the game's threads, under the host's submit lock: the submission being
//! gathered belongs to that thread alone. They take none of the replay's locks.

use super::queue::{Job, Kind, Ring};
use super::sched::{Cont, Note, Replay, Sched, Sub, WaitKind, Why};
use super::trace::{self, qt, Stats};
use super::walk::{self, Walk};
use crate::clock::now_ns;
use crate::gfx::device::hooks::{vka_fp_back, vka_fp_host};
use crate::gfx::fence::live::{vka_done, vka_fence_next};
use crate::gfx::gate::live::{vka_gate_add, vka_gate_banned, vka_gate_cpu_wait, vka_gate_poll, vka_gate_stats};
use crate::gfx::nvn::obj::{Prog, Tex};
use crate::gfx::nvn::rec::{op, WaitEvent};
use crate::gfx::replay::capi::{
    vka_exec_sub_frame, vka_frame, vka_rp_exec, vka_rp_exec_pk, vka_rp_gate, vka_rp_prog_forget, vka_rp_queue_activate, vka_rp_queue_forget,
    vka_rp_resume, vka_rp_set_queue_origin, vka_rp_sub_begin, vka_rp_sub_commit, vka_rp_sub_commit_sig, vka_rp_sub_cont, QsCont,
};
use crate::gfx::submit::live::vka_fence_queued;
use crate::gfx::tex::capi::vka_tex_acquire_tex;
use crate::gfx::tex::slots;
use crate::gfx::vk::VkEvent;
use crate::gfx::vka::Img;
use crate::vlog;
use crate::vred;
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

/// bionic's default pthread stack, which the C's thread has.
const STACK: usize = 1 << 20;
/// A park that holds a CPU thread's fence back is released once the worker has had nothing else to
/// replay for this long (`QS_STUCK_NS`).
const STUCK_NS: u64 = 2_000_000;
/// The park time the scheduler is made with (200 ms).
const PARK_NS: u64 = 200 * 1_000_000;

unsafe extern "C" {
    // vka_present.c, still C: the presents' tickets and frames.
    fn vka_present_reserve() -> u64;
    fn vka_present_fill(tk: u64, t: *const Tex, period_s: f64, crop: *const c_int, pin: *mut Img);
    fn vka_present_inline(t: *const Tex, period_s: f64, crop: *const c_int) -> u64;
}

/// What the replay of a submission may call back into.
#[derive(Clone, Copy)]
struct Now {
    sc: *mut Sched,
    sub: *mut Sub,
    w: *mut W,
}

thread_local! {
    /// `t_worker`: this thread is the replay worker.
    static T_WORKER: Cell<bool> = const { Cell::new(false) };
    /// `g_qs.cur`: the submission being replayed, `None` outside one.
    static CUR: Cell<Option<Now>> = const { Cell::new(None) };
}

/// The ring of jobs.
static RING: OnceLock<Ring> = OnceLock::new();

fn ring() -> &'static Ring {
    RING.get_or_init(Ring::new)
}

/// 0 not tried, 1 up, -1 the thread could not be made.
static UP: AtomicI32 = AtomicI32::new(0);
/// The thread is made once, whichever of the game's threads comes first.
static START: Once = Once::new();
/// The nanoseconds the game waited for room in the ring since the last statistics line.
static ROOM_NS: AtomicU64 = AtomicU64::new(0);
/// Cumulative: the worker's time replaying submissions, and its CPU time in them.
static SUB_ALL: AtomicU64 = AtomicU64::new(0);
static SUB_CPU_ALL: AtomicU64 = AtomicU64::new(0);
/// The highest fence CPU threads block on, and how many.
static CPU_WANT: AtomicU64 = AtomicU64::new(0);
static CPU_NWAIT: AtomicI32 = AtomicI32::new(0);

/// The submission being gathered on the game's thread, under the host's submit lock.
struct Cur {
    h: Vec<*const u8>,
    in_sub: bool,
}

// SAFETY: the host's submit lock lets one thread at a time into it, and the handles are the game's.
unsafe impl Send for Cur {}

static CURS: Mutex<Cur> = Mutex::new(Cur { h: Vec::new(), in_sub: false });
/// The queue and its window origin, said before the submission that uses them.
static PEND_SERIAL: AtomicU64 = AtomicU64::new(0);
static PEND_ORIGIN: AtomicI32 = AtomicI32::new(0);

fn lock(m: &Mutex<Cur>) -> MutexGuard<'_, Cur> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `vka_worker_on`: DM_VK_WORKER=0 is not ported, so the worker is on until its thread proves not to be
/// there.
#[unsafe(no_mangle)]
pub extern "C" fn vka_worker_on() -> c_int {
    c_int::from(UP.load(SeqCst) >= 0)
}

/// The worker's thread, made at the first submission.
fn up() -> bool {
    if UP.load(SeqCst) == 0 {
        START.call_once(start);
    }
    UP.load(SeqCst) > 0
}

fn start() {
    match std::thread::Builder::new().name("vk-replay".to_owned()).stack_size(STACK).spawn(worker_main) {
        Ok(th) => {
            drop(th); // dropping the handle detaches it, as the C's pthread_detach does
            UP.store(1, SeqCst);
            vlog!("replay worker: submissions and presents are replayed on their own thread, at most 1 frame behind the game (DM_VK_WORKER=0: inline)");
        }
        Err(_) => {
            vred!("cannot start the replay worker: submissions are replayed inline");
            UP.store(-1, SeqCst);
        }
    }
}

/// The time waited for room in the ring, and the cumulative ones.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_worker_waits(room_ns: *mut u64, sub_ns: *mut u64) {
    if !room_ns.is_null() {
        // SAFETY: the caller's out.
        unsafe { room_ns.write(ring().room_all()) };
    }
    if !sub_ns.is_null() {
        // SAFETY: the caller's out.
        unsafe { sub_ns.write(SUB_ALL.load(SeqCst)) };
    }
}

/// A recording time far above this: the replay thread was blocked in the submission, not busy.
#[unsafe(no_mangle)]
pub extern "C" fn vka_worker_sub_cpu() -> u64 {
    SUB_CPU_ALL.load(SeqCst)
}

/// This thread's CPU time.
fn thread_cpu_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

// ---------- The worker ----------

/// What the worker keeps between jobs.
struct W {
    /// Since when the worker has had nothing to replay while a park holds a CPU thread's fence.
    stuck_t: u64,
    busy_ns: u64,
    idle_ns: u64,
    sub_ns: u64,
    stats: Stats,
}

impl W {
    fn new() -> W {
        W { stuck_t: 0, busy_ns: 0, idle_ns: 0, sub_ns: 0, stats: Stats::default() }
    }
}

fn worker_main() {
    // SAFETY: a static string; this thread inherited the game's FPCR until now, and keeps the host's.
    vka_fp_host(c"vk-replay".as_ptr());
    vlog!(
        "GPU waits across NVN queues: a wait parks its queue until its producer is replayed (DM_VK_EVENT_WAIT=0: every wait passes); a wait for an event the CPU sets is replayed at once and the GPU waits (DM_VK_EVENT_WAIT=2: parked)"
    );
    T_WORKER.with(|o| o.set(true));
    let mut w = W::new();
    let mut sc = Sched::new(PARK_NS);
    loop {
        let t0 = now_ns();
        // A word may change through a plain store to mapped pool memory while a queue is parked, so the
        // wait is woken every millisecond and looked at again.
        let got = ring().take(|| sc.parked());
        let t1 = now_ns();
        w.idle_ns += t1.wrapping_sub(t0);
        let sub = got.as_ref().is_some_and(|j| j.kind == Kind::Sub);
        let c1 = if sub { thread_cpu_ns() } else { 0 };
        qs_step(&mut w, &mut sc, got.is_some());
        let Some(j) = got else { continue };
        let ticket = (j.kind == Kind::Present).then_some(j.ticket);
        job(&mut w, &mut sc, j);
        let t = now_ns().wrapping_sub(t1);
        w.busy_ns += t;
        if sub {
            w.sub_ns += t;
            SUB_ALL.fetch_add(t, Relaxed);
            SUB_CPU_ALL.fetch_add(thread_cpu_ns().wrapping_sub(c1), Relaxed);
        }
        if let Some(k) = ticket
            && k % 300 == 0
        {
            stats(&mut w, &sc, k);
        }
        ring().done(ticket.is_some());
    }
}

/// One job.
fn job(w: &mut W, sc: &mut Sched, j: Job) {
    match j.kind {
        Kind::Sub => {
            let mut s = Box::new(Sub::new());
            s.serial = j.serial;
            s.fence = j.fence;
            s.frame = j.frame;
            s.origin_ll = j.origin_ll;
            s.h = j.h;
            s.ws = j.ws;
            s.w0kind = j.w0kind;
            s.w0word = j.w0word;
            s.w0mode = j.w0mode;
            s.w0value = j.w0value;
            s.w0fence = j.w0fence;
            trace::add(qt::SUB, j.serial, j.fence, j.frame, j.w0kind as u32, j.w0mode, j.w0value, 0, j.w0word as *const c_void, now_ns());
            sc.submit(w, s);
            sc.poll(w);
        }
        Kind::Wait => {
            let mut s = Box::new(Sub::new());
            s.serial = j.serial;
            s.wait_fence = j.fence;
            s.frame = j.frame;
            trace::add(qt::SUB, j.serial, 0, j.frame, 3, 0, 0, 0, null(), now_ns());
            sc.submit(w, s);
        }
        Kind::Present => {
            // Presented after every submission before it was handed to the queue and signalled: a park
            // still open here is released first, so the frame holds the work the game submitted before
            // the present.
            sc.force_all(w, Why::Present);
            trace::add(qt::PRESENT, 0, 0, j.ticket, 0, 0, 0, 0, null(), now_ns());
            let crop = if j.has_crop { Some(&j.crop) } else { None };
            // SAFETY: vka_present.c is still C, and the crop is the job's own four ints.
            unsafe { vka_present_fill(j.ticket, &j.t, j.period, crop.map_or(null(), |c| c.as_ptr()), j.pin) };
        }
        Kind::Forget => {
            sc.force_all(w, Why::Forget);
            // SAFETY: the queue is the game's, and its state goes with it.
            unsafe { vka_rp_queue_forget(j.serial) };
        }
        Kind::ProgForget => {
            sc.force_all(w, Why::Program);
            // SAFETY: the job holds the address of a live program.
            unsafe { vka_rp_prog_forget(j.serial as *const Prog) };
        }
    }
}

/// The lines every 300 presents, and the counters put back.
fn stats(w: &mut W, sc: &Sched, ticket: u64) {
    vlog!(
        "replay worker up to present {ticket}: busy {:.1} ms a frame (submissions {:.1}), idle {:.1}; the game waited {:.1} ms a frame for the worker",
        w.busy_ns as f64 / 300e6,
        w.sub_ns as f64 / 300e6,
        w.idle_ns as f64 / 300e6,
        ROOM_NS.load(Relaxed) as f64 / 300e6
    );
    w.busy_ns = 0;
    w.idle_ns = 0;
    w.sub_ns = 0;
    ROOM_NS.store(0, Relaxed);
    let mut g = [0u64; 4];
    // SAFETY: four out parameters.
    unsafe { vka_gate_stats(&mut g[0], &mut g[1], &mut g[2], &mut g[3]) };
    let tex = slots::counts();
    for l in trace::lines(&mut w.stats, ticket, sc, (g[0], g[1], g[2], g[3]), tex) {
        vlog!("{l}");
    }
}

/// The parked queues whose waits hold now; with nothing to replay, a CPU wait's release once stuck.
fn qs_step(w: &mut W, sc: &mut Sched, have: bool) {
    if !sc.parked() {
        w.stuck_t = 0;
        return;
    }
    let moved = sc.poll(w);
    let want = vka_worker_cpu_blocked();
    if moved != 0 || have || !sc.parked() || want == 0 || want < sc.park_min() {
        w.stuck_t = 0;
    } else if w.stuck_t == 0 {
        w.stuck_t = now_ns();
    } else if now_ns().wrapping_sub(w.stuck_t) >= STUCK_NS {
        sc.force_all(w, Why::CpuWait);
        w.stuck_t = 0;
    }
}

// ---------- The replay of one submission ----------

impl Replay for W {
    fn run(&mut self, sc: &mut Sched, sub: &mut Sub) -> bool {
        let r = self.run_one(sc, sub);
        CUR.with(|c| c.set(None));
        r
    }

    fn done(&mut self) -> u64 {
        vka_done()
    }

    fn now(&mut self) -> u64 {
        now_ns()
    }

    fn read(&mut self, w: super::sched::Word) -> u32 {
        // SAFETY: the game's event word, which another thread may write.
        unsafe { w.read_volatile() }
    }

    fn timeout(&mut self, s: &Sub) {
        static N: AtomicU64 = AtomicU64::new(0);
        let k = N.fetch_add(1, SeqCst) + 1;
        if k > 8 && (k & (k - 1)) != 0 {
            return;
        }
        let ms = now_ns().wrapping_sub(s.t_park) as f64 / 1e6;
        if s.wkind == WaitKind::Event {
            // SAFETY: the game's event word.
            vred!(
                "a GPU wait parked queue {} for {ms:.0} ms: its producer did not come (event {:p}: wants {} {}, holds {}; fence {}): released ({k} so far)",
                s.serial,
                s.word,
                if s.mode != 0 { ">= (wrapping)" } else { "==" },
                s.value,
                unsafe { s.word.read_volatile() },
                s.fence
            );
        } else {
            vred!(
                "a GPU wait parked queue {} for {ms:.0} ms: fence {} was not handed to the queue (submission fence {}): released ({k} so far)",
                s.serial,
                s.wfence,
                s.fence
            );
        }
    }

    fn note(&mut self, sc: &Sched, what: Note, sub: Option<&Sub>) {
        if !trace::on() {
            return;
        }
        let Some(s) = sub else {
            if what == Note::Force {
                trace::add(qt::FORCE, 0, 0, 0, sc.force_why as u32, 0, 0, 0, null(), now_ns());
            }
            return;
        };
        match what {
            Note::Park => {
                if s.wkind == WaitKind::Event {
                    qt_wait(self, qt::PARK, s, s.word, s.mode, s.value, ((!s.resumed && s.hi == 0) as u32) | s.mode << 1, sc);
                } else if s.wkind == WaitKind::Fence {
                    trace::add(qt::PARK, s.serial, s.fence, s.wfence, 0, 0, 0, 0, null(), now_ns());
                }
            }
            Note::Release => {
                if s.wkind == WaitKind::Event {
                    qt_wait(self, qt::RELEASE, s, s.word, s.mode, s.value, 0, sc);
                }
            }
            Note::Gate => {
                let m = if s.gword.is_null() { 0 } else { unsafe { s.gword.read_volatile() } };
                trace::add(qt::GATE, s.serial, s.fence, 0, s.gmode, s.gvalue, 0, m, s.gword as *const c_void, now_ns());
            }
            Note::Pass => qt_wait(self, qt::PASS, s, sc.pass_word, sc.pass_mode, sc.pass_value, sc.pass_src | sc.pass_mode << 4, sc),
            Note::Force => trace::add(qt::FORCE, 0, 0, 0, sc.force_why as u32, 0, 0, 0, null(), now_ns()),
        }
    }

    fn gate(&mut self, sc: &mut Sched, sub: &mut Sub, w: super::sched::Word, mode: u32, value: u32) -> bool {
        if vka_gate_banned(w) != 0 {
            sc.gate_ban(w);
            return false;
        }
        let mut ev = VkEvent::NULL;
        // SAFETY: the caller's out parameter.
        let g = unsafe { vka_gate_add(w, mode, value, sub.fence, sc.park_ns, &mut ev) };
        if g == 0 {
            return false;
        }
        // SAFETY: the device is up and the gate was made for this submission.
        unsafe { vka_rp_gate(g, ev) };
        true
    }
}

impl W {
    /// The worker's replay of one submission, as `qs_run_cb` does it.
    fn run_one(&mut self, sc: &mut Sched, sub: &mut Sub) -> bool {
        // Taken here, from these borrows, so that what a call back changes is seen after it.
        CUR.with(|c| c.set(Some(Now { sc: &raw mut *sc, sub: &raw mut *sub, w: &raw mut *self })));
        // SAFETY: the worker's thread replays this submission, and the replay's calls take no lock of
        // this file.
        unsafe {
            vka_rp_queue_activate(sub.serial);
            vka_rp_set_queue_origin(sub.origin_ll);
            vka_exec_sub_frame(sub.frame);
            // the texture prepare's GPU work belongs to this fence
            vka_rp_sub_cont(c_int::from(sub.resumed || sub.hi > 0));
            vka_rp_sub_begin(sub.fence);
        }
        let mut parked = false;
        while sub.hi < sub.h.len() {
            let mut c = to_c(&sub.cont);
            // SAFETY: sub.h holds the submission's handles, and c is the caller's continuation.
            let r = unsafe {
                if sub.resumed {
                    vka_rp_resume(&c, sub.fence, &mut c)
                } else {
                    vka_rp_exec_pk(sub.h[sub.hi], sub.fence, &mut c)
                }
            };
            sub.cont = from_c(&c);
            if r != 0 {
                sub.resumed = true;
                parked = true;
                break;
            }
            sub.resumed = false;
            sub.hi += 1;
        }
        let sig = sc.commit(self, sub.fence, !parked);
        // SAFETY: the device is up and the submission was begun above.
        unsafe { vka_rp_sub_commit_sig(sub.fence, sig) };
        trace::add(qt::COMMIT, sub.serial, sub.fence, sig, (!parked) as u32, vka_done() as u32, unsafe { vka_fence_queued() } as u32, 0, null(), now_ns());
        parked
    }
}

fn to_c(c: &Cont) -> QsCont {
    QsCont { p: c.p, nret: c.nret as c_int, ret: c.ret }
}

fn from_c(c: &QsCont) -> Cont {
    Cont { p: c.p, nret: c.nret.max(0) as usize, ret: c.ret }
}

/// A park, a release, a wait that held at once: what the replay sees and from where.
fn qt_wait(r: &mut dyn Replay, kind: u8, s: &Sub, word: super::sched::Word, mode: u32, value: u32, a: u32, sc: &Sched) {
    let by = sc.ev_by(r, word);
    let x = if kind == qt::RELEASE { now_ns().wrapping_sub(s.t_park) / 1000 } else { by };
    let a = if kind == qt::RELEASE { mode } else { a };
    let seen = sc.ev_value(r, word);
    // SAFETY: the game's event word.
    let mem = unsafe { word.read_volatile() };
    trace::add(kind, s.serial, s.fence, x, a, value, seen, mem, word as *const c_void, now_ns());
}

// ---------- The calls the replay makes back into the worker ----------

/// `vka_wait_pass`: a wait asked by the replay. Only the worker's own replays are parked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_wait_pass(op_: u32, a: *const c_void, rec: *const u8) -> c_int {
    let Some(n) = CUR.with(|c| c.get()) else { return 1 };
    // SAFETY: the worker's thread, and no other borrow of the scheduler, of the submission or of the
    // worker is alive across the call.
    let (sc, s, w) = unsafe { (&mut *n.sc, &mut *n.sub, &mut *n.w) };
    if op_ == op::WAIT_EVENT {
        // SAFETY: the record holds a whole p_wait_event.
        let e = unsafe { (a as *const WaitEvent).read_unaligned() };
        if e.val.is_null() {
            return 1;
        }
        return c_int::from(sc.wait_event(w, Some(s), e.val, e.mode, e.value));
    }
    c_int::from(sc.wait_sync(w, Some(s), rec))
}

/// `vka_event_replayed`: a signal the replay made is in flight for waits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_event_replayed(word: *mut u32, mode: u32, v: u32) {
    let Some(n) = CUR.with(|c| c.get()) else { return };
    if word.is_null() {
        return;
    }
    // SAFETY: as in vka_wait_pass.
    let (sc, s, w) = unsafe { (&mut *n.sc, &mut *n.sub, &mut *n.w) };
    sc.event_replayed(w, Some(s), word, mode, v);
    let seen = sc.ev_value(w, word);
    trace::add(qt::SIGNAL, s.serial, s.fence, 0, mode, v, seen, 0, word as *const c_void, now_ns());
}

// ---------- A CPU thread's waits ----------

/// The fence CPU threads block on (0: none).
#[unsafe(no_mangle)]
pub extern "C" fn vka_worker_cpu_blocked() -> u64 {
    if CPU_NWAIT.load(SeqCst) > 0 { CPU_WANT.load(SeqCst) } else { 0 }
}

/// A CPU thread blocks on `fence` until [`vka_worker_cpu_wait_end`]. A park that holds that fence back
/// is released only once the worker is stuck: nothing left to replay, no parked wait that holds.
#[unsafe(no_mangle)]
pub extern "C" fn vka_worker_cpu_wait(fence: u64) -> c_int {
    if T_WORKER.with(|o| o.get()) || UP.load(SeqCst) <= 0 {
        return 0;
    }
    CPU_NWAIT.fetch_add(1, SeqCst);
    trace::add(qt::CPU_WAIT, 0, fence, 0, 1, 0, 0, 0, null(), now_ns());
    CPU_WANT.fetch_max(fence, SeqCst);
    // a gate before that fence opens if the GPU waits at it with nothing before it
    vka_gate_cpu_wait(fence);
    ring().kick();
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_worker_cpu_wait_end(was: c_int) {
    if was == 0 {
        return;
    }
    trace::add(qt::CPU_WAIT, 0, 0, 0, 0, 0, 0, 0, null(), now_ns());
    // (the last waiter: what it waited for is no longer waited for)
    if CPU_NWAIT.fetch_sub(1, SeqCst) == 1 {
        CPU_WANT.store(0, SeqCst);
    }
}

// ---------- The trace ----------

#[unsafe(no_mangle)]
pub extern "C" fn vka_qtrace_on() -> c_int {
    c_int::from(trace::on())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_qtrace(kind: c_int, q: u64, fence: u64, x: u64, a: u32, b: u32, c: u32, d: u32, w: *const c_void) {
    trace::add(kind as u8, q, fence, x, a, b, c, d, w, now_ns());
}

/// The last events of the trace, oldest first, when a GPU hang is declared.
#[unsafe(no_mangle)]
pub extern "C" fn vka_qtrace_dump() {
    let ev = trace::snapshot();
    let now = now_ns();
    vred!("GPU hang: the last {} events of the GPU-wait trace (DM_VK_QS_TRACE), oldest first; times are before this line", ev.len());
    for l in ev.iter().filter_map(|e| trace::line(e, now)) {
        vlog!("{l}");
    }
}

// ---------- The mtl_* calls of the host's submit and present ----------

/// The queue with this serial is the one being submitted on.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_queue_activate(serial: u64) {
    if up() {
        PEND_SERIAL.store(serial, SeqCst);
    } else {
        // SAFETY: the caller's FPCR is put back below, and the replay is on this thread.
        let f = vka_fp_host(null());
        unsafe { vka_rp_queue_activate(serial) };
        // SAFETY: as above.
        vka_fp_back(f);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mtl_set_queue_origin_lower_left(on: c_int) {
    if up() {
        PEND_ORIGIN.store(c_int::from(on != 0), SeqCst);
    } else {
        // SAFETY: the replay is on this thread.
        unsafe { vka_rp_set_queue_origin(on) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mtl_queue_forget(serial: u64) {
    if up() {
        let mut j = Job::new(Kind::Forget);
        j.serial = serial;
        push(j);
    } else {
        // SAFETY: the caller's FPCR is put back below, and the replay is on this thread.
        let f = vka_fp_host(null());
        unsafe { vka_rp_queue_forget(serial) };
        // SAFETY: as above.
        vka_fp_back(f);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mtl_prog_forget(p: *const Prog) {
    if up() {
        let mut j = Job::new(Kind::ProgForget);
        j.serial = p as usize as u64;
        push(j);
    } else {
        // SAFETY: the caller's FPCR is put back below, and p is a live program.
        let f = vka_fp_host(null());
        unsafe { vka_rp_prog_forget(p) };
        // SAFETY: as above.
        vka_fp_back(f);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mtl_sub_begin() {
    if !up() {
        // SAFETY: the caller's FPCR is put back below; inline reserves at commit.
        let f = vka_fp_host(null());
        unsafe { vka_rp_sub_begin(0) };
        // SAFETY: as above.
        vka_fp_back(f);
        return;
    }
    let mut c = lock(&CURS);
    c.in_sub = true;
    c.h.clear();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_exec(handle: *const u8) {
    let mut c = lock(&CURS);
    if !c.in_sub {
        drop(c);
        // SAFETY: the caller's FPCR is put back below, and the replay is on this thread.
        let f = vka_fp_host(null());
        unsafe { vka_rp_exec(handle, 0) };
        // SAFETY: as above.
        vka_fp_back(f);
        return;
    }
    if handle.is_null() {
        return;
    }
    c.h.push(handle);
}

/// The submission being gathered is queued: its fence is reserved before the walk, the frame read then,
/// the job pushed last.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_sub_commit() -> u64 {
    let mut c = lock(&CURS);
    if !c.in_sub {
        drop(c);
        // SAFETY: the caller's FPCR is put back below, and the replay is on this thread.
        let f = vka_fp_host(null());
        let r = unsafe { vka_rp_sub_commit(0) };
        // SAFETY: as above.
        vka_fp_back(f);
        return r;
    }
    c.in_sub = false;
    let mut j = Job::new(Kind::Sub);
    j.serial = PEND_SERIAL.load(SeqCst);
    j.origin_ll = PEND_ORIGIN.load(SeqCst);
    j.h = c.h.clone(); // (the gathering list keeps its room)
    drop(c);
    j.fence = vka_fence_next();
    j.frame = vka_frame();
    let mut w = Walk::default();
    for &h in &j.h {
        // SAFETY: j.h holds the submission's handles, each a whole command list.
        walk::fence_syncs(h, j.fence, 0, &mut w);
    }
    j.ws = w.ws;
    j.w0done = w.w0done;
    j.w0kind = w.w0kind;
    j.w0word = w.w0word;
    j.w0mode = w.w0mode;
    j.w0value = w.w0value;
    j.w0fence = w.w0fence;
    let fence = j.fence;
    push(j);
    fence
}

/// `nvnQueueWaitSync` on a fenced sync: the queue's later work waits for that fence's submission.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_queue_wait_fence(serial: u64, fence: u64) {
    if fence == 0 || !up() {
        // inline: in submission order, which already has the fence's submission before it
        return;
    }
    let mut j = Job::new(Kind::Wait);
    j.serial = serial;
    j.fence = fence;
    // SAFETY: the frame being recorded.
    j.frame = unsafe { vka_frame() };
    push(j);
}

/// `nvnEventSignal` wrote an event word on the CPU: a queue parked on it looks again, and a gate on the
/// word opens now, from this thread.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_event_cpu_signal() {
    if UP.load(SeqCst) <= 0 {
        return;
    }
    vka_gate_poll();
    ring().kick();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_present(t: *const Tex, period_s: f64, crop: *const c_int) -> u64 {
    if !up() {
        // SAFETY: the caller's FPCR is put back below.
        let f = vka_fp_host(null());
        let r = vka_present_inline(t, period_s, crop);
        // SAFETY: as above.
        vka_fp_back(f);
        return r;
    }
    let mut j = Job::new(Kind::Present);
    j.ticket = vka_present_reserve();
    // SAFETY: a whole tex_t the game holds.
    j.t = unsafe { *t };
    j.period = period_s;
    j.has_crop = !crop.is_null();
    if !crop.is_null() {
        // SAFETY: four ints the game holds.
        j.crop = unsafe { *(crop as *const [c_int; 4]) };
    }
    // the window texture held from the game's present to its copy
    j.pin = unsafe { vka_tex_acquire_tex(t.cast()) };
    let ticket = j.ticket;
    push(j);
    ticket
}

fn push(j: Job) {
    ring().push(j, &ROOM_NS);
}
