//! A translation of the game's texts that is not in the game file. What the app carries of it is only the
//! translators' own part: for each changed file, how it differs from the game's. Here the game's part is read
//! from the player's game file and both are joined into an extra set of containers (see `overlay`), which the
//! engine takes before the game's own.
//!
//! The file: `MAGIC`, the body's length, the body as one zstd frame. The body: the language it replaces, the
//! number of texts, a record each (`Text`), the number of loose files, a record each (`Loose`).

use crate::input::dump::Game;
use crate::input::pak::Pak;
use crate::input::reader::Reader;
use crate::input::src::Tree;
use crate::input::toc::Toc;
use crate::input::zstd::Zstd;
use crate::input::{Error, Result};
use crate::nup::Codec;
use crate::overlay::{self, Container, Package, Store, sha1};
use std::collections::HashMap;
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"P3RTEXT1";
/// The game's containers, and the folder under them the package paths start in.
pub const PAKS: &str = "xrd777/Content/Paks";
const CONTENT: &str = "xrd777/Content/";
/// The set's name. `_P` puts it before the game's own; without "pakchunk" no install chunk is looked for.
const NAME: &str = "Translation_P";
const CONTAINER: u64 = 0x5033_5254_4558_5401;
/// Whose stamp is in it, the set is whole.
const STAMP: &str = "made.txt";
/// No translation is near this size; a damaged length does not decide how much is allocated.
const BODY_MAX: u64 = 64 << 20;

/// How a new file is made from an old one: copy lengths and places in the old file in turn with new bytes.
pub mod delta {
    use super::{Error, Result};
    use std::collections::HashMap;

    const KEY: usize = 8;

    fn put(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn get(d: &mut &[u8]) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..63).step_by(7) {
            let (&b, rest) = d.split_first().ok_or("a difference ends early")?;
            *d = rest;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
        }
        Err("a difference has a bad number".into())
    }

    /// Records of (new bytes, copied bytes, where from: the distance from the end of the last copy).
    pub fn make(old: &[u8], new: &[u8]) -> Vec<u8> {
        let key = |b: &[u8]| u64::from_le_bytes(std::array::from_fn(|i| b[i]));
        // every place of a small file, every fourth of a font; matches grow backwards over the rest
        let step = if old.len() > 1 << 20 { 4 } else { 1 };
        let mut at: HashMap<u64, usize> = HashMap::new();
        for i in (0..old.len().saturating_sub(KEY - 1)).step_by(step).rev() {
            at.insert(key(&old[i..]), i);
        }
        let mut out = Vec::new();
        let (mut i, mut fresh, mut last) = (0, 0, 0usize);
        while i < new.len() {
            let same = |from: usize| old.get(from..).map_or(0, |o| o.iter().zip(&new[i..]).take_while(|(a, b)| a == b).count());
            // going on where the last copy ended costs least
            let on = last + (i - fresh);
            let known = new.get(i..i + KEY).and_then(|b| at.get(&key(b))).copied();
            let best = [Some(on), Some(last), known].into_iter().flatten().map(|f| (same(f), f)).max_by_key(|m| m.0);
            let Some((mut len, mut from)) = best.filter(|m| m.0 >= KEY) else {
                i += 1;
                continue;
            };
            while i > fresh && from > 0 && old[from - 1] == new[i - 1] {
                (i, from, len) = (i - 1, from - 1, len + 1);
            }
            put(&mut out, (i - fresh) as u64);
            out.extend_from_slice(&new[fresh..i]);
            put(&mut out, len as u64);
            let jump = from as i64 - last as i64;
            put(&mut out, (jump << 1 ^ jump >> 63) as u64);
            (i, last) = (i + len, from + len);
            fresh = i;
        }
        put(&mut out, (new.len() - fresh) as u64);
        out.extend_from_slice(&new[fresh..]);
        out
    }

    /// The new file, which has `len` bytes.
    pub fn apply(old: &[u8], mut d: &[u8], len: usize) -> Result<Vec<u8>> {
        let bad = || Error("a difference does not fit its file".into());
        let mut out = Vec::new();
        let mut last = 0i64;
        loop {
            let fresh = usize::try_from(get(&mut d)?).map_err(|_| bad())?;
            if fresh > d.len() || fresh > len - out.len() {
                return Err(bad());
            }
            out.extend_from_slice(&d[..fresh]);
            d = &d[fresh..];
            if d.is_empty() {
                break;
            }
            let n = usize::try_from(get(&mut d)?).map_err(|_| bad())?;
            let jump = get(&mut d)?;
            let from = last.checked_add((jump >> 1) as i64 ^ -((jump & 1) as i64)).ok_or_else(bad)?;
            let part = usize::try_from(from).ok().and_then(|f| old.get(f..f.checked_add(n)?)).ok_or_else(bad)?;
            if n > len - out.len() {
                return Err(bad());
            }
            out.extend_from_slice(part);
            last = from + n as i64;
        }
        if out.len() == len { Ok(out) } else { Err(bad()) }
    }
}

