//! Segments taken out of the placed-memory table and not yet given back (`vka_pend.h`).
//!
//! A give-back runs without the table's lock: it waits for the GPU, reads the range's protections,
//! copies its pages and maps anonymous memory back over it. Two callers must not touch the range
//! meanwhile: a placement over it, and the host giving the range back. Either would leave the give-back
//! reading pages the host has just made inaccessible, or mapping read-write pages over memory the guest
//! has given back. Both wait for the give-backs over their range here.
//!
//! The list has its own mutex and condition: a give-back ends with no other lock held, so a waiter may
//! hold any lock the give-back does not take.

use std::sync::{Condvar, Mutex};

use super::Range;

/// The give-backs that have not ended.
pub struct Pending {
    list: Mutex<Vec<Range>>,
    cv: Condvar,
}

impl Pending {
    pub const fn new() -> Self {
        Pending {
            list: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        }
    }

    fn over(list: &[Range], r: Range) -> bool {
        list.iter().any(|x| x.lo < r.hi && r.lo < x.hi)
    }

    /// A give-back over some byte of `r` has not ended.
    pub fn busy(&self, r: Range) -> bool {
        let list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        Self::over(&list, r)
    }

    /// `r` is being given back: its segment left the table. `false`: no memory for the entry, and
    /// nobody will wait for this give-back.
    pub fn add(&self, r: Range) -> bool {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if list.try_reserve(1).is_err() {
            return false;
        }
        list.push(r);
        true
    }

    /// The give-back of `r` ended: its waiters go on. One entry equal to it is taken out, and every
    /// waiter is woken even when none was equal.
    pub fn done(&self, r: Range) {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = list.iter().position(|x| *x == r) {
            let last = list.len() - 1;
            list.swap(i, last);
            list.pop();
        }
        self.cv.notify_all();
    }

    /// Until no give-back over `r` is left. The caller holds no lock a give-back takes.
    pub fn wait(&self, r: Range) {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        while Self::over(&list, r) {
            list = self.cv.wait(list).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn r(lo: u64, hi: u64) -> Range {
        Range { lo, hi }
    }

    /// A bounded wait for the thread's answer: a test with threads ends by itself either way.
    fn awaited<T: std::fmt::Debug>(rx: &mpsc::Receiver<T>, what: &str) -> T {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(v) => v,
            Err(e) => panic!("{what}: {e}"),
        }
    }

    #[test]
    fn a_waiter_goes_on_when_its_give_back_ends() {
        static PEND: Pending = Pending::new();
        let w = r(0x1000, 0x2000);
        assert!(PEND.add(w));
        assert!(PEND.busy(r(0x1800, 0x1900)));

        let (tx, rx) = mpsc::channel();
        let t = std::thread::spawn(move || {
            tx.send(()).unwrap();
            PEND.wait(w);
            tx.send(()).unwrap();
        });
        awaited(&rx, "the waiter started");
        std::thread::sleep(Duration::from_millis(50)); // it is in the condition now
        assert!(PEND.busy(w));

        PEND.done(w);
        awaited(&rx, "the waiter went on");
        let _ = t.join();
        assert!(!PEND.busy(w));
        assert!(PEND.add(w));
    }

    #[test]
    fn a_waiter_over_another_range_never_waits() {
        static PEND: Pending = Pending::new();
        assert!(PEND.add(r(0, 0x1000)));

        let (tx, rx) = mpsc::channel();
        let other = r(0x8000, 0x9000);
        let t = std::thread::spawn(move || {
            PEND.wait(other);
            tx.send(()).unwrap();
        });
        awaited(&rx, "the waiter over another range");
        let _ = t.join();
        assert!(PEND.busy(r(0, 0x1000)));
    }

    #[test]
    fn the_same_range_can_be_listed_twice_and_done_takes_one_out() {
        let p = Pending::new();
        let w = r(0, 16);
        assert!(p.add(w));
        assert!(p.add(w));
        assert!(p.busy(w));
        p.done(w);
        assert!(p.busy(w)); // the other one is still there
        p.done(w);
        assert!(!p.busy(w));
        p.done(w); // nothing to take out: it only wakes
        assert!(!p.busy(w));
    }

    #[test]
    fn an_empty_range_is_kept_and_overlaps_nothing() {
        let p = Pending::new();
        assert!(p.add(r(8, 8)));
        assert!(!p.busy(r(8, 8)));
        assert!(!p.busy(r(0, 8)));
        assert!(!p.busy(r(8, 16)));
        assert!(p.busy(r(7, 9)));
    }
}
