//! The programs prepared before they are drawn (`vka_pso.c`, `pcl_*`, `pp_*`, `pf_*`, `pg_*`).
//!
//! The shader parts' cache is its own file beside the pipeline cache: the parts of the programs the
//! profile lists and the programs the game set in earlier runs, compiled ahead of the game. A stamp says
//! how far the lists were compiled into it, for which library and pairs; a cache of another library or
//! list, or one whose stamp is gone, is kept and walked again. The programs the game sets while it runs
//! go into a learned list and are compiled on a background thread while no draw waits for a pipeline.
//!
//! The guard writes the program each thread is in to a file, so a run killed inside one leaves it out of
//! the next step.

use super::cache::{live as cache, write_atomic};
use super::programs::{Lists, Program, Stamp, LM_SET, MAGIC};
use super::{builds, guard, lane, later, layout, learned, list, parts, programs, state};
use crate::gfx::shader::capi;
use crate::gfx::shader::types::{Shader, NSTAGE};
use crate::gfx::vk::*;
use crate::gfx::vka;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

/// `PP_MAXT`: at most this many preparing threads, and `DM_VK_PSO_PREP_THREADS`'s default.
const PP_MAXT: usize = 8;
const PP_THREADS: usize = 4;
/// Under this much memory (MiB) only the programs whose draws missed are learned and prepared: the driver
/// keeps a parts cache in memory once read.
const FULL_MB: u64 = 10000;
/// `pl_slurp`'s limit.
const READ_MAX: u64 = 1024 << 20;

unsafe extern "C" {
    // vka_dev.c's names: the host's floating-point environment on this thread, and the device.
    fn vka_fp_host(who: *const c_char) -> u64;
    fn vka_init() -> c_int;
}

/// `g_pl_mu`: the lists and their hashes. A leaf.
static MU: OnceLock<Mutex<Lists>> = OnceLock::new();

fn lists() -> MutexGuard<'static, Lists> {
    MU.get_or_init(|| Mutex::new(Lists::new())).lock().unwrap_or_else(PoisonError::into_inner)
}

/// The files' names, set once by [`open`]; empty when the run keeps none.
#[derive(Default)]
struct Paths {
    /// The shader parts' cache (`g_pcl_path`).
    parts: String,
    /// The learned programs (`g_pl_path`).
    learned: String,
    /// The parts compiled while the game ran (`g_pcd_path`).
    delta: String,
}
static PATHS: OnceLock<Paths> = OnceLock::new();

fn paths() -> &'static Paths {
    static NONE: Paths = Paths { parts: String::new(), learned: String::new(), delta: String::new() };
    PATHS.get().unwrap_or(&NONE)
}

/// `g_pcl_saved`: the count of parts made ([`parts::PCL_MADE`]) at the last save.
static SAVED: AtomicU64 = AtomicU64::new(0);
/// `g_pcl_save_ns`: when the last save ran.
static SAVE_NS: AtomicU64 = AtomicU64::new(0);
/// `g_pcl_fold`: a delta was merged at the start, and the main file does not hold it yet.
static FOLD: AtomicBool = AtomicBool::new(false);
/// `g_pairs_id`.
static PAIRS_ID: AtomicU64 = AtomicU64::new(0);
/// `g_pairs_done`, `g_learn_done`: how many of each list, from the first on, are in the cache.
static PAIRS_DONE: AtomicU32 = AtomicU32::new(0);
static LEARN_DONE: AtomicU32 = AtomicU32::new(0);
/// `g_learn_main`: of [`LEARN_DONE`], those the main file holds.
static LEARN_MAIN: AtomicU32 = AtomicU32::new(0);
/// `g_prep_depth_zero`: 1 near = 0, 0 near = -w, -1 until a run says.
static DEPTH_ZERO: AtomicI32 = AtomicI32::new(-1);
/// `g_pp_next`, `g_pp_cur`: the next program, and the one each thread is at (`u32::MAX`: none).
static PP_NEXT: AtomicU32 = AtomicU32::new(0);
static PP_CUR: [AtomicU32; PP_MAXT] = [const { AtomicU32::new(u32::MAX) }; PP_MAXT];
/// `g_pp_left`: the first program a thread left unmade when the step was stopped; those before it are made.
static PP_LEFT: AtomicU32 = AtomicU32::new(u32::MAX);
/// `g_pp_made`, `g_pp_none`, `g_pp_ns`, `g_pp_quick`.
static PP_MADE: AtomicU64 = AtomicU64::new(0);
static PP_NONE: AtomicU64 = AtomicU64::new(0);
static PP_NS: AtomicU64 = AtomicU64::new(0);
static PP_QUICK: AtomicU64 = AtomicU64::new(0);
/// `g_pf_set`, `g_pf_new`, `g_pf_made`, `g_pf_ns`.
static PF_SET: AtomicU64 = AtomicU64::new(0);
static PF_NEW: AtomicU64 = AtomicU64::new(0);
static PF_MADE: AtomicU64 = AtomicU64::new(0);
static PF_NS: AtomicU64 = AtomicU64::new(0);
/// The programs the game set that the prefetch thread has not looked at.
static PF_Q: Mutex<VecDeque<Program>> = Mutex::new(VecDeque::new());
static PF_CV: Condvar = Condvar::new();
/// `g_pg_fd`, `g_pg_skipped`, `g_pg_lowmem`.
static PG_FD: AtomicI32 = AtomicI32::new(-1);
static PG_SKIPPED: AtomicU32 = AtomicU32::new(0);
static PG_LOWMEM: AtomicBool = AtomicBool::new(false);

