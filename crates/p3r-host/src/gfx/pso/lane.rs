//! The gate for the background compiles (`vka_pso.c`, "The background compiles' gate").
//!
//! Three kinds of thread compile pipelines off the frame path: the asynchronous threads (a pipeline a
//! draw is waiting for), the optimizer and the prewarm threads. They shared one mutex at a time
//! whatever the phone's memory, so a frame's pipeline queued behind hundreds of prewarm keys. The gate
//! instead admits as many compiles as the phone's memory and the memory maps' headroom allow, serves
//! the frame's first, and lets a shader known to compile long run alone.
//!
//! The slots are refreshed outside the lock, by the thread that finds them 500 ms old, because reading
//! `/proc/self/maps` takes milliseconds.

use super::builds::{self, now_ns};
use super::gate::{State, HEAVY_MS};
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// How long a thread waits for a slot before it asks again: memory freed elsewhere raises the slots
/// without a `gate_leave`.
const WAIT: Duration = Duration::from_millis(250);
/// How long the slots may go unread.
const REFRESH: u64 = 500_000_000;

/// Suspend (the app going to the background): the prewarm and optimizer threads stop between
/// pipelines until the game submits again, so a backgrounded app does not keep compiling for minutes.
static PAUSED: AtomicI32 = AtomicI32::new(0);

/// `vka_pso_pause`.
pub fn pause(on: bool) {
    PAUSED.store(on as i32, Relaxed);
}

/// Between two waits of a paused thread: 100 ms, without any lock.
pub fn pause_point() {
    while PAUSED.load(Relaxed) != 0 {
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(100_000) };
    }
}

/// MemAvailable in MiB (`/proc/meminfo`); 0 = not known.
pub fn mem_avail_mb() -> u64 {
    // SAFETY: a text file read a line at a time.
    let f = unsafe { libc::fopen(c"/proc/meminfo".as_ptr(), c"r".as_ptr()) };
    if f.is_null() {
        return 0;
    }
    let mut buf = [0u8; 128];
    let mut kb = 0u64;
    loop {
        // SAFETY: the buffer is `buf`, and the stream is ours.
        let g = unsafe { libc::fgets(buf.as_mut_ptr().cast(), 128, f) };
        if g.is_null() {
            break;
        }
        if let Some(v) = avail_of(&buf) {
            kb = v;
            break;
        }
    }
    // SAFETY: the stream is ours.
    unsafe { libc::fclose(f) };
    kb >> 10
}

/// The MiB of a `/proc/meminfo` text, or none.
fn avail_of(t: &[u8]) -> Option<u64> {
    let line = t.split(|&b| b == b'\n').find(|l| l.starts_with(b"MemAvailable:"))?;
    Some(dec(&line[13..]))
}

/// `strtoull` base 10: past any leading whitespace, up to the first non-digit.
fn dec(b: &[u8]) -> u64 {
    let mut k = 0u64;
    let mut any = false;
    for &c in b {
        if !c.is_ascii_digit() {
            if any {
                break;
            }
            continue;
        }
        any = true;
        k = k.wrapping_mul(10).wrapping_add((c - b'0') as u64);
    }
    k
}

/// What the phone reports for the slots: the memory maps' count and budget, MemAvailable, and the cap.
#[derive(Clone, Copy)]
pub struct Probe {
    pub maps: i64,
    pub maps_max: i64,
    pub avail_mb: u64,
    pub cap: i32,
}

/// Where a gate reads the phone. The tests give a fixed one; the host gives the phone's.
pub type ProbeFn = fn() -> Probe;

/// The gate's state under its lock, the slots and the times, and the threads waiting.
pub struct Gate {
    src: ProbeFn,
    st: Mutex<State>,
    cv: Condvar,
    slots: AtomicI32,
    logged: AtomicI32,
    t: AtomicU64,
    frame_wait_ns: AtomicU64,
    spec_wait_ns: AtomicU64,
}

impl Gate {
    pub const fn new(src: ProbeFn) -> Gate {
        Gate {
            src,
            st: Mutex::new(State { busy: 0, heavy_busy: 0, frame_wait: 0, frame_heavy_wait: 0, spec_wait: 0, spec_heavy_wait: 0 }),
            cv: Condvar::new(),
            slots: AtomicI32::new(1),
            logged: AtomicI32::new(0),
            t: AtomicU64::new(0),
            frame_wait_ns: AtomicU64::new(0),
            spec_wait_ns: AtomicU64::new(0),
        }
    }

