//! Finite State Entropy (RFC 8878 4.1): normalized counts, their header and the encoder.

use super::bits::BitWriter;

pub(super) const MAX_LOG: u32 = 9;
pub(super) const MAX_SYMBOLS: usize = 53;

/// Normalized counts: they sum to `1 << log`; -1 is "less than one" and takes one state.
pub(super) type Norm = [i16; MAX_SYMBOLS];

#[derive(Clone, Copy, Default)]
struct Symbol {
    delta_bits: i32,
    delta_state: i32,
}

#[derive(Clone)]
pub(super) struct Encoder {
    pub log: u32,
    states: [u16; 1 << MAX_LOG],
    symbols: [Symbol; MAX_SYMBOLS],
}

impl Default for Encoder {
    fn default() -> Self {
        Self { log: 0, states: [0; 1 << MAX_LOG], symbols: [Symbol::default(); MAX_SYMBOLS] }
    }
}

impl Encoder {
    pub fn build(&mut self, norm: &[i16], log: u32) {
        let size = 1usize << log;
        let mask = size - 1;
        let mut table = [0u8; 1 << MAX_LOG];
        let mut next = [0u16; MAX_SYMBOLS];
        let mut high = size;
        let mut total = 0u16;
        for (s, &n) in norm.iter().enumerate() {
            next[s] = total;
            total += n.unsigned_abs();
            if n == -1 {
                high = high.saturating_sub(1);
                table[high & mask] = s as u8;
            }
        }
        let step = (size >> 1) + (size >> 3) + 3;
        let mut pos = 0;
        for (s, &n) in norm.iter().enumerate() {
            for _ in 0..n.max(0) {
                table[pos] = s as u8;
                pos = (pos + step) & mask;
                while pos >= high {
                    pos = (pos + step) & mask;
                }
            }
        }
        for (u, &s) in table.iter().take(size).enumerate() {
            let at = &mut next[usize::from(s)];
            self.states[usize::from(*at) & mask] = (size + u) as u16;
            *at += 1;
        }
        let mut total = 0i32;
        for (s, &n) in norm.iter().enumerate() {
            let n = i32::from(n.unsigned_abs());
            self.symbols[s] = match n {
                0 => Symbol::default(),
                1 => Symbol { delta_bits: ((log << 16) as i32) - size as i32, delta_state: total - 1 },
                _ => {
                    let max_bits = log - (n as u32 - 1).ilog2();
                    Symbol { delta_bits: ((max_bits << 16) as i32) - (n << max_bits), delta_state: total - n }
                }
            };
            total += n;
        }
        self.log = log;
    }

    /// A table of one symbol: no bits at all (the sequences' RLE mode).
    pub fn build_rle(&mut self, symbol: u8) {
        self.log = 0;
        self.states[0] = 1;
        self.symbols[usize::from(symbol) % MAX_SYMBOLS] = Symbol { delta_bits: -1, delta_state: -1 };
    }

    #[inline]
    fn state_at(&self, i: i32) -> u32 {
        u32::from(self.states[i as usize & ((1 << MAX_LOG) - 1)])
    }

    /// The state that holds `symbol` as the last one of the stream; writes nothing.
    #[inline]
    pub fn start(&self, symbol: u8) -> u32 {
        let t = self.symbols[usize::from(symbol) % MAX_SYMBOLS];
        let bits = (t.delta_bits + (1 << 15)) >> 16;
        let value = (bits << 16) - t.delta_bits;
        self.state_at((value >> bits) + t.delta_state)
    }

    #[inline]
    pub fn encode(&self, w: &mut BitWriter, state: &mut u32, symbol: u8) {
        let t = self.symbols[usize::from(symbol) % MAX_SYMBOLS];
        let bits = ((*state as i32 + t.delta_bits) >> 16) as u32;
        w.add(*state, bits);
        *state = self.state_at((*state >> bits) as i32 + t.delta_state);
    }

    #[inline]
    pub fn flush(&self, w: &mut BitWriter, state: u32) {
        w.add(state, self.log);
    }
}

