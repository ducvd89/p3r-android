//! Builds small containers for the tests, with a zstd frame of raw blocks for compressed files.

use super::{Codec, sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};

/// Reads the frames `frame` makes, and no others.
pub struct RawZstd;

pub fn frame(data: &[u8]) -> Vec<u8> {
    let mut o = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
    o.extend_from_slice(&(data.len() as u64).to_le_bytes());
    let blocks = data.len().div_ceil(131072).max(1);
    for i in 0..blocks {
        let part = &data[i * 131072..data.len().min((i + 1) * 131072)];
        let head = (part.len() as u32) << 3 | u32::from(i + 1 == blocks);
        o.extend_from_slice(&head.to_le_bytes()[..3]);
        o.extend_from_slice(part);
    }
    o
}

fn unframe(src: &[u8]) -> Result<Vec<u8>, String> {
    let mut at = 13;
    let mut out = Vec::new();
    if src.len() < at || src[..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return Err("zstd: not a frame".into());
    }
    loop {
        let h = src.get(at..at + 3).ok_or("zstd: cut short")?;
        let h = u32::from_le_bytes([h[0], h[1], h[2], 0]);
        let n = (h >> 3) as usize;
        out.extend_from_slice(src.get(at + 3..at + 3 + n).ok_or("zstd: cut short")?);
        at += 3 + n;
        if h & 1 != 0 {
            return Ok(out);
        }
    }
}

impl Codec for RawZstd {
    fn decompress(&self, src: &[u8], dst: &mut [u8]) -> Result<(), String> {
        let v = unframe(src)?;
        if v.len() != dst.len() {
            return Err("zstd: short frame".into());
        }
        dst.copy_from_slice(&v);
        Ok(())
    }
    fn stream(&self, src: &mut dyn Read, dst: &mut dyn Write) -> Result<(), String> {
        let mut all = Vec::new();
        src.read_to_end(&mut all).map_err(|e| e.to_string())?;
        dst.write_all(&unframe(&all)?).map_err(|e| e.to_string())
    }
}

pub struct Package {
    pub tid: u64,
    pub version: u32,
    pub kind: u8,
    /// (path, content, compressed)
    pub files: Vec<(&'static str, Vec<u8>, bool)>,
}

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<Vec<u8>, Dir>,
    files: BTreeMap<Vec<u8>, (Vec<u8>, bool)>,
}

#[derive(Default)]
struct Out {
    dirs: Vec<(u32, u32, Vec<(bool, u32)>)>, // name offset, length, children
    files: Vec<(u32, u32, u64, u64, u64, u8)>,
    pool: Vec<u8>,
    blob: Vec<u8>,
}

impl Out {
    fn name(&mut self, n: &[u8]) -> (u32, u32) {
        self.pool.extend_from_slice(n);
        ((self.pool.len() - n.len()) as u32, n.len() as u32)
    }

    fn add(&mut self, name: &[u8], d: &Dir) -> u32 {
        let (no, nl) = self.name(name);
        let me = self.dirs.len();
        self.dirs.push((no, nl, Vec::new()));
        let mut kids = BTreeMap::new();
        for (n, sub) in &d.dirs {
            let id = self.add(n, sub);
            kids.insert(n.clone(), (false, id));
        }
        for (n, (data, z)) in &d.files {
            let (no, nl) = self.name(n);
            let stored = if *z { frame(data) } else { data.clone() };
            self.blob.resize(self.blob.len().div_ceil(16) * 16, 0);
            kids.insert(n.clone(), (true, self.files.len() as u32));
            self.files.push((no, nl, data.len() as u64, self.blob.len() as u64, stored.len() as u64, u8::from(*z)));
            self.blob.extend_from_slice(&stored);
        }
        self.dirs[me].2 = kids.into_values().collect();
        me as u32
    }
}

/// The offsets a test damages.
pub struct Built {
    pub bytes: Vec<u8>,
}

impl Built {
    /// Sets the TOC's hash again after a change to it, so that the change itself is checked.
    pub fn rehash(&mut self) {
        let size = u64::from_le_bytes(self.bytes[0x10..0x18].try_into().unwrap()) as usize;
        let h = sha256::digest(&self.bytes[0x80..0x80 + size]);
        self.bytes[0x18..0x38].copy_from_slice(&h);
    }
}

pub fn build(packages: &[Package]) -> Built {
    build_with(packages, &[])
}

