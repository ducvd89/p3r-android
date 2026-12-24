//! The free space of one image memory block: a sorted list of free extents in units (256 bytes each).
//! An allocation takes exactly the units it needs, at the first extent where an aligned start fits
//! (first fit); a free merges with its neighbours. No Vulkan and no locking, which is the caller's.

/// A free run of units, `[a, a + n)`.
type Free = (u32, u32);

/// The C's second answer of `vke_free`: the range overlaps a free extent, so it is a double free or a
/// range that was never given. Nothing changes. The C's -1 (the extent list could not grow) cannot
/// happen here, a `Vec` always has room.
#[derive(Debug, PartialEq, Eq)]
pub struct BadFree;

/// The free space of one block.
pub struct Extents {
    /// The free extents by start, never two adjacent: a free always merges with them.
    free: Vec<Free>,
    /// The allocated units. The C's `uint32_t`, so it wraps.
    used: u32,
}

impl Extents {
    /// A whole block free. The C's list also kept the block's size in units; nothing of it is read.
    pub fn new(units: u32) -> Self {
        Self { free: vec![(0, units)], used: 0 }
    }

    /// `n` units at a multiple of `align` (a power of two), or `None` when no extent takes them.
    pub fn alloc(&mut self, n: u32, align: u32) -> Option<u32> {
        if n == 0 || align == 0 {
            return None;
        }
        let mask = !((align as u64) - 1);
        for i in 0..self.free.len() {
            let (a, len) = self.free[i];
            let end = a as u64 + len as u64;
            let start = (a as u64 + align as u64 - 1) & mask;
            if start + n as u64 > end {
                continue;
            }
            let front = (start - a as u64) as u32;
            let back = (end - start - n as u64) as u32;
            if front != 0 && back != 0 {
                self.free.insert(i + 1, ((start + n as u64) as u32, back));
                self.free[i] = (a, front);
            } else if front != 0 {
                self.free[i].1 = front;
            } else if back != 0 {
                self.free[i] = ((start + n as u64) as u32, back);
            } else {
                self.free.remove(i);
            }
            self.used = self.used.wrapping_add(n);
            return Some(start as u32);
        }
        None
    }

    /// The `n` units at `at`, as one `alloc` gave them.
    pub fn free(&mut self, at: u32, n: u32) -> Result<(), BadFree> {
        // The first extent starting at or after `at`.
        let mut lo = 0;
        let mut hi = self.free.len();
        while lo < hi {
            let m = (lo + hi) / 2;
            if self.free[m].0 < at {
                lo = m + 1;
            } else {
                hi = m;
            }
        }
        let before = lo > 0 && self.free[lo - 1].0.wrapping_add(self.free[lo - 1].1) > at;
        let after = lo < self.free.len() && at.wrapping_add(n) > self.free[lo].0;
        if before || after || n > self.used {
            return Err(BadFree);
        }
        let left = lo > 0 && self.free[lo - 1].0.wrapping_add(self.free[lo - 1].1) == at;
        let right = lo < self.free.len() && at.wrapping_add(n) == self.free[lo].0;
        if left && right {
            self.free[lo - 1].1 = self.free[lo - 1].1.wrapping_add(n.wrapping_add(self.free[lo].1));
            self.free.remove(lo);
        } else if left {
            self.free[lo - 1].1 = self.free[lo - 1].1.wrapping_add(n);
        } else if right {
            self.free[lo].0 = at;
            self.free[lo].1 = self.free[lo].1.wrapping_add(n);
        } else {
            self.free.insert(lo, (at, n));
        }
        self.used = self.used.wrapping_sub(n);
        Ok(())
    }

    /// Whether no unit of the block is taken.
    pub fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// The units taken, the C's `used`: what `is_empty` looks at.
    pub fn used(&self) -> u32 {
        self.used
    }

    /// The free extents, by start.
    pub fn free_list(&self) -> &[Free] {
        &self.free
    }
}

#[cfg(test)]
mod tests {
    use super::{BadFree, Extents, Free};

    /// The same rules written slowly and simply: a linear search, no binary search, plain `u64` sums.
    struct Model {
        free: Vec<Free>,
        used: u32,
    }

    impl Model {
        fn new(units: u32) -> Self {
            Self { free: vec![(0, units)], used: 0 }
        }

