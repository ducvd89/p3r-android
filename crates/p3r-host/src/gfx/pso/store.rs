//! The pipelines the draws ask for (`vka_pso.c`, "Graphics pipelines": `gval`, `gfx_obtain`,
//! `gfx_build`, `gfx_fetch_link`, `gval_use`, `vka_gfx_pipeline`, `vka_gfx_pipeline_now`).
//!
//! The map's value is the pipeline, whether it is a fast-linked one, and whether a thread is still
//! making it: the frame path waits for that thread instead of making it a second time. `p` and `linked`
//! change in place when the optimized pipeline replaces the linked one. The replay thread reads them
//! without the lock, so they are atomics, `p` stored before `busy` is cleared, and both are published
//! with [`stats::lock`] held and the waiters woken under that same hold.
//!
//! The map is looked up up to 3,000 times a frame, so it is [`Table`], an open-addressed table on the
//! key's FNV hash with the keys copied, as the C's `kmap`: no allocation on a hit. The same key as the
//! draw before returns the last entry without a lookup at all.

#[cfg(all(target_os = "android", not(test)))]
use super::key::{fnv, GKey, FNV0};
use super::later;
#[cfg(all(target_os = "android", not(test)))]
use super::lane;
#[cfg(all(target_os = "android", not(test)))]
use super::later::{AsJob, CsJob, GfxJob};
#[cfg(all(target_os = "android", not(test)))]
use super::layout::Layout;
#[cfg(all(target_os = "android", not(test)))]
use super::parts::{self, Mode};
#[cfg(all(target_os = "android", not(test)))]
use super::state::State;
use super::stats;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::shader::types::{Shader, NSTAGE};
use crate::gfx::vk::VkPipeline;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vk::*;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vka;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::*};
use std::sync::MutexGuard;

/// One map entry (`gval`). Leaked at its first use and never freed: a pipeline lives as long as the
/// process, and so does its entry.
pub struct Entry {
    /// The pipeline; null while it is being made or when the driver refused it.
    pub p: AtomicU64,
    /// Whether it is a fast-linked one.
    pub linked: AtomicU8,
    /// Whether a thread is still making it.
    pub busy: AtomicU8,
    /// A prewarm thread is making it.
    pub pw: AtomicU8,
    /// That thread, for [`busy_wait`] to raise.
    pub tid: AtomicU64,
    /// The list record a prewarm thread made it from (`t_sw_h`), taken to 0 by the first use.
    pub swh: AtomicU64,
}

impl Entry {
    /// A new entry, busy: a thread is making it. `pw`, `tid` and `swh` as the C sets them.
    pub fn new(prewarm: bool) -> Entry {
        Entry {
            p: AtomicU64::new(0),
            linked: AtomicU8::new(0),
            busy: AtomicU8::new(1),
            pw: AtomicU8::new(prewarm as u8),
            tid: AtomicU64::new(if prewarm { tid() } else { 0 }),
            swh: AtomicU64::new(if prewarm { super::list::live::sw_h() } else { 0 }),
        }
    }

    /// The pipeline, as the C reads it without the lock.
    pub fn pipeline(&self) -> VkPipeline {
        VkPipeline(self.p.load(Acquire))
    }

    /// Whether it is a fast-linked one.
    pub fn is_linked(&self) -> bool {
        self.linked.load(Acquire) != 0
    }

    /// Whether a thread is still making it.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Acquire) != 0
    }

    /// Published. The caller holds [`stats::lock`]: the pipeline first, then `linked`, then `busy` last,
    /// so a reader that sees it free sees the pipeline too, and the waiters are woken under the same
    /// hold, so one that has just seen `busy` cannot sleep for ever.
    pub fn publish(&self, p: VkPipeline, linked: bool) {
        self.p.store(p.0, Release);
        self.linked.store(linked as u8, Release);
        self.busy.store(0, Release);
        later::BUSY_CV.notify_all();
    }
}

/// One table slot: the key's hash, the key's bytes and the entry.
struct Slot {
    h: u64,
    key: Box<[u8]>,
    val: &'static Entry,
}

/// One of the two maps (`g_gfx`, `g_cs`): open addressing on the key's hash, keys copied, and a count
/// kept so a free slot always ends a search. Grown to twice when `2 * (n + 1) > cap`, as `km_put`
/// grows it; growing moves the slots.
pub struct Table {
    e: Vec<Option<Slot>>,
    cap: usize,
    n: usize,
}

impl Table {
    /// An empty table: no capacity, so [`Table::get`] answers none without probing.
    pub const fn new() -> Table {
        Table { e: Vec::new(), cap: 0, n: 0 }
    }

