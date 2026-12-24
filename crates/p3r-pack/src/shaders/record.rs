//! A shader inside a cooked Unreal package: an `LSLG` record in an LZ4 block,
//! and the NVN2 control section in it. The key of a shader is made from its control and code.

use super::Stage;
use crate::input::{Error, Result, lz4, zeroed};
use crate::sha256::Sha256;

/// The magic and version of an NVN2 control section.
const NVN2: [u8; 8] = [0x34, 0x12, 0x76, 0x98, 0xc9, 0, 0, 0];
const CTL_MAGIC: &[u8] = NVN2.split_at(4).0;
/// The control bytes of an NVN2 section that the key takes.
const KEY_CTL: usize = 0x48;
/// The largest record that is decoded.
const RECORD_MAX: usize = 16 << 20;

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    b.get(at..end).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub fn is_nvn2(ctl: &[u8]) -> bool {
    ctl.len() >= KEY_CTL && ctl.starts_with(&NVN2)
}

/// The key of a shader: the first 16 hex digits of SHA-256 over the control section's first 0x48 bytes,
/// with its own length (+0x30) as zeros, and the code area. The host makes the same key.
pub fn key(ctl: &[u8], code: &[u8]) -> Result<String> {
    if !is_nvn2(ctl) {
        return Err("not an NVN2 control section".into());
    }
    let mut head = [0; KEY_CTL];
    head.copy_from_slice(&ctl[..KEY_CTL]);
    head[0x30..0x34].fill(0);
    let mut h = Sha256::new();
    h.update(&head);
    h.update(code);
    Ok(h.finish()[..8].iter().map(|b| format!("{b:02x}")).collect())
}

/// That control and code belong together.
pub fn check(ctl: &[u8], code: &[u8]) -> Result<()> {
    if !is_nvn2(ctl) {
        return Err("bad control section".into());
    }
    if u32_at(ctl, 0x44) != u32::try_from(code.len()).ok() {
        return Err("control +0x44 does not match the code area length".into());
    }
    Ok(())
}

/// A decoded record: its stage, control section and code area.
pub struct Record<'a> {
    pub stage: Stage,
    pub ctl: &'a [u8],
    pub code: &'a [u8],
}

fn stage_of(tag: &[u8]) -> Option<Stage> {
    Some(match tag {
        b"SV" => Stage::Vertex,
        b"SH" => Stage::Hull,
        b"SD" => Stage::Domain,
        b"SG" => Stage::Geometry,
        b"SP" => Stage::Pixel,
        b"SC" => Stage::Compute,
        _ => return None,
    })
}

/// `LSLG`, a stage tag, a header, then u32 code length, the code area, u32 control length, the control
/// section and a short tail.
pub fn parse(s: &[u8]) -> Result<Record<'_>> {
    let bad = || Error("not an LSLG record of the known layout".into());
    if !s.starts_with(b"LSLG") {
        return Err(bad());
    }
    let k = s.windows(4).position(|w| w == CTL_MAGIC).ok_or_else(bad)?;
    if k < 8 || s.get(k..k + 8) != Some(&NVN2[..]) || k + KEY_CTL > s.len() {
        return Err(bad());
    }
    let nctl = u32_at(s, k - 4).ok_or_else(bad)? as usize;
    let ncode = u32_at(s, k + 0x44).ok_or_else(bad)? as usize;
    let c = (k - 4).checked_sub(ncode).filter(|&c| c >= 4).ok_or_else(bad)?;
    if u32_at(s, c - 4) != u32::try_from(ncode).ok() || nctl > s.len() - k {
        return Err(bad());
    }
    let stage = stage_of(&s[4..6]).ok_or_else(|| Error("an unknown stage tag".into()))?;
    Ok(Record { stage, ctl: &s[k..k + nctl], code: &s[c..c + ncode] })
}

