//! The table of zero-shared image memory: images of one create info are bound at offset 0 of one
//! zeroed allocation, so an entry is that allocation (handle, size) and the images bound to it. The
//! allocation is freed with its last image. No Vulkan and no locking, which is the caller's.

/// The longest key an entry holds.
pub const KEY: usize = 128;

/// What happened to an image's allocation when it was let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// The handle is no entry's.
    Unknown,
    /// Other images still hold it.
    Held,
    /// It was the last: the entry is gone and the caller frees the allocation.
    Last,
}

/// What the table holds now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub images: u64,
    pub allocs: u64,
    pub bytes: u64,
    /// The bytes the images beyond an allocation's first would have taken of their own.
    pub saved: u64,
}

struct Entry {
    key: [u8; KEY],
    klen: u32,
    h: u64,
    size: u64,
    refs: i32,
}

/// The entries, by the order they were added; a removal moves the last one into the hole.
pub struct Table {
    e: Vec<Entry>,
    /// Allocations ever made.
    made: u64,
    /// Images that left their entry for memory of their own.
    owned: u64,
}

impl Table {
    pub const fn new() -> Table {
        Table { e: Vec::new(), made: 0, owned: 0 }
    }

    /// One more image of `key`: the handle of its allocation, or `None` when there is no entry.
    pub fn take(&mut self, key: &[u8]) -> Option<u64> {
        if key.len() > KEY {
            return None;
        }
        let i = self.find(key)?;
        self.e[i].refs = self.e[i].refs.wrapping_add(1);
        Some(self.e[i].h)
    }

    /// A new allocation `h` of `size` bytes for `key`, with its first image. `false` when the key is
    /// too long or `h` is no allocation: the caller keeps the allocation as the image's own.
    pub fn add(&mut self, key: &[u8], h: u64, size: u64) -> bool {
        if key.len() > KEY || h == 0 {
            return false;
        }
        let mut e = Entry { key: [0; KEY], klen: key.len() as u32, h, size, refs: 1 };
        e.key[..key.len()].copy_from_slice(key);
        self.e.push(e);
        self.made = self.made.wrapping_add(1);
        true
    }

    /// An image of allocation `h` let go.
    pub fn release(&mut self, h: u64) -> Release {
        let Some(i) = self.find_h(h) else { return Release::Unknown };
        let refs = self.e[i].refs.wrapping_sub(1);
        self.e[i].refs = refs;
        if refs > 0 {
            return Release::Held;
        }
        self.e.swap_remove(i);
        Release::Last
    }

    /// An image left its entry for memory of its own.
    pub fn note_own(&mut self) {
        self.owned = self.owned.wrapping_add(1);
    }

    /// The table now: images bound, allocations, their bytes, and the bytes they save (each image
    /// beyond an allocation's first would have had its own).
    pub fn stats(&self) -> Stats {
        let mut s = Stats::default();
        for e in &self.e {
            s.images = s.images.wrapping_add(e.refs as u64);
            s.bytes = s.bytes.wrapping_add(e.size);
            s.saved = s.saved.wrapping_add(((e.refs - 1) as u64).wrapping_mul(e.size));
        }
        s.allocs = self.e.len() as u64;
        s
    }

    /// Allocations ever made, whether an image still holds one or not.
    pub fn made(&self) -> u64 {
        self.made
    }

    /// Images that left their entry for memory of their own.
    pub fn owned(&self) -> u64 {
        self.owned
    }

    /// The first entry of `key`, as the C's linear search finds it.
    fn find(&self, key: &[u8]) -> Option<usize> {
        self.e
            .iter()
            .position(|e| e.klen == key.len() as u32 && e.key[..key.len()] == *key)
    }

    fn find_h(&self, h: u64) -> Option<usize> {
        self.e.iter().position(|e| e.h == h)
    }
}

#[cfg(test)]
mod tests {
    use super::{Release, Table, KEY};

    /// The same rules written slowly and simply: keys as vectors, a linear search, plain sums.
    struct Model {
        e: Vec<(Vec<u8>, u64, u64, i32)>,
        made: u64,
        owned: u64,
    }

    impl Model {
        fn new() -> Self {
            Self { e: Vec::new(), made: 0, owned: 0 }
        }

        fn take(&mut self, key: &[u8]) -> Option<u64> {
            if key.len() > KEY {
                return None;
            }
            let i = self.e.iter().position(|(k, ..)| k == key)?;
            self.e[i].3 += 1;
            Some(self.e[i].1)
        }

        fn add(&mut self, key: &[u8], h: u64, size: u64) -> bool {
            if key.len() > KEY || h == 0 {
                return false;
            }
            self.e.push((key.to_vec(), h, size, 1));
            self.made += 1;
            true
        }

        fn release(&mut self, h: u64) -> Release {
            let Some(i) = self.e.iter().position(|(_, hh, ..)| *hh == h) else { return Release::Unknown };
            self.e[i].3 -= 1;
            if self.e[i].3 > 0 {
                return Release::Held;
            }
            self.e.swap_remove(i);
            Release::Last
        }

        fn note_own(&mut self) {
            self.owned += 1;
        }
    }