    /// The entry of this key, or none. No allocation.
    pub fn get(&self, key: &[u8], h: u64) -> Option<&'static Entry> {
        if self.cap == 0 {
            return None;
        }
        let mut i = (h as usize) & (self.cap - 1);
        loop {
            match &self.e[i] {
                None => return None,
                Some(s) => {
                    if s.h == h && s.key.as_ref() == key {
                        return Some(s.val);
                    }
                }
            }
            i = (i + 1) & (self.cap - 1);
        }
    }

    /// Puts a key and its entry, growing first as `km_put` does.
    pub fn put(&mut self, key: &[u8], h: u64, val: &'static Entry) {
        if 2 * (self.n + 1) > self.cap {
            let nc = if self.cap == 0 { 256 } else { 2 * self.cap };
            let mut n: Vec<Option<Slot>> = (0..nc).map(|_| None).collect();
            for s in std::mem::take(&mut self.e).into_iter().flatten() {
                let mut j = (s.h as usize) & (nc - 1);
                while n[j].is_some() {
                    j = (j + 1) & (nc - 1);
                }
                n[j] = Some(s);
            }
            self.e = n;
            self.cap = nc;
        }
        let mut j = (h as usize) & (self.cap - 1);
        while self.e[j].is_some() {
            j = (j + 1) & (self.cap - 1);
        }
        self.e[j] = Some(Slot { h, key: key.into(), val });
        self.n += 1;
    }

    /// How many entries it holds.
    pub fn len(&self) -> usize {
        self.n
    }
}

/// The graphics map's key (`gkey_full`): the stages' shaders, the layout and the whole key.
#[cfg(all(target_os = "android", not(test)))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Key {
    pub sh: [*mut Shader; NSTAGE],
    pub layout: VkPipelineLayout,
    pub k: GKey,
}

/// The offset of the key's `va`: with vertex input dynamic state the static vertex input stays zero, so
/// only what comes before it is hashed and compared.
#[cfg(all(target_os = "android", not(test)))]
pub const VA_OFF: usize = std::mem::offset_of!(Key, k) + std::mem::offset_of!(GKey, va);

/// The offset of the state in the key: what a record of the prewarm list keeps starts there.
#[cfg(all(target_os = "android", not(test)))]
pub const K_OFF: usize = std::mem::offset_of!(Key, k);

/// The key's first `len` bytes, as the C hashes and compares them.
#[cfg(all(target_os = "android", not(test)))]
pub fn as_bytes(k: &Key, len: usize) -> &[u8] {
    // SAFETY: Key is a whole struct of plain values and len is within it.
    unsafe { std::slice::from_raw_parts(std::ptr::from_ref(k).cast::<u8>(), len) }
}

/// What the replay thread looked up last (`last_g`, `last`, `fk`): the entry, its key and how much of it
/// counts, and the key being built. Only the first `len` bytes of either key are ever written: the rest
/// stays zero, and `len` is the device's, the same for every key.
#[cfg(all(target_os = "android", not(test)))]
struct Last {
    g: Option<&'static Entry>,
    key: Key,
    len: usize,
    fk: Key,
}

#[cfg(all(target_os = "android", not(test)))]
struct Replay(std::cell::UnsafeCell<Last>);
// SAFETY: the replay thread's only, as the C's statics: gfx_pipeline and gfx_pipeline_now run on it alone.
#[cfg(all(target_os = "android", not(test)))]
unsafe impl Sync for Replay {}

#[cfg(all(target_os = "android", not(test)))]
const KEY0: Key = Key { sh: [std::ptr::null_mut(); NSTAGE], layout: VkPipelineLayout::NULL, k: GKey::ZERO };
#[cfg(all(target_os = "android", not(test)))]
static LAST: Replay = Replay(std::cell::UnsafeCell::new(Last { g: None, key: KEY0, len: 0, fk: KEY0 }));

/// Whether the frame path's last lookup returned none because a background thread is to make it
/// (`g_last_pending`), as [`last_pending`] answers.
static LAST_PENDING: AtomicU8 = AtomicU8::new(0);

/// `vka_pso_last_pending`.
pub fn last_pending() -> bool {
    LAST_PENDING.load(Relaxed) != 0
}

/// Sets it, as [`gval_use`] and the compute entry points do.
pub fn set_last_pending(v: bool) {
    LAST_PENDING.store(v as u8, Relaxed);
}

/// `vka_pso_waiting`: the pipelines the asynchronous threads have queued or are making, and one more
/// while a prewarm thread runs and nothing is queued.
pub fn waiting() -> i32 {
    let d = later::AS.depth.load(Relaxed).max(0);
    d + if super::list::live::PW_RUNNING.load(Relaxed) > 0 && d == 0 { 1 } else { 0 }
}

/// This thread's id, as the C's `gettid`.
#[cfg(all(target_os = "android", not(test)))]
pub fn tid() -> u64 {
    // SAFETY: a call of the C library.
    unsafe { libc::gettid() as u64 }
}

#[cfg(not(all(target_os = "android", not(test))))]
pub fn tid() -> u64 {
    0
}