fn queue() -> MutexGuard<'static, VecDeque<Program>> {
    PF_Q.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `prep_full`: the whole lists are prepared only where memory allows.
pub fn prep_full() -> bool {
    static FULL: OnceLock<bool> = OnceLock::new();
    *FULL.get_or_init(|| {
        let t = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = t.lines().find_map(|l| l.strip_prefix("MemTotal:")).and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
        kb.unwrap_or(0) >> 10 >= FULL_MB
    })
}

/// `pl_slurp`: a file whole; nothing of one that is not there, is empty or does not read.
fn slurp(p: &str) -> Vec<u8> {
    if p.is_empty() {
        return Vec::new();
    }
    let Ok(m) = std::fs::metadata(p) else { return Vec::new() };
    if m.len() >= READ_MAX {
        // Never silently: a parts cache not read is prepared again at every start.
        pvred_once!("{p} is {} MiB: not read (over 1024 MiB)", m.len() >> 20);
        return Vec::new();
    }
    std::fs::read(p).unwrap_or_default()
}

fn env_file(name: &str) -> Vec<u8> {
    if prep_full() { slurp(&crate::env::get(name).unwrap_or_default()) } else { Vec::new() }
}

/// A driver cache started with these bytes; null when refused.
fn make_cache(data: &[u8]) -> VkPipelineCache {
    let ci = VkPipelineCacheCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
        initialDataSize: data.len(),
        pInitialData: if data.is_empty() { std::ptr::null() } else { data.as_ptr().cast() },
        ..Default::default()
    };
    let mut c = VkPipelineCache::NULL;
    // SAFETY: the device is up; the create info and its data outlive the call.
    let r = unsafe { vka::vkCreatePipelineCache(vka::v().dev, &ci, std::ptr::null(), &mut c) };
    if r == VK_SUCCESS { c } else { VkPipelineCache::NULL }
}

fn ours(d: &[u8]) -> bool {
    // SAFETY: the device is up, and the driver's UUID is that long.
    let (v, uuid) = unsafe {
        let v = vka::v();
        (v, std::slice::from_raw_parts(v.props.pipelineCacheUUID.as_ptr().cast::<u8>(), VK_UUID_SIZE as usize))
    };
    super::cache::ours(d, v.props.vendorID, v.props.deviceID, uuid)
}