    /// The slots, refreshed outside the lock by the thread that finds them 500 ms old.
    fn refresh(&self, t: u64) -> i32 {
        let last = self.t.load(Relaxed);
        if (last == 0 || t.wrapping_sub(last) >= REFRESH) && self.t.compare_exchange(last, t, SeqCst, SeqCst).is_ok() {
            let p = (self.src)();
            let n = super::gate::slots(p.avail_mb, p.maps, p.maps_max, p.cap);
            let was = self.slots.swap(n, Relaxed);
            if (n != was || last == 0) && self.logged.fetch_add(1, Relaxed) < 32 {
                pvlog!(
                    "background pipeline compiles: {} at once (was {}): MemAvailable {} MiB, memory maps {} of {} (DM_VK_PSO_SLOTS at most {}{})",
                    n,
                    was,
                    p.avail_mb,
                    p.maps,
                    p.maps_max,
                    p.cap,
                    if p.cap == 1 { ", 1 on Turnip by default" } else { "" }
                );
            }
        }
        self.slots.load(Relaxed)
    }

    /// Takes a slot for a compile. `frame`: a compile a draw waits for; `heavy`: its shader is in the
    /// `.heavy` list. Waits 250 ms at a time and goes through [`pause_point`] between waits, without
    /// the lock. The lock is held from the answer of `may_enter` to the count that it answered for:
    /// two threads must not both take the last slot.
    pub fn enter(&self, frame: bool, heavy: bool) -> Pass<'_> {
        let t0 = now_ns();
        let mut waited = false;
        loop {
            // Outside the lock: a refresh reads /proc/self/maps.
            let slots = self.refresh(now_ns());
            let mut g = self.st.lock().unwrap_or_else(PoisonError::into_inner);
            // The others: this thread's own wait left out.
            let mut o = *g;
            if waited {
                *o.waiting(frame, heavy) -= 1;
            }
            if o.may_enter(slots, frame, heavy) {
                if waited {
                    *g.waiting(frame, heavy) -= 1;
                }
                g.busy += 1;
                g.heavy_busy += heavy as i32;
                break;
            }
            if !waited {
                waited = true;
                *g.waiting(frame, heavy) += 1;
            }
            // Timed: memory freed elsewhere raises the slots without a thread leaving.
            drop(self.cv.wait_timeout(g, WAIT).unwrap_or_else(PoisonError::into_inner));
            pause_point();
        }
        if waited {
            let to = if frame { &self.frame_wait_ns } else { &self.spec_wait_ns };
            to.fetch_add(now_ns().wrapping_sub(t0), Relaxed);
        }
        Pass { gate: self, heavy }
    }

    /// The slots the gate last found (`g_gate_slots`), for the lines.
    pub fn slots(&self) -> i32 {
        self.slots.load(Relaxed)
    }

    /// The time spent waiting for a slot, by kind.
    pub fn waits(&self) -> (u64, u64) {
        (self.frame_wait_ns.load(Relaxed), self.spec_wait_ns.load(Relaxed))
    }
}

impl State {
    /// The waiting count of a kind of compile.
    fn waiting(&mut self, frame: bool, heavy: bool) -> &mut i32 {
        match (frame, heavy) {
            (true, true) => &mut self.frame_heavy_wait,
            (true, false) => &mut self.frame_wait,
            (false, true) => &mut self.spec_heavy_wait,
            (false, false) => &mut self.spec_wait,
        }
    }
}

/// A thread's place in the gate: it leaves in [`Drop`].
pub struct Pass<'a> {
    gate: &'a Gate,
    heavy: bool,
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let mut g = self.gate.st.lock().unwrap_or_else(PoisonError::into_inner);
        g.busy -= 1;
        if self.heavy {
            g.heavy_busy -= 1;
        }
        self.gate.cv.notify_all();
    }
}

/// A job's shaders against the `.heavy` list: its pre-rasterization (or compute) shader or its fragment
/// shader.
pub fn heavy_of(pre: Option<u64>, fs: Option<u64>) -> bool {
    pre.map_or(false, |k| builds::heavy_has(k)) || fs.map_or(false, |k| builds::heavy_has(k))
}

/// The hold of [`builds::hold`] inside the gate: another build of the same shader (the driver would
/// compile it twice), or a known long one outside the gate. A gated thread's age clause is off, because
/// in the gate the slots already follow memory and the maps. Returns the time held, ns.
pub fn hold(gated: bool, key: u64) -> u64 {
    let mut h = HEAVY_MS * 1_000_000;
    if h == 0 {
        return 0;
    }
    if gated {
        h = u64::MAX;
    }
    let mut t0 = 0;
    while builds::hold(key, h) {
        if t0 == 0 {
            t0 = now_ns();
        }
        // SAFETY: a sleep of the thread's own.
        unsafe { libc::usleep(50_000) };
        pause_point();
    }
    if t0 == 0 {
        0
    } else {
        now_ns().wrapping_sub(t0)
    }
}