/// The result's length and the start of its SHA-1, then the difference.
pub struct Change {
    pub len: u32,
    pub hash: [u8; 8],
    pub delta: Vec<u8>,
}

fn short_hash(data: &[u8]) -> [u8; 8] {
    std::array::from_fn(|i| sha1(data)[i])
}

impl Change {
    pub fn new(old: &[u8], new: &[u8]) -> Change {
        Change { len: new.len() as u32, hash: short_hash(new), delta: delta::make(old, new) }
    }

    /// None when the player's file is not the one the translation was made on.
    fn on(&self, old: &[u8]) -> Option<Vec<u8>> {
        delta::apply(old, &self.delta, self.len as usize).ok().filter(|new| short_hash(new) == self.hash)
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.len.to_le_bytes());
        out.extend_from_slice(&self.hash);
        out.extend_from_slice(&(self.delta.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.delta);
    }

    fn read(r: &mut Reader) -> Result<Change> {
        let (len, hash) = (r.u32()?, r.array()?);
        let n = r.count(1)?;
        Ok(Change { len, hash, delta: r.take(n)?.to_vec() })
    }
}

/// A package of the game with other texts.
pub struct Text {
    pub store: Store,
    pub source: Option<u64>,
    pub change: Change,
}

/// A file of the game's paks: a font.
pub struct Loose {
    /// From the RomFS's root.
    pub path: String,
    pub change: Change,
}

pub struct Translation {
    pub language: String,
    pub texts: Vec<Text>,
    pub loose: Vec<Loose>,
}

fn name(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

impl Translation {
    /// One package of the game, by its chunk, in the translation's words; None when it is not among them.
    pub fn package(&self, chunk: &[u8; 12], old: &[u8]) -> Option<Vec<u8>> {
        self.texts.iter().find(|t| overlay::package_chunk(t.store.id) == *chunk)?.change.on(old)
    }

    /// The body of the file.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        name(&mut out, &self.language);
        out.extend_from_slice(&(self.texts.len() as u32).to_le_bytes());
        for t in &self.texts {
            out.extend_from_slice(&t.store.id.to_le_bytes());
            out.extend_from_slice(&t.source.unwrap_or(0).to_le_bytes());
            for v in [t.store.exports, t.store.bundles, t.store.load_order] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            t.change.write(&mut out);
        }
        out.extend_from_slice(&(self.loose.len() as u32).to_le_bytes());
        for l in &self.loose {
            name(&mut out, &l.path);
            l.change.write(&mut out);
        }
        out
    }

    fn decode(body: &[u8]) -> Result<Translation> {
        let mut r = Reader::new(body, 0, "the translation");
        let language = r.fstr()?;
        let texts = (0..r.count(44)?).map(|_| {
            let (id, source) = (r.u64()?, r.u64()?);
            let store = Store { id, exports: r.u32()?, bundles: r.u32()?, load_order: r.u32()? };
            Ok(Text { store, source: (source != 0).then_some(source), change: Change::read(&mut r)? })
        });
        let texts = texts.collect::<Result<_>>()?;
        let loose = (0..r.count(20)?).map(|_| Ok(Loose { path: r.fstr()?, change: Change::read(&mut r)? })).collect::<Result<_>>()?;
        Ok(Translation { language, texts, loose })
    }

    pub fn open(file: &[u8]) -> Result<Translation> {
        let bad = |why: &str| Error(format!("the translation: {why}"));
        let rest = file.strip_prefix(MAGIC).ok_or_else(|| bad("not such a file"))?;
        let (len, frame) = rest.split_first_chunk().ok_or_else(|| bad("too short"))?;
        let len = u64::from_le_bytes(*len);
        if len > BODY_MAX {
            return Err(bad("too large"));
        }
        let mut body = vec![0; len as usize];
        Zstd.decompress(frame, &mut body).map_err(|e| bad(&e))?;
        Translation::decode(&body)
    }
}

