//! A version 11 pak (Unreal Engine 4.27): the footer, the index with its encoded entries, and the files,
//! stored or zlib or LZ4 compressed in blocks, AES encrypted or not.

use super::aes::Decryptor;
use super::keys::Key;
use super::reader::Reader;
use super::src::Src;
use super::{Error, Result, lz4, zeroed, zlib};
use std::collections::{HashMap, HashSet};
use std::io::Write;

const MAGIC: u32 = 0x5a6f_12e1;
const VERSION: u32 = 11;
/// The magic's distance from the end, and the length of the footer.
const MAGIC_BACK: u64 = 0xcc;
const FOOTER: u64 = MAGIC_BACK + 21;
/// The location a patch pak gives a file the update removes.
const DELETED: i32 = i32::MIN;
/// The largest index or directory index read.
const INDEX_MAX: u64 = 256 << 20;
const PIECE: u64 = 1 << 20;
/// No block is larger: a damaged size does not decide how much is allocated.
const BLOCK_MAX: u64 = 64 << 20;

#[derive(Debug)]
pub struct Footer {
    pub encrypted: bool,
    pub index_at: u64,
    pub index_size: u64,
    /// Compression method names, numbered from 1.
    pub methods: Vec<String>,
}

pub fn footer(src: &Src) -> Result<Footer> {
    if src.len() < FOOTER {
        return Err("no pak footer".into());
    }
    let ft = src.read_at(src.len() - FOOTER, FOOTER)?;
    let mut r = Reader::new(&ft, 20, "the pak footer");
    let encrypted = r.u8()? != 0;
    if r.u32()? != MAGIC {
        return Err("no pak footer of version 11".into());
    }
    let version = r.u32()?;
    if version != VERSION {
        return Err(Error(format!("pak version {version}: only {VERSION} is read")));
    }
    let (index_at, index_size) = (r.u64()?, r.u64()?);
    r.skip(20)?;
    let mut methods = Vec::new();
    for _ in 0..5 {
        let name = r.take(32)?;
        methods.push(String::from_utf8_lossy(name).trim_end_matches('\0').to_string());
    }
    if index_at.checked_add(index_size).is_none_or(|e| e > src.len()) {
        return Err(Error(format!("the index ({index_size:#x} bytes at {index_at:#x}) runs past the end of the pak")));
    }
    Ok(Footer { encrypted, index_at, index_size, methods })
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub off: u64,
    pub raw: u64,
    pub size: u64,
    /// "" for a stored file.
    pub method: String,
    pub encrypted: bool,
    pub block_size: u64,
    /// (offset from the entry, stored size) of each block.
    pub blocks: Vec<(u64, u64)>,
}

pub struct Pak {
    src: Src,
    name: String,
    key: Option<Decryptor>,
    pub mount: String,
    methods: Vec<String>,
    encoded: Vec<u8>,
    /// (path under the mount point, offset of its encoded entry), in the directory index's order
    files: Vec<(String, i32)>,
    by_path: HashMap<String, usize>,
    pub deleted: HashSet<String>,
}

/// Reads `n` bytes at `off`; an encrypted range is read in whole blocks and cut after decrypting.
fn read_at(src: &Src, key: Option<&Decryptor>, off: u64, n: u64, encrypted: bool) -> Result<Vec<u8>> {
    if !encrypted {
        return src.read_at(off, n);
    }
    let key = key.ok_or_else(|| Error("encrypted bytes and no key was given".into()))?;
    let aligned = n.checked_add(15).ok_or_else(|| Error("too large".into()))? & !15;
    let mut b = src.read_at(off, aligned)?;
    key.decrypt(&mut b);
    b.truncate(n as usize);
    Ok(b)
}

