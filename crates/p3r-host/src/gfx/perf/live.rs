//! The performance hint session's live side (`vka_perf.c`): the five names the rest of the host calls,
//! the pace line and the long-frame parts.
//!
//! `vka_perf_thread` puts the calling thread into the session and at `nice`; `vka_perf_frame` is once a
//! frame on the thread that presents; `dm_perf_time_constraint` is the acquire / present thread's
//! time-constraint request; `mtl_frame_extra` and `mtl_gpu_extra` are the long-frame line's
//! hooks.

use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::files::{self, Disk, gpu, thread};
use super::hint::{self, Ptr, Session};
use super::lines::{self, Cost};
use super::pace::{Pace, Thr, delta};
use super::threads;
use crate::clock::now_ns;
use crate::cstr;
use crate::gfx::enc::live::{vka_enc_pace, vka_enc_tid, vka_enc_waits};
use crate::gfx::floor::live::{
    vka_cap_period_clamp, vka_floor_adpf, vka_floor_period_ns, vka_floor_span_of, vka_floor_state, vka_period_min_ns,
};
use crate::gfx::mem::capi::vka_mem_waits;
use crate::gfx::pso::capi::{vka_pso_frame_waits, vka_pso_waits};
use crate::gfx::replay::submission;
use crate::gfx::submit::live::{vka_qhold_stats, vka_submit_stats};
use crate::{vlog, vred};

unsafe extern "C" {
    // vka_worker.c
    fn vka_worker_waits(room_ns: *mut u64, sub_ns: *mut u64);
    fn vka_worker_sub_cpu() -> u64;
    // vka_tex.c
    fn vka_tex_new_stats(n: *mut u64, ns: *mut u64);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window of the pace line, and the frame its last reading took.
static PACE: Mutex<Pace> = Mutex::new(Pace::new());
static SAMPLED: AtomicI64 = AtomicI64::new(0);

/// The shortest period the game asked for, counted once 60 presents in a row asked for it.
static CAND: AtomicI64 = AtomicI64::new(0);
static RUN: AtomicI64 = AtomicI64::new(0);

// This thread is already in the session, set before anything else, also when there is no session; its
// CPU time and wall time at its last present; and the newest frame reported with a span.
thread_local! {
    static IN: Cell<bool> = const { Cell::new(false) };
    static LAST: Cell<i64> = const { Cell::new(0) };
    static WLAST: Cell<i64> = const { Cell::new(0) };
    static REPORTED: Cell<u64> = const { Cell::new(0) };
}

fn thread_cpu_ns() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as i64 * 1_000_000_000 + t.tv_nsec as i64
}

/// The calling thread takes part in frames: into the session (once), at `nice`.
#[unsafe(no_mangle)]
pub extern "C" fn vka_perf_thread(nice: c_int) {
    if IN.with(|in_it| {
        if in_it.get() {
            return true;
        }
        in_it.set(true);
        false
    }) {
        return;
    }
    if nice != 0 {
        // SAFETY: this thread's own priority.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
    }
    if !hint::avail() {
        return;
    }
    // SAFETY: this thread's own tid.
    let t = unsafe { libc::gettid() } as i32;
    let mut g = hint::mu();
    if !g.tids().contains(&t) && g.nt() < hint::MAXT {
        g.add(t);
    }
    hint::session_update(&mut g);
}

