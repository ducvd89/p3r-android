//! The long-frame line's attribution: a sampler thread (`dm-lfthreads`) that reads every thread's run
//! time into a ring, and the requests a long frame posts into it.
//!
//! The presenting thread never scans `/proc` itself. A frame of at least 100 ms posts a request at its
//! end; the sampler takes a fresh reading and names the 3 threads that ran most since the newest reading
//! older than the frame's start. The line is printed 8 frames later, by when the answer is in.
//!
//! The lock is not held while `/proc` is read or while the busiest are named, as in the C: [`poll`]
//! gives the work and the base reading, the thread does both outside, and [`Sampler::finish`] puts the
//! answer back. A request a newer frame has replaced meanwhile is not answered.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::files::{Disk, comm, run_ns};
use super::lines::busiest;

/// At most this many threads are read into one snapshot.
pub const MAX: usize = 192;
/// Readings kept.
pub const RING: usize = 16;
/// Requests kept, one per frame number modulo it.
pub const REQ: usize = 16;
/// A reading every this many ms.
pub const PERIOD_MS: u64 = 1000;
/// A frame of at least this long posts a request.
pub const LONG_NS: u64 = 100_000_000;

/// One reading: when it was taken and each thread's run time in ns.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Entry {
    pub tid: i32,
    pub ns: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Snap {
    pub t: u64,
    pub n: usize,
    pub e: [Entry; MAX],
}

impl Default for Snap {
    fn default() -> Snap {
        Snap { t: 0, n: 0, e: [Entry { tid: 0, ns: 0 }; MAX] }
    }
}

/// A long frame's request.
#[derive(Clone)]
pub struct Req {
    pub f: u64,
    /// The frame's start: the newest reading at or before it is the base.
    pub since: u64,
    /// 1 asked, 2 answered.
    pub state: u8,
    pub s: String,
}

const ASKED: u8 = 1;
const ANSWERED: u8 = 2;

/// What [`Sampler::poll`] found to do.
#[derive(Clone, Copy, Debug)]
pub struct Job {
    /// The request's slot.
    pub i: usize,
    /// The frame number it was posted for, to see whether a newer one replaced it.
    pub f: u64,
    /// The base reading, when one is old enough.
    pub base: Option<Snap>,
}

pub struct Sampler {
    ring: [Snap; RING],
    /// Readings taken, ever: the ring's slot is `n % RING`.
    n: u32,
    req: [Req; REQ],
    /// The next reading is due at this time; 0: due now.
    next: u64,
}

impl Sampler {
    /// Const: the ring is 48 KB, more than a game thread's stack should take.
    pub const fn new() -> Sampler {
        Sampler {
            ring: [Snap { t: 0, n: 0, e: [Entry { tid: 0, ns: 0 }; MAX] }; RING],
            n: 0,
            req: [const { Req { f: 0, since: 0, state: 0, s: String::new() } }; REQ],
            next: 0,
        }
    }

    /// A long frame of number `f` that started at `since` asks to be named.
    pub fn ask(&mut self, f: u64, since: u64) {
        let q = &mut self.req[(f as usize) % REQ];
        q.f = f;
        q.since = since;
        q.state = ASKED;
        q.s.clear();
    }

    /// The answer to frame `f`'s request, when it is this frame's and answered.
    pub fn answer(&self, f: u64) -> Option<&str> {
        let q = &self.req[(f as usize) % REQ];
        (q.f == f && q.state == ANSWERED && !q.s.is_empty()).then_some(q.s.as_str())
    }

    /// True when frame `f`'s request is still unanswered.
    pub fn pending(&self, f: u64) -> bool {
        let q = &self.req[(f as usize) % REQ];
        q.f == f && q.state == ASKED
    }

    /// The newest reading at or before `since`, for the base of a delta.
    fn base(&self, since: u64) -> Option<Snap> {
        (0..RING.min(self.n as usize))
            .map(|k| self.ring[(self.n as usize).wrapping_sub(k + 1) % RING])
            .find(|s| s.t <= since)
    }

    /// What to do now: read, or wait until `t`.
    pub fn poll(&mut self, now: u64) -> Result<Job, u64> {
        let q = self.req.iter().position(|r| r.state == ASKED);
        if let Some(q) = q {
            return Ok(Job { i: q, f: self.req[q].f, base: self.base(self.req[q].since) });
        }
        if now < self.next {
            return Err(self.next);
        }
        Ok(Job { i: usize::MAX, f: 0, base: None })
    }

