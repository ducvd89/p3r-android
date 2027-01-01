//! The queues of the threads that make pipelines off the frame path (`vka_pso.c`, `as_*`, `cq_*`,
//! `opt_*`), and the one condition the map's waiters sleep on.
//!
//! DM_VK_PSO_ASYNC=N (default 0) is a stopgap for frame-path pipelines on slow compilers: on a miss the
//! entry is made on one of N background threads and its draws are skipped until it is there. The queue's
//! order is the job of least predicted cost first, the oldest in its turn; after `FAIR_NS` the oldest job
//! takes turns with the cheapest, and the credit that pays for it lives inside the queue's own mutex.
//! The compute lane (DM_VK_CS_LANE) is a stack of its own, built outside the graphics gate, cheapest
//! first and among equals the newest, and waits while the phone has less than 1024 MiB available. The
//! optimizer makes the optimized twin of a linked pipeline, one thread, started at its first job.
//!
//! [`pick`] is the queue's rule, free of threads and tested.

use super::gate::FAIR_NS;
use super::key::GKey;
#[cfg(all(target_os = "android", not(test)))]
use super::lane;
use super::layout::Layout;
use super::store;
use crate::gfx::shader::types::{Shader, NSTAGE};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
#[cfg(not(all(target_os = "android", not(test))))]
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// `g_busy_cv`: the one condition of the one lock. An entry is published with [`store::Entry::publish`]
/// while [`super::stats::lock`] is held, and the waiters are woken under that same hold.
pub static BUSY_CV: Condvar = Condvar::new();

/// A queued graphics job. `cost` is the predicted compile time in bytes of SPIR-V ([`store`]'s
/// `as_cost`).
pub struct GfxJob {
    pub e: &'static store::Entry,
    pub len: usize,
    pub sh: [*mut Shader; NSTAGE],
    pub lay: Layout,
    pub k: GKey,
    pub t0: u64,
    pub cost: u64,
}

/// A queued compute job: its entry, its shader, its layout and the five retype masks.
pub struct CsJob {
    pub e: &'static store::Entry,
    pub cs: *mut Shader,
    pub lay: Layout,
    pub m: [u64; 5],
    pub t0: u64,
    pub cost: u64,
}

/// One queued job, on the graphics queue or the compute lane's.
pub enum AsJob {
    Gfx(GfxJob),
    Cs(CsJob),
}

// SAFETY: a job is made and taken by one thread at a time, and the shaders and the entry it holds outlive
// every queue that holds it.
unsafe impl Send for AsJob {}
unsafe impl Sync for AsJob {}

impl AsJob {
    /// Its predicted cost and the time it was queued, as [`pick`] takes them.
    pub fn cost_t0(&self) -> (u64, u64) {
        match self {
            AsJob::Gfx(j) => (j.cost, j.t0),
            AsJob::Cs(j) => (j.cost, j.t0),
        }
    }

    /// The time it was queued.
    pub fn t0(&self) -> u64 {
        match self {
            AsJob::Gfx(j) => j.t0,
            AsJob::Cs(j) => j.t0,
        }
    }

    /// The entry it publishes.
    pub fn entry(&self) -> &'static store::Entry {
        match self {
            AsJob::Gfx(j) => j.e,
            AsJob::Cs(j) => j.e,
        }
    }
}

/// The queue's rule (`vkpg_take_oldest` and the scan after it): the oldest job in its turn, else the
/// job of least cost, the first of the least among equals. Returns the index taken and whether it was
/// the oldest, which is what the credit is paid for.
pub fn pick(costs: impl Iterator<Item = (u64, u64)>, now: u64, credit: i64) -> (usize, bool) {
    let mut head: Option<(u64, u64)> = None;
    let mut best = 0usize;
    let mut best_cost = u64::MAX;
    for (i, (cost, t0)) in costs.enumerate() {
        if i == 0 {
            head = Some((cost, t0));
        }
        if cost < best_cost {
            best = i;
            best_cost = cost;
        }
    }
    let Some((_, t0)) = head else { return (0, true) };
    if super::gate::take_oldest(now.wrapping_sub(t0), FAIR_NS, credit) {
        return (0, true);
    }
    (best, best == 0)
}