/// What was joined, and how many files of the translation do not fit this game file: those stay as they are.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Made {
    pub texts: usize,
    pub loose: usize,
    pub left: usize,
}

/// The game's containers.
struct Containers {
    tocs: Vec<Toc>,
    paks: Vec<Pak>,
}

fn containers(game: &Game) -> Result<Containers> {
    let romfs = game.romfs()?;
    let mut keys = game.keys();
    let mut out = Containers { tocs: Vec::new(), paks: Vec::new() };
    let mut key = None;
    let files = romfs.list(PAKS)?;
    for (file, _) in files.iter().filter(|(n, dir)| !dir && n.ends_with(".pak")) {
        let path = format!("{PAKS}/{file}");
        let src = romfs.open(&path)?;
        let own = keys.for_pak(&src, &path)?;
        out.paks.push(Pak::open(src, own.as_ref(), &path)?);
        key = key.or(own);
        let toc = path.replace(".pak", ".utoc");
        if romfs.exists(&toc) {
            out.tocs.push(Toc::open(&romfs, &toc, key.as_ref())?);
        }
    }
    Ok(out)
}

impl Containers {
    /// The packages of the translation as they are in the game: (path under the content folder, bytes).
    fn packages(&self, texts: &[Text]) -> Result<HashMap<u64, (String, Vec<u8>)>> {
        let wanted: HashMap<[u8; 12], u64> = texts.iter().map(|t| (overlay::package_chunk(t.store.id), t.store.id)).collect();
        let mut out = HashMap::new();
        for toc in &self.tocs {
            for (i, path) in toc.names()? {
                let i = i as usize;
                let (Some(&id), Some(path)) = (toc.chunk_id(i).and_then(|c| wanted.get(c)), path.strip_prefix(CONTENT)) else { continue };
                out.insert(id, (path.to_string(), toc.read(i)?));
            }
        }
        Ok(out)
    }

    fn loose(&self, path: &str) -> Result<Option<Vec<u8>>> {
        for pak in &self.paks {
            let Some(under) = path.strip_prefix(pak.mount.trim_start_matches("../")) else { continue };
            if pak.has(under) {
                return pak.read(under).map(Some);
            }
        }
        Ok(None)
    }
}

