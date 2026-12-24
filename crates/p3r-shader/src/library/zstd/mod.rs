//! A small zstd compressor (RFC 8878) for the library's modules: one frame with its content size, no
//! checksum or dictionary, lazy hash-chain matching. The same input always gives the same bytes.

mod bits;
mod fse;
mod huffman;
mod matcher;
mod sequences;
#[cfg(test)]
mod tests;

use huffman::Literals;
use matcher::{Matcher, Repeats};
use sequences::{Sequence, Sequences};

const MAGIC: u32 = 0xFD2F_B528;
/// The most bytes a block may hold.
const BLOCK: usize = 128 << 10;
/// Sequences per block; a block ends early rather than growing the buffers.
const SEQUENCES: usize = 16 << 10;
/// The window of a frame too long to be its own window (matches reach 32 KiB back at most).
const WINDOW_LOG: u32 = 17;
const RAW: u32 = 0;
const RLE: u32 = 1;
const COMPRESSED: u32 = 2;

/// The working memory (about 700 KB plus a block or two of scratch), kept between calls: one per thread.
#[derive(Default)]
pub struct Compressor {
    matcher: Matcher,
    seqs: Vec<Sequence>,
    literals: Vec<u8>,
    block: Vec<u8>,
    huffman: Literals,
    sequences: Sequences,
}

/// One zstd frame of `data`.
pub fn compress(data: &[u8]) -> Vec<u8> {
    Compressor::default().compress(data)
}

fn frame_header(len: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&MAGIC.to_le_bytes());
    let len = len as u64;
    let single = len <= 1 << WINDOW_LOG;
    let (flag, value, width) = match len {
        0..256 => (0, len, 1),
        256..65_792 => (1, len - 256, 2),
        65_792..=0xFFFF_FFFF => (2, len, 4),
        _ => (3, len, 8),
    };
    // without the single-segment bit, flag 0 would mean no size at all
    let (flag, value, width) = if !single && flag == 0 { (2, len, 4) } else { (flag, value, width) };
    out.push((flag << 6) | u8::from(single) << 5);
    if !single {
        out.push(((WINDOW_LOG - 10) << 3) as u8);
    }
    out.extend_from_slice(&value.to_le_bytes()[..width]);
}

fn block_header(kind: u32, size: usize, last: bool, out: &mut Vec<u8>) {
    let h = u32::from(last) | kind << 1 | (size as u32) << 3;
    out.extend_from_slice(&h.to_le_bytes()[..3]);
}

impl Compressor {
    pub fn new() -> Self {
        Self::default()
    }

    /// One zstd frame of `data`.
    pub fn compress(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() / 3 + 64);
        frame_header(data.len(), &mut out);
        // the match tables hold 32-bit positions
        let matching = u32::try_from(data.len()).is_ok_and(|n| n < u32::MAX);
        self.matcher.reset(data.len());
        let mut reps = Repeats::default();
        let mut at = 0;
        loop {
            let mut end = data.len().min(at + BLOCK);
            let part = &data[at..end];
            let same = part.len() > 1 && part.iter().all(|&b| b == part[0]);
            self.block.clear();
            let before = reps;
            if !same && matching && part.len() > 8 {
                self.seqs.clear();
                self.literals.clear();
                end = self.matcher.parse(data, (at, end), &mut reps, &mut self.seqs, &mut self.literals, SEQUENCES);
                self.huffman.write(&self.literals, &mut self.block);
                self.sequences.write(&self.seqs, &mut self.block);
            }
            let size = end - at;
            let last = end == data.len();
            if same {
                block_header(RLE, size, last, &mut out);
                out.push(data[at]);
            } else if !self.block.is_empty() && self.block.len() < size {
                block_header(COMPRESSED, self.block.len(), last, &mut out);
                out.extend_from_slice(&self.block);
            } else {
                // the decoder sees no sequences of a raw block, so its offsets stay as they were
                reps = before;
                block_header(RAW, size, last, &mut out);
                out.extend_from_slice(&data[at..end]);
            }
            if last {
                return out;
            }
            at = end;
        }
    }
}