    /// Puts a reading and its answer back. `text` is the busiest line, empty when there was nothing to
    /// name.
    pub fn finish(&mut self, job: Job, snap: Option<Snap>, text: String, clock: &mut dyn FnMut() -> u64) {
        if job.i != usize::MAX {
            // a newer frame took the slot meanwhile: the answer is not this frame's
            if self.req[job.i].f == job.f && self.req[job.i].state == ASKED {
                self.req[job.i].s = text;
                self.req[job.i].state = ANSWERED;
            }
        }
        if let Some(snap) = snap {
            self.ring[(self.n as usize) % RING] = snap;
            self.n = self.n.wrapping_add(1);
            self.next = clock() + PERIOD_MS * 1_000_000;
        }
    }
}

/// The sampler's state and the thread that serves it.
static M: Mutex<Sampler> = Mutex::new(Sampler::new());
static CV: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, Sampler> {
    M.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host's monotonic clock in nanoseconds, as the C's `clock_gettime(CLOCK_MONOTONIC)`.
pub fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// A frame of at least 100 ms posts a request; the sampler answers it.
pub fn ask(f: u64, since: u64) {
    let mut g = lock();
    g.ask(f, since);
    CV.notify_one();
}

/// The answer to frame `f`'s request, when it is answered.
pub fn answer(f: u64) -> Option<String> {
    lock().answer(f).map(str::to_owned)
}

/// True when frame `f`'s request is still unanswered.
pub fn pending(f: u64) -> bool {
    lock().pending(f)
}

/// The clock ticks per second, as the C's `sysconf(_SC_CLK_TCK)`: 100 where it says nothing.
fn clk_tck() -> u64 {
    // SAFETY: libc's sysconf.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz > 0 {
        hz as u64
    } else {
        100
    }
}

/// Every thread of this process, up to [`MAX`], with its run time.
fn read_all() -> Option<Snap> {
    // SAFETY: a NUL-terminated path; the directory is closed below.
    let d = unsafe { libc::opendir(b"/proc/self/task\0".as_ptr().cast()) };
    if d.is_null() {
        return None;
    }
    let mut out = Snap::default();
    out.t = now_ns();
    let hz = clk_tck();
    let disk = Disk::new();
    // SAFETY: the directory is open; each entry's name is NUL-terminated.
    unsafe {
        while out.n < MAX {
            let de = libc::readdir(d);
            if de.is_null() {
                break;
            }
            let name = std::ffi::CStr::from_ptr((*de).d_name.as_ptr());
            if let Ok(t) = name.to_str() {
                if let Ok(tid) = t.parse::<i32>() {
                    if tid > 0 {
                        if let Some(ns) = run_ns(&disk, tid, hz) {
                            out.e[out.n] = Entry { tid, ns };
                            out.n += 1;
                        }
                    }
                }
            }
        }
        libc::closedir(d);
    }
    Some(out)
}

/// The sampler thread: it serves requests and takes readings until the process ends.
fn main_loop() {
    let mut g = lock();
    loop {
        let now = now_ns();
        let job = match g.poll(now) {
            Ok(j) => j,
            Err(until) => {
                // the C waits on CLOCK_REALTIME; a duration is the same wait
                let wait = std::time::Duration::from_nanos(until.saturating_sub(now_ns()));
                g = CV.wait_timeout(g, wait).unwrap_or_else(|e| e.into_inner()).0;
                continue;
            }
        };
        // the lock is not held while /proc is read
        drop(g);
        let snap = read_all();
        let text = match (&job.base, snap.as_ref()) {
            (Some(base), Some(now)) => {
                let d = Disk::new();
                busiest(base, now, &|tid| comm(&d, tid))
            }
            _ => String::new(),
        };
        g = lock();
        g.finish(job, snap, text, &mut now_ns);
    }
}