/// The three files of the set, by their endings.
fn join(t: &Translation, game: &Containers) -> Result<(Made, [(&'static str, Vec<u8>); 3])> {
    let mut originals = game.packages(&t.texts)?;
    let mut made = Made::default();
    let mut packages = Vec::new();
    for text in &t.texts {
        let joined = originals.remove(&text.store.id).and_then(|(path, old)| Some((path, text.change.on(&old)?)));
        match joined {
            Some((path, data)) => packages.push(Package { store: text.store, source: text.source, path, data }),
            None => made.left += 1,
        }
    }
    let mut files = Vec::new();
    for l in &t.loose {
        let joined = game.loose(&l.path)?.and_then(|old| l.change.on(&old));
        match (joined, l.path.strip_prefix(CONTENT)) {
            (Some(data), Some(path)) => files.push((path.to_string(), data)),
            // without its font a text is full of holes
            _ => return Err(Error(format!("{} is not the file the translation was made for", l.path))),
        }
    }
    (made.texts, made.loose) = (packages.len(), files.len());
    if made.left > made.texts {
        return Err(Error(format!("it does not fit this game file: {} of {} texts differ", made.left, t.texts.len())));
    }
    let mount = format!("../../../{CONTENT}");
    let (utoc, ucas) = overlay::container(&Container { id: CONTAINER, mount: &mount, language: &t.language }, &packages)?;
    Ok((made, [("pak", overlay::pak(&mount, &files)?), ("utoc", utoc), ("ucas", ucas)]))
}

/// Puts the set into `out` when it is not there yet for this translation and game file. `spec` is the game file as
/// `Game::open` takes it. None: it was there.
pub fn make(spec: &[u8], file: &Path, out: &Path) -> Result<Option<Made>> {
    let io = |what: &Path, e: std::io::Error| Error(format!("{}: {e}", what.display()));
    let data = std::fs::read(file).map_err(|e| io(file, e))?;
    let hash: String = crate::sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    // the descriptor's number is another one at every start
    let spec_text = String::from_utf8_lossy(spec);
    let game = spec_text.strip_prefix("fd:").and_then(|s| s.split_once('/')).map_or(&*spec_text, |(_, name)| name);
    let stamp = format!("{hash}\n{game}\n");
    if std::fs::read_to_string(out.join(STAMP)).is_ok_and(|s| s == stamp) {
        return Ok(None);
    }
    let (made, files) = join(&Translation::open(&data)?, &containers(&Game::open(spec)?)?)?;
    let part = out.with_extension("part");
    for old in [&part, out] {
        match std::fs::remove_dir_all(old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(old, e)),
            _ => {}
        }
    }
    std::fs::create_dir_all(&part).map_err(|e| io(&part, e))?;
    for (end, bytes) in files.iter().map(|(end, b)| (format!("{NAME}.{end}"), &b[..])).chain([(STAMP.to_string(), stamp.as_bytes())]) {
        let to = part.join(end);
        std::fs::write(&to, bytes).map_err(|e| io(&to, e))?;
    }
    std::fs::rename(&part, out).map_err(|e| io(out, e))?;
    Ok(Some(made))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_difference_gives_the_new_file_back() {
        let old: Vec<u8> = (0..5000u32).map(|i| (i * i >> 5) as u8).collect();
        let mut moved = old[3000..].to_vec();
        moved.extend_from_slice(b"new words in the middle");
        moved.extend_from_slice(&old[..3100]);
        let mut edited = old.clone();
        edited[70] ^= 1;
        edited.splice(200..210, *b"xy");
        edited.drain(4000..4100);
        for new in [&old[..], &moved, &edited, b"", b"short", &old[..7]] {
            let d = delta::make(&old, new);
            assert_eq!(delta::apply(&old, &d, new.len()).unwrap(), new);
            assert_eq!(delta::apply(b"", &delta::make(b"", new), new.len()).unwrap(), new);
        }
        assert!(delta::make(&old, &moved).len() < 60, "copies are not written out");
        assert!(delta::make(&old, &edited).len() < 60);
    }

    #[test]
    fn a_damaged_difference_is_refused() {
        let old: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        let mut new = old.clone();
        new.splice(100..120, *b"other");
        let d = delta::make(&old, &new);
        assert!(delta::apply(&old, &d, new.len() - 1).is_err());
        assert!(delta::apply(&old[..150], &d, new.len()).is_err());
        for cut in 0..d.len() {
            assert!(delta::apply(&old, &d[..cut], new.len()).is_err(), "cut at {cut}");
        }
        for i in 0..d.len() {
            let mut bad = d.clone();
            bad[i] ^= 0x55;
            // whatever it gives, it does not pass for the file
            let change = Change { len: new.len() as u32, hash: short_hash(&new), delta: bad };
            assert!(change.on(&old).is_none_or(|n| n == new));
        }
    }

    #[test]
    fn a_translation_reads_back() {
        let t = Translation {
            language: "en".into(),
            texts: vec![Text { store: Store { id: 7, exports: 1, bundles: 2, load_order: 3 }, source: Some(9), change: Change::new(b"an old text", b"an old text in other words") }],
            loose: vec![Loose { path: "a/b.ufont".into(), change: Change::new(b"glyphs", b"more glyphs") }],
        };
        let back = Translation::decode(&t.encode()).unwrap();
        assert_eq!((back.language.as_str(), back.texts.len(), back.loose[0].path.as_str()), ("en", 1, "a/b.ufont"));
        assert_eq!((back.texts[0].store, back.texts[0].source), (t.texts[0].store, Some(9)));
        assert_eq!(back.texts[0].change.on(b"an old text").unwrap(), b"an old text in other words");
        assert_eq!(back.texts[0].change.on(b"a new text."), None, "not the original");
        let (chunk, other) = (overlay::package_chunk(7), overlay::package_chunk(8));
        assert_eq!(back.package(&chunk, b"an old text").unwrap(), b"an old text in other words");
        assert!(back.package(&other, b"an old text").is_none());
        assert!(Translation::open(b"P3RTEXT0").is_err() && Translation::open(b"P3RTEXT1abc").is_err());
        assert!(Translation::decode(&t.encode()[..40]).is_err());
    }
}
