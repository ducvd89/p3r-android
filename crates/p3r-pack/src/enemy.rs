//! The enemy table for the battle panel, made from the player's own game file: three of the game's data
//! assets (cooked with tagged properties, so no class layout is needed) out of its IoStore containers.

use crate::input::dump::Game;
use crate::input::reader::Reader;
use crate::input::src::Tree;
use crate::input::toc::Toc;
use crate::input::{Error, Result};
use crate::nup;
use std::io::Write;
use std::path::Path;

/// Elements of attr[0..9], in order: Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light, Dark.
const ELEMENTS: usize = 10;
/// The host's fight signals in `main`'s data, by build.
const SIGNALS: [(&str, &str, &str); 2] = [("d6c415c3d1ff7149", "seq", "main+0x855c1b4"), ("d6c415c3d1ff7149", "core", "main+0x794d8e0")];
/// The folders of the translated names, and "ja", the game's own text beside them.
const LANGS: [&str; 13] = ["en", "ja", "de", "es", "fr", "it", "pl", "pt", "ru", "tr", "ko", "zh-Hans", "zh-Hant"];
const PAKS: &str = "xrd777/Content/Paks";
const DEPTH_MAX: u32 = 32;

/// One affinity word as a letter: the drain, repel and null flags first, then weak and resist.
fn letter(v: i64) -> char {
    let f = v >> 8;
    if f & 0x04 != 0 {
        'D'
    } else if f & 0x02 != 0 {
        'P'
    } else if f & 0x21 != 0 {
        'N'
    } else if f & 0x08 != 0 {
        'W'
    } else if f & 0x10 != 0 {
        'R'
    } else {
        '-'
    }
}

#[derive(Debug, PartialEq)]
enum Value {
    Int(i64),
    Text(String),
    Struct(Vec<(String, Value)>),
    Array(Vec<Value>),
    /// A kind the table does not use.
    Other,
}

/// The last property of this name (a repeated one replaces the earlier).
fn get<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    match row {
        Value::Struct(p) => p.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v),
        _ => None,
    }
}

fn int(row: &Value, name: &str, default: i64) -> Result<i64> {
    match get(row, name) {
        None => Ok(default),
        Some(Value::Int(v)) => Ok(*v),
        Some(_) => Err(Error(format!("enemy table: {name} is not a whole number"))),
    }
}

/// A cooked package's name map, and where its export data starts.
fn package_names(d: &[u8]) -> Result<(Vec<String>, usize)> {
    let what = "enemy table: a package";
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
        let base = self.names.get(i).ok_or_else(|| Error(format!("enemy table: name index {i} past the name map ({})", self.names.len())))?;
        Ok(if n == 0 { base.clone() } else { format!("{base}_{}", n - 1) })
    }

    fn spend(&mut self) -> Result<()> {
        self.budget = self.budget.checked_sub(1).ok_or_else(|| Error("enemy table: more values than the package can hold".into()))?;
        Ok(())
    }

    fn value(&mut self, kind: &str, size: usize, extra: &str, depth: u32) -> Result<Value> {
        self.spend()?;
        if depth > DEPTH_MAX {
            return Err("enemy table: properties nested too deeply".into());
        }
        Ok(match kind {
            "Int8Property" => Value::Int(i64::from(self.r.u8()? as i8)),
            "UInt16Property" => Value::Int(i64::from(self.r.u16()?)),
            "Int16Property" => Value::Int(i64::from(self.r.u16()? as i16)),
            "IntProperty" => Value::Int(i64::from(self.r.i32()?)),
            "UInt32Property" => Value::Int(i64::from(self.r.u32()?)),
            "Int64Property" | "UInt64Property" => Value::Int(self.r.u64()? as i64),
            "FloatProperty" => {
                self.r.skip(4)?;
                Value::Other
            }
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
            let size = usize::try_from(size).map_err(|_| Error("enemy table: a property of a negative size".into()))?;
            let mut extra = String::from("None");
            let mut flag = 0;
            match kind.as_str() {
                "StructProperty" => {
                    self.name()?;
                    self.r.skip(16)?;
                }
                "ByteProperty" | "EnumProperty" | "ArrayProperty" | "SetProperty" => extra = self.name()?,
                "MapProperty" => {
                    self.name()?;
                    self.name()?;
                }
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
                let v = self.value(&kind, size, &extra, depth)?;
                self.r.pos = at.checked_add(size).ok_or_else(|| Error("enemy table: a property too large".into()))?;
                v
            };
            out.push((if index == 0 { name } else { format!("{name}[{index}]") }, value));
        }
    }
}

/// A `Dat*DataAsset`'s Data array, one struct per id.
fn data_rows(d: &[u8]) -> Result<Vec<Value>> {
    let (names, at) = package_names(d)?;
    let mut p = Props { r: Reader::new(d, at, "enemy table: an asset"), names: &names, budget: d.len() };
    let Value::Struct(mut all) = p.props(0)? else { return Ok(Vec::new()) };
    let Some(i) = all.iter().rposition(|(n, _)| n == "Data") else { return Ok(Vec::new()) };
    match all.swap_remove(i).1 {
        Value::Array(rows) => Ok(rows),
        _ => Ok(Vec::new()),
    }
}

