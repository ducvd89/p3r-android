//! NVN queue dependencies on the one Vulkan queue (`vka_qsched.h`), pure: no Vulkan, no threads.
//!
//! The replay worker replays the game's submissions in the order it made them, which is one valid
//! order only while no queue waits for another. `nvnCommandBufferWaitEvent` / `WaitSync` and
//! `nvnQueueWaitSync` make a queue's later work wait for a producer on another queue, which the game
//! may submit later. Replayed in submission order, the consumer reads last frame's work.
//!
//! An unresolved wait parks only its own logical queue; the other queues' submissions go on being
//! replayed. A submission whose first wait comes before any event signal in it ([`Sub::w0kind`]) and
//! does not hold when the worker reaches it is parked whole, before any of it is replayed: no cut, no
//! extra commit. Otherwise the submission is cut at the wait (the part before it goes to the GPU); the
//! rest and that queue's later submissions wait in its list. Once the producer has been replayed, the
//! parked queue goes on, after it on the one in-order Vulkan queue.
//!
//! * Event waits use the SDK's predicates: EQUAL is exact equality, GEQUAL_WRAP is
//!   `(cur - target) < 0x8000_0000`. The value they see is the word as the replay leaves it: a signal
//!   replayed but not completed yet counts with the value it writes or adds, so a wait on a queued
//!   signal goes on at once; otherwise the word in memory.
//! * A sync wait looks at what the sync held when its submission was submitted ([`Wsnap`]): never
//!   fenced, the wait passes at once; fenced, it goes on once that fence's submission has been handed
//!   to the queue whole.
//! * Fences stay one timeline, reserved in submission order. A submission replayed while a lower fence
//!   is parked is handed to the queue without a signal; the next submission after which every fence up
//!   to some value has been handed signals it ([`Sched::commit`]).
//! * Safety valves, each counted: a present, a queue finalization, a CPU wait, a park's backlog past
//!   [`BACKLOG_MAX`], and [`DEFER_MAX`] unsignalled commits release every parked queue in fence order
//!   with their waits passed. A park longer than the park time is released too, with a `[RED]` line.
//! * A wait whose event is set by the CPU has no producer in the replay. An event word whose parks
//!   were released twice in a row by memory, with no signal of the replay in flight, is a CPU event: a
//!   later wait on it that does not hold is a gate, and the replay goes on at once. A gate that runs
//!   out of its time bans its word, back to parking.
//!
//! The replay is not held by the scheduler: every method that needs it takes it as `r`, because
//! [`Replay::run`] calls back into the scheduler while it runs and must pass itself on.

use std::collections::VecDeque;

/// Return points of the command lists that called a cut (`QS_NRET`).
pub const NRET: usize = 17;
/// Logical NVN queues the scheduler tracks.
pub const NQ: usize = 16;
/// Fences above `lo` handed whole, before they are dropped (`QS_NMARK`).
pub const NMARK: usize = 256;
/// Commits no signal covers yet (`QS_NDEF`).
pub const NDEF: usize = 64;
/// Event words a replayed signal is in flight for, at least (`QS_NEV0`).
pub const NEV0: usize = 256;
/// Unsignalled commits that release every park (`QS_DEFER_MAX`).
pub const DEFER_MAX: usize = 32;
/// A parked queue's backlog past this releases every park (`QS_BACKLOG_MAX`).
pub const BACKLOG_MAX: usize = 256;
/// Event words remembered for gate learning, reused in turn (`QS_NGW`).
pub const NGW: usize = 32;
/// Releases by memory in a row that make a word a CPU event (`QS_GATE_LEARN`).
pub const GATE_LEARN: i32 = 2;
/// A banned word is back to parking for good.
const GATE_BANNED: i32 = -1_000_000;

/// Why every park was released (`QS_NWHY`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    Present,
    Forget,
    CpuWait,
    Slots,
    Backlog,
    ParkTime,
    Program,
}

pub const NWHY: usize = 7;

impl Why {
    /// The C's `qs_why_name`.
    pub const fn name(self) -> &'static str {
        match self {
            Why::Present => "present",
            Why::Forget => "queue finalized",
            Why::CpuWait => "CPU wait",
            Why::Slots => "command buffers",
            Why::Backlog => "backlog",
            Why::ParkTime => "park time",
            Why::Program => "program finalized",
        }
    }
}

/// What a [`Replay::note`] says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Note {
    /// Parked.
    Park,
    /// Released by its wait.
    Release,
    /// Gated: the replay went on, the GPU waits.
    Gate,
    /// A wait that held at once.
    Pass,
    /// A valve released every park.
    Force,
}

/// Where a submission cut at a wait goes on: the record after the wait, and the return points of the
/// command lists that called it (innermost last).
#[derive(Clone, Copy)]
pub struct Cont {
    pub p: *const u8,
    pub nret: usize,
    pub ret: [*const u8; NRET],
}

impl Cont {
    pub const fn new() -> Cont {
        Cont { p: std::ptr::null(), nret: 0, ret: [std::ptr::null(); NRET] }
    }
}

impl Default for Cont {
    fn default() -> Cont {
        Cont::new()
    }
}

/// A `WAIT_SYNC` record and the fence its sync held when submitted (0: not fenced, the wait passes).
#[derive(Clone, Copy)]
pub struct Wsnap {
    pub rec: *const u8,
    pub fence: u64,
}

/// The wait a submission is parked at, or its first wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WaitKind {
    None,
    Event,
    Fence,
}

/// An event word: the game's memory, read through [`Replay::read`] and never through a reference.
pub type Word = *const u32;

/// A submission the game made on one NVN queue, in submission order.
pub struct Sub {
    pub serial: u64,
    /// 0: a queue-level wait (`wait_fence`), no commands.
    pub fence: u64,
    pub frame: u64,
    pub seq: u64,
    pub origin_ll: i32,
    /// The command handles, owned: dropped with the submission.
    pub h: Vec<*const u8>,
    /// Its `WAIT_SYNC` snapshots in replay order, owned, and the next one.
    pub ws: Vec<Wsnap>,
    pub wsi: usize,
    /// `nvnQueueWaitSync`: the fence its queue's later work waits for.
    pub wait_fence: u64,
    /// Replay goes on at handle `hi` (at `cont` when `resumed`).
    pub hi: usize,
    pub resumed: bool,
    pub cont: Cont,
    /// The wait it is parked at.
    pub wkind: WaitKind,
    pub word: Word,
    pub mode: u32,
    pub value: u32,
    pub wfence: u64,
    pub t_park: u64,
    /// Its first wait when no event signal comes before it: asked before replay.
    pub w0kind: WaitKind,
    pub w0word: Word,
    pub w0mode: u32,
    pub w0value: u32,
    pub w0fence: u64,
    /// The wait it was gated at last: asked again when the replay reaches it, and passes.
    pub gword: Word,
    pub gmode: u32,
    pub gvalue: u32,
    /// The wait asked last: a second ask of the same wait is not counted again.
    pub aword: Word,
    pub amode: u32,
    pub avalue: u32,
}