/// `pcl_open`: the shader parts' cache, the profile's programs and the learned ones, read once: called by
/// [`cache::open`], before the prewarm list.
pub fn open() {
    // SAFETY: the device is up.
    if unsafe { vka::v() }.gpl == 0 {
        return;
    }
    let (pc, pw) = (String::from_utf8_lossy(cache::path()), String::from_utf8_lossy(cache::list()));
    let mut p = Paths::default();
    if !pc.is_empty() {
        p.parts = format!("{pc}.parts");
        p.delta = format!("{pc}.parts.delta");
    }
    if !pw.is_empty() {
        p.learned = format!("{pw}.programs2");
    }
    let p = PATHS.get_or_init(|| p);
    let mut data = slurp(&p.parts);
    if !ours(&data) {
        data = Vec::new();
    }
    let (pairs, progs, manifest) = (env_file("DM_PROFILE_PAIRS"), env_file("DM_PROFILE_PROGRAMS"), env_file("DM_PROFILE_MANIFEST"));
    let nm = manifest.len() / 64;
    if nm != 0 {
        pvlog!("shader parts: {nm} programs of the profile's real-play manifest (DM_PROFILE_MANIFEST) added to the preparing step");
    }
    let learned = slurp(&p.learned);
    let (id, np, nl) = {
        let mut g = lists();
        let id = g.add_pairs(&pairs, &progs, &manifest);
        g.add_learn(&learned);
        (id, g.pairs.len() as u32, g.learn.len() as u32)
    };
    PAIRS_ID.store(id, SeqCst);
    // The stamp: how far the lists were compiled into this cache file, for which library and list.
    let st = if p.parts.is_empty() { Vec::new() } else { slurp(&format!("{}.done", p.parts)) };
    let st = <&[u8; 40]>::try_from(&st[..]).ok().map(Stamp::from_bytes);
    // SAFETY: no pointer goes in.
    let r = programs::resume(st.as_ref(), unsafe { capi::vka_shader_lib_id() }, id, data.len());
    if !r.used {
        data = Vec::new();
    }
    if r.kept {
        pvlog!(
            "shader parts cache {} ({} bytes) is of another shader library or list, or its stamp is gone: kept, the lists are walked again; the parts of unchanged shaders are found in it, not compiled (over DM_VK_PSO_PARTS_KEEP_MB it starts empty)",
            p.parts,
            data.len()
        );
    }
    if let Some(z) = r.depth_zero {
        DEPTH_ZERO.store(z as i32, SeqCst);
    }
    if DEPTH_ZERO.load(SeqCst) < 0 {
        // A first start: the mode of this device's prewarm list, so the parts are not prepared for the
        // other one. The profile has no seed to ask.
        let few = std::fs::metadata(&*pw).is_ok_and(|m| m.len() < 64 << 20);
        let (z, src) = match few.then(|| programs::depth_of_list(&slurp(&pw))).flatten() {
            Some(z) => (z, "this device's prewarm list"),
            None => (true, "no list or seed says: near = 0, the mode of 18 of the 24 seeded games; DM_VK_PSO_PREP_DEPTH0=0 for near = -w"),
        };
        DEPTH_ZERO.store(z as i32, SeqCst);
        pvlog!("shader parts: prepared for depth mode {} ({src})", if z { "near = 0" } else { "near = -w" });
    }
    LEARN_MAIN.store(r.learn_main, SeqCst);
    PAIRS_DONE.store(r.pairs_done.min(np), SeqCst);
    LEARN_DONE.store(r.learn_done.min(nl), SeqCst);
    let mut c = make_cache(&data);
    if c.is_null() && !data.is_empty() {
        data = Vec::new();
        c = make_cache(&data);
    }
    parts::PCL.store(c.0, Release);
    let n = data.len();
    if n == 0 {
        PAIRS_DONE.store(0, SeqCst);
        LEARN_DONE.store(0, SeqCst);
    }
    drop(data);
    // The parts the last runs compiled while the game ran, merged into the main cache; [`fold`] saves it.
    // One that does not read or merge: the learned programs it held count as not prepared.
    let d = if c.is_null() { Vec::new() } else { slurp(&p.delta) };
    let mut merged = false;
    if ours(&d) {
        let t = make_cache(&d);
        if !t.is_null() {
            // SAFETY: both caches are up, and the second is no one else's.
            unsafe {
                let dev = vka::v().dev;
                merged = vka::vkMergePipelineCaches(dev, c, 1, &t) == VK_SUCCESS;
                vka::vkDestroyPipelineCache(dev, t, std::ptr::null());
            }
        }
    }
    let (done, main) = (LEARN_DONE.load(SeqCst), LEARN_MAIN.load(SeqCst));
    if merged {
        FOLD.store(true, SeqCst);
        parts::PCL_MADE.fetch_add(1, SeqCst);
        LEARN_MAIN.store(done, SeqCst);
        pvlog!("shader parts cache: {} bytes compiled in earlier runs' play ({}) merged", d.len(), p.delta);
    } else if done > main {
        pvlog!("shader parts cache: {} {}: {} learned programs prepared again", p.delta, if d.is_empty() { "is gone" } else { "did not merge" }, done - main);
        LEARN_DONE.store(main, SeqCst);
    }
    pvlog!(
        "shader parts cache {}: {n} bytes read; programs: {np} of the profile ({} prepared), {nl} set by the game in earlier runs ({} prepared){}{}",
        if p.parts.is_empty() { "(not kept)" } else { &p.parts },
        PAIRS_DONE.load(SeqCst),
        LEARN_DONE.load(SeqCst),
        if c.is_null() { "; no cache made: the parts go into the pipelines' cache" } else { "" },
        if prep_full() { "" } else { "; under 10000 MiB of memory: only the programs whose draws missed are prepared, not the profile's lists" }
    );
}

/// The driver's cache as bytes, or why not. It grows between the size query and the copy while threads
/// compile into it: tried up to 3 times with a quarter more room, and only a whole copy counts.
fn copy_of(c: VkPipelineCache) -> Option<Vec<u8>> {
    // SAFETY: the device is up.
    let dev = unsafe { vka::v() }.dev;
    for _ in 0..3 {
        let mut n = 0usize;
        // SAFETY: a size query with no data.
        if unsafe { vka::vkGetPipelineCacheData(dev, c, &mut n, std::ptr::null_mut()) } != VK_SUCCESS || n == 0 {
            return None;
        }
        n += n / 4;
        let mut d = Vec::new();
        d.try_reserve_exact(n).ok()?;
        d.resize(n, 0u8);
        // SAFETY: the buffer is n bytes.
        match unsafe { vka::vkGetPipelineCacheData(dev, c, &mut n, d.as_mut_ptr().cast()) } {
            VK_SUCCESS => {
                // The driver says how many bytes it wrote.
                d.truncate(n);
                return Some(d);
            }
            VK_INCOMPLETE => {}
            _ => return None,
        }
    }
    None
}

