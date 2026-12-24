//! How a buffer texture bound to a texel buffer slot is read, as pure logic.
//!
//! A read-only buffer texture of up to 1 MiB is read through a copy of the CPU's
//! bytes taken when its draw or dispatch is recorded: the game may refill the
//! buffer for its next frame before the GPU has drawn this one. That copy is
//! wrong for a buffer the GPU itself writes earlier in the same work, so a store
//! through a storage texel buffer is kept as a GPU write of that range, and while
//! such a write is not done a read-only texel buffer over the range is not read
//! through the CPU's copy.

/// Where a texel buffer's bytes are read from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Path {
    /// An empty texel buffer.
    None,
    /// A view of guest memory.
    Place,
    /// A view of the CPU's copy.
    Cpu,
    /// A view of a copy the GPU makes.
    Gpu,
}

/// The largest buffer read through a copy where it could be viewed in place.
pub const COPY_MAX: u64 = 1 << 20;

/// Memo entries: one per texture ID and shape a draw asks for.
pub const MEMO_N: usize = 64;

/// Submissions a watched range must be quiet for to become static.
pub const QUIET: u16 = 8;

/// Writes a watched range takes before it is refilled and copied for good.
pub const WRITES: u8 = 4;

/// Submissions a range must be looked at in to be kept when the table rebuilds.
pub const STALE: u64 = 64;

/// A GPU write as the tracker keeps it: `[lo, hi)`, its submission's fence (0:
/// the submission being recorded), `tb`: a storage texel buffer's stores. True
/// when it is such a write, overlaps `[a, b)` and is not done (`done`: the
/// newest completed fence).
pub fn gw_pending(lo: u64, hi: u64, fence: u64, tb: bool, a: u64, b: u64, done: u64) -> bool {
    tb && (fence == 0 || fence > done) && lo < b && hi > a
}

/// A storage buffer binding the shader may store into. True when its stores are
/// kept as a storage texel buffer's. `size`: the binding's own size (0: bound to
/// the end of its chunk, marked over the device's whole storage range); `sw`:
/// the diagnostic switch, else true.
pub fn sb_tb(size: u64, sw: bool) -> bool {
    sw && size != 0
}

/// `storage`: a storage texel buffer binding; `placed`: all of it is in placed
/// guest memory; `aligned`: its offset there is one the device can view;
/// `copy_sw`: the copy switch; `gw`: a storage texel buffer's write over it is
/// pending; `in_pass`: a draw pass is open.
pub fn path(
    storage: bool,
    bytes: u64,
    placed: bool,
    aligned: bool,
    copy_sw: bool,
    gw: bool,
    in_pass: bool,
) -> Path {
    let viewable = placed && aligned;
    let copyable = !storage && bytes != 0 && bytes <= COPY_MAX;
    if copyable && gw {
        return if viewable {
            Path::Place
        } else if placed && !in_pass {
            Path::Gpu
        } else {
            Path::Cpu
        };
    }
    if copyable && (!viewable || copy_sw) {
        return Path::Cpu;
    }
    if viewable {
        return Path::Place;
    }
    // A read-only buffer over 1 MiB that cannot be viewed is read through the
    // CPU's copy as well, kept once per submission, instead of as an empty
    // texel buffer.
    if !storage && bytes != 0 {
        Path::Cpu
    } else {
        Path::None
    }
}

/// A buffer texture read through an image binding: true for the GPU's copy. Only
/// while a storage texel buffer's stores over the range are pending (`gw`), and
/// only when the copy can be made and read: `switches`, `shape` (1D or 2D rows),
/// `cls` (the format's numeric class is the binding's), `fits` (an image the
/// device takes), `placed` (all of it in placed guest memory), `grid` (its
/// offset there a multiple of the texel size).
pub fn img_choice(
    switches: bool,
    shape: bool,
    cls: bool,
    fits: bool,
    gw: bool,
    placed: bool,
    grid: bool,
) -> bool {
    switches && gw && shape && cls && fits && placed && grid
}