/// Once per frame, on the thread that presents: the present period the game asked for, and this
/// thread's CPU time since its last present as the work done.
#[unsafe(no_mangle)]
pub extern "C" fn vka_perf_frame(period_s: f64) {
    pace_tick(period_s);
    if period_s > 0.004 && period_s < 0.2 {
        // A period counts once 60 presents in a row asked for it (within 2 %): a single present at one
        // vsync of a faster tick during a menu or a load must not set the floor's period for the rest of
        // the session.
        let p = (period_s * 1e9) as i64;
        let m = vka_period_min_ns.load(Relaxed);
        let mut cand = CAND.load(Relaxed);
        let mut run = RUN.load(Relaxed);
        if cand != 0 && p >= cand - cand / 50 && p <= cand + cand / 50 {
            run += 1;
        } else {
            cand = p;
            run = 1;
        }
        CAND.store(cand, Relaxed);
        RUN.store(run, Relaxed);
        if run >= 60 && (m == 0 || cand < m) {
            vka_period_min_ns.store(cand, Relaxed);
        }
    }
    if !hint::avail() {
        return;
    }
    vka_perf_thread(0);
    let c = thread_cpu_ns();
    let work = LAST.with(|l| {
        let last = l.get();
        l.set(c);
        if last != 0 {
            c.wrapping_sub(last)
        } else {
            0
        }
    });
    let w = threads::now_ns() as i64;
    let w0 = WLAST.with(|l| {
        let last = l.get();
        l.set(w);
        last
    });
    // With a span the reports say how long the frame's work took, not how long the frame was shown.
    let with_gpu = hint::hooks().with_gpu();
    let pct = if with_gpu { span_pct() } else { 0 };
    let mut gpu = 0i64;
    let mut s_start = 0i64;
    let mut s_total = 0i64;
    if with_gpu {
        // The newest frame whose GPU time is in: it comes in a few frames late.
        let sh = submission::shared();
        let f = sh.frame();
        let reported = REPORTED.with(|r| r.get());
        'search: for k in 2..14u64 {
            if k >= f {
                break 'search;
            }
            let g = f - k;
            let gm = sh.times.gpu_ms(g);
            if !(gm > 0.0) {
                continue 'search;
            }
            if pct == 0 {
                gpu = (gm * 1e6) as i64;
                break 'search;
            }
            if g <= reported {
                break 'search; // reported already: nothing newer is in
            }
            let sp = vka_floor_span_of(g);
            let st = sh.fstart.ns_of(g);
            let now = now_ns();
            if sp == 0 || st == 0 || st > now || now - st > 2_000_000_000 {
                continue 'search;
            }
            gpu = (gm * 1e6) as i64;
            s_total = sp as i64;
            s_start = w.wrapping_sub(now.wrapping_sub(st) as i64);
            REPORTED.with(|r| r.set(g));
            break 'search;
        }
    }
    let tgt = if pct != 0 {
        span_target(pct)
    } else {
        vka_cap_period_clamp(if period_s > 0.004 && period_s < 0.2 { (period_s * 1e9) as i64 } else { 16_666_667 })
    };
    let mut g = hint::mu();
    hint::session_update(&mut g);
    if !g.s.0.is_null() && tgt != g.target {
        g.target = tgt;
        // SAFETY: the session is open and the entry point is there.
        unsafe { hint::hooks().target.unwrap()(g.s, tgt) };
        vlog!("ADPF target {:.2} ms", tgt as f64 / 1e6);
    }
    if !g.s.0.is_null() && pct != 0 {
        if gpu > 0 && s_total > 0 && s_start > 0 {
            report_span(g.s, work, gpu, s_start, s_total, tgt, pct);
        }
    } else if !g.s.0.is_null() && gpu > 0 && w0 != 0 && w > w0 {
        report_gpu(g.s, work, gpu, w0, w);
    } else if !g.s.0.is_null() && work > 0 {
        // SAFETY: the session is open and the entry point is there.
        unsafe { hint::hooks().report.unwrap()(g.s, work) };
    }
}

/// The frame's span report: its start, its total, the replay thread's CPU time and its GPU time.
fn report_span(s: Session, work: i64, gpu: i64, s_start: i64, s_total: i64, tgt: i64, pct: i32) {
    static WD: Mutex<Ptr> = Mutex::new(Ptr(std::ptr::null_mut()));
    static N: AtomicI32 = AtomicI32::new(0);
    let h = hint::hooks();
    let mut wd = lock(&WD);
    // SAFETY: the object is made once and kept for the process's life.
    if wd.0.is_null() {
        wd.0 = unsafe { h.wd_create.map(|c| c()) }.unwrap_or(std::ptr::null_mut());
    }
    if wd.0.is_null() {
        return;
    }
    // SAFETY: the object is ours and outlives the call.
    unsafe {
        h.wd_start.unwrap()(wd.0, s_start);
        h.wd_total.unwrap()(wd.0, s_total);
        h.wd_cpu.unwrap()(wd.0, if work > 0 { work } else { 0 });
        h.wd_gpu.unwrap()(wd.0, gpu);
        let r = h.report2.unwrap()(s, wd.0);
        if r != 0 {
            if N.fetch_add(1, Relaxed) < 3 {
                vred!("ADPF report of the frame's span: {r}");
            }
        } else if N.fetch_add(1, Relaxed) == 0 {
            vlog!(
                "ADPF: frames report their span ({:.2} ms, GPU {:.2} ms) against {:.2} ms (DM_VK_ADPF_SPAN={pct})",
                s_total as f64 / 1e6,
                gpu as f64 / 1e6,
                tgt as f64 / 1e6
            );
        }
    }
}

