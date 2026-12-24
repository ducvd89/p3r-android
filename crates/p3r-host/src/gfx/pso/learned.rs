//! Smoother next start, learning on (`vka_pso.c`, `sw_*`): the pipelines a game's runs used, kept per
//! game and GPU driver beside the prewarm list ([`super::hot`] is the file's form).
//!
//! The prewarm list holds every pipeline any run made, and the next start makes all of it ahead. With
//! learning on, each run also keeps the pipelines it used: those it made while it played and those the
//! prewarm had made for it that a draw or dispatch then used. The next start makes those records first,
//! and before the game starts. With learning off nothing here runs: no file is read or written.
//!
//! [`MU`] is a leaf: taken under [`super::stats::MU`] and under the list's own lock, and it takes no
//! other lock.

use super::hot::{self, Ent};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// `g_sw_mu`: a leaf, taken under [`super::stats::MU`] and under the list's lock.
pub static MU: OnceLock<Mutex<Sw>> = OnceLock::new();

/// What [`MU`] covers.
pub struct Sw {
    /// The file as read: the runs before this one.
    old: Vec<Ent>,
    /// This run's records used, in the order they were used.
    run: hot::Set,
    /// The entries the last save wrote, or the file's: what the next start makes first.
    next: u32,
}

fn lock() -> MutexGuard<'static, Sw> {
    MU.get_or_init(|| Mutex::new(Sw::new())).lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sw {
    fn new() -> Sw {
        Sw { old: Vec::new(), run: hot::Set::default(), next: 0 }
    }
}

/// `g_sw_on`: read once from the environment.
static ON: AtomicI32 = AtomicI32::new(-1);
/// `g_sw_loaded`: the file of the runs before has been read.
static LOADED: AtomicBool = AtomicBool::new(false);
/// `g_sw_open`: the list's file is open, so learning can run at all.
pub static OPEN: AtomicBool = AtomicBool::new(false);
/// `g_sw_dirty`: this run added records.
pub static DIRTY: AtomicBool = AtomicBool::new(false);
/// `g_sw_new`: of this run's records, those new to the list.
pub static NEW: AtomicU32 = AtomicU32::new(0);
/// `g_sw_learned`: of this run's records used, those made while the game ran.
pub static LEARNED: AtomicU32 = AtomicU32::new(0);
/// `g_sw_hot_n`: the records the next start makes ahead on this driver.
pub static HOT_N: AtomicU32 = AtomicU32::new(0);
/// `g_sw_hot_done`: of them, those made.
pub static HOT_DONE: AtomicU32 = AtomicU32::new(0);
/// `g_pw_startup`: the start waits for the list.
pub static STARTUP: AtomicBool = AtomicBool::new(false);
/// `g_pw_counting`: the threads report each record while the start waits.
pub static COUNTING: AtomicBool = AtomicBool::new(false);
/// `g_pw_processed`: the records processed while the start waits.
pub static PROCESSED: AtomicU32 = AtomicU32::new(0);
/// `g_sw_wait`: the start waits for the hot records.
pub static WAIT: AtomicBool = AtomicBool::new(false);
/// `g_sw_only`: on a driver that does not prewarm, only the hot records are made.
pub static ONLY: AtomicBool = AtomicBool::new(false);
/// `g_pp_skip`: Play anyway.
pub static SKIP: AtomicBool = AtomicBool::new(false);
/// `g_pw_start_total`: what the start waits for; -1 before that is decided.
pub static TOTAL: AtomicI32 = AtomicI32::new(-1);