/// The record at `at` of a package: an LZ4 block that decodes to an `LSLG` record (the only form the
/// game's packages hold). Its length is in the four bytes before, the decoded length behind it.
pub fn decode(d: &[u8], at: usize) -> Result<Vec<u8>> {
    let bad = |why: &str| Error(format!("the record at {at:#x} {why}"));
    let n = at.checked_sub(4).and_then(|p| u32_at(d, p)).ok_or_else(|| bad("lies outside the file"))? as usize;
    let stored = d.get(at..).and_then(|r| r.get(..n)).ok_or_else(|| bad("has a length that does not fit in the file"))?;
    let raw = u32_at(d, at + n).ok_or_else(|| bad("has no decoded length"))? as usize;
    if raw > RECORD_MAX || raw > n.saturating_mul(255) {
        return Err(bad("has an impossible decoded length"));
    }
    let mut out = zeroed(raw)?;
    let got = lz4::decompress(stored, &mut out).map_err(|e| bad(&format!("does not decode ({e})")))?;
    if got != raw {
        return Err(bad("decodes to another length than it says"));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A control section of `len` bytes for a code area of `code` bytes.
    pub fn ctl(len: usize, code: usize) -> Vec<u8> {
        let mut c = vec![0; len];
        c[..8].copy_from_slice(&NVN2);
        c[0x38..0x3c].copy_from_slice(&(code as u32).to_le_bytes());
        c[0x44..0x48].copy_from_slice(&(code as u32).to_le_bytes());
        c
    }

    pub fn lslg(tag: &[u8; 2], ctl: &[u8], code: &[u8]) -> Vec<u8> {
        let mut s = b"LSLG".to_vec();
        s.extend_from_slice(tag);
        s.extend_from_slice(b"name");
        s.extend_from_slice(&(code.len() as u32).to_le_bytes());
        s.extend_from_slice(code);
        s.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
        s.extend_from_slice(ctl);
        s.extend_from_slice(&[0; 24]);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{ctl, lslg};
    use super::*;

    /// A record as a package holds it: length, an LZ4 block of literals only, decoded length.
    fn packed(rec: &[u8]) -> Vec<u8> {
        let mut lz = vec![0xf0];
        let mut left = rec.len() - 15;
        while left >= 255 {
            lz.push(255);
            left -= 255;
        }
        lz.push(left as u8);
        lz.extend_from_slice(rec);
        let mut d = (lz.len() as u32).to_le_bytes().to_vec();
        d.extend_from_slice(&lz);
        d.extend_from_slice(&(rec.len() as u32).to_le_bytes());
        d
    }

    #[test]
    fn a_packed_record_reads_back() {
        let (c, code) = (ctl(0xd8, 64), [7u8; 64]);
        let s = decode(&packed(&lslg(b"SC", &c, &code)), 4).unwrap();
        let r = parse(&s).unwrap();
        assert_eq!((r.stage, r.ctl, r.code), (Stage::Compute, &c[..], &code[..]));
        check(r.ctl, r.code).unwrap();
    }

    #[test]
    fn the_key_leaves_the_sections_own_length_out() {
        let (mut c, code) = (ctl(0xd8, 8), [1u8; 8]);
        let k = key(&c, &code).unwrap();
        c[0x30] = 0xd8;
        c[0x60] = 1;
        assert_eq!(key(&c, &code).unwrap(), k);
        c[0x20] = 1;
        assert_ne!(key(&c, &code).unwrap(), k);
        assert!(key(&c[..0x47], &code).is_err());
        assert!(check(&c, &code[..4]).is_err());
    }

    #[test]
    fn damaged_records_are_errors() {
        let rec = lslg(b"SP", &ctl(0xd8, 32), &[2; 32]);
        for n in 0..rec.len() - 24 {
            assert!(parse(&rec[..n]).is_err(), "{n}");
        }
        for at in 0..rec.len() {
            let mut b = rec.clone();
            b[at] ^= 0xff;
            let _ = parse(&b);
        }
        let d = packed(&rec);
        for at in 0..d.len() + 4 {
            let _ = decode(&d, at);
        }
        for at in 0..d.len() {
            let mut b = d.clone();
            b[at] ^= 0xff;
            let _ = decode(&b, 4).and_then(|s| parse(&s).map(drop));
        }
        for word in [0, 0x7fff_fff0, u32::MAX] {
            let mut b = d.clone();
            b[..4].copy_from_slice(&word.to_le_bytes());
            assert!(decode(&b, 4).is_err());
        }
    }
}
