//! Where each shader lies: a row of `shader_map.tsv` names a package in a pak or an IoStore container and
//! the offset of the record in it. Only those packages are opened.

use super::record;
use super::{Shader, Stage};
use crate::input::dump::{Folder, Game, Keys};
use crate::input::pak::Pak;
use crate::input::src::Tree;
use crate::input::toc::Toc;
use crate::input::{Error, Result};
use crate::profile::Profile;
use crate::report;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// A row of the map.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The split's package file (`ps_other.bin`) and the shader's number in it.
    pub package: String,
    pub index: u32,
    pub stage: Stage,
    pub key: String,
    /// `/<container>#<member>#UE<offset in hex>`.
    pub source: String,
}

/// The rows in the file's order (which keeps the shaders of one member together); the first of a key.
pub fn map_rows(text: &str) -> Result<Vec<Row>> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for line in text.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() <= 4 || !c[0].ends_with(".bin") || !seen.insert(c[3]) {
            continue;
        }
        let bad = || Error(format!("shader_map.tsv: a bad row: {line}"));
        rows.push(Row {
            package: c[0].to_string(),
            index: c[1].parse().map_err(|_| bad())?,
            stage: Stage::from_name(c[2]).ok_or_else(bad)?,
            key: c[3].to_string(),
            source: c[4].to_string(),
        });
    }
    Ok(rows)
}

pub fn load_map(folder: &Path) -> Result<Vec<Row>> {
    let file = folder.join("shader_map.tsv");
    map_rows(&std::fs::read_to_string(&file).map_err(|e| Error(format!("cannot read {}: {e}", file.display())))?)
}

/// (container, member, offset)
fn place(source: &str) -> Option<(&str, &str, usize)> {
    let (file, rest) = source.strip_prefix('/')?.split_once('#')?;
    let (member, offset) = rest.rsplit_once("#UE")?;
    Some((file, member, usize::from_str_radix(offset, 16).ok()?))
}

