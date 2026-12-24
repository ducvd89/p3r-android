//! The heaps of image families: live resolution variants of one image share one allocation, one heap
//! per family key, each with its size and the images bound to it. A larger image than any heap of its
//! key holds gets one of its own size, and the old heaps go with their last image. No Vulkan and no
//! locking, which is the caller's.

/// The longest key a heap holds.
pub const KEY: usize = 96;
/// The most heaps the table holds.
pub const MAX: usize = 256;

/// One shared allocation: its key, its handle, its size, the bytes from offset 0 known zeroed or drawn
/// by the family, the buffer the caller zeroes it through (0: none) and the images bound to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heap {
    pub key: [u8; KEY],
    pub klen: u32,
    pub h: u64,
    pub size: u64,
    pub cleared: u64,
    pub zb: u64,
    pub refs: i32,
}

/// How an image is bound to its family's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Bound to the allocation at this index, whose reference is taken here.
    Join(usize),
    /// A new allocation of this many bytes: the larger of `need` and `cap`.
    New(u64),
    /// The key is too long or the table is full: the image is bound as before, with memory of its own.
    Full,
}

/// What an image's first use does to the bytes of its allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// The first use: the caller zeroes the whole allocation.
    All,
    /// The image is cleared or filled over its own extent.
    Own,
    /// Nothing cleared: the bytes are what the family drew.
    Keep,
}

/// What happened to an image's allocation when it was let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// The handle is no heap's.
    Unknown,
    /// Other images still hold it.
    Held,
    /// It was the last: the heap is gone, and the caller frees its buffer first when `zb` is not 0.
    Last { zb: u64 },
}

/// The heaps, in the order they were added; a removal moves the last one into the hole.
pub struct Heaps {
    e: Vec<Heap>,
    /// The bytes the heaps hold.
    bytes: u64,
}

impl Heaps {
    pub const fn new() -> Heaps {
        Heaps { e: Vec::new(), bytes: 0 }
    }