// The thread-local list record being made (`t_sw_h`).
thread_local! {
    static SW_H: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// `sw_on`: learning on, read once from PN_SHADERWATCH.
pub fn on() -> bool {
    let v = ON.load(Relaxed);
    if v < 0 {
        let want = crate::env::get("PN_SHADERWATCH").as_deref() == Some("1");
        ON.compare_exchange(-1, want as i32, SeqCst, SeqCst).ok();
    }
    ON.load(Relaxed) > 0
}

/// This thread's list record, as [`Entry::new`] takes it when it makes one ahead.
pub fn sw_h() -> u64 {
    SW_H.with(|c| c.get())
}

/// Sets it, as `pw_main` does before each record.
pub fn set_sw_h(h: u64) {
    SW_H.with(|c| c.set(h));
}

/// The hot file's name: the list's, with the driver's tag or "system".
#[cfg(all(target_os = "android", not(test)))]
pub fn path() -> String {
    let l = super::cache::live::list();
    if l.is_empty() {
        return String::new();
    }
    let tag = super::cache::live::driver_tag();
    format!("{}.{}.hot", String::from_utf8_lossy(l), tag.unwrap_or_else(|| "system".to_string()))
}

/// `sw_run_add`: a record this run used; `learned`: made while the game ran.
pub fn run_add(h: u64, learned: bool) {
    let n = lock().run.add(h);
    if n {
        DIRTY.store(true, Relaxed);
        if learned {
            LEARNED.fetch_add(1, Relaxed);
        }
    }
}

/// `sw_load_now`: the file of the runs before, once.
#[cfg(all(target_os = "android", not(test)))]
pub fn load_now() {
    let p = path();
    if p.is_empty() || LOADED.swap(true, SeqCst) {
        return;
    }
    let mut old = Vec::new();
    match std::fs::read(&p).ok().filter(|d| !d.is_empty()).map(|d| hot::parse(&d, super::key::layout())) {
        None => pvlog!("Smoother next start: on, {p} none yet (written as this run uses pipelines)"),
        Some(Err(why)) => pvlog!("Smoother next start: on, {p} {why}: not used (this run's replaces it)"),
        Some(Ok((e, lib))) => {
            let ours = super::cache::live::library();
            pvlog!(
                "Smoother next start: on, {p}: {} pipelines of the runs before{}",
                e.len(),
                if lib != 0 && ours != 0 && lib != ours { " (another shader library: what it no longer has is skipped)" } else { "" }
            );
            old = e;
        }
    }
    let mut g = lock();
    g.next = old.len() as u32;
    g.old = old;
}

/// `sw_load`: after the list, learning on from the start.
#[cfg(all(target_os = "android", not(test)))]
pub fn load() {
    if on() {
        load_now();
    }
}

/// `sw_save`: this run's records and the runs before's, when this run added any.
#[cfg(all(target_os = "android", not(test)))]
pub fn save() {
    if !on() {
        DIRTY.store(false, Relaxed);
        return;
    }
    if !DIRTY.swap(false, Relaxed) {
        return;
    }
    let p = path();
    if p.is_empty() {
        return;
    }
    let out = {
        let mut g = lock();
        let m = merged(&g);
        g.next = m.len() as u32;
        hot::file(super::key::layout(), super::cache::live::library(), &m)
    };
    if !super::cache::write_atomic(std::path::Path::new(&p), &out) {
        DIRTY.store(true, SeqCst);
        pvred_once!("Smoother next start: {p} not written");
    }
}

/// What a save writes: this run's records, then the runs before's.
fn merged(g: &Sw) -> Vec<Ent> {
    hot::merge(&g.run, &g.old, (g.run.all().len() + g.old.len()).min(hot::MAX), hot::AGE_MAX)
}

/// Whether there were runs before.
pub fn has_old() -> bool {
    !lock().old.is_empty()
}

/// `sw_order`: of the order `offs` of the loaded records `d`, those the runs before used first, with
/// `only` none of the others, and which they are. Not learning, the order stays as it is.
pub fn first(d: &[u8], offs: Vec<usize>, only: bool) -> (Vec<usize>, Vec<bool>) {
    if !on() || !has_old() {
        let n = offs.len();
        return (offs, vec![false; n]);
    }
    let mut set = hot::Set::default();
    for e in &lock().old {
        set.add(e.h);
    }
    reorder(d, &offs, &set, only)
}

fn reorder(d: &[u8], offs: &[usize], set: &hot::Set, only: bool) -> (Vec<usize>, Vec<bool>) {
    let used: Vec<bool> = offs.iter().map(|&o| super::ahead::at(d, o).is_some_and(|(r, kb)| set.has(r.hash(kb)))).collect();
    let o = hot::order(&used, 0, only);
    (o.order.iter().map(|&i| offs[i as usize]).collect(), o.mark)
}

/// `sw_step`, after each record: the start's count while it waits for the threads, and one of those done.
pub fn step(used: bool) {
    if COUNTING.load(SeqCst) {
        PROCESSED.fetch_add(1, SeqCst);
    }
    if used {
        HOT_DONE.fetch_add(1, SeqCst);
    }
}

/// `sw_wait_hot`: the start waits for those records only; the threads go on with the rest of the list.
#[cfg(all(target_os = "android", not(test)))]
pub fn wait_hot() {
    let t0 = super::builds::now_ns();
    let n = HOT_N.load(SeqCst);
    while HOT_DONE.load(SeqCst) < n && super::list::live::PW_RUNNING.load(SeqCst) > 0 && !SKIP.load(SeqCst) {
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(5000) };
    }
    super::ahead::live::detach();
    // The start's progress is the program preparation's from here.
    COUNTING.store(false, SeqCst);
    WAIT.store(false, SeqCst);
    let done = HOT_DONE.load(SeqCst);
    pvlog!(
        "Smoother next start: {done} of the {n} pipelines the runs before used made before the game starts, in {:.2} s{}{}",
        super::builds::now_ns().wrapping_sub(t0) as f64 / 1e9,
        if SKIP.load(SeqCst) { " (Play anyway)" } else if done < n { " (the threads stopped: memory)" } else { "" },
        if ONLY.load(SeqCst) { "; the rest of the list is not made ahead on this driver" } else { "; the rest of the list follows in the background" }
    );
}

