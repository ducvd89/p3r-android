//! Writes an extra set of Unreal Engine 4.27 containers: a version 11 pak with loose files, and a version 3
//! IoStore container (`.utoc`, `.ucas`) with packages. Laid beside the game's own under a name that ends
//! in `_P`, the engine takes a file or package of it before the game's.
//!
//! Everything is stored: not compressed, not encrypted, not signed.

use crate::input::reader::Reader;
use crate::input::{Error, Result};
use std::collections::HashMap;

const NONE: u32 = u32::MAX;
const TOC_MAGIC: &[u8; 16] = b"-==--==--==--==-";
const TOC_HEADER: u32 = 144;
/// Each chunk starts on a block of its own.
const BLOCK: usize = 0x10000;
/// The block entry's stored size has 24 bits and its offset 40; the chunk's offset and length 40.
const OFFSET_MAX: u64 = 1 << 40;
/// A chunk with a package's export bundles, and the container's own header.
const BUNDLES: u8 = 2;
const HEADER: u8 = 10;
/// The name hash version of the container header, `FNameHash::AlgorithmId`.
const NAME_HASH: u64 = 0xc164_0000;
const PAK_MAGIC: u32 = 0x5a6f_12e1;

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    let mut block = |b: &[u8]| {
        let mut w = [0u32; 80];
        for (w, b) in w.iter_mut().zip(b.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5a82_7999),
                1 => (b ^ c ^ d, 0x6ed9_eba1),
                2 => (b & c | b & d | c & d, 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    };
    let whole = data.len() & !63;
    data[..whole].chunks_exact(64).for_each(&mut block);
    let mut tail = data[whole..].to_vec();
    tail.push(0x80);
    let zeros = if tail.len() > 56 { 128 } else { 64 } - 8;
    tail.resize(zeros, 0);
    tail.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    tail.chunks_exact(64).for_each(&mut block);
    let mut out = [0; 20];
    out.chunks_exact_mut(4).zip(h).for_each(|(o, h)| o.copy_from_slice(&h.to_be_bytes()));
    out
}

fn put(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn fstr(out: &mut Vec<u8>, s: &str) -> Result<()> {
    if !s.is_ascii() {
        return Err(Error(format!("{s}: only plain names are written")));
    }
    put(out, s.len() as u32 + 1);
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    Ok(())
}

// ---------------- the pak ----------------

/// A pak of `files` (path under `mount`, bytes). `mount` ends in a slash.
pub fn pak(mount: &str, files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let (mut encoded, mut places) = (Vec::new(), Vec::new());
    for (path, data) in files {
        let (off, len) = (body.len() as u64, data.len() as u64);
        let (Ok(off32), Ok(len32)) = (u32::try_from(off), u32::try_from(len)) else {
            return Err(Error(format!("{path}: too large for this pak")));
        };
        // the entry in front of the data: its own offset is 0
        put64(&mut body, 0);
        put64(&mut body, len);
        put64(&mut body, len);
        put(&mut body, 0);
        body.extend_from_slice(&sha1(data));
        body.extend_from_slice(&[0; 5]);
        body.extend_from_slice(data);
        places.push(encoded.len() as u32);
        // offset, size and stored size have 32 bits; no method, no blocks
        put(&mut encoded, 7 << 29);
        put(&mut encoded, off32);
        put(&mut encoded, len32);
    }
    let mut hashes = Vec::new();
    put(&mut hashes, files.len() as u32);
    for ((path, _), at) in files.iter().zip(&places) {
        let lower = path.to_lowercase();
        let bytes = lower.encode_utf16().flat_map(u16::to_le_bytes);
        put64(&mut hashes, bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)));
        put(&mut hashes, *at);
    }
    // the pruned directory index, which nothing needs beside the full one
    put(&mut hashes, 0);
    let dirs = directories(files, &places)?;
    let mut index = Vec::new();
    fstr(&mut index, mount)?;
    put(&mut index, files.len() as u32);
    put64(&mut index, 0);
    for part in [&hashes, &dirs] {
        put(&mut index, 1);
        // both follow the index, whose length is known: two of these records, the entries, two counts
        let at = body.len() + mount.len() + 5 + 12 + 2 * 40 + 8 + encoded.len();
        let at = if std::ptr::eq(part, &hashes) { at } else { at + hashes.len() };
        put64(&mut index, at as u64);
        put64(&mut index, part.len() as u64);
        index.extend_from_slice(&sha1(part));
    }
    put(&mut index, encoded.len() as u32);
    index.extend_from_slice(&encoded);
    put(&mut index, 0);
    let (at, len, hash) = (body.len() as u64, index.len() as u64, sha1(&index));
    for part in [&index, &hashes, &dirs] {
        body.extend_from_slice(part);
    }
    body.extend_from_slice(&[0; 17]);
    put(&mut body, PAK_MAGIC);
    put(&mut body, 11);
    put64(&mut body, at);
    put64(&mut body, len);
    body.extend_from_slice(&hash);
    body.extend_from_slice(&[0; 5 * 32]);
    Ok(body)
}