/// The graphics queue (`g_as_*`): its jobs, its lock, its condvar, the credit inside the lock, and the
/// counts the line reads.
pub struct AsQueue {
    q: Mutex<Q>,
    cv: Condvar,
    pub queued: AtomicU64,
    pub made: AtomicU64,
    pub fetched: AtomicU64,
    pub skips: AtomicU64,
    pub ns: AtomicU64,
    pub lat_max_ns: AtomicU64,
    pub depth: AtomicI32,
    pub depth_max: AtomicI32,
    pub threads: AtomicI32,
}

/// What the queue's mutex covers: the jobs and the credit that pays for the oldest picks.
struct Q {
    jobs: VecDeque<Box<AsJob>>,
    credit: i64,
    cheap_n: u64,
    old_n: u64,
    lat_cheap_ns: u64,
    lat_old_ns: u64,
}

impl AsQueue {
    const fn new() -> AsQueue {
        AsQueue {
            q: Mutex::new(Q { jobs: VecDeque::new(), credit: 0, cheap_n: 0, old_n: 0, lat_cheap_ns: 0, lat_old_ns: 0 }),
            cv: Condvar::new(),
            queued: AtomicU64::new(0),
            made: AtomicU64::new(0),
            fetched: AtomicU64::new(0),
            skips: AtomicU64::new(0),
            ns: AtomicU64::new(0),
            lat_max_ns: AtomicU64::new(0),
            depth: AtomicI32::new(0),
            depth_max: AtomicI32::new(0),
            threads: AtomicI32::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Q> {
        self.q.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One more job queued, here or on the compute lane: raised before it is linked, so a reader that sees
    /// it in the queue sees the depth too.
    pub fn count(&self) {
        let d = self.depth.fetch_add(1, Relaxed) + 1;
        self.depth_max.fetch_max(d, Relaxed);
        self.queued.fetch_add(1, Relaxed);
    }

    /// Queues a job that [`AsQueue::count`] counted.
    pub fn push(&self, j: AsJob) {
        let mut g = self.lock();
        g.jobs.push_back(Box::new(j));
        self.cv.notify_one();
    }

    /// Waits for a job and takes it by [`pick`]. Returns the job and whether it was the oldest.
    pub fn take(&self) -> (Box<AsJob>, bool) {
        let mut g = self.lock();
        loop {
            if !g.jobs.is_empty() {
                let now = super::builds::now_ns();
                let costs = g.jobs.iter().map(|j| j.cost_t0());
                let (i, oldest) = pick(costs, now, g.credit);
                let j = g.jobs.remove(i).unwrap();
                return (j, oldest);
            }
            g = self.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Takes back the job of this entry, wherever it is in the queue, as the replay thread does
    /// (`vka_gfx_pipeline_now`). None when no thread has it.
    pub fn take_back(&self, e: &'static store::Entry) -> Option<Box<AsJob>> {
        let mut g = self.lock();
        let at = g.jobs.iter().position(|j| std::ptr::eq(j.entry(), e))?;
        g.jobs.remove(at)
    }

    /// Pays or takes back the credit after a job. The credit moves by the time SPENT; the latency
    /// numbers by the time from the miss.
    pub fn paid(&self, oldest: bool, spent: u64, lat: u64) {
        let mut g = self.lock();
        if oldest {
            g.credit = g.credit.wrapping_sub(spent as i64);
            g.old_n += 1;
            g.lat_old_ns = g.lat_old_ns.wrapping_add(lat);
        } else {
            g.credit = g.credit.wrapping_add(spent as i64);
            g.cheap_n += 1;
            g.lat_cheap_ns = g.lat_cheap_ns.wrapping_add(lat);
        }
        // Cheap time saved up while nothing was old does not buy a run of oldest picks later.
        if g.credit > FAIR_NS as i64 {
            g.credit = FAIR_NS as i64;
        }
    }

    /// The cheapest and oldest counts and their mean waits, for the line.
    pub fn means(&self) -> (u64, u64, f64, f64) {
        let g = self.lock();
        let cl = if g.cheap_n != 0 { g.lat_cheap_ns as f64 / 1e6 / g.cheap_n as f64 } else { 0.0 };
        let ol = if g.old_n != 0 { g.lat_old_ns as f64 / 1e6 / g.old_n as f64 } else { 0.0 };
        (g.cheap_n, g.old_n, cl, ol)
    }
}

/// The graphics queue.
pub static AS: AsQueue = AsQueue::new();

/// The compute lane's queue (`g_cq_*`): a stack, newest first, outside the graphics gate; the cheapest
/// is the first of the least cost from the head, so among equals the newest.
pub struct CqQueue {
    q: Mutex<VecDeque<Box<AsJob>>>,
    cv: Condvar,
    pub up: AtomicI32,
}

impl CqQueue {
    const fn new() -> CqQueue {
        CqQueue { q: Mutex::new(VecDeque::new()), cv: Condvar::new(), up: AtomicI32::new(0) }
    }

    /// Queues a job at the head, as the C's list is.
    pub fn push(&self, j: AsJob) {
        let mut g = self.q.lock().unwrap_or_else(PoisonError::into_inner);
        g.push_front(Box::new(j));
        self.cv.notify_one();
    }

    /// The cheapest job, the first of the cheapest among equals from the head.
    pub fn take(&self) -> Box<AsJob> {
        let mut g = self.q.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if !g.is_empty() {
                let mut best = 0usize;
                let mut best_cost = u64::MAX;
                for (i, j) in g.iter().enumerate() {
                    let (cost, _) = j.cost_t0();
                    if cost < best_cost {
                        best = i;
                        best_cost = cost;
                    }
                }
                return g.remove(best).unwrap();
            }
            g = self.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The compute lane's queue.
pub static CQ: CqQueue = CqQueue::new();

/// The optimizer's queue (`g_opt_*`): the optimized twins of the linked pipelines, oldest first.
pub struct OptQueue {
    q: Mutex<VecDeque<OptJob>>,
    cv: Condvar,
}

/// One optimized twin.
pub struct OptJob {
    pub e: &'static store::Entry,
    pub sh: [*mut Shader; NSTAGE],
    pub lay: Layout,
    pub k: GKey,
}

// SAFETY: as [`AsJob`]: one thread takes a twin at a time, and what it holds outlives the queue.
unsafe impl Send for OptJob {}
unsafe impl Sync for OptJob {}

impl OptQueue {
    const fn new() -> OptQueue {
        OptQueue { q: Mutex::new(VecDeque::new()), cv: Condvar::new() }
    }

    /// Queues a twin, and starts the thread at the first one, as the C does.
    pub fn push(&self, e: &'static store::Entry, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey) {
        // No thread: the linked pipeline stays.
        #[cfg(all(target_os = "android", not(test)))]
        if !start_opt() {
            return;
        }
        super::stats::lock().opt_waiting += 1;
        let mut g = self.q.lock().unwrap_or_else(PoisonError::into_inner);
        g.push_back(OptJob { e, sh: *sh, lay: *lay, k: *k });
        self.cv.notify_one();
    }

    pub fn take(&self) -> OptJob {
        let mut g = self.q.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(j) = g.pop_front() {
                return j;
            }
            g = self.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The optimizer's queue.
pub static OPT: OptQueue = OptQueue::new();

/// The optimizer's thread, started at its first job; false: it could not be, said once.
#[cfg(all(target_os = "android", not(test)))]
fn start_opt() -> bool {
    static UP: OnceLock<bool> = OnceLock::new();
    *UP.get_or_init(|| {
        let ok = spawn(c"vk-psopt", opt_main);
        if !ok {
            pvred!("pipeline optimizer thread not started: linked pipelines stay");
        }
        ok
    })
}

/// The draws not skipped (`vka_gfx_pipeline_now`), by reason: a small target, memory written
/// (`g_sp_n[2]`), their frame time (`g_sp_ns`), and of them those the pipeline cache held after all
/// (`g_sp_cached`) and those a background thread was already making (`g_sp_waited`).
pub static SP_N: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
pub static SP_NS: AtomicU64 = AtomicU64::new(0);
pub static SP_CACHED: AtomicU64 = AtomicU64::new(0);
pub static SP_WAITED: AtomicU64 = AtomicU64::new(0);

/// The frame path's links (`g_ln_n`), their time (`g_ln_ns`, `g_ln_max_ns`) and the misses whose shader
/// parts the cache lacked (`g_ln_unready`).
pub static LN_N: AtomicU64 = AtomicU64::new(0);
pub static LN_NS: AtomicU64 = AtomicU64::new(0);
pub static LN_MAX_NS: AtomicU64 = AtomicU64::new(0);
pub static LN_UNREADY: AtomicU64 = AtomicU64::new(0);

/// Those misses by what the lists held (`g_mr_*`), and the pipeline states the frame path fills
/// (`g_pfill_*`).
pub static MR_UNLISTED: AtomicU64 = AtomicU64::new(0);
pub static MR_STATE: AtomicU64 = AtomicU64::new(0);
pub static MR_LISTED: AtomicU64 = AtomicU64::new(0);
pub static PFILL_N: AtomicU64 = AtomicU64::new(0);
pub static PFILL_NS: AtomicU64 = AtomicU64::new(0);
pub static PFILL_MAX_NS: AtomicU64 = AtomicU64::new(0);

/// One pipeline state fill's time, ns (`g_pfill_*`).
pub fn pfill(d: u64) {
    PFILL_N.fetch_add(1, Relaxed);
    PFILL_NS.fetch_add(d, Relaxed);
    PFILL_MAX_NS.fetch_max(d, Relaxed);
}

/// One frame-path link's time, ns (`g_ln_ns`, `g_ln_max_ns`).
pub fn ln(d: u64) {
    LN_NS.fetch_add(d, Relaxed);
    LN_MAX_NS.fetch_max(d, Relaxed);
}

/// The longest a background job's wait took, ns (`g_as_lat_max_ns`), raised by one job.
pub fn lat_max(d: u64) {
    AS.lat_max_ns.fetch_max(d, Relaxed);
}

/// The asynchronous threads the frame path may use now: `DM_VK_PSO_ASYNC`, at most 4, read live. 0: a missing
/// pipeline is waited for. Threads are started when they are first asked for and stay: what is queued is made.
#[cfg(all(target_os = "android", not(test)))]
pub fn as_threads() -> i32 {
    static ASKED: AtomicI32 = AtomicI32::new(0);
    let want = crate::vka_env!("DM_VK_PSO_ASYNC", 0).clamp(0, 4);
    // most calls: nothing new is asked for
    let had = if ASKED.load(Relaxed) < want { ASKED.fetch_max(want, AcqRel) } else { want };
    for _ in had..want {
        if spawn(c"vk-psoasync", as_main) {
            AS.threads.fetch_add(1, Relaxed);
        }
    }
    let n = AS.threads.load(Relaxed);
    if had < want {
        pvlog!(
            "asynchronous pipelines: {n} of {want} background threads (DM_VK_PSO_ASYNC): a pipeline the cache lacks is made off the frame path and its draws are skipped until then"
        );
    }
    n.min(want)
}

/// `cq_start`: the compute lane's threads, two of them.
#[cfg(all(target_os = "android", not(test)))]
pub fn cq_start() {
    for _ in 0..2 {
        if spawn(c"vk-cslane", cq_main) {
            CQ.up.fetch_add(1, Relaxed);
        }
    }
    let n = CQ.up.load(Relaxed);
    if n == 0 {
        pvred!("compute lane: no thread; compute pipelines go through the graphics queue");
    } else {
        pvlog!("compute lane: {n} thread{} beside the graphics gate (DM_VK_CS_LANE)", if n > 1 { "s" } else { "" });
    }
}

/// `cq_on`: the lane is on.
pub const fn cq_on() -> bool {
    true
}

/// Starts one detached thread with the C's name, at nice 10.
#[cfg(all(target_os = "android", not(test)))]
fn spawn(name: &'static std::ffi::CStr, f: fn()) -> bool {
    match std::thread::Builder::new().name(name.to_string_lossy().into_owned()).spawn(move || {
        // SAFETY: the thread's own name and priority.
        unsafe {
            vka_fp_host(name.as_ptr());
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
        f();
    }) {
        Ok(_) => true,
        Err(_) => false,
    }
}

unsafe extern "C" {
    // vka_dev.c: the thread's name for the crash report.
    fn vka_fp_host(who: *const std::ffi::c_char) -> u64;
}

/// The asynchronous threads' main loop (`as_main`).
#[cfg(all(target_os = "android", not(test)))]
fn as_main() {
    loop {
        lane::pause_point();
        let (j, oldest) = AS.take();
        // None: its parts came into the cache while it was queued, linked without the gate.
        let Some(t0) = store::run(&j) else {
            AS.made.fetch_add(1, Relaxed);
            AS.fetched.fetch_add(1, Relaxed);
            AS.depth.fetch_sub(1, Relaxed);
            continue;
        };
        let t1 = super::builds::now_ns();
        lat_max(t1.wrapping_sub(j.t0()));
        AS.paid(oldest, t1.wrapping_sub(t0), t1.wrapping_sub(j.t0()));
        AS.ns.fetch_add(t1.wrapping_sub(t0), Relaxed);
        AS.made.fetch_add(1, Relaxed);
        AS.depth.fetch_sub(1, Relaxed);
    }
}

/// The compute lane's main loop (`cq_main`): cheapest first, and not while the phone is short of memory.
#[cfg(all(target_os = "android", not(test)))]
fn cq_main() {
    loop {
        lane::pause_point();
        let j = CQ.take();
        let mem_mb = 1024u32;
        while mem_mb != 0 {
            let av = lane::mem_avail_mb();
            if av == 0 || av >= u64::from(mem_mb) {
                break;
            }
            // SAFETY: a sleep of the thread's own.
            unsafe { libc::usleep(100_000) };
            lane::pause_point();
        }
        let t0 = super::builds::now_ns();
        match &*j {
            AsJob::Cs(c) => store::run_cs(c),
            AsJob::Gfx(_) => {}
        }
        let t1 = super::builds::now_ns();
        lat_max(t1.wrapping_sub(j.t0()));
        AS.ns.fetch_add(t1.wrapping_sub(t0), Relaxed);
        AS.made.fetch_add(1, Relaxed);
        AS.depth.fetch_sub(1, Relaxed);
    }
}

/// The optimizer's main loop (`opt_main`): one thread, oldest first, never while a draw waits.
#[cfg(all(target_os = "android", not(test)))]
fn opt_main() {
    loop {
        lane::pause_point();
        let j = OPT.take();
        store::run_opt(j.e, &j.sh, &j.lay, &j.k);
    }
}#[cfg(test)]
mod tests {
    use super::*;

    fn gfx(e: &'static store::Entry, cost: u64, t0: u64) -> AsJob {
        AsJob::Gfx(GfxJob { e, len: 0, sh: [std::ptr::null_mut(); NSTAGE], lay: Layout::NULL, k: GKey::ZERO, t0, cost })
    }

    #[test]
    fn the_oldest_takes_its_turn_once_it_has_waited() {
        let now = 1_000_000;
        // Not waited long enough: the cheapest, which is not the first.
        assert_eq!(pick([(100, now), (10, now), (50, now)].into_iter(), now, 0), (1, false));
        // Waited FAIR_NS with the credit: the oldest, whatever its cost.
        assert_eq!(pick([(100, now), (10, now), (50, now)].into_iter(), now + FAIR_NS, 0), (0, true));
        // Waited but the credit is spent: the cheapest again.
        assert_eq!(pick([(100, now), (10, now), (50, now)].into_iter(), now + FAIR_NS, -1), (1, false));
    }

    #[test]
    fn the_cheapest_is_the_first_among_equals() {
        let now = 0;
        // Two of the least: the first of them, and it is the oldest.
        assert_eq!(pick([(5, now), (5, now), (9, now)].into_iter(), now, 0), (0, true));
        // The least is the last, and it is not the oldest.
        assert_eq!(pick([(10, now), (10, now), (5, now)].into_iter(), now, 0), (2, false));
    }

    #[test]
    fn a_job_is_taken_back_from_the_middle_of_the_queue() {
        let a = Box::leak(Box::new(store::Entry::new(false)));
        let b = Box::leak(Box::new(store::Entry::new(false)));
        let c = Box::leak(Box::new(store::Entry::new(false)));
        let q = AsQueue::new();
        q.push(gfx(a, 1, 0));
        q.push(gfx(b, 2, 0));
        q.push(gfx(c, 3, 0));
        assert_eq!(q.take_back(b).map(|j| j.entry() as *const store::Entry), Some(b as *const store::Entry));
        // The others are still there, in order.
        assert_eq!(q.take_back(a).map(|j| j.entry() as *const store::Entry), Some(a as *const store::Entry));
        assert_eq!(q.take_back(c).map(|j| j.entry() as *const store::Entry), Some(c as *const store::Entry));
        // An entry no job holds answers none.
        assert!(q.take_back(a).is_none());
        // The queue is empty: a fourth take finds nothing.
        assert!(q.take_back(b).is_none());
    }
}
