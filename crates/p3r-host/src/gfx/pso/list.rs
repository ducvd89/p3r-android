//! The prewarm list's file format (`vka_pwlist.h`): the pipeline keys a run made, each naming its
//! shaders by library key and its state as [`GKey`] bytes, so one list serves every driver.
//!
//! A list is a header (`NXVKPW2`, the key's size, the record count, the layout fingerprint) and then
//! the records: a [`Rec`], then `klen` bytes of key padded to 8. A host that does not know a kind
//! skips its records and drops them at its next save; a file from another build, a truncated or a
//! damaged one must not reach the pipeline state at all, so every record is checked before use.

use super::key::{fnv, layout, GKey, FNV0};

/// A vertex pipeline: `key[i]` is the shader of stage slot `i` (vertex, fragment, geometry, tess
/// control, tess evaluation).
pub const GFX: u8 = 0;
/// A compute pipeline: `key[0]`, `klen` 0.
pub const CS: u8 = 1;
/// A mesh pipeline: `key[0]` mesh, `key[1]` fragment, `key[2]` task or 0.
pub const MESH: u8 = 2;

/// The enum bounds the check uses.
const TOPO_MAX: u8 = 10; // PATCH_LIST
const POLY_MAX: u8 = 2; // POINT
const LOGIC_MAX: u8 = 15; // SET
const BLENDF_MAX: u8 = 18; // ONE_MINUS_SRC1_ALPHA
const BLENDOP_MAX: u8 = 4; // MAX
const FS_VARIANT_MAX: u8 = 4; // VKA_FS_RETYPE

const MAGIC1: &[u8; 8] = b"NXVKPW1\0";
const MAGIC2: &[u8; 8] = b"NXVKPW2\0";
const HDR1: usize = 16;
const HDR2: usize = 24;

/// One record of a list: its kind, its shaders and the length of its key bytes. `bad` is in memory
/// only (a record the prewarm found broken is marked, and written 0).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rec {
    pub kind: u8,
    pub bad: u8,
    pub inst: [u8; 2],
    pub klen: u32,
    pub key: [u64; 5],
}

impl Rec {
    /// The record and its key bytes padded to 8.
    pub fn size(&self) -> usize {
        std::mem::size_of::<Rec>() + ((self.klen as usize + 7) & !7)
    }

    /// A record's identity: its kind, its shaders and its key bytes, `bad` counted as 0.
    pub fn hash(&self, kb: &[u8]) -> u64 {
        let mut c = *self;
        c.bad = 0;
        let n = (self.klen as usize).min(kb.len());
        fnv(&kb[..n], fnv(&c.bytes(), FNV0))
    }

    /// A record of a file before it is used: a file from another build, a truncated or a damaged one
    /// must not reach the pipeline state (an `ncolor` of 200 would index past `cfmt[8]`).
    pub fn ok(&self, kb: &[u8]) -> bool {
        if self.kind > MESH || self.key[0] == 0 || self.klen > std::mem::size_of::<GKey>() as u32 {
            return false;
        }
        if self.kind == CS {
            // 16: the retyped images' masks {umask, smask}; 40: with {fmask, h4mask, h2mask}.
            return self.klen == 0 || self.klen == 16 || self.klen == 40;
        }
        if self.kind == MESH && (self.key[1] == 0 || self.key[3] != 0 || self.key[4] != 0 || self.inst[0] != 0 || self.inst[1] != 0) {
            return false;
        }
        // Only the record's own bytes: what follows them is the next record.
        let k = GKey::from_bytes(&kb[..(self.klen as usize).min(kb.len())]);
        if self.klen < std::mem::offset_of!(GKey, va) as u32 {
            return false;
        }
        if k.ncolor > 8 || k.fs_variant > FS_VARIANT_MAX || !(k.samples == 1 || k.samples == 2 || k.samples == 4 || k.samples == 8) {
            return false;
        }
        if k.topo > TOPO_MAX || k.poly_mode > POLY_MAX || k.alpha_func > 8 || k.logic_op > LOGIC_MAX {
            return false;
        }
        if k.depth_clamp > 1 || k.a2c > 1 || k.logic_en > 1 || k.gl_depth > 1 || k.gs_fx > 1 || k.vin_static > 1 {
            return false;
        }
        // A patch list's control points (1-32), none otherwise.
        if k.patch_cp > 32 || (k.patch_cp != 0) != (k.topo == TOPO_MAX) || k.pad_tess[0] | k.pad_tess[1] | k.pad_tess[2] != 0 {
            return false;
        }
        for a in k.att {
            if a.en > 1 || a.src > BLENDF_MAX || a.dst > BLENDF_MAX || a.srca > BLENDF_MAX || a.dsta > BLENDF_MAX || a.op > BLENDOP_MAX || a.opa > BLENDOP_MAX {
                return false;
            }
        }
        if k.vin_static != 0 {
            for v in k.va {
                if v.used > 1 || (v.used != 0 && v.binding > 32) {
                    return false;
                }
            }
            for b in k.vb {
                if b.used > 1 {
                    return false;
                }
            }
        }
        true
    }

