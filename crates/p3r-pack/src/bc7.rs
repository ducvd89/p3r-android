//! BC7 blocks to RGBA: 4x4 texels in 16 bytes, in one of eight modes (the format's public description).

/// The second subset's texels of the 64 two-subset shapes, a bit each, and of the three-subset ones, two bits each.
const TWO: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80, 0xC800, 0xFFEC, 0xFE80, 0xE800, 0xFFE8, 0xFF00, 0xFFF0, 0xF000, 0xF710, 0x008E, 0x7100,
    0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE, 0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C, 0xAAAA, 0xF0F0, 0x5A5A, 0x33CC, 0x3C3C, 0x55AA,
    0x9696, 0xA55A, 0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660, 0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C, 0x9336,
    0x9CC6, 0x817E, 0xE718, 0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];
const THREE: [u32; 64] = [
    0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050, 0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494,
    0xA4A4A4A4, 0xA9A59450, 0x2A0A4250, 0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500, 0x0050A4A4, 0xAAA59090,
    0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200, 0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224,
    0x50A50A50, 0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600, 0xAA444444, 0x54A854A8, 0x95809580, 0x96969600,
    0xA85454A8, 0x80959580, 0xAA141414, 0x96960000, 0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
];
/// The texels whose index is a bit shorter: the second subset's of two, the second's and the third's of three.
const ANCHOR_TWO: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2,
    15, 15, 6, 6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];
const ANCHOR_THREE: [[u8; 64]; 2] = [
    [
        3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5, 15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15,
        15, 3, 15, 5, 5, 5, 8, 5, 10, 5, 10, 8, 13, 15, 12, 3, 3,
    ],
    [
        15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6, 10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8,
        15, 3, 6, 6, 8, 15, 3, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
    ],
];
const WEIGHTS: [&[u32]; 5] = [&[], &[], &[0, 21, 43, 64], &[0, 9, 18, 27, 37, 46, 55, 64], &[0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64]];

/// Subsets, and the bits of: shape, rotation, index choice, colour, alpha, own low bit, shared low bit, index, second index.
const MODES: [[u32; 10]; 8] = [
    [3, 4, 0, 0, 4, 0, 1, 0, 3, 0],
    [2, 6, 0, 0, 6, 0, 0, 1, 3, 0],
    [3, 6, 0, 0, 5, 0, 0, 0, 2, 0],
    [2, 6, 0, 0, 7, 0, 1, 0, 2, 0],
    [1, 0, 2, 1, 5, 6, 0, 0, 2, 3],
    [1, 0, 2, 0, 7, 8, 0, 0, 2, 2],
    [1, 0, 0, 0, 7, 7, 1, 0, 4, 0],
    [2, 6, 0, 0, 5, 5, 1, 0, 2, 0],
];

struct Bits(u128);

impl Bits {
    fn take(&mut self, n: u32) -> u32 {
        let v = self.0 as u32 & ((1 << n) - 1);
        self.0 >>= n;
        v
    }
}