/// The frame's GPU time against the wall time between two presents.
fn report_gpu(s: Session, work: i64, gpu: i64, w0: i64, w: i64) {
    static WD: Mutex<Ptr> = Mutex::new(Ptr(std::ptr::null_mut()));
    static N: AtomicI32 = AtomicI32::new(0);
    let h = hint::hooks();
    let mut wd = lock(&WD);
    // SAFETY: the object is made once and kept for the process's life.
    if wd.0.is_null() {
        wd.0 = unsafe { h.wd_create.map(|c| c()) }.unwrap_or(std::ptr::null_mut());
    }
    if wd.0.is_null() {
        return;
    }
    // SAFETY: the object is ours and outlives the call.
    unsafe {
        h.wd_start.unwrap()(wd.0, w0);
        h.wd_total.unwrap()(wd.0, w.wrapping_sub(w0));
        h.wd_cpu.unwrap()(wd.0, if work > 0 { work } else { 0 });
        h.wd_gpu.unwrap()(wd.0, gpu);
        let r = h.report2.unwrap()(s, wd.0);
        if r != 0 {
            if N.fetch_add(1, Relaxed) < 3 {
                vred!("ADPF report with GPU time: {r}");
            }
        } else if N.fetch_add(1, Relaxed) == 0 {
            vlog!("ADPF: frames report their GPU time ({:.2} ms)", gpu as f64 / 1e6);
        }
    }
}

/// The span's share of the period: 100 when the ADPF session is the GPU clock floor, else 0.
fn span_pct() -> i32 {
    if vka_floor_adpf() != 0 {
        100
    } else {
        0
    }
}

/// The span's target: the game's shortest period, at the span's %.
fn span_target(pct: i32) -> i64 {
    vka_floor_period_ns() * i64::from(pct) / 100
}

/// The acquire / present thread's time-constraint request: that thread joins the session,
/// at display priority.
#[unsafe(no_mangle)]
pub extern "C" fn dm_perf_time_constraint(period_ns: u64, _comp_ns: u64) {
    vka_perf_thread(-8);
    if !hint::avail() {
        return;
    }
    let mut g = hint::mu();
    let c_ns = vka_cap_period_clamp(period_ns as i64);
    // With a span vka_perf_frame sets the target from the shortest period instead.
    if !(hint::hooks().report2.is_some() && span_pct() != 0) && period_ns >= 4_000_000 && period_ns <= 200_000_000 && c_ns != g.target {
        g.target = c_ns;
        if !g.s.0.is_null() {
            // SAFETY: the session is open and the entry point is there.
            unsafe { hint::hooks().target.unwrap()(g.s, g.target) };
        }
    }
}

