//! The present queue (`vka_present.c`): the ticket the game's present reserves, the frame the replay
//! fills when every submission before it has gone to the queue, the ring of eight that holds them, and
//! the window the launcher hands over.
//!
//! One mutex and one condition variable guard all of it, and every change broadcasts: the game's thread
//! waits for a free slot, the present thread for work, and the launcher's for the present thread to
//! acknowledge a window it took away. The ring of 512 shown times is here too, so that a ticket's time
//! outlives the ticket.

use crate::gfx::nvn::obj::Tex;
use crate::gfx::vk::ANativeWindow;
use crate::gfx::vka::Img;
use crate::{vlog, vred};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Tickets in flight.
pub const PQ: usize = 8;
/// Presented times kept, by ticket.
pub const PRING: usize = 512;
/// How long the launcher waits for the present thread to acknowledge a window it took away.
const ACK_WAIT: Duration = Duration::from_secs(2);

/// One reserved present. `src`, `hold` and `pin` are the frame generation's and the game's hold.
#[derive(Clone, Copy)]
pub struct Item {
    pub t: Tex,
    pub period: f64,
    pub crop: [i32; 4],
    pub has_crop: bool,
    pub ticket: u64,
    pub fence: u64,
    pub src: *mut Img,
    pub hold: f64,
    pub pin: *mut Img,
}

/// One presented time, by ticket.
#[derive(Clone, Copy)]
struct PresNote {
    n: u64,
    t: f64,
}

/// What the present thread has to do: a window to take, or a filled ticket to present.
pub enum Work {
    /// The launcher's window and the generation it was set at, to acknowledge after the swapchain.
    Window(*mut ANativeWindow, u64),
    /// A filled ticket, and the ns the thread waited for work before it.
    Frame(Item, u64),
}

/// The queue's state, under [`Queue::mu`].
pub struct State {
    pq: [Item; PQ],
    /// Tickets reserved, taken by the present thread, shown; filled.
    reserved: u64,
    read: u64,
    done: u64,
    fill: u64,
    /// The window the launcher set, not yet taken; its generation and the last acknowledged one.
    win_new: *mut ANativeWindow,
    win_gen: u64,
    win_ack: u64,
    thread_up: bool,
    pres: [PresNote; PRING],
}

/// The present queue.
pub struct Queue {
    mu: Mutex<State>,
    cv: Condvar,
}

// SAFETY: the window and image pointers are only touched under `mu`, by the game's thread, the replay's
// and the present thread.
unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            mu: Mutex::new(State {
                pq: std::array::from_fn(|_| Item {
                    // SAFETY: a `tex_t` is all zeros before the game fills it, and every field is read
                    // only after a fill wrote it.
                    t: unsafe { std::mem::zeroed() },
                    period: 0.0,
                    crop: [0; 4],
                    has_crop: false,
                    ticket: 0,
                    fence: 0,
                    src: std::ptr::null_mut(),
                    hold: 0.0,
                    pin: std::ptr::null_mut(),
                }),
                reserved: 0,
                read: 0,
                done: 0,
                fill: 0,
                win_new: std::ptr::null_mut(),
                win_gen: 0,
                win_ack: 0,
                thread_up: false,
                pres: [PresNote { n: 0, t: 0.0 }; PRING],
            }),
            cv: Condvar::new(),
        }
    }
}

/// The `now` clock in ns, for the ns a take waited. Off Android and in a test there is no host clock.
#[cfg(all(target_os = "android", not(test)))]
pub(crate) fn now_ns() -> u64 {
    crate::clock::now_ns()
}

