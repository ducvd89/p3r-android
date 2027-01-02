//! The game's own data out of its IoStore containers: which container holds an asset, and the tagged properties
//! of a cooked one (no class layout is needed for them).

use crate::input::dump::Game;
use crate::input::reader::Reader;
use crate::input::src::Tree;
use crate::input::toc::Toc;
use crate::input::{Error, Result};
use crate::nup;
use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;

const PAKS: &str = "xrd777/Content/Paks";
const DEPTH_MAX: u32 = 32;

#[derive(Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f32),
    Text(String),
    Struct(Vec<(String, Value)>),
    Array(Vec<Value>),
    /// A kind the table does not use.
    Other,
}

/// The last property of this name (a repeated one replaces the earlier).
pub fn get<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    match row {
        Value::Struct(p) => p.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v),
        _ => None,
    }
}

pub fn int(row: &Value, name: &str, default: i64) -> Result<i64> {
    match get(row, name) {
        None => Ok(default),
        Some(Value::Int(v)) => Ok(*v),
        Some(_) => Err(Error(format!("game data: {name} is not a whole number"))),
    }
}

/// A cooked package's name map, and where its export data starts.
fn package_names(d: &[u8]) -> Result<(Vec<String>, usize)> {
    let what = "game data: a package";
    let mut r = Reader::new(d, 16, what);
    let mut s = [0u32; 12];
    for v in &mut s {
        *v = r.u32()?;
    }
    let (start, size) = (s[2] as usize, s[3] as usize);
    let end = start.saturating_add(size);
    let mut names = Vec::new();
    let mut r = Reader::new(d, start, what);
    while r.pos < end {
        let [a, b] = r.array::<2>()?;
        let n = usize::from(a & 0x7f) << 8 | usize::from(b);
        names.push(if a & 0x80 != 0 {
            let units: Vec<u16> = r.take(2 * n)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16(&units).map_err(|_| Error(format!("{what}: a name is not UTF-16")))?
        } else {
            r.take(n)?.iter().map(|&c| char::from(c)).collect()
        });
    }
    Ok((names, (s[9] as usize).saturating_add(s[10] as usize)))
}

struct Props<'a> {
    r: Reader<'a>,
    names: &'a [String],
    /// Values still allowed: a damaged count cannot make more of them than the data could hold.
    budget: usize,
}

