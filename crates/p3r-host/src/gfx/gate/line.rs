//! The gate ring and the ban list, pure (`vka_dev.c`, "Gates").
//!
//! A gate makes the GPU wait until a word the CPU writes holds a value. Gates open in the order they
//! were made (one in-order queue: a later gate's work is behind an earlier one's), so the ring is a
//! queue of 64 with `n_in` and `n_out` as counts that only grow. A gate's semaphore value is handed out
//! only when the gate is really added: a gate that is banned, or one made while 64 are pending, gets
//! none and the caller parks its queue instead.
//!
//! [`Line::look`] decides for the oldest gate only, and the clock is read where the C reads it: the
//! order and the number of the reads is part of the behaviour, so they come in as closures.

/// The ring of gates.
pub const NGATE: usize = 64;
/// Word addresses a timed-out gate bans: its later waits park on the replay instead.
pub const NGBAN: usize = 32;
/// A CPU wait opens a gate this long after both its conditions hold, so a signal from another thread
/// that is on its way still opens it first.
const CPU_NS: u64 = 2_000_000;

/// Mode 0 is "equal"; any other mode is the wrapping "at or after".
pub fn holds(cur: u32, mode: u32, target: u32) -> bool {
    if mode == 0 {
        cur == target
    } else {
        cur.wrapping_sub(target) < 0x8000_0000
    }
}

/// The words whose gate ran out of time.
#[derive(Clone, Copy)]
pub struct Bans {
    n: usize,
    w: [*const u32; NGBAN],
}

impl Bans {
    pub const fn new() -> Self {
        Bans { n: 0, w: [std::ptr::null(); NGBAN] }
    }

    pub fn has(&self, w: *const u32) -> bool {
        self.w[..self.n].iter().any(|b| *b == w)
    }

    /// A duplicate or a full list drops the new one silently.
    pub fn add(&mut self, w: *const u32) {
        if self.has(w) || self.n == NGBAN {
            return;
        }
        self.w[self.n] = w;
        self.n += 1;
    }
}

impl Default for Bans {
    fn default() -> Self {
        Self::new()
    }
}

/// One gate. Field order as in the C's `gate_t`.
#[derive(Clone, Copy)]
pub struct Gate<E> {
    pub w: *const u32,
    pub mode: u32,
    pub value: u32,
    /// Its value on the gate semaphore; 0 when no gate was made for it.
    pub g: u64,
    pub fence: u64,
    /// When the gate was made.
    pub t0: u64,
    /// Its time, 0: none.
    pub park: u64,
    /// The last value handed to the queue before it.
    pub pre: u64,
    /// When the GPU had done the work before it; 0: not yet. Set once, never cleared.
    pub t_idle: u64,
    /// When both a CPU wait and an idle GPU started to hold; 0: they do not both hold.
    pub t_cpu: u64,
    pub ev: E,
}

// SAFETY: the word is the game's memory, read from whichever thread looks; the ring is under one mutex.
unsafe impl<E> Send for Gate<E> {}
unsafe impl<E> Sync for Gate<E> {}
// SAFETY: as above, for the ban list of word addresses.
unsafe impl Send for Bans {}
unsafe impl Sync for Bans {}

/// What [`Line::look`] decides for the oldest gate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// Its word holds.
    Open(Why),
    /// Nothing opens it now.
    Wait,
}

/// Why a gate opens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// Its word holds.
    Word,
    /// A CPU thread waits for a fence at or after its submission with the GPU idle before it.
    CpuWait,
    /// Its time ran out: its word is banned from now on.
    Time,
}

/// A gate taken out of the ring to be opened.
pub struct Opened<E> {
    pub why: Why,
    pub gate: Gate<E>,
}

#[derive(Clone, Copy)]
pub struct Line<E> {
    gates: [Gate<E>; NGATE],
    n_in: u64,
    n_out: u64,
    val: u64,
    bans: Bans,
}

impl<E: Copy> Line<E> {
    /// `ev`: the event handle of a gate with no event, for the slots nothing has been written to yet.
    pub const fn new(ev: E) -> Self {
        Line {
            gates: [Gate { w: std::ptr::null(), mode: 0, value: 0, g: 0, fence: 0, t0: 0, park: 0, pre: 0, t_idle: 0, t_cpu: 0, ev }; NGATE],
            n_in: 0,
            n_out: 0,
            val: 0,
            bans: Bans::new(),
        }
    }

    pub fn banned(&self, w: *const u32) -> bool {
        self.bans.has(w)
    }

    pub fn ban(&mut self, w: *const u32) {
        self.bans.add(w);
    }

    /// Gates added and not yet opened.
    pub fn pending(&self) -> u64 {
        self.n_in - self.n_out
    }

    /// A gate may be made for `w`: its word is not banned and the ring is not full.
    pub fn room(&self, w: *const u32) -> bool {
        !self.bans.has(w) && self.pending() < NGATE as u64
    }