    fn same(t: &Table, m: &Model) {
        assert_eq!(t.stats().images, m.e.iter().map(|e| e.3 as u64).sum(), "images");
        assert_eq!(t.stats().allocs, m.e.len() as u64, "allocs");
        assert_eq!(t.stats().bytes, m.e.iter().map(|e| e.2).sum(), "bytes");
        assert_eq!(t.stats().saved, m.e.iter().map(|e| ((e.3 - 1) as u64) * e.2).sum(), "saved");
        assert_eq!(t.made(), m.made, "made");
        assert_eq!(t.owned(), m.owned, "owned");
    }

    #[test]
    fn normal_use() {
        let mut t = Table::new();
        let mut m = Model::new();
        let key = [1u8, 2, 3];
        assert_eq!(t.take(&key), None, "no entry yet");
        assert_eq!(m.take(&key), None);

        assert!(t.add(&key, 0x1000, 4096));
        assert!(m.add(&key, 0x1000, 4096));
        same(&t, &m);
        assert_eq!(t.take(&key), Some(0x1000));
        assert_eq!(m.take(&key), Some(0x1000));
        same(&t, &m);
        assert_eq!(t.stats().images, 2);
        assert_eq!(t.stats().saved, 4096);

        // The same key twice: both entries exist, and a search finds the first.
        assert!(t.add(&key, 0x2000, 8192));
        assert!(m.add(&key, 0x2000, 8192));
        assert_eq!(t.take(&key), Some(0x1000));
        assert_eq!(m.take(&key), Some(0x1000));
        same(&t, &m);

        assert_eq!(t.release(0x2000), Release::Last);
        assert_eq!(m.release(0x2000), Release::Last);
        same(&t, &m);
        // Three images hold it: two releases leave one, the third is the last.
        assert_eq!(t.release(0x1000), Release::Held);
        assert_eq!(m.release(0x1000), Release::Held);
        assert_eq!(t.release(0x1000), Release::Held);
        assert_eq!(m.release(0x1000), Release::Held);
        assert_eq!(t.release(0x1000), Release::Last);
        assert_eq!(m.release(0x1000), Release::Last);
        same(&t, &m);
        assert_eq!(t.release(0x1000), Release::Unknown);
        assert_eq!(m.release(0x1000), Release::Unknown);
        t.note_own();
        m.note_own();
        same(&t, &m);
        assert_eq!(t.owned(), 1);
        assert_eq!(t.made(), 2);
    }

    #[test]
    fn edges() {
        let mut t = Table::new();
        assert_eq!(t.stats(), Default::default());
        assert_eq!(t.release(1), Release::Unknown);
        assert!(!t.add(&[], 0, 1), "no allocation");
        assert!(!t.add(&[0; KEY + 1], 1, 1), "key too long");
        assert!(t.add(&[0; KEY], 1, 1), "a key of the limit");
        assert_eq!(t.take(&[0; KEY]), Some(1));
        let other = [0u8; KEY - 1];
        assert_eq!(t.take(&other), None, "another key");
        assert_eq!(t.release(1), Release::Held);
        assert_eq!(t.release(1), Release::Last);
        assert_eq!(t.stats().allocs, 0);

        // A removal moves the last entry into the hole, so the order of what is left is the C's.
        let mut t = Table::new();
        for h in 1..=5u64 {
            assert!(t.add(&[h as u8], h, h));
        }
        assert_eq!(t.release(3), Release::Last);
        assert_eq!(t.take(&[5]), Some(5));
        assert_eq!(t.take(&[1]), Some(1));
        assert_eq!(t.release(5), Release::Held);
        assert_eq!(t.release(1), Release::Held);
        assert_eq!(t.release(4), Release::Last);
        assert_eq!(t.take(&[2]), Some(2));
        assert_eq!(t.take(&[2]), Some(2));
        assert_eq!(t.release(2), Release::Held);
        assert_eq!(t.release(2), Release::Held);
        assert_eq!(t.release(2), Release::Last);
        assert_eq!(t.stats().allocs, 2, "the entries 1 and 5 are left");
    }

    #[test]
    fn long_run_against_the_model() {
        let mut t = Table::new();
        let mut m = Model::new();
        let mut s = 0xDEAD_BEEF_CAFE_F00Du64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut live: Vec<(u64, usize)> = Vec::new();
        for step in 0..20_000 {
            match next() % 4 {
                0 | 1 => {
                    let n = next() % (KEY as u64 + 2);
                    let key: Vec<u8> = (0..n).map(|i| (next() >> (i % 8 * 8)) as u8).collect();
                    let h = 1 + next() % 64;
                    let size = next() % 4096;
                    assert_eq!(t.add(&key, h, size), m.add(&key, h, size), "step {step}: add");
                    if h != 0 {
                        live.push((h, key.len()));
                    }
                }
                2 => {
                    let n = next() % (KEY as u64 + 2);
                    let key: Vec<u8> = (0..n).map(|i| (next() >> (i % 8 * 8)) as u8).collect();
                    assert_eq!(t.take(&key), m.take(&key), "step {step}: take");
                }
                _ => {
                    let h = if live.is_empty() { next() % 80 } else { live[(next() as usize) % live.len()].0 };
                    assert_eq!(t.release(h), m.release(h), "step {step}: release {h}");
                    if next() % 16 == 0 {
                        t.note_own();
                        m.note_own();
                    }
                }
            }
            same(&t, &m);
        }
    }
}