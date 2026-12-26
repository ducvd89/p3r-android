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
/// The words of the PC's, up to the last block's marker.
const PC_WORDS: usize = 221_148;
const BLOCKS: usize = 7;
/// Where the blocks' records are, in both versions.
const RECORDS: [usize; BLOCKS] = [18_004, 50_784, 83_568, 116_352, 149_136, 181_920, 214_704];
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

/// The other way: the platform records come from a PC save, `like`; they hold the PC's own settings, the same in all of
/// a player's saves.
fn export_area(here: &[u32], like: &[u32]) -> Result<Vec<u32>> {
    let mut out = here[..PC_WORDS].to_vec();
    if here[PC_WORDS..].iter().any(|w| *w != 0) {
        return Err("its data is longer than a PC save can hold".into());
    }
    for (k, &r) in RECORDS.iter().enumerate() {
        // the first word is a flag of one byte; what lies beside it is by chance
        let is = |a: &[u32], of: u32, size: u32| a[r] & 0xFF == 1 && a[r + 1..r + 4] == [(k as u32 + 1) << 16 | of, 1, size];
        if !is(here, HERE, HERE_RECORD) {
            return Err("some of its data was never written. Load it, save it again in the game, then try once more".into());
        }
        if !is(like, PC, PC_RECORD) {
            return Err("the PC save it is made after comes from another version of the game".into());
        }
        let odd = || "a block of its data is not where it should be".to_string();
        let next = RECORDS.get(k + 1).copied().unwrap_or(PC_WORDS);
        let from = r + 4 + HERE_RECORD as usize / 4;
        let end = (from..next).find(|i| here[*i] == MARKER).ok_or_else(odd)?;
        if end + SHORTER >= next || here[end + 1..=end + SHORTER].iter().any(|w| *w != 0) {
            return Err(odd());
        }
        out[r..from + SHORTER].copy_from_slice(&like[r..from + SHORTER]);
        out[from + SHORTER..=end + SHORTER].copy_from_slice(&here[from..=end]);
    }
    Ok(out)
}

/// What an export had to leave behind.
#[derive(Debug, Default, PartialEq)]
pub struct Left {
    /// Places in `game::DLC_SETS`.
    pub sets: Vec<usize>,
    /// How many personas of those sets the player carried.
    pub personas: usize,
}

/// A block's records: the number in the header (the block's own, from 1, is in its upper half) and where the contents
/// begin, in words from the block's start.
const FLAGS: (u32, usize) = (0x05, 403);
const COMPENDIUM: (u32, usize) = (0x53, 7265);
const HERO: (u32, usize) = (0x100, 13_071);
/// In a persona's entry the first half word's lowest bit says it is there, the second is its number.
const PERSONA_WORDS: usize = 12;
const HERO_EQUIPPED: usize = 18;
const HERO_PERSONAS: usize = 19;
const HERO_SLOTS: usize = 12;

/// Takes the DLC sets that `like` does not know out of a save: the marks, and the sets' personas.
fn without_dlc(area: &mut [u32], like: &[u32]) -> Result<Left> {
    let flag = |a: &[u32], start: usize, n: usize| a[start + FLAGS.1 + n / 32] >> (n % 32) & 1 != 0;
    let starts = RECORDS.map(|r| r - RECORDS[0]);
    let owned = |i: usize| starts.iter().any(|s| flag(like, *s, game::DLC_MARK + i));
    let missing: Vec<usize> = (0..game::DLC_SETS.len()).filter(|i| !owned(*i)).collect();
    let mut left = Left::default();
    for (k, start) in starts.into_iter().enumerate() {
        for i in missing.iter().filter(|i| flag(area, start, game::DLC_MARK + **i)) {
            if !left.sets.contains(i) {
                left.sets.push(*i);
            }
        }
        if missing.iter().any(|i| flag(area, start, game::DLC_TAKEN + i)) {
            return Err("it has costumes or items of DLC that the PC save does not have".into());
        }
        let block = &mut area[start..];
        if [FLAGS, COMPENDIUM, HERO].iter().any(|(id, at)| block[at - 3] != (k as u32 + 1) << 16 | id) {
            return Err("its data is not laid out as this app knows it".into());
        }
        let clear = |block: &mut [u32], n: usize| block[FLAGS.1 + n / 32] &= !(1 << (n % 32));
        missing.iter().for_each(|i| clear(block, game::DLC_MARK + i));
        for (_, ids, had) in game::DLC_PERSONAS.iter().filter(|(set, ..)| missing.contains(set)) {
            for id in ids.clone() {
                clear(block, had + usize::from(id - ids.start()));
                let at = COMPENDIUM.1 + id as usize * PERSONA_WORDS;
                block[at..at + PERSONA_WORDS].fill(0);
            }
        }
        let gone = |persona: &[u32]| {
            let id = (persona[0] >> 16) as u16;
            game::DLC_PERSONAS.iter().any(|(set, ids, _)| missing.contains(set) && ids.contains(&id))
        };
        // the game counts the personas and reads that many slots from the first: the others move up
        let slots = HERO.1 + HERO_PERSONAS..HERO.1 + HERO_PERSONAS + HERO_SLOTS * PERSONA_WORDS;
        let carried: Vec<_> = block[slots.clone()].chunks(PERSONA_WORDS).map(<[u32]>::to_vec).enumerate().filter(|(_, p)| p[0] & 1 != 0).collect();
        let kept: Vec<_> = carried.iter().filter(|(_, p)| !gone(p)).collect();
        if kept.len() == carried.len() {
            continue;
        }
        if kept.is_empty() {
            return Err("without the DLC personas it would have none left".into());
        }
        if k == 0 {
            left.personas = carried.len() - kept.len();
        }
        let used = block[HERO.1 + HERO_EQUIPPED] as usize;
        block[HERO.1 + HERO_EQUIPPED] = kept.iter().position(|(slot, _)| *slot == used).unwrap_or(0) as u32;
        block[slots.clone()].fill(0);
        for (to, (_, persona)) in block[slots].chunks_mut(PERSONA_WORDS).zip(kept) {
            to.copy_from_slice(persona);
        }
    }
    left.sets.sort_unstable();
    Ok(left)
}