    /// Adds a gate. `None`: its word is banned, or 64 are already pending. The value is handed out
    /// only when the gate is really added.
    pub fn add(&mut self, w: *const u32, mode: u32, value: u32, fence: u64, park: u64, ev: E, t0: u64, pre: u64) -> Option<u64> {
        if !self.room(w) {
            return None;
        }
        self.val += 1;
        self.gates[(self.n_in % NGATE as u64) as usize] = Gate { w, mode, value, g: self.val, fence, t0, park, pre, t_idle: 0, t_cpu: 0, ev };
        self.n_in += 1;
        Some(self.val)
    }

    /// The oldest gate, when one is pending.
    pub fn oldest(&self) -> Option<&Gate<E>> {
        if self.pending() == 0 {
            return None;
        }
        Some(&self.gates[(self.n_out % NGATE as u64) as usize])
    }

    /// What the C's loop decides for the oldest gate. The clock, `done` and the fence a CPU thread
    /// blocks on are read here, where the C reads them. `None`: no gate is pending.
    pub fn look(&mut self, mut now: impl FnMut() -> u64, done: impl Fn() -> u64, blocked: impl Fn() -> u64) -> Option<Look> {
        if self.pending() == 0 {
            return None;
        }
        let x = &mut self.gates[(self.n_out % NGATE as u64) as usize];
        // SAFETY: the word is the game's memory and another thread writes it.
        let cur = unsafe { x.w.read_volatile() };
        if holds(cur, x.mode, x.value) {
            return Some(Look::Open(Why::Word));
        }
        // Its time runs only once the GPU has done the work before it: the CPU's signal may itself
        // wait for that work, and a clock from the gate's start would ban its word too early.
        if x.t_idle == 0 && done() >= x.pre {
            x.t_idle = now();
        }
        // A CPU thread blocks on a fence at or after the gated submission while the GPU has nothing
        // before the gate: the GPU would wait for that thread. Counted from when both hold, so a
        // signal from another thread that is on its way still opens it first.
        if x.t_idle != 0 && blocked() >= x.fence {
            if x.t_cpu == 0 {
                x.t_cpu = now();
            } else if now().wrapping_sub(x.t_cpu) >= CPU_NS {
                return Some(Look::Open(Why::CpuWait));
            }
        } else {
            x.t_cpu = 0;
        }
        if x.park != 0 && x.t_idle != 0 && now().wrapping_sub(x.t_idle) > x.park {
            return Some(Look::Open(Why::Time));
        }
        Some(Look::Wait)
    }