impl Sub {
    pub fn new() -> Sub {
        Sub {
            serial: 0,
            fence: 0,
            frame: 0,
            seq: 0,
            origin_ll: 0,
            h: Vec::new(),
            ws: Vec::new(),
            wsi: 0,
            wait_fence: 0,
            hi: 0,
            resumed: false,
            cont: Cont::new(),
            wkind: WaitKind::None,
            word: std::ptr::null(),
            mode: 0,
            value: 0,
            wfence: 0,
            t_park: 0,
            w0kind: WaitKind::None,
            w0word: std::ptr::null(),
            w0mode: 0,
            w0value: 0,
            w0fence: 0,
            gword: std::ptr::null(),
            gmode: 0,
            gvalue: 0,
            aword: std::ptr::null(),
            amode: 0,
            avalue: 0,
        }
    }
}

impl Default for Sub {
    fn default() -> Sub {
        Sub::new()
    }
}

/// One logical NVN queue. The front is the submission parked at its wait; the rest wait behind it.
#[derive(Default)]
pub struct Queue {
    pub serial: u64,
    pub subs: VecDeque<Box<Sub>>,
}

/// An event word as the replay leaves it, until its fence completes.
#[derive(Clone, Copy)]
struct Ev {
    word: Word,
    value: u32,
    fence: u64,
    /// The game's frame of the submission that replayed the signal.
    frame: u64,
}

/// An event word's releases by memory in a row: `GATE_LEARN` of them make it a CPU event.
#[derive(Clone, Copy)]
struct Gw {
    word: Word,
    cpu: i32,
}

/// The replay of one submission, and the clock and the words around it.
///
/// Only [`Replay::run`] may change the scheduler: it is the one that replays a submission and calls back
/// into it.
pub trait Replay {
    /// Replays `sub` from its start or its continuation. `true` when it parked: a wait said no.
    ///
    /// The waits of the submission are asked here, with the replay passed on:
    /// `sc.wait_event(self, Some(sub), w, mode, value)`.
    fn run(&mut self, sc: &mut Sched, sub: &mut Sub) -> bool;
    /// The last fence completed: its effects have landed.
    fn done(&mut self) -> u64;
    /// Now, in nanoseconds.
    fn now(&mut self) -> u64;
    /// Reads an event word. The one place the scheduler dereferences one.
    fn read(&mut self, w: Word) -> u32;
    /// A park ran past the park time: logged, then released.
    fn timeout(&mut self, _sub: &Sub) {}
    /// Optional: what happened to a submission. `sc` tells who passed a wait (`pass_*`) and why every
    /// park was released (`force_why`).
    fn note(&mut self, _sc: &Sched, _what: Note, _sub: Option<&Sub>) {}
    /// A wait of `sub` on a CPU event that does not hold: `true` when the GPU waits for it instead
    /// (the replay goes on), `false` to park.
    /// `sc` is for [`Sched::gate_ban`] and the park time.
    fn gate(&mut self, sc: &mut Sched, sub: &mut Sub, w: Word, mode: u32, value: u32) -> bool {
        let _ = (sc, sub, w, mode, value);
        false
    }
}

/// The queue scheduler.
pub struct Sched {
    q: Vec<Queue>,
    nq: usize,
    /// Every fence at or below this has been handed to the queue whole.
    pub lo: u64,
    /// The highest fence signalled.
    pub sig: u64,
    mark: Vec<u64>,
    def: Vec<u64>,
    /// The words a replayed signal is in flight for: open addressing by word, no deletions (stale
    /// entries go at a rebuild). A `HashMap` would not do: `nev` and `evpeak` count the stale words.
    ev: Vec<Ev>,
    evcap: usize,
    nev: usize,
    /// The most words in flight at a commit.
    pub evpeak: u32,
    gw: Vec<Gw>,
    ngw_next: usize,
    force: bool,
    seq: u64,
    pub park_ns: u64,
    pub n_park: u64,
    pub n_whole: u64,
    pub n_release: u64,
    pub n_gate: u64,
    pub n_force: [u64; NWHY],
    /// Waits that held when first asked (no park), and by whom.
    pub n_pass_queued: u64,
    pub n_pass_old: u64,
    pub n_pass_mem: u64,
    /// The wait that held at last, and from where: 1 queued this frame, 2 queued in an earlier frame,
    /// 3 memory.
    pub pass_word: Word,
    pub pass_mode: u32,
    pub pass_value: u32,
    pub pass_src: u32,
    /// The valve of the release in progress.
    pub force_why: Why,
}

impl Sched {
    pub fn new(park_ns: u64) -> Sched {
        Sched {
            q: Vec::new(),
            nq: 0,
            lo: 0,
            sig: 0,
            mark: Vec::new(),
            def: Vec::new(),
            ev: Vec::new(),
            evcap: 0,
            nev: 0,
            evpeak: 0,
            gw: Vec::new(),
            ngw_next: 0,
            force: false,
            seq: 0,
            park_ns,
            n_park: 0,
            n_whole: 0,
            n_release: 0,
            n_gate: 0,
            n_force: [0; NWHY],
            n_pass_queued: 0,
            n_pass_old: 0,
            n_pass_mem: 0,
            pass_word: std::ptr::null(),
            pass_mode: 0,
            pass_value: 0,
            pass_src: 0,
            force_why: Why::Present,
        }
    }

    // ---------- Fences ----------

    /// Fence `f`'s submission has been handed to the queue whole.
    fn whole(&self, f: u64) -> bool {
        f <= self.lo || self.mark.contains(&f)
    }

    /// A commit of fence `f` (`final_`: its submission's last part; otherwise the part before a
    /// wait): the timeline value its submit signals, 0 when none yet.
    pub fn commit(&mut self, r: &mut dyn Replay, f: u64, final_: bool) -> u64 {
        self.ev_peak(r);
        if final_ && f > self.lo && !self.whole(f) {
            if self.mark.len() < NMARK {
                self.mark.push(f);
            }
            // Raise lo over every fence handed whole, in order, until the next one is missing.
            let mut moved = true;
            while moved {
                moved = false;
                if let Some(i) = self.mark.iter().position(|&m| m == self.lo + 1) {
                    self.lo += 1;
                    self.mark.swap_remove(i);
                    moved = true;
                }
            }
        }
        if final_ && self.lo >= f && self.lo > self.sig {
            self.sig = self.lo;
            self.def.retain(|&d| d > self.sig);
            return self.sig;
        }
        if self.def.len() < NDEF {
            self.def.push(f);
        }
        0
    }