/// This thread's errno: Bionic calls it `__errno`, the C library on a Mac `__error`.
fn errno() -> *mut c_int {
    // SAFETY: the thread's own errno.
    unsafe {
        #[cfg(target_os = "android")]
        {
            libc::__errno()
        }
        #[cfg(not(target_os = "android"))]
        {
            libc::__error()
        }
    }
}

/// `busy_wait`: the frame path waits for another thread making the same key. The caller holds the lock
/// and the guard goes with it: the wait is on the one condition of the one lock. A prewarm thread runs
/// at nice 10, under the game's threads, so the frame waited for a low-priority build: that thread is
/// raised to the waiter's priority for the rest of its build.
pub fn busy_wait(g: MutexGuard<'static, stats::Shared>, e: &Entry) -> MutexGuard<'static, stats::Shared> {
    let t0 = super::builds::now_ns();
    if e.pw.load(Relaxed) != 0 && e.tid.load(Relaxed) > 0 {
        // SAFETY: the thread's own priority, and the one to raise.
        unsafe {
            *errno() = 0;
            let me = libc::getpriority(libc::PRIO_PROCESS, 0);
            if !(me == -1 && *errno() != 0) {
                libc::setpriority(libc::PRIO_PROCESS, e.tid.load(Relaxed) as _, me);
            }
        }
    }
    let mut g = g;
    while e.is_busy() {
        g = later::BUSY_CV.wait(g).unwrap_or_else(|e| e.into_inner());
    }
    stats::PW_WAIT_NS.fetch_add(super::builds::now_ns().wrapping_sub(t0), Relaxed);
    g
}

/// `gval_use`: the entry's pipeline, and whether this draw is skipped for one a background thread is to
/// make.
#[cfg(all(target_os = "android", not(test)))]
fn gval_use(g: Option<&'static Entry>) -> VkPipeline {
    set_last_pending(false);
    let Some(g) = g else { return VkPipeline::NULL };
    if g.is_linked() {
        stats::HY_DRAWS.fetch_add(1, Relaxed);
    }
    let p = g.pipeline();
    if p.is_null() && g.is_busy() {
        later::AS.skips.fetch_add(1, Relaxed);
        set_last_pending(true);
    }
    p
}

/// `sw_used`: a pipeline made ahead from the list, used by a draw or dispatch.
#[cfg(all(target_os = "android", not(test)))]
fn sw_used(e: &Entry) {
    let h = e.swh.swap(0, Relaxed);
    if h != 0 {
        super::list::live::sw_run_add(h);
    }
}

/// `gfx_obtain`: the entry of this key, made and claimed busy if the map lacks it. `made` says whether
/// this call made it.
#[cfg(all(target_os = "android", not(test)))]
#[allow(clippy::too_many_arguments)]
pub fn gfx_obtain(fk: &Key, h: u64, len: usize, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey, prewarm: bool, made: &mut bool) -> Option<&'static Entry> {
    *made = false;
    let async_ = !prewarm && later::as_threads() > 0;
    let key = as_bytes(fk, len);
    let mut g = stats::lock();
    if let Some(e) = g.gfx.get(key, h) {
        if !prewarm && e.swh.load(Relaxed) != 0 {
            // Smoother next start: a pipeline made ahead from the list, used.
            sw_used(e);
        }
        if e.is_busy() && (prewarm || async_) {
            // A prewarm thread does not wait for another; a frame dispatch is skipped while it is made.
            return (!prewarm).then_some(e);
        }
        if e.is_busy() {
            drop(busy_wait(g, e));
        }
        return Some(e);
    }
    let e: &'static Entry = Box::leak(Box::new(Entry::new(prewarm)));
    g.gfx.put(key, h, e);
    drop(g);
    let t_make = super::builds::now_ns();
    if async_ {
        super::cache::live::open();
        let mut p = VkPipeline::NULL;
        // ONE state, filled once: the cache-only try and the fetch and link both use it, and the FAIL
        // flag is set on its create info and left set.
        let tf = super::builds::now_ns();
        let mut state = parts::on().then(|| unsafe { State::fill(sh, lay, k) }).flatten();
        let filled = state.is_some();
        if parts::on() {
            later::pfill(super::builds::now_ns().wrapping_sub(tf));
        }
        if let Some(s) = state.as_deref_mut() {
            s.ci.flags |= VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT;
            let t0 = super::builds::now_ns();
            // SAFETY: the device is up and the create info outlives the call.
            let r = unsafe { vka::vkCreateGraphicsPipelines(vka::v().dev, super::cache::live::handle(), 1, &s.ci, std::ptr::null(), &mut p) };
            let dns = super::builds::now_ns().wrapping_sub(t0);
            if r != VK_SUCCESS {
                p = VkPipeline::NULL;
            }
            {
                let mut s = stats::lock();
                if !p.is_null() {
                    s.counters.ngfx += 1;
                    stats::MADE.fetch_add(1, Relaxed);
                    s.counters.frame_made += 1;
                    s.counters.probe_hit += 1;
                    s.counters.create_ms += dns as f64 / 1e6;
                } else {
                    s.counters.probe_miss += 1;
                    s.counters.probe_miss_ns += dns;
                }
                s.counters.create_ns += dns;
            }
        }
        // The cache lacks the whole pipeline, but its shader parts are in the maps or in the driver's
        // cache: fetched and linked here, on the frame path, without a compile.
        if p.is_null() && filled && parts::on() {
            let t1 = super::builds::now_ns();
            let p2 = state.as_deref_mut().map(|s| parts::link(s, k, Mode::Fetch)).unwrap_or(VkPipeline::NULL);
            let d2 = super::builds::now_ns().wrapping_sub(t1);
            {
                let mut s = stats::lock();
                s.counters.create_ns += d2;
                if !p2.is_null() {
                    s.counters.ngfx += 1;
                    s.counters.frame_made += 1;
                    s.counters.create_ms += d2 as f64 / 1e6;
                }
            }
            later::ln(d2);
            if p2.is_null() {
                // What the preparing step should have covered: the program, and the state its parts are
                // keyed by.
                super::list::live::learn_draw(sh, k);
            }
            if !p2.is_null() {
                later::LN_N.fetch_add(1, Relaxed);
                let ms = super::builds::now_ns().wrapping_sub(t_make) as f64 / 1e6;
                let s5 = five(sh);
                let klen = (len - K_OFF) as u32;
                super::list::live::note(0, &s5, std::ptr::from_ref(k).cast(), klen);
                super::list::live::explain(0, &s5, k, klen, ms, 1, c" on the frame path");
                {
                    let _g = stats::lock();
                    e.publish(p2, true);
                }
                opt_queue(e, sh, lay, k);
                *made = true;
                return Some(e);
            }
        }
        if !p.is_null() {
            let ms = super::builds::now_ns().wrapping_sub(t_make) as f64 / 1e6;
            let s5 = five(sh);
            let klen = (len - K_OFF) as u32;
            super::list::live::note(0, &s5, std::ptr::from_ref(k).cast(), klen);
            super::list::live::explain(0, &s5, k, klen, ms, 0, c" on the frame path");
            {
                let _g = stats::lock();
                e.publish(p, false);
            }
            *made = true;
            return Some(e);
        }
        as_queue(e, len, sh, lay, k, t_make);
        *made = true;
        return Some(e);
    }
    gfx_build(e, len, sh, lay, k, prewarm, false, t_make);
    *made = true;
    Some(e)
}

