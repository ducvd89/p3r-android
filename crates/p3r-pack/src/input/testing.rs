//! Made-up NSOs, paks, IoStore containers and game files.

use super::aes::encrypt_block;
use super::src::{Src, Tree};
use super::{Error, Result};
use crate::nup::testing::{Package, build_with};
use crate::sha256;
use std::collections::BTreeMap;

pub use crate::nup::testing::TempDir;

/// 32 distinct bytes.
pub fn key_bytes() -> [u8; 32] {
    std::array::from_fn(|i| (i * 7 + 3) as u8)
}

pub fn encrypt(key: &[u8; 32], data: &mut [u8]) {
    data.chunks_exact_mut(16).for_each(|b| encrypt_block(key, b));
}

fn pad16(mut v: Vec<u8>) -> Vec<u8> {
    v.resize(v.len().next_multiple_of(16), 0);
    v
}

/// A zlib stream of one stored block.
pub fn deflate_stored(data: &[u8]) -> Vec<u8> {
    assert!(data.len() < 0x10000);
    let n = data.len() as u16;
    let mut out = vec![0x78, 0x01, 1];
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(!n).to_le_bytes());
    out.extend_from_slice(data);
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
    out
}

/// An LZ4 block with each run of a byte as one literal and a match.
fn lz4_runs(data: &[u8]) -> Vec<u8> {
    fn more(out: &mut Vec<u8>, mut left: usize) {
        while left >= 255 {
            out.push(255);
            left -= 255;
        }
        out.push(left as u8);
    }
    let mut out = Vec::new();
    let mut literals = Vec::new();
    let mut at = 0;
    while at <= data.len() {
        let run = data[at..].iter().take_while(|&&b| Some(&b) == data.get(at)).count();
        if at < data.len() {
            literals.push(data[at]);
        }
        let last = at == data.len();
        if run < 5 && !last {
            at += 1;
            continue;
        }
        let matched = if last { 0 } else { run - 1 - 4 };
        out.push((literals.len().min(15) << 4 | matched.min(15)) as u8);
        if literals.len() >= 15 {
            more(&mut out, literals.len() - 15);
        }
        out.append(&mut literals);
        if last {
            break;
        }
        out.extend_from_slice(&1u16.to_le_bytes());
        if matched >= 15 {
            more(&mut out, matched - 15);
        }
        at += run;
    }
    out
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// An NSO of text, ro and data with their hashes checked, the build ID starting 0xab.
pub fn nso(segments: [&[u8]; 3], bss: u32, compress: bool) -> Vec<u8> {
    let mut b = vec![0u8; 0x100];
    b[..4].copy_from_slice(b"NSO0");
    put32(&mut b, 0xc, if compress { 0x3f } else { 0x38 });
    put32(&mut b, 0x3c, bss);
    b[0x40] = 0xab;
    let mut mem = 0u32;
    for (i, s) in segments.iter().enumerate() {
        let packed = lz4_runs(s);
        // a segment that does not get smaller is stored as it is
        let compressed = compress && packed.len() <= s.len();
        let stored = if compressed { packed } else { s.to_vec() };
        if compress && !compressed {
            let flags = u32::from_le_bytes([b[0xc], b[0xd], b[0xe], b[0xf]]) & !(1 << i);
            put32(&mut b, 0xc, flags);
        }
        let at = b.len() as u32;
        put32(&mut b, 0x10 + 0x10 * i, at);
        put32(&mut b, 0x14 + 0x10 * i, mem);
        put32(&mut b, 0x18 + 0x10 * i, s.len() as u32);
        put32(&mut b, 0x60 + 4 * i, stored.len() as u32);
        b[0xa0 + 0x20 * i..0xc0 + 0x20 * i].copy_from_slice(&sha256::digest(s));
        b.extend_from_slice(&stored);
        mem = (mem + s.len() as u32).next_multiple_of(0x1000);
    }
    b
}

pub struct PakFile {
    pub path: &'static str,
    pub data: Vec<u8>,
    block_size: u32,
    encrypted: bool,
}

impl PakFile {
    pub fn stored(path: &'static str, data: &[u8]) -> PakFile {
        PakFile { path, data: data.to_vec(), block_size: 0, encrypted: false }
    }

    /// `block_size` is a multiple of 2048.
    pub fn zlib(path: &'static str, data: &[u8], block_size: u32) -> PakFile {
        PakFile { path, data: data.to_vec(), block_size, encrypted: false }
    }

    pub fn encrypted(mut self) -> PakFile {
        self.encrypted = true;
        self
    }
}

fn fstr(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as i32 + 1).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

/// A version 11 pak with these files and one deletion record, under the key of `key_bytes`.
pub fn pak(files: &[PakFile], index_encrypted: bool) -> Vec<u8> {
    let key = key_bytes();
    let (mut body, mut encoded, mut at) = (Vec::new(), Vec::new(), Vec::new());
    for f in files {
        let off = body.len() as u32;
        let compressed = f.block_size != 0;
        let blocks: Vec<Vec<u8>> = if compressed { f.data.chunks(f.block_size as usize).map(deflate_stored).collect() } else { vec![f.data.clone()] };
        let count = if compressed { blocks.len() as u32 } else { 0 };
        let head = 53 + if compressed { 4 + 16 * count as usize } else { 0 };
        body.resize(body.len() + head, 0xee);
        let mut size = 0;
        for b in &blocks {
            size += b.len() as u32;
            let mut stored = b.clone();
            if f.encrypted {
                stored = pad16(stored);
                encrypt(&key, &mut stored);
            }
            body.extend_from_slice(&stored);
        }
        at.push(encoded.len() as i32);
        let flags = (f.block_size >> 11) | count << 6 | u32::from(f.encrypted) << 22 | u32::from(compressed) << 23 | 7 << 29;
        encoded.extend_from_slice(&flags.to_le_bytes());
        encoded.extend_from_slice(&off.to_le_bytes());
        encoded.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        if compressed {
            encoded.extend_from_slice(&size.to_le_bytes());
            if !(count == 1 && !f.encrypted) {
                for b in &blocks {
                    encoded.extend_from_slice(&(b.len() as u32).to_le_bytes());
                }
            }
        }
    }
    // one directory per file: the paths' folders with their slash
    let mut dir = (files.len() as i32 + 1).to_le_bytes().to_vec();
    for (f, at) in files.iter().zip(&at) {
        let cut = f.path.rfind('/').map_or(0, |i| i + 1);
        fstr(&mut dir, &format!("/{}", &f.path[..cut]));
        dir.extend_from_slice(&1i32.to_le_bytes());
        fstr(&mut dir, &f.path[cut..]);
        dir.extend_from_slice(&at.to_le_bytes());
    }
    fstr(&mut dir, "/");
    dir.extend_from_slice(&1i32.to_le_bytes());
    fstr(&mut dir, "gone.bin");
    dir.extend_from_slice(&i32::MIN.to_le_bytes());
    let dir_size = dir.len() as u64;
    let mut dir = pad16(dir);
    let dir_at = body.len() as u64;
    if index_encrypted {
        encrypt(&key, &mut dir);
    }
    body.extend_from_slice(&dir);
    let mut index = Vec::new();
    fstr(&mut index, "../../../");
    index.extend_from_slice(&(files.len() as i32).to_le_bytes());
    index.extend_from_slice(&0u64.to_le_bytes());
    index.extend_from_slice(&0i32.to_le_bytes());
    index.extend_from_slice(&1i32.to_le_bytes());
    index.extend_from_slice(&dir_at.to_le_bytes());
    index.extend_from_slice(&dir_size.to_le_bytes());
    index.extend_from_slice(&[0; 20]);
    index.extend_from_slice(&(encoded.len() as i32).to_le_bytes());
    index.extend_from_slice(&encoded);
    index.extend_from_slice(&0i32.to_le_bytes());
    let index_size = index.len() as u64;
    let mut index = pad16(index);
    let index_at = body.len() as u64;
    if index_encrypted {
        encrypt(&key, &mut index);
    }
    body.extend_from_slice(&index);
    body.extend_from_slice(&[0; 16]);
    body.push(u8::from(index_encrypted));
    body.extend_from_slice(&0x5a6f_12e1u32.to_le_bytes());
    body.extend_from_slice(&11u32.to_le_bytes());
    body.extend_from_slice(&index_at.to_le_bytes());
    body.extend_from_slice(&index_size.to_le_bytes());
    body.extend_from_slice(&[0; 20]);
    let mut names = [0u8; 160];
    names[..4].copy_from_slice(b"Zlib");
    body.extend_from_slice(&names);
    body
}

/// Files in memory.
#[derive(Clone)]
pub struct Files(pub BTreeMap<String, Vec<u8>>);

impl Tree for Files {
    fn open(&self, path: &str) -> Result<Src> {
        self.0.get(path).map(|v| Src::bytes(v.clone())).ok_or_else(|| Error(format!("no file {path}")))
    }
}

pub struct Chunk {
    /// Under the mount point `../../../Game/`.
    pub path: &'static str,
    pub data: Vec<u8>,
    compressed: bool,
}

impl Chunk {
    pub fn new(path: &'static str, data: &[u8], compressed: bool) -> Chunk {
        Chunk { path, data: data.to_vec(), compressed }
    }
}

/// A directory index of these paths, chunk `i` being `chunks[i]`.
fn directory_index(chunks: &[Chunk]) -> Vec<u8> {
    const NONE: u32 = u32::MAX;
    let mut strings: Vec<String> = Vec::new();
    let mut name = |s: &str| {
        strings.push(s.to_string());
        strings.len() as u32 - 1
    };
    // {name, first child, next sibling, first file} and {name, next file, chunk}
    let mut dirs: Vec<[u32; 4]> = vec![[NONE; 4]];
    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    let mut files: Vec<[u32; 3]> = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        let mut at = 0;
        let parts: Vec<&str> = c.path.split('/').collect();
        for depth in 0..parts.len() - 1 {
            let path = parts[..=depth].join("/");
            at = match folders.get(&path) {
                Some(&d) => d,
                None => {
                    let d = dirs.len();
                    dirs.push([name(parts[depth]), NONE, dirs[at][1], NONE]);
                    dirs[at][1] = d as u32;
                    folders.insert(path, d);
                    d
                }
            };
        }
        files.push([name(parts[parts.len() - 1]), dirs[at][3], i as u32]);
        dirs[at][3] = files.len() as u32 - 1;
    }
    let mut out = Vec::new();
    fstr(&mut out, "../../../Game/");
    out.extend_from_slice(&(dirs.len() as i32).to_le_bytes());
    dirs.iter().flatten().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    out.extend_from_slice(&(files.len() as i32).to_le_bytes());
    files.iter().flatten().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    out.extend_from_slice(&(strings.len() as i32).to_le_bytes());
    strings.iter().for_each(|s| fstr(&mut out, s));
    out
}