#[cfg(test)]
mod tests {
    use super::super::ahead::{order, List};
    use super::super::list::{Rec, CS};
    use super::*;

    fn cs(k: u64) -> Rec {
        Rec { kind: CS, bad: 0, inst: [0; 2], klen: 0, key: [k, 0, 0, 0, 0] }
    }

    #[test]
    fn what_the_runs_before_used_goes_first() {
        let mut l = List::new();
        (1..=5).for_each(|k| assert!(l.note(&cs(k), &[])));
        let offs = order(l.bytes(), 100);
        let mut set = hot::Set::default();
        set.add(cs(4).hash(&[]));
        set.add(cs(2).hash(&[]));
        set.add(12345); // a record the list no longer has
        let key = |o: &Vec<usize>| o.iter().map(|&o| super::super::ahead::at(l.bytes(), o).unwrap().0.key[0]).collect::<Vec<_>>();
        let (o, m) = reorder(l.bytes(), &offs, &set, false);
        assert_eq!((key(&o), m), (vec![2, 4, 1, 3, 5], vec![true, true, false, false, false]));
        let (o, m) = reorder(l.bytes(), &offs, &set, true);
        assert_eq!((key(&o), m), (vec![2, 4], vec![true, true]));
    }

    #[test]
    fn a_save_keeps_the_runs_before_and_ages_them() {
        let mut g = Sw::new();
        g.old = vec![Ent { h: 11, age: 0, pad: [0; 7] }, Ent { h: 13, age: 7, pad: [0; 7] }, Ent { h: 15, age: 2, pad: [0; 7] }];
        g.run.add(15);
        g.run.add(17);
        let m: Vec<_> = merged(&g).iter().map(|e| (e.h, e.age)).collect();
        assert_eq!(m, [(15, 0), (17, 0), (11, 1), (13, 8)]);
    }
}
