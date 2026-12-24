//! The PC (Steam) version's saves in this one's: read, converted, and put into a slot at the next start.
//!
//! Both are saves of the same Unreal class with the same header: `SaveDataHeadder` (what the load screen shows) and
//! `SaveDataArea`, the game's own data. The PC file is scrambled and keeps the area as `UInt32` tags, the zero ones left
//! out; this version keeps it as one byte array. The area is seven blocks at fixed places, each with a platform record
//! `{1, block << 16 | platform, 1, size}`: 0x810 bytes on the PC, 0x10 here (`{0, the save's Unix time, 0, 0}`). The
//! block's content runs from its record to a marker, so here it lies 512 words earlier and zeros fill the room behind it.

use super::archive::{Applied, failed_text, note_failed};
use super::fsx;
use super::lock;
use super::{DEVICE, Result, device, journal, parts, restore};
use crate::game;
use std::path::{Path, PathBuf};

pub const SLOTS: u32 = 15;
/// A PC file is about 600 KB.
pub const LARGEST: u64 = 8 << 20;
/// The words of this version's area.
const AREA_WORDS: usize = 917_888 / 4;
const BLOCKS: usize = 7;
const PC: u32 = 0x200;
const HERE: u32 = 0x201;
const PC_RECORD: u32 = 0x810;
const HERE_RECORD: u32 = 0x10;
/// How many words shorter the record is here.
const SHORTER: usize = (PC_RECORD - HERE_RECORD) as usize / 4;
const MARKER: u32 = 0xF0F0_F0F0;
const HEAD: &str = "SaveDataHeadder";
const AREA: &str = "SaveDataArea";
const SLOT: &str = "SaveSlotName";

const NOT_ONE: &str = "it is not a Persona 3 Reload save of the PC version";

/// What the load screen says of a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub slot: Option<u32>,
    pub month: u32,
    pub day: u32,
    pub level: u32,
}

/// The PC's scrambling of a byte, its own inverse: two bit pairs change places.
fn swap(v: u8) -> u8 {
    ((v >> 4) & 3) | ((v & 3) << 4) | (v & 0xCC)
}

/// The key repeats every 31 bytes and a save's first 31 are always the same, so the file itself tells it.
fn unscramble(data: &[u8]) -> Result<Vec<u8>> {
    let start = game::PC_SAVE_START;
    if data.starts_with(b"GVAS") {
        return Ok(data.to_vec());
    }
    if data.len() < start.len() {
        return Err(NOT_ONE.into());
    }
    let key: Vec<u8> = data.iter().zip(start).map(|(d, s)| d ^ swap(*s)).collect();
    Ok(data.iter().zip(key.iter().cycle()).map(|(d, k)| swap(d ^ k)).collect())
}

/// The key of a scrambled file, for tests that make one.
#[cfg(test)]
pub(super) fn scramble(data: &[u8], key: &[u8]) -> Vec<u8> {
    data.iter().zip(key.iter().cycle()).map(|(d, k)| swap(*d) ^ k).collect()
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.data.len()).ok_or(NOT_ONE)?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| NOT_ONE)?))
    }

    /// A string's bytes without its NUL; only plain ones name properties and types.
    fn text(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        let raw = self.take(n)?;
        Ok(raw.strip_suffix(b"\0").unwrap_or(raw))
    }
}

struct Tag<'a> {
    at: usize,
    name: &'a [u8],
    kind: &'a [u8],
    index: u32,
    /// Where its size field lies.
    size_at: usize,
    value_at: usize,
    value: &'a [u8],
}

/// The next property, or none after the last.
fn tag<'a>(r: &mut Reader<'a>) -> Result<Option<Tag<'a>>> {
    let at = r.at;
    let name = r.text()?;
    if name.is_empty() || name == b"None" {
        return Ok(None);
    }
    let kind = r.text()?;
    let size_at = r.at;
    let (size, index) = (r.u32()? as usize, r.u32()?);
    match kind {
        b"StructProperty" => {
            r.text()?;
            r.take(16)?;
        }
        b"ArrayProperty" | b"SetProperty" | b"ByteProperty" | b"EnumProperty" => {
            r.text()?;
        }
        b"BoolProperty" => {
            r.take(1)?;
        }
        _ => {}
    }
    r.take(1)?;
    let value_at = r.at;
    let value = r.take(size)?;
    Ok(Some(Tag {
        at,
        name,
        kind,
        index,
        size_at,
        value_at,
        value,
    }))
}

/// Past the versions, the custom versions and the class.
fn header(r: &mut Reader) -> Result<()> {
    if r.take(4)? != b"GVAS" {
        return Err(NOT_ONE.into());
    }
    r.take(4 + 4 + 2 + 2 + 2 + 4)?;
    r.text()?;
    r.take(4)?;
    let custom = r.u32()? as usize;
    r.take(custom.checked_mul(20).ok_or(NOT_ONE)?)?;
    if r.text()? != game::SAVE_CLASS.as_bytes() {
        return Err(NOT_ONE.into());
    }
    Ok(())
}