/// `x.utoc` (TOC version 3) and `x.ucas` with 64 KB blocks, under the key of `key_bytes`.
pub fn iostore(chunks: &[Chunk], encrypted: bool) -> Files {
    const BLOCK: usize = 0x10000;
    let key = key_bytes();
    let (mut ucas, mut blocks, mut ranges) = (Vec::new(), Vec::new(), Vec::new());
    let mut stream = 0u64;
    for c in chunks {
        ranges.push((stream, c.data.len() as u64));
        for part in c.data.chunks(BLOCK) {
            // a stored block cannot hold a whole 64 KB, so the last byte of a full one is left out of zlib
            let zip = c.compressed && part.len() < BLOCK;
            let stored = if zip { deflate_stored(part) } else { part.to_vec() };
            blocks.push((ucas.len() as u64, stored.len() as u32, part.len() as u32, u8::from(zip)));
            let mut on_disk = stored;
            if encrypted {
                on_disk = pad16(on_disk);
                encrypt(&key, &mut on_disk);
            }
            ucas.extend_from_slice(&on_disk);
            stream += BLOCK as u64;
        }
    }
    let mut dir = directory_index(chunks);
    if encrypted {
        dir = pad16(dir);
        encrypt(&key, &mut dir);
    }
    let dir_size = dir.len() as u32;
    let mut t = vec![0u8; 144];
    t[..16].copy_from_slice(b"-==--==--==--==-");
    t[16] = 3;
    for (i, v) in [144, chunks.len() as u32, blocks.len() as u32, 12, 1, 32, BLOCK as u32, dir_size, 1].into_iter().enumerate() {
        put32(&mut t, 20 + 4 * i, v);
    }
    t[80] = 8 | if encrypted { 2 } else { 0 };
    for i in 0..chunks.len() {
        let mut id = [0u8; 12];
        id[0] = i as u8;
        id[11] = 2;
        t.extend_from_slice(&id);
    }
    for (off, len) in ranges {
        t.extend_from_slice(&off.to_be_bytes()[3..]);
        t.extend_from_slice(&len.to_be_bytes()[3..]);
    }
    for (at, size, raw, method) in blocks {
        t.extend_from_slice(&at.to_le_bytes()[..5]);
        t.extend_from_slice(&size.to_le_bytes()[..3]);
        t.extend_from_slice(&raw.to_le_bytes()[..3]);
        t.push(method);
    }
    let mut method = [0u8; 32];
    method[..4].copy_from_slice(b"Zlib");
    t.extend_from_slice(&method);
    t.extend_from_slice(&dir);
    Files(BTreeMap::from([("x.utoc".to_string(), t), ("x.ucas".to_string(), ucas)]))
}

