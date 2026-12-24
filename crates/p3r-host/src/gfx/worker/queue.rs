//! The ring the game's threads hand their work to the replay worker (`vka_worker.c`).
//!
//! One FIFO of [`NJOB`] jobs, one mutex and one condition variable both sides use, broadcast after every
//! change. `push` waits while the ring is full, or for a present while one is ahead: the game runs at
//! most one present ahead of the worker. A job is moved out of its slot, but the slot stays counted
//! until the job is done: `push`'s waiting counts on `g_qout` not having moved. The time a push waited for room is
//! counted, for the line every 300 presents.

use crate::gfx::nvn::obj::Tex;
use crate::gfx::worker::sched::{Wsnap, WaitKind, Word};
use crate::gfx::vka::Img;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// The host's monotonic clock in nanoseconds, for the time a push waited.
fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// The ring holds this many jobs (`NJOB`).
pub const NJOB: usize = 256;
/// Presents queued ahead of the worker (`g_frames`, which is always 1).
const FRAMES: u64 = 1;
/// The wait a parked worker wakes from at the latest, while a queue is parked.
const PARK_WAKE: Duration = Duration::from_millis(1);

/// What a job asks the worker to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A submission: its queue, its window origin, the fence reserved for it, the game's frame.
    Sub,
    /// A present: its ticket, the texture, the period, the crop and the pinned window texture.
    Present,
    /// A queue finalized.
    Forget,
    /// `nvnQueueWaitSync` on a fenced sync: the queue's later work waits for that fence's submission.
    Wait,
    /// A program finalized; `serial` holds its address.
    ProgForget,
}

/// One job. The command handles and the sync snapshots are owned by it and go with the submission.
pub struct Job {
    pub kind: Kind,
    pub serial: u64,
    pub fence: u64,
    pub frame: u64,
    pub origin_ll: i32,
    /// The command handles, in order.
    pub h: Vec<*const u8>,
    /// What the syncs of its `WAIT_SYNC` records held when it was submitted.
    pub ws: Vec<Wsnap>,
    /// Its first wait, when no event signal comes before it.
    pub w0done: bool,
    pub w0kind: WaitKind,
    pub w0word: Word,
    pub w0mode: u32,
    pub w0value: u32,
    pub w0fence: u64,
    pub ticket: u64,
    pub t: Tex,
    pub period: f64,
    pub has_crop: bool,
    pub crop: [i32; 4],
    /// The window texture held from the game's present to its copy.
    pub pin: *mut Img,
}

// SAFETY: a job crosses the ring between the game's threads and the worker; the pointers it holds are
// the game's memory and the worker's own, and one job is owned by one side at a time.
unsafe impl Send for Job {}

impl Job {
    pub fn new(kind: Kind) -> Job {
        Job {
            kind,
            serial: 0,
            fence: 0,
            frame: 0,
            origin_ll: 0,
            h: Vec::new(),
            ws: Vec::new(),
            w0done: false,
            w0kind: WaitKind::None,
            w0word: std::ptr::null(),
            w0mode: 0,
            w0value: 0,
            w0fence: 0,
            ticket: 0,
            t: Tex::new(),
            period: 0.0,
            has_crop: false,
            crop: [0; 4],
            pin: std::ptr::null_mut(),
        }
    }
}

struct Ring2 {
    /// The jobs, by `qin % NJOB`; an empty job in a slot whose job was taken.
    q: Vec<Job>,
    qin: u64,
    qout: u64,
    pres_in: u64,
    pres_out: u64,
    /// An event word written on the CPU: a parked worker looks again at once.
    kick: bool,
}

/// The ring, and the time the game spent waiting for room in it.
pub struct Ring {
    mu: Mutex<Ring2>,
    cv: Condvar,
    /// Cumulative: the nanoseconds pushes waited for room.
    room_all: AtomicU64,
}

impl Ring {
    pub fn new() -> Ring {
        let mut q = Vec::with_capacity(NJOB);
        for _ in 0..NJOB {
            q.push(Job::new(Kind::Sub));
        }
        Ring { mu: Mutex::new(Ring2 { q, qin: 0, qout: 0, pres_in: 0, pres_out: 0, kick: false }), cv: Condvar::new(), room_all: AtomicU64::new(0) }
    }