/// A copy of the CPU's bytes kept for the submission may be bound again only in
/// the submission that made it: its scratch memory retires with that
/// submission's fence. `sub` is a count of the submissions recorded.
pub fn copy_live(made_sub: u64, cur_sub: u64) -> bool {
    made_sub == cur_sub
}

#[derive(Clone, Copy)]
struct MemoEntry {
    tid: i32,
    dim: u8,
    gpu: bool,
    fresh: bool,
}

/// The answers of one draw or dispatch, by texture ID and shape. A draw asks two
/// or three times for a binding, and a store the draw's own earlier binding
/// records changes what the tracker says in between: the first answer holds for
/// the draw. `fresh`: the copy was made, or found made this frame and not
/// written over since, when the draw's images were made; only then is it bound.
/// A full memo answers the row image for what it cannot hold.
pub struct Memo {
    n: usize,
    e: [MemoEntry; MEMO_N],
}

impl Memo {
    /// An empty memo.
    pub fn new() -> Memo {
        Memo {
            n: 0,
            e: [MemoEntry {
                tid: 0,
                dim: 0,
                gpu: false,
                fresh: false,
            }; MEMO_N],
        }
    }

    /// Forget every answer.
    pub fn reset(&mut self) {
        self.n = 0;
    }

    /// The entry for (`tid`, `dim`), if any.
    pub fn find(&self, tid: i32, dim: u8) -> Option<usize> {
        (0..self.n).find(|&i| self.e[i].tid == tid && self.e[i].dim == dim)
    }

    /// Record an answer; its index, or None when the memo is full.
    pub fn put(&mut self, tid: i32, dim: u8, gpu: bool) -> Option<usize> {
        if self.n == MEMO_N {
            return None;
        }
        self.e[self.n] = MemoEntry {
            tid,
            dim,
            gpu,
            fresh: false,
        };
        self.n += 1;
        Some(self.n - 1)
    }

    /// Mark the entry's copy as made this frame, so it may be bound.
    pub fn fresh(&mut self, tid: i32, dim: u8) {
        if let Some(i) = self.find(tid, dim) {
            if self.e[i].gpu {
                self.e[i].fresh = true;
            }
        }
    }

    /// The answer of entry `i`: the GPU's copy.
    pub fn gpu(&self, i: usize) -> bool {
        self.e[i].gpu
    }

    /// True when the entry's GPU copy was made and is still bindable.
    pub fn bind_gpu(&self, tid: i32, dim: u8) -> bool {
        match self.find(tid, dim) {
            Some(i) => self.e[i].gpu && self.e[i].fresh,
            None => false,
        }
    }
}

impl Default for Memo {
    fn default() -> Memo {
        Memo::new()
    }
}

/// What a watched range has settled into.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    /// Being watched for CPU writes.
    #[default]
    Watch,
    /// Quiet enough to view in place.
    Static,
    /// Refilled by the game; copied for good.
    Dynamic,
}

/// One watched range, as the dirty tracker keeps it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Static {
    pub addr: u64,
    pub n: u64,
    pub stamp: u64,
    pub sub: u64,
    pub gseq: u64,
    pub quiet: u16,
    pub writes: u8,
    pub state: State,
}

impl Static {
    /// A range seen for the first time in submission `sub`: watched from now on.
    /// The caller stamps it and protects its pages.
    pub fn start(addr: u64, n: u64, sub: u64) -> Static {
        Static {
            addr,
            n,
            stamp: 0,
            sub,
            gseq: 0,
            quiet: 0,
            writes: 0,
            state: State::Watch,
        }
    }

