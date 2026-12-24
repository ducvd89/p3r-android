//! The process's memory maps budget (`vka_mapbudget.h`).
//!
//! Linux gives a process at most `vm.max_map_count` mappings (65,530 by default); past it any mmap,
//! mprotect or munmap that needs one more fails with ENOMEM, in whatever thread asks. The dirty-page
//! tracker's write protections split placed pool memory, and the GPU driver's mappings (kgsl) never
//! merge again: a split stays until the mapping goes. So the count is read from /proc/self/maps and
//! the tracker made coarser as it climbs, and past the budget the placed segments with the most
//! pieces get their CPU map made again in one piece, which is the only way a driver mapping's pieces
//! become one again.

use super::Range;

/// Compaction starts from this share of `vm.max_map_count`.
pub const BUDGET_PCT: i64 = 75;
/// ... and stops here.
pub const TARGET_PCT: i64 = 55;

/// From this share on the tracker works in blocks of the base size.
const FIRST_PCT: i64 = 40;
/// ... and in blocks four times larger at every further step.
const STEP_PCT: i64 = 10;
const STEPS: i64 = 3;
/// A segment of fewer pieces is not worth its compaction: it stamps every page of it.
const MIN_PIECES: i32 = 16;

/// The tracker's block size at `count` maps of `max` (`base`: its first block size). `None`: no
/// change asked for, under the first share or nothing known.
pub fn block(count: i64, max: i64, base: usize) -> Option<usize> {
    if max <= 0 || count < 0 || base == 0 || count * 100 < FIRST_PCT * max {
        return None;
    }
    let mut b = base;
    for s in 1..=STEPS {
        if count * 100 >= (FIRST_PCT + s * STEP_PCT) * max {
            b <<= 2;
        }
    }
    Some(b)
}

/// Maps to shed by compaction: down to the target once at the budget or over, 0 under it.
pub fn shed(count: i64, max: i64) -> i64 {
    if max <= 0 || count * 100 < BUDGET_PCT * max {
        return 0;
    }
    let t = max * TARGET_PCT / 100;
    if count > t {
        count - t
    } else {
        0
    }
}

/// What one scan knows of a placed segment.
pub struct Seg {
    pub range: Range,
    pub pieces: i32,
    /// An exported alias has no placed map to make again.
    pub alias: bool,
}

/// The segments to compact: the most pieces first (a segment of p pieces becomes one, p - 1 maps
/// fewer), until `shed` is covered or `max` are taken. Aliases and segments of fewer than
/// [`MIN_PIECES`] pieces are never taken. The second value is the maps they shed.
pub fn pick(segs: &[Seg], shed: i64, max: usize) -> (Vec<usize>, i64) {
    let mut idx = Vec::new();
    let mut got = 0i64;
    while idx.len() < max && got < shed {
        let mut best = None;
        for (i, s) in segs.iter().enumerate() {
            if s.pieces < MIN_PIECES || s.alias || idx.contains(&i) {
                continue;
            }
            // strictly greater: the first of equals is the one taken
            if best.map_or(true, |b: usize| s.pieces > segs[b].pieces) {
                best = Some(i);
            }
        }
        let Some(b) = best else { break };
        idx.push(b);
        got += i64::from(segs[b].pieces) - 1;
    }
    (idx, got)
}

/// The segment (sorted, disjoint) holding `a`.
pub fn find(segs: &[Seg], a: u64) -> Option<usize> {
    let mut hit = None;
    let mut l = 0;
    let mut h = segs.len();
    while l < h {
        let m = (l + h) / 2;
        if segs[m].range.lo <= a {
            hit = Some(m);
            l = m + 1;
        } else {
            h = m;
        }
    }
    hit.filter(|&m| a < segs[m].range.hi)
}