/// `pcl_save`: the learned programs, then the shader parts' cache and its stamp. `force`: now, else only
/// when the last save is old enough. The caller holds [`cache::saving`].
pub fn save(force: bool) {
    let t = builds::now_ns();
    let p = paths();
    if !p.learned.is_empty() {
        let g = lists();
        let nl = g.learn.len();
        let cp: Option<Vec<u8>> = (nl != g.saved).then(|| g.learn.iter().flat_map(Program::bytes).collect());
        drop(g);
        if cp.is_some_and(|d| write_atomic(Path::new(&p.learned), &d)) {
            lists().saved = nl;
        }
    }
    let main = VkPipelineCache(parts::PCL.load(Acquire));
    if main.is_null() || p.parts.is_empty() {
        return;
    }
    let made = parts::PCL_MADE.load(SeqCst);
    if made == SAVED.load(SeqCst) {
        return;
    }
    // Once the game runs only the in-game cache is copied and written, which is small: every minute then.
    // The main one is hundreds of megabytes: a fetch on the frame path waited 78 ms for a copy of it.
    let dt = VkPipelineCache(parts::PCL_DT.load(Acquire));
    let ig = parts::PCL_IG.load(Acquire) && !dt.is_null();
    if !force && t.wrapping_sub(SAVE_NS.load(SeqCst)) < if ig { 60_000_000_000 } else { 600_000_000_000 } {
        return;
    }
    SAVE_NS.store(t, SeqCst);
    // Read before the copy: the stamp says no more than the copy holds.
    let ld = LEARN_DONE.load(SeqCst);
    let st = Stamp {
        magic: MAGIC,
        // SAFETY: no pointer goes in.
        lib: unsafe { capi::vka_shader_lib_id() },
        pairs_id: PAIRS_ID.load(SeqCst),
        pairs_done: PAIRS_DONE.load(SeqCst),
        learn_done: ld,
        depth_zero: (DEPTH_ZERO.load(SeqCst) > 0) as u32,
        learn_main: if ig { LEARN_MAIN.load(SeqCst) } else { ld } | LM_SET,
    };
    let (c, path) = if ig { (dt, &p.delta) } else { (main, &p.parts) };
    let Some(d) = copy_of(c) else { return };
    let stamp = format!("{}.done", p.parts);
    if !ig {
        // A cache file without its stamp is walked again: never a stamp ahead of its file. A delta is
        // written before its stamp instead: an older stamp holds less.
        let _ = std::fs::remove_file(&stamp);
    }
    if write_atomic(Path::new(path), &d) && write_atomic(Path::new(&stamp), &st.bytes()) {
        SAVED.store(made, SeqCst);
        if !ig {
            // The main file holds the merged delta now.
            LEARN_MAIN.store(ld, SeqCst);
            let _ = std::fs::remove_file(&p.delta);
            FOLD.store(false, SeqCst);
        }
        pvlog!(
            "shader parts cache: {} bytes written to {path} ({} of the profile's programs and {ld} of the game's own prepared), {:.0} ms",
            d.len(),
            st.pairs_done,
            builds::now_ns().wrapping_sub(t) as f64 / 1e6
        );
    } else {
        pvred_once!("shader parts cache not written to {path}");
    }
}

fn save_now() {
    let _s = cache::saving();
    save(true);
}

/// `pcl_fold`: before the game, a delta merged at the start is saved into the main file, when the
/// preparing step did not save it already. Then the in-game cache is made: from here on parts compile
/// into it, and saves write it alone.
fn fold() {
    // SAFETY: no pointer goes in.
    if crate::env::get("DM_GLSLC_CAPTURE").is_none() && unsafe { vka_init() } != 0 {
        cache::open();
    }
    if parts::PCL.load(Acquire) == 0 || paths().parts.is_empty() {
        return;
    }
    if FOLD.load(SeqCst) {
        save_now();
    }
    // The main file could not take it (a full disk): one cache this run, written whole as before, so the
    // next delta cannot replace the old one's parts.
    if FOLD.load(SeqCst) {
        pvred_once!("shader parts cache: the main file was not written: no in-game cache this run");
        return;
    }
    if parts::PCL_IG.load(Acquire) {
        return;
    }
    let c = make_cache(&[]);
    parts::PCL_DT.store(c.0, Release);
    if !c.is_null() {
        parts::PCL_IG.store(true, Release);
    }
}

/// `prog_parts`: the shader parts of one program, compiled into the driver's cache or found there. False:
/// not a program of this kind (a missing shader, mesh, compute), or refused.
fn compile(p: &Program) -> bool {
    let mut sh: [*mut Shader; NSTAGE] = [std::ptr::null_mut(); NSTAGE];
    // SAFETY: six keys go in, and the out array has a place for every stage.
    if p.n == 0 || p.n > 6 || unsafe { capi::vka_shaders_by_keys(p.md.as_ptr(), p.n as _, sh.as_mut_ptr()) } == 0 || sh[0].is_null() || !sh[5].is_null() {
        return false;
    }
    // SAFETY: a shader lives as long as the process.
    let Some(lay) = layout::of(&sh.map(|s| unsafe { s.as_ref() }), false) else { return false };
    if p.fs_variant >= state::FS_RETYPE {
        return false; // retyped by the targets' formats: not a state kept here
    }
    let mut k = super::key::GKey::ZERO;
    k.samples = p.samples.max(1);
    k.topo = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST as u8;
    k.gl_depth = (DEPTH_ZERO.load(SeqCst) <= 0) as u8;
    // SAFETY: the device is up.
    k.vin_static = (unsafe { vka::v() }.vin_dyn == 0) as _;
    k.fs_variant = p.fs_variant;
    k.alpha_func = p.alpha_func;
    k.a2c = p.a2c;
    k.depth_clamp = p.depth_clamp;
    k.poly_mode = p.poly_mode;
    k.vin_u = p.vin_u;
    k.vin_s = p.vin_s;
    // SAFETY: the shaders live as long as the process.
    let Some(mut s) = (unsafe { state::State::fill(&sh, &lay, &k) }) else { return false };
    !parts::link(&mut s, &k, parts::Mode::Shaders).is_null()
}