/// The pace line's window: one line every 5 s, on the replay thread at a present.
fn pace_tick(period_s: f64) {
    let now = now_ns();
    let sh = submission::shared();
    let f = sh.frame();
    let mut rec = 0u64;
    let cpu = unsafe { vka_worker_sub_cpu() };
    let draws = crate::gfx::replay::live::stat_counts().1;
    // SAFETY: an out parameter.
    unsafe { vka_worker_waits(std::ptr::null_mut(), &mut rec) };
    let mut p = lock(&PACE);
    let mut sampled = SAMPLED.load(Relaxed) as u64;
    if p.t0 == 0 {
        p.reset(now, f, draws, rec, cpu);
        SAMPLED.store(if f > 10 { f - 10 } else { 0 } as i64, Relaxed);
        return;
    }
    p.frame(period_s);
    // The rings keep 64 frames: a window longer than that starts from the newest 64.
    if f > 74 && f - 10 - sampled > 64 {
        sampled = f - 10 - 64;
    }
    // GPU times come in a few frames late.
    let mut g = sampled + 1;
    while f > 10 && g <= f - 10 {
        let sp = vka_floor_span_of(g) as f64 / 1e6;
        p.gpu(sh.times.gpu_ms(g), sp);
        g += 1;
    }
    if f > 10 && f - 10 > sampled {
        sampled = f - 10;
    }
    SAMPLED.store(sampled as i64, Relaxed);
    if now - p.t0 < 5_000_000_000 {
        return;
    }
    let s = (now - p.t0) as f64 / 1e9;
    let nf = if f > p.f0 { (f - p.f0) as f64 } else { 0.0 };
    let itv = lines::intervals(&p);
    let cpus = files::cpu(&Disk::new());
    let gpus = gpu(&Disk::new());
    let mut fl = -1;
    let mut flr = 0;
    // SAFETY: two out parameters.
    let fk = unsafe { vka_floor_state(&mut fl, &mut flr) };
    let fk = if fk.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(fk) }.to_string_lossy().into_owned() };
    let mut wfps = 0;
    let mut hz = 0.0;
    // SAFETY: two out parameters.
    // SAFETY: two out parameters.
    unsafe { crate::gfx::present::live::vka_present_rates(&raw mut wfps, &raw mut hz) };
    let pct = if hint::hooks().with_gpu() { span_pct() } else { 0 };
    // Other threads join the session under the mutex.
    let (have, tg) = {
        let g = hint::mu();
        (!g.s.0.is_null(), g.target)
    };
    let adpf = if !have {
        "no session".to_owned()
    } else if pct != 0 {
        format!("span against {:.1} ms", tg as f64 / 1e6)
    } else {
        format!("present period against {:.1} ms", tg as f64 / 1e6)
    };
    let flb = if fl < 0 { fk } else { format!("{fk} {fl} % ({flr})") };
    let (ng, ns) = (p.ng, p.ns);
    let gpu50 = super::pace::pct(&mut p.gpu_us, ng, 50);
    let gpu90 = super::pace::pct(&mut p.gpu_us, ng, 90);
    let span50 = super::pace::pct(&mut p.span_us, ns, 50);
    let span90 = super::pace::pct(&mut p.span_us, ns, 90);
    let rec_ms = if nf != 0.0 { (rec - p.rec0) as f64 / 1e6 / nf } else { 0.0 };
    let cpu_ms = if nf != 0.0 { (cpu - p.cpu0) as f64 / 1e6 / nf } else { 0.0 };
    let draws_per = if nf != 0.0 { (draws - p.draws0) as f64 / nf } else { 0.0 };
    vlog!(
        "{}",
        lines::pace(
            f,
            s,
            &itv,
            nf / s,
            [gpu50, gpu90],
            [span50, span90],
            rec_ms,
            cpu_ms,
            draws_per,
            &flb,
            &adpf,
            wfps,
            hz,
            th_status(),
            th_headroom(),
            &cpus,
            &gpus
        )
    );
    pace_cost(f, nf, draws - p.draws0, rec_ms);
    p.reset(now, f, draws, rec, cpu);
}

/// The thermal manager, looked up once from any thread.
struct Thermal {
    mgr: Ptr,
    st: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    hr: Option<unsafe extern "C" fn(*mut c_void, c_int) -> f32>,
}

static THERMAL: OnceLock<Thermal> = OnceLock::new();

