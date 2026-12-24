//! The prewarm list at run time (`vka_pso.c`, `pw_*`): every record of the run, the loaded ones first
//! and then the new ones, and the file a save writes.
//!
//! A record is kept whole for the run: the cap that bounds the file is applied when it is written, and
//! the newest are kept, so a list that reached the cap still takes new keys. A record the prewarm threads
//! found broken is marked and left out at the next save. The loaded records are the first ones of the
//! buffer, in the order they were read; the prewarm threads read a copy of them ([`loaded`]) without the
//! lock, which a frame's own [`note`] would else wait for during a whole compile.
//!
//! [`order`] is the prewarm's order, [`nearest`] the rule [`super::list::live::explain`] uses: both pure.

use super::list::{header, header_bytes, Rec, Records, CS, GFX, MESH};
use std::collections::HashSet;

/// A run makes at most this many records, and a file keeps at most this many.
pub const MAX: u32 = 8192;
pub const KEEP: u32 = 16384;

/// Why a list's bytes are not taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// Another key layout: an older or a newer host.
    Layout,
    /// Another format.
    Format,
    /// Too short.
    Short,
}

impl Why {
    /// The C's words.
    pub fn words(self) -> &'static str {
        match self {
            Why::Layout => "another key layout (an older or newer host)",
            Why::Format => "another format",
            Why::Short => "too short",
        }
    }
}

/// Every record of the run: the loaded ones first, then the new ones, and the set of their hashes.
#[derive(Default)]
pub struct List {
    buf: Vec<u8>,
    n: u32,
    set: HashSet<u64>,
    pub dirty: bool,
}

/// The record at `off` of a list's records, and its key bytes.
pub fn at(d: &[u8], off: usize) -> Option<(Rec, &[u8])> {
    let kb = off + std::mem::size_of::<Rec>();
    let r = Rec::from_bytes(d.get(off..kb)?.try_into().unwrap());
    Some((r, d.get(kb..kb + r.klen as usize)?))
}

/// The records of `d` from `off` on, each with its offset.
pub fn walk(d: &[u8], mut off: usize) -> impl Iterator<Item = (usize, Rec, &[u8])> {
    std::iter::from_fn(move || {
        let (r, kb) = at(d, off)?;
        let o = off;
        off += r.size();
        Some((o, r, kb))
    })
}

impl List {
    pub fn new() -> List {
        List::default()
    }