    /// Takes the oldest gate out of the ring.
    pub fn open(&mut self, why: Why) -> Opened<E> {
        let gate = self.gates[(self.n_out % NGATE as u64) as usize];
        self.n_out += 1;
        Opened { why, gate }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words the tests write through. Each test takes its own, so none runs into another's.
    static mut WORDS: [u32; 40] = [0; 40];

    fn word(i: usize) -> *const u32 {
        // SAFETY: each test uses its own index and no two tests share one.
        unsafe { std::ptr::addr_of_mut!(WORDS[i]) }
    }

    #[test]
    fn holds_is_equal_or_wrapping_at_or_after() {
        assert!(holds(5, 0, 5));
        assert!(!holds(6, 0, 5));
        assert!(holds(5, 1, 5));
        assert!(holds(6, 1, 5));
        assert!(holds(1, 1, u32::MAX)); // wraps: 1 is after the last value
        assert!(!holds(u32::MAX, 1, 1));
        assert!(!holds(4, 1, 5));
        assert!(holds(0x7fff_ffff, 1, 0));
        assert!(!holds(0x8000_0000, 1, 0));
    }

    #[test]
    fn bans_take_32_and_drop_a_duplicate_or_a_new_one_when_full() {
        let mut b = Bans::new();
        for i in 0..NGBAN {
            b.add(word(i));
        }
        assert!(b.has(word(0)) && b.has(word(NGBAN - 1)));
        b.add(word(0)); // a duplicate is not counted twice
        assert!(!b.has(word(NGBAN)));
        b.add(word(NGBAN)); // full: dropped silently
        assert!(!b.has(word(NGBAN)));
    }

    #[test]
    fn a_value_is_handed_out_only_when_a_gate_is_added() {
        let mut l = Line::<u64>::new(0);
        let w = word(1);
        assert_eq!(l.add(w, 0, 1, 9, 0, 0, 100, 5), Some(1));
        assert_eq!(l.add(w, 0, 2, 9, 0, 0, 100, 5), Some(2));
        assert_eq!(l.pending(), 2);
        l.ban(w);
        assert_eq!(l.add(w, 0, 3, 9, 0, 0, 100, 5), None); // banned: no value
        for _ in 2..NGATE {
            assert!(l.add(word(2), 0, 0, 0, 0, 0, 0, 0).is_some());
        }
        assert_eq!(l.pending(), NGATE as u64);
        assert_eq!(l.add(word(3), 0, 0, 0, 0, 0, 0, 0), None); // full
    }

    #[test]
    fn the_oldest_gate_opens_when_its_word_holds() {
        let mut l = Line::<u64>::new(0);
        l.add(word(4), 0, 7, 3, 0, 0, 0, 0);
        l.add(word(5), 0, 7, 3, 0, 0, 0, 0);
        // SAFETY: this test owns the two words.
        unsafe {
            *word(4).cast_mut() = 7;
            *word(5).cast_mut() = 7;
        }
        assert_eq!(l.look(|| 0, || 0, || 0), Some(Look::Open(Why::Word)));
        let o = l.open(Why::Word);
        assert_eq!(o.gate.g, 1);
        assert_eq!(l.pending(), 1);
        assert_eq!(l.look(|| 0, || 0, || 0), Some(Look::Open(Why::Word))); // the second one holds too
    }

    #[test]
    fn t_idle_is_set_once_and_the_time_counts_from_it() {
        let mut l = Line::<u64>::new(0);
        let w = word(6);
        // pre 5: the GPU has to reach fence 5 before the gate's time starts
        l.add(w, 0, 1, 3, 1000, 0, 10, 5);
        let mut reads = 0;
        // the GPU has not done the work before the gate: no clock is read for it
        assert_eq!(l.look(|| { reads += 1; 11 }, || 0, || 0), Some(Look::Wait));
        assert_eq!(reads, 0);
        // now it has: t_idle is 20, and the time runs from there, not from the gate's start (10)
        assert_eq!(l.look(|| { reads += 1; 20 }, || 5, || 0), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_idle, 20);
        assert_eq!(l.look(|| { reads += 1; 25 }, || 5, || 0), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_idle, 20); // set once, never cleared
        assert_eq!(reads, 3);
        // 2000 - 20 is over the 1000 ns park
        assert_eq!(l.look(|| { reads += 1; 2000 }, || 5, || 0), Some(Look::Open(Why::Time)));
        assert_eq!(reads, 4);
    }

    #[test]
    fn the_time_opens_the_gate_and_bans_its_word() {
        let mut l = Line::<u64>::new(0);
        let w = word(7);
        l.add(w, 0, 1, 3, 1000, 0, 0, 0);
        assert_eq!(l.look(|| 5, || 1, || 0), Some(Look::Wait)); // t_idle 5, 5 - 5 = 0, not over
        assert_eq!(l.look(|| 1001, || 1, || 0), Some(Look::Wait)); // 996, not over
        assert_eq!(l.look(|| 1006, || 1, || 0), Some(Look::Open(Why::Time))); // 1001 over the park
        l.ban(w);
        assert!(l.banned(w));
        assert_eq!(l.add(w, 0, 1, 3, 1000, 0, 0, 0), None);
    }

    #[test]
    fn a_cpu_wait_opens_two_ms_after_both_conditions_hold() {
        let mut l = Line::<u64>::new(0);
        let w = word(8);
        l.add(w, 0, 1, 3, 0, 0, 0, 0);
        // the GPU is idle before the gate from 100; the CPU thread blocks on fence 3 from then on
        assert_eq!(l.look(|| 100, || 1, || 3), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_cpu, 100);
        assert_eq!(l.look(|| 2_000_099, || 1, || 3), Some(Look::Wait)); // 1 999 999 ns, not yet
        assert_eq!(l.look(|| 2_100_000, || 1, || 3), Some(Look::Open(Why::CpuWait)));
        // and it does not ban the word: a CPU wait opens it for that frame only
        assert!(!l.banned(w));
    }

    #[test]
    fn t_cpu_goes_back_to_zero_when_either_condition_fails() {
        let mut l = Line::<u64>::new(0);
        let w = word(9);
        l.add(w, 0, 1, 3, 0, 0, 0, 0);
        assert_eq!(l.look(|| 100, || 1, || 3), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_cpu, 100);
        // the CPU thread stops blocking
        assert_eq!(l.look(|| 200, || 1, || 0), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_cpu, 0);
        // and starts again: the clock starts over
        assert_eq!(l.look(|| 300, || 1, || 3), Some(Look::Wait));
        assert_eq!(l.oldest().unwrap().t_cpu, 300);
    }

    #[test]
    fn a_gate_with_no_time_never_opens_on_its_own() {
        let mut l = Line::<u64>::new(0);
        l.add(word(10), 0, 1, 3, 0, 0, 0, 0);
        assert_eq!(l.look(|| 1 << 40, || 1, || 0), Some(Look::Wait));
    }

    #[test]
    fn the_ring_wraps_and_keeps_the_order() {
        let mut l = Line::<u64>::new(0);
        for i in 0..(NGATE as u64 * 3) {
            assert!(l.add(word(11), 0, 0, 0, 0, 0, 0, 0).is_some());
            let o = l.open(Why::Word);
            assert_eq!(o.gate.g, i + 1);
        }
        assert_eq!(l.pending(), 0);
    }
}