fn thermal() -> &'static Thermal {
    THERMAL.get_or_init(|| {
        // SAFETY: a library name; the handle is kept for the process's life by the symbols taken from it.
        let lib = unsafe { libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW) };
        if lib.is_null() {
            return Thermal { mgr: Ptr(std::ptr::null_mut()), st: None, hr: None };
        }
        // SAFETY: each symbol has the type of the field it goes to.
        let sym = |name: &std::ffi::CStr| unsafe { libc::dlsym(lib, name.as_ptr()) };
        let acq = sym(c"AThermal_acquireManager");
        if acq.is_null() {
            return Thermal { mgr: Ptr(std::ptr::null_mut()), st: None, hr: None };
        }
        // SAFETY: AThermal_acquireManager takes nothing and answers the manager.
        let mgr = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(acq)() };
        let st: Option<unsafe extern "C" fn(*mut c_void) -> c_int> = match sym(c"AThermal_getCurrentThermalStatus") {
            p if p.is_null() => None,
            p => Some(unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> c_int>(p) }),
        };
        let hr: Option<unsafe extern "C" fn(*mut c_void, c_int) -> f32> = match sym(c"AThermal_getThermalHeadroom") {
            p if p.is_null() => None,
            p => Some(unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, c_int) -> f32>(p) }),
        };
        Thermal { mgr: Ptr(mgr), st, hr }
    })
}

/// The thermal status (-1: not available).
fn th_status() -> i32 {
    let t = thermal();
    if t.mgr.0.is_null() {
        return -1;
    }
    t.st.map_or(-1, |st| unsafe { st(t.mgr.0) })
}

/// The headroom: NaN when the platform has none.
fn th_headroom() -> f64 {
    let t = thermal();
    if t.mgr.0.is_null() {
        return f64::NAN;
    }
    t.hr.map_or(f64::NAN, |hr| unsafe { hr(t.mgr.0, 0) } as f64)
}

/// The cost line's counters from the last window.
struct Cost0 {
    rtid: c_int,
    etid: c_int,
    r0: Thr,
    e0: Thr,
    b0: u64,
    p0: u64,
    c0: u64,
    ce0: u64,
    cu0: u64,
    cs0: u64,
    sl0: u64,
    ql0: u64,
    qc0: u64,
    qn0: u64,
    qh0: [u64; 4],
}

impl Cost0 {
    const fn new() -> Cost0 {
        Cost0 {
            rtid: 0,
            etid: 0,
            r0: Thr::ZERO,
            e0: Thr::ZERO,
            b0: 0,
            p0: 0,
            c0: 0,
            ce0: 0,
            cu0: 0,
            cs0: 0,
            sl0: 0,
            ql0: 0,
            qc0: 0,
            qn0: 0,
            qh0: [0; 4],
        }
    }
}