    /// The range bound again in submission `sub`; `wrote`: the CPU wrote it since
    /// its stamp (an untracked range counts as written). Looked at once a
    /// submission: later bindings in the same submission take the same answer,
    /// unless `gpu`: a GPU write over the range counts as a write at once.
    /// Returns (view it in place, protect its pages again).
    pub fn step(&mut self, sub: u64, wrote: bool, gpu: bool) -> (bool, bool) {
        if self.sub == sub && !gpu {
            return (self.state == State::Static, false);
        }
        self.sub = sub;
        let wrote = wrote || gpu;
        match self.state {
            State::Static => {
                if wrote {
                    self.state = State::Dynamic;
                    (false, false)
                } else {
                    (true, false)
                }
            }
            State::Watch => {
                if wrote {
                    self.quiet = 0;
                    self.writes = self.writes.wrapping_add(1);
                    if self.writes >= WRITES {
                        self.state = State::Dynamic;
                        (false, false)
                    } else {
                        (false, true)
                    }
                } else {
                    self.quiet = self.quiet.wrapping_add(1);
                    if self.quiet >= QUIET {
                        self.state = State::Static;
                        (true, false)
                    } else {
                        (false, false)
                    }
                }
            }
            State::Dynamic => (false, false),
        }
    }
}

/// The table of watched ranges: open addressing by address and size, linear
/// probing. A game that binds texel buffers sub-allocated from a ring would fill
/// it for the session with ranges seen once; when it is full it is rebuilt
/// (at most once a submission) without the ranges not looked at in `STALE`
/// submissions and without the refilled ones.
pub struct Table {
    e: Vec<Static>,
    cap: u32,
    max: u32,
    n: u32,
    rebuilt_sub: u64,
    full: u64,
    rebuilds: u64,
    dropped: u64,
}

impl Table {
    /// A table of `cap` entries (a power of two), at most `max` of them used.
    pub fn new(cap: u32, max: u32) -> Table {
        Table {
            e: vec![Static::default(); cap as usize],
            cap,
            max,
            n: 0,
            rebuilt_sub: 0,
            full: 0,
            rebuilds: 0,
            dropped: 0,
        }
    }

    /// Ranges watched.
    pub fn len(&self) -> u32 {
        self.n
    }

    /// Ranges the table could not take.
    pub fn full(&self) -> u64 {
        self.full
    }

    /// Times it was rebuilt.
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// Ranges a rebuild dropped.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Every entry in slot order (an empty slot has `n == 0`).
    pub fn entries(&self) -> &[Static] {
        &self.e
    }

    fn hash(addr: u64, n: u64, cap: u32) -> u32 {
        let h = (addr ^ n.wrapping_shl(24)).wrapping_mul(0x9e3779b97f4a7c15) >> 32;
        (h as u32) & (cap - 1)
    }

    /// The entry of (`addr`, `n`) or the empty slot it would take; None when the
    /// table has no empty slot.
    fn slot(&self, addr: u64, n: u64) -> Option<usize> {
        let h = Self::hash(addr, n, self.cap) as usize;
        let mask = self.cap as usize - 1;
        for step in 0..self.cap as usize {
            let idx = (h + step) & mask;
            let e = &self.e[idx];
            if e.n == 0 || (e.addr == addr && e.n == n) {
                return Some(idx);
            }
        }
        None
    }

    /// Drop the stale and refilled ranges, keep the others.
    fn rebuild(&mut self, sub: u64) {
        let old = self.e.clone();
        for e in self.e.iter_mut() {
            *e = Static::default();
        }
        let mut n = 0u32;
        for o in &old {
            if o.n == 0 {
                continue;
            }
            if o.state == State::Dynamic || sub.wrapping_sub(o.sub) > STALE {
                self.dropped += 1;
                continue;
            }
            if let Some(idx) = self.slot(o.addr, o.n) {
                self.e[idx] = *o;
                n += 1;
            }
        }
        self.n = n;
        self.rebuilds += 1;
    }