#[derive(Debug, PartialEq)]
struct Enemy {
    id: usize,
    level: i64,
    max_hp: i64,
    name: String,
    letters: String,
}

/// Each id with a name.
fn table(enemy: &[Value], affinity: &[Value], names: &[Value]) -> Result<Vec<Enemy>> {
    let mut out = Vec::new();
    for (id, n) in names.iter().enumerate() {
        let name = match get(n, "Name") {
            Some(Value::Text(s)) => s.trim(),
            _ => "",
        };
        if name.is_empty() {
            continue;
        }
        let (Some(e), Some(a)) = (enemy.get(id), affinity.get(id)) else { continue };
        let letters = (0..ELEMENTS)
            .map(|k| int(a, &if k == 0 { "attr".to_string() } else { format!("attr[{k}]") }, 0x14).map(letter))
            .collect::<Result<String>>()?;
        out.push(Enemy { id, level: int(e, "level", 0)?, max_hp: int(e, "maxhp", 0)?, name: name.replace(['\t', '\n'], " "), letters });
    }
    Ok(out)
}

fn text(lang: &str, rows: &[Enemy]) -> String {
    let mut out = format!("# enemies v1 {lang}\n");
    for (build, name, place) in SIGNALS {
        out.push_str(&format!("# signal {build} {name} {place}\n"));
    }
    for r in rows {
        out.push_str(&format!("{}\t{}\t{}\t{}\t{}\n", r.id, r.level, r.max_hp, r.name, r.letters));
    }
    out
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
    Err("enemy table: the pack has no romfs row in the game file".into())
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

/// The bytes of the three assets; a later container's copy wins, as in the engine.
fn read_assets(game: &Game, lang: &str) -> Result<[Vec<u8>; 3]> {
    let want = [
        "xrd777/Battle/Tables/DatEnemyDataAsset.uasset".to_string(),
        "xrd777/Battle/Tables/DatEnemyAffinityDataAsset.uasset".to_string(),
        match lang {
            "ja" => "Content/xrd777/Blueprints/common/Names/DatEnemyNameDataAsset.uasset".to_string(),
            _ => format!("L10N/{lang}/xrd777/Blueprints/common/Names/DatEnemyNameDataAsset.uasset"),
        },
    ];
    // the L10N folders spell it Xrd777: paths are compared without case
    let suffixes = want.clone().map(|w| format!("/{w}").to_lowercase());
    let romfs = game.romfs()?;
    let mut utocs: Vec<String> = romfs.list(PAKS)?.into_iter().filter(|(n, dir)| !dir && n.ends_with(".utoc")).map(|(n, _)| n).collect();
    utocs.sort_by_key(|n| mount_order(n));
    let mut keys = game.keys();
    let mut key = None;
    let mut tocs = Vec::new();
    let mut found: [Option<(usize, u32)>; 3] = [None; 3];
    for name in &utocs {
        crate::report::checkpoint()?;
        let stem = &name[..name.len() - 5];
        let pak = format!("{PAKS}/{stem}.pak");
        if key.is_none() && romfs.exists(&pak) {
            key = keys.for_pak(&romfs.open(&pak)?, &pak)?;
        }
        let toc = Toc::open(&romfs, &format!("{PAKS}/{name}"), key.as_ref())?;
        for (chunk, path) in toc.names()? {
            let path = path.to_lowercase();
            for (slot, suffix) in found.iter_mut().zip(&suffixes) {
                if path.ends_with(suffix) {
                    *slot = Some((tocs.len(), chunk));
                }
            }
        }
        tocs.push(toc);
    }
    let missing: Vec<&str> = want.iter().zip(&found).filter(|(_, f)| f.is_none()).map(|(w, _)| w.as_str()).collect();
    if !missing.is_empty() {
        return Err(Error(format!("enemy table: not in the game file: {}", missing.join(", "))));
    }
    let mut out: [Vec<u8>; 3] = Default::default();
    for (bytes, (t, chunk)) in out.iter_mut().zip(found.into_iter().flatten()) {
        *bytes = tocs[t].read(chunk as usize)?;
    }
    Ok(out)
}

/// Writes `<pack>/enemies.tsv` (a temporary name, then a rename) and returns the number of enemies.
/// `game_file` is the `.nup`; an unknown language is English.
pub fn make(pack: &Path, game_file: &str, language: &str) -> Result<usize> {
    let lang = if LANGS.contains(&language) { language } else { "en" };
    let tsv = std::fs::read_to_string(pack.join("pack.tsv")).map_err(|e| Error(format!("enemy table: cannot read pack.tsv: {e}")))?;
    let game = Game::open(format!("{game_file}:{}", romfs_selector(&tsv)?).as_bytes())?;
    let [enemy, affinity, names] = read_assets(&game, lang)?;
    let rows = table(&data_rows(&enemy)?, &data_rows(&affinity)?, &data_rows(&names)?)?;
    if rows.is_empty() {
        return Err("enemy table: no named enemies read".into());
    }
    let out = pack.join("enemies.tsv");
    let tmp = pack.join("enemies.tsv.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text(lang, &rows).as_bytes())?;
    drop(f);
    std::fs::rename(&tmp, &out)?;
    crate::report::line(&format!("enemy table: {} enemies → {}", rows.len(), out.display()));
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up asset with tagged properties.
    struct Asset {
        names: Vec<String>,
        data: Vec<u8>,
    }

    impl Asset {
        fn new() -> Asset {
            Asset { names: vec!["None".into()], data: Vec::new() }
        }

        fn name(&mut self, s: &str) -> [u8; 8] {
            let i = self.names.iter().position(|n| n == s).unwrap_or_else(|| {
                self.names.push(s.into());
                self.names.len() - 1
            });
            let mut b = [0; 8];
            b[..4].copy_from_slice(&(i as u32).to_le_bytes());
            b
        }

        fn tag(&mut self, out: &mut Vec<u8>, name: &str, kind: &str, index: i32, extra: &[u8], value: &[u8]) {
            out.extend(self.name(name));
            out.extend(self.name(kind));
            out.extend((value.len() as i32).to_le_bytes());
            out.extend(index.to_le_bytes());
            out.extend(extra);
            out.push(0);
            out.extend(value);
        }

        /// The Data array of these rows' property lists.
        fn package(mut self, rows: &[Vec<u8>]) -> Vec<u8> {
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

    fn fstring(s: &str) -> Vec<u8> {
        let mut b = (s.len() as i32 + 1).to_le_bytes().to_vec();
        b.extend(s.as_bytes());
        b.push(0);
        b
    }

    fn assets() -> [Vec<u8>; 3] {
        let mut e = Asset::new();
        let mut row = Vec::new();
        e.tag(&mut row, "level", "IntProperty", 0, &[], &16i32.to_le_bytes());
        e.tag(&mut row, "maxhp", "IntProperty", 0, &[], &214i32.to_le_bytes());
        e.tag(&mut row, "odd", "MapProperty", 0, &[0; 16], &[1, 2, 3]);
        let enemy = e.package(&[Vec::new(), row]);
        let mut a = Asset::new();
        let mut row = Vec::new();
        for (k, v) in [(0, 0x0800u16), (1, 0x1000), (3, 0x0400), (9, 0x8800)] {
            a.tag(&mut row, "attr", "UInt16Property", k, &[], &v.to_le_bytes());
        }
        let affinity = a.package(&[Vec::new(), row]);
        let mut n = Asset::new();
        let mut row = Vec::new();
        let mut value = vec![0; 4];
        value.push(0);
        value.extend([fstring("ns"), fstring("key"), fstring(" Made\tUp ")].concat());
        n.tag(&mut row, "Name", "TextProperty", 0, &[], &value);
        let mut blank = Vec::new();
        n.tag(&mut blank, "Name", "TextProperty", 0, &[], &[0, 0, 0, 0, 0xff, 0, 0, 0, 0]);
        let names = n.package(&[blank, row]);
        [enemy, affinity, names]
    }

    #[test]
    fn made_up_assets_give_the_row() {
        let [e, a, n] = assets();
        let rows = table(&data_rows(&e).unwrap(), &data_rows(&a).unwrap(), &data_rows(&n).unwrap()).unwrap();
        assert_eq!(rows, [Enemy { id: 1, level: 16, max_hp: 214, name: "Made Up".into(), letters: "WR-D-----W".into() }]);
        let out = text("en", &rows);
        assert!(out.starts_with("# enemies v1 en\n# signal d6c415c3d1ff7149 seq main+0x855c1b4\n"));
        assert!(out.ends_with("\n1\t16\t214\tMade Up\tWR-D-----W\n"));
    }

    #[test]
    fn damaged_assets_are_errors_and_never_a_panic() {
        for good in assets() {
            for n in 0..good.len() {
                assert!(data_rows(&good[..n]).map_or(true, |r| r.is_empty()), "{n}");
            }
            for at in 0..good.len() {
                for v in [0xffu8, 0x7f] {
                    let mut b = good.clone();
                    b[at] = v;
                    let _ = data_rows(&b);
                }
            }
        }
    }

    #[test]
    fn affinity_flags_in_their_order() {
        for (v, l) in [(0x14, '-'), (0x0814, 'W'), (0x1000, 'R'), (0x2000, 'N'), (0x0100, 'N'), (0x0200, 'P'), (0x0400, 'D'), (0x0c00, 'D'), (0x8800, 'W')] {
            assert_eq!(letter(v), l, "{v:#x}");
        }
    }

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
