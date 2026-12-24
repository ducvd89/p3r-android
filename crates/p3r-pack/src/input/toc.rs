//! An IoStore container: the `.utoc`'s chunk table, compression blocks and directory index, the data in
//! the `.ucas` beside it. A chunk is a range of the container's uncompressed stream, which is cut into
//! blocks of one size, each stored or compressed on its own.

use super::aes::Decryptor;
use super::keys::Key;
use super::reader::Reader;
use super::src::{Src, Tree};
use super::{Error, Result, lz4, zeroed, zlib};
use std::collections::HashMap;
use std::io::Write;

const MAGIC: &[u8; 16] = b"-==--==--==--==-";
const HEADER: usize = 144;
const UTOC_MAX: u64 = 512 << 20;
const BLOCK_MAX: u32 = 1 << 24;
const PARTS_MAX: u32 = 64;
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
struct Block {
    at: u64,
    size: u32,
    raw: u32,
    method: u8,
}

pub struct Toc {
    name: String,
    key: Option<Decryptor>,
    pub version: u8,
    pub encrypted: bool,
    block_size: u64,
    part_size: u64,
    ids: Vec<[u8; 12]>,
    ranges: Vec<(u64, u64)>,
    blocks: Vec<Block>,
    methods: Vec<String>,
    dir_index: Vec<u8>,
    parts: Vec<Result<Src>>,
}

impl std::fmt::Debug for Toc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Toc({})", self.name)
    }
}

/// A big-endian or little-endian unsigned field of up to 8 bytes.
fn uint(b: &[u8], big: bool) -> u64 {
    let fold = |v: u64, &x: &u8| v << 8 | u64::from(x);
    if big { b.iter().fold(0, fold) } else { b.iter().rev().fold(0, fold) }
}