/// The five slots a prewarm record names, as `pw_slots` fills them.
#[cfg(all(target_os = "android", not(test)))]
fn five(sh: &[*mut Shader; NSTAGE]) -> [*mut Shader; 5] {
    [sh[0], sh[1], sh[2], sh[3], sh[4]]
}

/// `gfx_build`: a new entry made and published. `async_`: a frame-path miss made on a background
/// thread, its time not the frame's.
#[cfg(all(target_os = "android", not(test)))]
fn gfx_build(e: &'static Entry, len: usize, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey, prewarm: bool, async_: bool, t_make: u64) {
    super::cache::live::open();
    let mut p = VkPipeline::NULL;
    let mut linked = false;
    let mut state = unsafe { State::fill(sh, lay, k) };
    if let Some(s) = state.as_deref_mut() {
        if async_ && parts::on() {
            let t1 = super::builds::now_ns();
            p = parts::link(s, k, Mode::Link);
            if !p.is_null() {
                linked = true;
                let mut g = stats::lock();
                g.counters.ngfx += 1;
                g.counters.create_ms += super::builds::now_ns().wrapping_sub(t1) as f64 / 1e6;
            }
        } else if !prewarm && !async_ && parts::on() {
            // The pipeline cache may already hold the optimized one (made in an earlier run): then it is
            // made at once, else linked from parts.
            s.ci.flags |= VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT;
            let t0 = super::builds::now_ns();
            let _bs = super::builds::begin(c"graphics pipeline (cache probe)", 0, 0);
            // SAFETY: the device is up and the create info outlives the call.
            let r = unsafe { vka::vkCreateGraphicsPipelines(vka::v().dev, super::cache::live::handle(), 1, &s.ci, std::ptr::null(), &mut p) };
            s.ci.flags &= !VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT;
            let dns = super::builds::now_ns().wrapping_sub(t0);
            if r == VK_SUCCESS && !p.is_null() {
                let mut g = stats::lock();
                g.counters.ngfx += 1;
                stats::MADE.fetch_add(1, Relaxed);
                g.counters.frame_made += 1;
                g.counters.probe_hit += 1;
                g.counters.create_ms += dns as f64 / 1e6;
                g.counters.create_ns += dns;
            } else {
                // A miss that took long: the driver compiled before answering COMPILE_REQUIRED.
                let mut g = stats::lock();
                g.counters.probe_miss += 1;
                g.counters.probe_miss_ns += dns;
                g.counters.create_ns += dns;
                drop(g);
                let t1 = super::builds::now_ns();
                p = parts::link(s, k, Mode::Link);
                let d2 = super::builds::now_ns().wrapping_sub(t1);
                if !p.is_null() {
                    linked = true;
                    let mut g = stats::lock();
                    g.counters.ngfx += 1;
                    g.counters.frame_made += 1;
                    g.counters.create_ms += d2 as f64 / 1e6;
                    g.counters.create_ns += d2;
                } else {
                    // The refused parts' time is the frame's too.
                    stats::lock().counters.create_ns += d2;
                }
            }
        }
        if p.is_null() && !linked {
            p = parts::full(s, if prewarm { Some(" (prewarm)") } else if async_ { Some(" in the background (asynchronous)") } else { None });
        }
    }
    if !prewarm {
        let ms = super::builds::now_ns().wrapping_sub(t_make) as f64 / 1e6;
        let s5 = five(sh);
        let klen = (len - K_OFF) as u32;
        super::list::live::note(0, &s5, std::ptr::from_ref(k).cast(), klen);
        super::list::live::explain(0, &s5, k, klen, ms, linked as i32, if async_ { c" in the background" } else { c" on the frame path" });
    }
    {
        let _g = stats::lock();
        e.publish(p, linked);
    }
    if linked {
        opt_queue(e, sh, lay, k);
    }
}