/// The second pace line: where the recording's time goes.
fn pace_cost(f: u64, nf: f64, draws: u64, rec_ms: f64) {
    static LAST: Mutex<Cost0> = Mutex::new(Cost0::new());
    let mut l = lock(&LAST);
    let bg;
    let pr;
    let cm;
    let ce;
    let cu;
    let cs;
    let mut ql = 0u64;
    let mut qc = 0u64;
    let mut qn = 0u64;
    let mut qh = [0u64; 4];
    let sl;
    // SAFETY: four out parameters.
    unsafe { vka_qhold_stats(qh.as_mut_ptr()) };
    let sh = submission::shared();
    bg = sh.clocks.begin.load(Relaxed);
    pr = sh.clocks.prep.load(Relaxed);
    cm = sh.clocks.commit.load(Relaxed);
    ce = sh.clocks.cm_enc.load(Relaxed);
    cu = sh.clocks.cm_up.load(Relaxed);
    cs = sh.clocks.cm_sub.load(Relaxed);
    sl = sh.clocks.slot.load(Relaxed);
    // SAFETY: three out parameters.
    unsafe { vka_submit_stats(&mut ql, &mut qc, &mut qn) };
    let (rt, et) = (sh.rec_tid(), vka_enc_tid());
    let disk = Disk::new();
    let mut r1 = Thr::default();
    let mut e1 = Thr::default();
    let (rok, eok) = (thread(&disk, rt, &mut r1), thread(&disk, et, &mut e1));
    // A new thread: its counters come from the next window.
    let (rfirst, efirst) = (rt != l.rtid, et != l.etid);
    let rd = delta(&l.r0, &r1);
    let ed = delta(&l.e0, &e1);
    // SAFETY: a present on the replay thread, with no borrow of the draw path's state held.
    let (dp, dus) = unsafe { crate::gfx::draw::draw() }.pace();
    let mut ep = [0u8; 400];
    // SAFETY: a buffer of 400 bytes.
    unsafe { vka_enc_pace(ep.as_mut_ptr().cast(), ep.len(), nf) };
    let text = |b: &[u8]| -> String {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..n]).into_owned()
    };
    let ep = text(&ep);
    let per = |v: u64| v as f64 / 1e6 / nf;
    let prep = if nf != 0.0 { per(pr.wrapping_sub(l.p0)) } else { 0.0 };
    let c = Cost {
        frame: f,
        rec_ms,
        draws_ms: if nf != 0.0 { dus * draws as f64 / nf / 1e3 } else { 0.0 },
        prep_ms: prep,
        begin_ms: if nf != 0.0 { per(bg.wrapping_sub(l.b0)) - prep } else { 0.0 },
        slot_ms: if nf != 0.0 { per(sl.wrapping_sub(l.sl0)) } else { 0.0 },
        commit_ms: if nf != 0.0 { per(cm.wrapping_sub(l.c0)) } else { 0.0 },
        enc_ms: per(ce.wrapping_sub(l.ce0)),
        up_ms: per(cu.wrapping_sub(l.cu0)),
        sub_ms: per(cs.wrapping_sub(l.cs0)),
        submits_per_frame: (qn.wrapping_sub(l.qn0)) as f64 / nf,
        submit_lock_ms: per(ql.wrapping_sub(l.ql0)),
        submit_call_ms: per(qc.wrapping_sub(l.qc0)),
        present_ms: per(qh[0].wrapping_sub(l.qh0[0]) + qh[1].wrapping_sub(l.qh0[1])),
        present_submit_ms: per(qh[0].wrapping_sub(l.qh0[0])),
        present_khr_ms: per(qh[1].wrapping_sub(l.qh0[1])),
        gpu_floor_ms: per(qh[2].wrapping_sub(l.qh0[2])),
        replay: if rok && !rfirst && nf != 0.0 {
            lines::thread_time(&rd, nf)
        } else if rok {
            "from the next line".into()
        } else {
            "not readable".into()
        },
        encoder: if eok && !efirst && nf != 0.0 {
            lines::thread_time(&ed, nf)
        } else if eok {
            "from the next line".into()
        } else if et != 0 {
            "not readable".into()
        } else {
            "off".into()
        },
        enc_calls: if ep.is_empty() { "none".into() } else { ep },
        draw_path: if dp.is_empty() { "no draws timed".into() } else { dp },
    };
    if nf != 0.0 {
        vlog!("{}", lines::cost(&c));
    }
    l.rtid = rt;
    l.etid = et;
    if rok {
        l.r0 = r1;
    }
    if eok {
        l.e0 = e1;
    }
    l.b0 = bg;
    l.p0 = pr;
    l.c0 = cm;
    l.sl0 = sl;
    l.ce0 = ce;
    l.cu0 = cu;
    l.cs0 = cs;
    l.ql0 = ql;
    l.qc0 = qc;
    l.qn0 = qn;
    l.qh0 = qh;
}

/// The counters `mtl_frame_extra` compares with.
struct Extra0 {
    room: u64,
    sub: u64,
    enc: u64,
    save: u64,
    pw: u64,
    pl: u64,
    plb: u64,
    pln: u64,
    gv: u64,
    wr: u64,
    wo: u64,
    pt: u64,
    sc: u64,
    nn: u64,
    nns: u64,
    kept: u64,
    skip: u64,
    fill: u64,
    init: bool,
}

impl Extra0 {
    const fn new() -> Extra0 {
        Extra0 {
            room: 0,
            sub: 0,
            enc: 0,
            save: 0,
            pw: 0,
            pl: 0,
            plb: 0,
            pln: 0,
            gv: 0,
            wr: 0,
            wo: 0,
            pt: 0,
            sc: 0,
            nn: 0,
            nns: 0,
            kept: 0,
            skip: 0,
            fill: 0,
            init: false,
        }
    }
}

