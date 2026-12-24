//! The library entry, its hash, and the dmsh_vk.lib file (vk_android_build.py entry_parts and write_library,
//! vk_android_delta.py entry_hash).

use super::reflect::Binding;
use super::sha256::Sha256;
use std::io::Write;

pub const ENTRY_SIZE: usize = 64;
pub const BIND_SIZE: usize = 24;
const MOD_SIZE: usize = 16;
const HEADER_SIZE: usize = 128;
const LIB_MAGIC: u32 = 0x4B56_534D;
const LIB_VERSION: u32 = 1;
const CODEC_RAW: u8 = 0;
const CODEC_ZSTD: u8 = 1;
/// Where an entry holds its places in the file: first module, first binding, c1 offset and its high half.
const POS: [usize; 4] = [20, 24, 44, 56];

/// A module as the library stores it.
pub struct Stored {
    pub variant: u32,
    /// bytes of SPIR-V
    pub size: u32,
    pub codec: u8,
    pub data: Vec<u8>,
}

/// One shader's part of the library; the entry's places in the file are zero.
pub struct Shader {
    pub key: u64,
    pub entry: [u8; ENTRY_SIZE],
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    pub modules: Vec<Stored>,
}

/// The numbers of the entry that do not follow from the binding records.
pub struct EntryFields<'a> {
    pub key: u64,
    pub stage: u8,
    pub modules: usize,
    pub flags: u32,
    pub local: [u32; 3],
    pub shared: u64,
    pub uint_mask: u32,
    pub vin: &'a std::collections::BTreeMap<u32, u8>,
    pub fout: &'a std::collections::BTreeMap<u32, u8>,
    pub c1_len: usize,
}

fn fit<T: TryFrom<i64>>(v: i64, what: &str) -> Result<T, String> {
    T::try_from(v).map_err(|_| format!("{what} {v} does not fit the library record"))
}

pub fn binding_records(binds: &[Binding]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(binds.len() * BIND_SIZE);
    for e in binds {
        out.push(e.kind);
        out.push(e.desc);
        out.extend(fit::<u16>(e.binding.into(), "binding")?.to_le_bytes());
        out.push(fit(e.set.into(), "set")?);
        out.push(e.flags);
        let count = if e.set == super::reflect::SET_POOL { 0 } else { e.count.min(0xFFFF) as u16 };
        out.extend(count.to_le_bytes());
        out.extend(fit::<i16>(e.reg.unwrap_or(-1), "slot")?.to_le_bytes());
        out.extend(fit::<u16>(e.off as i64, "offset")?.to_le_bytes());
        out.push(e.skind);
        out.push(e.dim);
        out.extend(fit::<i16>(e.sreg.unwrap_or(-1), "sampler slot")?.to_le_bytes());
        out.extend(fit::<u16>(e.soff.unwrap_or(0xFFFF) as i64, "sampler offset")?.to_le_bytes());
        out.extend(fit::<u16>(e.step as i64, "step")?.to_le_bytes());
        out.extend(fit::<u32>(e.bytes as i64, "bytes")?.to_le_bytes());
    }
    Ok(out)
}

pub fn entry(f: &EntryFields, nbinds: usize) -> Result<[u8; ENTRY_SIZE], String> {
    let mut vin_types = 0u64;
    let mut vin_mask = 0u32;
    for (&l, &t) in f.vin {
        vin_mask |= 1u32.checked_shl(l).ok_or("vertex input past 31")?;
        vin_types |= u64::from(t) << (2 * l);
    }
    let mut fout_mask = 0u8;
    let mut fout_types = 0u16;
    for (&l, &t) in f.fout.range(..8) {
        fout_mask |= 1 << l;
        fout_types |= u16::from(t) << (2 * l);
    }
    let mut e = Vec::with_capacity(ENTRY_SIZE);
    e.extend(f.key.to_le_bytes());
    e.extend(vin_types.to_le_bytes());
    e.push(f.stage);
    e.push(fit(f.modules as i64, "modules")?);
    e.extend(fit::<u16>(f.flags.into(), "flags")?.to_le_bytes());
    e.extend([0; 8]); // first module, first binding
    e.extend(fit::<u16>(nbinds as i64, "bindings")?.to_le_bytes());
    e.extend(fout_types.to_le_bytes());
    for l in f.local {
        e.extend(fit::<u16>(l.into(), "local size")?.to_le_bytes());
    }
    e.push(fout_mask);
    e.push(fit(f.uint_mask.into(), "uint mask")?);
    e.extend(fit::<u32>(f.shared as i64, "shared memory")?.to_le_bytes());
    e.extend(0u32.to_le_bytes()); // c1 offset
    e.extend(fit::<u32>(f.c1_len as i64, "c1 length")?.to_le_bytes());
    e.extend(vin_mask.to_le_bytes());
    e.resize(ENTRY_SIZE, 0);
    e.try_into().map_err(|_| "entry size".into())
}