/// `gfx_fetch_link`: an asynchronous job before the gate, its parts from the maps or the caches only.
/// True when it was made and published.
#[cfg(all(target_os = "android", not(test)))]
fn gfx_fetch_link(e: &'static Entry, len: usize, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey, t_make: u64) -> bool {
    if !parts::on() {
        return false;
    }
    let Some(mut state) = (unsafe { State::fill(sh, lay, k) }) else { return false };
    let p = parts::link(&mut state, k, Mode::Fetch);
    if p.is_null() {
        return false;
    }
    let ms = super::builds::now_ns().wrapping_sub(t_make) as f64 / 1e6;
    let s5 = five(sh);
    let klen = (len - K_OFF) as u32;
    super::list::live::note(0, &s5, std::ptr::from_ref(k).cast(), klen);
    super::list::live::explain(0, &s5, k, klen, ms, 1, c" in the background, from its parts");
    {
        let mut g = stats::lock();
        g.counters.ngfx += 1;
        e.publish(p, true);
    }
    opt_queue(e, sh, lay, k);
    true
}

/// Queues a graphics job (`as_queue`).
#[cfg(all(target_os = "android", not(test)))]
fn as_queue(e: &'static Entry, len: usize, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey, t0: u64) {
    later::AS.count();
    later::AS.push(AsJob::Gfx(GfxJob { e, len, sh: *sh, lay: *lay, k: *k, t0, cost: as_cost(sh) }));
}

/// Queues an optimized twin (`opt_queue`).
#[cfg(all(target_os = "android", not(test)))]
fn opt_queue(e: &'static Entry, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey) {
    later::OPT.push(e, sh, lay, k);
}

/// [`as_cost`] of a compute job's one shader, as [`super::compute::cs_queue`] takes it.
#[cfg(all(target_os = "android", not(test)))]
pub fn as_cost_of(sh: &[*mut Shader; NSTAGE]) -> u64 {
    as_cost(sh)
}

/// `as_cost`: a job's predicted cost, the SPIR-V bytes of each stage's base module, 65,536 where there
/// is none, and 64 MiB more for a shader in the `.heavy` list.
#[cfg(all(target_os = "android", not(test)))]
fn as_cost(sh: &[*mut Shader; NSTAGE]) -> u64 {
    let mut c = 0u64;
    for &s in sh {
        if s.is_null() {
            continue;
        }
        // SAFETY: the shader and its library live as long as the process.
        let size = unsafe {
            let s = &*s;
            if s.lib.is_null() || s.e.is_null() {
                65536
            } else {
                let m = crate::gfx::shader_lib::vka_shlib_module(s.lib, s.e, 0);
                if m.is_null() { 65536 } else { (*m).size as u64 }
            }
        };
        c += size;
        if super::builds::heavy_has(unsafe { (*s).key }) {
            c += 64 << 20;
        }
    }
    c
}