        fn alloc(&mut self, n: u32, align: u32) -> Option<u32> {
            if n == 0 || align == 0 {
                return None;
            }
            let mut i = 0;
            while i < self.free.len() {
                let (a, len) = self.free[i];
                let end = a as u64 + len as u64;
                let start = ((a as u64 + align as u64 - 1) / align as u64) * align as u64;
                if start + n as u64 > end {
                    i += 1;
                    continue;
                }
                let front = (start - a as u64) as u32;
                let back = (end - start - n as u64) as u32;
                if front != 0 && back != 0 {
                    self.free.insert(i + 1, (start as u32 + n, back));
                    self.free[i] = (a, front);
                } else if front != 0 {
                    self.free[i].1 = front;
                } else if back != 0 {
                    self.free[i] = (start as u32 + n, back);
                } else {
                    self.free.remove(i);
                }
                self.used += n;
                return Some(start as u32);
            }
            None
        }

        fn free(&mut self, at: u32, n: u32) -> Result<(), BadFree> {
            let mut lo = 0;
            while lo < self.free.len() && self.free[lo].0 < at {
                lo += 1;
            }
            let before = lo > 0 && self.free[lo - 1].0 + self.free[lo - 1].1 > at;
            let after = lo < self.free.len() && at + n > self.free[lo].0;
            if before || after || n > self.used {
                return Err(BadFree);
            }
            let left = lo > 0 && self.free[lo - 1].0 + self.free[lo - 1].1 == at;
            let right = lo < self.free.len() && at + n == self.free[lo].0;
            if left && right {
                self.free[lo - 1].1 += n + self.free[lo].1;
                self.free.remove(lo);
            } else if left {
                self.free[lo - 1].1 += n;
            } else if right {
                self.free[lo].0 = at;
                self.free[lo].1 += n;
            } else {
                self.free.insert(lo, (at, n));
            }
            self.used -= n;
            Ok(())
        }
    }

    fn same(e: &Extents, m: &Model) {
        assert_eq!(e.free_list(), m.free.as_slice(), "free list");
        assert_eq!(e.used(), m.used, "used");
        assert_eq!(e.is_empty(), m.used == 0, "empty");
    }

    #[test]
    fn first_fit_and_merge() {
        let mut e = Extents::new(64);
        let mut m = Model::new(64);
        assert_eq!(e.free_list(), &[(0, 64)]);
        assert!(e.is_empty());

        assert_eq!(e.alloc(8, 1), Some(0));
        assert_eq!(m.alloc(8, 1), Some(0));
        same(&e, &m);
        assert_eq!(e.free_list(), &[(8, 56)]);

        // An aligned start inside the free extent leaves the front free.
        assert_eq!(e.alloc(8, 8), Some(8));
        assert_eq!(m.alloc(8, 8), Some(8));
        same(&e, &m);
        assert_eq!(e.free_list(), &[(16, 48)]);

        // The last units of the block: the extent goes away whole.
        assert_eq!(e.alloc(48, 1), Some(16));
        assert_eq!(m.alloc(48, 1), Some(16));
        same(&e, &m);
        assert!(e.free_list().is_empty());
        assert!(!e.is_empty());
        assert_eq!(e.used(), 64);
        assert_eq!(e.alloc(1, 1), None);

        // Freeing both ends back merges them into the one extent the block started with.
        assert_eq!(e.free(0, 8), m.free(0, 8));
        assert_eq!(e.free(56, 8), m.free(56, 8));
        same(&e, &m);
        assert_eq!(e.free_list(), &[(0, 8), (56, 8)]);
        assert_eq!(e.free(8, 48), m.free(8, 48));
        same(&e, &m);
        assert_eq!(e.free_list(), &[(0, 64)]);
        assert!(e.is_empty());
    }