    pub fn bytes(&self) -> [u8; 48] {
        let mut b = [0u8; 48];
        // SAFETY: Rec is repr(C) of 48 bytes with no padding beyond its declared pads.
        unsafe { std::ptr::copy_nonoverlapping(self as *const Rec as *const u8, b.as_mut_ptr(), 48) };
        b
    }

    pub fn from_bytes(b: &[u8; 48]) -> Rec {
        // SAFETY: b has 48 bytes, a whole Rec.
        unsafe { std::ptr::read_unaligned(b.as_ptr() as *const Rec) }
    }
}

/// Why a list's header is not read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// Shorter than a header.
    Short,
    /// Neither magic.
    Format,
    /// Another key size or another key layout.
    Layout,
}

/// A list's header: where its records start and how many it says it has.
pub fn header(d: &[u8]) -> Result<(usize, u32), Refused> {
    if d.len() < HDR1 {
        return Err(Refused::Short);
    }
    let mut h = [0u8; HDR2];
    h[..d.len().min(HDR2)].copy_from_slice(&d[..d.len().min(HDR2)]);
    let v2 = &h[..8] == MAGIC2 && d.len() >= HDR2;
    let v1 = &h[..8] == MAGIC1;
    if !v1 && !v2 {
        return Err(Refused::Format);
    }
    let gkey_size = u32::from_le_bytes(h[8..12].try_into().unwrap());
    let n = u32::from_le_bytes(h[12..16].try_into().unwrap());
    if gkey_size != std::mem::size_of::<GKey>() as u32 || (v2 && u32::from_le_bytes(h[16..20].try_into().unwrap()) != layout()) {
        return Err(Refused::Layout);
    }
    Ok((if v2 { HDR2 } else { HDR1 }, n))
}

/// A list's header as a save writes it.
pub fn header_bytes(n: u32) -> [u8; 24] {
    let mut b = [0u8; 24];
    b[..8].copy_from_slice(MAGIC2);
    b[8..12].copy_from_slice(&(std::mem::size_of::<GKey>() as u32).to_le_bytes());
    b[12..16].copy_from_slice(&n.to_le_bytes());
    b[16..20].copy_from_slice(&layout().to_le_bytes());
    b
}

/// One record of a list, with its key bytes and whether it passed [`Rec::ok`].
#[derive(Clone, Copy)]
pub struct Item<'a> {
    pub at: usize,
    pub rec: Rec,
    pub kb: &'a [u8],
    pub ok: bool,
}