impl Pak {
    /// `name` goes into the error texts.
    pub fn open(src: Src, key: Option<&Key>, name: &str) -> Result<Pak> {
        let fail = |e: Error| Error(format!("{name}: {e}"));
        let foot = footer(&src).map_err(fail)?;
        let key = key.map(Key::decryptor);
        if foot.encrypted && key.is_none() {
            return Err(fail("the index is encrypted and no key was given".into()));
        }
        if foot.index_size > INDEX_MAX {
            return Err(fail("the index is too large".into()));
        }
        let index = read_at(&src, key.as_ref(), foot.index_at, foot.index_size, foot.encrypted).map_err(fail)?;
        let what = format!("{name}: the index");
        let mut r = Reader::new(&index, 0, &what);
        let mount = r.fstr()?;
        let _count = r.i32()?;
        r.u64()?;
        // the path hash index is not needed with the full directory index
        if r.i32()? != 0 {
            r.skip(36)?;
        }
        if r.i32()? == 0 {
            return Err(fail("no full directory index".into()));
        }
        let (dir_at, dir_size) = (r.u64()?, r.u64()?);
        r.skip(20)?;
        let n = r.count(1)?;
        let encoded = r.take(n)?.to_vec();
        if r.i32()? != 0 {
            return Err(fail("unencoded entries are not read".into()));
        }
        if dir_size > INDEX_MAX {
            return Err(fail("the directory index is too large".into()));
        }
        let dir = read_at(&src, key.as_ref(), dir_at, dir_size, foot.encrypted).map_err(fail)?;
        let what = format!("{name}: the directory index");
        let mut d = Reader::new(&dir, 0, &what);
        let (mut files, mut by_path, mut deleted) = (Vec::new(), HashMap::new(), HashSet::new());
        for _ in 0..d.count(8)? {
            let folder = d.fstr()?;
            for _ in 0..d.count(8)? {
                let file = d.fstr()?;
                let at = d.i32()?;
                let path = format!("{folder}{file}").trim_start_matches('/').to_string();
                if at == DELETED {
                    deleted.insert(path);
                } else if let Some(&i) = by_path.get(&path) {
                    let slot: &mut (String, i32) = &mut files[i];
                    slot.1 = at;
                } else {
                    by_path.insert(path.clone(), files.len());
                    files.push((path, at));
                }
            }
        }
        Ok(Pak { src, name: name.to_string(), key, mount, methods: foot.methods, encoded, files, by_path, deleted })
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The paths under the mount point.
    pub fn members(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(|(p, _)| p.as_str())
    }

    pub fn has(&self, path: &str) -> bool {
        self.by_path.contains_key(path)
    }

    pub fn entry(&self, path: &str) -> Result<Entry> {
        let i = *self.by_path.get(path).ok_or_else(|| Error(format!("{}: {path} is not in it", self.name)))?;
        let at = self.files[i].1;
        let what = format!("{}: the entry of {path}", self.name);
        let at = usize::try_from(at).map_err(|_| Error(format!("{what}: a negative offset")))?;
        let mut r = Reader::new(&self.encoded, at, &what);
        let v = r.u32()?;
        let mut block_size = u64::from(v & 0x3f) << 11;
        if v & 0x3f == 0x3f {
            block_size = u64::from(r.u32()?);
        }
        let (count, encrypted, method) = (v >> 6 & 0xffff, v >> 22 & 1 != 0, (v >> 23 & 0x3f) as usize);
        let mut field = |short: bool| -> Result<u64> { if short { r.u32().map(u64::from) } else { r.u64() } };
        let off = field(v >> 31 & 1 != 0)?;
        let raw = field(v >> 30 & 1 != 0)?;
        let size = if method != 0 { field(v >> 29 & 1 != 0)? } else { raw };
        let mut at = 53 + if method != 0 { 4 + 16 * u64::from(count) } else { 0 };
        let mut blocks = Vec::new();
        if count == 1 && block_size == 0 {
            block_size = raw;
        }
        if count == 1 && !encrypted {
            blocks.push((at, size));
        } else {
            for _ in 0..count {
                let s = u64::from(r.u32()?);
                blocks.push((at, s));
                at += if encrypted { (s + 15) & !15 } else { s };
            }
        }
        let name = match method {
            0 => String::new(),
            m => self.methods.get(m - 1).filter(|n| !n.is_empty()).cloned().ok_or_else(|| Error(format!("{what}: compression method {m}, which the footer does not name")))?,
        };
        Ok(Entry { off, raw, size, method: name, encrypted, block_size, blocks })
    }

    /// Writes a file's bytes to `out`, a block or a piece at a time.
    pub fn read_to(&self, path: &str, out: &mut dyn Write) -> Result<()> {
        let e = self.entry(path)?;
        let fail = |why: String| Error(format!("{}: {path} {why}", self.name));
        // the data starts after the entry the pak repeats in front of it
        let head = e.blocks.first().map_or(53, |b| b.0);
        let at = |rel: u64| e.off.checked_add(rel).ok_or_else(|| fail("lies outside the file".into()));
        if e.method.is_empty() {
            let start = at(head)?;
            let stored = if e.encrypted { e.size.checked_add(15).map_or(u64::MAX, |s| s & !15) } else { e.size };
            if start.checked_add(stored).is_none_or(|end| end > self.src.len()) {
                return Err(fail("runs past the end of the pak".into()));
            }
            let mut done = 0;
            while done < e.size {
                let n = PIECE.min(e.size - done);
                out.write_all(&read_at(&self.src, self.key.as_ref(), start + done, n, e.encrypted)?)?;
                done += n;
            }
            return Ok(());
        }
        let lz = match e.method.as_str() {
            "Zlib" => false,
            "LZ4" => true,
            m => return Err(fail(format!("is {m}-compressed, which is not read"))),
        };
        let ratio = if lz { 255 } else { zlib::RATIO as u64 };
        let mut left = e.raw;
        let mut block = Vec::new();
        for (i, &(rel, n)) in e.blocks.iter().enumerate() {
            let k = left.min(e.block_size);
            if k == 0 || k > BLOCK_MAX || n > self.src.len() || k > n.saturating_mul(ratio) {
                return Err(fail(format!("block {i} of {n:#x} bytes cannot hold {k:#x}")));
            }
            let stored = read_at(&self.src, self.key.as_ref(), at(rel)?, n, e.encrypted)?;
            if block.len() < k as usize {
                block = zeroed(k as usize)?;
            }
            let into = &mut block[..k as usize];
            if lz {
                let got = lz4::decompress(&stored, into).map_err(|x| fail(format!("block {i} does not decode ({x})")))?;
                if got != into.len() {
                    return Err(fail(format!("block {i} decodes to {got:#x} bytes, not {k:#x}")));
                }
            } else {
                zlib::inflate(&stored, into).map_err(|x| fail(format!("block {i} does not decode ({x})")))?;
            }
            out.write_all(into)?;
            left -= k;
        }
        if left != 0 {
            return Err(fail(format!("has blocks for {left:#x} bytes fewer than its size")));
        }
        Ok(())
    }

    /// A file's bytes, for one that fits in memory.
    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let raw = self.entry(path)?.raw;
        // a damaged size is not believed before the bytes are there
        out.try_reserve(raw.min(64 << 20) as usize).map_err(|_| Error("out of memory".into()))?;
        self.read_to(path, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::{PakFile, key_bytes, pak};

    fn files() -> Vec<PakFile> {
        let big: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
        vec![
            PakFile::stored("Engine/a.bin", b"plain bytes"),
            PakFile::stored("Engine/b.bin", b"secret bytes of an odd length").encrypted(),
            PakFile::zlib("Game/c.bin", &big, 2048),
            PakFile::zlib("Game/d.bin", &big, 2048).encrypted(),
            PakFile::zlib("Game/e.bin", b"one block", 2048),
        ]
    }

    #[test]
    fn every_kind_of_entry_reads_back_with_and_without_an_encrypted_index() {
        let key = Key::new(key_bytes());
        for index_encrypted in [false, true] {
            let files = files();
            let p = Pak::open(Src::bytes(pak(&files, index_encrypted)), Some(&key), "t.pak").unwrap();
            assert_eq!(p.mount, "../../../");
            assert_eq!(p.members().collect::<Vec<_>>(), files.iter().map(|f| f.path).collect::<Vec<_>>());
            for f in &files {
                assert_eq!(p.read(f.path).unwrap(), f.data, "{}", f.path);
            }
            assert_eq!(p.deleted.len(), 1);
            assert!(p.read("Engine/none").is_err());
        }
        assert!(Pak::open(Src::bytes(pak(&files(), true)), None, "t.pak").is_err());
    }

    #[test]
    fn damaged_paks_are_errors_and_never_a_panic() {
        let key = Key::new(key_bytes());
        for index_encrypted in [false, true] {
            let good = pak(&files(), index_encrypted);
            for n in [0, 100, good.len() / 2, good.len() - 1] {
                assert!(Pak::open(Src::bytes(good[..n].to_vec()), Some(&key), "t").is_err());
            }
            // every byte in turn, and the large values in every word
            for at in 0..good.len() {
                let mut b = good.clone();
                b[at] ^= 0xff;
                read_all(b, &key);
            }
            for at in (0..good.len() - 4).step_by(3) {
                let mut b = good.clone();
                b[at..at + 4].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
                read_all(b, &key);
            }
        }
    }

    fn read_all(b: Vec<u8>, key: &Key) {
        if let Ok(p) = Pak::open(Src::bytes(b), Some(key), "t") {
            let names: Vec<String> = p.members().map(str::to_string).collect();
            for n in names {
                let _ = p.read(&n);
            }
        }
    }
}
