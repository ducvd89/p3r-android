//! An NSO module (ExeFS) as its memory image of text, ro and data, checked as Horizon's loader checks it.

use super::{Error, Result, lz4, zeroed};
use crate::sha;

const PAGE: u32 = 0x1000;
/// The most an LZ4 block produces per stored byte.
const LZ4_RATIO: u64 = 255;
const SIZE_MAX: u32 = 0x7fff_ffff;
const FLAG_ZSTD: u32 = 1 << 7;
const NAMES: [&str; 3] = ["text", "ro", "data"];

pub struct Module {
    /// Text, ro and data at their memory offsets; bss is not in it.
    pub image: Vec<u8>,
    /// (memory offset, size) of text, ro and data.
    pub segments: [(u32, u32); 3],
    pub bss: u32,
    pub build_id: [u8; 32],
}

impl Module {
    pub fn text_end(&self) -> u32 {
        self.segments[0].1
    }
}

fn word(d: &[u8], at: usize) -> u32 {
    d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The module in the file's bytes `d`; `name` goes into the error texts.
pub fn load(d: &[u8], name: &str) -> Result<Module> {
    let fail = |why: String| Error(format!("{name}: {why}"));
    if d.len() < 4 || &d[..4] != b"NSO0" {
        return Err(fail("not an NSO".into()));
    }
    if d.len() < 0x100 {
        return Err(fail(format!("the NSO header is cut short ({} bytes)", d.len())));
    }
    let flags = word(d, 0xc);
    // (file offset, memory offset, size), and the bytes in the file
    let stored: [(u32, u32, u32); 3] = std::array::from_fn(|i| (word(d, 0x10 + i * 0x10), word(d, 0x14 + i * 0x10), word(d, 0x18 + i * 0x10)));
    let in_file: [u32; 3] = std::array::from_fn(|i| if flags >> i & 1 != 0 { word(d, 0x60 + 4 * i) } else { stored[i].2 });
    for (i, (&(fo, mo, size), &c)) in stored.iter().zip(&in_file).enumerate() {
        let what = format!("{} segment", NAMES[i]);
        let compressed = flags >> i & 1 != 0;
        if mo % PAGE != 0 {
            return Err(fail(format!("{what} is at {mo:#x}, not on a page")));
        }
        if size > SIZE_MAX {
            return Err(fail(format!("{what} claims {size:#x} bytes, more than Horizon loads")));
        }
        if u64::from(fo) + u64::from(c) > d.len() as u64 {
            return Err(fail(format!("{what} is stored past the end of the file: the file is cut short or damaged")));
        }
        if compressed && c > size {
            return Err(fail(format!("{what} is stored compressed in {c:#x} bytes, more than its {size:#x}")));
        }
        if compressed && flags & FLAG_ZSTD == 0 && u64::from(size) > u64::from(c) * LZ4_RATIO {
            return Err(fail(format!("{what} claims {size:#x} bytes from {c:#x} stored, more than LZ4 can produce")));
        }
    }
    if stored[0].1 != 0 {
        return Err(fail(format!("text segment is at {:#x}, not at 0", stored[0].1)));
    }
    for i in 1..3 {
        if u64::from(stored[i].1) < u64::from(stored[i - 1].1) + u64::from(stored[i - 1].2) {
            return Err(fail(format!("{} segment at {:#x} overlaps the {} segment before it", NAMES[i], stored[i].1, NAMES[i - 1])));
        }
    }
    let end = u64::from(stored[2].1) + u64::from(stored[2].2);
    if end > d.len() as u64 * LZ4_RATIO {
        return Err(fail(format!("the segments span {end:#x} bytes, more than a file of {:#x} bytes can fill", d.len())));
    }
    let mut image = zeroed(usize::try_from(end).map_err(|_| fail("too large".into()))?)?;
    for (i, (&(fo, mo, size), &c)) in stored.iter().zip(&in_file).enumerate() {
        let what = format!("{} segment", NAMES[i]);
        let raw = &d[fo as usize..fo as usize + c as usize];
        let into = &mut image[mo as usize..mo as usize + size as usize];
        if flags >> i & 1 != 0 {
            if flags & FLAG_ZSTD != 0 {
                return Err(fail(format!("{what} is ZBIC (zstd) compressed, which this game's modules are not and this reader does not decode")));
            }
            let n = lz4::decompress(raw, into).map_err(|e| fail(format!("{what} does not decompress ({e})")))?;
            if n != size as usize {
                return Err(fail(format!("{what} decompresses to {n:#x} bytes, not the {size:#x} of the header: the file is damaged")));
            }
        } else {
            into.copy_from_slice(raw);
        }
        if flags >> (3 + i) & 1 != 0 && sha::digest(into) != d[0xa0 + 0x20 * i..0xc0 + 0x20 * i] {
            return Err(fail(format!("{what} does not match its SHA-256 in the header: the file is damaged")));
        }
    }
    let mut build_id = [0; 32];
    build_id.copy_from_slice(&d[0x40..0x60]);
    Ok(Module { image, segments: stored.map(|(_, mo, size)| (mo, size)), bss: word(d, 0x3c), build_id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::nso;

    #[test]
    fn a_made_up_module_loads_stored_or_compressed() {
        let (text, ro, data) = (vec![1u8; 0x1800], vec![2u8; 0x10], vec![3u8; 0x20]);
        for compress in [false, true] {
            let m = load(&nso([&text, &ro, &data], 0x40, compress), "m").unwrap();
            assert_eq!(m.segments, [(0, 0x1800), (0x2000, 0x10), (0x3000, 0x20)]);
            assert_eq!(m.text_end(), 0x1800);
            assert_eq!(m.bss, 0x40);
            assert_eq!(m.build_id[0], 0xab);
            assert_eq!(m.image.len(), 0x3020);
            assert_eq!(&m.image[..0x1800], &text[..]);
            assert_eq!(&m.image[0x2000..0x2010], &ro[..]);
            assert_eq!(&m.image[0x3000..], &data[..]);
        }
    }

    #[test]
    fn damaged_headers_and_contents_are_errors() {
        let good = nso([&[1; 0x100], &[2; 0x10], &[3; 0x10]], 0, true);
        for n in [0, 3, 0xff, good.len() - 1] {
            assert!(load(&good[..n], "m").is_err(), "{n}");
        }
        let with = |at: usize, v: u32| {
            let mut b = good.clone();
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
            load(&b, "m").err().map(|e| e.0)
        };
        for (at, v) in [(0, 0), (0x14, 0x800), (0x24, 0), (0x28, 0x7000_0000), (0x28, 0x8000_0000), (0x34, 0xffff_f000), (0x10, u32::MAX), (0x60, u32::MAX), (0xa0, 1), (0x18, 0x101)] {
            assert!(with(at, v).is_some(), "{at:#x} {v:#x}");
        }
        assert!(with(0x3c, 9).is_none());
        assert!(with(0xc, 0xbf).unwrap().contains("ZBIC"));
    }
}