/// Runs one queued graphics or compute job (`as_main`'s body). True when a graphics job's parts came
/// into the cache while it was queued and it was linked without the gate; else when the build began, after
/// the gate.
#[cfg(all(target_os = "android", not(test)))]
pub fn run(j: &AsJob) -> Option<u64> {
    let (e, sh, cs) = match j {
        AsJob::Gfx(g) => (g.e, g.sh, None),
        AsJob::Cs(c) => (c.e, [c.cs, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()], Some(c.cs)),
    };
    let pre = cs.unwrap_or(sh[0]);
    let key = if !pre.is_null() {
        // SAFETY: the shader lives as long as the process.
        unsafe { (*pre).key }
    } else if !sh[1].is_null() {
        // SAFETY: the shader lives as long as the process.
        unsafe { (*sh[1]).key }
    } else {
        0
    };
    {
        // A draw that is not skipped may wait for this build and raise this thread.
        let _g = stats::lock();
        e.tid.store(tid(), Relaxed);
    }
    if let AsJob::Gfx(g) = j {
        if gfx_fetch_link(e, g.len, &g.sh, &g.lay, &g.k, g.t0) {
            return None;
        }
    }
    // The frame's gate slot, and the hold of another build of the same shader.
    let fs = if sh[1].is_null() { None } else { Some(unsafe { (*sh[1]).key }) };
    let heavy = lane::heavy_of(if pre.is_null() { None } else { Some(key) }, if cs.is_some() { None } else { fs });
    let pass = lane::GATE.enter(true, heavy);
    lane::hold(true, key);
    let t0 = super::builds::now_ns();
    match j {
        AsJob::Gfx(g) => gfx_build(e, g.len, &g.sh, &g.lay, &g.k, false, true, g.t0),
        AsJob::Cs(c) => {
            let csm = if c.m[0] | c.m[1] | c.m[2] != 0 {
                crate::gfx::shader::modules::img_module(c.cs, c.m[0], c.m[1], c.m[2], c.m[3], c.m[4])
            } else {
                crate::gfx::shader::modules::cs_module(c.cs)
            };
            super::compute::cs_build(e, c.cs, &c.lay, csm, c.m[0], c.m[1], c.m[2], c.m[3], c.m[4], false, true);
        }
    }
    // The gate is left before the priority is put back.
    drop(pass);
    // SAFETY: the thread's own priority.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
    Some(t0)
}

/// Runs one queued compute job (`cq_main`'s body).
#[cfg(all(target_os = "android", not(test)))]
pub fn run_cs(j: &CsJob) {
    {
        let _g = stats::lock();
        j.e.tid.store(tid(), Relaxed);
    }
    let csm = if j.m[0] | j.m[1] | j.m[2] != 0 {
        crate::gfx::shader::modules::img_module(j.cs, j.m[0], j.m[1], j.m[2], j.m[3], j.m[4])
    } else {
        crate::gfx::shader::modules::cs_module(j.cs)
    };
    super::compute::cs_build(j.e, j.cs, &j.lay, csm, j.m[0], j.m[1], j.m[2], j.m[3], j.m[4], false, true);
    // SAFETY: the thread's own priority.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
}

/// Runs one optimized twin (`opt_main`'s body).
#[cfg(all(target_os = "android", not(test)))]
pub fn run_opt(e: &'static Entry, sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey) {
    let pre = sh[0];
    let key = if !pre.is_null() {
        // SAFETY: the shader lives as long as the process.
        unsafe { (*pre).key }
    } else if !sh[1].is_null() {
        // SAFETY: the shader lives as long as the process.
        unsafe { (*sh[1]).key }
    } else {
        0
    };
    while later::AS.depth.load(Relaxed) > 0 {
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(2000) };
        lane::pause_point();
    }
    let heavy = lane::heavy_of(if pre.is_null() { None } else { Some(key) }, if sh[1].is_null() { None } else { Some(unsafe { (*sh[1]).key }) });
    let pass = lane::GATE.enter(false, heavy);
    lane::hold(true, key);
    let p = unsafe { State::fill(sh, lay, k) }.map(|mut s| parts::full(&mut s, Some(" in the background"))).unwrap_or(VkPipeline::NULL);
    drop(pass);
    {
        let mut g = stats::lock();
        if !p.is_null() {
            // A failure keeps the linked pipeline.
            e.p.store(p.0, Release);
            e.linked.store(0, Release);
            g.nopt += 1;
        }
        g.opt_waiting -= 1;
    }
}

/// `vka_gfx_pipeline`: the pipeline of these stages, made on the frame path if the map lacks it.
#[cfg(all(target_os = "android", not(test)))]
pub fn gfx_pipeline(sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey) -> VkPipeline {
    let len = if k.vin_static != 0 { std::mem::size_of::<Key>() } else { VA_OFF };
    // SAFETY: the replay thread's own; no reference into it is held over another call of this function.
    let last = unsafe { &mut *LAST.0.get() };
    let fk = &mut last.fk;
    fk.sh = *sh;
    fk.layout = lay.layout;
    // SAFETY: the key's first bytes, up to len, from the caller's whole key.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(k).cast::<u8>(), std::ptr::from_mut(&mut fk.k).cast::<u8>(), len - K_OFF) };
    if last.g.is_some() && last.len == len && as_bytes(&last.fk, len) == as_bytes(&last.key, len) {
        return gval_use(last.g);
    }
    let mut made = false;
    let g = gfx_obtain(&last.fk, fnv(as_bytes(&last.fk, len), FNV0), len, sh, lay, k, false, &mut made);
    // SAFETY: both are whole keys and len is within them.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(&last.fk).cast::<u8>(), std::ptr::from_mut(&mut last.key).cast::<u8>(), len) };
    last.len = len;
    last.g = g;
    gval_use(g)
}