/// The number of `SaveData004`.
pub fn slot_of(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("SaveData")?;
    let n = (digits.len() == 3).then(|| digits.parse().ok())??;
    (1..=SLOTS).contains(&n).then_some(n)
}

pub fn slot_name(slot: u32) -> String {
    format!("SaveData{slot:03}")
}

fn read_info(head: &[u8]) -> Result<Info> {
    let mut r = Reader { data: head, at: 0 };
    let mut out = Info {
        slot: None,
        month: 0,
        day: 0,
        level: 0,
    };
    while let Some(t) = tag(&mut r)? {
        let number = || match *t.value {
            [a] => u32::from(a),
            [a, b] => u32::from(u16::from_le_bytes([a, b])),
            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
            _ => 0,
        };
        match t.name {
            b"Month" => out.month = number(),
            b"Day" => out.day = number(),
            b"PlayerLevel" => out.level = number(),
            n if n == SLOT.as_bytes() => {
                let mut v = Reader { data: t.value, at: 0 };
                out.slot = std::str::from_utf8(v.text()?).ok().and_then(slot_of);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// What a save of either version says of itself.
pub fn info(data: &[u8]) -> Result<Info> {
    let data = unscramble(data)?;
    let mut r = Reader { data: &data, at: 0 };
    header(&mut r)?;
    while let Some(t) = tag(&mut r)? {
        if t.name == HEAD.as_bytes() {
            return read_info(t.value);
        }
    }
    Err(NOT_ONE.into())
}

/// The header's tag with another slot's name, its sizes set right.
fn renamed(head: &Tag, data: &[u8], slot: &str) -> Result<Vec<u8>> {
    let mut r = Reader { data: head.value, at: 0 };
    while let Some(t) = tag(&mut r)? {
        if t.name != SLOT.as_bytes() {
            continue;
        }
        if t.kind != b"StrProperty" {
            break;
        }
        let mut value = (slot.len() as u32 + 1).to_le_bytes().to_vec();
        value.extend(slot.as_bytes());
        value.push(0);
        let mut inner = head.value[..t.value_at].to_vec();
        inner[t.size_at..t.size_at + 4].copy_from_slice(&(value.len() as u32).to_le_bytes());
        inner.extend(value);
        inner.extend(&head.value[t.value_at + t.value.len()..]);
        let mut out = data[head.at..head.value_at].to_vec();
        out[head.size_at - head.at..][..4].copy_from_slice(&(inner.len() as u32).to_le_bytes());
        out.extend(inner);
        return Ok(out);
    }
    Err(NOT_ONE.into())
}

fn convert_area(pc: &[u32], now: u32) -> Result<Vec<u32>> {
    let mut out = pc.to_vec();
    out.resize(AREA_WORDS, 0);
    let is_record = |i: &usize| pc[i + 1] & 0xFFFF == PC && pc[i + 1] >> 16 != 0 && pc[i + 2] == 1 && pc[i + 3] == PC_RECORD;
    let records: Vec<usize> = (0..pc.len().saturating_sub(4)).filter(is_record).collect();
    if records.len() != BLOCKS {
        return Err(format!(
            "its data has {} blocks, not {BLOCKS}: another version of the game made it",
            records.len()
        ));
    }
    for r in records {
        let odd = || "a block of its data is not where it should be".to_string();
        let end = (r..pc.len()).find(|i| pc[*i] == MARKER).ok_or_else(odd)?;
        let from = r + PC_RECORD as usize / 4 + 4;
        if from > end || pc[end + 1..].iter().take(SHORTER).any(|w| *w != 0) {
            return Err(odd());
        }
        out[r + 1] = (pc[r + 1] & 0xFFFF_0000) | HERE;
        out[r + 3] = HERE_RECORD;
        out[r + 4..r + 8].copy_from_slice(&[0, now, 0, 0]);
        out[r + 8..=end].fill(0);
        out[r + 8..r + 8 + end + 1 - from].copy_from_slice(&pc[from..=end]);
    }
    Ok(out)
}

fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32 + 1).to_le_bytes());
    out.extend(s.as_bytes());
    out.push(0);
}

/// A PC save as this version's save of `slot`. `now`: the Unix time it is said to be of.
pub fn convert(data: &[u8], slot: u32, now: u32) -> Result<Vec<u8>> {
    let data = unscramble(data)?;
    let mut r = Reader { data: &data, at: 0 };
    header(&mut r)?;
    let props = r.at;
    let (mut head, mut area) = (None, Vec::new());
    while let Some(t) = tag(&mut r)? {
        if t.name == HEAD.as_bytes() {
            head = Some(renamed(&t, &data, &slot_name(slot))?);
        } else if t.name == AREA.as_bytes() {
            if t.kind == b"ArrayProperty" {
                return Err("it is a save of this version already, not one of the PC's".into());
            }
            let i = t.index as usize;
            let word = t
                .value
                .try_into()
                .map(u32::from_le_bytes)
                .ok()
                .filter(|_| t.kind == b"UInt32Property" && i < AREA_WORDS)
                .ok_or(NOT_ONE)?;
            if area.len() <= i {
                area.resize(i + 1, 0);
            }
            area[i] = word;
        }
    }
    let area = convert_area(&area, now)?;
    let mut out = data[..props].to_vec();
    out.extend(head.ok_or(NOT_ONE)?);
    push_text(&mut out, AREA);
    push_text(&mut out, "ArrayProperty");
    out.extend((AREA_WORDS as u32 * 4 + 4).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    push_text(&mut out, "ByteProperty");
    out.push(0);
    out.extend((AREA_WORDS as u32 * 4).to_le_bytes());
    out.extend(area.iter().flat_map(|w| w.to_le_bytes()));
    push_text(&mut out, "None");
    out.extend(0u32.to_le_bytes());
    Ok(out)
}

/// The saves in a folder by file name; a file that is none says why.
pub fn list(dir: &Path) -> Vec<(String, Result<Info>)> {
    let read = |n: &String| {
        let p = dir.join(n);
        let m = std::fs::metadata(&p).map_err(|e| e.to_string())?;
        if m.len() > LARGEST {
            return Err(NOT_ONE.to_string());
        }
        info(&std::fs::read(&p).map_err(|e| e.to_string())?)
    };
    let names = fsx::names(dir).unwrap_or_default();
    names
        .into_iter()
        .filter(|n| dir.join(n).is_file())
        .map(|n| (n.clone(), read(&n)))
        .collect()
}

fn waiting_dir(app_root: &Path) -> PathBuf {
    app_root.join("save-import-pc")
}

/// The slots that a converted save waits for.
pub fn waiting(app_root: &Path) -> Vec<u32> {
    fsx::names(&waiting_dir(app_root))
        .unwrap_or_default()
        .iter()
        .filter_map(|n| slot_of(n))
        .collect()
}

pub fn cancel(app_root: &Path) {
    fsx::delete_tree(&waiting_dir(app_root));
}

/// Converts the file and keeps it for the next start: the running game holds its save.
pub fn stage(app_root: &Path, file: &Path, slot: u32, now: u32) -> Result<()> {
    if !(1..=SLOTS).contains(&slot) {
        return Err(format!("there is no slot {slot}"));
    }
    let data = std::fs::read(file).map_err(|e| format!("the file cannot be read ({e})"))?;
    let save = convert(&data, slot, now)?;
    let dir = waiting_dir(app_root);
    fsx::make_dirs(&dir)?;
    fsx::write_whole(&dir.join(slot_name(slot)), ".tmp", &save)
}

/// At a start, before the game's lock: the save with the waiting slots in it replaces the save, by the restore that also
/// backs the old one up. What is not a waiting slot stays as it is.
pub fn apply(app_root: &Path, save: &Path, backups: &Path, stamp: &str) -> Applied {
    let slots = waiting(app_root);
    let work = app_root.join("save-import-pc-work");
    let done = (|| {
        let held = lock::lock(save)?;
        journal::recover(&held)?;
        fsx::delete_tree(&work);
        let merged = work.join("save");
        fsx::make_dirs(&merged)?;
        for (part, dir) in parts(save) {
            if fsx::exists(&dir) {
                fsx::copy_tree(&dir, &if part == DEVICE { device(&merged) } else { merged.clone() }, true)?;
            }
        }
        for s in &slots {
            fsx::copy_tree(&waiting_dir(app_root).join(slot_name(*s)), &merged.join(slot_name(*s)), false)?;
        }
        restore::restore_locked(&held, &merged, backups, stamp)
    })();
    let names = slots.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    let applied = match done {
        Ok(r) => {
            let old = r
                .before
                .map(|b| format!("; the save before it is in {}", b.dir.display()))
                .unwrap_or_default();
            Applied {
                note: format!("PC saves were put into slots {names}{old}"),
                tell: Some(format!("Your PC save is in slot {names}. If the graphics are glitched after loading it, go to another area once.")),
            }
        }
        Err(e) if journal::pending(save) => Applied {
            note: format!("[RED] the PC saves for slots {names} are moved in as the stopped restore is finished ({e})"),
            tell: None,
        },
        Err(e) => {
            note_failed(app_root, &e);
            Applied {
                note: format!("[RED] the PC saves for slots {names} were not put in ({e})"),
                tell: Some(failed_text(&e)),
            }
        }
    };
    cancel(app_root);
    fsx::delete_tree(&work);
    applied
}
