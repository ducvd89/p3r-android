//! Round trips of made-up data through the reference `zstd` program (skipped where there is none).

use super::{Compressor, compress};
use std::io::Write;
use std::process::{Command, Stdio};

fn decode(frame: &[u8]) -> Option<Vec<u8>> {
    let mut child =
        Command::new("zstd").args(["-d", "-c", "-q"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    let mut input = child.stdin.take()?;
    let frame = frame.to_vec();
    let feed = std::thread::spawn(move || input.write_all(&frame));
    let done = child.wait_with_output().expect("zstd runs");
    feed.join().expect("no panic").expect("zstd reads it all");
    assert!(done.status.success(), "zstd refused the frame");
    Some(done.stdout)
}

fn random(n: usize, mut seed: u64) -> Vec<u8> {
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect()
}

/// Words shaped like a shader: few opcodes, rising IDs, operands that look back.
fn words(n: usize, seed: u64) -> Vec<u8> {
    let r = random(n * 2, seed);
    let mut out = Vec::new();
    for (i, pair) in r.chunks_exact(2).enumerate().take(n) {
        let w: u32 = match i % 4 {
            0 => [0x0004_003D, 0x0005_0081, 0x0005_0085, 0x0003_003E][usize::from(pair[0] % 4)],
            1 => 6,
            2 => 100 + i as u32 / 4,
            _ => 100 + (i as u32 / 4).saturating_sub(u32::from(pair[1] % 32)),
        };
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn inputs() -> Vec<Vec<u8>> {
    const K: usize = 128 << 10;
    let mut all = vec![Vec::new(), vec![7], vec![1, 2], b"abcabcabcabc".to_vec()];
    for n in [K - 1, K, K + 1, 3 * K + 5] {
        all.push(vec![9; n]);
        all.push(random(n, 3));
        all.push(words(n / 4 + 1, 5)[..n].to_vec());
    }
    for n in 0..300 {
        all.push(words(n / 4 + 1, n as u64 + 1)[..n].to_vec());
    }
    for period in 1..=40 {
        all.push(random(period, 11).repeat(5000 / period));
    }
    // long repeats, far and near
    let chunk = random(70_000, 13);
    all.push(chunk.repeat(8));
    all.push([&chunk[..60_000], &[0; 100_000], &chunk[..60_000]].concat());
    // skewed alphabets: deep Huffman trees, one-symbol tables, few literals
    for seed in 1..60u64 {
        let n = 40 + (seed as usize * 977) % 9000;
        let mask = (seed % 7) as u8 + 1;
        all.push(random(n, seed).iter().map(|&b| (b.trailing_zeros() as u8).wrapping_mul(mask)).collect());
        all.push(random(n, seed + 99).iter().map(|&b| if b < 250 { b & mask } else { b }).collect());
    }
    // more than 0x7F00 sequences' worth of short matches
    all.push(words(300_000, 17));
    let few = random(4096, 23);
    all.push(random(400_000, 29).chunks(2).flat_map(|c| few[usize::from(c[0]) * 16..][..4].to_vec()).collect());
    all
}

#[test]
fn the_reference_decoder_gives_the_input_back() {
    let mut kept = Compressor::new();
    for data in inputs() {
        let frame = kept.compress(&data);
        assert_eq!(frame, compress(&data), "reuse changes the bytes ({} bytes)", data.len());
        assert!(frame.len() <= data.len() + data.len() / 1000 + 16, "grew: {} to {}", data.len(), frame.len());
        match decode(&frame) {
            Some(back) => assert!(back == data, "round trip of {} bytes", data.len()),
            None => return,
        }
    }
}

#[test]
fn shader_like_words_get_small() {
    let data = words(20_000, 1);
    assert!(compress(&data).len() < data.len() / 3);
    assert!(compress(&vec![0; 1 << 20]).len() < 64);
}