    fn lock(&self) -> MutexGuard<'_, Ring2> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `j`, waiting for room. `room_ns` is where the wait is counted.
    pub fn push(&self, j: Job, room_ns: &AtomicU64) {
        let t0 = now_ns();
        let mut g = self.lock();
        while g.qin - g.qout >= NJOB as u64 || (j.kind == Kind::Present && g.pres_in - g.pres_out >= FRAMES) {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        let w = now_ns().wrapping_sub(t0);
        room_ns.fetch_add(w, Relaxed);
        self.room_all.fetch_add(w, Relaxed);
        let present = j.kind == Kind::Present;
        let at = (g.qin % NJOB as u64) as usize;
        g.q[at] = j;
        g.qin += 1;
        if present {
            g.pres_in += 1;
        }
        self.cv.notify_all();
    }

    /// The next job, waiting for one. `parked` says a queue is parked, so a word may change through a
    /// plain store to mapped pool memory and the wait is woken every millisecond; `None` is a wake with
    /// nothing to replay.
    pub fn take(&self, parked: impl Fn() -> bool) -> Option<Job> {
        let mut g = self.lock();
        loop {
            if g.qout != g.qin {
                let at = (g.qout % NJOB as u64) as usize;
                let j = std::mem::replace(&mut g.q[at], Job::new(Kind::Sub));
                g.kick = false;
                return Some(j);
            }
            if !parked() {
                g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            let kick = g.kick;
            g.kick = false;
            if kick {
                return None;
            }
            // A kick during the wait is answered by this wake.
            let (mut g, _) = self.cv.wait_timeout(g, PARK_WAKE).unwrap_or_else(|e| e.into_inner());
            g.kick = false;
            return None;
        }
    }

    /// A job is done: it leaves the ring, and a push waiting for room looks again.
    pub fn done(&self, present: bool) {
        let mut g = self.lock();
        g.qout += 1;
        if present {
            g.pres_out += 1;
        }
        self.cv.notify_all();
    }

    /// An event word was written on the CPU: a parked worker looks again at once.
    pub fn kick(&self) {
        let mut g = self.lock();
        g.kick = true;
        self.cv.notify_all();
    }

    /// Jobs queued and not yet done.
    pub fn pending(&self) -> u64 {
        let g = self.lock();
        g.qin - g.qout
    }

    /// Presents queued and not yet done.
    pub fn pres_ahead(&self) -> u64 {
        let g = self.lock();
        g.pres_in - g.pres_out
    }

    /// The cumulative nanoseconds pushes waited for room.
    pub fn room_all(&self) -> u64 {
        self.room_all.load(Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring() -> Ring {
        Ring::new()
    }

    fn job(kind: Kind, serial: u64) -> Job {
        let mut j = Job::new(kind);
        j.serial = serial;
        j
    }

    #[test]
    fn a_job_comes_back_in_the_order_it_was_queued() {
        let r = ring();
        let room = AtomicU64::new(0);
        for i in 0..10u64 {
            r.push(job(Kind::Sub, i), &room);
        }
        assert_eq!(r.pending(), 10);
        for i in 0..10u64 {
            assert_eq!(r.take(|| false).unwrap().serial, i);
            r.done(false);
        }
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn a_hundred_thousand_jobs_keep_their_order_and_never_put_two_presents_ahead() {
        let r = ring();
        let room = AtomicU64::new(0);
        let n = 100_000u64;
        let got = std::sync::atomic::AtomicU64::new(0);
        let ahead = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|s| {
            // the game's thread: a present every seventh job
            let p = s.spawn(|| {
                for i in 0..n {
                    let kind = if i % 7 == 0 { Kind::Present } else { Kind::Sub };
                    r.push(job(kind, i), &room);
                    if kind == Kind::Present {
                        got.fetch_add(1, Relaxed);
                    }
                }
            });
            // the worker: takes and does each job, and counts the presents ahead of it
            let w = s.spawn(|| {
                let mut taken = 0u64;
                while taken < n {
                    let Some(j) = r.take(|| false) else { continue };
                    assert_eq!(j.serial, taken, "the order went backwards");
                    taken += 1;
                    if j.kind == Kind::Present {
                        // never more than one present ahead of the worker
                        if r.pres_ahead() > 1 {
                            ahead.fetch_add(1, Relaxed);
                        }
                    }
                    r.done(j.kind == Kind::Present);
                }
            });
            p.join().unwrap();
            w.join().unwrap();
        });
        assert_eq!(got.load(Relaxed), (n + 6) / 7);
        assert_eq!(ahead.load(Relaxed), 0);
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn a_full_ring_waits_for_the_worker_and_a_present_waits_for_its_own() {
        let r = ring();
        let room = AtomicU64::new(0);
        for i in 0..NJOB as u64 {
            r.push(job(Kind::Sub, i), &room);
        }
        std::thread::scope(|s| {
            // full: a push of another job waits, on its own thread
            let h = s.spawn(|| {
                r.push(job(Kind::Sub, 999), &room);
                r.pending()
            });
            std::thread::sleep(Duration::from_millis(20));
            assert_eq!(r.pending(), NJOB as u64);
            // one job leaves: the waiting push goes in
            assert_eq!(r.take(|| false).unwrap().serial, 0);
            r.done(false);
            assert_eq!(h.join().unwrap(), NJOB as u64);
        });
        // and the ring holds one present ahead of the worker, not two
        let r = ring();
        let room = AtomicU64::new(0);
        r.push(job(Kind::Present, 1), &room);
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                r.push(job(Kind::Present, 2), &room);
                r.pending()
            });
            std::thread::sleep(Duration::from_millis(20));
            // the second present is still waiting: one is ahead of the worker
            assert_eq!(r.pending(), 1);
            r.take(|| false).unwrap();
            r.done(true);
            assert_eq!(h.join().unwrap(), 1);
        });
    }

    #[test]
    fn a_job_stays_in_the_ring_until_it_is_done() {
        let r = ring();
        let room = AtomicU64::new(0);
        r.push(job(Kind::Sub, 1), &room);
        r.push(job(Kind::Sub, 2), &room);
        // taken, but not done: the ring still holds two
        let j = r.take(|| false).unwrap();
        assert_eq!(j.serial, 1);
        assert_eq!(r.pending(), 2);
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                r.push(job(Kind::Sub, 3), &room);
            });
            std::thread::sleep(Duration::from_millis(20));
            // the taken job has not left: three are in the ring's count
            assert_eq!(r.pending(), 3);
            r.done(false);
            h.join().unwrap();
        });
        // the job that was taken has left, and the third is in
        assert_eq!(r.pending(), 2);
    }

    #[test]
    fn a_panic_in_a_job_does_not_leave_the_ring_locked() {
        let r = ring();
        let room = AtomicU64::new(0);
        r.push(job(Kind::Sub, 1), &room);
        r.push(job(Kind::Sub, 2), &room);
        r.take(|| false).unwrap();
        r.done(false);
        // the worker's own handling panics while it holds the job: the ring is free again
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                r.push(job(Kind::Sub, 3), &room);
                let j = r.take(|| false).unwrap();
                panic!("the job {} failed", j.serial);
            });
            assert!(h.join().is_err());
        });
        // the job the panicking thread took never left the ring's count
        assert_eq!(r.pending(), 2);
        // and the ring takes and gives again
        r.done(false);
        assert_eq!(r.take(|| false).unwrap().serial, 3);
        r.done(false);
        r.push(job(Kind::Sub, 4), &room);
        assert_eq!(r.take(|| false).unwrap().serial, 4);
    }

    #[test]
    fn a_kick_wakes_a_parked_worker_without_a_job() {
        let r = ring();
        std::thread::scope(|s| {
            // parked, and woken at once by the kick
            let h = s.spawn(|| r.take(|| true));
            std::thread::sleep(Duration::from_millis(10));
            r.kick();
            assert!(h.join().unwrap().is_none());
            // a park with no kick waits its millisecond and comes back empty
            let h = s.spawn(|| r.take(|| true));
            assert!(h.join().unwrap().is_none());
        });
    }

    #[test]
    fn the_room_a_push_waited_is_counted() {
        let r = ring();
        let room = AtomicU64::new(0);
        for i in 0..NJOB as u64 {
            r.push(job(Kind::Sub, i), &room);
        }
        let room2 = AtomicU64::new(0);
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                r.push(job(Kind::Sub, 9), &room2);
                room2.load(Relaxed)
            });
            std::thread::sleep(Duration::from_millis(20));
            r.take(|| false).unwrap();
            r.done(false);
            assert!(h.join().unwrap() > 0);
        });
        assert!(r.room_all() > 0);
    }

    #[test]
    fn a_parked_worker_is_woken_every_millisecond_and_looks_again() {
        let r = ring();
        let room = AtomicU64::new(0);
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                // parked: each wake looks again, and a job that arrives is taken
                for _ in 0..100 {
                    if let Some(j) = r.take(|| true) {
                        r.done(false);
                        return j.serial;
                    }
                }
                0
            });
            std::thread::sleep(Duration::from_millis(30));
            r.push(job(Kind::Sub, 7), &room);
            assert_eq!(h.join().unwrap(), 7);
        });
    }
}