    /// The heaps, in the C's order.
    pub fn heaps(&self) -> &[Heap] {
        &self.e
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The binding of an image of `need` bytes, decided under the table's lock: the smallest heap of
    /// the key that holds them, or a new one of `cap` at least `need`.
    pub fn plan(&mut self, key: &[u8], need: u64, cap: u64) -> Plan {
        if key.len() > KEY {
            return Plan::Full;
        }
        if let Some(k) = self.find_key(key, need) {
            self.e[k].refs = self.e[k].refs.wrapping_add(1);
            return Plan::Join(k);
        }
        if self.e.len() == MAX {
            return Plan::Full;
        }
        Plan::New(if cap > need { cap } else { need })
    }

    /// A new allocation `h` of `size` bytes, with its first image. `None` when the key is too long or
    /// the table is full: the image keeps the allocation as its own.
    pub fn add(&mut self, key: &[u8], h: u64, size: u64) -> Option<usize> {
        if key.len() > KEY || self.e.len() == MAX {
            return None;
        }
        let mut e = Heap { key: [0; KEY], klen: key.len() as u32, h, size, cleared: 0, zb: 0, refs: 1 };
        e.key[..key.len()].copy_from_slice(key);
        self.e.push(e);
        self.bytes = self.bytes.wrapping_add(size);
        Some(self.e.len() - 1)
    }

    /// The heap of allocation `h`, as the C's linear search finds it.
    pub fn find(&self, h: u64) -> Option<usize> {
        self.e.iter().position(|e| e.h == h)
    }

    /// The buffer an image's first use zeroes the allocation through.
    pub fn set_zb(&mut self, i: usize, zb: u64) {
        self.e[i].zb = zb;
    }

    /// The bind after [`Plan::Join`] failed: the reference given back (never the last, the allocation's
    /// other images hold it).
    pub fn bind_fail(&mut self, h: u64) {
        let _ = self.release(h);
    }

    /// An image of allocation `h`, of `size` bytes, used for the first time.
    pub fn use_(&mut self, h: u64, size: u64, can_all: bool) -> Use {
        let Some(i) = self.find(h) else { return Use::Own };
        if self.e[i].cleared == 0 && can_all {
            self.e[i].cleared = self.e[i].size;
            return Use::All;
        }
        if size > self.e[i].cleared {
            self.e[i].cleared = size;
            return Use::Own;
        }
        Use::Keep
    }

    /// An image of allocation `h` given back.
    pub fn release(&mut self, h: u64) -> Release {
        let Some(i) = self.find(h) else { return Release::Unknown };
        let refs = self.e[i].refs.wrapping_sub(1);
        self.e[i].refs = refs;
        if refs > 0 {
            return Release::Held;
        }
        let zb = self.e[i].zb;
        self.bytes = self.bytes.wrapping_sub(self.e[i].size);
        self.e.swap_remove(i);
        Release::Last { zb }
    }

    /// The heap of `key` that holds `need` bytes and is the smallest of them, as the C's scan finds
    /// it: the first of the smallest.
    fn find_key(&self, key: &[u8], need: u64) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, e) in self.e.iter().enumerate() {
            if e.klen != key.len() as u32 || e.key[..key.len()] != *key || e.size < need {
                continue;
            }
            if best.map_or(true, |b| e.size < self.e[b].size) {
                best = Some(i);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::{Heaps, Plan, Release, Use, KEY, MAX};

    /// The same rules written slowly and simply: keys as vectors, a linear scan for the smallest,
    /// plain sums.
    struct Model {
        e: Vec<(Vec<u8>, u64, u64, u64, u64, i32)>,
        bytes: u64,
    }

    impl Model {
        fn new() -> Self {
            Self { e: Vec::new(), bytes: 0 }
        }

        fn find_key(&self, key: &[u8], need: u64) -> Option<usize> {
            let mut best: Option<usize> = None;
            for (i, e) in self.e.iter().enumerate() {
                if e.0 != key || e.2 < need {
                    continue;
                }
                if best.map_or(true, |b| e.2 < self.e[b].2) {
                    best = Some(i);
                }
            }
            best
        }

        fn plan(&mut self, key: &[u8], need: u64, cap: u64) -> Plan {
            if key.len() > KEY {
                return Plan::Full;
            }
            if let Some(k) = self.find_key(key, need) {
                self.e[k].5 += 1;
                return Plan::Join(k);
            }
            if self.e.len() == MAX {
                return Plan::Full;
            }
            Plan::New(if cap > need { cap } else { need })
        }

        fn add(&mut self, key: &[u8], h: u64, size: u64) -> Option<usize> {
            if key.len() > KEY || self.e.len() == MAX {
                return None;
            }
            self.e.push((key.to_vec(), h, size, 0, 0, 1));
            self.bytes += size;
            Some(self.e.len() - 1)
        }

        fn find(&self, h: u64) -> Option<usize> {
            self.e.iter().position(|e| e.1 == h)
        }

        fn use_(&mut self, h: u64, size: u64, can_all: bool) -> Use {
            let Some(i) = self.find(h) else { return Use::Own };
            if self.e[i].3 == 0 && can_all {
                self.e[i].3 = self.e[i].2;
                return Use::All;
            }
            if size > self.e[i].3 {
                self.e[i].3 = size;
                return Use::Own;
            }
            Use::Keep
        }

        fn release(&mut self, h: u64) -> Release {
            let Some(i) = self.find(h) else { return Release::Unknown };
            self.e[i].5 -= 1;
            if self.e[i].5 > 0 {
                return Release::Held;
            }
            let zb = self.e[i].4;
            self.bytes -= self.e[i].2;
            self.e.swap_remove(i);
            Release::Last { zb }
        }
    }

    fn same(h: &Heaps, m: &Model) {
        assert_eq!(h.bytes(), m.bytes, "bytes");
        assert_eq!(h.heaps().len(), m.e.len(), "heaps");
        for (e, m) in h.heaps().iter().zip(m.e.iter()) {
            assert_eq!(e.key[..e.klen as usize], *m.0.as_slice(), "key");
            assert_eq!((e.h, e.size, e.cleared, e.zb, e.refs), (m.1, m.2, m.3, m.4, m.5), "entry");
        }
    }

    #[test]
    fn normal_use() {
        let mut h = Heaps::new();
        let mut m = Model::new();
        let key = [7u8; 8];
        assert_eq!(h.plan(&key, 1024, 4096), Plan::New(4096));
        assert_eq!(m.plan(&key, 1024, 4096), Plan::New(4096));
        assert_eq!(h.add(&key, 0x1000, 4096), Some(0));
        assert_eq!(m.add(&key, 0x1000, 4096), Some(0));
        same(&h, &m);

        // A second image joins the heap it fits, and the smallest of several is taken.
        assert_eq!(h.plan(&key, 1024, 4096), Plan::Join(0));
        assert_eq!(m.plan(&key, 1024, 4096), Plan::Join(0));
        same(&h, &m);
        assert_eq!(h.add(&key, 0x2000, 8192), Some(1));
        assert_eq!(m.add(&key, 0x2000, 8192), Some(1));
        assert_eq!(h.plan(&key, 4096, 4096), Plan::Join(0), "the smallest that holds them");
        assert_eq!(m.plan(&key, 4096, 4096), Plan::Join(0));
        assert_eq!(h.plan(&key, 9000, 4096), Plan::New(9000), "larger than any heap of the key");
        assert_eq!(m.plan(&key, 9000, 4096), Plan::New(9000));
        same(&h, &m);

        // The first use zeroes the whole allocation through its buffer; a later one keeps what the
        // family drew, and one that reaches past the cleared bytes clears its own extent.
        h.set_zb(0, 0xBEEF);
        m.e[0].4 = 0xBEEF;
        assert_eq!(h.use_(0x1000, 100, true), Use::All);
        assert_eq!(m.use_(0x1000, 100, true), Use::All);
        assert_eq!(h.use_(0x1000, 100, true), Use::Keep);
        assert_eq!(m.use_(0x1000, 100, true), Use::Keep);
        assert_eq!(h.use_(0x2000, 100, false), Use::Own);
        assert_eq!(m.use_(0x2000, 100, false), Use::Own);
        same(&h, &m);

        assert_eq!(h.release(0x2000), Release::Last { zb: 0 });
        assert_eq!(m.release(0x2000), Release::Last { zb: 0 });
        same(&h, &m);
        // Three images hold it: two releases leave one, the third is the last.
        assert_eq!(h.release(0x1000), Release::Held);
        assert_eq!(m.release(0x1000), Release::Held);
        assert_eq!(h.release(0x1000), Release::Held);
        assert_eq!(m.release(0x1000), Release::Held);
        assert_eq!(h.release(0x1000), Release::Last { zb: 0xBEEF });
        assert_eq!(m.release(0x1000), Release::Last { zb: 0xBEEF });
        same(&h, &m);
        assert_eq!(h.release(0x1000), Release::Unknown);
        assert_eq!(m.release(0x1000), Release::Unknown);
        assert_eq!(h.bytes(), 0);
    }

    #[test]
    fn edges() {
        let mut h = Heaps::new();
        assert!(h.heaps().is_empty());
        assert_eq!(h.bytes(), 0);
        assert_eq!(h.release(1), Release::Unknown);
        assert_eq!(h.find(1), None);
        assert_eq!(h.use_(1, 1, true), Use::Own, "no heap");
        h.bind_fail(1);
        assert_eq!(h.plan(&[0; KEY + 1], 1, 1), Plan::Full, "key too long");
        assert_eq!(h.add(&[0; KEY + 1], 1, 1), None);
        assert!(h.add(&[0; KEY], 1, 1).is_some(), "a key of the limit");

        // The table is full: the 256th heap goes in, the next plan and add say Full.
        for i in 2..=MAX as u64 {
            assert!(h.add(&[i as u8], i, 1).is_some(), "heap {i}");
        }
        assert_eq!(h.heaps().len(), MAX);
        assert_eq!(h.plan(&[1, 2], 1, 1), Plan::Full, "a key of no heap and no room");
        assert_eq!(h.add(&[3], 999, 1), None);
        assert_eq!(h.bytes(), MAX as u64);

        // A removal moves the last heap into the hole, so the order of what is left is the C's.
        assert_eq!(h.release(2), Release::Last { zb: 0 });
        assert_eq!(h.heaps()[1].h, MAX as u64);
        assert_eq!(h.release(MAX as u64), Release::Last { zb: 0 });
        assert_eq!(h.heaps()[1].h, (MAX - 1) as u64);
        assert_eq!(h.bytes(), (MAX - 2) as u64);
    }

    #[test]
    fn long_run_against_the_model() {
        let mut h = Heaps::new();
        let mut m = Model::new();
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut live: Vec<u64> = Vec::new();
        for step in 0..20_000 {
            match next() % 5 {
                0 | 1 => {
                    let n = next() % (KEY as u64 + 2);
                    let key: Vec<u8> = (0..n).map(|i| (next() >> (i % 8 * 8)) as u8).collect();
                    let need = next() % 2048;
                    let cap = need + next() % 2048;
                    let plan = h.plan(&key, need, cap);
                    assert_eq!(plan, m.plan(&key, need, cap), "step {step}: plan");
                    if let Plan::New(size) = plan {
                        let hh = 1 + next() % 512;
                        assert_eq!(h.add(&key, hh, size), m.add(&key, hh, size), "step {step}: add");
                        if hh != 0 {
                            live.push(hh);
                        }
                    }
                }
                2 => {
                    let hh = if live.is_empty() { next() % 600 } else { live[(next() as usize) % live.len()] };
                    assert_eq!(h.release(hh), m.release(hh), "step {step}: release {hh}");
                }
                3 => {
                    let hh = if live.is_empty() { next() % 600 } else { live[(next() as usize) % live.len()] };
                    let size = next() % 4096;
                    let can_all = next() % 2 == 0;
                    assert_eq!(h.use_(hh, size, can_all), m.use_(hh, size, can_all), "step {step}: use {hh}");
                }
                _ => {
                    let hh = if live.is_empty() { next() % 600 } else { live[(next() as usize) % live.len()] };
                    h.bind_fail(hh);
                    m.release(hh);
                }
            }
            same(&h, &m);
        }
    }
}