impl Props<'_> {
    fn name(&mut self) -> Result<String> {
        let (i, n) = (self.r.u32()? as usize, self.r.u32()?);
        let base = self.names.get(i).ok_or_else(|| Error(format!("game data: name index {i} past the name map ({})", self.names.len())))?;
        Ok(if n == 0 { base.clone() } else { format!("{base}_{}", n - 1) })
    }

    fn spend(&mut self) -> Result<()> {
        self.budget = self.budget.checked_sub(1).ok_or_else(|| Error("game data: more values than the package can hold".into()))?;
        Ok(())
    }

    fn value(&mut self, kind: &str, size: usize, extra: &str, depth: u32) -> Result<Value> {
        self.spend()?;
        if depth > DEPTH_MAX {
            return Err("game data: properties nested too deeply".into());
        }
        Ok(match kind {
            "Int8Property" => Value::Int(i64::from(self.r.u8()? as i8)),
            "UInt16Property" => Value::Int(i64::from(self.r.u16()?)),
            "Int16Property" => Value::Int(i64::from(self.r.u16()? as i16)),
            "IntProperty" => Value::Int(i64::from(self.r.i32()?)),
            "UInt32Property" => Value::Int(i64::from(self.r.u32()?)),
            "Int64Property" | "UInt64Property" => Value::Int(self.r.u64()? as i64),
            "FloatProperty" => Value::Float(f32::from_bits(self.r.u32()?)),
            "DoubleProperty" => {
                self.r.skip(8)?;
                Value::Other
            }
            "ByteProperty" if extra != "None" => Value::Text(self.name()?),
            "ByteProperty" => Value::Int(i64::from(self.r.u8()?)),
            "StrProperty" => Value::Text(self.string()?),
            "NameProperty" => Value::Text(self.name()?),
            // FText: flags, history type; 0 is namespace, key and source, -1 a culture invariant string or nothing
            "TextProperty" => {
                self.r.skip(4)?;
                match self.r.u8()? as i8 {
                    0 => {
                        self.string()?;
                        self.string()?;
                        Value::Text(self.string()?)
                    }
                    -1 => Value::Text(if self.r.u32()? != 0 { self.string()? } else { String::new() }),
                    _ => Value::Other,
                }
            }
            "StructProperty" => self.props(depth + 1)?,
            "ArrayProperty" => {
                let n = self.r.count(0)?;
                let mut out = Vec::new();
                if extra == "StructProperty" {
                    // one inner tag for the whole array: name, type, size, index, struct name, GUID, has-GUID
                    self.name()?;
                    self.name()?;
                    self.r.skip(8)?;
                    self.name()?;
                    self.r.skip(17)?;
                    for _ in 0..n {
                        self.spend()?;
                        out.push(self.props(depth + 1)?);
                    }
                } else {
                    for _ in 0..n {
                        out.push(self.value(extra, 0, "None", depth + 1)?);
                    }
                }
                Value::Array(out)
            }
            _ => {
                self.r.skip(size)?;
                Value::Other
            }
        })
    }

    /// A map from a number to a struct: its structs, in the file's order.
    fn map(&mut self, depth: u32) -> Result<Value> {
        self.r.skip(4)?;
        let n = self.r.count(0)?;
        let mut out = Vec::new();
        for _ in 0..n {
            self.spend()?;
            self.r.skip(4)?;
            out.push(self.props(depth + 1)?);
        }
        Ok(Value::Array(out))
    }

    fn string(&mut self) -> Result<String> {
        Ok(self.r.fstr()?.trim_end_matches('\0').to_string())
    }

    fn props(&mut self, depth: u32) -> Result<Value> {
        let mut out = Vec::new();
        loop {
            let name = self.name()?;
            if name == "None" {
                return Ok(Value::Struct(out));
            }
            let kind = self.name()?;
            let (size, index) = (self.r.i32()?, self.r.i32()?);
            let size = usize::try_from(size).map_err(|_| Error("game data: a property of a negative size".into()))?;
            let mut extra = String::from("None");
            let mut flag = 0;
            let mut map = None;
            match kind.as_str() {
                "StructProperty" => {
                    self.name()?;
                    self.r.skip(16)?;
                }
                "ByteProperty" | "EnumProperty" | "ArrayProperty" | "SetProperty" => extra = self.name()?,
                "MapProperty" => map = Some((self.name()?, self.name()?)),
                "BoolProperty" => flag = self.r.u8()?,
                _ => {}
            }
            if self.r.u8()? != 0 {
                self.r.skip(16)?;
            }
            let at = self.r.pos;
            let value = if kind == "BoolProperty" {
                Value::Int(i64::from(flag))
            } else {
                let v = match &map {
                    Some((k, v)) if matches!(k.as_str(), "IntProperty" | "UInt32Property") && v == "StructProperty" => self.map(depth)?,
                    _ => self.value(&kind, size, &extra, depth)?,
                };
                self.r.pos = at.checked_add(size).ok_or_else(|| Error("game data: a property too large".into()))?;
                v
            };
            out.push((if index == 0 { name } else { format!("{name}[{index}]") }, value));
        }
    }
}

/// A cooked asset's own properties.
pub fn properties(d: &[u8]) -> Result<Value> {
    let (names, at) = package_names(d)?;
    Props { r: Reader::new(d, at, "game data: an asset"), names: &names, budget: d.len() }.props(0)
}