/// One block's 16 texels, row by row. A block of no mode is transparent black.
pub fn block(b: &[u8; 16]) -> [[u8; 4]; 16] {
    let mut out = [[0u8; 4]; 16];
    let mode = b[0].trailing_zeros();
    let Some(&[subsets, shape, rotation, choice, colour, alpha, own, shared, index, second]) = MODES.get(mode as usize) else { return out };
    let mut r = Bits(u128::from_le_bytes(*b) >> (mode + 1));
    let shape = r.take(shape) as usize;
    let rotation = r.take(rotation) as usize;
    let choice = r.take(choice);
    let ends = 2 * subsets as usize;
    let mut end = [[0u32; 4]; 6];
    for c in 0..3 {
        end[..ends].iter_mut().for_each(|e| e[c] = r.take(colour));
    }
    if alpha > 0 {
        end[..ends].iter_mut().for_each(|e| e[3] = r.take(alpha));
    }
    let low = own + shared;
    if low > 0 {
        let mut bit = 0;
        for (i, e) in end[..ends].iter_mut().enumerate() {
            if own > 0 || i % 2 == 0 {
                bit = r.take(1);
            }
            e.iter_mut().for_each(|v| *v = *v << 1 | bit);
        }
    }
    let wide = |v: u32, bits: u32| v << (8 - bits) | (v << (8 - bits)) >> bits;
    for e in &mut end[..ends] {
        e[..3].iter_mut().for_each(|v| *v = wide(*v, colour + low));
        e[3] = if alpha > 0 { wide(e[3], alpha + low) } else { 255 };
    }
    let subset = |i: usize| match subsets {
        2 => usize::from(TWO[shape] >> i & 1),
        3 => (THREE[shape] >> (2 * i) & 3) as usize,
        _ => 0,
    };
    let short = |i: usize| {
        i == 0
            || subsets == 2 && i == usize::from(ANCHOR_TWO[shape])
            || subsets == 3 && ANCHOR_THREE.iter().any(|a| i == usize::from(a[shape]))
    };
    let mut first = [0usize; 16];
    for (i, v) in first.iter_mut().enumerate() {
        *v = r.take(index - u32::from(short(i))) as usize;
    }
    let mut other = first;
    if second > 0 {
        for (i, v) in other.iter_mut().enumerate() {
            *v = r.take(second - u32::from(i == 0)) as usize;
        }
    }
    let second = if second > 0 { second } else { index };
    for (i, texel) in out.iter_mut().enumerate() {
        let (a, b) = (end[2 * subset(i)], end[2 * subset(i) + 1]);
        let (mut of_colour, mut of_alpha) = (WEIGHTS[index as usize][first[i]], WEIGHTS[second as usize][other[i]]);
        if choice != 0 {
            (of_colour, of_alpha) = (of_alpha, of_colour);
        }
        let mix = |c: usize, w: u32| ((a[c] * (64 - w) + b[c] * w + 32) >> 6) as u8;
        *texel = [mix(0, of_colour), mix(1, of_colour), mix(2, of_colour), mix(3, of_alpha)];
        if rotation > 0 {
            texel.swap(rotation - 1, 3);
        }
    }
    out
}

/// A picture of whole blocks, `w` x `h` texels; None when `data` is too short.
pub fn picture(w: usize, h: usize, data: &[u8]) -> Option<Vec<u8>> {
    if w % 4 != 0 || h % 4 != 0 || data.len() < w.checked_mul(h)? {
        return None;
    }
    let mut out = vec![0u8; w * h * 4];
    for (n, b) in data.as_chunks::<16>().0.iter().take(w * h / 16).enumerate() {
        let (x, y) = (n % (w / 4) * 4, n / (w / 4) * 4);
        for (row, texels) in block(b).as_chunks::<4>().0.iter().enumerate() {
            out[((y + row) * w + x) * 4..][..16].copy_from_slice(texels.as_flattened());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up blocks of every mode, against the sum of another decoder's texels (Pillow 11.3).
    #[test]
    fn every_mode_as_another_decoder_has_it() {
        let want = [0x342ca02daac37bb5, 0xabad6e8bd08904cd, 0x16f0d0a3c2ca853f, 0xa969aa64ffc58f75, 0x4c10423522db82eb, 0x811bae3e6c29e38f, 0xd31842a61864809c, 0xf1d3db52f12952f1];
        for (mode, want) in want.into_iter().enumerate() {
            let (mut seed, mut sum) = (mode as u32 + 1, 0xcbf2_9ce4_8422_2325u64);
            for _ in 0..4096 {
                let mut b = [0u8; 16];
                for v in &mut b {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    *v = (seed >> 16) as u8;
                }
                b[0] = b[0] & !(((2u32 << mode) - 1) as u8) | 1 << mode;
                for v in block(&b).as_flattened() {
                    sum = (sum ^ u64::from(*v)).wrapping_mul(0x100_0000_01b3);
                }
            }
            assert_eq!(sum, want, "mode {mode}");
        }
        assert_eq!(block(&[0; 16]), [[0; 4]; 16]);
    }

    #[test]
    fn blocks_go_to_their_places() {
        // mode 5 with one colour: red or green ends, index 0 everywhere
        let solid = |r: u128, g: u128| (0x20u128 | (r * 0x81) << 8 | (g * 0x81) << 22 | 0xffff << 50).to_le_bytes();
        let data: Vec<u8> = [solid(127, 0), solid(0, 127), solid(0, 0), solid(127, 127)].concat();
        let p = picture(8, 8, &data).unwrap();
        let at = |x: usize, y: usize| &p[(y * 8 + x) * 4..][..3];
        assert_eq!((at(0, 0), at(7, 3), at(3, 4), at(4, 7)), (&[255, 0, 0][..], &[0, 255, 0][..], &[0, 0, 0][..], &[255, 255, 0][..]));
        assert!(picture(8, 8, &data[1..]).is_none() && picture(6, 8, &data).is_none());
    }
}