/// The C's `vkps_name`: why a draw was not skipped.
#[cfg(all(target_os = "android", not(test)))]
fn vkps_name(why: c_int) -> &'static str {
    if why == 1 { "a small target" } else if why == 2 { "it writes memory" } else { "none" }
}

/// `vka_gfx_pipeline_now`: the pipeline of the last lookup made now, on the frame path, when that call
/// returned none because a background thread is to make it.
#[cfg(all(target_os = "android", not(test)))]
pub fn gfx_pipeline_now(sh: &[*mut Shader; NSTAGE], why: c_int, count: i64, w: u32, h: u32) -> VkPipeline {
    // SAFETY: the replay thread's own.
    let Some(g) = (unsafe { (*LAST.0.get()).g }) else { return VkPipeline::NULL };
    if !g.is_busy() {
        return g.pipeline();
    }
    later::AS.skips.fetch_sub(1, Relaxed);
    let hit0 = stats::lock().counters.probe_hit;
    let t0 = super::builds::now_ns();
    // The queued job is taken back from the asynchronous threads and built here, with its own values.
    let taken = later::AS.take_back(g);
    let mut waited = false;
    if let Some(j) = taken {
        if let AsJob::Gfx(gj) = &*j {
            later::AS.depth.fetch_sub(1, Relaxed);
            gfx_build(g, gj.len, &gj.sh, &gj.lay, &gj.k, false, false, gj.t0);
        }
    } else {
        let mut m = stats::lock();
        if g.is_busy() {
            waited = true;
            if g.tid.load(Relaxed) > 0 {
                // SAFETY: the thread's own priority, and the one to raise.
                unsafe {
                    *errno() = 0;
                    let me = libc::getpriority(libc::PRIO_PROCESS, 0);
                    if !(me == -1 && *errno() != 0) {
                        libc::setpriority(libc::PRIO_PROCESS, g.tid.load(Relaxed) as _, me);
                    }
                }
            }
            while g.is_busy() {
                m = later::BUSY_CV.wait(m).unwrap_or_else(|e| e.into_inner());
            }
        }
        drop(m);
    }
    let dns = super::builds::now_ns().wrapping_sub(t0);
    let cached = stats::lock().counters.probe_hit != hit0;
    let ri = if why == 1 { 0 } else { 1 };
    let nth = later::SP_N[ri].fetch_add(1, Relaxed);
    later::SP_NS.fetch_add(dns, Relaxed);
    if cached {
        later::SP_CACHED.fetch_add(1, Relaxed);
    }
    if waited {
        later::SP_WAITED.fetch_add(1, Relaxed);
    }
    let p = g.pipeline();
    if nth == 0 {
        pvlog!(
            "asynchronous pipelines: a draw not skipped, its pipeline made on the frame path ({}; first of this kind): vertex {:016x} pixel {:016x} geometry {:016x}, {} vertices or indices, target {}x{}, {:.1} ms{}{}{}",
            vkps_name(why),
            if sh[0].is_null() { 0 } else { unsafe { (*sh[0]).key } },
            if sh[1].is_null() { 0 } else { unsafe { (*sh[1]).key } },
            if sh[2].is_null() { 0 } else { unsafe { (*sh[2]).key } },
            count,
            w,
            h,
            dns as f64 / 1e6,
            if cached { ", from the pipeline cache" } else { "" },
            if waited { ", waited for a background thread that had it" } else { "" },
            if p.is_null() { ", refused" } else { "" }
        );
    }
    p
}

/// `vka_gpl_line`: the libraries line, word for word.
#[cfg(all(target_os = "android", not(test)))]
pub fn gpl_line() -> String {
    let g = stats::lock();
    let c = parts::counts();
    format!(
        "libraries {} vertex input / {} pre-rasterization / {} fragment shader / {} fragment output / {} combined, {:.0} ms; {} linked ({:.1} ms), {} optimized in the background, {} waiting; cache-only tries {} hit / {} missed ({:.0} ms in the misses){}",
        c.nlib[0],
        c.nlib[1],
        c.nlib[2],
        c.nlib[3],
        0, // (combined libraries are never made here)
        c.lib_ms,
        c.nlinked,
        c.link_ms,
        g.nopt,
        g.opt_waiting,
        g.counters.probe_hit,
        g.counters.probe_miss,
        g.counters.probe_miss_ns as f64 / 1e6,
        if c.off { "; OFF for this run (pre-rasterization refused)" } else { "" }
    )
}