/// A DataTable's rows by their names.
pub fn table_rows(d: &[u8]) -> Result<Vec<(String, Value)>> {
    let (names, at) = package_names(d)?;
    let mut p = Props { r: Reader::new(d, at, "game data: a table"), names: &names, budget: d.len() };
    p.props(0)?;
    p.r.skip(4)?;
    let n = p.r.count(8)?;
    (0..n).map(|_| Ok((p.name()?, p.props(0)?))).collect()
}

/// A `Dat*DataAsset`'s Data array, one struct per id.
pub fn data_rows(d: &[u8]) -> Result<Vec<Value>> {
    let Value::Struct(mut all) = properties(d)? else { return Ok(Vec::new()) };
    let Some(i) = all.iter().rposition(|(n, _)| n == "Data") else { return Ok(Vec::new()) };
    match all.swap_remove(i).1 {
        Value::Array(rows) => Ok(rows),
        _ => Ok(Vec::new()),
    }
}

/// The package the pack's RomFS came from (`pack.tsv`'s `romfs <file>:<package>/romfs` row).
fn romfs_selector(pack_tsv: &str) -> Result<String> {
    for line in pack_tsv.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() >= 2
            && f[0] == "romfs"
            && f[1].ends_with("/romfs")
            && let Some((_, selector)) = nup::split_spec(f[1].as_bytes())
        {
            return Ok(String::from_utf8_lossy(selector).into_owned());
        }
    }
    Err("game data: the pack has no romfs row in the game file".into())
}

/// A container's place in the mount stack: the game's own first, then the numbered patches.
fn mount_order(name: &str) -> (u8, u64, String) {
    let lower = name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix("_p.utoc") else { return (0, 0, name.to_string()) };
    let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let number = &stem[stem.len() - digits..];
    let n = if digits > 0 && stem[..stem.len() - digits].ends_with('_') { number.parse().unwrap_or(u64::MAX) } else { 0 };
    (1, n, name.to_string())
}

/// Opens the game file a pack was made from. `game_file` is the `.nup`.
pub fn open_game(pack: &Path, game_file: &str) -> Result<Game> {
    let tsv = std::fs::read_to_string(pack.join("pack.tsv")).map_err(|e| Error(format!("game data: cannot read pack.tsv: {e}")))?;
    Game::open(format!("{game_file}:{}", romfs_selector(&tsv)?).as_bytes())
}

/// Every container's files, and those `want` gave a key: a later container's copy wins, as in the engine.
pub struct Found<K> {
    tocs: Vec<Toc>,
    at: HashMap<K, (usize, u32)>,
}

impl<K: Hash + Eq> Found<K> {
    /// `want` sees each path in lower case (the folders are spelled in both).
    pub fn new(game: &Game, want: impl Fn(&str) -> Option<K>) -> Result<Found<K>> {
        let romfs = game.romfs()?;
        let mut utocs: Vec<String> = romfs.list(PAKS)?.into_iter().filter(|(n, dir)| !dir && n.ends_with(".utoc")).map(|(n, _)| n).collect();
        utocs.sort_by_key(|n| mount_order(n));
        let mut keys = game.keys();
        let mut key = None;
        let mut found = Found { tocs: Vec::new(), at: HashMap::new() };
        for name in &utocs {
            crate::report::checkpoint()?;
            let stem = &name[..name.len() - 5];
            let pak = format!("{PAKS}/{stem}.pak");
            if key.is_none() && romfs.exists(&pak) {
                key = keys.for_pak(&romfs.open(&pak)?, &pak)?;
            }
            let toc = Toc::open(&romfs, &format!("{PAKS}/{name}"), key.as_ref())?;
            for (chunk, path) in toc.names()? {
                if let Some(k) = want(&path.to_lowercase()) {
                    found.at.insert(k, (found.tocs.len(), chunk));
                }
            }
            found.tocs.push(toc);
        }
        Ok(found)
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.at.keys()
    }

