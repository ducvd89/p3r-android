//! Smoother next start, learning on (`peanuts_swhot.h`): the pipelines a game's runs used, kept per
//! game and GPU driver beside the prewarm list.
//!
//! An entry is a prewarm list record's hash, bit 0 set (0 marks an empty slot), and the number of runs
//! since a run last used it. A save writes this run's records first (0 runs), then the runs before's
//! that this run did not use, a run older each, the youngest first; one unused for [`AGE_MAX`] runs is
//! dropped, and at most [`MAX`] are kept. A record a game update or another shader library no longer
//! has matches no record of the list: it is never made, and it ages out.

/// The most entries a file holds.
pub const MAX: usize = 4096;
/// A record unused for this many runs is dropped.
pub const AGE_MAX: u32 = 8;

const MAGIC: &[u8; 8] = b"PNSWHOT1";
const HDR: usize = 24;

/// One entry: a record's hash and the runs since a run last used it.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ent {
    pub h: u64,
    pub age: u8,
    pub pad: [u8; 7],
}

/// A file's bytes: the entries and the library it was saved with, or why it is not used.
pub fn parse(d: &[u8], layout: u32) -> Result<(Vec<Ent>, u64), &'static str> {
    if d.len() < HDR {
        return Err("short");
    }
    if &d[..8] != MAGIC {
        return Err("not a file of this form");
    }
    let n = u32::from_le_bytes(d[8..12].try_into().unwrap()) as usize;
    if u32::from_le_bytes(d[12..16].try_into().unwrap()) != layout {
        return Err("of another list layout (its hashes name no record of this one)");
    }
    if n > MAX {
        return Err("longer than it may be");
    }
    if d.len() != HDR + n * std::mem::size_of::<Ent>() {
        return Err("short");
    }
    let lib = u64::from_le_bytes(d[16..24].try_into().unwrap());
    let mut ent = Vec::with_capacity(n);
    for i in 0..n {
        let e = Ent { h: u64::from_le_bytes(d[HDR + i * 16..HDR + i * 16 + 8].try_into().unwrap()), age: d[HDR + i * 16 + 8], pad: d[HDR + i * 16 + 9..HDR + i * 16 + 16].try_into().unwrap() };
        // Bit 0 marks an empty slot: a record with none is not one of this list's.
        if e.h & 1 == 0 {
            return Err("damaged");
        }
        ent.push(e);
    }
    Ok((ent, lib))
}

/// The bytes a save writes: the header, then the entries.
pub fn file(layout: u32, lib: u64, e: &[Ent]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HDR + e.len() * std::mem::size_of::<Ent>());
    v.extend_from_slice(MAGIC);
    v.extend_from_slice(&(e.len() as u32).to_le_bytes());
    v.extend_from_slice(&layout.to_le_bytes());
    v.extend_from_slice(&lib.to_le_bytes());
    for x in e {
        v.extend_from_slice(&x.h.to_le_bytes());
        v.push(x.age);
        v.extend_from_slice(&x.pad);
    }
    v
}

/// The records this run used, in the order they were added. A hash has bit 0 set in the set.
#[derive(Default)]
pub struct Set {
    seen: std::collections::HashSet<u64>,
    order: Vec<u64>,
}

impl Set {
    /// 1 = new to the set.
    pub fn add(&mut self, h: u64) -> bool {
        let h = h | 1;
        if self.seen.insert(h) {
            self.order.push(h);
            true
        } else {
            false
        }
    }

    pub fn has(&self, h: u64) -> bool {
        self.seen.contains(&(h | 1))
    }

    /// The hashes, in the order they were added.
    pub fn all(&self) -> &[u64] {
        &self.order
    }
}

/// The entries a save writes: the run's records in the order they were used, then the runs before's
/// by age, the youngest first, each a run older, none the run used again nor any past `agemax`; at
/// most `max`.
pub fn merge(run: &Set, old: &[Ent], max: usize, agemax: u32) -> Vec<Ent> {
    let mut out: Vec<Ent> = Vec::new();
    for &h in run.all() {
        if out.len() >= max {
            break;
        }
        out.push(Ent { h, age: 0, pad: [0; 7] });
    }
    'ages: for age in 0..agemax {
        for e in old {
            if out.len() >= max {
                break 'ages;
            }
            if e.age as u32 == age && !run.has(e.h) {
                out.push(Ent { age: (age + 1) as u8, ..*e });
            }
        }
    }
    out
}

/// The prewarm's order: `n` records, the first `nm` of them mesh records (one thread takes those
/// first), `hot[i]`: record `i` is one the runs before used. In each of the two parts the hot ones
/// first, the list's order kept; with `only`, the hot ones alone. `nm` becomes the mesh part's new
/// size.
#[derive(Clone)]
pub struct Order {
    pub order: Vec<u32>,
    pub mark: Vec<bool>,
    pub nm: u32,
    pub hot_n: u32,
}

