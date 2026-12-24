//! The game's AES-256 pak key, searched in the player's own `main`. It is only held in memory and never
//! written or printed.

use super::aes::Decryptor;
use super::nso::Module;

#[derive(Clone, Copy, PartialEq)]
pub struct Key([u8; 32]);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    pub fn new(bytes: [u8; 32]) -> Key {
        Key(bytes)
    }

    pub fn decryptor(&self) -> Decryptor {
        Decryptor::new(&self.0)
    }

    /// For comparing two keys without showing them.
    pub fn digest(&self) -> [u8; 32] {
        crate::sha256::digest(&self.0)
    }
}

/// Whether the key turns the index's first block into a short mount point: an `FString` of a path that
/// starts with "." or "/", printable up to its NUL.
pub fn opens(key: &Key, block: &[u8; 16]) -> bool {
    let mut d = *block;
    key.decryptor().decrypt(&mut d);
    let n = i32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    if !(2..512).contains(&n) || !b"./".contains(&d[4]) {
        return false;
    }
    let n = n as usize;
    let s = &d[4..(4 + n).min(16)];
    s[..(n - 1).min(s.len())].iter().all(|&c| (0x20..0x7f).contains(&c)) && (s.len() < n || s[n - 1] == 0)
}

/// Keys that the code stores from two 16-byte literals: `stp qA, qB, [x0]` after `ldr qA` / `ldr qB`,
/// each from an `adrp` page plus its offset, within 8 instructions before it. A compiler may split the
/// key's array that way, and then no 32 bytes of the image hold it.
pub fn code_keys(image: &[u8], text: usize) -> Vec<Key> {
    // read in place: the text is tens of megabytes
    let code = &image[..text.min(image.len())];
    let word = |i: usize| u32::from_le_bytes([code[4 * i], code[4 * i + 1], code[4 * i + 2], code[4 * i + 3]]);
    let mut out = Vec::new();
    for i in 0..code.len() / 4 {
        let x = word(i);
        if x & 0xffff_83e0 != 0xad00_0000 {
            continue;
        }
        let (mut page, mut half) = ([None::<i64>; 32], [None::<i64>; 32]);
        for j in i.saturating_sub(8)..i {
            let y = word(j);
            let rd = (y & 31) as usize;
            let rn = (y >> 5 & 31) as usize;
            if y & 0x9f00_0000 == 0x9000_0000 {
                let imm = i64::from((y >> 29 & 3) | (y >> 5 & 0x7ffff) << 2);
                let signed = if imm & 1 << 20 != 0 { imm - (1 << 21) } else { imm };
                page[rd] = Some(((j as i64 * 4) & !0xfff) + (signed << 12));
            } else if y & 0xffc0_0000 == 0x3dc0_0000 && page[rn].is_some() {
                half[rd] = page[rn].map(|p| p + i64::from(y >> 10 & 0xfff) * 16);
            } else {
                // anything else that may write the register ends what it held
                (page[rd], half[rd]) = (None, None);
            }
        }
        let at = |v: Option<i64>| v.and_then(|a| usize::try_from(a).ok()).and_then(|a| image.get(a..a.checked_add(16)?));
        if let (Some(a), Some(b)) = (at(half[(x & 31) as usize]), at(half[(x >> 10 & 31) as usize])) {
            let mut key = [0; 32];
            key[..16].copy_from_slice(a);
            key[16..].copy_from_slice(b);
            out.push(Key(key));
        }
    }
    out
}

fn distinct(w: &[u8]) -> u32 {
    let mut seen = [0u64; 4];
    for &b in w {
        seen[usize::from(b >> 6)] |= 1 << (b & 63);
    }
    seen.iter().map(|s| s.count_ones()).sum()
}

/// The key that opens `block`: one of `first` (keys that opened another pak of the game), one the code
/// builds (`code_keys`), else one of the 32-byte windows of ro and data, 4-aligned, with at least 20
/// distinct bytes.
pub fn find_key(main: &Module, block: &[u8; 16], first: &[Key]) -> Option<Key> {
    if let Some(&k) = first.iter().find(|k| opens(k, block)) {
        return Some(k);
    }
    let ro = main.segments[1].0 as usize;
    if let Some(k) = code_keys(&main.image, ro).into_iter().find(|k| opens(k, block)) {
        return Some(k);
    }
    let end = main.image.len();
    for at in (ro..end.saturating_sub(32)).step_by(4) {
        let mut key = [0; 32];
        key.copy_from_slice(&main.image[at..at + 32]);
        if distinct(&key) >= 20 && opens(&Key(key), block) {
            return Some(Key(key));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::{encrypt, key_bytes};

    fn block(key: &[u8; 32]) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(&10i32.to_le_bytes());
        b[4..13].copy_from_slice(b"../../../");
        encrypt(key, &mut b);
        b
    }

    fn module(image: Vec<u8>, ro: u32) -> Module {
        Module { segments: [(0, ro), (ro, image.len() as u32 - ro), (image.len() as u32, 0)], image, bss: 0, build_id: [0; 32] }
    }

    #[test]
    fn a_window_of_ro_is_found_and_a_wrong_key_is_not() {
        let key = key_bytes();
        let b = block(&key);
        assert!(opens(&Key(key), &b));
        assert!(!opens(&Key([7; 32]), &b));
        let mut image = vec![0u8; 0x200];
        image[0x144..0x164].copy_from_slice(&key);
        assert_eq!(find_key(&module(image.clone(), 0x100), &b, &[]), Some(Key(key)));
        assert_eq!(find_key(&module(vec![0; 0x200], 0x100), &b, &[]), None);
        assert_eq!(find_key(&module(vec![0; 0x200], 0x100), &b, &[Key(key)]), Some(Key(key)));
    }

    #[test]
    fn two_literals_stored_together_are_a_key() {
        let key = key_bytes();
        let mut image = vec![0u8; 0x3000];
        // adrp x8, #+0x1000; adrp x9, #+0x2000; ldr q0, [x8, #0x20]; ldr q1, [x9, #0x40]; stp q0, q1, [x0]
        let code: [u32; 5] = [0xb000_0008, 0xd000_0009, 0x3dc0_0900, 0x3dc0_1121, 0xad00_0400];
        for (i, w) in code.iter().enumerate() {
            image[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        image[0x1020..0x1030].copy_from_slice(&key[..16]);
        image[0x2040..0x2050].copy_from_slice(&key[16..]);
        assert_eq!(code_keys(&image, 0x1000), [Key(key)]);
        assert_eq!(find_key(&module(image, 0x1000), &block(&key), &[]), Some(Key(key)));
    }
}