/// The manifest hash of a shader: 16 hex digits. `modules`: (variant, SPIR-V) in the library's order.
pub fn entry_hash<'a>(
    entry: &[u8; ENTRY_SIZE],
    binds: &[u8],
    c1: &[u8],
    modules: impl IntoIterator<Item = (u32, &'a [u8])>,
) -> String {
    let mut e = *entry;
    for o in POS {
        e[o..o + 4].fill(0);
    }
    let mut h = Sha256::new();
    h.update(b"DMVKENT1");
    h.update(&e);
    h.update(&(binds.len() as u32).to_le_bytes());
    h.update(binds);
    h.update(&(c1.len() as u32).to_le_bytes());
    h.update(c1);
    for (variant, spirv) in modules {
        h.update(&variant.to_le_bytes());
        h.update(&(spirv.len() as u32).to_le_bytes());
        h.update(spirv);
    }
    h.finish().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A module to store: compressed when `compress` (a zstd frame) makes it smaller.
pub fn store(variant: u32, spirv: Vec<u8>, compress: Option<&dyn Fn(&[u8]) -> Option<Vec<u8>>>) -> Stored {
    let size = spirv.len() as u32;
    match compress.and_then(|c| c(&spirv)).filter(|c| c.len() < spirv.len()) {
        Some(data) => Stored { variant, size, codec: CODEC_ZSTD, data },
        None => Stored { variant, size, codec: CODEC_RAW, data: spirv },
    }
}

pub struct Header<'a> {
    pub chain: &'a str,
    pub vk_chain: &'a str,
    pub game: &'a str,
    pub inputs: &'a str,
    pub abi: &'a str,
}

/// The library: header, entries sorted by key, binding records, module records, blob.
pub fn write_library(w: &mut impl Write, header: &Header, shaders: &mut [Shader]) -> std::io::Result<()> {
    shaders.sort_by_key(|s| s.key);
    let mut entries = Vec::with_capacity(shaders.len() * ENTRY_SIZE);
    let (mut binds, mut mods) = (Vec::new(), Vec::new());
    let mut pieces: Vec<(u64, &[u8])> = Vec::new();
    let mut len = 0u64;
    let (mut nb, mut nm) = (0u32, 0u32);
    for s in shaders.iter() {
        let mut put = |b| {
            len = len.next_multiple_of(16);
            let off = len;
            pieces.push((off, b));
            len += b.len() as u64;
            off
        };
        let c1_off = if s.c1.is_empty() { 0 } else { put(&s.c1[..]) };
        let (b0, m0) = (nb, nm);
        for m in &s.modules {
            let off = put(&m.data[..]);
            mods.extend((off as u32).to_le_bytes());
            mods.extend(m.size.to_le_bytes());
            mods.extend((m.data.len() as u32).to_le_bytes());
            mods.push(m.variant as u8);
            mods.push(m.codec);
            mods.extend(((off >> 32) as u16).to_le_bytes());
            nm += 1;
        }
        binds.extend_from_slice(&s.binds);
        nb += (s.binds.len() / BIND_SIZE) as u32;
        let mut e = s.entry;
        for (o, v) in POS.into_iter().zip([m0, b0, c1_off as u32, (c1_off >> 32) as u32]) {
            e[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        entries.extend(e);
    }
    debug_assert_eq!(mods.len(), nm as usize * MOD_SIZE);
    let eo = HEADER_SIZE;
    let bo = eo + entries.len();
    let mo = bo + binds.len();
    let tables_end = mo + mods.len();
    let blob_off = tables_end.next_multiple_of(16);
    let pad = |s: &str, n: usize| {
        let mut v = s.as_bytes().to_vec();
        v.resize(n, 0);
        v
    };
    let mut head = Vec::with_capacity(HEADER_SIZE);
    head.extend(LIB_MAGIC.to_le_bytes());
    head.extend(LIB_VERSION.to_le_bytes());
    for s in [header.chain, header.vk_chain, header.game, header.inputs] {
        head.extend(pad(s, 16));
    }
    for v in [shaders.len(), eo, nb as usize, bo, nm as usize, mo] {
        head.extend((v as u32).to_le_bytes());
    }
    head.extend((blob_off as u64).to_le_bytes());
    head.extend(len.to_le_bytes());
    head.extend(64u16.to_le_bytes()); // subgroup size
    head.extend(64u16.to_le_bytes()); // storage buffer alignment
    head.extend(pad(header.abi, 12));
    debug_assert_eq!(head.len(), HEADER_SIZE);
    for part in [&head, &entries, &binds, &mods] {
        w.write_all(part)?;
    }
    w.write_all(&[0; 16][..blob_off - tables_end])?;
    let mut pos = 0u64;
    for (off, b) in pieces {
        w.write_all(&[0; 16][..(off - pos) as usize])?;
        w.write_all(b)?;
        pos = off + b.len() as u64;
    }
    Ok(())
}