/// One line of /proc/self/maps without its newline: its start address, and whether it is the GPU
/// kernel driver's. `None`: not a line. More than 16 hex digits wrap.
pub fn line(ln: &[u8]) -> Option<(u64, bool)> {
    let mut a = 0u64;
    let mut i = 0;
    while i < ln.len() {
        let d = match ln[i] {
            b'0'..=b'9' => u64::from(ln[i] - b'0'),
            b'a'..=b'f' => u64::from(ln[i] - b'a') + 10,
            b'A'..=b'F' => u64::from(ln[i] - b'A') + 10,
            _ => break,
        };
        a = a.wrapping_shl(4) | d;
        i += 1;
    }
    if i == 0 || i >= ln.len() || ln[i] != b'-' {
        return None;
    }
    let kgsl = ln[i..].windows(4).any(|w| w == b"kgsl");
    Some((a, kgsl))
}

/// What one scan of /proc/self/maps counted.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Count {
    pub total: i64,
    pub guest: i64,
    pub placed: i64,
    pub outside_kgsl: i64,
}

/// One line of /proc/self/maps is at most this; a longer one is not the maps' text.
const BUF: usize = 131072;

/// Reads `from` to the end and counts it. `None`: a read failed, or a line is longer than the
/// buffer. Lines arrive cut anywhere, so what is not a whole line yet stays in the buffer.
pub fn scan(from: &mut impl std::io::Read, guest: Range, segs: &mut [Seg]) -> Option<Count> {
    let mut c = Count::default();
    for s in segs.iter_mut() {
        s.pieces = 0;
    }
    let mut buf = vec![0u8; BUF];
    let mut have = 0;
    loop {
        if have == BUF {
            return None;
        }
        let n = match from.read(&mut buf[have..]) {
            Ok(0) => 0,
            Ok(n) => n,
            // an interrupted read is a failure too, as a -1 of read is: the scan is retried later
            Err(_) => return None,
        };
        have += n;
        if n == 0 {
            break;
        }
        let mut s = 0;
        for i in 0..have {
            if buf[i] != b'\n' {
                continue;
            }
            if let Some((a, kgsl)) = line(&buf[s..i]) {
                c.total += 1;
                if a >= guest.lo && a < guest.hi {
                    c.guest += 1;
                    if let Some(g) = find(segs, a) {
                        c.placed += 1;
                        segs[g].pieces += 1;
                    }
                } else {
                    c.outside_kgsl += i64::from(kgsl);
                }
            }
            s = i + 1;
        }
        buf.copy_within(s..have, 0);
        have -= s;
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind, Read, Result};

    fn r(lo: u64, hi: u64) -> Range {
        Range { lo, hi }
    }

    fn seg(range: Range, pieces: i32, alias: bool) -> Seg {
        Seg { range, pieces, alias }
    }

    #[test]
    fn the_block_grows_four_times_at_each_step() {
        let base = 64 << 10;
        assert_eq!(block(399, 1000, base), None);
        assert_eq!(block(400, 1000, base), Some(base));
        assert_eq!(block(499, 1000, base), Some(base));
        assert_eq!(block(500, 1000, base), Some(base << 2));
        assert_eq!(block(599, 1000, base), Some(base << 2));
        assert_eq!(block(600, 1000, base), Some(base << 4));
        assert_eq!(block(699, 1000, base), Some(base << 4));
        assert_eq!(block(700, 1000, base), Some(base << 6));
        assert_eq!(block(5000, 1000, base), Some(base << 6)); // three steps at most
        assert_eq!(block(400, 0, base), None);
        assert_eq!(block(-1, 1000, base), None);
        assert_eq!(block(400, 1000, 0), None);
    }

    #[test]
    fn the_shed_starts_at_the_budget_and_goes_to_the_target() {
        assert_eq!(shed(749, 1000), 0);
        assert_eq!(shed(750, 1000), 200); // 750 down to 550
        assert_eq!(shed(1000, 1000), 450);
        assert_eq!(shed(550, 1000), 0);
        assert_eq!(shed(751, 1000), 201);
        assert_eq!(shed(1000, 0), 0);
    }

    #[test]
    fn pick_takes_the_most_pieces_first_and_the_first_of_equals() {
        let s = vec![
            seg(r(0, 100), 20, false),
            seg(r(100, 200), 50, false),
            seg(r(200, 300), 50, false),
            seg(r(300, 400), 5, false), // under the minimum
            seg(r(400, 500), 99, true), // an alias
        ];
        let (idx, got) = pick(&s, 1000, 8);
        assert_eq!(idx, &[1, 2, 0]); // the two of 50 in order, then the one of 20
        assert_eq!(got, 117);
        let (idx, got) = pick(&s, 30, 8);
        assert_eq!(idx, &[1]); // 49 maps is past the 30 asked for
        assert_eq!(got, 49);
        let (idx, _) = pick(&s, 1000, 1);
        assert_eq!(idx, &[1]);
        let (idx, got) = pick(&s, 0, 8);
        assert!(idx.is_empty()); // nothing to shed
        assert_eq!(got, 0);
        let (idx, got) = pick(&s, 1000, 0);
        assert!(idx.is_empty());
        assert_eq!(got, 0);
    }

    #[test]
    fn find_is_a_binary_search_over_the_sorted_segments() {
        let s = vec![
            seg(r(0, 100), 0, false),
            seg(r(100, 200), 0, false),
            seg(r(300, 400), 0, false),
        ];
        assert_eq!(find(&s, 0), Some(0));
        assert_eq!(find(&s, 99), Some(0));
        assert_eq!(find(&s, 100), Some(1));
        assert_eq!(find(&s, 199), Some(1));
        assert_eq!(find(&s, 250), None); // in the gap
        assert_eq!(find(&s, 300), Some(2));
        assert_eq!(find(&s, 400), None); // at the end
        assert_eq!(find(&[], 0), None);
    }

    #[test]
    fn a_line_is_its_start_address_and_whether_it_is_kgsl() {
        assert_eq!(line(b"7f0000000000-7f0000001000 rw-p 00000000 00:00 0"), Some((0x7f0000000000, false)));
        assert_eq!(line(b"7f00-7f10 r-xp 0 ABCDEF /dev/kgsl-3d0"), Some((0x7f00, true)));
        assert_eq!(line(b"7f00-7f10 r-xp 0 /dev/KGSL"), Some((0x7f00, false))); // it is compared as it is
        assert_eq!(line(b"-7f10 r-xp"), None); // no digits
        assert_eq!(line(b"7f00 r-xp"), None); // no '-'
        assert_eq!(line(b"7f00-"), Some((0x7f00, false))); // nothing after it
        assert_eq!(line(b""), None);
        // more than 16 digits wrap
        assert_eq!(line(b"ffffffffffffffffffff-1 x"), Some((u64::MAX, false)));
        // "kgsl" is looked for from the '-' on
        assert_eq!(line(b"7f00-kgsl x"), Some((0x7f00, true)));
    }

    /// A reader that gives a few bytes at a time, so lines are cut anywhere.
    struct Chunks<'a> {
        data: &'a [u8],
        at: usize,
        n: usize,
    }

    impl Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            if self.at >= self.data.len() {
                return Ok(0);
            }
            let want = 1 + self.n % 7;
            self.n += 1;
            let n = want.min(buf.len()).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    struct Failing;
    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> Result<usize> {
            Err(Error::new(ErrorKind::Other, "no"))
        }
    }

    /// One read takes everything: the buffer test needs no cut lines, and a few bytes at a time over
    /// 128 KiB would rescan the buffer as often as it fills it.
    struct Whole<'a> {
        data: &'a [u8],
        at: usize,
    }

    impl Read for Whole<'_> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            let n = buf.len().min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    struct Interrupted;
    impl Read for Interrupted {
        fn read(&mut self, _: &mut [u8]) -> Result<usize> {
            Err(Error::new(ErrorKind::Interrupted, "again"))
        }
    }

    const MAPS: &[u8] = b"7f0000000000-7f0000001000 rw-p 00000000 00:00 0\n\
                          7f0000001000-7f0000002000 rw-p 00000000 00:00 0\n\
                          8000000000-8000001000 r-xp 0 00:00 0 /dev/kgsl-3d0\n\
                          9000000000-9000001000 r--p 00000000 00:00 0 [anon:stack_and_tls:1]\n";

    #[test]
    fn a_scan_counts_the_lines_and_the_pieces_of_each_segment() {
        let mut segs = vec![seg(r(0x7f0000000000, 0x7f0000002000), 0, false)];
        let mut c = Chunks { data: MAPS, at: 0, n: 0 };
        let got = scan(&mut c, r(0x7f0000000000, 0x7f0000002000), &mut segs).unwrap();
        assert_eq!(got, Count { total: 4, guest: 2, placed: 2, outside_kgsl: 1 });
        assert_eq!(segs[0].pieces, 2);
    }

    #[test]
    fn a_scan_counts_the_pieces_of_every_segment() {
        let mut segs = vec![seg(r(0x7f0000000000, 0x7f0000001000), 9, false), seg(r(0x7f0000001000, 0x7f0000002000), 9, false)];
        let mut c = Chunks { data: MAPS, at: 0, n: 0 };
        let got = scan(&mut c, r(0, u64::MAX), &mut segs).unwrap();
        assert_eq!(got.placed, 2);
        assert_eq!(segs[0].pieces, 1);
        assert_eq!(segs[1].pieces, 1);
        assert_eq!(got.guest, 4); // every line is in the guest block
        assert_eq!(got.outside_kgsl, 0); // and so none of them is outside it
    }

    #[test]
    fn a_scan_starts_from_no_pieces() {
        let mut segs = vec![seg(r(0x7f0000000000, 0x7f0000002000), 7, false)];
        let mut c = Chunks { data: MAPS, at: 0, n: 0 };
        scan(&mut c, r(0x7f0000000000, 0x7f0000002000), &mut segs).unwrap();
        assert_eq!(segs[0].pieces, 2); // not 9
    }

    #[test]
    fn a_line_without_its_newline_does_not_count() {
        let mut segs: Vec<Seg> = vec![];
        let data = b"7f0000000000-7f0000001000 rw-p 00000000 00:00 0\n7f0000001000-7f0000002000 rw-p";
        let mut c = Chunks { data, at: 0, n: 0 };
        let got = scan(&mut c, r(0, u64::MAX), &mut segs).unwrap();
        assert_eq!(got.total, 1);
    }

    #[test]
    fn a_line_longer_than_the_buffer_fails_the_scan() {
        let mut segs: Vec<Seg> = vec![];
        let mut data = vec![b'x'; BUF + 1];
        data.extend_from_slice(b"7f0000000000-7f0000001000 rw-p 00000000 00:00 0\n");
        let mut c = Whole { data: &data, at: 0 };
        assert!(scan(&mut c, r(0, u64::MAX), &mut segs).is_none());
    }

    #[test]
    fn a_read_that_fails_or_is_interrupted_fails_the_scan() {
        let mut segs: Vec<Seg> = vec![];
        assert!(scan(&mut Failing, r(0, u64::MAX), &mut segs).is_none());
        assert!(scan(&mut Interrupted, r(0, u64::MAX), &mut segs).is_none());
    }

    #[test]
    fn an_empty_input_is_a_scan_of_nothing() {
        let mut segs: Vec<Seg> = vec![];
        let mut c = Chunks { data: b"", at: 0, n: 0 };
        assert_eq!(scan(&mut c, r(0, u64::MAX), &mut segs), Some(Count::default()));
    }
}