    #[test]
    fn edges() {
        let mut e = Extents::new(16);
        assert_eq!(e.alloc(0, 1), None, "no units asked for");
        assert_eq!(e.alloc(4, 0), None, "no alignment");
        assert_eq!(e.used(), 0);
        assert_eq!(e.free_list(), &[(0, 16)]);

        assert_eq!(e.free(0, 4), Err(BadFree), "never given");
        assert_eq!(e.free(0, 17), Err(BadFree), "more than is used");
        assert_eq!(e.used(), 0);

        assert_eq!(e.alloc(16, 1), Some(0));
        assert_eq!(e.free(0, 16), Ok(()));
        assert_eq!(e.free(0, 16), Err(BadFree), "given back twice");
        assert_eq!(e.used(), 0);

        // A free of nothing at a seam leaves the list as it is; freeing the units between two
        // extents merges all three into one.
        assert_eq!(e.alloc(4, 1), Some(0));
        assert_eq!(e.alloc(4, 4), Some(4));
        assert_eq!(e.free_list(), &[(8, 8)]);
        assert_eq!(e.free(0, 4), Ok(()));
        assert_eq!(e.free_list(), &[(0, 4), (8, 8)]);
        assert_eq!(e.free(4, 0), Ok(()));
        assert_eq!(e.free_list(), &[(0, 4), (8, 8)]);
        assert_eq!(e.free(4, 4), Ok(()));
        assert_eq!(e.free_list(), &[(0, 16)]);
        assert!(e.is_empty());

        // A block of no units at all takes nothing; a free of nothing is accepted and changes nothing.
        let mut none = Extents::new(0);
        assert_eq!(none.alloc(1, 1), None);
        assert_eq!(none.free(0, 0), Ok(()));
        assert_eq!(none.free_list(), &[(0, 0)]);
        assert!(none.is_empty());
    }

    #[test]
    fn past_u32() {
        // A block of u32::MAX units: an extent whose start and length together pass u32, and an
        // allocation from it cuts its start to 32 bits as the C's (uint32_t)(s + n) does.
        let mut e = Extents::new(u32::MAX);
        assert_eq!(e.alloc(u32::MAX, 1), Some(0));
        assert_eq!(e.free(0, u32::MAX), Ok(()));
        assert_eq!(e.free_list(), &[(0, u32::MAX)]);
        assert_eq!(e.alloc(1, 1), Some(0));
        assert_eq!(e.free_list(), &[(1, u32::MAX - 1)]);

        // The back of an extent that starts at the last unit: 4294967295 + 1 cuts to 0.
        let mut e = Extents::new(u32::MAX);
        assert_eq!(e.alloc(u32::MAX, 1), Some(0));
        assert_eq!(e.free(u32::MAX, u32::MAX), Ok(()));
        assert_eq!(e.free_list(), &[(u32::MAX, u32::MAX)]);
        assert_eq!(e.alloc(1, 1), Some(u32::MAX));
        assert_eq!(e.free_list(), &[(0, u32::MAX - 1)]);

        // A split past u32: the extent after the taken units starts at a cut start.
        let mut e = Extents::new(u32::MAX);
        assert_eq!(e.alloc(u32::MAX, 1), Some(0));
        assert_eq!(e.free(2_147_483_649, u32::MAX), Ok(()));
        assert_eq!(e.free_list(), &[(2_147_483_649, u32::MAX)]);
        assert_eq!(e.alloc(2_147_483_648, 1 << 30), Some(3_221_225_472));
        assert_eq!(e.free_list(), &[(2_147_483_649, 1_073_741_823), (1_073_741_824, 1_073_741_824)]);
    }

    #[test]
    fn long_run_against_the_model() {
        let units = 4096;
        let mut e = Extents::new(units);
        let mut m = Model::new(units);
        // A xorshift, so the run is the same everywhere.
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut live: Vec<(u32, u32)> = Vec::new();
        for step in 0..200_000 {
            match next() % 4 {
                0 | 1 | 2 => {
                    let n = 1 + (next() % 96) as u32;
                    let align = 1u32 << (next() % 7);
                    let got = e.alloc(n, align);
                    assert_eq!(got, m.alloc(n, align), "step {step}: alloc {n} at align {align}");
                    if let Some(at) = got {
                        live.push((at, n));
                    }
                }
                3 => {
                    let bad = next() % 8 == 0;
                    let (at, n) = if bad || live.is_empty() {
                        ((next() % (units as u64 + 8)) as u32, 1 + (next() % 16) as u32)
                    } else {
                        let i = (next() as usize) % live.len();
                        live[i]
                    };
                    let got = e.free(at, n);
                    assert_eq!(got, m.free(at, n), "step {step}: free {at}+{n}");
                    if got.is_ok() && !bad {
                        live.retain(|&r| r != (at, n));
                    }
                }
                _ => {}
            }
            same(&e, &m);
        }
    }
}