/// As `build`, with an ExeFS of raw files for the packages that `exefs` names by index.
pub fn build_with(packages: &[Package], exefs: &[(usize, Vec<(&'static str, Vec<u8>)>)]) -> Built {
    let mut o = Out::default();
    let mut recs = Vec::new();
    for (i, p) in packages.iter().enumerate() {
        let mut romfs = Dir::default();
        for (path, data, z) in &p.files {
            let mut d = &mut romfs;
            let mut parts: Vec<&str> = path.split('/').collect();
            let file = parts.pop().unwrap();
            for part in parts {
                d = d.dirs.entry(part.as_bytes().to_vec()).or_default();
            }
            d.files.insert(file.as_bytes().to_vec(), (data.clone(), *z));
        }
        let mut root = Dir::default();
        root.dirs.insert(b"romfs".to_vec(), romfs);
        let code = exefs.iter().find(|(at, _)| *at == i);
        if let Some((_, files)) = code {
            let mut d = Dir::default();
            for (name, data) in files {
                d.files.insert(name.as_bytes().to_vec(), (data.clone(), false));
            }
            root.dirs.insert(b"exefs".to_vec(), d);
        }
        let rid = o.add(b"", &root);
        // sorted by name: exefs comes before romfs
        let kids = &o.dirs[rid as usize].2;
        let (exefs_id, romfs_id) = if code.is_some() { (kids[0].1, kids[1].1) } else { (u32::MAX, kids[0].1) };
        recs.push((p.tid, rid, exefs_id, romfs_id, p.version, p.kind));
    }
    let (nd, nf) = (o.dirs.len() as u64, o.files.len() as u64);
    let nk: usize = o.dirs.iter().map(|d| d.2.len()).sum();
    let pool_off = 0x30 + 0x40 * recs.len() as u64 + 0x18 * nd + 0x50 * nf + 4 * nk as u64;
    let toc_size = pool_off + o.pool.len() as u64;
    let blob = (0x80 + toc_size).div_ceil(16) * 16;
    let mut t = b"TOC\x01".to_vec();
    t.extend_from_slice(&(recs.len() as u32).to_le_bytes());
    for v in [nd, nf, pool_off, o.pool.len() as u64, 0] {
        t.extend_from_slice(&v.to_le_bytes());
    }
    for (tid, root, exefs, romfs, version, kind) in &recs {
        let at = t.len();
        t.extend_from_slice(&tid.to_le_bytes());
        for v in [*root, *exefs, *romfs, *version] {
            t.extend_from_slice(&v.to_le_bytes());
        }
        t.push(*kind);
        t.resize(at + 0x40, 0);
    }
    let mut first = 0u32;
    for (no, nl, kids) in &o.dirs {
        for v in [*no, *nl, first, kids.len() as u32, 0, 0] {
            t.extend_from_slice(&v.to_le_bytes());
        }
        first += kids.len() as u32;
    }
    for (no, nl, size, off, stored, codec) in &o.files {
        let at = t.len();
        t.extend_from_slice(&no.to_le_bytes());
        t.extend_from_slice(&nl.to_le_bytes());
        for v in [*size, if *size == 0 { 0 } else { blob + off }, *stored] {
            t.extend_from_slice(&v.to_le_bytes());
        }
        t.resize(at + 0x40, 0);
        t.push(*codec);
        t.resize(at + 0x50, 0);
    }
    for d in &o.dirs {
        for (file, id) in &d.2 {
            t.extend_from_slice(&(if *file { nd as u32 + id } else { *id }).to_le_bytes());
        }
    }
    t.extend_from_slice(&o.pool);
    let mut b = vec![0u8; 0x80];
    b[..4].copy_from_slice(b"NUP\x01");
    b[4..6].copy_from_slice(&0x80u16.to_le_bytes());
    b[8..0x10].copy_from_slice(&0x80u64.to_le_bytes());
    b[0x10..0x18].copy_from_slice(&toc_size.to_le_bytes());
    b[0x38..0x40].copy_from_slice(&blob.to_le_bytes());
    b[0x40..0x48].copy_from_slice(&(blob + o.blob.len() as u64).to_le_bytes());
    b[0x48..0x4c].copy_from_slice(&(recs.len() as u32).to_le_bytes());
    b.extend_from_slice(&t);
    b.resize(blob as usize, 0);
    b.extend_from_slice(&o.blob);
    let mut built = Built { bytes: b };
    built.rehash();
    built
}

/// A folder of its own for one test, removed when it goes.
pub struct TempDir(pub std::path::PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("p3r-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