pub fn npdm(program: u64) -> Vec<u8> {
    let mut b = vec![0u8; 0xa0];
    b[..4].copy_from_slice(b"META");
    put32(&mut b, 0x70, 0x80);
    put32(&mut b, 0x74, 0x20);
    b[0x80..0x84].copy_from_slice(b"ACI0");
    b[0x90..0x98].copy_from_slice(&program.to_le_bytes());
    b
}

/// A `.nup` of packages with a RomFS and an ExeFS each.
pub struct GameFile {
    title: u64,
    packages: Vec<Package>,
    exefs: Vec<(usize, Vec<(&'static str, Vec<u8>)>)>,
}

impl GameFile {
    pub fn new(title: u64) -> GameFile {
        GameFile { title, packages: Vec::new(), exefs: Vec::new() }
    }

    /// `low` is added to the title ID.
    pub fn package(mut self, kind: u8, version: u32, low: u64, romfs: Vec<(&'static str, Vec<u8>)>, exefs: Vec<(&'static str, Vec<u8>)>) -> GameFile {
        if !exefs.is_empty() {
            self.exefs.push((self.packages.len(), exefs));
        }
        let files = romfs.into_iter().map(|(p, d)| (p, d, false)).collect();
        self.packages.push(Package { tid: self.title + low, version, kind, files });
        self
    }

    /// Writes it as `game.nup` in `dir` and returns the path.
    pub fn write(&self, dir: &std::path::Path) -> String {
        let path = dir.join("game.nup");
        std::fs::write(&path, build_with(&self.packages, &self.exefs).bytes).unwrap();
        path.to_str().unwrap().to_string()
    }
}