/// At the end of each game frame on the game's presenting thread: what the replay side spent or waited
/// since the last frame.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_frame_extra(f: u64, out: *mut c_char, n: usize) {
    let mut kept = 0u64;
    let mut skip = 0u64;
    let mut fill = 0u64;
    // SAFETY: three out parameters.
    unsafe { vka_pso_frame_waits(&mut kept, &mut skip, &mut fill) };
    let mut nn = 0u64;
    let mut nns = 0u64;
    // SAFETY: two out parameters.
    unsafe { vka_tex_new_stats(&mut nn, &mut nns) };
    let mut room = 0u64;
    let mut sub = 0u64;
    let enc = vka_enc_waits();
    let mut save = 0u64;
    let mut pw = 0u64;
    let mut pl = 0u64;
    let mut plb = 0u64;
    let mut pln = 0u64;
    let mut gv = 0u64;
    let mut wr = 0u64;
    let mut wo = 0u64;
    let t = threads::now_ns(); // the sampler's clock: its readings are compared with this
    let sc = unsafe { vka_worker_sub_cpu() };
    // SAFETY: two out parameters.
    unsafe { vka_worker_waits(&mut room, &mut sub) };
    // SAFETY: two out parameters.
    unsafe { vka_pso_waits(&mut save, &mut pw) };
    // SAFETY: six out parameters.
    unsafe { vka_mem_waits(&mut pl, &mut plb, &mut pln, &mut gv, &mut wr, &mut wo) };
    sampler_on();
    let mut l = lock(&EXTRA);
    if l.init && n != 0 {
        let text = lines::frame_extra(
            (room - l.room) as f64 / 1e6,
            (sub - l.sub) as f64 / 1e6,
            (sc - l.sc) as f64 / 1e6,
            (enc - l.enc) as f64 / 1e6,
            (save - l.save) as f64 / 1e6,
            (pw - l.pw) as f64 / 1e6,
            (pl - l.pl) as f64 / 1e6,
            pln - l.pln,
            (plb - l.plb) as f64 / 1_048_576.0,
            (gv - l.gv) as f64 / 1e6,
            (wr - l.wr) as f64 / 1e6,
            (wo - l.wo) as f64 / 1e6,
            nn - l.nn,
            (nns - l.nns) as f64 / 1e6,
            (kept - l.kept) as f64 / 1e6,
            (fill - l.fill) as f64 / 1e6,
            skip - l.skip,
        );
        // SAFETY: n bytes at out.
        cstr::put(unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), n) }, text.as_bytes());
        // A long frame: the sampler names its busiest threads, read back at print time.
        if sampler_on() && t - l.pt >= threads::LONG_NS {
            threads::ask(f, l.pt);
        }
    } else if n != 0 {
        // SAFETY: n bytes at out.
        unsafe { *out = 0 };
    }
    l.room = room;
    l.sub = sub;
    l.enc = enc;
    l.save = save;
    l.pw = pw;
    l.pl = pl;
    l.plb = plb;
    l.pln = pln;
    l.gv = gv;
    l.wr = wr;
    l.wo = wo;
    l.pt = t;
    l.sc = sc;
    l.nn = nn;
    l.nns = nns;
    l.kept = kept;
    l.skip = skip;
    l.fill = fill;
    l.init = true;
}

static EXTRA: Mutex<Extra0> = Mutex::new(Extra0::new());

/// The sampler thread, made once. False when it could not be made.
fn sampler_on() -> bool {
    static ON: AtomicI32 = AtomicI32::new(-1);
    let v = ON.load(Relaxed);
    if v >= 0 {
        return v != 0;
    }
    let ok = threads::start();
    ON.store(c_int::from(ok), Relaxed);
    ok
}

/// When the long-frame line is printed, 8 frames later: the GPU's span against its busy time, and the
/// busiest threads the sampler named.
///
/// # Safety
/// `out` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_gpu_extra(f: u64, out: *mut c_char, n: usize) {
    let sh = submission::shared();
    let s = sh.times.span_ms(f);
    let b = sh.times.gpu_ms(f);
    if n == 0 {
        return;
    }
    let mut text = lines::gpu_extra(s, b, threads::answer(f).as_deref().unwrap_or(""));
    if threads::pending(f) {
        text.push_str("; busiest threads: not read yet");
    }
    // SAFETY: n bytes at out.
    cstr::put(unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), n) }, text.as_bytes());
}