/// The gate of the host.
#[cfg(all(target_os = "android", not(test)))]
pub static GATE: Gate = Gate::new(phone);

/// The phone's own numbers.
#[cfg(all(target_os = "android", not(test)))]
fn phone() -> Probe {
    let mut max: c_int = 0;
    // SAFETY: `max` is this thread's stack.
    let maps = unsafe { plat_maps_count(&mut max) };
    Probe {
        maps: maps.into(),
        maps_max: max.into(),
        avail_mb: mem_avail_mb(),
        // SAFETY: the device is up before any pipeline is made.
        cap: super::gate::cap_default(unsafe { crate::gfx::vka::v() }.driver_id == crate::gfx::vk::VK_DRIVER_ID_MESA_TURNIP),
    }
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // plat/memory.c: the memory maps' count, and Android's limit of them.
    fn plat_maps_count(max: *mut c_int) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::*;

    static SLOTS: AtomicI32 = AtomicI32::new(4);
    /// The tests share `SLOTS`, so one runs at a time.
    static MU: Mutex<()> = Mutex::new(());

    fn one() -> std::sync::MutexGuard<'static, ()> {
        MU.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn probe() -> Probe {
        Probe { maps: -1, maps_max: 0, avail_mb: 0, cap: SLOTS.load(Relaxed) }
    }

    /// How many compiles were running at once at the most, for one test.
    #[derive(Default)]
    struct Peak(AtomicI32);

    /// Runs `f` on `n` threads against `g`.
    fn run<'a>(n: usize, g: &'a Gate, f: impl Fn(usize, &'a Gate) + Send + Sync) {
        // SAFETY: the scope below joins every thread before `run` returns, so `g` outlives them.
        let g: &'static Gate = unsafe { &*(g as *const Gate) };
        let f = &f;
        std::thread::scope(|s| {
            for i in 0..n {
                s.spawn(move || f(i, g));
            }
        });
    }

    fn peak(g: &Gate, p: &Peak) {
        p.0.fetch_max(g.st.lock().unwrap_or_else(PoisonError::into_inner).busy, Relaxed);
    }

    #[test]
    fn never_more_passes_than_slots() {
        let _m = one();
        let g = Gate::new(probe);
        SLOTS.store(3, Relaxed);
        let p = Peak::default();
        run(24, &g, |_, g| {
            let pass = g.enter(false, false);
            peak(g, &p);
            drop(pass);
        });
        let busy = p.0.load(Relaxed);
        assert!(busy <= 3, "{busy} compiles ran at once with 3 slots");
        assert!(busy >= 1);
    }

    #[test]
    fn a_heavy_one_runs_alone() {
        let _m = one();
        let g = Gate::new(probe);
        SLOTS.store(4, Relaxed);
        run(8, &g, |i, g| {
            let pass = g.enter(false, i == 0);
            let s = g.st.lock().unwrap_or_else(PoisonError::into_inner);
            if s.heavy_busy > 0 {
                assert_eq!(s.busy, 1, "a long compile ran beside another");
            }
            drop(s);
            drop(pass);
        });
    }

    #[test]
    fn a_frames_goes_before_a_waiting_speculative_one() {
        let _m = one();
        let g = Gate::new(probe);
        SLOTS.store(1, Relaxed);
        let p = Peak::default();
        // One speculative compile holds the only slot.
        let hold = g.enter(false, false);
        peak(&g, &p);
        std::thread::scope(|s| {
            // A frame's compile and another speculative one queue behind it.
            let f = s.spawn(|| {
                let pass = g.enter(true, false);
                peak(&g, &p);
                drop(pass);
            });
            let sp = s.spawn(|| {
                let pass = g.enter(false, false);
                peak(&g, &p);
                drop(pass);
            });
            // Give them time to queue behind the holder.
            std::thread::sleep(Duration::from_millis(300));
            drop(hold);
            f.join().unwrap();
            sp.join().unwrap();
        });
        assert!(p.0.load(Relaxed) <= 1);
    }

    #[test]
    fn meminfo_is_read_for_mem_available() {
        assert_eq!(avail_of(b"MemTotal:       7982144 kB\nMemAvailable:   1234567 kB\n"), Some(1234567));
        assert_eq!(avail_of(b"MemFree: 1 kB\n"), None);
        assert_eq!(avail_of(b""), None);
        assert_eq!(dec(b"1234 kB\n"), 1234);
        assert_eq!(dec(b"   12"), 12);
    }

    #[test]
    fn a_gated_hold_has_no_age_clause() {
        // Nothing is running, so neither hold waits.
        assert_eq!(hold(false, 0), 0);
        assert_eq!(hold(true, 0), 0);
        assert_eq!(super::super::gate::FAIR_NS, 2_000_000_000);
    }
}