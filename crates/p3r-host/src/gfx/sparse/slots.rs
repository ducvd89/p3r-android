//! The 64 MiB tile blocks a sparse image's tiles are bound from (`vka_sparse.c`).
//!
//! One block is 1024 tiles of 64 KiB of one memory type; a tile is handed out as `block * 1024 + bit + 1`,
//! so 0 means none. Blocks are kept in a table with holes: a block is freed when it is empty and another
//! block of its type still has room, and a new block goes into the first hole or at the end of the table.

/// One tile: 64 KiB, the standard 256x256 block at one byte a texel.
pub const TILE: u64 = 65536;
/// Tiles in a block.
pub const BLOCK_TILES: u32 = 1024;
/// Bytes in a block: 64 MiB.
pub const BLOCK_BYTES: u64 = (BLOCK_TILES as u64) * TILE;

/// Free-slot words of a block.
const WORDS: usize = (BLOCK_TILES / 64) as usize;

#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub mem: u64,
    pub mtype: u32,
    pub used: u32,
    pub bits: [u64; WORDS],
    /// The sparse value after which, empty, the block may be freed.
    pub free_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Slots {
    /// The block table, `None` a hole left by a freed block.
    blocks: Vec<Option<Block>>,
}

impl Slots {
    pub const fn new() -> Slots {
        Slots { blocks: Vec::new() }
    }

    /// A free tile of `mtype`: its id + 1. `None` when no block of the type has room: the caller
    /// allocates the memory and calls [`Slots::add_block`], then takes again.
    pub fn take(&mut self, mtype: u32) -> Option<u32> {
        let bi = self
            .blocks
            .iter()
            .position(|b| b.as_ref().is_some_and(|b| b.mtype == mtype && b.used < BLOCK_TILES))?;
        let b = self.blocks[bi].as_mut()?;
        for (w, word) in b.bits.iter_mut().enumerate() {
            let free = !*word;
            if free == 0 {
                continue;
            }
            let k = free.trailing_zeros();
            *word |= 1u64 << k;
            b.used += 1;
            return Some(bi as u32 * BLOCK_TILES + w as u32 * 64 + k + 1);
        }
        None
    }

    /// A block of freshly allocated memory of `mtype`, into the first hole of the table or at its end.
    pub fn add_block(&mut self, mtype: u32, mem: u64) {
        let b = Some(Block { mem, mtype, used: 0, bits: [0; WORDS], free_at: 0 });
        match self.blocks.iter().position(|x| x.is_none()) {
            Some(i) => self.blocks[i] = b,
            None => self.blocks.push(b),
        }
    }

    /// A tile back. `false`, and nothing changed, when it was never taken or is given back twice
    /// (`id` 0 counts: `id - 1` wraps and names no tile). `at`: the sparse value after which no
    /// binding uses it, so the block may be freed once it is past.
    pub fn give(&mut self, id: u32, at: u64) -> bool {
        let id = id.wrapping_sub(1);
        let bi = (id / BLOCK_TILES) as usize;
        let k = id % BLOCK_TILES;
        let Some(Some(b)) = self.blocks.get_mut(bi) else { return false };
        let w = (k / 64) as usize;
        let m = k % 64;
        if b.bits[w] >> m & 1 == 0 {
            return false;
        }
        b.bits[w] &= !(1u64 << m);
        b.used -= 1;
        if at > b.free_at {
            b.free_at = at;
        }
        true
    }

    /// The memory a tile is bound from and its offset in it. An id of no live block gives handle 0.
    pub fn mem(&self, id: u32) -> (u64, u64) {
        let id = id.wrapping_sub(1);
        let off = (id % BLOCK_TILES) as u64 * TILE;
        let mem = self
            .blocks
            .get((id / BLOCK_TILES) as usize)
            .and_then(|b| b.as_ref())
            .map_or(0, |b| b.mem);
        (mem, off)
    }

    /// Frees the empty blocks whose last unbind has run, while another block of their type has room.
    /// `now` is the sparse value now, asked at most once and only once a block passed both tests;
    /// `free` is called with the memory of each block freed. A block freed here is gone from the
    /// table, so it no longer counts as room for the blocks after it.
    pub fn trim(&mut self, now: impl FnOnce() -> u64, mut free: impl FnMut(u64)) {
        let mut now = Some(now);
        let mut at: Option<u64> = None;
        for i in 0..self.blocks.len() {
            let Some(b) = self.blocks[i].as_ref() else { continue };
            if b.used != 0 {
                continue;
            }
            let (mtype, free_at, mem) = (b.mtype, b.free_at, b.mem);
            let other = (0..self.blocks.len()).any(|j| {
                j != i && self.blocks[j].as_ref().is_some_and(|o| o.mtype == mtype && o.used < BLOCK_TILES)
            });
            if !other {
                continue;
            }
            let now_at = match at {
                Some(at) => at,
                None => now.take().map_or(0, |f| f()),
            };
            at = Some(now_at);
            if free_at > now_at {
                continue;
            }
            self.blocks[i] = None;
            free(mem);
        }
    }

