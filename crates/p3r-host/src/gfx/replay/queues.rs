//! What a queue keeps between submissions (`vka_exec.c`'s `qstate`, `S` and `g_qs`).
//!
//! A queue's state is its serial, the targets and the scissor its last record named, the copy strides, the
//! render-condition skip, and the draw state `vka_draw.c` reads and changes. The active one lives at one
//! address for good: `vka_draw.c` is handed `&S.d`, and a submission that switches queues copies the state
//! out and back in rather than moving it.
//!
//! Eight kept states. The ninth queue's state is lost: the array is full, so nothing is stored and the
//! lookup below finds nothing, and the queue starts from zero.

use crate::gfx::nvn::draw_state::{DState, NSTAGE};
use crate::gfx::nvn::obj::Prog;
use crate::gfx::nvn::rec::{Scissor, SetRt};
use std::cell::{Cell, UnsafeCell};
use std::ffi::c_int;

/// Kept queue states.
pub const NQS: usize = 8;

/// One queue's state between its submissions.
pub struct QState {
    pub serial: u64,
    pub rt: SetRt,
    pub has_rt: c_int,
    pub sc: Scissor,
    pub has_sc: c_int,
    pub copy_stride: i64,
    pub copy_img_stride: i64,
    pub rc_skip: c_int,
    pub d: DState,
}

impl QState {
    /// `memset(&S, 0, sizeof S)`: every field zero, the draw state included.
    fn clear(&mut self) {
        // SAFETY: every field is an integer, a float, an array of those or a raw pointer, all valid as zero
        // bytes. In place: the state is 32 KB, too much for a copy on a game thread's stack.
        unsafe { std::ptr::write_bytes(self, 0, 1) };
    }

    /// A struct assignment in C: the whole state, the draw state at its address.
    fn assign(dst: *mut QState, src: *const QState) {
        // SAFETY: both are whole `QState`s, and every field is POD.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 1) };
    }
}

/// The active queue and the kept ones.
pub struct Queues {
    /// The active state. Its address never changes.
    active: UnsafeCell<QState>,
    kept: [UnsafeCell<QState>; NQS],
    n: Cell<usize>,
}

impl Queues {
    /// A queue set of zeroed states, made on the heap: nine of them are 288 KB, too much for the stack of a
    /// game thread or of a test.
    pub fn boxed() -> Box<Queues> {
        // SAFETY: zeroed bytes are a valid Queues: every QState is zero, as the C's memset leaves it, and n
        // is 0.
        let b = Box::<std::mem::MaybeUninit<Queues>>::new_uninit();
        let p: *mut Queues = Box::into_raw(b).cast();
        // SAFETY: p is the box's own storage, whole and uninit.
        unsafe { std::ptr::write_bytes(p, 0, 1) };
        // SAFETY: p was written as a whole Queues above.
        unsafe { Box::from_raw(p) }
    }

    /// `S`: the active state, at its one address.
    pub fn active(&self) -> &QState {
        // SAFETY: the replay thread alone touches it, and no borrow is alive across a call into the draw path.
        unsafe { &*self.active.get() }
    }

    #[allow(clippy::mut_from_ref)]
    fn active_mut(&self) -> &mut QState {
        // SAFETY: as above, mutably: each borrow ends in the statement that takes it.
        unsafe { &mut *self.active.get() }
    }

    fn kept_at(&self, i: usize) -> &QState {
        // SAFETY: i < n, and the replay thread alone touches them.
        unsafe { &*self.kept[i].get() }
    }

    #[allow(clippy::mut_from_ref)]
    fn kept_mut(&self, i: usize) -> &mut QState {
        // SAFETY: as above, mutably.
        unsafe { &mut *self.kept[i].get() }
    }

    /// `vka_rp_queue_activate`: the queue with this serial is the one being replayed.
    pub fn activate(&self, serial: u64) {
        if self.active().serial == serial {
            return;
        }
        // Where the active state sits among the kept ones, or the end when it is not there.
        let mut i = 0;
        while i < self.n.get() && self.kept_at(i).serial != self.active().serial {
            i += 1;
        }
        if self.active().serial != 0 {
            if i == self.n.get() && i < NQS {
                self.n.set(i + 1);
            }
            if i < NQS {
                QState::assign(self.kept[i].get(), self.active.get());
            }
        }
        for i in 0..self.n.get() {
            if self.kept_at(i).serial == serial {
                QState::assign(self.active.get(), self.kept[i].get());
                return;
            }
        }
        // A queue never seen: it starts from zero, as the C's memset leaves it.
        self.active_mut().clear();
        self.active_mut().serial = serial;
    }

    /// `vka_rp_queue_forget`: the queue is gone; its state goes with it.
    pub fn forget(&self, serial: u64) {
        for i in 0..self.n.get() {
            if self.kept_at(i).serial == serial {
                let last = self.n.get() - 1;
                self.n.set(last);
                if i != last {
                    QState::assign(self.kept[i].get(), self.kept[last].get());
                }
                break;
            }
        }
        if self.active().serial == serial {
            self.active_mut().clear();
        }
    }

    /// `vka_rp_prog_forget`: a finalized program leaves every queue's bindings.
    pub fn prog_forget(&self, p: *const Prog) {
        let active = (prog_unbind(&mut self.active_mut().d, p) > 0) as c_int;
        let mut inactive: c_int = 0;
        for i in 0..self.n.get() {
            if self.kept_at(i).serial != self.active().serial && prog_unbind(&mut self.kept_mut(i).d, p) != 0 {
                inactive += 1;
            }
        }
        if active != 0 || inactive != 0 {
            // Said the first time and then at every power of two, so a game that finalizes thousands of
            // programs does not fill the log.
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n == 1 || n & (n - 1) == 0 {
                crate::vlog!(
                    "finalized program {:p} dropped from queue bindings (active queue {}, inactive queues {}; {} times so far)",
                    p as *const core::ffi::c_void,
                    active,
                    inactive,
                    n
                );
            }
        }
    }
}

