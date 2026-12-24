//! Scratch memory's lists (`vka_dev.c`, "Scratch memory"): which block a request is handed from, and
//! when a block goes back to the driver. No driver call here: the caller makes and frees the blocks,
//! in the order the C does.
//!
//! Two owners, one open list each. Class 0 is the submission being recorded, class 1 the open upload
//! batch; a block of class 1 goes back to use at the batch's value on the upload timeline, a block of
//! class 0 at the submission's fence. The open list is a stack: a request is handed from its top, and
//! [`Blocks::retire`] moves the whole stack to the front of the busy list, so the blocks retired last
//! are the first to be looked at and the last to be freed.
//!
//! A request the top block cannot hold is answered from the busy list by best fit (the smallest idle
//! block that holds it, the first of equals from the front), and only then by a new block. The idle
//! blocks past the budget are freed at every miss and every retire, so a game that stages more than the
//! budget a frame does not keep them.

/// A standard block: the size a request of at most this many bytes gets, and the size an idle block may
/// reach before it is freed whatever the budget.
pub const STD: u64 = 16 << 20;
/// A block made for a larger request is rounded up to this.
const ROUND: u64 = 64 << 10;
/// The idle budget's bounds and step.
const CAP_LO: u64 = 64 << 20;
const CAP_HI: u64 = 256 << 20;
const CAP_STEP: u64 = 16 << 20;
/// A standard block made within this of one being freed raises the budget.
const CHURN_NS: u64 = 1_000_000_000;
/// Ten seconds without a new standard block lower the budget.
const IDLE_NS: u64 = 10_000_000_000;

/// A block of host-visible memory: its size, how much of it is handed out, the value it goes back at,
/// which owner it belongs to, and whatever the owner keeps with it (here: the buffer, its memory and
/// its map).
pub struct Block<T> {
    size: u64,
    used: u64,
    /// The timeline value it retires at: the upload timeline's for an upload block, a fence's for the
    /// others.
    fence: u64,
    up: bool,
    data: T,
}

impl<T> Block<T> {
    /// Whether the value it retires at has been reached.
    fn idle(&self, done: u64, udone: u64) -> bool {
        self.fence <= if self.up { udone } else { done }
    }

    /// Where `n` bytes would go in it at `align`, or `None` when they do not fit. The C's unsigned
    /// arithmetic wraps, and the alignment need not be a power of two.
    fn room(&self, n: u64, align: u64) -> Option<u64> {
        let o = self.used.wrapping_add(align.wrapping_sub(1)) / align * align;
        (o.wrapping_add(n) <= self.size).then_some(o)
    }
}

/// What the C reads when it needs the world: the submission timeline, the upload timeline's value and
/// the clock. A closure, so it is read only on the paths that read it, under the caller's lock, as the
/// C reads them inside it.
pub type At = fn() -> Now;

/// The world at one moment.
#[derive(Clone, Copy)]
pub struct Now {
    pub done: u64,
    pub udone: u64,
    pub now: u64,
}

pub struct Blocks<T> {
    /// One stack per owner, its last element the top.
    open: [Vec<Block<T>>; 2],
    /// The retired blocks, the most recently retired first.
    busy: Vec<Block<T>>,
    /// Staging taken by the open upload batch.
    ubytes: u64,
    cap: u64,
    /// When a standard block was last freed, and last made (0: never).
    std_freed_ns: u64,
    std_made_ns: u64,
}

impl<T> Blocks<T> {
    pub const fn new() -> Self {
        Blocks { open: [Vec::new(), Vec::new()], busy: Vec::new(), ubytes: 0, cap: CAP_LO, std_freed_ns: 0, std_made_ns: 0 }
    }

    /// Staging taken by the open upload batch.
    pub fn ubytes(&self) -> u64 {
        self.ubytes
    }

    /// `n` bytes at `align` from the open list of `class`, or from the busy list, or from a block
    /// `make` makes. Returns the block and the offset in it; `free` gets the blocks the trim freed,
    /// before a new one is made.
    pub fn take(
        &mut self,
        class: usize,
        n: u64,
        align: u64,
        at: At,
        make: impl FnOnce(u64) -> Option<T>,
        free: impl FnMut(u64, T),
    ) -> Option<(&mut T, u64)> {
        let align = if align == 0 { 16 } else { align };
        let o = match self.open[class].last().and_then(|b| b.room(n, align)) {
            Some(o) => o,
            None => self.miss(class, n, at, make, free)?,
        };
        let Some(b) = self.open[class].last_mut() else { return None };
        b.used = o.wrapping_add(n);
        if class == 1 {
            self.ubytes = self.ubytes.wrapping_add(n);
        }
        Some((&mut b.data, o))
    }