    /// Bytes of tile blocks taken.
    pub fn bytes(&self) -> u64 {
        self.blocks.iter().filter(|b| b.is_some()).count() as u64 * BLOCK_BYTES
    }

    /// Live blocks.
    pub fn blocks(&self) -> u32 {
        self.blocks.iter().filter(|b| b.is_some()).count() as u32
    }

    /// Tiles taken, in all blocks.
    pub fn used(&self) -> u64 {
        self.blocks.iter().filter_map(|b| b.as_ref()).map(|b| b.used as u64).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The C's table, kept the slow way: one `Vec<u8>` per block, 0 or 1 a tile. A freed block keeps
    /// its place with an empty bit list, as a hole in the table.
    struct Model {
        mem: Vec<u64>,
        mtype: Vec<u32>,
        bits: Vec<Vec<u8>>,
        free_at: Vec<u64>,
    }

    impl Model {
        fn take(&mut self, mtype: u32) -> Option<u32> {
            let mut bi = None;
            for i in 0..self.bits.len() {
                if self.mtype[i] == mtype && self.bits[i].iter().filter(|b| **b == 1).count() < BLOCK_TILES as usize {
                    bi = Some(i);
                    break;
                }
            }
            let bi = bi?;
            for (k, bit) in self.bits[bi].iter_mut().enumerate() {
                if *bit == 0 {
                    *bit = 1;
                    return Some(bi as u32 * BLOCK_TILES + k as u32 + 1);
                }
            }
            None
        }
        fn add(&mut self, mtype: u32, mem: u64) {
            match self.mtype.iter().position(|m| *m == u32::MAX) {
                Some(i) => {
                    self.mem[i] = mem;
                    self.mtype[i] = mtype;
                    self.bits[i] = vec![0; BLOCK_TILES as usize];
                    self.free_at[i] = 0;
                }
                None => {
                    self.mem.push(mem);
                    self.mtype.push(mtype);
                    self.bits.push(vec![0; BLOCK_TILES as usize]);
                    self.free_at.push(0);
                }
            }
        }
        fn give(&mut self, id: u32, at: u64) -> bool {
            let id = id.wrapping_sub(1);
            let bi = (id / BLOCK_TILES) as usize;
            let k = (id % BLOCK_TILES) as usize;
            if self.bits.get(bi).map_or(false, |b| b[k] == 1) {
                self.bits[bi][k] = 0;
                if at > self.free_at[bi] {
                    self.free_at[bi] = at;
                }
                true
            } else {
                false
            }
        }
        fn trim(&mut self, now: u64, mut free: impl FnMut(usize)) {
            let mut i = 0;
            while i < self.bits.len() {
                if self.bits[i].iter().any(|b| *b == 1) {
                    i += 1;
                    continue;
                }
                if self.mtype[i] == u32::MAX {
                    i += 1; // a hole
                    continue;
                }
                let other = (0..self.bits.len()).any(|j| {
                    j != i && self.mtype[j] == self.mtype[i] && self.bits[j].iter().any(|b| *b == 0)
                });
                if other && self.free_at[i] <= now {
                    self.mtype[i] = u32::MAX;
                    self.bits[i].clear();
                    free(i);
                }
                i += 1;
            }
        }
    }

    fn lcg(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 11
    }

    #[test]
    fn a_block_is_taken_from_the_first_of_its_type_with_room() {
        let mut s = Slots::new();
        assert_eq!(s.take(3), None);
        s.add_block(3, 0x1000);
        assert_eq!(s.take(3), Some(1));
        assert_eq!(s.take(3), Some(2));
        // another type gets its own block, at the end of the table
        assert_eq!(s.take(4), None);
        s.add_block(4, 0x2000);
        assert_eq!(s.take(4), Some(1024 + 1));
        assert_eq!(s.mem(1025), (0x2000, 0));
        assert_eq!(s.mem(2), (0x1000, TILE));
        assert_eq!(s.blocks(), 2);
        assert_eq!(s.bytes(), 2 * BLOCK_BYTES);
        assert_eq!(s.used(), 3);
    }

    #[test]
    fn a_freed_block_leaves_a_hole_that_a_later_block_fills() {
        let mut s = Slots::new();
        s.add_block(3, 0x1000);
        s.add_block(3, 0x2000);
        let a = s.take(3).unwrap();
        let b = s.take(3).unwrap();
        assert!(s.give(a, 5));
        assert!(s.give(b, 5));
        assert!(!s.give(a, 5)); // twice
        assert!(!s.give(0, 5)); // never taken
        s.trim(|| 9, |_| {});
        assert_eq!(s.blocks(), 1);
        s.add_block(3, 0x3000);
        // the hole is the first block, so its tiles are again ids 1..
        assert_eq!(s.take(3), Some(1));
        assert_eq!(s.mem(1), (0x3000, 0));
    }

    #[test]
    fn a_block_is_kept_while_it_is_the_only_one_with_room() {
        let mut s = Slots::new();
        s.add_block(3, 0x1000);
        let a = s.take(3).unwrap();
        s.give(a, 1);
        s.trim(|| 9, |_| {});
        assert_eq!(s.blocks(), 1); // no other block of type 3 has room
        s.add_block(3, 0x2000);
        s.trim(|| 0, |_| {});
        assert_eq!(s.blocks(), 1); // the empty one is the first, and the other has room
    }

    #[test]
    fn trim_asks_now_once_and_only_for_a_block_that_passed() {
        let mut s = Slots::new();
        s.trim(|| panic!("no block at all"), |_| {});
        s.add_block(3, 0x1000);
        let a = s.take(3).unwrap();
        s.give(a, 4);
        // not empty, and no other block: now is not asked
        s.trim(|| panic!("not yet"), |_| {});
        s.add_block(3, 0x2000);
        let mut asked = 0;
        s.trim(
            || {
                asked += 1;
                10
            },
            |_| {},
        );
        assert_eq!(asked, 1);
        assert_eq!(s.blocks(), 1); // free_at 4 <= 10, so the first goes; the second is not empty
        assert_eq!(s.used(), 0);
    }

    #[test]
    fn a_long_run_matches_the_model() {
        let mut s = Slots::new();
        let mut m = Model { mem: vec![], mtype: vec![], bits: vec![], free_at: vec![] };
        let mut seed = 0x1234_5678_u64;
        let mut live: Vec<u32> = vec![];
        for step in 0..60_000u32 {
            let mut freed: Vec<u64> = vec![];
            match lcg(&mut seed) % 10 {
                0..=5 => {
                    let t = (lcg(&mut seed) % 3) as u32;
                    // no block of the type has room: the memory is allocated and the block added
                    let mut id = s.take(t);
                    if id.is_none() {
                        let mem = 0x1000 + (m.mem.len() as u64) * 0x1000;
                        s.add_block(t, mem);
                        m.add(t, mem);
                        id = s.take(t);
                    }
                    let id = id.unwrap();
                    assert_eq!(id, m.take(t).unwrap(), "step {step}");
                    assert_eq!(s.mem(id).0, m.mem[(id.wrapping_sub(1) / BLOCK_TILES) as usize]);
                    live.push(id);
                }
                6..=8 if !live.is_empty() => {
                    let k = (lcg(&mut seed) % live.len() as u64) as usize;
                    let id = live.remove(k);
                    let at = lcg(&mut seed) % 7;
                    assert_eq!(s.give(id, at), m.give(id, at), "step {step} id {id}");
                }
                _ => {
                    let now = lcg(&mut seed) % 9;
                    s.trim(|| now, |mem| freed.push(mem));
                    let mut idx: Vec<usize> = vec![];
                    m.trim(now, |i| idx.push(i));
                    let got: Vec<u64> = idx.iter().map(|i| m.mem[*i]).collect();
                    assert_eq!(freed, got, "step {step}");
                    let nb = m.bits.iter().filter(|b| !b.is_empty()).count();
                    assert_eq!(s.blocks() as usize, nb, "step {step}");
                    assert_eq!(s.bytes() as usize, nb * BLOCK_BYTES as usize, "step {step}");
                    assert_eq!(s.used() as usize, m.bits.iter().map(|b| b.iter().filter(|x| **x == 1).count()).sum::<usize>(), "step {step}");
                }
            }
        }
        assert!(!live.is_empty());
    }
}