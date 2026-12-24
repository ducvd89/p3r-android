//! Lazy matching over hash chains, with the format's three repeated offsets.

use super::sequences::Sequence;

const HASH_LOG: u32 = 16;
const CHAIN_LOG: u32 = 15;
const CHAIN_MASK: usize = (1 << CHAIN_LOG) - 1;
/// Chain links followed per position.
const DEPTH: u32 = 4;
/// A match this long is taken without looking further.
const ENOUGH: usize = 128;
const MIN_MATCH: usize = 4;
const MIN_REPEAT: usize = 3;

#[inline]
fn read4(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..)?.first_chunk::<4>().map(|b| u32::from_le_bytes(*b))
}

/// Equal bytes of `d[a..end]` and `d[b..end]`, with `a < b <= end <= d.len()`.
#[inline]
fn common(d: &[u8], a: usize, b: usize, end: usize) -> usize {
    let (Some(x), Some(y)) = (d.get(a..end), d.get(b..end)) else { return 0 };
    let (xw, _) = x.as_chunks::<8>();
    let (yw, _) = y.as_chunks::<8>();
    let mut n = 0;
    for (p, q) in xw.iter().zip(yw) {
        let diff = u64::from_le_bytes(*p) ^ u64::from_le_bytes(*q);
        if diff != 0 {
            return n + (diff.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    n + x.iter().skip(n).zip(y.iter().skip(n)).take_while(|(p, q)| p == q).count()
}

#[derive(Clone, Copy)]
struct Found {
    start: usize,
    length: usize,
    /// bytes back
    distance: usize,
    /// about how many bits it saves, to compare two matches
    gain: i32,
}

/// The offsets the decoder keeps (RFC 8878 3.1.1.5).
#[derive(Clone, Copy)]
pub(super) struct Repeats([usize; 3]);

impl Default for Repeats {
    fn default() -> Self {
        Self([1, 4, 8])
    }
}

impl Repeats {
    /// The offset value that means `distance` after `literals` literals, and the history after it.
    fn code(&mut self, distance: usize, literals: usize) -> u32 {
        let [a, b, c] = self.0;
        // with no literals the three names shift by one, and the third means "the first less 1"
        let names = if literals > 0 { [a, b, c] } else { [b, c, a.wrapping_sub(1)] };
        match names.iter().position(|&n| n == distance) {
            Some(i) => {
                let slot = i + usize::from(literals == 0);
                self.0 = match slot {
                    0 => [a, b, c],
                    1 => [b, a, c],
                    _ => [distance, a, b],
                };
                i as u32 + 1
            }
            None => {
                self.0 = [distance, a, b];
                distance as u32 + 3
            }
        }
    }
}

pub(super) struct Matcher {
    /// position + 1 of the latest bytes with each hash; 0 is none
    head: Vec<u32>,
    chain: Vec<u32>,
    /// the first position not yet in the tables
    next: usize,
    shift: u32,
}

impl Default for Matcher {
    fn default() -> Self {
        Self { head: Vec::new(), chain: vec![0; 1 << CHAIN_LOG], next: 0, shift: 0 }
    }
}

impl Matcher {
    /// Forgets the last input; a small one gets a small table.
    pub fn reset(&mut self, len: usize) {
        let log = (len.max(2).ilog2() + 1).clamp(8, HASH_LOG);
        self.head.clear();
        self.head.resize(1 << log, 0);
        self.shift = 32 - log;
        self.next = 0;
    }

    #[inline]
    fn hash(&self, v: u32) -> usize {
        (v.wrapping_mul(0x9E37_79B1) >> self.shift) as usize
    }

    #[inline]
    fn insert_to(&mut self, d: &[u8], to: usize) {
        while self.next < to {
            let Some(v) = read4(d, self.next) else { break };
            let h = self.hash(v);
            if let Some(head) = self.head.get_mut(h) {
                self.chain[self.next & CHAIN_MASK] = *head;
                *head = self.next as u32 + 1;
            }
            self.next += 1;
        }
    }

    /// The match worth the most at `i`, ending at or before `end`.
    fn find(&mut self, d: &[u8], i: usize, end: usize, reps: &Repeats, literals: usize) -> Option<Found> {
        let here = read4(d, i)?;
        let mut best: Option<Found> = None;
        let mut longest = 0;
        let [a, b, c] = reps.0;
        let names = if literals > 0 { [a, b, c] } else { [b, c, a.wrapping_sub(1)] };
        for distance in names {
            if distance == 0 || distance > i {
                continue;
            }
            let length = common(d, i - distance, i, end);
            if length >= MIN_REPEAT {
                let gain = length as i32 * 4 - 1;
                if best.is_none_or(|b| gain > b.gain) {
                    best = Some(Found { start: i, length, distance, gain });
                }
            }
        }
        if best.is_some_and(|b| b.length >= ENOUGH) {
            return best;
        }
        self.insert_to(d, i);
        let mut at = self.head.get(self.hash(here)).copied().unwrap_or(0) as usize;
        let mut last = i;
        for _ in 0..DEPTH {
            let Some(p) = at.checked_sub(1) else { break };
            // a chain slot written again since points forwards or past the window
            if p >= last || i - p > CHAIN_MASK {
                break;
            }
            last = p;
            // only a match that reaches past the longest one so far is worth counting
            if longest < MIN_MATCH || d.get(p + longest) == d.get(i + longest) {
                let length = common(d, p, i, end);
                if length >= MIN_MATCH && length > longest {
                    longest = length;
                    let distance = i - p;
                    let gain = length as i32 * 4 - (distance as u32 + 3).ilog2() as i32;
                    if best.is_none_or(|b| gain > b.gain) {
                        best = Some(Found { start: i, length, distance, gain });
                    }
                    if length >= ENOUGH || i + length >= end {
                        break;
                    }
                }
            }
            at = self.chain[p & CHAIN_MASK] as usize;
        }
        best
    }

    /// Parses `d[start..end]` into `seqs` and `literals`; matches may reach back before `start`. Stops early
    /// when `limit` sequences are full and returns where it got to.
    pub fn parse(
        &mut self,
        d: &[u8],
        (start, end): (usize, usize),
        reps: &mut Repeats,
        seqs: &mut Vec<Sequence>,
        literals: &mut Vec<u8>,
        limit: usize,
    ) -> usize {
        let mut anchor = start;
        let mut i = start;
        while i + MIN_MATCH <= end {
            if seqs.len() >= limit {
                literals.extend_from_slice(d.get(anchor..i).unwrap_or_default());
                return i;
            }
            let Some(mut m) = self.find(d, i, end, reps, i - anchor) else {
                // skip faster through bytes that do not match anything
                i += 1 + ((i - anchor) >> 8);
                continue;
            };
            // lazy: a better match one byte on wins, at the price of those literals
            let mut look = i + 1;
            while look <= m.start + 1 && look + MIN_MATCH <= end && m.length < ENOUGH {
                if let Some(n) = self.find(d, look, end, reps, look - anchor)
                    && n.gain > m.gain + 3 * (look - m.start) as i32
                {
                    m = n;
                }
                look += 1;
            }
            // the match may begin earlier than where it was found
            while m.start > anchor && m.start > m.distance && d.get(m.start - 1) == d.get(m.start - 1 - m.distance) {
                m.start -= 1;
                m.length += 1;
            }
            let run = m.start - anchor;
            literals.extend_from_slice(d.get(anchor..m.start).unwrap_or_default());
            let offset = reps.code(m.distance, run);
            seqs.push(Sequence { literals: run as u32, length: m.length as u32, offset });
            i = m.start + m.length;
            anchor = i;
            self.insert_to(d, i.min(end));
        }
        literals.extend_from_slice(d.get(anchor..end).unwrap_or_default());
        end
    }
}