    /// The chunk an asset is in, which names its package.
    pub fn chunk(&self, k: &K) -> Option<&[u8; 12]> {
        self.at.get(k).and_then(|&(t, chunk)| self.tocs[t].chunk_id(chunk as usize))
    }

    pub fn read(&self, k: &K) -> Result<Option<Vec<u8>>> {
        self.at.get(k).map(|&(t, chunk)| self.tocs[t].read(chunk as usize)).transpose()
    }
}

/// Writes a file under a temporary name, then renames it.
pub fn write_whole(out: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// Made-up assets for the tests of what reads them.
#[cfg(test)]
pub mod testing {
    /// A made-up asset with tagged properties.
    pub struct Asset {
        names: Vec<String>,
        data: Vec<u8>,
    }

    impl Asset {
        pub fn new() -> Asset {
            Asset { names: vec!["None".into()], data: Vec::new() }
        }

        pub fn name(&mut self, s: &str) -> [u8; 8] {
            let i = self.names.iter().position(|n| n == s).unwrap_or_else(|| {
                self.names.push(s.into());
                self.names.len() - 1
            });
            let mut b = [0; 8];
            b[..4].copy_from_slice(&(i as u32).to_le_bytes());
            b
        }

        pub fn tag(&mut self, out: &mut Vec<u8>, name: &str, kind: &str, index: i32, extra: &[u8], value: &[u8]) {
            out.extend(self.name(name));
            out.extend(self.name(kind));
            out.extend((value.len() as i32).to_le_bytes());
            out.extend(index.to_le_bytes());
            out.extend(extra);
            out.push(0);
            out.extend(value);
        }

        /// The Data array of these rows' property lists.
        pub fn package(mut self, rows: &[Vec<u8>]) -> Vec<u8> {
            let none = self.name("None");
            let inner = self.name("StructProperty");
            let data = self.name("Data");
            let mut value = (rows.len() as i32).to_le_bytes().to_vec();
            value.extend(data);
            value.extend(inner);
            value.extend([0; 8]);
            value.extend(data);
            value.extend([0; 17]);
            for r in rows {
                value.extend(r);
                value.extend(none);
            }
            let mut body = Vec::new();
            self.tag(&mut body, "Data", "ArrayProperty", 0, &inner, &value);
            body.extend(none);
            self.data = body;
            let mut map = Vec::new();
            for n in &self.names {
                if n.is_ascii() {
                    map.extend([0, n.len() as u8]);
                    map.extend(n.as_bytes());
                } else {
                    map.extend([0x80, n.encode_utf16().count() as u8]);
                    map.extend(n.encode_utf16().flat_map(u16::to_le_bytes));
                }
            }
            let mut d = vec![0u8; 64];
            for (at, v) in [(2usize, 64), (3, map.len()), (9, 64 + map.len()), (10, 0)] {
                d[16 + 4 * at..20 + 4 * at].copy_from_slice(&(v as u32).to_le_bytes());
            }
            d.extend(map);
            d.extend(&self.data);
            d
        }
    }

    pub fn fstring(s: &str) -> Vec<u8> {
        let mut b = (s.len() as i32 + 1).to_le_bytes().to_vec();
        b.extend(s.as_bytes());
        b.push(0);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_order_and_the_romfs_row() {
        let mut names = ["b_1_P.utoc", "z.utoc", "a_P.utoc", "c_10_P.utoc", "a.utoc", "d_2_p.utoc"];
        names.sort_by_key(|n| mount_order(n));
        assert_eq!(names, ["a.utoc", "z.utoc", "a_P.utoc", "b_1_P.utoc", "d_2_p.utoc", "c_10_P.utoc"]);
        assert_eq!(romfs_selector("x\ty\nromfs\t/g/a.nup:update/5/romfs\n").unwrap(), "update/5");
        assert!(romfs_selector("romfs\t/folder/romfs\n").is_err());
        assert!(romfs_selector("").is_err());
    }
}