/// `vka_pso_async_line`: the asynchronous threads' line, word for word.
#[cfg(all(target_os = "android", not(test)))]
pub fn async_line() -> String {
    if later::AS.threads.load(Relaxed) <= 0 {
        return String::new();
    }
    let (cn, on, cl, ol) = later::AS.means();
    let (fw, sw) = lane::GATE.waits();
    format!(
        "asynchronous: {} queued, {} made ({} of them linked from parts without the gate; {:.0} ms in all, longest wait from the miss {:.0} ms), deepest queue {}, draws skipped waiting {}, not skipped {} pipelines of small targets + {} writing memory ({:.0} ms of frame time, {} were in the cache, {} waited for a background thread); background compiles {} at once (by memory, DM_VK_PSO_SLOTS), their gate held the frame's {:.0} ms and the speculative ones {:.0} ms; taken least cost first, the oldest in turn: {} cheapest (mean wait {:.0} ms), {} oldest (mean wait {:.0} ms)",
        later::AS.queued.load(Relaxed),
        later::AS.made.load(Relaxed),
        later::AS.fetched.load(Relaxed),
        later::AS.ns.load(Relaxed) as f64 / 1e6,
        later::AS.lat_max_ns.load(Relaxed) as f64 / 1e6,
        later::AS.depth_max.load(Relaxed),
        later::AS.skips.load(Relaxed),
        later::SP_N[0].load(Relaxed),
        later::SP_N[1].load(Relaxed),
        later::SP_NS.load(Relaxed) as f64 / 1e6,
        later::SP_CACHED.load(Relaxed),
        later::SP_WAITED.load(Relaxed),
        lane::GATE.slots(),
        fw as f64 / 1e6,
        sw as f64 / 1e6,
        cn,
        cl,
        on,
        ol
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::time::{Duration, Instant};

    fn e() -> &'static Entry {
        Box::leak(Box::new(Entry::new(false)))
    }

    #[test]
    fn the_table_finds_what_it_holds_and_misses_what_it_does_not() {
        let mut t = Table::new();
        assert!(t.get(b"none", 1).is_none());
        let a = e();
        t.put(b"aaa", 7, a);
        assert!(std::ptr::eq(t.get(b"aaa", 7).unwrap(), a));
        // A different key with the same hash is not it.
        assert!(t.get(b"bbb", 7).is_none());
        // A free slot ends the search: a key never put is not found past it.
        assert!(t.get(b"ccc", 9).is_none());
    }

    #[test]
    fn the_table_holds_ten_thousand_keys_and_a_miss_at_its_limit() {
        let mut t = Table::new();
        let mut es = Vec::new();
        for i in 0..10_000u64 {
            let key = i.to_le_bytes();
            let v = e();
            es.push(v);
            t.put(&key, i, v);
        }
        assert_eq!(t.len(), 10_000);
        for (i, &v) in es.iter().enumerate() {
            let key = (i as u64).to_le_bytes();
            assert!(std::ptr::eq(t.get(&key, i as u64).unwrap(), v));
        }
        // A miss in a table at its limit: the probe ends at a free slot, it does not run for ever.
        assert!(t.get(&10_000u64.to_le_bytes(), 10_000).is_none());
        // Colliding hashes: every one is still found, and a non-member is not.
        let mut c = Table::new();
        for i in 0..64u64 {
            let v = e();
            c.put(&[i as u8; 8], 5, v);
            assert!(std::ptr::eq(c.get(&[i as u8; 8], 5).unwrap(), v));
        }
        assert!(c.get(&[200u8; 8], 5).is_none());
    }

    #[test]
    fn one_makes_an_entry_and_two_wait_for_it() {
        let v = e();
        let gate = std::sync::Arc::new(Barrier::new(4));
        let (tx, rx) = std::sync::mpsc::channel();
        // The maker: it publishes after 20 ms.
        let d = tx.clone();
        let g1 = gate.clone();
        std::thread::spawn(move || {
            g1.wait();
            std::thread::sleep(Duration::from_millis(20));
            let _g = stats::lock();
            v.publish(VkPipeline::NULL, false);
            d.send(()).unwrap();
        });
        // Two waiters, and one that asks without waiting.
        let mut ws = Vec::new();
        for _ in 0..2 {
            let d = tx.clone();
            let g2 = gate.clone();
            ws.push(std::thread::spawn(move || {
                g2.wait();
                let t = Instant::now();
                let mut g = stats::lock();
                g = busy_wait(g, v);
                drop(g);
                d.send(()).unwrap();
                t.elapsed()
            }));
        }
        drop(tx);
        gate.wait();
        let asked = stats::lock();
        // The entry is busy: asking answers none without waiting.
        assert!(v.is_busy());
        drop(asked);
        for w in ws {
            let ms = w.join().unwrap().as_millis();
            assert!(ms >= 15, "waited only {ms} ms");
        }
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!v.is_busy());
    }
}

