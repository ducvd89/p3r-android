//! The LZ4 block format, into a buffer whose size the caller's header gives.

use super::{Error, Result};

fn bad(why: &str) -> Error {
    Error(format!("LZ4: {why}"))
}

/// A length of 15 goes on in bytes of 255 and one last byte.
fn length(src: &[u8], at: &mut usize, nibble: u8) -> Result<usize> {
    let mut n = usize::from(nibble);
    if nibble == 15 {
        loop {
            let b = *src.get(*at).ok_or_else(|| bad("the block ends inside a length"))?;
            *at += 1;
            n = n.checked_add(usize::from(b)).ok_or_else(|| bad("a length overflows"))?;
            if b != 255 {
                break;
            }
        }
    }
    Ok(n)
}

/// Decompresses `src` into the start of `dst`; returns the bytes written.
pub fn decompress(src: &[u8], dst: &mut [u8]) -> Result<usize> {
    let (mut at, mut out) = (0usize, 0usize);
    loop {
        let token = *src.get(at).ok_or_else(|| bad("the block ends before its last literals"))?;
        at += 1;
        let literals = length(src, &mut at, token >> 4)?;
        if literals > src.len() - at || literals > dst.len() - out {
            return Err(bad("literals run past the end"));
        }
        dst[out..out + literals].copy_from_slice(&src[at..at + literals]);
        at += literals;
        out += literals;
        if at == src.len() {
            return Ok(out);
        }
        if src.len() - at < 2 {
            return Err(bad("the block ends inside an offset"));
        }
        let back = usize::from(u16::from_le_bytes([src[at], src[at + 1]]));
        at += 2;
        let n = length(src, &mut at, token & 15)?.checked_add(4).ok_or_else(|| bad("a length overflows"))?;
        if back == 0 || back > out || n > dst.len() - out {
            return Err(bad("a match is out of bounds"));
        }
        // a match may overlap itself: copied in pieces no longer than its distance, which doubles
        let start = out - back;
        let mut done = 0;
        while done < n {
            let piece = (back + done).min(n - done);
            dst.copy_within(start..start + piece, out + done);
            done += piece;
        }
        out += n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &[u8], size: usize) -> Result<Vec<u8>> {
        let mut d = vec![0; size];
        let n = decompress(src, &mut d)?;
        d.truncate(n);
        Ok(d)
    }

    #[test]
    fn literals_overlapping_matches_and_long_lengths() {
        assert_eq!(run(&[0x30, b'a', b'b', b'c'], 3).unwrap(), b"abc");
        // "ab", then 9 bytes from 2 back, then the literal "z"
        assert_eq!(run(&[0x25, b'a', b'b', 2, 0, 0x10, b'z'], 12).unwrap(), b"abababababaz");
        let mut long = vec![0xf0, 255, 5];
        long.extend(std::iter::repeat_n(7, 275));
        assert_eq!(run(&long, 275).unwrap(), vec![7; 275]);
    }

    #[test]
    fn damaged_blocks_are_errors() {
        for (src, size) in [
            (&[][..], 4),
            (&[0x40, 1, 2][..], 8),
            (&[0x30, 1, 2, 3][..], 2),
            (&[0x14, 1, 0, 0][..], 16),
            (&[0x14, 1, 9, 0, 0][..], 16),
            (&[0x14, 1, 1, 0][..], 4),
            (&[0x10, 1, 1][..], 16),
            (&[0xf0, 255, 255][..], 16),
        ] {
            assert!(run(src, size).is_err(), "{src:?}");
        }
    }
}
