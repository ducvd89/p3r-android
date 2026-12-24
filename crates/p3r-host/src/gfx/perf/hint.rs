//! The ADPF performance hint session (`vka_perf.c`): what Apple's time-constraint policy does for
//! nvn_mtl.m's present thread. The threads that carry a frame are in one session whose target is the
//! present period, and each frame reports how long the submitting thread worked on it, so the system
//! keeps the clocks those threads need instead of ramping down between frames and back up late.
//!
//! The entry points are looked up at run time: libandroid has them from API 33, `setThreads` from 34.
//! The session, its thread list and its target are under one mutex; [`session_update`] runs with it
//! held, and so does every call that changes the target.

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use crate::gfx::perf::lines::features;
use crate::{vlog, vred};

/// A pointer of the platform's, held across threads: the session is made and used under one mutex, and
/// the manager outlives the process.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Ptr(pub *mut c_void);
// SAFETY: nothing hands the same object to two threads at once.
unsafe impl Send for Ptr {}
// SAFETY: as above.
unsafe impl Sync for Ptr {}

type Manager = *mut c_void;
pub type Session = Ptr;
type Work = *mut c_void;
type Config = *mut c_void;

/// The entry points of libandroid, looked up once by [`avail`].
pub struct H {
    pub get: Option<unsafe extern "C" fn() -> Manager>,
    pub create: Option<unsafe extern "C" fn(Manager, *const i32, usize, i64) -> Session>,
    pub target: Option<unsafe extern "C" fn(Session, i64) -> i32>,
    pub report: Option<unsafe extern "C" fn(Session, i64) -> i32>,
    pub threads: Option<unsafe extern "C" fn(Session, *const i32, usize) -> i32>,
    pub close: Option<unsafe extern "C" fn(Session)>,
    pub wd_create: Option<unsafe extern "C" fn() -> Work>,
    pub wd_release: Option<unsafe extern "C" fn(Work)>,
    pub wd_start: Option<unsafe extern "C" fn(Work, i64)>,
    pub wd_total: Option<unsafe extern "C" fn(Work, i64)>,
    pub wd_cpu: Option<unsafe extern "C" fn(Work, i64)>,
    pub wd_gpu: Option<unsafe extern "C" fn(Work, i64)>,
    pub report2: Option<unsafe extern "C" fn(Session, Work) -> i32>,
    // API 36: a session made from a creation config, marked as part of the graphics pipeline, and the
    // feature query.
    cfg_create: Option<unsafe extern "C" fn() -> Config>,
    cfg_release: Option<unsafe extern "C" fn(Config)>,
    cfg_tids: Option<unsafe extern "C" fn(Config, *const i32, usize)>,
    cfg_target: Option<unsafe extern "C" fn(Config, i64)>,
    cfg_pipeline: Option<unsafe extern "C" fn(Config, bool)>,
    create_cfg: Option<unsafe extern "C" fn(Manager, Config, *mut Session) -> i32>,
    feature: Option<unsafe extern "C" fn(i32) -> bool>,
}

impl H {
    const fn none() -> H {
        H {
            get: None,
            create: None,
            target: None,
            report: None,
            threads: None,
            close: None,
            wd_create: None,
            wd_release: None,
            wd_start: None,
            wd_total: None,
            wd_cpu: None,
            wd_gpu: None,
            report2: None,
            cfg_create: None,
            cfg_release: None,
            cfg_tids: None,
            cfg_target: None,
            cfg_pipeline: None,
            create_cfg: None,
            feature: None,
        }
    }

    /// Whether a report can carry a frame's GPU time.
    pub const fn with_gpu(&self) -> bool {
        self.report2.is_some() && self.wd_create.is_some() && self.wd_gpu.is_some()
    }

    /// The manager, when it is there.
    fn manager(&self) -> Manager {
        // SAFETY: avail() has answered, so get is there and answers a manager.
        unsafe { self.get.map_or(std::ptr::null_mut(), |g| g()) }
    }

