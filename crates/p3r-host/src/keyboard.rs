//! The software keyboard's text: the SDK's UTF-16, the launcher box's UTF-8, and the limits between them.
//! The game asks for it when the player names the protagonist.

#[cfg(target_os = "android")]
mod guest;

/// The most UTF-16 units one text holds, whatever the game allows.
pub const TEXT_UNITS: usize = 1002;
/// Bytes, the NUL included, that hold any such text as UTF-8.
pub const TEXT_BYTES: usize = TEXT_UNITS * 3 + 1;

/// UTF-16 up to the first 0, as UTF-8 cut to `cap - 1` bytes on a character boundary (`cap` counts the NUL).
/// An unpaired surrogate is encoded as it is, so this is bytes and not `str`.
pub fn to_utf8(units: &[u16], cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = units.iter().copied().take_while(|&u| u != 0).peekable();
    while let Some(u) = it.next() {
        let mut c = u32::from(u);
        if (0xd800..0xdc00).contains(&c) {
            if let Some(low) = it.next_if(|l| (0xdc00..0xe000).contains(l)) {
                c = 0x10000 + ((c - 0xd800) << 10) + (u32::from(low) - 0xdc00);
            }
        }
        let tail = |shift: u32| 0x80 | (c >> shift & 63) as u8;
        let mut b = [0u8; 4];
        let k = match c {
            0..0x80 => {
                b[0] = c as u8;
                1
            }
            0x80..0x800 => {
                b = [0xc0 | (c >> 6) as u8, tail(0), 0, 0];
                2
            }
            0x800..0x10000 => {
                b = [0xe0 | (c >> 12) as u8, tail(6), tail(0), 0];
                3
            }
            _ => {
                b = [0xf0 | (c >> 18) as u8, tail(12), tail(6), tail(0)];
                4
            }
        };
        if out.len() + k + 1 > cap {
            break;
        }
        out.extend_from_slice(&b[..k]);
    }
    out
}

/// UTF-8 up to the first NUL, as at most `max` UTF-16 units; a surrogate pair is never split. A broken
/// sequence gives what its lead byte and good continuation bytes hold.
pub fn to_utf16(text: &[u8], max: usize) -> Vec<u16> {
    let mut out = Vec::new();
    let mut p = 0;
    while let Some(&lead) = text.get(p).filter(|&&b| b != 0) {
        let (mut k, mask) = match lead {
            0..0x80 => (1, 0x7f),
            0x80..0xe0 => (2, 0x1f),
            0xe0..0xf0 => (3, 0x0f),
            _ => (4, 0x07),
        };
        let mut c = u32::from(lead & mask);
        for j in 1..k {
            match text.get(p + j) {
                Some(&b) if b & 0xc0 == 0x80 => c = c << 6 | u32::from(b & 63),
                _ => {
                    k = j;
                    break;
                }
            }
        }
        let need = if c >= 0x10000 { 2 } else { 1 };
        if out.len() + need > max {
            break;
        }
        if need == 2 {
            let c = c - 0x10000;
            out.extend([(0xd800 | c >> 10) as u16, (0xdc00 | (c & 0x3ff)) as u16]);
        } else {
            out.push(c as u16);
        }
        p += k;
    }
    out
}

/// Writes the entered `text` into the game's String buffer: cleared, then at most `max_len` UTF-16 units
/// (`max_len` of 0 or less: no limit of the game's), as UTF-8 or UTF-16 with a NUL, cut to the buffer.
pub fn fill(buf: &mut [u8], utf8: bool, max_len: i32, text: &[u8]) {
    buf.fill(0);
    let max = if max_len > 0 { max_len as usize } else { TEXT_UNITS };
    let units = to_utf16(text, max.min(TEXT_UNITS));
    if utf8 {
        let b = to_utf8(&units, buf.len());
        buf[..b.len()].copy_from_slice(&b);
    } else {
        let fit = units.len().min((buf.len() / 2).saturating_sub(1));
        for (to, u) in buf.chunks_exact_mut(2).zip(&units[..fit]) {
            to.copy_from_slice(&u.to_le_bytes());
        }
    }
}

/// Where `ShowKeyboardArg` keeps its work buffer pointer in the SDK this host was first written against.
pub const WORK_BUFFER: usize = 0x4d0;

/// The offset in the argument that the SDK's `SetInitialText` loads the work buffer pointer from: the
/// first `ldr x, [x0 or a copy of x0, #imm]` of its code. It differs between SDK versions.
pub fn work_buffer_offset(code: &[u32]) -> Option<usize> {
    let mut holds_arg = 1u32; // bit r: x<r> is the argument
    for &c in code {
        if c & 0xffff_ffe0 == 0xaa00_03e0 {
            holds_arg |= 1 << (c & 31); // mov x<d>, x0
        } else if c & 0xffc0_0000 == 0xf940_0000 && holds_arg >> (c >> 5 & 31) & 1 != 0 {
            return Some(((c >> 10 & 0xfff) * 8) as usize);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn converts_both_ways() {
        for s in ["", "Makoto", "結城 理", "é€𝄞"] {
            assert_eq!(to_utf8(&u16s(s), 100), s.as_bytes());
            assert_eq!(to_utf16(s.as_bytes(), 100), u16s(s));
        }
        assert_eq!(to_utf8(&[b'a'.into(), 0, b'b'.into()], 10), b"a");
        assert_eq!(to_utf8(&[0xd800, b'a'.into()], 10), [0xed, 0xa0, 0x80, b'a']);
        assert_eq!(to_utf16(&[b'a', 0xe3, 0x81, b'b'], 10), [97, 0xc1, 98]);
    }

    #[test]
    fn limits_cut_between_characters() {
        assert_eq!(to_utf8(&u16s("a€b"), 4), b"a");
        assert_eq!(to_utf8(&u16s("a€b"), 5), "a€".as_bytes());
        assert_eq!(to_utf8(&u16s("a"), 0), b"");
        assert_eq!(to_utf16("a𝄞b".as_bytes(), 2), u16s("a"));
        assert_eq!(to_utf16("a𝄞b".as_bytes(), 3), u16s("a𝄞"));
    }

    #[test]
    fn fills_the_games_string() {
        let mut b = [0xffu8; 12];
        fill(&mut b, false, 3, b"Makoto");
        assert_eq!(&b, b"M\0a\0k\0\0\0\0\0\0\0");
        fill(&mut b, true, 0, "結城理x".as_bytes());
        assert_eq!(&b[..10], "結城理x".as_bytes());
        fill(&mut b[..4], false, 8, b"Makoto");
        assert_eq!(&b[..4], b"M\0\0\0");
        for n in 0..2 {
            fill(&mut b[..n], false, 8, b"M");
            fill(&mut b[..n], true, 8, b"M");
        }
    }

    #[test]
    fn finds_the_work_buffer_load() {
        // mov x20, x0; ldr x9, [x1, #8]; ldr x9, [x20, #0x518]
        assert_eq!(work_buffer_offset(&[0xaa00_03f4, 0xf940_0429, 0xf942_8e89]), Some(0x518));
        assert_eq!(work_buffer_offset(&[0xd65f_03c0]), None);
    }
}