/// A save of either version, unscrambled and taken apart.
struct Parts {
    /// Up to the properties.
    start: Vec<u8>,
    /// The header's tag, with the slot's name in it.
    head: Vec<u8>,
    area: Vec<u32>,
    here: bool,
}

fn take_apart(data: &[u8], slot: u32) -> Result<Parts> {
    let data = unscramble(data)?;
    let mut r = Reader { data: &data, at: 0 };
    header(&mut r)?;
    let start = data[..r.at].to_vec();
    let (mut head, mut area, mut here) = (None, vec![0; AREA_WORDS], false);
    while let Some(t) = tag(&mut r)? {
        if t.name == HEAD.as_bytes() {
            head = Some(renamed(&t, &data, &slot_name(slot))?);
        } else if t.name == AREA.as_bytes() && t.kind == b"ArrayProperty" {
            if t.value.len() != 4 + AREA_WORDS * 4 {
                return Err(NOT_ONE.into());
            }
            here = true;
            for (w, b) in area.iter_mut().zip(t.value[4..].chunks_exact(4)) {
                *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
        } else if t.name == AREA.as_bytes() {
            let value = t.value.try_into().ok().filter(|_| t.kind == b"UInt32Property");
            *area.get_mut(t.index as usize).ok_or(NOT_ONE)? = u32::from_le_bytes(value.ok_or(NOT_ONE)?);
        }
    }
    Ok(Parts { start, head: head.ok_or(NOT_ONE)?, area, here })
}

/// This version's save as the PC's save of `slot`. `like`: any PC save of the player, for what only the PC has; its
/// scrambling is used too. `leave_out`: DLC that `like` was not played with is taken out, for a PC without it, where the
/// game would not load the save. That loses personas, so it is the player's choice.
pub fn export(data: &[u8], like: &[u8], slot: u32, leave_out: bool) -> Result<(Vec<u8>, Left)> {
    let (mut from, pc) = (take_apart(data, slot)?, take_apart(like, slot)?);
    if !from.here {
        return Err("it is a save of the PC version already".into());
    }
    if pc.here || like.starts_with(b"GVAS") {
        return Err("the save it is made after is not one of the PC's".into());
    }
    if from.start != pc.start {
        return Err("the two versions of the game are not of the same age".into());
    }
    let mut out = from.start;
    out.extend(from.head);
    let left = if leave_out { without_dlc(&mut from.area, &pc.area)? } else { Left::default() };
    for (i, w) in export_area(&from.area, &pc.area)?.iter().enumerate().filter(|(_, w)| **w != 0) {
        push_text(&mut out, AREA);
        push_text(&mut out, "UInt32Property");
        for v in [4, i as u32] {
            out.extend(v.to_le_bytes());
        }
        out.push(0);
        out.extend(w.to_le_bytes());
    }
    push_text(&mut out, "None");
    out.extend(0u32.to_le_bytes());
    let key: Vec<u8> = like.iter().zip(game::PC_SAVE_START).map(|(d, s)| d ^ swap(*s)).collect();
    Ok((scramble(&out, &key), left))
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
