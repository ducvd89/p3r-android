//! What a `.nup` holds: the title, its versions and DLC, the ExeFS modules, the RomFS of the version in use
//! and the pak key.

use super::keys::{self, Key};
use super::nso::{self, Module};
use super::pak;
use super::reader::Reader;
use super::src::{Src, Tree};
use super::zstd::Zstd;
use super::{Error, Result};
use crate::nup::{self, Image, Limits, Node, PackageInfo, Source, Tree as Part};
use std::collections::BTreeMap;
use std::sync::Arc;

const BASE: u8 = 0;
const UPDATE: u8 = 1;
const ADDON: u8 = 2;
/// A title ID without its platform byte.
const TITLE_NUMBER: u64 = 0x00ff_ffff_ffff_ffff;
const MODULE_MAX: u64 = 1 << 30;

fn selector(kind: u8, version: u32) -> String {
    if kind == UPDATE { format!("update/{version}") } else { "base".into() }
}

/// An add-on's index for the game whose program ID is `app`: related without the platform byte and the
/// program index.
fn dlc_index(title: u64, app: u64) -> i64 {
    (title & TITLE_NUMBER) as i64 - (app & TITLE_NUMBER & !0xff) as i64 - 0x1000
}

/// The program ID of a `main.npdm`'s ACI0.
fn program_id(d: &[u8]) -> Result<u64> {
    if d.len() < 4 || &d[..4] != b"META" {
        return Err("main.npdm: not an NPDM".into());
    }
    let mut r = Reader::new(d, 0x70, "main.npdm");
    let (off, size) = (r.u32()? as usize, r.u32()?);
    let mut r = Reader::new(d, off, "main.npdm: ACI0");
    if r.take(4)? != b"ACI0" || size < 0x18 {
        return Err("main.npdm: no ACI0 section".into());
    }
    r.skip(12)?;
    r.u64()
}

/// One folder tree of a package, opened.
pub struct Folder {
    image: Image,
    file: Arc<std::fs::File>,
}

impl Folder {
    fn open(spec: &[u8], part: Part) -> Result<Folder> {
        let limits = Limits::app(std::env::temp_dir());
        let image = Image::open_tree(spec, part, Arc::new(Zstd), limits).map_err(|e| Error(e.why))?;
        let file = Arc::new(image.file.try_clone()?);
        Ok(Folder { image, file })
    }

    pub fn exists(&self, path: &str) -> bool {
        self.image.find(path.as_bytes()).is_ok_and(|k| !matches!(self.image.node(k), Node::Dir { .. }))
    }

    /// The names of a folder's entries, sorted, each with whether it is a folder.
    pub fn list(&self, path: &str) -> Result<Vec<(String, bool)>> {
        let k = self.image.find(path.as_bytes()).map_err(|_| Error(format!("no folder {path} in the game file")))?;
        let Node::Dir { first, count } = self.image.node(k) else { return Err(Error(format!("{path} is not a folder"))) };
        Ok((first..first + count).map(|i| (String::from_utf8_lossy(self.image.name(i)).into_owned(), matches!(self.image.node(i), Node::Dir { .. }))).collect())
    }
}

impl Tree for Folder {
    fn open(&self, path: &str) -> Result<Src> {
        let k = self.image.find(path.as_bytes()).map_err(|_| Error(format!("no file {path} in the game file")))?;
        match self.image.source(k).map_err(|e| Error(format!("{path}: {e}")))? {
            Source::Extent { off, len } => Ok(Src::Extent { file: self.file.clone(), off, len }),
            Source::Memory(b) => Ok(Src::Memory(b)),
        }
    }
}

#[derive(Debug)]
pub struct Game {
    /// The `.nup`'s path, or `fd:<n>/<name>`.
    file: Vec<u8>,
    pub title_id: u64,
    /// The update in use, 0 for the base game.
    pub version: u32,
    /// Every update version, ascending.
    pub versions: Vec<u32>,
    /// Title IDs of the add-ons, in the game's range.
    pub dlc: Vec<u64>,
    packages: Vec<PackageInfo>,
}