/// A list's records from `first` on. It ends at a record whose size runs past the data: the rest is
/// not trustworthy and not read.
pub struct Records<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Records<'a> {
    pub fn new(d: &'a [u8], first: usize) -> Records<'a> {
        Records { d, at: first }
    }

    /// Where the next record would start.
    pub fn at(&self) -> usize {
        self.at
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Item<'a>;

    fn next(&mut self) -> Option<Item<'a>> {
        if self.at + std::mem::size_of::<Rec>() > self.d.len() {
            return None;
        }
        let rec = Rec::from_bytes(self.d[self.at..self.at + std::mem::size_of::<Rec>()].try_into().unwrap());
        if rec.klen > std::mem::size_of::<GKey>() as u32 || self.at + rec.size() > self.d.len() {
            return None;
        }
        let kb = &self.d[self.at + std::mem::size_of::<Rec>()..][..rec.klen as usize];
        let ok = rec.ok(kb);
        let at = self.at;
        self.at += rec.size();
        Some(Item { at, rec, kb, ok })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(kind: u8, klen: u32, key: [u64; 5]) -> Rec {
        Rec { kind, bad: 0, inst: [0; 2], klen, key }
    }

    #[test]
    fn record_is_forty_eight_bytes_and_pads_its_key() {
        assert_eq!(std::mem::size_of::<Rec>(), 48);
        let r = rec(GFX, 0, [1, 2, 3, 4, 5]);
        assert_eq!(r.size(), 48);
        let r = rec(GFX, 1, [1, 0, 0, 0, 0]);
        assert_eq!(r.size(), 56);
        let r = rec(GFX, 8, [1, 0, 0, 0, 0]);
        assert_eq!(r.size(), 56);
        let r = rec(GFX, 9, [1, 0, 0, 0, 0]);
        assert_eq!(r.size(), 64);
        assert_eq!(Rec::from_bytes(&r.bytes()), r);
    }

    #[test]
    fn hash_ignores_bad_and_depends_on_the_key() {
        let kb = [7u8; 992];
        let a = rec(GFX, 212, [1, 2, 0, 0, 0]);
        let mut b = a;
        b.bad = 1;
        assert_eq!(a.hash(&kb), b.hash(&kb));
        let mut c = a;
        c.key[4] = 9;
        assert_ne!(a.hash(&kb), c.hash(&kb));
        // The hash takes klen bytes of the key, not the slice it is given.
        assert_eq!(a.hash(&kb), a.hash(&kb[..500]));
        let mut d = a;
        d.klen = 213;
        assert_ne!(a.hash(&kb), d.hash(&kb));
    }

    #[test]
    fn a_record_is_checked_against_the_key() {
        let mut kb = [0u8; 992];
        kb[40] = 1; // ncolor
        kb[41] = 1; // samples
        let r = rec(GFX, 212, [1, 2, 0, 0, 0]);
        assert!(r.ok(&kb));
        kb[40] = 9;
        assert!(!r.ok(&kb));
        kb[40] = 1;
        kb[42] = 11; // topo
        assert!(!r.ok(&kb));
        kb[42] = 0;
        kb[41] = 3; // samples
        assert!(!r.ok(&kb));
        kb[41] = 4;
        assert!(r.ok(&kb));
        // A key too short for the vertex input does not say whether the attributes are static.
        assert!(!rec(GFX, 208, [1, 0, 0, 0, 0]).ok(&kb));
        assert!(!rec(GFX, 212, [0, 0, 0, 0, 0]).ok(&kb));
        assert!(!rec(3, 212, [1, 0, 0, 0, 0]).ok(&kb));
        // A compute record has no key bytes but the retyped masks.
        assert!(rec(CS, 0, [1, 0, 0, 0, 0]).ok(&kb));
        assert!(rec(CS, 16, [1, 0, 0, 0, 0]).ok(&kb));
        assert!(rec(CS, 40, [1, 0, 0, 0, 0]).ok(&kb));
        assert!(!rec(CS, 8, [1, 0, 0, 0, 0]).ok(&kb));
        // A mesh record: mesh, fragment, task; never instanced.
        assert!(rec(MESH, 212, [1, 2, 3, 0, 0]).ok(&kb));
        assert!(!rec(MESH, 212, [1, 0, 3, 0, 0]).ok(&kb));
        assert!(!rec(MESH, 212, [1, 2, 0, 4, 0]).ok(&kb));
        assert!(!rec(MESH, 212, [1, 2, 0, 0, 5]).ok(&kb));
        let mut inst = rec(MESH, 212, [1, 2, 3, 0, 0]);
        inst.inst[1] = 1;
        assert!(!inst.ok(&kb));
        // A patch list's control points.
        kb[42] = TOPO_MAX;
        assert!(!r.ok(&kb));
        kb[60] = 4;
        assert!(r.ok(&kb));
        kb[60] = 33;
        assert!(!r.ok(&kb));
        kb[60] = 0;
        kb[61] = 1;
        assert!(!r.ok(&kb));
        kb[61] = 0;
        // Not a patch list: no control points, and the padding stays zero.
        kb[42] = 0;
        kb[60] = 1;
        assert!(!r.ok(&kb));
        kb[60] = 0;
        assert!(r.ok(&kb));
        // Static vertex input: the attributes and bindings are checked, those the record holds.
        kb[208] = 1;
        kb[596 + 8] = 2;
        assert!(r.ok(&kb));
        kb[596 + 8] = 0;
        let r = rec(GFX, 992, [1, 0, 0, 0, 0]);
        assert!(r.ok(&kb));
        kb[212 + 8] = 33; // va[0].binding
        kb[212 + 9] = 1; // va[0].used
        assert!(!r.ok(&kb));
        kb[212 + 8] = 32;
        assert!(r.ok(&kb));
        kb[596 + 8] = 2; // vb[0].used
        assert!(!r.ok(&kb));
    }

    #[test]
    fn header_reads_both_magics() {
        let h = header_bytes(3);
        assert_eq!(header(&h), Ok((24, 3)));
        // An NXVKPW1 list: no layout, and its records start after 16 bytes.
        let mut h1 = [0u8; 24];
        h1[..8].copy_from_slice(MAGIC1);
        h1[8..12].copy_from_slice(&992u32.to_le_bytes());
        h1[12..16].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(header(&h1), Ok((16, 7)));
        assert_eq!(header(&h[..15]), Err(Refused::Short));
        let mut bad = h;
        bad[0] = b'X';
        assert_eq!(header(&bad), Err(Refused::Format));
        let mut bad = h;
        bad[8..12].copy_from_slice(&991u32.to_le_bytes());
        assert_eq!(header(&bad), Err(Refused::Layout));
        let mut bad = h;
        bad[16] ^= 1;
        assert_eq!(header(&bad), Err(Refused::Layout));
        // NXVKPW2 shorter than its own header is not a v2 list.
        assert_eq!(header(&h1[..16]), Ok((16, 7)));
    }

    #[test]
    fn records_run_to_the_end_and_stop_at_a_cut_one() {
        let mut d = header_bytes(2).to_vec();
        let mut kb = [0u8; 992];
        kb[40] = 1;
        kb[41] = 1;
        let r = rec(GFX, 212, [1, 2, 0, 0, 0]);
        d.extend_from_slice(&r.bytes());
        d.extend_from_slice(&kb[..212]);
        d.extend_from_slice(&[0u8; 4]);
        let r2 = rec(CS, 0, [9, 0, 0, 0, 0]);
        d.extend_from_slice(&r2.bytes());
        let mut rs = Records::new(&d, 24);
        assert_eq!(rs.at(), 24);
        let i = rs.next().unwrap();
        assert_eq!(i.at, 24);
        assert_eq!(i.rec, r);
        assert!(i.ok);
        // The record and its 212 key bytes padded to 8: 48 + 216.
        assert_eq!(r.size(), 264);
        assert_eq!(rs.at(), 24 + 264);
        let i = rs.next().unwrap();
        assert_eq!(i.rec, r2);
        assert!(i.ok);
        assert_eq!(rs.at(), d.len());
        assert!(rs.next().is_none());
        // A record whose size runs past the data ends the list, and the rest is not read.
        let cut = d.len() - 4;
        let mut rs = Records::new(&d[..cut], 24);
        assert!(rs.next().is_some());
        assert!(rs.next().is_none());
        assert_eq!(rs.at(), 24 + 264);
        // A record with a key longer than the key itself ends the list too.
        let mut bad = header_bytes(1).to_vec();
        let r = rec(GFX, 993, [1, 0, 0, 0, 0]);
        bad.extend_from_slice(&r.bytes());
        let mut rs = Records::new(&bad, 24);
        assert!(rs.next().is_none());
    }
}

/// The prewarm list at run time (`vka_pso.c`, `pw_note`, `pw_explain`, `sw_used`, `pf_learn_draw`): the
/// pipelines a run made while the game ran, and those a draw or dispatch then used. The bodies are in
/// [`super::ahead`], [`super::learned`] and [`super::prepare`].
pub mod live {
    use super::GKey;
    use super::super::learned;
    use crate::gfx::shader::types::{Shader, NSTAGE};
    use std::ffi::{c_void, CStr};
    use std::sync::atomic::AtomicI32;

    /// `g_pw_running`: the prewarm threads running, for [`super::store::waiting`].
    pub static PW_RUNNING: AtomicI32 = AtomicI32::new(0);

    /// This thread's list record, as `Entry::new` takes it when it makes one ahead.
    pub fn sw_h() -> u64 {
        learned::sw_h()
    }

    /// `pw_note`: a pipeline of this run, of kind `kind` (0 graphics, 1 compute), its stages `sh`, its
    /// key bytes `kb` of `klen`.
    #[cfg(all(target_os = "android", not(test)))]
    pub fn note(kind: i32, sh: &[*mut Shader; 5], kb: *const c_void, klen: u32) {
        super::super::ahead::live::note(kind, sh, kb, klen);
    }

    /// `pw_explain`: the same, with the time it took in ms, whether it was linked from parts, and where
    /// it was made.
    #[cfg(all(target_os = "android", not(test)))]
    pub fn explain(kind: i32, sh: &[*mut Shader; 5], k: &GKey, klen: u32, ms: f64, linked: i32, where_: &CStr) {
        super::super::ahead::live::explain(kind, sh, k, klen, ms, linked, where_);
    }

    /// `sw_run_add`: a pipeline made ahead from the list, used by a draw or dispatch.
    pub fn sw_run_add(h: u64) {
        if h != 0 && learned::on() {
            learned::run_add(h, false);
        }
    }

    /// `pf_learn_draw`: a draw whose shader parts the cache lacked, into the learned list.
    #[cfg(all(target_os = "android", not(test)))]
    pub fn learn_draw(sh: &[*mut Shader; NSTAGE], k: &GKey) {
        super::super::prepare::learn_draw(sh, k);
    }
}