    /// A graphics-pipeline session of `tids`, or null.
    fn pipeline_session(&self, tids: &[i32], target: i64) -> Session {
        let (Some(cfg_create), Some(cfg_tids), Some(cfg_target), Some(cfg_pipeline), Some(create_cfg)) =
            (self.cfg_create, self.cfg_tids, self.cfg_target, self.cfg_pipeline, self.create_cfg)
        else {
            return Ptr(std::ptr::null_mut());
        };
        // SAFETY: the config's own, and it is released below.
        let c = unsafe { cfg_create() };
        if c.is_null() {
            return Ptr(std::ptr::null_mut());
        }
        // SAFETY: the config is open.
        let (s, r) = unsafe {
            cfg_tids(c, tids.as_ptr(), tids.len());
            cfg_target(c, target);
            cfg_pipeline(c, true);
            let mut s = Ptr(std::ptr::null_mut());
            let r = create_cfg(self.manager(), c, &mut s);
            (s, r)
        };
        // SAFETY: the config is open.
        unsafe { self.cfg_release.map(|r| r(c)) };
        if r != 0 || s.0.is_null() {
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, SeqCst) < 2 {
                vlog!("ADPF graphics pipeline session of {} threads not made ({r}): a plain one", tids.len());
            }
            Ptr(std::ptr::null_mut())
        } else {
            s
        }
    }
}

/// The entry points, set once by [`avail`]. Before that there are none, and nothing asks for them.
static HOOKS: OnceLock<H> = OnceLock::new();
static NONE: H = H::none();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The entry points.
pub fn hooks() -> &'static H {
    HOOKS.get().unwrap_or(&NONE)
}

/// 0 not tried, 1 usable, -1 not available or off.
static STATE: AtomicI32 = AtomicI32::new(0);

/// At most this many threads are in the session.
pub const MAXT: usize = 16;

/// The session, its thread list and its target.
#[derive(Clone, Copy)]
pub struct Session0 {
    pub s: Ptr,
    tids: [i32; MAXT],
    nt: usize,
    dirty: bool,
    pub target: i64,
}

static SESSION: Mutex<Session0> = Mutex::new(Session0 { s: Ptr(std::ptr::null_mut()), tids: [0; MAXT], nt: 0, dirty: false, target: 16_666_667 });

/// The session's mutex: the thread list, the target and the session itself.
pub fn mu() -> MutexGuard<'static, Session0> {
    lock(&SESSION)
}

impl Session0 {
    /// The thread list, as a slice.
    pub fn tids(&self) -> &[i32] {
        &self.tids[..self.nt]
    }

    pub fn nt(&self) -> usize {
        self.nt
    }

    /// Adds a thread and marks the list dirty.
    pub fn add(&mut self, t: i32) {
        self.tids[self.nt] = t;
        self.nt += 1;
        self.dirty = true;
    }
}