/// What the preparing threads share.
struct Step {
    base_pairs: u32,
    base_learn: u32,
    /// The pairs left at the start; the learned ones follow them.
    np: u32,
    total: u32,
    /// The programs a killed run was in, left out.
    skip: Vec<u64>,
    floor: u64,
}

impl Step {
    /// `pp_mark`: the first `upto` programs of this step are in the cache.
    fn mark(&self, upto: u32) {
        let (p, l) = programs::done(upto, self.base_pairs, self.np, self.base_learn);
        PAIRS_DONE.store(p, SeqCst);
        LEARN_DONE.store(l, SeqCst);
    }
}

/// `pg_slot`: the program this thread is in, to the guard's file; 0: none.
fn pg_slot(me: usize, h: u64) {
    let fd = PG_FD.load(SeqCst);
    if fd >= 0 && me < guard::SLOTS {
        let at = std::mem::offset_of!(guard::InFlight, slot) + 8 * me;
        // SAFETY: 8 bytes of this frame's, to the guard's own file.
        unsafe { libc::pwrite(fd, (&raw const h).cast(), 8, at as _) };
    }
}

/// `pg_open`: the programs the runs before were in when they were killed, those of the last one added.
fn pg_open(parts: &str) -> Vec<u64> {
    let sp = format!("{parts}.skip");
    let mut skip: Vec<u64> = Vec::new();
    if let Ok(d) = std::fs::read(&sp) {
        let w: Vec<u64> = d.chunks_exact(8).map(|c| u64::from_ne_bytes(c.try_into().unwrap())).collect();
        if w.len() >= 2 && w[0] == guard::MAGIC {
            skip = w[2..].iter().copied().take(w[1].min(guard::SKIP_MAX as u64) as usize).collect();
        }
    }
    let Ok(ip) = std::ffi::CString::new(format!("{parts}.inflight")) else { return skip };
    // SAFETY: a NUL-terminated name.
    let fd = unsafe { libc::open(ip.as_ptr(), libc::O_RDWR | libc::O_CREAT, 0o600) };
    if fd < 0 {
        return skip;
    }
    PG_FD.store(fd, SeqCst);
    const SIZE: usize = std::mem::size_of::<guard::InFlight>();
    const EMPTY: guard::InFlight = guard::InFlight { magic: 0, slot: [0; guard::SLOTS] };
    let mut f = EMPTY;
    // SAFETY: plain numbers, of the size asked for.
    if unsafe { libc::pread(fd, (&raw mut f).cast::<c_void>(), SIZE, 0) } != SIZE as isize {
        f = EMPTY;
    }
    let added = guard::absorb(&f, &mut skip);
    if added != 0 {
        pvlog!(
            "preparing shaders: the last run ended inside {added} program(s) (killed while compiling: the phone ran out of memory?): left out of this step, compiled when the game draws with them ({} left out in all)",
            skip.len()
        );
        let d: Vec<u8> = [guard::MAGIC, skip.len() as u64].iter().chain(&skip).flat_map(|x| x.to_ne_bytes()).collect();
        if let Ok(mut o) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&sp) {
            let _ = std::io::Write::write_all(&mut o, &d);
        }
    }
    f = guard::InFlight { magic: guard::MAGIC, ..EMPTY };
    // SAFETY: as above.
    unsafe { libc::pwrite(fd, (&raw const f).cast::<c_void>(), SIZE, 0) };
    skip
}

/// `pp_main`: one preparing thread. It ends once the program it is at is made: a compile cannot be left.
fn prepare_main(me: usize, s: &Step) {
    // SAFETY: the host's floating-point environment, as every host thread sets it.
    unsafe { vka_fp_host(c"vk-psoprep".as_ptr()) };
    loop {
        let i = PP_NEXT.fetch_add(1, SeqCst);
        if i >= s.total {
            break;
        }
        let stopped = || learned::SKIP.load(SeqCst) || PG_LOWMEM.load(SeqCst);
        if !stopped() && guard::low_mem(lane::mem_avail_mb(), s.floor) && !PG_LOWMEM.swap(true, SeqCst) {
            pvlog!(
                "preparing shaders: MemAvailable {} MiB, under {} MiB (DM_VK_PSO_PREP_MIN_AVAIL_MB): stopped before program {i}; the rest is prepared at the next start",
                lane::mem_avail_mb(),
                s.floor
            );
        }
        if stopped() {
            PP_LEFT.fetch_min(i, SeqCst);
            break;
        }
        PP_CUR[me].store(i, SeqCst);
        let t0 = builds::now_ns();
        let p = {
            let g = lists();
            programs::rec(&g.pairs, s.base_pairs, &g.learn, s.base_learn, i).unwrap_or(Program::EMPTY)
        };
        let h = p.hash();
        if s.skip.contains(&h) {
            PG_SKIPPED.fetch_add(1, SeqCst);
            learned::PROCESSED.fetch_add(1, SeqCst);
            continue;
        }
        pg_slot(me, h);
        let made = compile(&p);
        pg_slot(me, 0);
        let d = builds::now_ns().wrapping_sub(t0);
        if made { &PP_MADE } else { &PP_NONE }.fetch_add(1, SeqCst);
        if made && d < 3_000_000 {
            PP_QUICK.fetch_add(1, SeqCst); // found in the driver's cache
        }
        PP_NS.fetch_add(d, SeqCst);
        learned::PROCESSED.fetch_add(1, SeqCst);
    }
    PP_CUR[me].store(u32::MAX, SeqCst);
}

