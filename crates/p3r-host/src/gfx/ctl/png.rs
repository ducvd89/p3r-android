//! The screenshot's pixels and its PNG (`vka_ctl.c`, "Screenshot").
//!
//! The present thread copies the window texture's crop into a host-visible buffer; the writer takes the
//! texels from there, row by row, and turns them into RGB, then writes a PNG: the signature, an IHDR of
//! 8-bit truecolour, one IDAT holding the filtered rows and an IEND. What is here is the layout and the
//! pixels: the rows are compressed by zlib, and the CRC of a chunk is whatever crc32 the caller brings.

/// The window texture's format, as the writer takes it (`shot_bpp`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Texel {
    Rgba8,
    Bgra8,
    Rgb10a2,
    Rgba16f,
}

impl Texel {
    /// Bytes one texel takes in the buffer.
    pub fn bytes(self) -> usize {
        match self {
            Texel::Rgba8 | Texel::Bgra8 | Texel::Rgb10a2 => 4,
            Texel::Rgba16f => 8,
        }
    }
}

/// An RGBA16F channel: clamped to [0, 1] and sRGB-encoded roughly (gamma 1/2.2).
///
/// A negative half is 0. Exponent 31 is 1.0 whatever the mantissa, so infinity and NaN both come out as
/// 255; the smallest subnormal encodes to 0.
pub fn half8(h: u16) -> u8 {
    if h & 0x8000 != 0 {
        return 0;
    }
    let e = (h >> 10) & 31;
    let m = h & 1023;
    let v = if e == 0 {
        m as f32 / 16777216.0
    } else if e == 31 {
        1.0
    } else {
        (1.0 + m as f32 / 1024.0) * (1u32 << e) as f32 / 32768.0
    };
    if !(v > 0.0) {
        return 0;
    }
    if v >= 1.0 {
        return 255;
    }
    (v.powf(1.0 / 2.2) * 255.0 + 0.5) as u8
}

/// `texels`: h rows of w texels of `fmt`, tightly packed, little-endian. Returns w*h*3 bytes of RGB.
///
/// `swap_rb` is the swapchain's red-blue order against the format's, `flip` the presented origin. Empty
/// when w or h is 0.
pub fn to_rgb(texels: &[u8], w: usize, h: usize, fmt: Texel, swap_rb: bool, flip: bool) -> Vec<u8> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let step = fmt.bytes();
    let mut out = vec![0u8; w * h * 3];
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        let src = &texels[sy * w * step..][..w * step];
        let dst = &mut out[y * w * 3..][..w * 3];
        for x in 0..w {
            let t = &src[x * step..][..step];
            let (r, g, b) = match fmt {
                Texel::Rgba16f => {
                    let c = |i: usize| half8(u16::from_le_bytes([t[2 * i], t[2 * i + 1]]));
                    (c(0), c(1), c(2))
                }
                Texel::Rgb10a2 => {
                    let p = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
                    (((p & 1023) >> 2) as u8, ((p >> 10 & 1023) >> 2) as u8, ((p >> 20 & 1023) >> 2) as u8)
                }
                // the two 8-bit formats take their cases the other way round: in BGRA8 the blue byte is
                // first, so a swap leaves it where it is
                Texel::Bgra8 => (t[2], t[1], t[0]),
                Texel::Rgba8 => (t[0], t[1], t[2]),
            };
            let (r, b) = if swap_rb { (b, r) } else { (r, b) };
            dst[3 * x] = r;
            dst[3 * x + 1] = g;
            dst[3 * x + 2] = b;
        }
    }
    out
}

/// The rows to compress: each one preceded by its filter byte, 0 (none).
pub fn rows(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        out.push(0);
        out.extend_from_slice(&rgb[y * w * 3..y * w * 3 + w * 3]);
    }
    out
}

/// The PNG signature.
pub const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

/// The IHDR data of an 8-bit truecolour image: width, height, depth 8, colour type 2, the rest 0.
pub fn ihdr(w: u32, h: u32) -> [u8; 13] {
    let mut d = [0u8; 13];
    d[0..4].copy_from_slice(&w.to_be_bytes());
    d[4..8].copy_from_slice(&h.to_be_bytes());
    d[8] = 8;
    d[9] = 2;
    d
}