    /// Everything handed to class `class` since the last call belongs to `value`, and for the upload
    /// batch the staging it took is free again.
    pub fn retire(&mut self, class: usize, value: u64, at: At, free: impl FnMut(u64, T)) {
        while let Some(mut b) = self.open[class].pop() {
            b.fence = value;
            self.busy.insert(0, b);
        }
        if class == 1 {
            self.ubytes = 0;
            // The submission's blocks are trimmed at a miss only: a game that takes more than 16 MiB a
            // frame would make and free them every frame.
            self.trim(at(), free);
        }
    }

    /// The bytes of the upload blocks still in flight, and the oldest value among them
    /// (`u64::MAX`: none).
    pub fn in_flight(&self, udone: u64) -> (u64, u64) {
        let (mut fl, mut oldest) = (0u64, u64::MAX);
        for b in &self.busy {
            if b.up && b.fence > udone {
                fl = fl.wrapping_add(b.size);
                oldest = oldest.min(b.fence);
            }
        }
        (fl, oldest)
    }

    /// A request the top block could not hold: the best idle block, then the trim, then the churn rule
    /// for the budget, then a new block.
    fn miss(
        &mut self,
        class: usize,
        n: u64,
        at: At,
        make: impl FnOnce(u64) -> Option<T>,
        free: impl FnMut(u64, T),
    ) -> Option<u64> {
        let now = at();
        let got = self.take_idle(n, now);
        self.trim(now, free);
        if got.is_none() && n <= STD {
            // A standard block: churn (one freed within the last second) raises the idle budget.
            if self.std_freed_ns != 0 && now.now.wrapping_sub(self.std_freed_ns) < CHURN_NS {
                self.cap = self.cap.wrapping_add(CAP_STEP);
            }
            self.std_made_ns = now.now;
            self.cap_update(now.now);
        }
        let b = match got {
            // Its owner is whoever takes it now: the next retire gives it a value on that owner's timeline.
            Some(b) => Block { up: class == 1, ..b },
            None => {
                let size = if n > STD { (n.wrapping_add(ROUND - 1)) & !(ROUND - 1) } else { STD };
                match make(size) {
                    Some(data) => Block { size, used: 0, fence: 0, up: class == 1, data },
                    None => return None,
                }
            }
        };
        self.open[class].push(b);
        Some(0)
    }

    /// The smallest idle block that holds `n` bytes, the first of equals from the front.
    fn take_idle(&mut self, n: u64, at: Now) -> Option<Block<T>> {
        let mut best: Option<usize> = None;
        for (i, b) in self.busy.iter().enumerate() {
            if b.size >= n && b.idle(at.done, at.udone) && best.is_none_or(|k| b.size < self.busy[k].size) {
                best = Some(i);
            }
        }
        best.map(|i| self.busy.remove(i))
    }

    /// The idle blocks larger than [`STD`], and those past the budget, go: from the front, in that
    /// order. The rest stay, and the idle ones are counted against the budget.
    fn trim(&mut self, at: Now, mut free: impl FnMut(u64, T)) {
        self.cap_update(at.now);
        let (mut idle, mut i) = (0u64, 0);
        while i < self.busy.len() {
            let id = self.busy[i].idle(at.done, at.udone);
            if id && (self.busy[i].size > STD || idle.wrapping_add(self.busy[i].size) > self.cap) {
                let b = self.busy.remove(i);
                if b.size <= STD {
                    self.std_freed_ns = at.now;
                }
                free(b.size, b.data);
            } else {
                if id {
                    idle = idle.wrapping_add(self.busy[i].size);
                }
                i += 1;
            }
        }
    }