/// The path without repeated slashes, "." and "..", as POSIX `normpath` gives it.
fn normpath(p: &str) -> String {
    let absolute = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        if c.is_empty() || c == "." {
            continue;
        }
        if c != ".." || (!absolute && parts.is_empty()) || parts.last() == Some(&"..") {
            parts.push(c);
        } else {
            parts.pop();
        }
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

impl Toc {
    /// `path` names the `.utoc` in `tree`; the `.ucas` files are beside it.
    pub fn open(tree: &dyn Tree, path: &str, key: Option<&Key>) -> Result<Toc> {
        let fail = |why: &str| Error(format!("{path}: {why}"));
        let b = tree.open(path)?.read_all(UTOC_MAX)?;
        if b.len() < HEADER || &b[..16] != MAGIC {
            return Err(fail("not an IoStore TOC"));
        }
        let what = format!("{path}: the TOC");
        let mut r = Reader::new(&b, 16, &what);
        let version = r.u8()?;
        r.skip(3)?;
        let mut head = [0u32; 9];
        for v in &mut head {
            *v = r.u32()?;
        }
        let [header, chunks, nblocks, entry, nmethods, method_len, block_size, dir_size, nparts] = head;
        if entry != 12 {
            return Err(fail("compression block entries of an unknown size"));
        }
        let flags = b[80];
        let encrypted = flags >> 1 & 1 != 0;
        let field = |at: usize| Reader::new(&b, at, &what).u32();
        let seeds = if version >= 4 { field(84)? } else { 0 };
        let part_size = if version >= 3 && nparts > 1 { Reader::new(&b, 88, &what).u64()? } else { u64::MAX };
        let overflow = if version >= 5 { field(96)? } else { 0 };
        if block_size == 0 || block_size > BLOCK_MAX || part_size == 0 || nparts > PARTS_MAX || method_len > 1024 || nmethods > 255 {
            return Err(fail("bad sizes in the header"));
        }
        let mut r = Reader::new(&b, header as usize, &what);
        let records = |r: &mut Reader, n: u32, each: usize| -> Result<Vec<u8>> { Ok(r.take((n as usize).checked_mul(each).ok_or_else(|| fail("bad counts"))?)?.to_vec()) };
        let ids: Vec<[u8; 12]> = records(&mut r, chunks, 12)?.chunks_exact(12).map(|c| std::array::from_fn(|i| c[i])).collect();
        let ranges: Vec<(u64, u64)> = records(&mut r, chunks, 10)?.chunks_exact(10).map(|c| (uint(&c[..5], true), uint(&c[5..], true))).collect();
        records(&mut r, seeds, 4)?;
        records(&mut r, overflow, 4)?;
        let blocks: Vec<Block> = records(&mut r, nblocks, 12)?
            .chunks_exact(12)
            .map(|e| Block { at: uint(&e[..5], false), size: uint(&e[5..8], false) as u32, raw: uint(&e[8..11], false) as u32, method: e[11] })
            .collect();
        let mut methods = Vec::new();
        for _ in 0..nmethods {
            methods.push(String::from_utf8_lossy(r.take(method_len as usize)?).trim_end_matches('\0').to_string());
        }
        // the directory index follows unless a signature comes first; an encrypted container's is encrypted
        let key = key.map(Key::decryptor);
        let indexed = flags & 8 != 0 && flags & 4 == 0;
        let mut dir_index = if indexed { r.take((dir_size as usize).min(r.left()))?.to_vec() } else { Vec::new() };
        if !dir_index.is_empty() && encrypted {
            match &key {
                Some(k) => {
                    let n = dir_index.len();
                    dir_index.resize(n.next_multiple_of(16), 0);
                    k.decrypt(&mut dir_index);
                    dir_index.truncate(n);
                }
                None => dir_index.clear(),
            }
        }
        let stem = path.strip_suffix(".utoc").ok_or_else(|| fail("not a .utoc path"))?;
        let parts = (0..nparts.max(1)).map(|k| tree.open(&if k == 0 { format!("{stem}.ucas") } else { format!("{stem}_s{k}.ucas") })).collect();
        Ok(Toc { name: path.to_string(), key, version, encrypted, block_size: u64::from(block_size), part_size, ids, ranges, blocks, methods, dir_index, parts })
    }

    /// Number of chunks.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn chunk_id(&self, i: usize) -> Option<&[u8; 12]> {
        self.ids.get(i)
    }

    /// (chunk index, path) of every file of the directory index: the mount point joined, its leading
    /// "../" removed. Empty when the container has no directory index.
    pub fn names(&self) -> Result<Vec<(u32, String)>> {
        if self.dir_index.is_empty() {
            return Ok(Vec::new());
        }
        let what = format!("{}: the directory index", self.name);
        let bad = || Error(format!("{what}: a list is out of range or loops"));
        let mut r = Reader::new(&self.dir_index, 0, &what);
        let mount = r.fstr()?;
        // directories {name, first child, next sibling, first file}, files {name, next file, chunk}
        let dirs: Vec<[u32; 4]> = (0..r.count(16)?).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?, r.u32()?])).collect::<Result<_>>()?;
        let files: Vec<[u32; 3]> = (0..r.count(12)?).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?])).collect::<Result<_>>()?;
        let strings: Vec<String> = (0..r.count(4)?).map(|_| r.fstr()).collect::<Result<_>>()?;
        let string = |i: u32| strings.get(i as usize).ok_or_else(bad);
        let mut out: Vec<(u32, String)> = Vec::new();
        let mut by_chunk = HashMap::new();
        let mut seen_dirs = vec![false; dirs.len()];
        let mut seen_files = vec![false; files.len()];
        // each directory's path, held once
        let mut paths = vec![String::new()];
        let mut todo = if dirs.is_empty() { Vec::new() } else { vec![(0u32, 0usize)] };
        let mut total = 0usize;
        while let Some((d, at)) = todo.pop() {
            let [name, child, sibling, mut file] = *dirs.get(d as usize).ok_or_else(bad)?;
            if std::mem::replace(&mut seen_dirs[d as usize], true) {
                return Err(bad());
            }
            let here = if name == NONE {
                at
            } else {
                paths.push(format!("{}{}/", paths[at], string(name)?));
                total += paths[paths.len() - 1].len();
                paths.len() - 1
            };
            if sibling != NONE {
                todo.push((sibling, at));
            }
            if child != NONE {
                todo.push((child, here));
            }
            while file != NONE {
                let [name, next, chunk] = *files.get(file as usize).ok_or_else(bad)?;
                if std::mem::replace(&mut seen_files[file as usize], true) {
                    return Err(bad());
                }
                file = next;
                let full = normpath(&format!("{mount}{}{}", paths[here], string(name)?));
                let mut short = full.as_str();
                while let Some(s) = short.strip_prefix("../") {
                    short = s;
                }
                total += short.len();
                match by_chunk.get(&chunk) {
                    Some(&i) => {
                        let slot: &mut (u32, String) = &mut out[i];
                        slot.1 = short.to_string();
                    }
                    None => {
                        by_chunk.insert(chunk, out.len());
                        out.push((chunk, short.to_string()));
                    }
                }
            }
            // names that repeat a long directory path cannot make more than this
            if total > 256 << 20 {
                return Err(bad());
            }
        }
        Ok(out)
    }

    /// Writes chunk `i`'s bytes to `out`, a block at a time.
    pub fn read_to(&self, i: usize, out: &mut dyn Write) -> Result<()> {
        let fail = |why: String| Error(format!("{}: chunk {i} {why}", self.name));
        let &(off, len) = self.ranges.get(i).ok_or_else(|| fail("is not in the container".into()))?;
        // the TOC is not encrypted; a patch can replace a chunk of an encrypted container, so this is checked here
        if self.encrypted && self.key.is_none() {
            return Err(fail("is in an encrypted container and no key was given".into()));
        }
        let size = self.block_size;
        if off.checked_add(len).is_none_or(|end| end > size * self.blocks.len() as u64) {
            return Err(fail("lies outside the compression blocks".into()));
        }
        if len == 0 {
            return Ok(());
        }
        let (first, last) = (off / size, (off + len - 1) / size);
        let mut raw = zeroed(size as usize)?;
        for k in first..=last {
            let b = self.blocks[k as usize];
            if u64::from(b.raw) > size || (k != last && u64::from(b.raw) != size) {
                return Err(fail(format!("has a block of {:#x} bytes in blocks of {size:#x}", b.raw)));
            }
            let part = b.at / self.part_size;
            let data = match self.parts.get(usize::try_from(part).unwrap_or(usize::MAX)) {
                Some(Ok(s)) => s,
                Some(Err(e)) => return Err(e.clone()),
                None => return Err(fail(format!("names data file {part}, which the container does not have"))),
            };
            let stored = if self.encrypted { (u64::from(b.size) + 15) & !15 } else { u64::from(b.size) };
            let mut d = data.read_at(b.at % self.part_size, stored)?;
            if let (true, Some(key)) = (self.encrypted, &self.key) {
                key.decrypt(&mut d);
            }
            d.truncate(b.size as usize);
            let method = match b.method {
                0 => "",
                m => self.methods.get(usize::from(m) - 1).map(String::as_str).ok_or_else(|| fail("names an unknown compression method".into()))?,
            };
            let n = b.raw as usize;
            let into = &mut raw[..n];
            match method {
                "" => into.copy_from_slice(d.get(..n).ok_or_else(|| fail("has a stored block shorter than its size".into()))?),
                "Zlib" => zlib::inflate(&d, into).map_err(|e| fail(format!("does not decode ({e})")))?,
                "LZ4" => {
                    let got = lz4::decompress(&d, into).map_err(|e| fail(format!("does not decode ({e})")))?;
                    if got != n {
                        return Err(fail(format!("has a block that decodes to {got:#x} bytes, not {n:#x}")));
                    }
                }
                "Oodle" => return Err(fail("is Oodle-compressed, which is not read".into())),
                m => return Err(fail(format!("uses the compression method {m}, which is not read"))),
            }
            let start = if k == first { (off - first * size) as usize } else { 0 };
            let end = (off + len - k * size).min(size) as usize;
            out.write_all(raw[..n].get(start..end).ok_or_else(|| fail("is longer than its blocks".into()))?)?;
        }
        Ok(())
    }

    /// Chunk `i`'s bytes, for one that fits in memory.
    pub fn read(&self, i: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(&(_, len)) = self.ranges.get(i) {
            out.try_reserve(len.min(64 << 20) as usize).map_err(|_| Error("out of memory".into()))?;
        }
        self.read_to(i, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::{Chunk, iostore, key_bytes};

    fn chunks() -> Vec<Chunk> {
        let big: Vec<u8> = (0..70_000).map(|i| (i % 7) as u8).collect();
        vec![
            Chunk::new("Content/a.uasset", b"small", false),
            Chunk::new("Content/sub/b.uasset", &big, true),
            Chunk::new("Content/sub/c.uasset", &big[..0x10000], false),
            Chunk::new("Content/sub/empty", b"", false),
        ]
    }

    #[test]
    fn chunks_read_back_and_are_named() {
        let key = Key::new(key_bytes());
        for encrypted in [false, true] {
            let c = chunks();
            let t = Toc::open(&iostore(&c, encrypted), "x.utoc", Some(&key)).unwrap();
            assert_eq!(t.len(), c.len());
            let names = t.names().unwrap();
            assert_eq!(names.len(), c.len());
            for (i, path) in names {
                assert_eq!(path, format!("Game/{}", c[i as usize].path));
                assert_eq!(t.read(i as usize).unwrap(), c[i as usize].data, "{path}");
            }
            assert!(t.read(c.len()).is_err());
        }
        let t = Toc::open(&iostore(&chunks(), true), "x.utoc", None).unwrap();
        assert!(t.names().unwrap().is_empty());
        assert!(t.read(0).unwrap_err().0.contains("no key"));
    }

    #[test]
    fn an_oodle_block_is_a_clear_error() {
        let mut tree = iostore(&chunks(), false);
        let utoc = tree.0.get_mut("x.utoc").unwrap();
        let at = utoc.windows(4).position(|w| w == b"Zlib").unwrap();
        utoc[at..at + 5].copy_from_slice(b"Oodle");
        let t = Toc::open(&tree, "x.utoc", None).unwrap();
        assert!(t.read(1).unwrap_err().0.contains("Oodle"));
        assert!(t.read(0).is_ok());
    }

    #[test]
    fn damaged_containers_are_errors_and_never_a_panic() {
        let good = iostore(&chunks(), false);
        let utoc = good.0["x.utoc"].clone();
        let try_read = |b: Vec<u8>| {
            let mut t = good.clone();
            t.0.insert("x.utoc".into(), b);
            if let Ok(t) = Toc::open(&t, "x.utoc", None) {
                let _ = t.names();
                for i in 0..t.len().min(16) {
                    let _ = t.read(i);
                }
            }
        };
        for n in [0, 16, HEADER - 1, utoc.len() / 2] {
            try_read(utoc[..n].to_vec());
        }
        for at in 0..utoc.len() {
            let mut b = utoc.clone();
            b[at] ^= 0xff;
            try_read(b);
        }
        for at in (0..utoc.len() - 4).step_by(2) {
            let mut b = utoc.clone();
            b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            try_read(b);
        }
    }

    #[test]
    fn paths_are_normalised() {
        assert_eq!(normpath("../../../Game/./a//b/../c"), "../../../Game/a/c");
        assert_eq!(normpath("/.."), "/");
        assert_eq!(normpath("a/.."), ".");
    }
}