/// A finalized program leaves the bindings of one queue: NVN reads a program only when it is bound, so a
/// game may finalize one a queue still has bound and reuse its memory. Returns how many bindings went.
pub fn prog_unbind(d: &mut DState, p: *const Prog) -> c_int {
    let mut n = 0;
    if d.cprog == p {
        d.cprog = std::ptr::null();
        n += 1;
    }
    for st in 0..NSTAGE {
        if d.bst[st] == p {
            d.bst[st] = std::ptr::null();
            n += 1;
        }
    }
    if n != 0 {
        d.bind_gen += 1;
    }
    n
}

/// The one [`Queues`], made on first use.
#[cfg(not(test))]
static QUEUES: std::sync::OnceLock<Box<Queues>> = std::sync::OnceLock::new();

// SAFETY: the replay thread alone activates, forgets and unbinds; `active_state` hands the draw path the
// address of the one state, and nothing else reads it from another thread.
unsafe impl Sync for Queues {}
// SAFETY: the states hold raw pointers to the game's textures and programs, which live for the run.
unsafe impl Send for Queues {}

/// `S` and `g_qs`.
#[cfg(not(test))]
pub fn queues() -> &'static Queues {
    QUEUES.get_or_init(Queues::boxed).as_ref()
}

/// Each test is its own replay thread, with queues of its own.
#[cfg(test)]
pub fn queues() -> &'static Queues {
    thread_local!(static Q: &'static Queues = Box::leak(Queues::boxed()));
    Q.with(|q| *q)
}

/// The active queue's draw state, for `vka_draw.c`.
///
/// # Safety
/// On the replay thread, and no other borrow of the queues is alive.
pub unsafe fn active_state() -> *mut QState {
    // SAFETY: the caller is the replay thread; `Queues` keeps its address.
    queues().active.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queue_that_comes_back_keeps_its_state_and_the_active_one_never_moves() {
        let mut q = Queues::boxed();
        q.activate(1);
        let at = q.active.get();
        q.active_mut().copy_stride = 7;
        q.activate(2);
        assert_eq!(q.active().serial, 2);
        assert_eq!(q.n.get(), 1);
        q.activate(1);
        // the state came back with it
        assert_eq!(q.active().serial, 1);
        assert_eq!(q.active().copy_stride, 7);
        // and it is the same memory all along: the draw path holds &S.d
        assert_eq!(q.active.get(), at);
    }

    #[test]
    fn a_queue_never_seen_starts_from_zero() {
        let mut q = Queues::boxed();
        q.activate(1);
        q.active_mut().copy_stride = 7;
        q.activate(3);
        assert_eq!(q.active().serial, 3);
        assert_eq!(q.active().copy_stride, 0);
        assert_eq!(q.active().has_rt, 0);
    }

    #[test]
    fn the_ninth_queue_loses_its_state() {
        let mut q = Queues::boxed();
        for s in 1..=9u64 {
            q.activate(s);
            q.active_mut().copy_stride = s as i64;
        }
        // eight are kept; the ninth push finds the array full and stores nothing
        assert_eq!(q.n.get(), NQS);
        q.activate(99);
        assert_eq!(q.n.get(), NQS);
        assert_eq!(q.active().serial, 99);
        assert_eq!(q.active().copy_stride, 0);
        // and going back to a kept one still works
        q.activate(1);
        assert_eq!(q.active().copy_stride, 1);
    }

    #[test]
    fn forgetting_a_queue_drops_it_and_clears_the_active_one() {
        let mut q = Queues::boxed();
        q.activate(1);
        q.activate(2);
        q.activate(3);
        assert_eq!(q.n.get(), 2);
        q.forget(1);
        assert_eq!(q.n.get(), 1);
        assert_eq!(q.kept_at(0).serial, 2);
        // the active one is untouched: it was not the one forgotten
        assert_eq!(q.active().serial, 3);
        // the active queue was never kept, so forgetting it clears the state and leaves the kept one
        q.forget(3);
        assert_eq!(q.n.get(), 1);
        assert_eq!(q.kept_at(0).serial, 2);
        assert_eq!(q.active().serial, 0);
        assert_eq!(q.active().copy_stride, 0);
        q.forget(2);
        assert_eq!(q.n.get(), 0);
    }

    #[test]
    fn a_finalized_program_leaves_every_queue_it_is_bound_in() {
        let mut q = Queues::boxed();
        let p: *const Prog = 7 as *const Prog;
        q.activate(1);
        q.active_mut().d.cprog = p;
        q.active_mut().d.bst[0] = p;
        q.activate(2);
        q.active_mut().d.cprog = p;
        q.activate(3);
        q.active_mut().d.cprog = p;
        // the active queue loses its compute program and its stage binding
        assert_eq!(prog_unbind(&mut q.active_mut().d, p), 1);
        assert!(q.active().d.cprog.is_null());
        assert_eq!(q.active().d.bind_gen, 1);
        // and so do the two kept ones
        q.prog_forget(p);
        assert!(q.kept_at(0).d.cprog.is_null());
        assert!(q.kept_at(1).d.cprog.is_null());
        // a program nothing is bound to leaves nothing and raises no generation
        let before = q.active().d.bind_gen;
        q.prog_forget(p);
        assert_eq!(q.active().d.bind_gen, before);
    }
}