/// Starts the sampler, once. False when the thread could not be made.
pub fn start() -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let mut ok = false;
    ONCE.call_once(|| ok = std::thread::Builder::new().name("dm-lfthreads".into()).spawn(main_loop).is_ok());
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(t: u64, e: &[(i32, u64)]) -> Snap {
        let mut s = Snap::default();
        s.t = t;
        s.n = e.len();
        for (i, &(tid, ns)) in e.iter().enumerate() {
            s.e[i] = Entry { tid, ns };
        }
        s
    }

    /// One pass of the sampler with a stand-in reader and clock.
    fn pass(s: &mut Sampler, snaps: &mut std::collections::VecDeque<Snap>, now: u64) -> Result<Job, u64> {
        let job = s.poll(now)?;
        let snap = snaps.pop_front();
        let text = match (&job.base, snap.as_ref()) {
            (Some(base), Some(now)) => busiest(base, now, &|t: i32| t.to_string()),
            _ => String::new(),
        };
        s.finish(job, snap, text, &mut || now);
        Ok(job)
    }

    #[test]
    fn a_request_is_answered() {
        let ms = 1_000_000; // ns in a ms
        let mut s = Sampler::new();
        let mut snaps: std::collections::VecDeque<_> = [snap(500 * ms, &[(1, 100 * ms)]), snap(2000 * ms, &[(1, 600 * ms)])].into();
        // a reading first, so the request has a base to measure from
        pass(&mut s, &mut snaps, 0).unwrap();
        s.ask(100, 1000 * ms);
        let job = pass(&mut s, &mut snaps, PERIOD_MS * 1_200_000).unwrap();
        assert_eq!(job.base.map(|b| b.t), Some(500 * ms));
        assert_eq!(s.answer(100), Some("busiest threads over 1500 ms: '1' 500"));
        assert!(!s.pending(100));
    }

    #[test]
    fn a_request_before_any_reading_is_answered_empty() {
        let mut s = Sampler::new();
        s.ask(100, 0);
        let mut snaps: std::collections::VecDeque<_> = [snap(2000, &[(1, 600)])].into();
        let job = pass(&mut s, &mut snaps, 0).unwrap();
        assert_eq!(job.base, None);
        // answered, but with nothing in it: the line says nothing
        assert_eq!(s.answer(100), None);
        assert!(!s.pending(100));
    }

    #[test]
    fn no_reading_old_enough_names_nothing() {
        let mut s = Sampler::new();
        s.ask(100, 5000);
        let mut snaps: std::collections::VecDeque<_> = [snap(2000, &[(1, 600)])].into();
        let job = pass(&mut s, &mut snaps, 0).unwrap();
        assert_eq!(job.base, None);
        assert_eq!(s.answer(100), None);
        assert!(!s.pending(100));
    }

    #[test]
    fn a_request_a_newer_frame_replaced_is_not_answered() {
        let mut s = Sampler::new();
        s.ask(100, 0);
        let job = s.poll(0).unwrap();
        // a newer frame takes the same slot while the reading is being taken
        s.ask(116, 0);
        s.finish(job, Some(snap(2000, &[(1, 600)])), "x".into(), &mut || 0);
        assert_eq!(s.answer(100), None);
        assert_eq!(s.answer(116), None);
        assert!(s.pending(116));
    }

    #[test]
    fn a_reading_is_taken_when_it_is_due_and_not_before() {
        let mut s = Sampler::new();
        let mut snaps: std::collections::VecDeque<_> = [snap(10, &[]), snap(20, &[])].into();
        // nothing asked: the first reading is due at once
        pass(&mut s, &mut snaps, 0).unwrap();
        assert_eq!(s.next, PERIOD_MS * 1_000_000);
        // not yet due: wait
        assert_eq!(s.poll(1000).unwrap_err(), PERIOD_MS * 1_000_000);
        assert_eq!(s.n, 1);
        pass(&mut s, &mut snaps, PERIOD_MS * 1_200_000).unwrap();
        assert_eq!(s.n, 2);
    }

    #[test]
    fn a_reading_that_fails_is_not_kept() {
        let mut s = Sampler::new();
        let mut snaps: std::collections::VecDeque<_> = [].into();
        pass(&mut s, &mut snaps, 0).unwrap();
        assert_eq!(s.n, 0);
        assert_eq!(s.next, 0); // no reading: the next one is due at once
    }

    #[test]
    fn the_ring_keeps_sixteen() {
        let mut s = Sampler::new();
        let mut now = 0;
        for i in 0..20u64 {
            let mut snaps: std::collections::VecDeque<_> = [snap(i, &[])].into();
            now += PERIOD_MS * 1_200_000; // past the time the reading sets
            pass(&mut s, &mut snaps, now).unwrap();
        }
        assert_eq!(s.n, 20);
        // only the last sixteen are there, so a base before the fourteenth is none
        assert_eq!(s.base(19).map(|s| s.t), Some(19));
        assert_eq!(s.base(3), None);
        assert_eq!(s.base(4).map(|s| s.t), Some(4));
    }
}