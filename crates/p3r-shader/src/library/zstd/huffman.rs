//! The literals section (RFC 8878 3.1.1.3.1): raw, one repeated byte, or Huffman coded with its tree.

use super::bits::BitWriter;
use super::fse;

/// The longest code the format allows for literals.
const MAX_BITS: u32 = 11;
/// The largest table of the FSE coded weights.
const WEIGHT_LOG: u32 = 6;
const RAW: u32 = 0;
const RLE: u32 = 1;
const COMPRESSED: u32 = 2;

#[derive(Clone, Copy, Default)]
struct Code {
    value: u16,
    bits: u8,
}

/// Code lengths of the Huffman tree of `freq`, none above `MAX_BITS`. At least two symbols are present.
fn lengths(freq: &[u32; 256]) -> [u8; 256] {
    let mut freq = *freq;
    loop {
        let mut leaves = [(0u32, 0u16); 256];
        let mut n = 0;
        for (s, &f) in freq.iter().enumerate() {
            if f > 0 {
                leaves[n] = (f, s as u16);
                n += 1;
            }
        }
        leaves[..n].sort_unstable();
        // two queues: the sorted leaves (nodes 0..n) and the inner nodes, made in rising order
        let mut weight = [0u64; 511];
        let mut parent = [0u16; 511];
        for i in 0..n {
            weight[i] = u64::from(leaves[i].0);
        }
        let (mut leaf, mut inner) = (0, n);
        for node in n..(2 * n).saturating_sub(1) {
            for _ in 0..2 {
                let pick = if leaf < n && (inner >= node || weight[leaf] <= weight[inner]) {
                    leaf += 1;
                    leaf - 1
                } else {
                    inner += 1;
                    inner - 1
                };
                weight[node] += weight[pick];
                parent[pick] = node as u16;
            }
        }
        let mut depth = [0u8; 511];
        for i in (0..(2 * n).saturating_sub(2)).rev() {
            depth[i] = depth[usize::from(parent[i])].saturating_add(1);
        }
        if depth[..n].iter().all(|&d| u32::from(d) <= MAX_BITS) {
            let mut out = [0u8; 256];
            for i in 0..n {
                out[usize::from(leaves[i].1)] = depth[i];
            }
            return out;
        }
        // flatten the counts until the tree is shallow enough
        for f in freq.iter_mut().filter(|f| **f > 0) {
            *f = (*f >> 2) + 1;
        }
    }
}

/// The weights but the last one, FSE coded with two interleaved states (RFC 8878 4.2.1.2).
fn compress_weights(weights: &[u8], out: &mut Vec<u8>) -> bool {
    let mut counts = [0u32; MAX_BITS as usize + 1];
    for &w in weights {
        counts[usize::from(w).min(MAX_BITS as usize)] += 1;
    }
    let distinct = counts.iter().filter(|&&c| c > 0).count();
    if weights.len() < 2 || distinct < 2 {
        return false;
    }
    let log = fse::table_log(weights.len(), distinct, WEIGHT_LOG);
    let norm = fse::normalize(&counts, log);
    let mut enc = fse::Encoder::default();
    let norm = &norm[..counts.len()];
    enc.build(norm, log);
    fse::write_norm(out, norm, log);
    let mut w = BitWriter::new(out);
    let n = weights.len();
    let mut states = [0u32; 2];
    for i in (0..n).rev() {
        if i + 2 >= n {
            states[i & 1] = enc.start(weights[i]);
        } else {
            enc.encode(&mut w, &mut states[i & 1], weights[i]);
        }
    }
    enc.flush(&mut w, states[1]);
    enc.flush(&mut w, states[0]);
    w.close();
    true
}

/// The tree description; false when this set of weights cannot be written.
fn write_tree(weights: &[u8], scratch: &mut Vec<u8>, out: &mut Vec<u8>) -> bool {
    scratch.clear();
    let fse_ok = compress_weights(weights, scratch) && scratch.len() < 128;
    let direct = weights.len() <= 128;
    if fse_ok && (!direct || scratch.len() < weights.len().div_ceil(2)) {
        out.push(scratch.len() as u8);
        out.extend_from_slice(scratch);
    } else if direct {
        out.push(127 + weights.len() as u8);
        for pair in weights.chunks(2) {
            out.push(pair[0] << 4 | pair.get(1).copied().unwrap_or(0));
        }
    } else {
        return false;
    }
    true
}