/// The entry points, looked up once. A failure is remembered: the session is never tried again, and the
/// red line is said once.
pub fn avail() -> bool {
    if STATE.load(SeqCst) != 0 {
        return STATE.load(SeqCst) > 0;
    }
    // one thread does the work; the others see the state it leaves
    if STATE.compare_exchange(0, -1, SeqCst, SeqCst).is_err() {
        return STATE.load(SeqCst) > 0;
    }
    // SAFETY: a library name; the handle is kept for the process's life by the symbols taken from it.
    let lib = unsafe { libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW) };
    if lib.is_null() {
        return false;
    }
    // SAFETY: each symbol has the type of the field it goes to.
    let sym = |name: &std::ffi::CStr| unsafe { libc::dlsym(lib, name.as_ptr()) };
    macro_rules! get {
        ($($f:ident = $n:literal),*) => {$({
            let p = sym($n);
            (!p.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, _>(p) })
        })*};
    }
    let mut h = H::none();
    h.get = get!(get = c"APerformanceHint_getManager");
    h.create = get!(create = c"APerformanceHint_createSession");
    h.target = get!(target = c"APerformanceHint_updateTargetWorkDuration");
    h.report = get!(report = c"APerformanceHint_reportActualWorkDuration");
    h.threads = get!(threads = c"APerformanceHint_setThreads");
    h.close = get!(close = c"APerformanceHint_closeSession");
    h.wd_create = get!(wd_create = c"AWorkDuration_create");
    h.wd_release = get!(wd_release = c"AWorkDuration_release");
    h.wd_start = get!(wd_start = c"AWorkDuration_setWorkPeriodStartTimestampNanos");
    h.wd_total = get!(wd_total = c"AWorkDuration_setActualTotalDurationNanos");
    h.wd_cpu = get!(wd_cpu = c"AWorkDuration_setActualCpuDurationNanos");
    h.wd_gpu = get!(wd_gpu = c"AWorkDuration_setActualGpuDurationNanos");
    h.report2 = get!(report2 = c"APerformanceHint_reportActualWorkDuration2");
    if h.get.is_none() || h.create.is_none() || h.target.is_none() || h.report.is_none() || h.manager().is_null() {
        vred!("no ADPF performance hint manager: the frame's threads run on the default governor");
        return false;
    }
    h.cfg_create = get!(cfg_create = c"ASessionCreationConfig_create");
    h.cfg_release = get!(cfg_release = c"ASessionCreationConfig_release");
    h.cfg_tids = get!(cfg_tids = c"ASessionCreationConfig_setTids");
    h.cfg_target = get!(cfg_target = c"ASessionCreationConfig_setTargetWorkDurationNanos");
    h.cfg_pipeline = get!(cfg_pipeline = c"ASessionCreationConfig_setGraphicsPipeline");
    h.create_cfg = get!(create_cfg = c"APerformanceHint_createSessionUsingConfig");
    h.feature = get!(feature = c"APerformanceHint_isFeatureSupported");
    if let Some(feature) = h.feature {
        // APerformanceHintFeature in the NDK's order: sessions, power efficiency, surface binding,
        // graphics pipeline, auto CPU, auto GPU.
        const NM: [&str; 6] = ["sessions", "power efficiency", "surface binding", "graphics pipeline", "auto CPU", "auto GPU"];
        let list: Vec<String> = NM
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{n} {}", i32::from(unsafe { feature(i as i32) })))
            .collect();
        vlog!("{}", features(&list.join(","), h.with_gpu()));
    }
    // avail() has answered once, so this cannot fail
    let _ = HOOKS.set(h);
    STATE.store(1, SeqCst);
    true
}

/// Puts the thread list into the session, or makes a new one with it. The caller holds the mutex (`g` is what it guards).
///
/// `setThreads` that answers 0 keeps the session; else it is closed and made again, first as a
/// graphics-pipeline session, then plainly.
pub fn session_update(g: &mut Session0) {
    let h = hooks();
    if !g.dirty || g.nt == 0 {
        return;
    }
    g.dirty = false;
    if !g.s.0.is_null() {
        if let Some(threads) = h.threads {
            // SAFETY: the session is open and the list is g.nt longs.
            if unsafe { threads(g.s, g.tids.as_ptr(), g.nt) } == 0 {
                return;
            }
        }
        if let Some(close) = h.close {
            // SAFETY: the session is open.
            unsafe { close(g.s) };
        }
    }
    g.s = h.pipeline_session(&g.tids[..g.nt], g.target);
    let pipe = !g.s.0.is_null();
    if g.s.0.is_null() {
        // SAFETY: the manager is there and the list is g.nt longs.
        g.s = unsafe { h.create.unwrap()(h.manager(), g.tids.as_ptr(), g.nt, g.target) };
    }
    if g.s.0.is_null() {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.fetch_add(1, SeqCst) < 2 {
            vred!("ADPF session of {} threads not made", g.nt);
        }
    } else {
        vlog!(
            "ADPF session{}: {} threads, target {:.2} ms",
            if pipe { " (graphics pipeline)" } else { "" },
            g.nt,
            g.target as f64 / 1e6
        );
    }
}