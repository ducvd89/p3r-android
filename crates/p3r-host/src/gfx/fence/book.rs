//! The fence ledger of the replay (`vka_dev.c`, "Fences"): which submission's CPU-side effects are
//! posted for each fence value, and when they have run.
//!
//! Fence n is reserved by the submission that signals timeline value n. The completion thread waits for
//! the timeline, then runs that submission's CPU-side effects in order and only then publishes n as
//! done, so a wait that returns has seen the events and counters of everything before it.
//!
//! The slots are a ring of 4,096 over the fence values. A slot holds one fence's effects until they have
//! run, so a post for a fence whose slot still holds an earlier fence waits for it. Pure: no threads, no
//! callbacks, no locks — `fence::live` holds it under one mutex.

/// The ring of posted effects, indexed by the fence value modulo it.
pub const POST_RING: usize = 4096;

fn idx(fence: u64) -> usize {
    (fence % POST_RING as u64) as usize
}

/// One ring slot: the fence its effects belong to, 0 when free.
#[derive(Clone, Copy)]
pub struct Slot<E> {
    pub fence: u64,
    pub e: Option<E>,
}

fn empty<E>() -> Slot<E> {
    Slot { fence: 0, e: None }
}

/// What a [`Book::post`] found in the slot, for the two diagnostics of `vka_fence_post`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posted<E> {
    /// The slot held the same fence's effects, which are replaced. `None` once they have been taken out
    /// to run and the slot still carries the fence number.
    Replaced(Option<E>),
    /// The fence was already done: the effects never run. Carries `done`.
    Late(u64),
    Stored,
}

/// What the ledger guards. `E` is a posted set of effects, `A` a deferred call.
pub struct Book<E, A> {
    submitted: u64,
    done: u64,
    post: Vec<Slot<E>>,
    /// Deferred calls, in the order they were added.
    after: Vec<(u64, A)>,
}

impl<E, A> Book<E, A> {
    pub const fn new() -> Book<E, A> {
        Book { submitted: 0, done: 0, post: Vec::new(), after: Vec::new() }
    }

    /// The ring, made on the first post.
    fn grow(&mut self) {
        if self.post.is_empty() {
            self.post.resize_with(POST_RING, empty::<E>);
        }
    }

    /// The slot holds another fence's effects, which have not run yet.
    pub fn slot_busy(&self, fence: u64) -> bool {
        self.post.get(idx(fence)).is_some_and(|s| s.fence != 0 && s.fence != fence)
    }

    pub fn submitted(&self) -> u64 {
        self.submitted
    }

    pub fn done(&self) -> u64 {
        self.done
    }

    /// Posts `e` for `fence`, raising `submitted`. The caller has waited for the slot.
    pub fn post(&mut self, fence: u64, e: E) -> Posted<E> {
        self.grow();
        let i = idx(fence);
        let same = self.post[i].fence == fence;
        let old = if same { self.post[i].e.take() } else { None };
        self.post[i].e = Some(e);
        self.post[i].fence = fence;
        if fence > self.submitted {
            self.submitted = fence;
        }
        if same {
            Posted::Replaced(old)
        } else if fence <= self.done {
            Posted::Late(self.done)
        } else {
            Posted::Stored
        }
    }

    /// How many fences before `fence` have effects still posted: `vka_fence_cpu`'s diagnostic.
    pub fn pending_before(&self, fence: u64) -> u64 {
        let mut pend = 0;
        let mut f = self.done.wrapping_add(1);
        while f < fence && f <= self.submitted {
            if self.post.get(idx(f)).is_some_and(|s| s.fence == f) {
                pend += 1;
            }
            f += 1;
        }
        pend
    }

    /// A fence done on the CPU: its effects have run here. Both counts only ever go up.
    pub fn cpu_done(&mut self, fence: u64) {
        if fence > self.submitted {
            self.submitted = fence;
        }
        if fence > self.done {
            self.done = fence;
        }
    }