pub fn order(hot: &[bool], nm: u32, only: bool) -> Order {
    let n = hot.len() as u32;
    let m = if nm < n { nm } else { n };
    let mut o = Order { order: Vec::new(), mark: Vec::new(), nm: 0, hot_n: 0 };
    for part in 0..2 {
        let a = if part == 1 { m } else { 0 };
        let b = if part == 1 { n } else { m };
        for i in a..b {
            if hot[i as usize] {
                o.mark.push(true);
                o.order.push(i);
                o.hot_n += 1;
            }
        }
        if !only {
            for i in a..b {
                if !hot[i as usize] {
                    o.mark.push(false);
                    o.order.push(i);
                }
            }
        }
        if part == 0 {
            o.nm = o.order.len() as u32;
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_sixteen_bytes() {
        assert_eq!(std::mem::size_of::<Ent>(), 16);
        assert_eq!(MAX, 4096);
        assert_eq!(AGE_MAX, 8);
    }

    #[test]
    fn a_file_is_read_and_written_back() {
        let e = [Ent { h: 0x11, age: 3, pad: [0; 7] }, Ent { h: 0x21, age: 0, pad: [0; 7] }];
        let d = file(0x3710_792d, 0xabcd, &e);
        assert_eq!(d.len(), HDR + 32);
        let (back, lib) = parse(&d, 0x3710_792d).unwrap();
        assert_eq!(back, e);
        assert_eq!(lib, 0xabcd);
        // An empty file is a header and nothing else.
        let d = file(1, 2, &[]);
        assert_eq!(d.len(), HDR);
        assert_eq!(parse(&d, 1).unwrap(), (vec![], 2));
        // Why it is not used.
        assert_eq!(parse(&d[..HDR - 1], 1), Err("short"));
        let mut bad = d.clone();
        bad[0] = b'X';
        assert_eq!(parse(&bad, 1), Err("not a file of this form"));
        assert_eq!(parse(&d, 2), Err("of another list layout (its hashes name no record of this one)"));
        let mut bad = file(1, 2, &e);
        bad[8..12].copy_from_slice(&((MAX as u32) + 1).to_le_bytes());
        assert_eq!(parse(&bad, 1), Err("longer than it may be"));
        let mut bad = file(1, 2, &e);
        bad.truncate(HDR + 16);
        assert_eq!(parse(&bad, 1), Err("short"));
        // A hash with no bit 0 is not one of this list's records.
        let mut bad = file(1, 2, &[Ent { h: 0x10, age: 0, pad: [0; 7] }]);
        bad[HDR] = 0x10;
        assert_eq!(parse(&bad, 1), Err("damaged"));
    }

    #[test]
    fn the_set_keeps_the_order_and_the_bit() {
        let mut s = Set::default();
        assert!(s.add(4));
        assert!(s.add(6));
        assert!(!s.add(4));
        assert!(s.has(4));
        assert!(s.has(6));
        assert!(!s.has(8));
        // Bit 0 is set in the set, so an even hash and the one above it are the same record.
        assert!(s.has(5));
        assert!(s.has(7));
        assert_eq!(s.all(), &[5, 7]);
    }

    #[test]
    fn merge_keeps_the_runs_and_ages_the_rest() {
        let mut run = Set::default();
        run.add(0x11);
        let old = [Ent { h: 0x11, age: 0, pad: [0; 7] }, Ent { h: 0x21, age: 1, pad: [0; 7] }, Ent { h: 0x31, age: 0, pad: [0; 7] }];
        let m = merge(&run, &old, MAX, AGE_MAX);
        // The run's record first at 0 runs, then the others a run older, the youngest first.
        assert_eq!(m, vec![
            Ent { h: 0x11, age: 0, pad: [0; 7] },
            Ent { h: 0x31, age: 1, pad: [0; 7] },
            Ent { h: 0x21, age: 2, pad: [0; 7] },
        ]);
        // At most max.
        assert_eq!(merge(&run, &old, 2, AGE_MAX).len(), 2);
        // Past agemax it is dropped.
        assert_eq!(merge(&run, &old, MAX, 1), vec![Ent { h: 0x11, age: 0, pad: [0; 7] }, Ent { h: 0x31, age: 1, pad: [0; 7] }]);
    }

    #[test]
    fn order_puts_the_hot_first_in_each_part() {
        let hot = [false, true, false, true, true, false];
        let o = order(&hot, 3, false);
        // The mesh part (the first 3) then the rest, the hot ones first in each.
        assert_eq!(o.order, vec![1, 0, 2, 3, 4, 5]);
        assert_eq!(o.mark, vec![true, false, false, true, true, false]);
        assert_eq!(o.nm, 3);
        assert_eq!(o.hot_n, 3);
        // With only: the hot ones alone, and the mesh part's size is theirs.
        let o = order(&hot, 3, true);
        assert_eq!(o.order, vec![1, 3, 4]);
        assert_eq!(o.mark, vec![true, true, true]);
        assert_eq!(o.nm, 1);
        assert_eq!(o.hot_n, 3);
        // A mesh count past the list is the list.
        let o = order(&hot, 99, false);
        assert_eq!(o.order.len(), 6);
        assert_eq!(o.nm, 6);
        // None hot: the list as it is.
        let o = order(&[false; 4], 2, false);
        assert_eq!(o.order, vec![0, 1, 2, 3]);
        assert_eq!(o.hot_n, 0);
        assert_eq!(o.nm, 2);
    }
}