    /// The lowest fence a park holds back (`u64::MAX`: none).
    pub fn park_min(&self) -> u64 {
        let mut m = u64::MAX;
        for q in &self.q[..self.nq] {
            for s in q.subs.iter() {
                if s.fence != 0 && s.fence < m {
                    m = s.fence;
                }
            }
        }
        for &d in &self.def {
            if d < m {
                m = d;
            }
        }
        m
    }

    /// Some queue is parked.
    pub fn parked(&self) -> bool {
        self.q[..self.nq].iter().any(|q| !q.subs.is_empty())
    }

    // ---------- Events ----------

    /// The C's hash: the word's address, times the golden ratio, the top bits of the product.
    fn ev_slot(w: Word, cap: usize) -> usize {
        let x = ((w as usize as u64) >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        ((x >> 40) as usize) & (cap - 1)
    }

    fn ev_find(&self, w: Word) -> Option<&Ev> {
        if self.evcap == 0 {
            return None;
        }
        let mut i = Self::ev_slot(w, self.evcap);
        loop {
            let e = &self.ev[i];
            if e.word == w {
                return Some(e);
            }
            if e.word.is_null() {
                return None;
            }
            i = (i + 1) & (self.evcap - 1);
        }
    }

    /// The table again with only the words still in flight, in at least `cap` slots (grown so they
    /// fill a quarter at most).
    fn ev_rebuild(&mut self, r: &mut dyn Replay, cap: usize) {
        let d = r.done();
        let live = self.ev[..self.evcap].iter().filter(|e| !e.word.is_null() && e.fence > d).count();
        if live as u32 > self.evpeak {
            self.evpeak = live as u32;
        }
        let mut cap = cap.max(NEV0);
        while (live + 1) * 4 > cap {
            cap *= 2;
        }
        let mut n = vec![Ev { word: std::ptr::null(), value: 0, fence: 0, frame: 0 }; cap];
        for e in &self.ev[..self.evcap] {
            if e.word.is_null() || e.fence <= d {
                continue;
            }
            let mut k = Self::ev_slot(e.word, cap);
            while !n[k].word.is_null() {
                k = (k + 1) & (cap - 1);
            }
            n[k] = *e;
        }
        self.ev = n;
        self.evcap = cap;
        self.nev = live;
    }

    /// The word as the replay leaves it: a signal in flight counts with its value, else memory.
    pub fn ev_value(&self, r: &mut dyn Replay, w: Word) -> u32 {
        match self.ev_find(w).copied() {
            Some(e) if e.fence > r.done() => e.value,
            _ => r.read(w),
        }
    }

    /// The fence of the signal still in flight for the word, 0 when memory answers.
    pub fn ev_by(&self, r: &mut dyn Replay, w: Word) -> u64 {
        match self.ev_find(w).copied() {
            Some(e) if e.fence > r.done() => e.fence,
            _ => 0,
        }
    }

    /// The replay's view of the word is a queued signal.
    fn ev_inflight(&self, r: &mut dyn Replay, w: Word) -> bool {
        match self.ev_find(w).copied() {
            Some(e) => e.fence > r.done(),
            None => false,
        }
    }

    /// The words a replayed signal is in flight for now.
    fn ev_live(&mut self, r: &mut dyn Replay) -> u32 {
        if self.evcap == 0 {
            return 0;
        }
        let d = r.done();
        self.ev[..self.evcap].iter().filter(|e| !e.word.is_null() && e.fence > d).count() as u32
    }

    fn ev_peak(&mut self, r: &mut dyn Replay) {
        if self.nev > self.evpeak as usize {
            let n = self.ev_live(r);
            if n > self.evpeak {
                self.evpeak = n;
            }
        }
    }

    /// A signal replayed (`mode` 0 WRITE / 1 ADD): the value the word will hold once the current
    /// submission's effects land. `None`: a replay outside a worker job, which records nothing.
    pub fn event_replayed(&mut self, r: &mut dyn Replay, s: Option<&mut Sub>, w: Word, mode: u32, v: u32) {
        let Some(s) = s else { return };
        if s.fence == 0 {
            return;
        }
        let (fence, frame) = (s.fence, s.frame);
        let base = self.ev_value(r, w);
        if self.ev_find(w).is_none() {
            // Half full: rebuilt without the completed words, grown when they are many.
            if (self.nev + 1) * 2 > self.evcap {
                self.ev_rebuild(r, self.evcap);
            }
            let mut k = Self::ev_slot(w, self.evcap);
            while !self.ev[k].word.is_null() {
                k = (k + 1) & (self.evcap - 1);
            }
            self.ev[k] = Ev { word: w, value: 0, fence: 0, frame: 0 };
            self.nev += 1;
        }
        let mut k = Self::ev_slot(w, self.evcap);
        while self.ev[k].word != w {
            k = (k + 1) & (self.evcap - 1);
        }
        self.ev[k].value = if mode == 1 { base.wrapping_add(v) } else { v };
        self.ev[k].fence = fence;
        self.ev[k].frame = frame;
    }

    // ---------- Gate learning ----------

    fn gw_index(&mut self, w: Word, add: bool) -> Option<usize> {
        if let Some(i) = self.gw.iter().position(|g| g.word == w) {
            return Some(i);
        }
        if !add {
            return None;
        }
        if self.gw.len() < NGW {
            self.gw.push(Gw { word: w, cpu: 0 });
            return Some(self.gw.len() - 1);
        }
        // Reused in turn: an entry past the first NGW overwrites the one it lands on.
        let i = self.ngw_next % NGW;
        self.ngw_next += 1;
        self.gw[i] = Gw { word: w, cpu: 0 };
        Some(i)
    }

    /// A release by memory counts for the word; a release by a queued signal of the replay sets it
    /// back (the producer is GPU work the replay orders). A banned word counts up from its ban.
    fn gw_note(&mut self, w: Word, by_memory: bool) {
        let Some(i) = self.gw_index(w, by_memory) else { return };
        self.gw[i].cpu = if by_memory { self.gw[i].cpu + 1 } else { 0 };
    }

    /// Back to parking for good.
    pub fn gate_ban(&mut self, w: Word) {
        if let Some(i) = self.gw_index(w, false) {
            self.gw[i].cpu = GATE_BANNED;
        }
    }

    fn gw_cpu(&self, w: Word) -> bool {
        self.gw.iter().any(|g| g.word == w && g.cpu >= GATE_LEARN)
    }

    // ---------- Waits (asked by the replay at a WAIT record of a submission) ----------

    /// A CPU thread that waits for a fence a park holds back does not pass the wait here: its producer
    /// may already be on its way, and passing it ran the consumer before its producer.
    /// `None`: a replay outside a worker job, which passes.
    pub fn wait_event(&mut self, r: &mut dyn Replay, s: Option<&mut Sub>, w: Word, mode: u32, value: u32) -> bool {
        let Some(s) = s else { return true };
        if self.force {
            return true;
        }
        let again = s.aword == w && s.amode == mode && s.avalue == value;
        s.aword = w;
        s.amode = mode;
        s.avalue = value;
        if holds(self.ev_value(r, w), mode, value) {
            if !again {
                // Held at once: by whom.
                let e = self.ev_find(w).copied();
                let queued = e.is_some_and(|e| e.fence > r.done());
                let src = if queued {
                    let e = e.unwrap();
                    if e.frame < s.frame {
                        2
                    } else {
                        1
                    }
                } else {
                    3
                };
                if src == 1 {
                    self.n_pass_queued += 1;
                } else if src == 2 {
                    self.n_pass_old += 1;
                } else {
                    self.n_pass_mem += 1;
                }
                self.pass_word = w;
                self.pass_mode = mode;
                self.pass_value = value;
                self.pass_src = src;
                r.note(self, Note::Pass, Some(s));
            }
            return true;
        }
        if s.gword == w && s.gmode == mode && s.gvalue == value {
            return true;
        }
        if s.fence != 0 && self.gw_cpu(w) && r.gate(self, s, w, mode, value) {
            s.gword = w;
            s.gmode = mode;
            s.gvalue = value;
            self.n_gate += 1;
            // The note sees the wait as an event park, as the C sets it.
            s.wkind = WaitKind::Event;
            s.word = w;
            s.mode = mode;
            s.value = value;
            r.note(self, Note::Gate, Some(s));
            s.wkind = WaitKind::None;
            return true;
        }
        s.wkind = WaitKind::Event;
        s.word = w;
        s.mode = mode;
        s.value = value;
        s.t_park = r.now();
        false
    }

    fn fence_wait(&mut self, r: &mut dyn Replay, s: Option<&mut Sub>, f: u64) -> bool {
        let Some(s) = s else { return true };
        if self.force || f == 0 {
            return true;
        }
        if s.fence != 0 && f >= s.fence {
            return true;
        }
        if self.whole(f) {
            return true;
        }
        s.wkind = WaitKind::Fence;
        s.wfence = f;
        s.t_park = r.now();
        false
    }

    pub fn wait_sync(&mut self, r: &mut dyn Replay, s: Option<&mut Sub>, rec: *const u8) -> bool {
        let Some(s) = s else { return true };
        let (wsi, nws) = (s.wsi, s.ws.len());
        let mut i = if wsi < nws && s.ws[wsi].rec == rec { wsi } else { usize::MAX };
        if i == usize::MAX {
            i = s.ws.iter().position(|w| w.rec == rec).unwrap_or(usize::MAX);
        }
        if i == usize::MAX {
            // Not snapshotted (a replay outside a worker job): passes, as before.
            return true;
        }
        let fence = s.ws[i].fence;
        if !self.fence_wait(r, Some(&mut *s), fence) {
            return false;
        }
        s.wsi = i + 1;
        true
    }

    /// The wait the submission is parked at holds now.
    fn released(&mut self, r: &mut dyn Replay, wkind: WaitKind, word: Word, mode: u32, value: u32, wfence: u64) -> bool {
        match wkind {
            WaitKind::Event => holds(self.ev_value(r, word), mode, value),
            WaitKind::Fence => self.whole(wfence),
            WaitKind::None => true,
        }
    }

    // ---------- Scheduling ----------

    fn queue_of(&mut self, serial: u64) -> Option<usize> {
        for i in 0..self.nq {
            if self.q[i].serial == serial {
                return Some(i);
            }
        }
        for i in 0..self.nq {
            if self.q[i].subs.is_empty() {
                self.q[i].serial = serial;
                return Some(i);
            }
        }
        if self.nq == NQ {
            return None;
        }
        self.q.push(Queue { serial, subs: VecDeque::new() });
        self.nq += 1;
        Some(self.nq - 1)
    }

    /// Room for one more commit: `DEFER_MAX` unsignalled commits release everything first (their
    /// completion effects wait for a covering signal). Asked before a submission is taken off its
    /// queue's list, so the release keeps each queue's order.
    fn room(&mut self, r: &mut dyn Replay) -> bool {
        if self.force || self.def.len() < DEFER_MAX {
            return true;
        }
        self.force_all(r, Why::Slots);
        false
    }

    /// Replays `s` (nothing of its queue is parked ahead of it): `true` when it parked and became its
    /// queue's head. `qi`: the queue it goes back to, `None` for the C's scratch queue. What the C
    /// frees at the end of `qs_run_one` is dropped here.
    fn run_one(&mut self, r: &mut dyn Replay, qi: Option<usize>, mut s: Box<Sub>) -> bool {
        s.wkind = WaitKind::None;
        let parked = if s.fence == 0 {
            // A queue-level wait: nothing to replay.
            let wait_fence = s.wait_fence;
            !self.fence_wait(r, Some(&mut s), wait_fence)
        } else if s.hi == 0 && !s.resumed && s.w0kind != WaitKind::None && !self.force {
            // Its first wait, asked before any of it is replayed.
            let (w0kind, w0word, w0mode, w0value, w0fence) = (s.w0kind, s.w0word, s.w0mode, s.w0value, s.w0fence);
            let held = match w0kind {
                WaitKind::Event => self.wait_event(r, Some(&mut s), w0word, w0mode, w0value),
                WaitKind::Fence => self.fence_wait(r, Some(&mut s), w0fence),
                WaitKind::None => true,
            };
            if held {
                // It holds: the submission is replayed after all.
                r.run(self, &mut s)
            } else {
                // Parked whole: no cut, no commit.
                self.n_whole += 1;
                true
            }
        } else {
            r.run(self, &mut s)
        };
        if parked {
            self.n_park += 1;
            match qi {
                Some(i) => {
                    self.q[i].subs.push_front(s);
                    r.note(self, Note::Park, Some(&self.q[i].subs[0]));
                }
                // The C's scratch queue: the submission goes with it.
                None => r.note(self, Note::Park, Some(&s)),
            }
            return true;
        }
        false
    }

    /// Replays a queue's parked head and the submissions behind it until one parks again or none is
    /// left.
    fn drain_queue(&mut self, r: &mut dyn Replay, qi: usize) {
        while !self.q[qi].subs.is_empty() {
            if !self.room(r) {
                return;
            }
            let s = self.q[qi].subs.pop_front().unwrap();
            if self.run_one(r, Some(qi), s) {
                return;
            }
        }
    }

    /// A submission (or a queue-level wait) as the worker takes it from the game, in submission order.
    pub fn submit(&mut self, r: &mut dyn Replay, mut s: Box<Sub>) {
        self.seq += 1;
        s.seq = self.seq;
        let mut qi = self.queue_of(s.serial);
        if qi.is_none() {
            self.force_all(r, Why::Backlog);
            qi = self.queue_of(s.serial);
        }
        if let Some(i) = qi {
            if !self.q[i].subs.is_empty() {
                // Its queue is parked: behind it.
                self.q[i].subs.push_back(s);
                if self.q[i].subs.len() > BACKLOG_MAX {
                    self.force_all(r, Why::Backlog);
                }
                return;
            }
        }
        self.room(r);
        let Some(i) = qi else {
            // Cannot happen: NQ queues all parked, and the release above freed one.
            let f = self.force;
            self.force = true;
            self.run_one(r, None, s);
            self.force = f;
            return;
        };
        self.run_one(r, Some(i), s);
    }

    /// Parked queues whose wait holds now go on (in turn, until nothing more moves); a park past
    /// `park_ns` is released with its wait passed. Returns how many went on.
    pub fn poll(&mut self, r: &mut dyn Replay) -> usize {
        let mut n = 0;
        let mut moved = true;
        while moved {
            moved = false;
            let mut i = 0;
            while i < self.nq {
                // By index, and the head read again each time: a release replays and drains, and the
                // array may have changed under the walk.
                if self.q[i].subs.is_empty() {
                    i += 1;
                    continue;
                }
                let (wkind, word, mode, value, wfence, t_park) = {
                    let s = self.q[i].subs.front().unwrap();
                    (s.wkind, s.word, s.mode, s.value, s.wfence, s.t_park)
                };
                let ok = self.released(r, wkind, word, mode, value, wfence);
                if !ok && self.park_ns != 0 && r.now().wrapping_sub(t_park) > self.park_ns {
                    if !self.room(r) {
                        n += 1;
                        moved = true;
                        i += 1;
                        continue;
                    }
                    r.timeout(&self.q[i].subs[0]);
                    if wkind == WaitKind::Event {
                        self.gw_note(word, false);
                    }
                    self.n_force[Why::ParkTime as usize] += 1;
                    // Released: the rest of this submission runs with its waits passed, then its queue
                    // goes on (a later submission's wait may park it again).
                    let s = self.q[i].subs.pop_front().unwrap();
                    let f = self.force;
                    self.force = true;
                    self.run_one(r, Some(i), s);
                    self.force = f;
                    self.drain_queue(r, i);
                    n += 1;
                    moved = true;
                    i += 1;
                    continue;
                }
                if !ok {
                    i += 1;
                    continue;
                }
                if wkind == WaitKind::Event {
                    let by_memory = !self.ev_inflight(r, word);
                    self.gw_note(word, by_memory);
                }
                self.n_release += 1;
                n += 1;
                moved = true;
                r.note(self, Note::Release, Some(&self.q[i].subs[0]));
                self.drain_queue(r, i);
                i += 1;
            }
        }
        n
    }

    /// Every parked submission replayed now, lowest fence first, with its waits passed: the order the
    /// replay had before waits were honoured.
    pub fn force_all(&mut self, r: &mut dyn Replay, why: Why) {
        if self.force || !self.parked() {
            return;
        }
        self.n_force[why as usize] += 1;
        self.force_why = why;
        r.note(self, Note::Force, None);
        self.force = true;
        loop {
            let mut best = usize::MAX;
            for i in 0..self.nq {
                if self.q[i].subs.is_empty() {
                    continue;
                }
                if best == usize::MAX || self.q[i].subs[0].seq < self.q[best].subs[0].seq {
                    best = i;
                }
            }
            if best == usize::MAX {
                break;
            }
            let s = self.q[best].subs.pop_front().unwrap();
            self.run_one(r, Some(best), s);
        }
        self.force = false;
    }

    // ---------- Read access for the stats line and the tests ----------

    pub fn nmark(&self) -> usize {
        self.mark.len()
    }

    pub fn ndef(&self) -> usize {
        self.def.len()
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn nq(&self) -> usize {
        self.nq
    }
}

/// `NVNeventWaitMode`: mode 0 is exact equality, any other wraps and takes "at or after".
pub fn holds(cur: u32, mode: u32, target: u32) -> bool {
    if mode == 0 {
        cur == target
    } else {
        cur.wrapping_sub(target) < 0x8000_0000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One step of a submission's replay, as the worker's `run` would take it.
    #[derive(Clone)]
    enum Step {
        /// A signal of an event word, as OP_SIGNAL_EVENT replays it.
        Signal(Word, u32, u32),
        /// A wait asked of the scheduler.
        Wait(Word, u32, u32),
        /// A part commit: the part before a wait.
        Part,
        /// Asks the scheduler what a park holds back.
        ParkMin,
    }

    /// A stand-in replay: the words live in a `Vec`, the clock and the completed fence are numbers the
    /// test moves, and each submission has a list of steps to replay.
    struct Fake {
        mem: Vec<u32>,
        now: u64,
        done: u64,
        runs: usize,
        gates: Vec<Word>,
        timeouts: Vec<u64>,
        park_mins: Vec<u64>,
        no_gate: bool,
        plans: Vec<(u64, Vec<Step>)>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                mem: Vec::new(),
                now: 0,
                done: 0,
                runs: 0,
                gates: Vec::new(),
                timeouts: Vec::new(),
                park_mins: Vec::new(),
                no_gate: false,
                plans: Vec::new(),
            }
        }
        fn word(&mut self, v: u32) -> Word {
            self.mem.push(v);
            (self.mem.len() - 1) as Word
        }
        fn plan(&mut self, fence: u64, steps: Vec<Step>) {
            self.plans.push((fence, steps));
        }
    }

    impl Replay for Fake {
        fn run(&mut self, sc: &mut Sched, sub: &mut Sub) -> bool {
            self.runs += 1;
            // The submission's sync waits, as the worker's replay asks them.
            while sub.wsi < sub.ws.len() {
                let rec = sub.ws[sub.wsi].rec;
                if !sc.wait_sync(self, Some(sub), rec) {
                    return true;
                }
            }
            let fence = sub.fence;
            // The plan runs once: the rest of a cut submission is what is left of it.
            let steps = match self.plans.iter().position(|(f, _)| *f == fence) {
                Some(i) => self.plans.remove(i).1,
                None => Vec::new(),
            };
            for st in steps {
                match st {
                    Step::Signal(w, m, v) => sc.event_replayed(self, Some(sub), w, m, v),
                    Step::Wait(w, m, v) => {
                        if !sc.wait_event(self, Some(sub), w, m, v) {
                            return true;
                        }
                    }
                    Step::Part => {
                        sc.commit(self, fence, false);
                    }
                    Step::ParkMin => self.park_mins.push(sc.park_min()),
                }
            }
            sc.commit(self, fence, true);
            false
        }
        fn done(&mut self) -> u64 {
            self.done
        }
        fn now(&mut self) -> u64 {
            self.now
        }
        fn read(&mut self, w: Word) -> u32 {
            self.mem[w as usize]
        }
        fn timeout(&mut self, sub: &Sub) {
            self.timeouts.push(sub.fence);
        }
        fn gate(&mut self, _sc: &mut Sched, _sub: &mut Sub, w: Word, _mode: u32, _value: u32) -> bool {
            if self.no_gate {
                return false;
            }
            self.gates.push(w);
            true
        }
    }

    fn sub(serial: u64, fence: u64) -> Box<Sub> {
        let mut s = Box::new(Sub::new());
        s.serial = serial;
        s.fence = fence;
        s
    }

    fn event_wait(s: &mut Sub, w: Word, value: u32) {
        s.w0kind = WaitKind::Event;
        s.w0word = w;
        s.w0value = value;
    }

    #[test]
    fn the_predicate_is_equality_or_a_wrapping_at_or_after() {
        assert!(holds(5, 0, 5));
        assert!(!holds(6, 0, 5));
        // wraps: 0 - 1 is 0xffff_ffff, past the half way mark
        assert!(!holds(0, 1, 1));
        assert!(holds(1, 1, 1));
        assert!(holds(0x7fff_ffff, 1, 0));
        assert!(!holds(0x8000_0000, 1, 0));
    }

    #[test]
    fn a_commit_hands_fences_out_of_order_and_signals_the_covered_one() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        // 3 commits before 1 and 2: only 3 is whole, and it signals nothing (lo is still 0)
        assert_eq!(sc.commit(&mut f, 3, true), 0);
        assert_eq!(sc.lo, 0);
        assert_eq!(sc.nmark(), 1);
        assert_eq!(sc.commit(&mut f, 1, true), 1);
        assert_eq!(sc.commit(&mut f, 2, true), 3);
        assert_eq!(sc.lo, 3);
        assert_eq!(sc.sig, 3);
        assert_eq!(sc.nmark(), 0);
        // a part, then its rest: the part commits nothing, the rest signals
        assert_eq!(sc.commit(&mut f, 4, false), 0);
        assert_eq!(sc.commit(&mut f, 4, true), 4);
        assert_eq!(sc.sig, 4);
    }