/// `pp_prepare`: the preparing step, before the game's code runs: the programs of the lists the cache file
/// lacks. The launcher shows [`progress`]. Every 30 s what is finished is saved.
fn run() {
    // SAFETY: no pointer goes in.
    if crate::env::get("DM_GLSLC_CAPTURE").is_some() || unsafe { vka_init() } == 0 {
        return;
    }
    cache::open();
    let parts_file = &paths().parts;
    if !parts::on() || parts::PCL.load(Acquire) == 0 || parts_file.is_empty() {
        return;
    }
    let (base_pairs, base_learn) = (PAIRS_DONE.load(SeqCst), LEARN_DONE.load(SeqCst));
    let (np, nl) = {
        let g = lists();
        (g.pairs.len() as u32 - base_pairs, g.learn.len() as u32 - base_learn)
    };
    let total = np + nl;
    if total == 0 {
        return;
    }
    let s = std::sync::Arc::new(Step { base_pairs, base_learn, np, total, skip: pg_open(parts_file), floor: guard::MIN_AVAIL_MB });
    let t0 = builds::now_ns();
    let mut last = t0;
    pvlog!(
        "preparing shaders: the shader parts of {total} programs ({np} of the profile, {nl} set by the game in earlier runs) on {PP_THREADS} threads, before the game starts"
    );
    learned::PROCESSED.store(0, SeqCst);
    PP_NEXT.store(0, SeqCst);
    learned::TOTAL.store(total as i32, SeqCst);
    let mut th = Vec::new();
    for i in 0..PP_THREADS {
        PP_CUR[i].store(0, SeqCst);
        let s = s.clone();
        match std::thread::Builder::new().name(format!("vk-psoprep{i}")).spawn(move || prepare_main(i, &s)) {
            Ok(h) => th.push(h),
            Err(_) => PP_CUR[i].store(u32::MAX, SeqCst),
        }
    }
    if th.is_empty() {
        pvred_once!("preparing shaders: no thread could be started: nothing prepared");
        return; // nothing is marked made
    }
    loop {
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(200_000) };
        let mut low = PP_NEXT.load(SeqCst).min(total);
        let mut live = false;
        for c in PP_CUR[..PP_THREADS].iter().map(|c| c.load(SeqCst)).filter(|&c| c != u32::MAX) {
            live = true;
            low = low.min(c);
        }
        if !live {
            break;
        }
        if learned::SKIP.load(SeqCst) {
            continue; // no more saves: the threads are ending
        }
        if builds::now_ns().wrapping_sub(last) > 30_000_000_000 {
            last = builds::now_ns();
            s.mark(low);
            save_now();
            pvlog!("preparing shaders: {low} of {total} programs, {:.0} s", last.wrapping_sub(t0) as f64 / 1e9);
        }
    }
    let up = th.len();
    for h in th {
        let _ = h.join();
    }
    let made_to = PP_LEFT.load(SeqCst).min(total);
    s.mark(made_to);
    let skipped = PG_SKIPPED.load(SeqCst);
    if skipped != 0 {
        pvlog!("preparing shaders: {skipped} program(s) left out (a run ended inside them)");
    }
    if made_to < total {
        pvlog!("preparing shaders: stopped at {made_to} of {total} programs (Play anyway): the rest is prepared at the next start");
    }
    save_now();
    // The modules of every program were made for it: dropped, once the prewarm threads (which use modules
    // too) are done, and while no library is kept by module.
    while list::live::PW_RUNNING.load(SeqCst) > 0 {
        // A cold driver cache makes this the longest part of the start: the launcher shows it too.
        let (done, all) = super::ahead::live::progress();
        learned::PROCESSED.store(done, SeqCst);
        learned::TOTAL.store(all as i32, SeqCst);
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(20_000) };
    }
    // SAFETY: no pointer goes in, and nothing uses a module now.
    let dropped = if parts::kept() { 0 } else { unsafe { capi::vka_shader_drop_modules() } };
    pvlog!(
        "preparing shaders: done, {total} programs in {:.1} s ({} with their shader parts made, {} of them in under 3 ms: found in the cache; {} without: a shader the library lacks or the driver refused; {:.0} ms of compiles over {up} threads); {dropped} shader modules made for it dropped",
        builds::now_ns().wrapping_sub(t0) as f64 / 1e9,
        PP_MADE.load(SeqCst),
        PP_QUICK.load(SeqCst),
        PP_NONE.load(SeqCst),
        PP_NS.load(SeqCst) as f64 / 1e6
    );
}