    /// Ten seconds without a new standard block lower the budget by one block, and it stays within its
    /// bounds. What raises it is in `miss`: a standard block made within a second of one being freed.
    fn cap_update(&mut self, now: u64) {
        if self.cap > CAP_LO && self.std_made_ns != 0 && now.wrapping_sub(self.std_made_ns) > IDLE_NS {
            self.cap = self.cap.wrapping_sub(CAP_STEP);
            self.std_made_ns = now;
        }
        self.cap = self.cap.clamp(CAP_LO, CAP_HI);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    /// A block of its own size, so a test can tell them apart.
    fn mk(size: u64) -> Option<u64> {
        Some(size)
    }

    // The world a test reads, on this thread: each test runs on its own.
    thread_local! {
        static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        static DONE: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
        static UDONE: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
    }

    fn clock() -> Now {
        NOW.with(|n| DONE.with(|d| UDONE.with(|u| Now { done: d.get(), udone: u.get(), now: n.get() })))
    }

    /// The world at `now`, with every value reached.
    fn at(now: u64) -> At {
        NOW.with(|n| n.set(now));
        DONE.with(|d| d.set(u64::MAX));
        UDONE.with(|u| u.set(u64::MAX));
        clock
    }

    fn done_to(v: u64) {
        DONE.with(|d| d.set(v));
    }

    /// A block of `size` in the busy list at `fence`, as a retire would leave it.
    fn put(b: &mut Blocks<u64>, class: usize, size: u64, fence: u64) {
        b.busy.insert(0, Block { size, used: 0, fence, up: class == 1, data: size });
    }

    fn sizes(b: &Blocks<u64>) -> Vec<u64> {
        b.busy.iter().map(|x| x.size).collect()
    }

    /// A block the submission used and an upload takes over goes by the upload timeline from then on.
    #[test]
    fn a_reused_block_changes_owner() {
        for (from, to) in [(0, 1), (1, 0)] {
            let mut b = Blocks::new();
            put(&mut b, from, STD, 3);
            b.take(to, 100, 16, at(0), |_| panic!("the idle block is taken"), |_, _| {}).unwrap();
            b.retire(to, 7, at(0), |_, _| {});
            assert_eq!(b.busy[0].up, to == 1);
            // the old owner's timeline is far past 7, the new one's has not reached it
            let (done, udone) = if to == 1 { (100, 6) } else { (6, 100) };
            assert!(!b.busy[0].idle(done, udone));
        }
    }

    #[test]
    fn a_request_goes_into_the_top_block_at_its_offset() {
        let mut b = Blocks::new();
        let (d, o) = b.take(0, 100, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(*d, STD);
        assert_eq!(o, 0);
        // each offset is the previous end rounded up to the alignment
        let (_, o) = b.take(0, 100, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(o, 112);
        // an alignment that is not a power of two
        let (_, o) = b.take(0, 10, 48, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(o, 240);
        // align 0 means 16
        let (_, o) = b.take(0, 1, 0, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(o, 256);
    }

    #[test]
    fn a_request_past_the_top_block_goes_to_a_new_one() {
        let mut b = Blocks::new();
        b.take(0, STD, 16, at(0), mk, |_, _| {}).unwrap();
        let (d, o) = b.take(0, 1, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(*d, STD); // the top block is full to the byte
        assert_eq!(o, 0);
        assert_eq!(b.open[0].len(), 2);
    }

    #[test]
    fn a_miss_takes_the_smallest_idle_block_and_the_first_of_equals() {
        let mut b = Blocks::new();
        put(&mut b, 0, 64 * MIB, 0);
        put(&mut b, 0, 32 * MIB, 0);
        put(&mut b, 0, 32 * MIB, 0);
        // 32 MiB is the smallest that holds 20 MiB, and the first of the two
        let (d, o) = b.take(0, 20 * MIB, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(*d, 32 * MIB);
        assert_eq!(o, 0);
        // the two larger idle blocks went with the trim
        assert_eq!(sizes(&b), vec![]);
        // one that does not hold the request is left, and a bigger one is made
        let (d, _) = b.take(0, 100 * MIB, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(*d, 100 * MIB);
    }

    #[test]
    fn a_block_that_has_not_reached_its_value_is_not_taken() {
        let mut b = Blocks::new();
        put(&mut b, 0, 32 * MIB, 1);
        at(0);
        done_to(0); // the block retires at fence 1, which is not reached
        let (d, _) = b.take(0, 1, 16, clock, mk, |_, _| {}).unwrap();
        assert_eq!(d, &STD);
        assert_eq!(sizes(&b), vec![32 * MIB]);
    }

    #[test]
    fn retire_moves_the_open_stack_to_the_front_of_the_busy_list() {
        let mut b = Blocks::new();
        b.take(0, STD, 16, at(0), mk, |_, _| {}).unwrap();
        b.take(0, 1, 16, at(0), mk, |_, _| {}).unwrap(); // past the full block: a second one
        b.take(1, 1, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(b.ubytes(), 1);
        // class 0: the top goes in first, then the one below it, so the one below is at the front
        b.retire(0, 7, at(0), |_, _| {});
        assert_eq!(b.busy.len(), 2);
        assert!(b.busy.iter().all(|x| x.fence == 7));
        assert!(b.open[0].is_empty());
        // class 1 frees its staging and trims
        b.retire(1, 7, at(0), |_, _| {});
        assert_eq!(b.ubytes(), 0);
        assert_eq!(b.busy.len(), 3);
    }

    #[test]
    fn trim_frees_the_large_idle_ones_and_the_ones_past_the_budget() {
        let mut b = Blocks::new();
        put(&mut b, 0, 32 * MIB, 0);
        for _ in 0..6 {
            put(&mut b, 0, 16 * MIB, 0);
        }
        let mut freed = Vec::new();
        at(0);
        b.trim(clock(), |s, _| freed.push(s));
        // four of the 16 MiB fill the budget; the last two and the large one go, from the front
        assert_eq!(freed, vec![16 * MIB, 16 * MIB, 32 * MIB]);
        assert_eq!(sizes(&b), vec![16 * MIB; 4]);
        // a block that has not reached its value stays, and is not counted
        put(&mut b, 0, 16 * MIB, 9);
        at(0);
        done_to(0);
        let mut freed = Vec::new();
        b.trim(clock(), |s, _| freed.push(s));
        assert!(freed.is_empty());
        assert_eq!(b.busy.len(), 5);
    }

    #[test]
    fn the_budget_follows_churn_and_stays_inside_its_bounds() {
        let mut b = Blocks::new();
        assert_eq!(b.cap, 64 * MIB);
        b.std_freed_ns = 1;
        // a standard block freed within the last second raises the budget when the next one is made
        b.take(0, STD, 16, at(0), mk, |_, _| {}).unwrap(); // fills the top block, so the next misses
        b.take(0, 1, 16, at(2), mk, |_, _| {}).unwrap();
        assert_eq!(b.cap, 80 * MIB);
        // ten seconds without a new standard block lower it again
        b.std_freed_ns = 0;
        b.take(0, STD, 16, at(2), mk, |_, _| {}).unwrap();
        b.take(0, 1, 16, at(IDLE_NS + 3), mk, |_, _| {}).unwrap();
        assert_eq!(b.cap, 64 * MIB);
        // and a churn older than a second does nothing
        b.std_freed_ns = 1;
        b.take(0, STD, 16, at(IDLE_NS + 3), mk, |_, _| {}).unwrap();
        b.take(0, 1, 16, at(CHURN_NS + 1), mk, |_, _| {}).unwrap();
        assert_eq!(b.cap, 64 * MIB);
        b.cap = CAP_HI + CAP_STEP;
        b.cap_update(0);
        assert_eq!(b.cap, CAP_HI);
        b.cap = CAP_LO - CAP_STEP;
        b.cap_update(0);
        assert_eq!(b.cap, CAP_LO);
    }

    #[test]
    fn a_large_request_gets_a_block_rounded_up_to_64_kib() {
        let mut b = Blocks::new();
        let (d, o) = b.take(0, 17 * MIB + 1, 16, at(0), mk, |_, _| {}).unwrap();
        assert_eq!(*d, 17 * MIB + ROUND);
        assert_eq!(o, 0);
    }

    #[test]
    fn a_block_that_could_not_be_made_leaves_nothing_behind() {
        let mut b: Blocks<u64> = Blocks::new();
        assert!(b.take(0, 1, 16, at(0), |_| None, |_, _| {}).is_none());
        assert!(b.open[0].is_empty() && b.busy.is_empty());
    }

    #[test]
    fn in_flight_counts_the_upload_blocks_only() {
        let mut b = Blocks::new();
        put(&mut b, 1, 16 * MIB, 5);
        put(&mut b, 0, 16 * MIB, 3);
        put(&mut b, 1, 32 * MIB, 9);
        let (fl, oldest) = b.in_flight(4);
        assert_eq!(fl, 48 * MIB);
        assert_eq!(oldest, 5);
        assert_eq!(b.in_flight(9), (0, u64::MAX));
    }
}