/// The monotonic clock in ns: the same clock the host's `now_ns` reads on Android.
#[cfg(not(all(target_os = "android", not(test))))]
pub(crate) fn now_ns() -> u64 {
    use std::time::UNIX_EPOCH;
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `vka_present_reserve`: the game's thread. Without the present thread the ticket is counted as
    /// done at once and its time is noted as -1.
    pub fn reserve(&self) -> u64 {
        let mut s = self.lock();
        if !s.thread_up {
            s.reserved += 1;
            let tk = s.reserved;
            s.read = tk;
            s.done = tk;
            s.fill = tk;
            let i = (tk as usize) % PRING;
            s.pres[i].n = tk;
            s.pres[i].t = -1.0;
            return tk;
        }
        while s.reserved.wrapping_sub(s.read) >= PQ as u64 {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s.reserved += 1;
        s.reserved
    }

    /// `vka_present_fill`: the replay's thread, once every submission before this one has gone to the
    /// queue. A ticket already filled, or one reserved without the thread, drops the pin — after the
    /// lock is let go, so the texture's own lock is not taken under this one.
    pub fn fill(&self, tk: u64, t: &Tex, period: f64, crop: Option<&[i32; 4]>, pin: *mut Img, f: &dyn Fences) {
        let stale = {
            let mut s = self.lock();
            if !s.thread_up || tk <= s.fill {
                true
            } else {
                let it = &mut s.pq[((tk - 1) as usize) % PQ];
                it.t = *t;
                it.period = period;
                it.has_crop = crop.is_some();
                if let Some(c) = crop {
                    it.crop = *c;
                }
                // The last submission handed to the queue, not the last fence reserved: a submission
                // another thread is still recording would be queued after this copy, which then waits
                // for it forever (a wait-before-signal on one queue).
                it.ticket = tk;
                it.fence = f.queued();
                it.src = std::ptr::null_mut();
                it.hold = 0.0;
                it.pin = pin;
                let res = f.last();
                if res > it.fence && !f.worker_on() {
                    static N: AtomicU64 = AtomicU64::new(0);
                    let k = N.fetch_add(1, Relaxed) + 1;
                    if k <= 3 || k & (k - 1) == 0 {
                        vlog!(
                            "present ticket {} came while fence {} was still being recorded ({} queued): the present waits for {} ({} such presents)",
                            tk,
                            res,
                            it.fence,
                            it.fence,
                            k
                        );
                    }
                }
                s.fill = tk;
                self.cv.notify_all();
                false
            }
        };
        if stale {
            f.drop_pin(pin);
        }
    }

    /// `mtl_present_wait`: until that present has been handed to the queue.
    pub fn wait(&self, tk: u64) {
        let mut s = self.lock();
        while s.done < tk {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// `mtl_present_flush`: every ticket reserved so far.
    pub fn flush(&self) {
        let h = self.lock().reserved;
        self.wait(h);
    }

    /// `mtl_present_progress`: the tickets reserved and shown.
    pub fn progress(&self) -> (u64, u64) {
        let s = self.lock();
        (s.reserved, s.done)
    }

    /// The present thread's take: the lock is taken once, the thread waits while there is neither a
    /// window nor a filled ticket, the window is looked at first, and the lock is let go when this
    /// returns. The ns waited for are the ticket's.
    pub fn take(&self) -> Work {
        let mut s = self.lock();
        let t0 = now_ns();
        while s.win_ack == s.win_gen && s.read == s.fill {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        let waited = now_ns().wrapping_sub(t0);
        if s.win_ack != s.win_gen {
            let (w, generation) = (s.win_new, s.win_gen);
            s.win_new = std::ptr::null_mut();
            return Work::Window(w, generation);
        }
        let it = s.pq[(s.read as usize) % PQ];
        s.read += 1;
        Work::Frame(it, waited)
    }

    /// The generation the launcher's last [`Queue::set_window`] made.
    pub fn generation(&self) -> u64 {
        self.lock().win_gen
    }

    /// Whether a window is waiting to be taken.
    pub fn window_taken(&self) -> bool {
        self.lock().win_new.is_null()
    }

    /// The present thread is up: from now on a ticket is waited for.
    pub fn thread_up(&self) {
        self.lock().thread_up = true;
    }

    /// The generation the present thread read, acknowledged.
    pub fn ack_window(&self, generation: u64) {
        let mut s = self.lock();
        s.win_ack = generation;
        self.cv.notify_all();
    }

    /// From the app's threads. The window is acquired before the lock and the old
    /// one released under it; a window going away waits at most two seconds for the acknowledgment.
    pub fn set_window(&self, w: *mut ANativeWindow, mut acquire: impl FnMut(*mut ANativeWindow), mut release: impl FnMut(*mut ANativeWindow)) {
        if !w.is_null() {
            acquire(w);
        }
        let mut s = self.lock();
        if !s.win_new.is_null() {
            release(s.win_new); // never taken by the present thread
        }
        s.win_new = w;
        s.win_gen = s.win_gen.wrapping_add(1);
        let generation = s.win_gen;
        self.cv.notify_all();
        if w.is_null() && s.thread_up {
            // surfaceDestroyed: the swapchain must be gone before the launcher returns
            let until = Instant::now() + ACK_WAIT;
            while s.win_ack < generation {
                match self.cv.wait_timeout(s, until.saturating_duration_since(Instant::now())) {
                    Ok((g, tv)) if tv.timed_out() => {
                        s = g;
                        vred!("the present thread did not let the window go within 2 s");
                        break;
                    }
                    Ok((g, _)) => s = g,
                    Err(e) => {
                        let (g, _) = e.into_inner();
                        s = g;
                        break;
                    }
                }
            }
        }
        drop(s);
        vlog!("window {:?}{}", w, if w.is_null() { " (none: presents are dropped)" } else { "" });
    }

    /// A ticket is shown: the highest ticket shown, and a wake for [`Queue::wait`].
    pub fn shown(&self, tk: u64) {
        let mut s = self.lock();
        if tk > s.done {
            s.done = tk;
        }
        self.cv.notify_all();
    }

    /// A presented time, by ticket; 0 unless the ring's entry is that ticket.
    pub fn presented_time(&self, n: u64) -> f64 {
        let s = self.lock();
        let i = (n as usize) % PRING;
        if s.pres[i].n == n {
            s.pres[i].t
        } else {
            0.0
        }
    }

    /// `pres_note`: a ticket's time on the `now` clock in seconds. Ticket 0 is not kept.
    pub fn note(&self, n: u64, t: f64) {
        if n == 0 {
            return;
        }
        let mut s = self.lock();
        let i = (n as usize) % PRING;
        s.pres[i].n = n;
        s.pres[i].t = t;
    }

    /// `mtl_acquire_fence`: the fence of the commits that drew the image when it was last presented.
    pub fn acquire_fence(presented: u64) -> u64 {
        presented
    }
}

/// The fences [`Queue::fill`] reads: the last one handed to the queue and the last one reserved, and
/// the drop of a pin the fill did not take.
pub trait Fences {
    fn queued(&self) -> u64;
    fn last(&self) -> u64;
    fn worker_on(&self) -> bool;
    fn drop_pin(&self, im: *mut Img);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::Tex;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// The fences a test hands to [`Queue::fill`].
    struct F(AtomicU64, AtomicU64, AtomicBool, AtomicUsize);

    impl Fences for F {
        fn queued(&self) -> u64 {
            self.0.load(Relaxed)
        }
        fn last(&self) -> u64 {
            self.1.load(Relaxed)
        }
        fn worker_on(&self) -> bool {
            self.2.load(Relaxed)
        }
        fn drop_pin(&self, _im: *mut Img) {
            self.3.fetch_add(1, Relaxed);
        }
    }

    fn fences() -> F {
        F(AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false), AtomicUsize::new(0))
    }

    fn tex() -> Tex {
        // SAFETY: a tex_t is all zeros before the game fills it.
        unsafe { std::mem::zeroed() }
    }

    #[test]
    fn without_the_thread_a_ticket_is_done_at_once() {
        let q = Queue::default();
        let f = fences();
        let tk = q.reserve();
        assert_eq!(tk, 1);
        // counted as shown and filled at once, and its time is -1
        assert_eq!(q.progress(), (1, 1));
        assert_eq!(q.presented_time(1), -1.0);
        // a fill of it drops the pin and changes nothing
        let pin = std::ptr::NonNull::dangling().as_ptr();
        q.fill(tk, &tex(), 1.0 / 60.0, None, pin, &f);
        assert_eq!(f.3.load(Relaxed), 1, "the pin is dropped after the lock is let go");
        assert_eq!(q.progress(), (1, 1));
        // and the ring holds nothing for the present thread to take
        assert!(q.window_taken(), "no window is waiting either");
    }

    #[test]
    fn the_ring_holds_eight_and_wakes_the_reserver() {
        let q = Queue::default();
        q.thread_up();
        let f = F(AtomicU64::new(7), AtomicU64::new(9), AtomicBool::new(true), AtomicUsize::new(0));
        for i in 1..=8u64 {
            assert_eq!(q.reserve(), i);
        }
        // full: a ninth reserve waits for the present thread to take one
        let done = AtomicUsize::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                q.reserve();
                done.store(1, Relaxed);
            });
            let mut waited = false;
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(5));
                if done.load(Relaxed) == 1 {
                    waited = true;
                    break;
                }
            }
            assert!(!waited, "the ring is full");
            // filling the first and taking it lets the ninth through
            q.fill(1, &tex(), 1.0 / 60.0, None, std::ptr::null_mut(), &f);
            let Work::Frame(it, _) = q.take() else { panic!("the filled ticket") };
            assert_eq!(it.ticket, 1);
            assert_eq!(it.fence, 7, "the last fence handed to the queue, not the last reserved");
            q.shown(1);
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(5));
                if done.load(Relaxed) == 1 {
                    break;
                }
            }
        });
        assert_eq!(done.load(Relaxed), 1, "the ninth reserve went through");
        assert_eq!(q.progress(), (9, 1));
    }

    #[test]
    fn a_fill_of_a_ticket_already_filled_is_dropped() {
        let q = Queue::default();
        q.thread_up();
        let f = F(AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(true), AtomicUsize::new(0));
        let tk = q.reserve();
        q.fill(tk, &tex(), 1.0 / 60.0, None, std::ptr::null_mut(), &f);
        // a second fill of the same ticket changes nothing and takes no ticket
        q.fill(tk, &tex(), 1.0 / 30.0, None, std::ptr::NonNull::dangling().as_ptr(), &f);
        assert_eq!(f.3.load(Relaxed), 1, "the second fill's pin is dropped");
        let Work::Frame(it, _) = q.take() else { panic!("the filled ticket") };
        assert_eq!(it.ticket, tk);
        assert_eq!(it.period, 1.0 / 60.0, "the first fill's period");
    }

    #[test]
    fn the_fifty_one_two_ring_keeps_a_ticket_and_forgets_the_rest() {
        let q = Queue::default();
        q.note(1, 1.5);
        q.note(0, 9.0); // ticket 0 is not kept
        assert_eq!(q.presented_time(0), 0.0);
        assert_eq!(q.presented_time(1), 1.5);
        // the same slot again: the newest wins, and the old ticket is no longer answerable
        q.note(1 + PRING as u64, 2.5);
        assert_eq!(q.presented_time(1), 0.0, "the entry is another ticket now");
        assert_eq!(q.presented_time(1 + PRING as u64), 2.5);
        // a ticket never noted is 0
        assert_eq!(q.presented_time(2), 0.0);
    }

    #[test]
    fn a_window_change_wakes_the_present_thread_and_is_acknowledged() {
        let q = Queue::default();
        q.thread_up();
        let w = std::ptr::NonNull::dangling().as_ptr();
        let acquired = AtomicUsize::new(0);
        let released = AtomicUsize::new(0);
        q.set_window(w, |_| { acquired.fetch_add(1, Relaxed); }, |_| { released.fetch_add(1, Relaxed); });
        assert_eq!(acquired.load(Relaxed), 1);
        // a second set before the present thread takes one releases the first, which it never took
        let w2 = unsafe { std::ptr::NonNull::dangling().add(1) }.as_ptr();
        q.set_window(w2, |_| { acquired.fetch_add(1, Relaxed); }, |_| { released.fetch_add(1, Relaxed); });
        assert_eq!(released.load(Relaxed), 1);
        // the window is looked at first, and the generation it was set at comes with it
        let Work::Window(got, generation) = q.take() else { panic!("the window") };
        assert_eq!(got, w2);
        assert_eq!(generation, 2);
        assert!(q.window_taken(), "the window is no longer waiting to be taken");
        // a window going away waits for the present thread to acknowledge the generation it reads
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..200 {
                    if q.window_taken() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                q.ack_window(q.generation());
            });
            q.set_window(std::ptr::null_mut(), |_| (), |_| { released.fetch_add(1, Relaxed); });
        });
        assert_eq!(released.load(Relaxed), 1, "nothing was waiting to be released");
    }

    #[test]
    fn a_window_going_away_waits_for_the_acknowledgment() {
        let q = Queue::default();
        q.thread_up();
        let w = std::ptr::NonNull::dangling().as_ptr();
        q.set_window(w, |_| (), |_| ());
        let Work::Window(_, generation) = q.take() else { panic!("the window") };
        assert_eq!(generation, 1);
        // the launcher's thread waits until the present thread acknowledges the generation it set
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..200 {
                    if q.window_taken() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                q.ack_window(q.generation());
            });
            q.set_window(std::ptr::null_mut(), |_| (), |_| ());
        });
        assert!(q.window_taken());
    }

    #[test]
    fn a_window_comes_before_a_filled_ticket() {
        let q = Queue::default();
        q.thread_up();
        let tk = q.reserve();
        q.fill(tk, &tex(), 1.0 / 60.0, None, std::ptr::null_mut(), &fences());
        let w = std::ptr::NonNull::dangling().as_ptr();
        q.set_window(w, |_| (), |_| ());
        // both are waiting: the window is taken first, the ticket after it
        match q.take() {
            Work::Window(got, _) => assert_eq!(got, w),
            Work::Frame(..) => panic!("the window comes before the filled ticket"),
        }
        q.ack_window(q.generation());
        match q.take() {
            Work::Frame(it, _) => assert_eq!(it.ticket, tk),
            Work::Window(..) => panic!("the ticket comes after the window"),
        }
    }

    #[test]
    fn wait_returns_when_the_ticket_is_shown() {
        let q = Queue::default();
        q.thread_up();
        let tk = q.reserve();
        q.fill(tk, &tex(), 1.0 / 60.0, None, std::ptr::null_mut(), &fences());
        assert!(matches!(q.take(), Work::Frame(it, _) if it.ticket == tk));
        std::thread::scope(|s| {
            s.spawn(|| q.shown(tk));
            q.wait(tk);
        });
        assert_eq!(q.progress().1, tk);
        // flush waits for every ticket reserved so far
        q.flush();
    }
}