/// One chunk: its length, its kind, its data and its CRC.
///
/// `crc` is zlib's crc32: it starts at 0 and runs over the kind, then over the data when there is any.
pub fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8], crc: impl Fn(u32, &[u8]) -> u32) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut c = crc(0, kind);
    if !data.is_empty() {
        c = crc(c, data);
    }
    out.extend_from_slice(&c.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// zlib's crc32, for the tests only: it inverts the value it is given and the one it returns, so a
    /// chunk's kind and data run through one after the other.
    fn crc32(c: u32, d: &[u8]) -> u32 {
        let mut c = !c;
        for &b in d {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB88320 } else { c >> 1 };
            }
        }
        !c
    }

    #[test]
    fn crc32_is_zlibs() {
        assert_eq!(crc32(0, b"123456789"), 0xCBF43926);
        assert_eq!(crc32(0, b"IEND"), 0xAE426082);
    }

    #[test]
    fn texel_sizes() {
        assert_eq!(Texel::Rgba8.bytes(), 4);
        assert_eq!(Texel::Bgra8.bytes(), 4);
        assert_eq!(Texel::Rgb10a2.bytes(), 4);
        assert_eq!(Texel::Rgba16f.bytes(), 8);
    }

    #[test]
    fn half8_clamps_and_encodes() {
        assert_eq!(half8(0x0000), 0); // zero
        assert_eq!(half8(0x8000), 0); // -0
        assert_eq!(half8(0xBC00), 0); // -1.0
        assert_eq!(half8(0x3C00), 255); // 1.0
        assert_eq!(half8(0x3800), 186); // 0.5
        assert_eq!(half8(0x0001), 0); // the smallest subnormal
        assert_eq!(half8(0x7C00), 255); // infinity
        assert_eq!(half8(0x7E00), 255); // NaN
        assert_eq!(half8(0x7FFF), 255); // NaN with the mantissa
    }

    #[test]
    fn rgba8_swaps_and_flips() {
        // two pixels: red and blue, alpha ignored
        let t = [0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0xFF];
        assert_eq!(to_rgb(&t, 2, 1, Texel::Rgba8, false, false), [0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF]);
        assert_eq!(to_rgb(&t, 2, 1, Texel::Rgba8, true, false), [0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00]);
        // two rows, red and green over blue and yellow: flipping takes the second one first
        let t = [
            0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, //
            0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0xFF,
        ];
        assert_eq!(
            to_rgb(&t, 2, 2, Texel::Rgba8, false, true),
            [0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00]
        );
        assert_eq!(to_rgb(&[], 0, 3, Texel::Rgba8, false, false), []);
        assert_eq!(to_rgb(&t, 2, 0, Texel::Rgba8, false, false), []);
    }

    #[test]
    fn bgra8_takes_its_cases_the_other_way() {
        // blue first: with no swap the blue byte is the third one out
        let t = [0x00, 0x00, 0xFF, 0xFF];
        assert_eq!(to_rgb(&t, 1, 1, Texel::Bgra8, false, false), [0xFF, 0x00, 0x00]);
        assert_eq!(to_rgb(&t, 1, 1, Texel::Bgra8, true, false), [0x00, 0x00, 0xFF]);
    }

    #[test]
    fn rgb10a2_takes_the_top_ten_bits() {
        // r = 1023, g = 512, b = 0, alpha 3
        let t = [0xFF, 0x03, 0x08, 0xC0];
        assert_eq!(to_rgb(&t, 1, 1, Texel::Rgb10a2, false, false), [0xFF, 0x80, 0x00]);
        assert_eq!(to_rgb(&t, 1, 1, Texel::Rgb10a2, true, false), [0x00, 0x80, 0xFF]);
    }

    #[test]
    fn rgba16f_reads_halfs() {
        // 1.0, 0.5, -1.0 and an unused alpha
        let t = [0x00, 0x3C, 0x00, 0x38, 0x00, 0xBC, 0x00, 0x00];
        assert_eq!(to_rgb(&t, 1, 1, Texel::Rgba16f, false, false), [255, 186, 0]);
        assert_eq!(to_rgb(&t, 1, 1, Texel::Rgba16f, true, false), [0, 186, 255]);
    }

    #[test]
    fn rows_have_a_filter_byte_each() {
        assert_eq!(
            rows(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], 2, 2),
            [0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(rows(&[], 0, 0), []);
    }

    #[test]
    fn a_two_by_two_file() {
        let rgb = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mut f = SIGNATURE.to_vec();
        chunk(&mut f, b"IHDR", &ihdr(2, 2), crc32);
        chunk(&mut f, b"IDAT", &rows(&rgb, 2, 2), crc32);
        chunk(&mut f, b"IEND", &[], crc32);
        assert_eq!(
            f,
            [
                0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', //
                0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', //
                0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, //
                0xFD, 0xD4, 0x9A, 0x73, //
                0x00, 0x00, 0x00, 0x0E, b'I', b'D', b'A', b'T', //
                0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x00, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, //
                0x15, 0xDC, 0xEA, 0xAD, //
                0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', //
                0xAE, 0x42, 0x60, 0x82,
            ]
        );
    }

    #[test]
    fn an_empty_chunk_has_no_data_and_its_crc_alone() {
        let mut f = Vec::new();
        chunk(&mut f, b"IEND", &[], crc32);
        assert_eq!(f, [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    }
}