    /// The effects of `done + 1 ..= v`, in order, taken out of their slots. Each slot KEEPS its fence
    /// number: a poster of a later fence must still find the slot busy while they run.
    pub fn take(&mut self, done: u64, v: u64) -> Vec<(u64, E)> {
        self.grow();
        let mut out = Vec::new();
        for f in done.wrapping_add(1)..=v {
            let s = &mut self.post[idx(f)];
            if s.fence == f {
                if let Some(e) = s.e.take() {
                    out.push((f, e));
                }
            }
        }
        out
    }

    /// Clears the slots of `done + 1 ..= v`, raises `done` to `v`, and gives the deferred calls that are
    /// due: those whose fence is at or below the new `done`, in the order they were added. The others
    /// stay, in their order.
    pub fn publish(&mut self, done: u64, v: u64) -> Vec<A> {
        self.grow();
        for f in done.wrapping_add(1)..=v {
            let s = &mut self.post[idx(f)];
            if s.fence == f {
                s.fence = 0;
                s.e = None;
            }
        }
        if v > self.done {
            self.done = v;
        }
        let mut due = Vec::new();
        let mut keep = Vec::new();
        for (fence, a) in self.after.drain(..) {
            if fence <= self.done {
                due.push(a);
            } else {
                keep.push((fence, a));
            }
        }
        self.after = keep;
        due
    }

    /// A call to make once `fence` is done.
    pub fn after(&mut self, fence: u64, a: A) {
        self.after.push((fence, a));
    }
}

/// The completion thread's stall state: when the timeline last moved, and what has been said since.
#[derive(Clone, Copy, Default)]
pub struct Stall {
    /// When the stall started, 0 when the last wait made progress.
    t0: u64,
    /// The `done` the stall was measured from.
    at: u64,
    logged: bool,
    parts_logged: bool,
}

/// What to do after a wait that made no progress.
#[derive(Clone, Copy, Debug)]
pub struct StallStep {
    /// Ask the replay how many parts of the stuck submission have a GPU result.
    pub parts: bool,
    /// Log the stall.
    pub log: bool,
    /// The stall ran the hang time: declare the hang.
    pub hang: bool,
    /// The fence waited for, and how long the stall has lasted in seconds.
    pub want: u64,
    pub secs: f64,
}

impl Stall {
    pub const fn new() -> Stall {
        Stall { t0: 0, at: 0, logged: false, parts_logged: false }
    }

    /// After `vkWaitSemaphores` timed out with the timeline still at `done`. The first such wait of a
    /// stall, or one measured from another `done`, starts the clock at the middle of the wait that just
    /// ended; the two logs are then armed again.
    pub fn after(&mut self, now: u64, done: u64, want: u64, hang_ns: u64) -> StallStep {
        if self.t0 == 0 || self.at != done {
            self.t0 = now.wrapping_sub(500_000_000);
            self.at = done;
            self.logged = false;
            self.parts_logged = false;
        }
        let spent = now.wrapping_sub(self.t0);
        let secs = spent as f64 / 1e9;
        let mut parts = false;
        if secs >= 1.0 && !self.parts_logged {
            self.parts_logged = true;
            parts = true;
        }
        let mut log = false;
        if secs >= 2.0 && !self.logged {
            self.logged = true;
            log = true;
        }
        StallStep { parts, log, hang: spent >= hang_ns, want, secs }
    }