    #[test]
    fn the_thirty_third_deferred_commit_releases_every_park() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        let mut s = sub(1, 1);
        event_wait(&mut s, w, 9);
        sc.submit(&mut f, s);
        assert_eq!(sc.n_park, 1);
        for i in 0..DEFER_MAX as u64 {
            sc.commit(&mut f, 100 + i, false);
        }
        assert_eq!(sc.ndef(), DEFER_MAX);
        // the next submission finds no room and releases every park
        sc.submit(&mut f, sub(2, 2));
        assert_eq!(sc.n_force[Why::Slots as usize], 1);
        assert!(!sc.parked());
    }

    #[test]
    fn a_commit_past_the_mark_bound_is_dropped() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        // descending: nothing is lo + 1, so the marks fill and lo stays
        for i in (9..=(NMARK + 8) as u64).rev() {
            sc.commit(&mut f, i, true);
        }
        assert_eq!(sc.nmark(), NMARK);
        assert_eq!(sc.lo, 0);
        // past the bound the commit is dropped, not stored over the end
        sc.commit(&mut f, 8, true);
        assert_eq!(sc.nmark(), NMARK);
    }

    #[test]
    fn a_consumer_before_its_producer_on_two_queues_waits_and_then_goes_on() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        // queue 5 waits for an event queue 1 has not signalled yet
        let mut c = sub(5, 10);
        event_wait(&mut c, w, 7);
        sc.submit(&mut f, c);
        assert_eq!(sc.n_park, 1);
        assert_eq!(sc.n_whole, 1);
        assert!(sc.parked());
        // queue 1 signals it: the wait now holds and the parked queue goes on
        f.mem[0] = 7;
        sc.submit(&mut f, sub(1, 11));
        assert_eq!(sc.poll(&mut f), 1);
        assert_eq!(sc.n_park, 1);
        assert!(!sc.parked());
        assert_eq!(sc.n_release, 1);
    }

    #[test]
    fn a_wait_at_the_start_parks_whole_and_one_after_a_signal_is_cut() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        let mut whole = sub(1, 10);
        event_wait(&mut whole, w, 3);
        sc.submit(&mut f, whole);
        // parked before any of it was replayed: no cut, no commit
        assert_eq!(sc.n_whole, 1);
        assert_eq!(sc.sig, 0);
        assert_eq!(sc.ndef(), 0);
        assert_eq!(f.runs, 0);
        // the same wait once the replay has started is asked by run, and cuts there
        f.plan(11, vec![Step::Wait(w, 0, 3)]);
        let mut cut = sub(2, 11);
        cut.h.push(std::ptr::null());
        cut.hi = 1;
        sc.submit(&mut f, cut);
        assert_eq!(f.runs, 1);
        assert_eq!(sc.n_whole, 1);
        assert!(sc.parked());
    }

    #[test]
    fn a_cut_submission_commits_its_part_and_goes_on_after_the_release() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        // the part before the wait is committed, then the wait parks the submission
        f.plan(1, vec![Step::Part, Step::Wait(w, 0, 5)]);
        sc.submit(&mut f, sub(1, 1));
        assert_eq!(sc.n_park, 1);
        assert_eq!(sc.ndef(), 1);
        assert_eq!(sc.sig, 0);
        // the word holds: the rest runs and commits the submission whole
        f.mem[0] = 5;
        assert_eq!(sc.poll(&mut f), 1);
        assert!(!sc.parked());
        assert_eq!(sc.sig, 1);
        assert_eq!(sc.ndef(), 0);
    }

    #[test]
    fn a_first_wait_that_holds_is_replayed_after_all() {
        let mut f = Fake::new();
        let w = f.word(3);
        let mut sc = Sched::new(0);
        // an event its memory already holds
        let mut s = sub(1, 1);
        event_wait(&mut s, w, 3);
        sc.submit(&mut f, s);
        assert_eq!(f.runs, 1);
        assert_eq!(sc.n_whole, 0);
        assert_eq!(sc.n_park, 0);
        // and a fence already handed whole
        sc.commit(&mut f, 5, true);
        let mut s = sub(2, 6);
        s.w0kind = WaitKind::Fence;
        s.w0fence = 5;
        sc.submit(&mut f, s);
        assert_eq!(f.runs, 2);
        assert_eq!(sc.n_whole, 0);
        assert_eq!(sc.n_park, 0);
    }

    #[test]
    fn a_sync_never_fenced_passes_and_a_fenced_one_waits() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        let rec = 1usize;
        let mut s = sub(1, 5);
        s.ws.push(Wsnap { rec: rec as *const u8, fence: 0 });
        sc.submit(&mut f, s);
        assert!(!sc.parked());
        let mut s = sub(1, 6);
        s.ws.push(Wsnap { rec: rec as *const u8, fence: 4 });
        sc.submit(&mut f, s);
        assert!(sc.parked());
        assert_eq!(sc.n_park, 1);
    }

    #[test]
    fn a_queue_level_wait_parks_and_a_fence_hand_whole_releases_it() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        let mut s = sub(2, 0);
        s.wait_fence = 9;
        sc.submit(&mut f, s);
        assert_eq!(sc.n_park, 1);
        assert!(sc.parked());
        sc.commit(&mut f, 9, true);
        assert_eq!(sc.poll(&mut f), 1);
        assert!(!sc.parked());
    }

    #[test]
    fn a_present_releases_every_park_and_a_park_past_its_time_is_released() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(100);
        let mut s = sub(3, 4);
        event_wait(&mut s, w, 1);
        sc.submit(&mut f, s);
        assert_eq!(sc.n_park, 1);
        sc.force_all(&mut f, Why::Present);
        assert!(!sc.parked());
        assert_eq!(sc.n_force[Why::Present as usize], 1);

        let mut s = sub(3, 4);
        event_wait(&mut s, w, 1);
        sc.submit(&mut f, s);
        f.now = 101;
        assert_eq!(sc.poll(&mut f), 1);
        assert!(!sc.parked());
        assert_eq!(sc.n_force[Why::ParkTime as usize], 1);
        assert_eq!(f.timeouts, vec![4]);
    }

    #[test]
    fn a_word_released_twice_by_memory_is_gated_and_then_banned() {
        let mut f = Fake::new();
        let w = f.word(9);
        let mut sc = Sched::new(0);
        // two parks released by memory in a row make the word a CPU event
        for fence in [1u64, 2] {
            f.mem[0] = 0;
            let mut s = sub(1, fence);
            event_wait(&mut s, w, 9);
            sc.submit(&mut f, s);
            f.mem[0] = 9;
            assert_eq!(sc.poll(&mut f), 1);
        }
        assert!(sc.gw_cpu(w));
        // a later wait that does not hold is a gate: the replay goes on
        f.mem[0] = 0;
        let mut s = sub(1, 3);
        event_wait(&mut s, w, 9);
        sc.submit(&mut f, s);
        assert!(!sc.parked());
        assert_eq!(sc.n_gate, 1);
        assert_eq!(f.gates, vec![w]);
        // banned: back to parking for good, on another value of the same word
        sc.gate_ban(w);
        let mut s = sub(1, 4);
        event_wait(&mut s, w, 8);
        sc.submit(&mut f, s);
        assert!(sc.parked());
        assert_eq!(sc.n_gate, 1);
    }

    #[test]
    fn a_gate_refused_parks_instead() {
        let mut f = Fake::new();
        f.no_gate = true;
        let w = f.word(9);
        let mut sc = Sched::new(0);
        for fence in [1u64, 2] {
            f.mem[0] = 0;
            let mut s = sub(1, fence);
            event_wait(&mut s, w, 9);
            sc.submit(&mut f, s);
            f.mem[0] = 9;
            assert_eq!(sc.poll(&mut f), 1);
        }
        assert!(sc.gw_cpu(w));
        f.mem[0] = 0;
        let mut s = sub(1, 3);
        event_wait(&mut s, w, 9);
        sc.submit(&mut f, s);
        assert!(sc.parked());
        assert_eq!(sc.n_gate, 0);
    }

    #[test]
    fn a_gate_is_asked_from_inside_run() {
        let mut f = Fake::new();
        let w = f.word(9);
        let mut sc = Sched::new(0);
        // two parks released by memory in a row make the word a CPU event
        for fence in [1u64, 2] {
            f.mem[0] = 0;
            let mut s = sub(1, fence);
            event_wait(&mut s, w, 9);
            sc.submit(&mut f, s);
            f.mem[0] = 9;
            assert_eq!(sc.poll(&mut f), 1);
        }
        // a wait run itself asks, on that word and one that does not hold, is gated
        f.mem[0] = 0;
        let before = f.runs;
        f.plan(3, vec![Step::Wait(w, 0, 9)]);
        sc.submit(&mut f, sub(2, 3));
        assert_eq!(f.runs, before + 1);
        assert!(!sc.parked());
        assert_eq!(sc.n_gate, 1);
        assert_eq!(f.gates, vec![w]);
    }

    #[test]
    fn a_wait_asked_inside_run_sees_memory_and_a_signal_run_replayed() {
        let mut f = Fake::new();
        let mem = f.word(0);
        let sig = f.word(0);
        let mut sc = Sched::new(0);
        // run signals one word, then waits on it and on one only memory has
        f.plan(1, vec![Step::Signal(sig, 0, 7), Step::Wait(sig, 0, 7), Step::Wait(mem, 0, 3)]);
        f.mem[0] = 3;
        sc.submit(&mut f, sub(1, 1));
        assert_eq!(f.runs, 1);
        assert_eq!(sc.n_park, 0);
        // one held by the signal run replayed, one by memory
        assert_eq!(sc.n_pass_queued, 1);
        assert_eq!(sc.n_pass_mem, 1);
        assert_eq!(sc.pass_src, 3);
    }

    #[test]
    fn sixteen_queues_park_and_a_submission_on_a_seventeenth_releases_them() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        for q in 1..=16u64 {
            let mut s = sub(q, q);
            event_wait(&mut s, w, 99);
            sc.submit(&mut f, s);
        }
        assert_eq!(sc.nq(), NQ);
        assert_eq!(sc.n_park, 16);
        // the 17th queue: no room, so every park is released with its waits passed
        sc.submit(&mut f, sub(17, 17));
        assert_eq!(sc.n_force[Why::Backlog as usize], 1);
        assert!(!sc.parked());
    }

    #[test]
    fn the_event_table_keeps_the_c_s_hash_and_grows_at_half_full() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        assert_eq!(Sched::ev_slot(0x1000usize as Word, 256), Sched::ev_slot(0x1000usize as Word, 256));
        // a different address hashes elsewhere
        assert_ne!(Sched::ev_slot(0x1000usize as Word, 256), Sched::ev_slot(0x1004usize as Word, 256));
        // the table starts at NEV0 and never below
        sc.ev_rebuild(&mut f, 1);
        assert_eq!(sc.evcap, NEV0);
        assert_eq!(sc.nev, 0);
        let fill = |sc: &mut Sched, n: usize| {
            for i in 0..n {
                sc.ev[i] = Ev { word: i as Word, value: 0, fence: 1, frame: 0 };
            }
            sc.nev = n;
        };
        // a quarter full stays; past it the table doubles
        fill(&mut sc, 63);
        sc.ev_rebuild(&mut f, sc.evcap);
        assert_eq!(sc.evcap, NEV0);
        fill(&mut sc, 64);
        sc.ev_rebuild(&mut f, sc.evcap);
        assert_eq!(sc.evcap, NEV0 * 2);
        // a rebuild drops the words whose fence has completed
        for i in 0..sc.evcap {
            sc.ev[i] = Ev { word: std::ptr::null(), value: 0, fence: 0, frame: 0 };
        }
        sc.ev[0] = Ev { word: 7usize as Word, value: 1, fence: 5, frame: 0 };
        sc.nev = 1;
        f.done = 6;
        sc.ev_rebuild(&mut f, sc.evcap);
        assert_eq!(sc.nev, 0);
        assert!(sc.ev_find(7usize as Word).is_none());
    }

    #[test]
    fn a_replayed_signal_is_seen_by_a_wait_on_its_word() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        let mut s = sub(1, 5);
        s.frame = 2;
        sc.event_replayed(&mut f, Some(&mut s), w, 0, 4);
        assert_eq!(sc.ev_value(&mut f, w), 4);
        assert!(sc.ev_inflight(&mut f, w));
        // a wait on it passes at once, counted as queued from this frame
        assert!(sc.wait_event(&mut f, Some(&mut s), w, 0, 4));
        assert_eq!(sc.n_pass_queued, 1);
        // once the fence is done the word is memory again
        f.done = 5;
        assert!(!sc.ev_inflight(&mut f, w));
    }

    #[test]
    fn a_gate_learning_word_counts_releases_by_memory_and_not_by_signal() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        sc.gw_note(w, true);
        assert!(!sc.gw_cpu(w));
        sc.gw_note(w, true);
        assert!(sc.gw_cpu(w));
        // a release by a queued signal sets it back
        sc.gw_note(w, false);
        assert!(!sc.gw_cpu(w));
        // thirty two entries are reused in turn
        for i in 0..40 {
            sc.gw_note(i as Word, true);
        }
        assert_eq!(sc.gw.len(), NGW);
    }

    #[test]
    fn a_second_ask_of_the_same_wait_is_not_counted_again() {
        let mut f = Fake::new();
        let w = f.word(4);
        let w2 = f.word(4);
        let mut sc = Sched::new(0);
        let mut s = sub(1, 1);
        assert!(sc.wait_event(&mut f, Some(&mut s), w, 0, 4));
        assert_eq!(sc.n_pass_mem, 1);
        assert!(sc.wait_event(&mut f, Some(&mut s), w, 0, 4));
        assert_eq!(sc.n_pass_mem, 1);
        // another word is another wait
        assert!(sc.wait_event(&mut f, Some(&mut s), w2, 0, 4));
        assert_eq!(sc.n_pass_mem, 2);
    }

    #[test]
    fn a_parked_queue_takes_submissions_behind_it_and_over_its_backlog_releases() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        let mut s = sub(1, 1);
        event_wait(&mut s, w, 9);
        sc.submit(&mut f, s);
        for i in 0..BACKLOG_MAX - 1 {
            sc.submit(&mut f, sub(1, 100 + i as u64));
        }
        // the queue holds the park and the backlog behind it, in order
        assert_eq!(sc.q[0].subs.len(), BACKLOG_MAX);
        assert_eq!(sc.q[0].subs[0].fence, 1);
        assert_eq!(sc.q[0].subs[1].fence, 100);
        assert_eq!(sc.n_force[Why::Backlog as usize], 0);
        // one more goes past the bound and releases every park
        sc.submit(&mut f, sub(1, 999));
        assert_eq!(sc.n_force[Why::Backlog as usize], 1);
        assert!(!sc.parked());
    }

    #[test]
    fn park_min_is_the_lowest_fence_a_park_or_a_commit_holds_back() {
        let mut f = Fake::new();
        let mut sc = Sched::new(0);
        assert_eq!(sc.park_min(), u64::MAX);
        let mut s = sub(1, 7);
        s.w0kind = WaitKind::Fence;
        s.w0fence = 3;
        sc.submit(&mut f, s);
        assert_eq!(sc.park_min(), 7);
        sc.commit(&mut f, 9, false);
        assert_eq!(sc.park_min(), 7);
        sc.commit(&mut f, 2, false);
        assert_eq!(sc.park_min(), 2);
    }

    #[test]
    fn park_min_asked_from_inside_run_sees_what_waits_behind() {
        let mut f = Fake::new();
        let w = f.word(0);
        let mut sc = Sched::new(0);
        let mut s = sub(1, 1);
        event_wait(&mut s, w, 9);
        sc.submit(&mut f, s);
        sc.submit(&mut f, sub(1, 2));
        sc.submit(&mut f, sub(1, 3));
        assert_eq!(sc.q[0].subs.len(), 3);
        // the release replays the head, which asks what a park holds back
        f.plan(1, vec![Step::ParkMin]);
        f.mem[0] = 9;
        assert_eq!(sc.poll(&mut f), 1);
        // the head is already off the list: what is left behind is fences 2 and 3
        assert_eq!(f.park_mins, vec![2]);
    }
}