    /// Every record's bytes, the loaded ones first.
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }

    /// How many records the buffer holds.
    pub fn len(&self) -> u32 {
        self.n
    }

    /// One record's hash, 0 counted as 1, as `pw_set_add` does.
    fn hash(r: &Rec, kb: &[u8]) -> u64 {
        let h = r.hash(kb);
        if h == 0 { 1 } else { h }
    }

    /// Appends a record and its key bytes, the padding zeroed, as `pw_append` does.
    fn append(&mut self, r: &Rec, kb: &[u8]) {
        let sz = r.size();
        self.buf.extend_from_slice(&r.bytes());
        let pad = sz - std::mem::size_of::<Rec>();
        self.buf.resize(self.buf.len() + pad, 0);
        let n = kb.len().min(r.klen as usize);
        let at = self.buf.len() - pad;
        self.buf[at..at + n].copy_from_slice(&kb[..n]);
        self.n += 1;
    }

    /// Takes a list's bytes into the run's: the records already there are skipped, and the count taken
    /// and those skipped with impossible values. What the file held already leaves the list as clean as it
    /// was: only the caller knows of a reason to write it again.
    pub fn take(&mut self, d: &[u8]) -> Result<(u32, u32), Why> {
        let (first, want) = header(d).map_err(|r| match r {
            super::list::Refused::Layout => Why::Layout,
            super::list::Refused::Format => Why::Format,
            super::list::Refused::Short => Why::Short,
        })?;
        let mut took = 0u32;
        let mut skipped = 0u32;
        let mut rs = Records::new(d, first);
        let mut got = 0u32;
        while got < want {
            let Some(it) = rs.next() else { break };
            got += 1;
            if !it.ok {
                skipped += 1;
                continue;
            }
            let mut r = it.rec;
            r.bad = 0;
            if self.set.insert(Self::hash(&r, it.kb)) {
                self.append(&r, it.kb);
                took += 1;
            }
        }
        Ok((took, skipped))
    }

    /// A record the frame path made: into the list unless it is there. True when it was added.
    pub fn note(&mut self, r: &Rec, kb: &[u8]) -> bool {
        if self.set.insert(Self::hash(r, kb)) {
            self.append(r, kb);
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Marks the record at `off` of the loaded list: dropped at the next save.
    pub fn mark_bad(&mut self, off: usize) {
        if off + std::mem::size_of::<Rec>() <= self.buf.len() {
            self.buf[off + std::mem::offset_of!(Rec, bad)] = 1;
            self.dirty = true;
        }
    }

    /// The bytes a save writes: the header, then the records that are not bad, at most `keep` of them,
    /// the newest.
    pub fn file(&self, keep: u32) -> (Vec<u8>, u32) {
        let mut sizes = Vec::new();
        let mut bad = Vec::new();
        let mut at = 0usize;
        while at + std::mem::size_of::<Rec>() <= self.buf.len() {
            let r = Rec::from_bytes(self.buf[at..at + std::mem::size_of::<Rec>()].try_into().unwrap());
            sizes.push(r.size());
            bad.push(r.bad != 0);
            at += r.size();
        }
        let ngood = bad.iter().filter(|b| !**b).count() as u32;
        // At most keep records, the newest: the oldest go first.
        let mut left = if ngood > keep { ngood - keep } else { 0 };
        let mut out = Vec::new();
        let mut n = 0u32;
        at = 0;
        for (i, &sz) in sizes.iter().enumerate() {
            if !bad[i] {
                if left != 0 {
                    left -= 1;
                } else {
                    out.extend_from_slice(&self.buf[at..at + sz]);
                    n += 1;
                }
            }
            at += sz;
        }
        let mut v = header_bytes(n).to_vec();
        v.extend_from_slice(&out);
        (v, n)
    }
}

/// The prewarm's order of the loaded records `d`: compute first, then graphics, each in the list's order,
/// at most `max` in all: graphics is what loses.
pub fn order(d: &[u8], max: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for kind in [CS, GFX] {
        for (o, r, _) in walk(d, 0) {
            if out.len() >= max {
                break;
            }
            if r.kind == kind || (kind == GFX && r.kind > MESH) {
                out.push(o);
            }
        }
    }
    out
}

/// The fields [`explain`] names, by their offsets in [`super::key::GKey`].
const FIELDS: [(&str, usize, usize); 18] = [
    ("colour formats", std::mem::offset_of!(super::key::GKey, cfmt), std::mem::offset_of!(super::key::GKey, dfmt)),
    ("depth format", std::mem::offset_of!(super::key::GKey, dfmt), std::mem::offset_of!(super::key::GKey, sfmt)),
    ("stencil format", std::mem::offset_of!(super::key::GKey, sfmt), std::mem::offset_of!(super::key::GKey, ncolor)),
    ("colour count", std::mem::offset_of!(super::key::GKey, ncolor), std::mem::offset_of!(super::key::GKey, samples)),
    ("samples", std::mem::offset_of!(super::key::GKey, samples), std::mem::offset_of!(super::key::GKey, topo)),
    ("topology", std::mem::offset_of!(super::key::GKey, topo), std::mem::offset_of!(super::key::GKey, poly_mode)),
    ("polygon mode", std::mem::offset_of!(super::key::GKey, poly_mode), std::mem::offset_of!(super::key::GKey, depth_clamp)),
    ("depth clamp", std::mem::offset_of!(super::key::GKey, depth_clamp), std::mem::offset_of!(super::key::GKey, a2c)),
    ("alpha to coverage", std::mem::offset_of!(super::key::GKey, a2c), std::mem::offset_of!(super::key::GKey, logic_en)),
    ("logic op", std::mem::offset_of!(super::key::GKey, logic_en), std::mem::offset_of!(super::key::GKey, gl_depth)),
    ("GL depth", std::mem::offset_of!(super::key::GKey, gl_depth), std::mem::offset_of!(super::key::GKey, fs_variant)),
    ("fragment variant", std::mem::offset_of!(super::key::GKey, fs_variant), std::mem::offset_of!(super::key::GKey, alpha_func)),
    ("alpha func", std::mem::offset_of!(super::key::GKey, alpha_func), std::mem::offset_of!(super::key::GKey, gs_fx)),
    ("geometry claim", std::mem::offset_of!(super::key::GKey, gs_fx), std::mem::offset_of!(super::key::GKey, vin_u)),
    ("vertex input retype", std::mem::offset_of!(super::key::GKey, vin_u), std::mem::offset_of!(super::key::GKey, tex_u)),
    ("texture retype", std::mem::offset_of!(super::key::GKey, tex_u), std::mem::offset_of!(super::key::GKey, att)),
    ("blend", std::mem::offset_of!(super::key::GKey, att), std::mem::offset_of!(super::key::GKey, vin_static)),
    ("static vertex input", std::mem::offset_of!(super::key::GKey, vin_static), std::mem::size_of::<super::key::GKey>()),
];

/// The nearest of the loaded records `d` with these shaders, and the fields it differs in: the count of
/// records with the same shaders, and the names of the fields the nearest differs from the key asked
/// for. None when no record has these shaders.
pub fn nearest(d: &[u8], kind: u8, keys: &[u64; 5], k: &super::key::GKey, klen: u32) -> Option<(u32, Vec<&'static str>)> {
    let mut same = 0u32;
    let mut best = usize::MAX;
    let mut bestmask = 0u32;
    for (_, r, kb) in walk(d, 0) {
        if r.kind != kind || r.key != *keys {
            continue;
        }
        same += 1;
        let n = (r.klen as usize).min(kb.len()).min(std::mem::size_of::<super::key::GKey>());
        let mut kb0 = [0u8; std::mem::size_of::<super::key::GKey>()];
        kb0[..n].copy_from_slice(&kb[..n]);
        let rk = super::key::GKey::from_bytes(&kb0);
        let a = rk.bytes();
        let b = k.bytes();
        let mut mask = 0u32;
        for (f, &(_, lo, hi)) in FIELDS.iter().enumerate() {
            let hi = hi.min(klen as usize);
            if lo < hi && a[lo..hi] != b[lo..hi] {
                mask |= 1u32 << f;
            }
        }
        let nd = mask.count_ones();
        if (nd as usize) < best {
            best = nd as usize;
            bestmask = mask;
        }
    }
    if same == 0 {
        return None;
    }
    let mut names = Vec::new();
    for f in 0..FIELDS.len() {
        if bestmask >> f & 1 != 0 {
            names.push(FIELDS[f].0);
        }
    }
    Some((same, names))
}
/// The run's list, under one lock (`g_pw_mu`).
static MU: std::sync::Mutex<Option<List>> = std::sync::Mutex::new(None);

/// Runs `f` with the list's lock held.
pub fn with<T>(f: impl FnOnce(&mut List) -> T) -> T {
    f(MU.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(List::new))
}

/// The loaded records and their count, read by the prewarm threads and not changed after [`live::load`].
static LOADED: std::sync::OnceLock<(Vec<u8>, u32)> = std::sync::OnceLock::new();

/// The loaded records; none before the list was read, or when the run keeps no list.
pub fn loaded() -> (&'static [u8], u32) {
    LOADED.get().map_or((&[], 0), |(d, n)| (d.as_slice(), *n))
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    use super::super::cache::{live as cache, write_atomic};
    use super::super::key::{fnv, GKey, FNV0};
    use super::super::list::{live::PW_RUNNING, Rec, CS, GFX, MESH};
    use super::super::store::{self, Key};
    use super::super::{builds, compute, lane, later, layout, learned, stats};
    use super::{at, loaded, nearest, order, walk, with, KEEP, LOADED, MAX};
    use crate::gfx::shader::shaders;
    use crate::gfx::shader::types::{Shader, NSTAGE};
    use crate::gfx::vka::v;
    use std::ffi::{c_int, c_void, CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread::JoinHandle;

    /// `DM_VK_PREWARM_MEM_MB`: every thread but the first waits while the phone has less available.
    const MEM_MB: u64 = 2048;

    /// The next place in the order, and the threads' numbers.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    static TIX: AtomicU32 = AtomicU32::new(0);
    /// How many records the threads go through.
    static LIMIT: AtomicU32 = AtomicU32::new(0);
    static DONE: AtomicI32 = AtomicI32::new(0);
    static THREADS: AtomicI32 = AtomicI32::new(0);
    /// Records made, already there, and broken or another driver's.
    static MADE: AtomicU32 = AtomicU32::new(0);
    static HAD: AtomicU32 = AtomicU32::new(0);
    static BAD: AtomicU32 = AtomicU32::new(0);
    static MEMWAIT_NS: AtomicU64 = AtomicU64::new(0);
    static HEAVYWAIT_NS: AtomicU64 = AtomicU64::new(0);
    /// `g_pw_start_mu`: held by [`start`] until it has published how many threads there are.
    static START_MU: Mutex<()> = Mutex::new(());
    /// The threads the start waits for (`g_pw_workers`).
    static WORKERS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

    /// What the threads share: the ordered records and which of them the runs before used. The last one
    /// out frees it.
    struct Work {
        offs: Vec<usize>,
        mark: Vec<bool>,
        only: bool,
        t0: u64,
    }

    /// `pw_load`: this device's own list (the profile's seed is empty for this game).
    pub fn load() {
        let p = cache::list();
        if p.is_empty() {
            return;
        }
        let name = String::from_utf8_lossy(p);
        let file = Path::new(OsStr::from_bytes(p));
        let mut own = 0;
        let n = with(|l| {
            if !file.exists() {
                pvlog!("prewarm list {name}: none yet (written as this run makes pipelines)");
            } else {
                let d = std::fs::read(file).ok().filter(|d| !d.is_empty());
                match d.ok_or("unreadable").and_then(|d| l.take(&d).map_err(|w| w.words())) {
                    Err(why) => {
                        pvlog!("prewarm list {name}: {why}, not used (rewritten as this run makes pipelines)");
                        l.dirty = true;
                    }
                    Ok((took, skipped)) => {
                        own = took;
                        if skipped != 0 {
                            pvlog!("prewarm list {name}: {skipped} records with impossible values skipped (dropped at the next save)");
                            l.dirty = true;
                        }
                    }
                }
            }
            let _ = LOADED.set((l.bytes().to_vec(), l.len()));
            l.len()
        });
        pvlog!("prewarm list {name}: {n} pipeline keys ({own} of earlier runs on this device, 0 more from the profile's seed list: the profile has none)");
    }

    /// `pw_save`: the list when it changed: how many records were written, -1 = not written.
    pub fn save() -> i32 {
        let p = cache::list();
        if p.is_empty() {
            return 0;
        }
        let Some((out, n)) = with(|l| std::mem::take(&mut l.dirty).then(|| l.file(KEEP))) else { return 0 };
        if write_atomic(Path::new(OsStr::from_bytes(p)), &out) {
            return n as i32;
        }
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 2 {
            pvred!("prewarm list not written to {}", String::from_utf8_lossy(p));
        }
        with(|l| l.dirty = true);
        -1
    }

    fn keys(sh: &[*mut Shader; 5]) -> [u64; 5] {
        // SAFETY: the shaders live as long as the process.
        sh.map(|s| if s.is_null() { 0 } else { unsafe { (*s).key } })
    }

    /// `pw_note`: a pipeline the frame path made, into the list unless it is there.
    pub fn note(kind: i32, sh: &[*mut Shader; 5], kb: *const c_void, klen: u32) {
        if cache::list().is_empty() {
            return;
        }
        let r = Rec { kind: kind as u8, bad: 0, inst: [0; 2], klen, key: keys(sh) };
        // SAFETY: the caller's key is klen bytes long.
        let kb = if klen == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(kb.cast::<u8>(), klen as usize) } };
        if with(|l| l.note(&r, kb)) {
            learned::NEW.fetch_add(1, Relaxed);
        }
        if learned::on() {
            learned::run_add(r.hash(kb), true);
        }
    }

    /// `pw_explain`: why a pipeline the frame path made was not made ahead, the first 64 of them.
    pub fn explain(kind: i32, sh: &[*mut Shader; 5], k: &GKey, klen: u32, ms: f64, linked: i32, place: &CStr) {
        static NLOG: AtomicU32 = AtomicU32::new(0);
        if LOADED.get().is_none() || NLOG.load(Relaxed) >= 64 || NLOG.fetch_add(1, Relaxed) >= 64 {
            return;
        }
        let keys = keys(sh);
        let place = place.to_string_lossy();
        let lk = if linked != 0 { ", linked" } else { "" };
        match nearest(loaded().0, kind as u8, &keys, k, klen) {
            None => pvlog!(
                "pipeline made{place} ({ms:.1} ms{lk}), not in the prewarm list: no record with these shaders (vs {:016x} fs {:016x}; first met in this run)",
                keys[0],
                keys[1]
            ),
            Some((same, fields)) => {
                let d = if fields.is_empty() { "nothing: the same key (the prewarm threads had not reached it yet)".to_string() } else { fields.join(", ") };
                pvlog!("pipeline made{place} ({ms:.1} ms{lk}), not in the prewarm list: {same} records with these shaders, the nearest differs in {d}");
            }
        }
    }

    /// `pw_start`: the threads that make the list ahead. `wait`: the start waits for the whole list.
    pub fn start(mut wait: bool) {
        // SAFETY: the device is up.
        let qcom_old = unsafe { v() }.qcom_old != 0;
        let set = crate::env::get("DM_VK_PREWARM").is_some();
        let (d, n) = loaded();
        let mut nt = crate::vka_env!("DM_VK_PREWARM", if qcom_old { 0 } else { 4 });
        // Smoother next start on a driver that does not prewarm: only what the runs before used.
        let only = nt <= 0 && !set && learned::on() && learned::has_old() && n != 0;
        if only {
            nt = 2;
        }
        if nt <= 0 || n == 0 {
            if n != 0 {
                let why = if set { "DM_VK_PREWARM=0" } else { "default on Qualcomm's driver before 512.800; DM_VK_PREWARM=4 on" };
                pvlog!("prewarm: off ({why}): {n} keys not made ahead");
            }
            return;
        }
        let nt = nt.min(4);
        let max = MAX as usize;
        // Learning: every record ordered and the cap after it, so it never cuts one the runs before used.
        let offs = order(d, if learned::on() { n as usize } else { max });
        let (mut offs, mut mark) = learned::first(d, offs, only);
        offs.truncate(max);
        mark.truncate(max);
        let hot = mark.iter().filter(|&&m| m).count() as u32;
        learned::HOT_N.store(hot, SeqCst);
        learned::ONLY.store(only, SeqCst);
        let hotwait = learned::STARTUP.load(SeqCst) && hot > 0;
        learned::WAIT.store(hotwait, SeqCst);
        if hotwait {
            // A cold cache too: the start waits for those, the rest is made in the background.
            wait = false;
        }
        if learned::on() {
            pvlog!(
                "Smoother next start: {hot} of the list's {n} pipelines are ones the runs before used: made first{}{}",
                if hotwait { ", before the game starts" } else if wait { ", the start waits for the whole list (a cold pipeline cache)" } else { "" },
                if only { ", and only they (this driver does not prewarm)" } else { "" }
            );
        }
        if offs.is_empty() {
            return;
        }
        builds::Heavy::load();
        let total = if wait { offs.len() as u32 } else { hot };
        LIMIT.store(offs.len() as u32, SeqCst);
        let w = Arc::new(Work { offs, mark, only, t0: builds::now_ns() });
        let g = START_MU.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..nt {
            let w = w.clone();
            PW_RUNNING.fetch_add(1, SeqCst);
            match std::thread::Builder::new().name("vk-prewarm".into()).spawn(move || main(&w)) {
                Ok(h) => {
                    THREADS.fetch_add(1, SeqCst);
                    if wait || hotwait {
                        WORKERS.lock().unwrap_or_else(PoisonError::into_inner).push(h);
                    }
                }
                Err(_) => {
                    PW_RUNNING.fetch_sub(1, SeqCst);
                }
            }
        }
        let threads = THREADS.load(SeqCst);
        if (wait || hotwait) && threads != 0 {
            // The threads wait on START_MU until it is unlocked below.
            learned::COUNTING.store(true, SeqCst);
            learned::TOTAL.store(total as i32, SeqCst);
            pvlog!("startup prewarm: preparing {total} pipeline keys before guest entry");
        }
        drop(g);
        pvlog!("prewarm: {n} pipeline keys made ahead on {threads} background threads (DM_VK_PREWARM=0 off)");
    }

    /// The records taken so far and all of them, for a start that waits for the rest.
    pub fn progress() -> (u32, u32) {
        let all = LIMIT.load(SeqCst);
        (NEXT.load(SeqCst).min(all), all)
    }

    /// The start waits for the whole list.
    pub fn join() {
        let w = std::mem::take(&mut *WORKERS.lock().unwrap_or_else(PoisonError::into_inner));
        for h in w {
            let _ = h.join();
        }
    }

    /// The start does not wait for the threads any longer: they go on in the background.
    pub fn detach() {
        WORKERS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    fn low() {
        // SAFETY: the thread's own priority (Linux: nice is per thread).
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
    }

    fn sleep_us(us: u32) {
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(us) };
    }

    /// One prewarm thread (`pw_main`).
    fn main(w: &Work) {
        // SAFETY: the thread's own floating-point environment.
        unsafe { vka_fp_host(c"vk-prewarm".as_ptr()) };
        low();
        // The starter publishes how many threads there are before they go on.
        drop(START_MU.lock().unwrap_or_else(PoisonError::into_inner));
        let me = TIX.fetch_add(1, SeqCst);
        let limit = w.offs.len() as u32;
        loop {
            lane::pause_point();
            if w.only {
                let av = lane::mem_avail_mb();
                if av != 0 && av < MEM_MB {
                    static ONCE: AtomicBool = AtomicBool::new(false);
                    if !ONCE.swap(true, Relaxed) {
                        pvlog!("Smoother next start: the prewarm stopped at {av} MB available (DM_VK_PREWARM_MEM_MB={MEM_MB}): this driver holds memory for each pipeline");
                    }
                    break;
                }
            } else if me > 0 {
                let mut t0 = 0;
                loop {
                    let av = lane::mem_avail_mb();
                    if av == 0 || av >= MEM_MB || NEXT.load(SeqCst) >= limit {
                        break;
                    }
                    if t0 == 0 {
                        t0 = builds::now_ns();
                    }
                    sleep_us(250_000);
                    lane::pause_point();
                }
                if t0 != 0 {
                    MEMWAIT_NS.fetch_add(builds::now_ns().wrapping_sub(t0), Relaxed);
                }
            }
            let i = NEXT.fetch_add(1, SeqCst);
            if i >= limit || learned::SKIP.load(SeqCst) {
                break;
            }
            one(w.offs[i as usize]);
            // After the record, whatever became of it: the start waits for this count.
            learned::step(w.mark[i as usize]);
        }
        let threads = THREADS.load(SeqCst);
        if DONE.fetch_add(1, SeqCst) + 1 == threads {
            let (made, had, bad) = (MADE.load(Relaxed), HAD.load(Relaxed), BAD.load(Relaxed));
            pvlog!(
                "prewarm: {} of {} pipeline keys in {:.1} s on {threads} threads: {made} made, {had} already there, {bad} dropped (shaders no longer in the library, another device's keys); the frame path waited {:.0} ms for them; threads waited {:.1} s for memory (DM_VK_PREWARM_MEM_MB), {:.1} s for a long compile (VKPG_HEAVY_MS)",
                made + had + bad,
                loaded().1,
                builds::now_ns().wrapping_sub(w.t0) as f64 / 1e9,
                stats::PW_WAIT_NS.load(Relaxed) as f64 / 1e6,
                MEMWAIT_NS.load(Relaxed) as f64 / 1e9,
                HEAVYWAIT_NS.load(Relaxed) as f64 / 1e9
            );
        }
        PW_RUNNING.fetch_sub(1, SeqCst);
    }

    /// A record's shaders and their layout; None: a broken record.
    fn stages(r: &Rec, kb: &[u8]) -> Option<([*mut Shader; NSTAGE], layout::Layout)> {
        if !r.ok(kb) {
            return None;
        }
        let mut s: [Option<&'static Shader>; NSTAGE] = [None; NSTAGE];
        if r.kind == CS {
            s[5] = Some(shaders::by_key(r.key[0])?);
        } else {
            // An older list's instanced variant is dropped before any shader is looked up.
            // SAFETY: a lookup by value.
            if r.key.iter().any(|&k| k != 0 && unsafe { crate::gfx::shader::capi::vka_shader_variant_key(k) } != 0) {
                return None;
            }
            for i in 0..5 {
                if r.key[i] != 0 {
                    s[i] = Some(shaders::by_key(r.key[i])?);
                }
            }
        }
        let lay = layout::of(&s, r.kind == CS)?;
        Some((s.map(|s| s.map_or(std::ptr::null_mut(), |s| std::ptr::from_ref(s).cast_mut())), lay))
    }

    /// One record of the list, through the gate after the frame's compiles.
    fn one(off: usize) {
        let Some((r, kb)) = at(loaded().0, off) else { return };
        let Some((sh, lay)) = stages(&r, kb) else {
            learned::set_sw_h(0);
            BAD.fetch_add(1, Relaxed);
            // The loaded records are the first ones of the run's list, in the same order.
            with(|l| l.mark_bad(off));
            low();
            return;
        };
        if r.kind == GFX && (r.inst[0] != 0 || r.inst[1] != 0) {
            return; // an instanced run's pipeline: no variants are made any more; kept in the list
        }
        // SAFETY: the shaders live as long as the process.
        let key = |s: *mut Shader| (!s.is_null()).then(|| unsafe { (*s).key });
        let pre = key(if r.kind == CS { sh[5] } else { sh[0] });
        // While the game runs, not while a draw waits for its pipeline.
        while later::AS.depth.load(SeqCst) > 0 && !learned::COUNTING.load(SeqCst) {
            sleep_us(2000);
            lane::pause_point();
        }
        let pass = lane::GATE.enter(false, lane::heavy_of(pre, if r.kind == CS { None } else { key(sh[1]) }));
        HEAVYWAIT_NS.fetch_add(lane::hold(true, pre.unwrap_or(0)), Relaxed);
        let mut made = false;
        let mut bad = false;
        // The entry made from this record notes it, so its first use counts for the next start.
        learned::set_sw_h(if learned::on() { r.hash(kb) } else { 0 });
        if r.kind == CS {
            let mut m = [0u64; 5];
            for (m, b) in m.iter_mut().zip(kb.chunks_exact(8)) {
                *m = u64::from_le_bytes(b.try_into().unwrap());
            }
            compute::cs_obtain(sh[5], &lay, true, &mut made, m[0], m[1], m[2], m[3], m[4], false);
        } else {
            let mut b = [0u8; std::mem::size_of::<GKey>()];
            b[..kb.len()].copy_from_slice(kb);
            let k = GKey::from_bytes(&b);
            // SAFETY: the device is up.
            if (k.vin_static != 0) == (unsafe { v() }.vin_dyn != 0) {
                // The other vertex-input form's key, another driver's: counted as dropped, and kept on disk.
                bad = true;
                BAD.fetch_add(1, Relaxed);
            } else {
                let fk = Key { sh, layout: lay.layout, k };
                let len = if k.vin_static != 0 { std::mem::size_of::<Key>() } else { store::VA_OFF };
                store::gfx_obtain(&fk, fnv(store::as_bytes(&fk, len), FNV0), len, &sh, &lay, &k, true, &mut made);
            }
        }
        drop(pass);
        if made {
            MADE.fetch_add(1, Relaxed);
        } else if !bad {
            HAD.fetch_add(1, Relaxed);
        }
        low(); // back under the game's threads if a waiting frame path raised it
    }

    /// `vka_pso_watch`'s walk: the records this driver makes ahead, and all that are not dropped.
    pub fn counts() -> (u32, u32) {
        // SAFETY: the device is up.
        let vin_dyn = unsafe { v() }.vin_dyn != 0;
        with(|l| {
            let (mut here, mut all) = (0, 0);
            for (_, r, kb) in walk(l.bytes(), 0).filter(|(_, r, _)| r.bad == 0) {
                all += 1;
                let vs = std::mem::offset_of!(GKey, vin_static);
                // A short key has none, as the prewarm reads it.
                let fixed = kb.get(vs..vs + 4).is_some_and(|b| b != [0; 4]);
                here += (r.ok(kb) && r.kind != MESH && (r.kind == CS || fixed != vin_dyn)) as u32;
            }
            (here, all)
        })
    }

    /// `cw_start`: the compute warm-up, on Turnip only: every compute shader of the game's library made
    /// before the game first dispatches it, on one thread.
    pub fn compute_start() {
        // SAFETY: the device is up.
        if unsafe { v() }.driver_id != crate::gfx::vk::VK_DRIVER_ID_MESA_TURNIP {
            return;
        }
        let _ = std::thread::Builder::new().name("vk-cswarm".into()).spawn(compute_main);
    }

    /// `cw_main`: cheapest first (equal ones in the library's order), after the list's threads. Left out:
    /// a library of more than 256 compute shaders, those the `.heavy` list knows, and what is left after a
    /// build of more than a second (the rest cost as much or more).
    fn compute_main() {
        const CAP: c_int = 256;
        const STOP_MS: u64 = 1000;
        // SAFETY: the thread's own floating-point environment.
        unsafe { vka_fp_host(c"vk-cswarm".as_ptr()) };
        low();
        while PW_RUNNING.load(SeqCst) > 0 {
            sleep_us(200_000);
        }
        let mut keys = [0u64; CAP as usize];
        let n = shaders::stage_keys(5, keys.as_mut_ptr(), CAP); // DMSH_VK_STAGE_CS
        if n > CAP {
            pvlog!("compute warm-up: none, the library has {n} compute shaders (more than DM_VK_CS_WARM=1,max={CAP})");
        }
        if n <= 0 || n > CAP {
            return;
        }
        builds::Heavy::load();
        let t0 = builds::now_ns();
        let (mut made, mut had, mut heavy, mut bad, mut stopped) = (0, 0, 0, 0, 0);
        let mut items: Vec<(u64, &'static Shader)> = Vec::new();
        for &k in &keys[..n as usize] {
            if builds::heavy_has(k) {
                heavy += 1;
            } else if let Some(s) = shaders::by_key(k) {
                let mut sh = [std::ptr::null_mut(); NSTAGE];
                sh[5] = std::ptr::from_ref(s).cast_mut();
                items.push((store::as_cost_of(&sh), s));
            } else {
                bad += 1;
            }
        }
        items.sort_by_key(|i| i.0);
        for (i, &(_, s)) in items.iter().enumerate() {
            if learned::SKIP.load(SeqCst) {
                break;
            }
            lane::pause_point();
            // Half the prewarm's threshold: one thread.
            while (1..MEM_MB / 2).contains(&lane::mem_avail_mb()) {
                sleep_us(250_000);
                lane::pause_point();
            }
            let mut sh = [None; NSTAGE];
            sh[5] = Some(s);
            let Some(lay) = layout::of(&sh, true) else {
                bad += 1;
                continue;
            };
            while later::AS.depth.load(SeqCst) > 0 {
                sleep_us(2000);
                lane::pause_point();
            }
            let pass = lane::GATE.enter(false, false);
            lane::hold(true, s.key);
            let mut mk = false;
            let tb = builds::now_ns();
            compute::cs_obtain(std::ptr::from_ref(s).cast_mut(), &lay, true, &mut mk, 0, 0, 0, 0, 0, false);
            drop(pass);
            if mk {
                made += 1;
            } else {
                had += 1;
            }
            if mk && builds::now_ns().wrapping_sub(tb) > STOP_MS * 1_000_000 {
                stopped = items.len() - i - 1;
                break;
            }
            low();
        }
        pvlog!(
            "compute warm-up: {made} of the library's {n} compute shaders made ahead in {:.1} s ({had} already there, {heavy} left out as long on this driver, {bad} not made, {stopped} left after a build past DM_VK_CS_WARM stop={STOP_MS})",
            builds::now_ns().wrapping_sub(t0) as f64 / 1e9
        );
    }

    unsafe extern "C" {
        // vka_fpenv.h: the host's floating-point environment on this thread.
        fn vka_fp_host(who: *const std::ffi::c_char) -> u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::list::{CS, GFX, MESH};

    fn rec(kind: u8, klen: u32, key: [u64; 5]) -> Rec {
        Rec { kind, bad: 0, inst: [0; 2], klen, key }
    }

    /// A whole key: a record's key is at least as long as the vertex input's offset, and the fields the
    /// test writes are inside it.
    const KL: u32 = std::mem::size_of::<super::super::key::GKey>() as u32;

    fn kb() -> Vec<u8> {
        let mut v = vec![0u8; KL as usize];
        // A record's samples must be 1, 2, 4 or 8: zero is not one of them.
        v[std::mem::offset_of!(super::super::key::GKey, samples)] = 1;
        v
    }

    #[test]
    fn a_list_takes_a_file_and_notes_what_is_new() {
        let mut l = List::new();
        let r = rec(GFX, KL, [1, 2, 3, 4, 5]);
        let k = kb();
        let mut d = header_bytes(2).to_vec();
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&k);
        let r2 = rec(GFX, KL, [9, 9, 9, 9, 9]);
        d.extend_from_slice(&r2.bytes());
        d.extend_from_slice(&kb());
        assert_eq!(l.take(&d).unwrap(), (2, 0));
        assert_eq!(l.len(), 2);
        // The same record again is not taken.
        assert_eq!(l.note(&r, &k), false);
        // A new one is.
        assert_eq!(l.note(&rec(GFX, KL, [7, 7, 7, 7, 7]), &kb()), true);
        assert_eq!(l.len(), 3);
        assert!(l.dirty);
        // A record's key bytes end where the record does.
        assert_eq!(at(l.bytes(), 0).unwrap().1.len(), KL as usize);
        assert_eq!(walk(l.bytes(), 0).count(), 3);
    }

    #[test]
    fn a_record_with_impossible_values_is_skipped() {
        let mut l = List::new();
        let mut d = header_bytes(1).to_vec();
        let r = rec(GFX, KL, [1, 0, 0, 0, 0]);
        let mut k = kb();
        k[std::mem::offset_of!(super::super::key::GKey, ncolor)] = 200; // past 8
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&k);
        assert_eq!(l.take(&d).unwrap(), (0, 1));
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn a_file_leaves_out_the_bad_and_keeps_the_newest() {
        let mut l = List::new();
        for i in 0..5u64 {
            l.note(&rec(GFX, KL, [i, i, i, i, i]), &kb());
        }
        l.mark_bad(0);
        let (d, n) = l.file(KEEP);
        assert_eq!(n, 4);
        assert_eq!(d.len(), 24 + 4 * (48 + KL as usize));
        // At most keep, the newest: the oldest goes first.
        let (_d, n) = l.file(2);
        assert_eq!(n, 2);
    }

    #[test]
    fn the_order_is_compute_then_graphics() {
        // The order is over the loaded records, as pw_start takes them.
        let mut l = List::new();
        let mut d = header_bytes(4).to_vec();
        for i in 1..4u64 {
            let r = rec(GFX, KL, [i, i, i, i, i]);
            d.extend_from_slice(&r.bytes());
            d.extend_from_slice(&kb());
        }
        let r = rec(CS, 0, [9, 0, 0, 0, 0]);
        d.extend_from_slice(&r.bytes());
        l.take(&d).unwrap();
        assert!(!l.dirty, "what a file held is not written again");
        let o = order(l.bytes(), 100);
        // Compute first, then the graphics ones in the list's order.
        assert_eq!(o.len(), 4);
        assert_eq!(at(l.bytes(), o[0]).unwrap().0.kind, CS);
        assert_eq!(at(l.bytes(), o[1]).unwrap().0.key[0], 1);
        // A mesh record is not made: it is left out of the graphics part.
        let mut m = List::new();
        let mut d = header_bytes(1).to_vec();
        let r = rec(MESH, KL, [1, 2, 3, 0, 0]);
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&kb());
        m.take(&d).unwrap();
        assert!(order(m.bytes(), 100).is_empty());
        // At the limit graphics loses.
        assert_eq!(order(l.bytes(), 2), o[..2]);
    }

    #[test]
    fn the_nearest_is_the_one_that_differs_in_fewest_fields() {
        let mut l = List::new();
        let keys = [1u64, 2, 3, 4, 5];
        // One record with the same shaders and a different samples.
        let mut k = kb();
        let off = std::mem::offset_of!(super::super::key::GKey, samples);
        k[off] = 8;
        let mut d = header_bytes(2).to_vec();
        let r = rec(GFX, KL, keys);
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&k);
        // Another with the same shaders and a different depth clamp too.
        let mut k2 = kb();
        k2[off] = 8;
        k2[std::mem::offset_of!(super::super::key::GKey, depth_clamp)] = 1;
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&k2);
        l.take(&d).unwrap();
        let want = super::super::key::GKey::ZERO;
        let (same, fields) = nearest(l.bytes(), GFX, &keys, &want, KL).unwrap();
        assert_eq!(same, 2);
        // The nearest differs in samples alone.
        assert_eq!(fields, vec!["samples"]);
        // No record with these shaders.
        assert!(nearest(l.bytes(), GFX, &[9; 5], &want, KL).is_none());
    }
}