fn stream(lit: &[u8], codes: &[Code; 256], out: &mut Vec<u8>) {
    let mut w = BitWriter::new(out);
    let mut chunks = lit.rchunks_exact(2);
    // the reader meets the last bits first, so the first literal is written last
    if lit.len() % 2 == 1 {
        let c = codes[usize::from(lit[lit.len() - 1])];
        w.add(c.value.into(), c.bits.into());
        chunks = lit[..lit.len() - 1].rchunks_exact(2);
    }
    for pair in chunks {
        let (a, b) = (codes[usize::from(pair[1])], codes[usize::from(pair[0])]);
        w.add(u32::from(a.value) | u32::from(b.value) << a.bits, u32::from(a.bits) + u32::from(b.bits));
    }
    w.close();
}

/// The header of a raw or RLE section.
fn plain_header(kind: u32, len: usize, out: &mut Vec<u8>) {
    let len = len as u32;
    if len < 32 {
        out.push((kind | len << 3) as u8);
    } else if len < 4096 {
        out.extend_from_slice(&(kind | 1 << 2 | len << 4).to_le_bytes()[..2]);
    } else {
        out.extend_from_slice(&(kind | 3 << 2 | len << 4).to_le_bytes()[..3]);
    }
}

#[derive(Default)]
pub(super) struct Literals {
    body: Vec<u8>,
    scratch: Vec<u8>,
}

impl Literals {
    /// Appends the literals section for `lit` (at most one block's bytes) to `out`.
    pub fn write(&mut self, lit: &[u8], out: &mut Vec<u8>) {
        if lit.len() > 1 && lit.iter().all(|&b| b == lit[0]) {
            plain_header(RLE, lit.len(), out);
            out.push(lit[0]);
        } else if lit.len() < 32 || !self.huffman(lit, out) {
            plain_header(RAW, lit.len(), out);
            out.extend_from_slice(lit);
        }
    }

    /// Writes a Huffman section when that is smaller than the bytes themselves.
    fn huffman(&mut self, lit: &[u8], out: &mut Vec<u8>) -> bool {
        let mut freq = [0u32; 256];
        for &b in lit {
            freq[usize::from(b)] += 1;
        }
        let len = lengths(&freq);
        let max_bits = u32::from(len.iter().copied().max().unwrap_or(0));
        let last = len.iter().rposition(|&l| l > 0).unwrap_or(0);
        let mut weights = [0u8; 256];
        for (w, &l) in weights.iter_mut().zip(&len) {
            *w = if l == 0 { 0 } else { (max_bits + 1) as u8 - l };
        }
        // canonical codes as the decoder builds them: by rising weight, then by symbol
        let mut rank = [0u32; MAX_BITS as usize + 2];
        for &w in weights.iter().filter(|&&w| w > 0) {
            rank[usize::from(w)] += 1 << (w - 1);
        }
        let mut start = 0;
        for r in &mut rank {
            (start, *r) = (start + *r, start);
        }
        let mut codes = [Code::default(); 256];
        for (s, &w) in weights.iter().enumerate().filter(|&(_, &w)| w > 0) {
            let at = &mut rank[usize::from(w)];
            codes[s] = Code { value: (*at >> (w - 1)) as u16, bits: len[s] };
            *at += 1 << (w - 1);
        }
        self.body.clear();
        if !write_tree(&weights[..last], &mut self.scratch, &mut self.body) {
            return false;
        }
        // one stream for the short ones, four (with their sizes in front) otherwise
        let four = lit.len() >= 256;
        if four {
            let jump = self.body.len();
            self.body.extend_from_slice(&[0; 6]);
            let quarter = lit.len().div_ceil(4);
            for (i, part) in lit.chunks(quarter).enumerate() {
                let before = self.body.len();
                stream(part, &codes, &mut self.body);
                if i < 3 {
                    let size = ((self.body.len() - before) as u16).to_le_bytes();
                    self.body[jump + 2 * i..jump + 2 * i + 2].copy_from_slice(&size);
                }
            }
        } else {
            stream(lit, &codes, &mut self.body);
        }
        let (n, c) = (lit.len() as u64, self.body.len() as u64);
        let (format, width, header) = if !four {
            (0, 10, 3)
        } else if n < 1 << 10 && c < 1 << 10 {
            (1, 10, 3)
        } else if n < 1 << 14 && c < 1 << 14 {
            (2, 14, 4)
        } else {
            (3, 18, 5)
        };
        if c >= 1 << width || header + self.body.len() >= lit.len() {
            return false;
        }
        let h = u64::from(COMPRESSED) | format << 2 | n << 4 | c << (4 + width);
        out.extend_from_slice(&h.to_le_bytes()[..header]);
        out.extend_from_slice(&self.body);
        true
    }
}
