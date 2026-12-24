//! The sequences section (RFC 8878 3.1.1.3.2): codes, the three tables and the interleaved stream.

use super::bits::BitWriter;
use super::fse;

/// One match and the literals in front of it.
#[derive(Clone, Copy)]
pub(super) struct Sequence {
    pub literals: u32,
    /// at least 3
    pub length: u32,
    /// the offset value of the format: 1 to 3 name a repeated offset, above that it is the offset + 3
    pub offset: u32,
}

const LL_EXTRA: [u8; 36] =
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_EXTRA: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2,
    3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];

const LL_DEFAULT: [i16; 36] =
    [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ML_DEFAULT: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
const OF_DEFAULT: [i16; 29] =
    [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];

/// A length's code, and the value its extra bits are cut from (the baselines of the long codes are powers of two).
#[inline]
fn ll_code(v: u32) -> (u8, u32) {
    match v {
        0..16 => (v as u8, 0),
        16..24 => (16 + ((v - 16) / 2) as u8, v),
        24..32 => (20 + ((v - 24) / 4) as u8, v - 24),
        32..48 => (22 + ((v - 32) / 8) as u8, v - 32),
        48..64 => (24, v - 48),
        _ => ((v.ilog2() + 19).min(35) as u8, v),
    }
}

/// `v` is the match length less 3.
#[inline]
fn ml_code(v: u32) -> (u8, u32) {
    match v {
        0..32 => (v as u8, 0),
        32..40 => (32 + ((v - 32) / 2) as u8, v),
        40..48 => (36 + ((v - 40) / 4) as u8, v - 40),
        48..64 => (38 + ((v - 48) / 8) as u8, v - 48),
        64..96 => (40 + ((v - 64) / 16) as u8, v - 64),
        96..128 => (42, v - 96),
        _ => ((v.ilog2() + 36).min(52) as u8, v),
    }
}

#[derive(Clone, Copy)]
struct Codes {
    ll: u8,
    ml: u8,
    of: u8,
}

/// Picks the cheapest of the predefined table, one symbol, and a table of this block's counts; appends
/// the table's description and returns the mode.
fn choose(
    enc: &mut fse::Encoder,
    counts: &[u32],
    predefined: (&[i16], u32),
    max_log: u32,
    scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> u8 {
    let total: usize = counts.iter().map(|&c| c as usize).sum();
    let distinct = counts.iter().filter(|&&c| c > 0).count();
    let fixed = fse::cost(counts, predefined.0, predefined.1);
    if distinct == 1 {
        let symbol = counts.iter().position(|&c| c > 0).unwrap_or(0) as u8;
        // the predefined table costs no description byte, which wins for one or two sequences
        if fixed.is_none_or(|bits| bits > 8 << 8) {
            enc.build_rle(symbol);
            out.push(symbol);
            return 1;
        }
    } else {
        let log = fse::table_log(total, distinct, max_log);
        let norm = fse::normalize(counts, log);
        let norm = &norm[..counts.len()];
        scratch.clear();
        fse::write_norm(scratch, norm, log);
        let own = fse::cost(counts, norm, log).map(|bits| bits + ((scratch.len() as u64) << 11));
        if own.is_some_and(|own| fixed.is_none_or(|fixed| own < fixed)) {
            enc.build(norm, log);
            out.extend_from_slice(scratch);
            return 2;
        }
    }
    enc.build(predefined.0, predefined.1);
    0
}

#[derive(Default)]
pub(super) struct Sequences {
    codes: Vec<Codes>,
    ll: Box<fse::Encoder>,
    of: Box<fse::Encoder>,
    ml: Box<fse::Encoder>,
    scratch: Vec<u8>,
}

impl Sequences {
    /// Appends the sequences section to `out`.
    pub fn write(&mut self, seqs: &[Sequence], out: &mut Vec<u8>) {
        let n = seqs.len();
        if n < 128 {
            out.push(n as u8);
        } else if n < 0x7F00 {
            out.extend_from_slice(&[(n >> 8) as u8 + 128, n as u8]);
        } else {
            out.push(255);
            out.extend_from_slice(&((n - 0x7F00) as u16).to_le_bytes());
        }
        if n == 0 {
            return;
        }
        let mut ll = [0u32; 36];
        let mut ml = [0u32; 53];
        let mut of = [0u32; 32];
        self.codes.clear();
        self.codes.extend(seqs.iter().map(|s| {
            let c = Codes {
                ll: ll_code(s.literals).0,
                ml: ml_code(s.length.saturating_sub(3)).0,
                of: s.offset.max(1).ilog2() as u8,
            };
            ll[usize::from(c.ll)] += 1;
            ml[usize::from(c.ml)] += 1;
            of[usize::from(c.of)] += 1;
            c
        }));
        let modes = out.len();
        out.push(0);
        let a = choose(&mut self.ll, &ll, (&LL_DEFAULT, 6), 9, &mut self.scratch, out);
        let b = choose(&mut self.of, &of, (&OF_DEFAULT, 5), 8, &mut self.scratch, out);
        let c = choose(&mut self.ml, &ml, (&ML_DEFAULT, 6), 9, &mut self.scratch, out);
        out[modes] = a << 6 | b << 4 | c << 2;
        self.stream(seqs, out);
    }

    /// The last sequence first: the decoder reads backwards.
    fn stream(&self, seqs: &[Sequence], out: &mut Vec<u8>) {
        let (ll, of, ml) = (&*self.ll, &*self.of, &*self.ml);
        let mut w = BitWriter::new(out);
        let mut states = None;
        for (s, c) in seqs.iter().zip(&self.codes).rev() {
            let (mut sl, mut so, mut sm) = match states {
                None => (ll.start(c.ll), of.start(c.of), ml.start(c.ml)),
                Some((mut sl, mut so, mut sm)) => {
                    of.encode(&mut w, &mut so, c.of);
                    ml.encode(&mut w, &mut sm, c.ml);
                    ll.encode(&mut w, &mut sl, c.ll);
                    (sl, so, sm)
                }
            };
            w.add(ll_code(s.literals).1, u32::from(LL_EXTRA[usize::from(c.ll)]));
            w.add(ml_code(s.length.saturating_sub(3)).1, u32::from(ML_EXTRA[usize::from(c.ml)]));
            w.add(s.offset, u32::from(c.of));
            states = Some((std::mem::take(&mut sl), std::mem::take(&mut so), std::mem::take(&mut sm)));
        }
        if let Some((sl, so, sm)) = states {
            ml.flush(&mut w, sm);
            of.flush(&mut w, so);
            ll.flush(&mut w, sl);
        }
        w.close();
    }
}