impl Game {
    /// `<file>.nup` for the newest update, or with `:base` or `:update/<version>` (and `/romfs`).
    pub fn open(spec: &[u8]) -> Result<Game> {
        let (file, chosen) = nup::split_spec(spec).ok_or_else(|| Error("not a .nup path".into()))?;
        let mut packages = nup::packages(file).map_err(|e| Error(e.why))?;
        // another program's packages (a multi-program application) are not the game's
        let own = packages.iter().filter(|p| p.kind <= UPDATE).map(|p| p.title_id & 0xf).min().unwrap_or(0);
        packages.retain(|p| p.kind > UPDATE || p.title_id & 0xf == own);
        let mut game = Game { file: file.to_vec(), title_id: 0, version: 0, versions: Vec::new(), dlc: Vec::new(), packages };
        game.versions = game.packages.iter().filter(|p| p.kind == UPDATE).map(|p| p.version).collect();
        game.versions.sort_unstable();
        game.versions.dedup();
        game.title_id = game.find_title()?;
        if game.title_id & 0xf00 != 0 {
            return Err(Error(format!("base program ID {:016X} is not a base title ID", game.title_id)));
        }
        if !game.packages.iter().any(|p| p.kind <= UPDATE && p.romfs) {
            return Err("no RomFS in the base or an update".into());
        }
        let mut dlc = BTreeMap::new();
        for p in game.packages.iter().filter(|p| p.kind == ADDON) {
            let index = dlc_index(p.title_id, game.title_id);
            if !(1..=2000).contains(&index) {
                return Err(Error(format!("add-on {:016X} is not a DLC of {:016X}", p.title_id, game.title_id)));
            }
            if !p.romfs {
                return Err(Error(format!("add-on {:016X} has no RomFS", p.title_id)));
            }
            dlc.insert((game.title_id & !0xff) + 0x1000 + index as u64, ());
        }
        game.dlc = dlc.into_keys().collect();
        game.version = match std::str::from_utf8(chosen).unwrap_or("?") {
            "" => game.versions.last().copied().unwrap_or(0),
            "base" => 0,
            s => s.strip_prefix("update/").and_then(|v| v.parse().ok()).ok_or_else(|| Error(format!("unknown selector \"{s}\"")))?,
        };
        if game.version != 0 && !game.versions.contains(&game.version) {
            return Err(Error(format!("no update {} in the game file", game.version)));
        }
        Ok(game)
    }

    fn spec(&self, kind: u8, version: u32) -> Vec<u8> {
        let mut s = self.file.clone();
        s.push(b':');
        s.extend_from_slice(selector(kind, version).as_bytes());
        s
    }

    fn package(&self, version: u32) -> Option<&PackageInfo> {
        let kind = if version == 0 { BASE } else { UPDATE };
        self.packages.iter().find(|p| p.kind == kind && (kind == BASE || p.version == version))
    }

    /// The title ID: the base's `main.npdm`, else the newest update's.
    fn find_title(&self) -> Result<u64> {
        let newest_first = self.versions.iter().rev().copied();
        for v in std::iter::once(0).chain(newest_first) {
            if !self.package(v).is_some_and(|p| p.exefs) {
                continue;
            }
            let folder = Folder::open(&self.spec(if v == 0 { BASE } else { UPDATE }, v), Part::ExeFs)?;
            if folder.exists("main.npdm") {
                return program_id(&folder.open("main.npdm")?.read_all(1 << 20)?);
            }
        }
        Err("no package with exefs/main.npdm (neither the base nor an update)".into())
    }

    /// The version's ExeFS; the base's when the update has no `main` of its own.
    fn exefs(&self, version: u32) -> Result<Folder> {
        if version != 0 && self.package(version).is_some_and(|p| p.exefs) {
            let folder = Folder::open(&self.spec(UPDATE, version), Part::ExeFs)?;
            if folder.exists("main") {
                return Ok(folder);
            }
        }
        Folder::open(&self.spec(BASE, 0), Part::ExeFs)
    }

    fn module_of(&self, version: u32, name: &str) -> Result<Module> {
        let bytes = self.exefs(version)?.open(name)?.read_all(MODULE_MAX)?;
        nso::load(&bytes, name)
    }

    /// A module of the version in use (`main`, `sdk`, `subsdk0`).
    pub fn module(&self, name: &str) -> Result<Module> {
        self.module_of(self.version, name)
    }

    /// The build ID of a module of the version in use, from its header alone.
    pub fn build_id(&self, name: &str) -> Result<[u8; 32]> {
        let mut head = [0; 0x60];
        self.exefs(self.version)?.open(name)?.read_exact_at(&mut head, 0)?;
        match head.first_chunk() {
            Some(b"NSO0") => Ok(std::array::from_fn(|i| head[0x40 + i])),
            _ => Err(Error(format!("{name} is not an NSO"))),
        }
    }

    /// The RomFS of the version in use; the base's when the update has none.
    pub fn romfs(&self) -> Result<Folder> {
        let own = self.package(self.version).is_some_and(|p| p.romfs);
        let v = if own { self.version } else { 0 };
        Folder::open(&self.spec(if v == 0 { BASE } else { UPDATE }, v), Part::RomFs)
    }

    /// The package whose RomFS is in use, as the game file's paths name it: `update/<version>` or `base`.
    pub fn romfs_selector(&self) -> String {
        let own = self.package(self.version).is_some_and(|p| p.romfs);
        let v = if own { self.version } else { 0 };
        selector(if v == 0 { BASE } else { UPDATE }, v)
    }