    /// A wait that made progress. Of the four, only the clock is dropped: the two logs stay armed until
    /// the next stall starts.
    pub fn progress(&mut self) {
        self.t0 = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_holds_one_fence_until_its_effects_run() {
        let mut b: Book<u32, ()> = Book::new();
        assert!(!b.slot_busy(1));
        assert_eq!(b.post(1, 10), Posted::Stored);
        assert_eq!(b.submitted(), 1);
        // another fence's effects are still in the slot
        assert!(b.slot_busy(4097));
        assert!(!b.slot_busy(1));
        let taken = b.take(0, 1);
        assert_eq!(taken, vec![(1, 10)]);
        // still busy while they run
        assert!(b.slot_busy(4097));
        assert_eq!(b.publish(0, 1), Vec::<()>::new());
        assert!(!b.slot_busy(4097));
        assert_eq!(b.done(), 1);
    }

    #[test]
    fn a_second_post_of_one_fence_replaces_and_a_late_one_is_said() {
        let mut b: Book<u32, u32> = Book::new();
        assert_eq!(b.post(7, 1), Posted::Stored);
        assert_eq!(b.post(7, 2), Posted::Replaced(Some(1)));
        assert_eq!(b.post(7, 3), Posted::Replaced(Some(2)));
        assert_eq!(b.submitted(), 7);
        assert_eq!(b.publish(0, 7), Vec::<u32>::new());
        // a fence already done: its effects never run
        assert_eq!(b.post(7, 4), Posted::Late(7));
        assert_eq!(b.post(3, 4), Posted::Late(7));
        assert_eq!(b.take(7, 7).len(), 0);
    }

    #[test]
    fn pending_before_counts_the_posted_fences_between() {
        let mut b: Book<u32, ()> = Book::new();
        b.post(2, 0);
        b.post(4, 0);
        b.post(6, 0);
        assert_eq!(b.submitted(), 6);
        assert_eq!(b.pending_before(7), 3);
        assert_eq!(b.pending_before(5), 2);
        assert_eq!(b.pending_before(1), 0);
        // done jumps past them: they are no longer pending
        b.cpu_done(5);
        assert_eq!(b.pending_before(7), 1);
        assert_eq!(b.done(), 5);
        assert_eq!(b.submitted(), 6);
    }

    #[test]
    fn cpu_done_only_goes_up() {
        let mut b: Book<u32, ()> = Book::new();
        b.post(9, 0);
        b.cpu_done(9);
        assert_eq!((b.submitted(), b.done()), (9, 9));
        b.cpu_done(4);
        assert_eq!((b.submitted(), b.done()), (9, 9));
    }

    #[test]
    fn deferred_calls_run_in_the_order_they_were_added() {
        let mut b: Book<u32, u32> = Book::new();
        b.after(5, 1);
        b.after(3, 2);
        b.after(9, 3);
        // none due yet
        assert_eq!(b.publish(0, 0), Vec::<u32>::new());
        // 5 and 3 are due, 9 is not: 5 runs first (added first), and 9 keeps its place
        assert_eq!(b.publish(2, 5), vec![1, 2]);
        assert_eq!(b.publish(8, 9), vec![3]);
        assert_eq!(b.done(), 9);
    }

    #[test]
    fn a_stall_logs_once_each_and_is_declared_at_the_hang_time() {
        let mut s = Stall::new();
        let hang = 6_000_000_000u64;
        // the first timed-out wait starts the clock 500 ms back
        let st = s.after(1_000_000_000, 4, 5, hang);
        assert!(!st.parts && !st.log && !st.hang);
        assert!((st.secs - 0.5).abs() < 1e-9);
        let st = s.after(2_000_000_000, 4, 5, hang);
        assert!(st.parts && !st.log && !st.hang);
        let st = s.after(2_500_000_000, 4, 5, hang);
        assert!(!st.parts && st.log && !st.hang);
        let st = s.after(3_000_000_000, 4, 5, hang);
        assert!(!st.parts && !st.log && !st.hang);
        // a wait that made progress drops only the clock
        s.progress();
        let st = s.after(3_100_000_000, 4, 5, hang);
        assert!(!st.parts && !st.log && !st.hang);
        // a new done restarts the stall and arms the logs again
        let st = s.after(9_000_000_000, 6, 7, hang);
        assert!(!st.parts && !st.log && !st.hang);
        let st = s.after(9_600_000_000, 6, 7, hang);
        assert!(st.parts && !st.log && !st.hang);
        let st = s.after(10_600_000_000, 6, 7, hang);
        assert!(!st.parts && st.log && !st.hang);
        let st = s.after(14_500_000_000, 6, 7, hang);
        assert!(st.hang && st.want == 7 && (st.secs - 6.0).abs() < 1e-9);
    }
}