    /// The entry of (`addr`, `n`) bound in submission `sub`: found (false), or a
    /// new one watched from now on (true: the caller stamps it and protects its
    /// pages), or None when the table is full of ranges looked at lately.
    pub fn get(&mut self, addr: u64, n: u64, sub: u64) -> Option<(&mut Static, bool)> {
        let mut found = self.slot(addr, n);
        if let Some(idx) = found {
            if self.e[idx].n != 0 {
                return Some((&mut self.e[idx], false));
            }
        }
        if self.n >= self.max {
            let still_full = if self.rebuilt_sub == sub {
                true
            } else {
                self.rebuild(sub);
                self.n >= self.max
            };
            self.rebuilt_sub = sub;
            if still_full {
                self.full += 1;
                return None;
            }
            found = self.slot(addr, n);
        }
        let idx = match found {
            Some(i) => i,
            None => {
                self.full += 1;
                return None;
            }
        };
        self.e[idx] = Static::start(addr, n, sub);
        self.n += 1;
        Some((&mut self.e[idx], true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gw_pending_rules() {
        assert!(gw_pending(0, 100, 0, true, 50, 150, 10));
        assert!(!gw_pending(0, 100, 0, false, 50, 150, 10));
        assert!(!gw_pending(0, 100, 5, true, 50, 150, 10));
        assert!(!gw_pending(0, 50, 0, true, 50, 150, 10));
        assert!(!gw_pending(150, 200, 0, true, 50, 150, 10));
    }

    #[test]
    fn sb_tb_rules() {
        assert!(sb_tb(100, true));
        assert!(!sb_tb(0, true));
        assert!(!sb_tb(100, false));
    }

    #[test]
    fn path_rules() {
        assert_eq!(path(false, 1024, true, true, true, true, false), Path::Place);
        assert_eq!(path(false, 1024, true, false, true, true, false), Path::Gpu);
        assert_eq!(path(false, 1024, true, false, true, true, true), Path::Cpu);
        assert_eq!(path(false, 1024, false, false, true, false, false), Path::Cpu);
        assert_eq!(path(false, 1024, true, true, false, false, false), Path::Place);
        assert_eq!(path(true, 0, true, true, false, false, false), Path::Place);
        assert_eq!(path(true, 0, false, false, false, false, false), Path::None);
        assert_eq!(
            path(false, 2 * (1 << 20), false, false, false, false, false),
            Path::Cpu
        );
    }

    #[test]
    fn img_choice_rules() {
        assert!(img_choice(true, true, true, true, true, true, true));
        assert!(!img_choice(false, true, true, true, true, true, true));
        assert!(!img_choice(true, true, true, true, false, true, true));
        assert!(!img_choice(true, true, true, false, true, true, true));
    }

    #[test]
    fn copy_live_rules() {
        assert!(copy_live(5, 5));
        assert!(!copy_live(5, 6));
    }

    #[test]
    fn memo_put_find() {
        let mut m = Memo::new();
        assert_eq!(m.find(1, 0), None);
        assert_eq!(m.put(1, 0, true), Some(0));
        assert_eq!(m.find(1, 0), Some(0));
        assert_eq!(m.find(2, 0), None);
        assert_eq!(m.put(2, 1, false), Some(1));
        assert_eq!(m.find(2, 1), Some(1));
    }

    #[test]
    fn memo_fresh_bind() {
        let mut m = Memo::new();
        m.put(1, 0, true);
        assert!(!m.bind_gpu(1, 0));
        m.fresh(1, 0);
        assert!(m.bind_gpu(1, 0));
        let mut m2 = Memo::new();
        m2.put(1, 0, false);
        m2.fresh(1, 0);
        assert!(!m2.bind_gpu(1, 0));
    }

    #[test]
    fn memo_full() {
        let mut m = Memo::new();
        for i in 0..MEMO_N {
            assert!(m.put(i as i32, 0, true).is_some());
        }
        assert!(m.put(MEMO_N as i32, 0, true).is_none());
        m.reset();
        assert_eq!(m.find(0, 0), None);
    }

    #[test]
    fn static_becomes_static_after_quiet() {
        let mut e = Static::start(0x1000, 0x100, 0);
        assert_eq!(e.state, State::Watch);
        for sub in 1..QUIET as u64 {
            let (view, protect) = e.step(sub, false, false);
            assert!(!view && !protect);
        }
        let (view, _) = e.step(QUIET as u64, false, false);
        assert!(view);
        assert_eq!(e.state, State::Static);
    }

    #[test]
    fn static_write_makes_dynamic() {
        let mut e = Static::start(0x1000, 0x100, 0);
        for sub in 1..=QUIET as u64 {
            e.step(sub, false, false);
        }
        assert_eq!(e.state, State::Static);
        let (view, _) = e.step(QUIET as u64 + 1, true, false);
        assert!(!view);
        assert_eq!(e.state, State::Dynamic);
    }

    #[test]
    fn watched_write_protects_then_refills() {
        let mut e = Static::start(0x1000, 0x100, 0);
        let (view, protect) = e.step(1, true, false);
        assert!(!view && protect);
        assert_eq!(e.state, State::Watch);
        for sub in 2..WRITES as u64 {
            let (_, protect) = e.step(sub, true, false);
            assert!(protect);
        }
        let (view, protect) = e.step(WRITES as u64, true, false);
        assert!(!view && !protect);
        assert_eq!(e.state, State::Dynamic);
    }

    #[test]
    fn same_submission_cached() {
        let mut e = Static::start(0x1000, 0x100, 4);
        let (view, _) = e.step(5, false, false);
        assert!(!view);
        assert_eq!(e.quiet, 1);
        let (view, _) = e.step(5, false, false);
        assert!(!view);
        assert_eq!(e.quiet, 1);
    }

    #[test]
    fn gpu_write_counts_as_write() {
        let mut e = Static::start(0x1000, 0x100, 0);
        for sub in 1..=QUIET as u64 {
            e.step(sub, false, false);
        }
        assert_eq!(e.state, State::Static);
        let (view, _) = e.step(QUIET as u64 + 1, false, true);
        assert!(!view);
        assert_eq!(e.state, State::Dynamic);
    }

    #[test]
    fn table_get_existing() {
        let mut t = Table::new(8, 8);
        let (e, fresh) = t.get(0x1000, 0x100, 1).unwrap();
        assert!(fresh);
        assert_eq!(e.addr, 0x1000);
        let (_, fresh2) = t.get(0x1000, 0x100, 2).unwrap();
        assert!(!fresh2);
    }

    #[test]
    fn table_fill_and_rebuild() {
        let mut t = Table::new(8, 4);
        for i in 0..4 {
            let (e, fresh) = t.get(0x1000 * (i as u64 + 1), 0x100, 1).unwrap();
            assert!(fresh);
            assert_eq!(e.n, 0x100);
        }
        assert_eq!(t.len(), 4);
        assert!(t.get(0x9000, 0x100, 1).is_none());
        assert_eq!(t.full(), 1);
        assert_eq!(t.rebuilds(), 1);
        assert_eq!(t.dropped(), 0);
    }

    #[test]
    fn table_rebuild_drops_stale() {
        let mut t = Table::new(8, 4);
        for i in 0..4 {
            t.get(0x1000 * (i as u64 + 1), 0x100, 1).unwrap();
        }
        assert_eq!(t.len(), 4);
        let sub = STALE + 100;
        assert!(t.get(0x9000, 0x100, sub).is_some());
        assert_eq!(t.dropped(), 4);
        assert_eq!(t.len(), 1);
        assert_eq!(t.rebuilds(), 1);
    }

    #[test]
    fn table_rebuild_drops_dynamic() {
        let mut t = Table::new(8, 4);
        for i in 0..4 {
            t.get(0x1000 * (i as u64 + 1), 0x100, 1).unwrap();
        }
        {
            let (e, _) = t.get(0x1000, 0x100, 2).unwrap();
            for sub in 2..=5 {
                e.step(sub, true, false);
            }
        }
        assert!(t.get(0x9000, 0x100, 6).is_some());
        assert_eq!(t.dropped(), 1);
        assert_eq!(t.len(), 4);
    }

    #[test]
    fn table_full_after_rebuild() {
        let mut t = Table::new(8, 8);
        for i in 0..8 {
            t.get(0x1000 * (i as u64 + 1), 0x100, 1).unwrap();
        }
        assert_eq!(t.len(), 8);
        assert!(t.get(0x9000, 0x100, 1).is_none());
        assert_eq!(t.full(), 1);
        assert_eq!(t.rebuilds(), 1);
    }
}