    /// The add-ons' own title IDs (with their platform byte), ascending, each with its index for this game.
    pub fn addons(&self) -> Vec<(u64, i64)> {
        let ids: BTreeMap<u64, i64> = self.packages.iter().filter(|p| p.kind == ADDON).map(|p| (p.title_id, dlc_index(p.title_id, self.title_id))).collect();
        ids.into_iter().collect()
    }

    pub fn keys(&self) -> Keys<'_> {
        let mut mains = vec![self.version];
        if self.version != 0 && self.package(0).is_some_and(|p| p.exefs) {
            mains.push(0);
        }
        Keys { game: self, mains, loaded: BTreeMap::new(), found: Vec::new() }
    }
}

/// The pak keys of a game, searched in the `main` of the version in use, then the base's. A key already
/// found is tried first, and then no `main` is needed.
pub struct Keys<'g> {
    game: &'g Game,
    mains: Vec<u32>,
    loaded: BTreeMap<u32, Module>,
    found: Vec<Key>,
}

impl Keys<'_> {
    /// `None` for a pak whose index is not encrypted.
    pub fn for_pak(&mut self, src: &Src, name: &str) -> Result<Option<Key>> {
        let foot = pak::footer(src).map_err(|e| Error(format!("{name}: {e}")))?;
        if !foot.encrypted {
            return Ok(None);
        }
        let mut block = [0; 16];
        src.read_exact_at(&mut block, foot.index_at)?;
        if let Some(&key) = self.found.iter().find(|k| keys::opens(k, &block)) {
            return Ok(Some(key));
        }
        for i in 0..self.mains.len() {
            let v = self.mains[i];
            if !self.loaded.contains_key(&v) {
                let module = self.game.module_of(v, "main")?;
                self.loaded.insert(v, module);
            }
            if let Some(key) = keys::find_key(&self.loaded[&v], &block, &self.found) {
                if !self.found.contains(&key) {
                    self.found.push(key);
                }
                // a key found opens the other paks: the images need not stay in memory
                self.loaded.clear();
                return Ok(Some(key));
            }
        }
        Err(Error(format!("{name}: the index is encrypted and no key in main decrypts it")))
    }

    /// A key found so far.
    pub fn any(&self) -> Option<Key> {
        self.found.first().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::{GameFile, TempDir, npdm, nso};

    fn game() -> GameFile {
        GameFile::new(0x0100_0000_0001_0000)
            .package(BASE, 0, 0, vec![], vec![("main", nso([&[1; 16], &[0; 16], &[0; 16]], 0, true)), ("main.npdm", npdm(0x0100_0000_0001_0000))])
            .package(UPDATE, 1, 0x800, vec![("a/b.txt", b"new".to_vec())], vec![("main", nso([&[2; 16], &[0; 16], &[0; 16]], 0, false))])
            .package(UPDATE, 9, 0x800, vec![("a/b.txt", b"newest".to_vec())], vec![])
            .package(ADDON, 0, 0x1003, vec![("x", vec![1])], vec![])
            .package(ADDON, 0, 0x1001, vec![("x", vec![1])], vec![])
    }

    #[test]
    fn title_versions_dlc_modules_and_romfs() {
        let dir = TempDir::new("game");
        let file = game().write(&dir.0);
        let g = Game::open(file.as_bytes()).unwrap();
        assert_eq!(g.title_id, 0x0100_0000_0001_0000);
        assert_eq!((g.version, g.versions.clone()), (9, vec![1, 9]));
        assert_eq!(g.dlc, [0x0100_0000_0001_1001, 0x0100_0000_0001_1003]);
        // update 9 has no ExeFS: the base's
        assert_eq!(g.module("main").unwrap().image[0], 1);
        assert_eq!(g.romfs().unwrap().open("a/b.txt").unwrap().read_all(64).unwrap(), b"newest");
        let g = Game::open(format!("{file}:update/1/romfs").as_bytes()).unwrap();
        assert_eq!(g.module("main").unwrap().image[0], 2);
        assert_eq!(g.romfs().unwrap().list("a").unwrap(), [("b.txt".to_string(), false)]);
        assert!(g.module("sdk").is_err());
        assert!(Game::open(format!("{file}:update/2").as_bytes()).is_err());
        assert!(Game::open(b"nothing.bin").is_err());
    }

    #[test]
    fn a_file_without_a_title_or_with_a_wrong_add_on_is_refused() {
        let dir = TempDir::new("game-bad");
        let no_npdm = GameFile::new(1).package(BASE, 0, 0, vec![("x", vec![1])], vec![("main", vec![1])]);
        assert!(Game::open(no_npdm.write(&dir.0).as_bytes()).unwrap_err().0.contains("main.npdm"));
        let wrong = game().package(ADDON, 0, 0x9000, vec![("x", vec![1])], vec![]);
        assert!(Game::open(wrong.write(&dir.0).as_bytes()).unwrap_err().0.contains("not a DLC"));
    }
}