/// The table size for `total` symbols of which `distinct` differ.
pub(super) fn table_log(total: usize, distinct: usize, max_log: u32) -> u32 {
    let by_total = total.max(2).ilog2().saturating_sub(1);
    let by_symbols = distinct.max(2).ilog2() + 2;
    by_total.max(by_symbols).clamp(5, max_log)
}

/// Scales `counts` (at least two of them non-zero, no more than `1 << log`) to sum to `1 << log`.
pub(super) fn normalize(counts: &[u32], log: u32) -> Norm {
    let size = 1i64 << log;
    let total: u64 = counts.iter().map(|&c| u64::from(c)).sum::<u64>().max(1);
    let mut norm = [0i16; MAX_SYMBOLS];
    let mut sum = 0i64;
    for (n, &c) in norm.iter_mut().zip(counts) {
        if c > 0 {
            let scaled = (u64::from(c) * size as u64 + total / 2) / total;
            *n = scaled.clamp(1, size as u64 - 1) as i16;
            sum += i64::from(*n);
        }
    }
    // Move one state at a time where it costs (or gains) the most: a symbol's cost changes by about c / (n +- 1/2).
    while sum != size {
        let up = sum < size;
        let mut best: Option<(usize, u64, u64)> = None;
        for (s, (&n, &c)) in norm.iter().zip(counts).enumerate() {
            if c == 0 || (!up && n <= 1) {
                continue;
            }
            let (num, den) = (u64::from(c), (2 * i64::from(n) + if up { 1 } else { -1 }) as u64);
            let better = best.is_none_or(|(_, bn, bd)| if up { num * bd > bn * den } else { num * bd < bn * den });
            if better {
                best = Some((s, num, den));
            }
        }
        let Some((s, ..)) = best else { break };
        norm[s] += if up { 1 } else { -1 };
        sum += if up { 1 } else { -1 };
    }
    norm
}

/// The table description (RFC 8878 4.1.1).
pub(super) fn write_norm(out: &mut Vec<u8>, norm: &[i16], log: u32) {
    let mut w = BitWriter::new(out);
    w.add(log - 5, 4);
    let mut remaining = (1i32 << log) + 1;
    let mut threshold = 1i32 << log;
    let mut bits = log + 1;
    let mut s = 0;
    let mut zero_before = false;
    while s < norm.len() && remaining > 1 {
        if zero_before {
            let mut start = s;
            while s < norm.len() && norm[s] == 0 {
                s += 1;
            }
            if s == norm.len() {
                break;
            }
            while s >= start + 24 {
                start += 24;
                w.add(0xFFFF, 16);
            }
            while s >= start + 3 {
                start += 3;
                w.add(3, 2);
            }
            w.add((s - start) as u32, 2);
        }
        let mut count = i32::from(norm[s]);
        s += 1;
        let max = 2 * threshold - 1 - remaining;
        remaining -= count.abs();
        count += 1;
        if count >= threshold {
            count += max;
        }
        w.add(count as u32, bits - u32::from(count < max));
        zero_before = count == 1;
        while remaining < threshold && threshold > 1 {
            bits -= 1;
            threshold >>= 1;
        }
    }
    w.finish();
}

/// log2 in 1/256 bit, exact to about that: integers only, so every machine picks the same tables.
fn log2_fixed(v: u32) -> u64 {
    let v = v.max(1);
    let whole = v.ilog2();
    // the mantissa in 1.16, squared once per fraction bit
    let mut m = (u64::from(v) << 16) >> whole;
    let mut frac = 0;
    for _ in 0..8 {
        m = (m * m) >> 16;
        frac <<= 1;
        if m >= 2 << 16 {
            frac |= 1;
            m >>= 1;
        }
    }
    u64::from(whole) << 8 | frac
}

/// The bits (in 1/256) that `counts` take with the table `norm`; None when a symbol present has no state.
pub(super) fn cost(counts: &[u32], norm: &[i16], log: u32) -> Option<u64> {
    let mut sum = 0;
    for (s, &c) in counts.iter().enumerate() {
        if c > 0 {
            let n = norm.get(s).copied().filter(|&n| n != 0)?;
            sum += u64::from(c) * ((u64::from(log) << 8) - log2_fixed(u32::from(n.unsigned_abs())));
        }
    }
    Some(sum)
}