/// The full directory index: every folder from the root down, with its files.
fn directories(files: &[(String, Vec<u8>)], places: &[u32]) -> Result<Vec<u8>> {
    let mut folders: Vec<(String, Vec<usize>)> = vec![("/".into(), Vec::new())];
    for (i, (path, _)) in files.iter().enumerate() {
        let end = path.rfind('/').map_or(0, |i| i + 1);
        for (cut, _) in path[..end].match_indices('/') {
            let folder = &path[..=cut];
            if !folders.iter().any(|(f, _)| f == folder) {
                folders.push((folder.into(), Vec::new()));
            }
        }
        let folder = if end == 0 { "/" } else { &path[..end] };
        if let Some((_, l)) = folders.iter_mut().find(|(f, _)| f == folder) {
            l.push(i);
        }
    }
    let mut out = Vec::new();
    put(&mut out, folders.len() as u32);
    for (folder, l) in &folders {
        fstr(&mut out, folder)?;
        put(&mut out, l.len() as u32);
        for &i in l {
            let path = &files[i].0;
            fstr(&mut out, &path[path.rfind('/').map_or(0, |i| i + 1)..])?;
            put(&mut out, places[i]);
        }
    }
    Ok(out)
}

// ---------------- the container ----------------

/// What the container header says of a package that imports no other package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Store {
    pub id: u64,
    pub exports: u32,
    pub bundles: u32,
    pub load_order: u32,
}

pub struct Package {
    pub store: Store,
    /// The package it stands for when the game runs in the container's language; none: it stands for itself.
    pub source: Option<u64>,
    /// Under the container's mount point.
    pub path: String,
    pub data: Vec<u8>,
}

/// The container's name in its header, and what it is for.
pub struct Container<'a> {
    pub id: u64,
    pub mount: &'a str,
    pub language: &'a str,
}

fn chunk_id(id: u64, kind: u8) -> [u8; 12] {
    let mut out = [0; 12];
    out[..8].copy_from_slice(&id.to_le_bytes());
    out[11] = kind;
    out
}

/// The ID of the chunk with a package's bytes.
pub fn package_chunk(id: u64) -> [u8; 12] {
    chunk_id(id, BUNDLES)
}

fn header(c: &Container, packages: &[Package]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = packages.len() as u32;
    put64(&mut out, c.id);
    put(&mut out, n);
    // no names of its own: the byte count of the names, then that of their hashes
    put(&mut out, 0);
    put(&mut out, 8);
    put64(&mut out, NAME_HASH);
    put(&mut out, n);
    packages.iter().for_each(|p| put64(&mut out, p.store.id));
    put(&mut out, n * 32);
    for p in packages {
        put64(&mut out, p.data.len() as u64);
        for v in [p.store.exports, p.store.bundles, p.store.load_order, 0, 0, 0] {
            put(&mut out, v);
        }
    }
    put(&mut out, 1);
    fstr(&mut out, c.language)?;
    let localized: Vec<(u64, u64)> = packages.iter().filter_map(|p| Some((p.source?, p.store.id))).collect();
    put(&mut out, localized.len() as u32);
    for (source, id) in localized {
        put64(&mut out, source);
        put64(&mut out, id);
    }
    put(&mut out, 0);
    Ok(out)
}