/// A member's path as the map writes it: joined to the mount point, without the leading "../".
fn label(mount: &str, name: &str) -> String {
    let full = format!("{mount}{name}");
    let mut parts: Vec<&str> = Vec::new();
    for c in full.split('/') {
        match c {
            "" | "." => {}
            ".." if parts.last().is_some_and(|&p| p != "..") => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    let first = parts.iter().position(|&p| p != "..").unwrap_or(parts.len());
    parts[first..].join("/")
}

enum Container {
    Pak(Pak, HashMap<String, String>),
    Toc(Toc, HashMap<String, usize>),
}

impl Container {
    fn open(romfs: &Folder, keys: &mut Keys, file: &str) -> Result<Container> {
        if file.ends_with(".pak") {
            let src = romfs.open(file)?;
            let key = keys.for_pak(&src, file)?;
            let pak = Pak::open(src, key.as_ref(), file)?;
            let names = pak.members().map(|m| (label(&pak.mount, m), m.to_string())).collect();
            return Ok(Container::Pak(pak, names));
        }
        // an encrypted container takes the key that opens the pak beside it
        let beside = format!("{}.pak", file.strip_suffix(".utoc").ok_or_else(|| Error(format!("{file}: not a pak or a container")))?);
        let mut key = None;
        if romfs.exists(&beside) {
            key = keys.for_pak(&romfs.open(&beside)?, &beside)?;
        }
        let toc = Toc::open(romfs, file, key.or_else(|| keys.any()).as_ref())?;
        // only the packages' export chunks: type 2 before TOC version 4, 1 after
        let exports = if toc.version >= 4 { 1 } else { 2 };
        let names = toc.names()?.into_iter().filter(|&(i, _)| toc.chunk_id(i as usize).is_some_and(|c| c[11] == exports)).map(|(i, p)| (p, i as usize)).collect();
        Ok(Container::Toc(toc, names))
    }

    fn read(&self, member: &str) -> Result<Vec<u8>> {
        let missing = || Error(format!("{member} is not in its container"));
        match self {
            Container::Pak(pak, names) => pak.read(names.get(member).ok_or_else(missing)?),
            Container::Toc(toc, names) => toc.read(*names.get(member).ok_or_else(missing)?),
        }
    }
}

/// The shader of a row, out of the bytes of its member.
fn extract(data: &[u8], offset: usize, row: &Row) -> Result<Shader> {
    let bytes = record::decode(data, offset)?;
    let r = record::parse(&bytes)?;
    record::check(r.ctl, r.code)?;
    if r.stage != row.stage {
        return Err(Error(format!("a {} shader, the map says {}", r.stage.short(), row.stage.short())));
    }
    let key = record::key(r.ctl, r.code)?;
    if key != row.key {
        return Err(Error(format!("its key is {key}")));
    }
    Ok(Shader { key, stage: r.stage, ctl: r.ctl.to_vec(), code: r.code.to_vec() })
}

/// Reads the shaders of `rows` and hands each to `sink`, in the rows' order. One member is held at a time,
/// so rows of one member must lie together for it to be read once. A shader that cannot be read is handed
/// over as the reason; `sink` decides whether the reading goes on.
pub fn load_each_row<'r>(game: &Game, rows: impl IntoIterator<Item = &'r Row>, mut sink: impl FnMut(&Row, Result<Shader>) -> Result<()>) -> Result<()> {
    let romfs = game.romfs()?;
    let mut keys = game.keys();
    let mut containers: HashMap<String, Container> = HashMap::new();
    let mut held: (String, String, Vec<u8>) = Default::default();
    for row in rows {
        report::checkpoint()?;
        let shader = (|| {
            let (file, member, offset) = place(&row.source).ok_or_else(|| Error("a place of an unknown form".into()))?;
            if held.0 != file || held.1 != member {
                if !containers.contains_key(file) {
                    containers.insert(file.to_string(), Container::open(&romfs, &mut keys, file)?);
                }
                held = (file.to_string(), member.to_string(), containers[file].read(member)?);
            }
            extract(&held.2, offset, row)
        })();
        sink(row, shader.map_err(|e: Error| Error(format!("shader {} ({}): {e}", row.key, row.source))))?;
    }
    Ok(())
}

/// `load_each_row` where the first shader that cannot be read ends the reading.
pub fn load_each<'r>(game: &Game, rows: impl IntoIterator<Item = &'r Row>, mut sink: impl FnMut(&Row, Shader) -> Result<()>) -> Result<()> {
    load_each_row(game, rows, |row, shader| sink(row, shader?))
}

/// The shaders of `keys`, in that order. A key the map lacks is an error.
pub fn load<K: AsRef<str>>(game: &Game, profile: &Profile, keys: &[K]) -> Result<Vec<Shader>> {
    let rows = load_map(&profile.folder)?;
    let wanted: BTreeSet<&str> = keys.iter().map(AsRef::as_ref).collect();
    let picked: Vec<&Row> = rows.iter().filter(|r| wanted.contains(r.key.as_str())).collect();
    let mut found = HashMap::new();
    load_each(game, picked, |row, s| {
        found.insert(row.key.clone(), s);
        Ok(())
    })?;
    keys.iter().map(|k| found.get(k.as_ref()).cloned().ok_or_else(|| Error(format!("shader {} is not in shader_map.tsv", k.as_ref())))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_rows_places_and_labels() {
        let map = "# c\npackage\tindex\tstage\tkey\tsource\nps_other.bin\t0\tpixel\taa\t/d/a.pak#E/b.bin#UE1f\nps_other.bin\t1\tpixel\taa\t/d/x.pak#c#UE0\n";
        let rows = map_rows(map).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(place(&rows[0].source), Some(("d/a.pak", "E/b.bin", 0x1f)));
        assert_eq!(place("main#UE0"), None);
        assert!(map_rows("ps_other.bin\tx\tpixel\taa\t/a#b#UE0").is_err());
        assert_eq!(label("../../../", "Engine/./a.bin"), "Engine/a.bin");
        assert_eq!(label("../../../Game/", "Content//x/../y"), "Game/Content/y");
    }
}
