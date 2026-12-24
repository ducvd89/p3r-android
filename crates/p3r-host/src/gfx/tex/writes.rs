//! The GPU-written ranges of `vka_texfollow.h` (second half): every image the GPU writes enters a set of
//! guest ranges with the epoch of its newest write, so a followed image is uploaded again after a CPU
//! write only when no GPU-written image over its storage was written after its last upload.

/// One range as the tracker keeps it: [lo, hi), its owner (an image).
#[derive(Clone, Copy)]
struct Entry {
    lo: u64,
    hi: u64,
    owner: usize,
}

/// The GPU-written ranges, [lo, hi) per owner, sorted by lo. An owner is in it once: a write by an owner
/// already there moves it to the new range. `maxlen` is the longest range ever added; it bounds how far
/// `max` scans back from the query's end, and it never shrinks on a drop, which keeps it a bound.
#[derive(Default)]
pub struct GpuWrites {
    e: Vec<Entry>,
    maxlen: u64,
}

impl GpuWrites {
    /// The first entry whose lo is at or after `lo`.
    fn find(&self, lo: u64) -> usize {
        self.e.partition_point(|x| x.lo < lo)
    }

    /// Add [lo, hi) for `owner`: true = added (an owner already there moves to the new range); false =
    /// empty range or a null owner.
    pub fn add(&mut self, lo: u64, hi: u64, owner: usize) -> bool {
        if hi <= lo || owner == 0 {
            return false;
        }
        self.drop_owner(owner);
        let i = self.find(lo);
        self.e.insert(i, Entry { lo, hi, owner });
        let len = hi - lo;
        if len > self.maxlen {
            self.maxlen = len;
        }
        true
    }

    /// Drop every range of `owner`: true = it was there.
    pub fn drop_owner(&mut self, owner: usize) -> bool {
        match self.e.iter().position(|x| x.owner == owner) {
            Some(i) => {
                self.e.remove(i);
                true
            }
            None => false,
        }
    }

    /// The newest epoch of the owners whose range overlaps [lo, hi) (0: none, or none that counts). The
    /// callback says 0 for an owner that does not count.
    pub fn max(&self, lo: u64, hi: u64, epoch: impl Fn(usize) -> u64) -> u64 {
        if hi <= lo || self.e.is_empty() {
            return 0;
        }
        let mut best = 0;
        let mut i = self.find(hi);
        while i > 0 {
            i -= 1;
            let e = &self.e[i];
            if e.lo.wrapping_add(self.maxlen) <= lo {
                break;
            }
            if e.hi <= lo {
                continue;
            }
            let v = epoch(e.owner);
            if v > best {
                best = v;
            }
        }
        best
    }

    pub fn len(&self) -> usize {
        self.e.len()
    }
}

/// The decisions the rule made, cumulative (`VKA_TF_*`).
pub enum Step {
    /// First uses tracked from the storage by tex_dirty_upload's old path (a key in force).
    FirstKey,
    /// First uses tracked by the follow rule.
    First,
    /// Of those, storage all zero at the first use.
    FirstEmpty,
    /// First uses of the shape the rule declined: a GPU-written image lies over the storage.
    FirstGpu,
    /// Flushes over a registered texture with no image yet.
    FlushNew,
    /// Flushes over a texture with an image: uploaded again at the next prepare.
    FlushRedo,
    /// Flushes declined: the image is GPU content, or a GPU-written image lies over the storage.
    FlushGpu,
    /// Re-uploads of followed images after a CPU write.
    Reup,
    /// Re-uploads declined: a GPU write over the storage came after the last upload.
    SkipGpu,
}

impl Step {
    /// `VKA_TF_N`: the number of steps.
    pub const N: usize = 9;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_keeps_sorted_and_owner_once() {
        let mut g = GpuWrites::default();
        assert!(g.add(100, 200, 1));
        assert!(g.add(0, 50, 2));
        assert!(g.add(300, 400, 3));
        assert_eq!(g.len(), 3);
        assert_eq!(g.e[0].lo, 0);
        assert_eq!(g.e[1].lo, 100);
        assert_eq!(g.e[2].lo, 300);
        // an owner already there moves to the new range
        assert!(g.add(250, 260, 1));
        assert_eq!(g.len(), 3);
        assert_eq!(g.e[1].lo, 250);
        // empty range or null owner
        assert!(!g.add(10, 10, 4));
        assert!(!g.add(0, 5, 0));
        assert_eq!(g.len(), 3);
    }

    #[test]
    fn drop_owner() {
        let mut g = GpuWrites::default();
        g.add(0, 50, 1);
        g.add(100, 200, 2);
        assert!(g.drop_owner(1));
        assert_eq!(g.len(), 1);
        assert!(!g.drop_owner(1));
        assert!(!g.drop_owner(9));
    }

    #[test]
    fn maxlen_only_grows() {
        let mut g = GpuWrites::default();
        g.add(0, 1000, 1);
        assert_eq!(g.maxlen, 1000);
        g.add(2000, 2500, 2); // shorter
        assert_eq!(g.maxlen, 1000);
        g.drop_owner(1);
        assert_eq!(g.maxlen, 1000); // never shrinks
    }

    #[test]
    fn max_finds_overlapping_epochs() {
        let mut g = GpuWrites::default();
        g.add(0, 100, 1);
        g.add(200, 300, 2);
        // epoch by owner: owner 1 -> 5, owner 2 -> 9
        let ep = |o: usize| if o == 1 { 5 } else { 9 };
        // query over [0, 100): only owner 1
        assert_eq!(g.max(0, 100, ep), 5);
        // query over [50, 250): both
        assert_eq!(g.max(50, 250, ep), 9);
        // query with no overlap
        assert_eq!(g.max(400, 500, ep), 0);
        // empty range
        assert_eq!(g.max(0, 0, ep), 0);
    }
}