/// (`.utoc`, `.ucas`) of these packages.
pub fn container(c: &Container, packages: &[Package]) -> Result<(Vec<u8>, Vec<u8>)> {
    let head = header(c, packages)?;
    let chunks: Vec<([u8; 12], &[u8])> =
        packages.iter().map(|p| (package_chunk(p.store.id), &p.data[..])).chain([(chunk_id(c.id, HEADER), &head[..])]).collect();
    let dirs = directory_index(c.mount, packages)?;
    let (mut ucas, mut ranges, mut blocks, mut metas) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut at = 0u64;
    for (_, data) in &chunks {
        ranges.extend_from_slice(&at.to_be_bytes()[3..]);
        ranges.extend_from_slice(&(data.len() as u64).to_be_bytes()[3..]);
        for part in data.chunks(BLOCK) {
            let size = &(part.len() as u32).to_le_bytes()[..3];
            blocks.extend_from_slice(&(ucas.len() as u64).to_le_bytes()[..5]);
            blocks.extend_from_slice(size);
            blocks.extend_from_slice(size);
            blocks.push(0);
            ucas.extend_from_slice(part);
            at += BLOCK as u64;
        }
        metas.extend_from_slice(&sha1(data));
        metas.extend_from_slice(&[0; 13]);
    }
    if at > OFFSET_MAX {
        return Err("too much for one container".into());
    }
    let mut toc = TOC_MAGIC.to_vec();
    put(&mut toc, 3);
    for v in [TOC_HEADER, chunks.len() as u32, (blocks.len() / 12) as u32, 12, 0, 32, BLOCK as u32, dirs.len() as u32, 1] {
        put(&mut toc, v);
    }
    put64(&mut toc, c.id);
    // no encryption key; the flag of a directory index
    toc.extend_from_slice(&[0; 16]);
    put64(&mut toc, 8);
    put64(&mut toc, u64::MAX);
    toc.resize(TOC_HEADER as usize, 0);
    chunks.iter().for_each(|(id, _)| toc.extend_from_slice(id));
    for part in [&ranges, &blocks, &dirs, &metas] {
        toc.extend_from_slice(part);
    }
    Ok((toc, ucas))
}

fn directory_index(mount: &str, packages: &[Package]) -> Result<Vec<u8>> {
    fn name<'a>(s: &'a str, strings: &mut Vec<&'a str>, known: &mut HashMap<&'a str, u32>) -> u32 {
        *known.entry(s).or_insert_with(|| {
            strings.push(s);
            strings.len() as u32 - 1
        })
    }
    let (mut strings, mut known) = (Vec::new(), HashMap::new());
    // {name, first child, next sibling, first file} and {name, next file, chunk}
    let mut dirs = vec![[NONE; 4]];
    let mut files: Vec<[u32; 3]> = Vec::new();
    let mut folders: HashMap<&str, usize> = HashMap::new();
    for (i, p) in packages.iter().enumerate() {
        let (mut at, mut start) = (0, 0);
        for (cut, _) in p.path.match_indices('/') {
            let folder = &p.path[..cut];
            at = match folders.get(folder) {
                Some(&d) => d,
                None => {
                    let d = dirs.len();
                    dirs.push([name(&p.path[start..cut], &mut strings, &mut known), NONE, dirs[at][1], NONE]);
                    dirs[at][1] = d as u32;
                    folders.insert(folder, d);
                    d
                }
            };
            start = cut + 1;
        }
        files.push([name(&p.path[start..], &mut strings, &mut known), dirs[at][3], i as u32]);
        dirs[at][3] = i as u32;
    }
    let mut out = Vec::new();
    fstr(&mut out, mount)?;
    put(&mut out, dirs.len() as u32);
    dirs.iter().flatten().for_each(|v| put(&mut out, *v));
    put(&mut out, files.len() as u32);
    files.iter().flatten().for_each(|v| put(&mut out, *v));
    put(&mut out, strings.len() as u32);
    strings.iter().try_for_each(|s| fstr(&mut out, s))?;
    Ok(out)
}