/// `pf_push`: a program for the prefetch thread, which the first one starts. Nothing else is done here:
/// this may be a thread of the game's.
fn push(p: Program, set: bool) {
    // 0: not started, 1: started, 2: it could not be.
    static STARTED: AtomicU32 = AtomicU32::new(0);
    if STARTED.compare_exchange(0, 1, SeqCst, SeqCst).is_ok() && std::thread::Builder::new().name("vk-psopre".into()).spawn(prefetch_main).is_err() {
        STARTED.store(2, SeqCst);
    }
    if STARTED.load(SeqCst) == 2 {
        return;
    }
    if set {
        PF_SET.fetch_add(1, SeqCst);
    }
    queue().push_back(p);
    PF_CV.notify_one();
}

/// `pf_main`: a program the lists lack is learned, and its shader parts compiled while no draw waits for a
/// pipeline (the driver compiles one at a time, and a draw's goes first).
fn prefetch_main() {
    // SAFETY: the host's floating-point environment and the thread's own priority.
    unsafe {
        vka_fp_host(c"vk-psopre".as_ptr());
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    loop {
        lane::pause_point();
        let p = {
            let mut g = queue();
            loop {
                if let Some(p) = g.pop_front() {
                    break p;
                }
                g = PF_CV.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
        };
        // SAFETY: the C's own check; a program may be set before the device is there.
        while unsafe { vka::v() }.dev.is_null() {
            // SAFETY: a sleep of the thread's own.
            unsafe { libc::usleep(50_000) };
        }
        cache::open();
        // The depth mode the game runs with picks the vertex shaders' entry: parts prepared for the other
        // one are of no use, so the lists are prepared again.
        // SAFETY: no pointer goes in.
        let dz = unsafe { crate::gfx::replay::capi::vka_depth_zero() } != 0;
        // No run has said yet (-1): prepared for near = -w, as for 0.
        if (DEPTH_ZERO.swap(dz as i32, SeqCst) > 0) != dz {
            PAIRS_DONE.store(0, SeqCst);
            LEARN_DONE.store(0, SeqCst);
            parts::PCL_MADE.fetch_add(1, SeqCst);
            pvlog!("shader parts: the game's depth mode ({}) is not the one they were prepared for: prepared again at the next start", if dz { "near = 0" } else { "near = -w" });
        }
        let at = lists().learn(p);
        let Some(at) = at else { continue };
        PF_NEW.fetch_add(1, SeqCst);
        if !parts::on() || parts::PCL.load(Acquire) == 0 {
            continue;
        }
        while later::AS.depth.load(SeqCst) > 0 {
            // SAFETY: a sleep of the thread's own.
            unsafe { libc::usleep(2000) };
            lane::pause_point();
        }
        let t0 = builds::now_ns();
        let pass = lane::GATE.enter(false, false);
        if compile(&p) {
            PF_MADE.fetch_add(1, SeqCst);
        }
        drop(pass);
        PF_NS.fetch_add(builds::now_ns().wrapping_sub(t0), SeqCst);
        // In order: this thread is the only one that adds.
        let _ = LEARN_DONE.compare_exchange(at as u32, at as u32 + 1, SeqCst, SeqCst);
        // Caught up: what it compiled is saved at the next save.
        if queue().is_empty() {
            cache::PCL_DUE.store(true, SeqCst);
        }
    }
}

/// `vka_pso_prefetch`: the program `nvnProgramSetShaders` made, its first `n` stages' keys.
pub fn prefetch(md: &[[u8; 8]; 6], n: usize) {
    if n == 0 || n > 6 || !prep_full() {
        return;
    }
    push(Program { md: *md, n: n as u8, samples: 1, ..Program::EMPTY }, true);
}

/// `pf_learn_draw` and the count of the misses after it: a draw whose shader parts the cache lacked. Its
/// program with the state its parts are keyed by goes into the learned list, so the next start prepares it.
pub fn learn_draw(sh: &[*mut Shader; NSTAGE], k: &super::key::GKey) {
    // SAFETY: a shader lives as long as the process.
    let key = |s: *mut Shader| unsafe { s.as_ref() }.map(|s| s.key);
    let keys: Vec<u64> = sh.iter().filter_map(|&s| key(s)).collect();
    // What the lists hold, asked before the prefetch thread can learn it from this draw.
    let p = Program::plain(&keys[..keys.len().min(6)]);
    let known = lists().has(p.hash());
    if let Some(p) = Program::of_draw(&keys, k) {
        push(p, false);
    }
    // Every miss by what the lists held; the first 60 are logged.
    let other = k.fs_variant != 0 || k.alpha_func != 0 || k.a2c != 0 || k.samples > 1 || k.depth_clamp != 0 || k.poly_mode != 0 || k.vin_u != 0 || k.vin_s != 0;
    let to = if !known { &later::MR_UNLISTED } else if other { &later::MR_STATE } else { &later::MR_LISTED };
    to.fetch_add(1, SeqCst);
    if later::LN_UNREADY.fetch_add(1, SeqCst) < 60 {
        pvlog!(
            "shader parts: not in the cache for vertex {:016x} pixel {:016x} ({} stages; program {}): variant {} alpha {} a2c {} samples {} clamp {} poly {} gl {} vin {:x}/{:x} tex {} gs {}",
            key(sh[0]).unwrap_or(0),
            key(sh[1]).unwrap_or(0),
            p.n,
            if known { "in the lists" } else { "not in the lists" },
            k.fs_variant,
            k.alpha_func,
            k.a2c,
            k.samples,
            k.depth_clamp,
            k.poly_mode,
            k.gl_depth,
            k.vin_u,
            k.vin_s,
            ((k.tex_u[0] | k.tex_s[0] | k.tex_u[4] | k.tex_s[4]) != 0) as i32,
            k.gs_fx
        );
    }
}

/// `vka_pso_prefetch_line`: the line beside the pipelines line.
pub fn prefetch_line() -> String {
    let q = PF_SET.load(Relaxed);
    let ln = later::LN_N.load(Relaxed);
    let un = later::LN_UNREADY.load(Relaxed);
    if q == 0 && ln == 0 && un == 0 {
        return String::new();
    }
    format!(
        "shader parts: {} programs of the profile ({} prepared), {q} set by the game, {} of them new to the lists ({} compiled in the background, {:.0} ms); pipelines linked on the frame path {} ({:.1} ms in all, longest {:.2} ms), misses the cache had no parts for {un}; parts fetched from the cache {}, not there {} ({:.1} ms in all, longest {:.2} ms; missing: pre-rasterization {}, fragment shader {}); misses by the lists: program in none {}, listed with another state {}, listed as drawn {}; pipeline states filled on the frame path {} ({:.1} ms in all, longest {:.2} ms)",
        lists().pairs.len(),
        PAIRS_DONE.load(Relaxed),
        PF_NEW.load(Relaxed),
        PF_MADE.load(Relaxed),
        PF_NS.load(Relaxed) as f64 / 1e6,
        ln,
        later::LN_NS.load(Relaxed) as f64 / 1e6,
        later::LN_MAX_NS.load(Relaxed) as f64 / 1e6,
        parts::FT_N.load(Relaxed),
        parts::FT_MISS.load(Relaxed),
        parts::FT_NS.load(Relaxed) as f64 / 1e6,
        parts::FT_MAX_NS.load(Relaxed) as f64 / 1e6,
        parts::FT_PRE_MISS.load(Relaxed),
        parts::FT_FS_MISS.load(Relaxed),
        later::MR_UNLISTED.load(Relaxed),
        later::MR_STATE.load(Relaxed),
        later::MR_LISTED.load(Relaxed),
        later::PFILL_N.load(Relaxed),
        later::PFILL_NS.load(Relaxed) as f64 / 1e6,
        later::PFILL_MAX_NS.load(Relaxed) as f64 / 1e6
    )
}

/// `vka_pso_frame_waits`: the frame path's waits, for the [longframe] line.
pub fn frame_waits() -> (u64, u64, u64) {
    (later::SP_NS.load(Relaxed), later::AS.skips.load(Relaxed), later::PFILL_NS.load(Relaxed))
}

/// The launcher's Play anyway: what is prepared so far is kept, the rest is prepared at the next start.
pub fn skip() {
    learned::SKIP.store(true, SeqCst);
}

/// `nxhost_prewarm_progress`: what the launcher shows. The total in the high half, what is done in the low
/// one; the total alone while it is 0 (nothing to wait for) or -1 (not decided yet).
pub fn progress() -> i64 {
    let total = learned::TOTAL.load(SeqCst) as i64;
    if total <= 0 {
        return total;
    }
    let done = if learned::WAIT.load(SeqCst) { &learned::HOT_DONE } else { &learned::PROCESSED };
    total << 32 | done.load(SeqCst) as i64
}

/// `vka_pso_prepare_launch`: called once the profile and pack are loaded, before the game's code. With
/// Smoother next start on, the pipelines the runs before used are made first; the profile has no seed.
pub fn launch() {
    let set = crate::env::get("DM_VK_PREWARM");
    // SAFETY: no pointer goes in.
    if learned::on() && set.is_none_or(|e| crate::env::atoi(&e) > 0) && crate::env::get("DM_GLSLC_CAPTURE").is_none() && unsafe { vka_init() } != 0 {
        learned::STARTUP.store(true, SeqCst);
        cache::open(); // starts the threads
        if learned::TOTAL.load(SeqCst) > 0 {
            if learned::WAIT.load(SeqCst) {
                learned::wait_hot(); // the rest of the list goes on in the background
            } else {
                super::ahead::live::join();
            }
            // What goes on in the background counts no more: the preparing step's progress is its own.
            learned::COUNTING.store(false, SeqCst);
            cache::save(1);
            pvlog!("startup prewarm complete: {} keys processed before guest entry", learned::PROCESSED.load(SeqCst));
        }
    }
    run();
    fold();
    learned::TOTAL.store(0, SeqCst);
}