/// The packages of a container header, with the packages they stand for in its one language.
/// A container whose packages import others, or with names of its own, is refused.
pub fn read_header(data: &[u8]) -> Result<(u64, String, Vec<(Store, Option<u64>)>)> {
    let bad = |why: &str| Error(format!("the container header: {why}"));
    let mut r = Reader::new(data, 0, "the container header");
    let container = r.u64()?;
    r.u32()?;
    let names = r.count(1)?;
    r.skip(names)?;
    let hashes = r.count(1)?;
    r.skip(hashes)?;
    let ids: Vec<u64> = (0..r.count(8)?).map(|_| r.u64()).collect::<Result<_>>()?;
    if names != 0 || r.count(1)? != ids.len() * 32 {
        return Err(bad("not one plain record for each package"));
    }
    let mut stores = Vec::new();
    for id in ids {
        r.u64()?;
        let [exports, bundles, load_order, _, imports, _] = [r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        if imports != 0 {
            return Err(bad("a package imports others"));
        }
        stores.push(Store { id, exports, bundles, load_order });
    }
    if r.count(8)? != 1 {
        return Err(bad("not one language"));
    }
    let language = r.fstr()?;
    let mut sources = HashMap::new();
    for _ in 0..r.count(16)? {
        let source = r.u64()?;
        sources.insert(r.u64()?, source);
    }
    Ok((container, language, stores.into_iter().map(|s| (s, sources.get(&s.id).copied())).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::pak::Pak;
    use crate::input::src::Src;
    use crate::input::testing::Files;
    use crate::input::toc::Toc;
    use std::collections::BTreeMap;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_of_the_standards_texts_and_around_a_block() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(hex(&sha1(&[b'a'; 1_000_000])), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn a_pak_reads_back() {
        let files = vec![("Font/One.ufont".to_string(), vec![7u8; 5000]), ("Two.bin".into(), Vec::new()), ("Font/Deep/Three".into(), b"abc".to_vec())];
        let p = Pak::open(Src::bytes(pak("../../../Game/", &files).unwrap()), None, "t").unwrap();
        assert_eq!((p.mount.as_str(), p.len()), ("../../../Game/", 3));
        for (path, data) in &files {
            assert_eq!(&p.read(path).unwrap(), data, "{path}");
        }
        assert!(pak("../../../Trò/", &files).is_err());
    }

    fn packages() -> Vec<Package> {
        let sizes = [0x10, BLOCK, BLOCK + 1, 3 * BLOCK];
        let of = |(i, n): (usize, usize)| Package {
            store: Store { id: 100 + i as u64, exports: 1, bundles: 1, load_order: 50 - i as u32 },
            source: (i != 3).then_some(900 + i as u64),
            path: ["L10N/en/A/One.uasset", "L10N/en/A/Two.uasset", "L10N/en/Three.uasset", "Four.uasset"][i].into(),
            data: (0..n).map(|b| (b * 7 + i) as u8).collect(),
        };
        sizes.into_iter().enumerate().map(of).collect()
    }

    #[test]
    fn a_container_reads_back_with_its_names_and_header() {
        let list = packages();
        let c = Container { id: 0x1234, mount: "../../../Game/", language: "en" };
        let (utoc, ucas) = container(&c, &list).unwrap();
        let t = Toc::open(&Files(BTreeMap::from([("x.utoc".into(), utoc), ("x.ucas".into(), ucas)])), "x.utoc", None).unwrap();
        assert_eq!(t.len(), list.len() + 1);
        let mut names = t.names().unwrap();
        names.sort();
        let want: Vec<(u32, String)> = list.iter().enumerate().map(|(i, p)| (i as u32, format!("Game/{}", p.path))).collect();
        assert_eq!(names, want);
        for (i, p) in list.iter().enumerate() {
            assert_eq!(t.chunk_id(i), Some(&chunk_id(p.store.id, 2)));
            assert_eq!(t.read(i).unwrap(), p.data);
        }
        let (id, language, stores) = read_header(&t.read(list.len()).unwrap()).unwrap();
        assert_eq!((id, language.as_str()), (0x1234, "en"));
        assert_eq!(stores, list.iter().map(|p| (p.store, p.source)).collect::<Vec<_>>());
    }
}
