//! The programs prepared before they are drawn (`vka_pso.c`, "programs prepared before they are drawn"):
//! the profile's pairs and program list, the programs the game sets that the lists lack, and the stamp
//! that says how far the lists were compiled into the shader parts' cache.
//!
//! A program is its stage keys as `nvnProgramSetShaders` makes them, and the state its shader parts are
//! keyed by when a draw asked for other than the usual: all zero, one sample. 64 bytes in the learned
//! programs' file, and the same in the profile's.
//!
//! [`Program::hash`] is free of the stages' order, so the same program set in another order is one.

use super::key::{fnv, GKey, FNV0};
use super::state::FS_RETYPE;

/// `prec`: a program's stage keys and the state its parts are keyed by. 64 bytes in the file.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Program {
    /// The stages' keys, as `nvnProgramSetShaders` makes them.
    pub md: [[u8; 8]; 6],
    /// How many stages.
    pub n: u8,
    pub fs_variant: u8,
    pub alpha_func: u8,
    pub a2c: u8,
    pub samples: u8,
    pub depth_clamp: u8,
    pub poly_mode: u8,
    pub pad: u8,
    pub vin_u: u32,
    pub vin_s: u32,
}

const _: () = {
    assert!(std::mem::size_of::<Program>() == 64);
    assert!(std::mem::offset_of!(Program, md) == 0);
    assert!(std::mem::offset_of!(Program, n) == 48);
    assert!(std::mem::offset_of!(Program, fs_variant) == 49);
    assert!(std::mem::offset_of!(Program, vin_u) == 56);
    assert!(std::mem::offset_of!(Program, vin_s) == 60);
};

/// `pstamp`: how far the lists were compiled into the cache file, for which library and pairs.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stamp {
    pub magic: u64,
    pub lib: u64,
    pub pairs_id: u64,
    pub pairs_done: u32,
    pub learn_done: u32,
    pub depth_zero: u32,
    pub learn_main: u32,
}

const _: () = {
    assert!(std::mem::size_of::<Stamp>() == 40);
    assert!(std::mem::offset_of!(Stamp, magic) == 0);
    assert!(std::mem::offset_of!(Stamp, lib) == 8);
    assert!(std::mem::offset_of!(Stamp, pairs_id) == 16);
    assert!(std::mem::offset_of!(Stamp, pairs_done) == 24);
    assert!(std::mem::offset_of!(Stamp, learn_done) == 28);
    assert!(std::mem::offset_of!(Stamp, depth_zero) == 32);
    assert!(std::mem::offset_of!(Stamp, learn_main) == 36);
};

impl Stamp {
    /// A stamp of the file's bytes.
    pub fn from_bytes(b: &[u8; 40]) -> Stamp {
        // SAFETY: b has 40 bytes, a whole Stamp.
        unsafe { std::ptr::read_unaligned(b.as_ptr() as *const Stamp) }
    }

    /// Its bytes.
    pub fn bytes(&self) -> [u8; 40] {
        let mut b = [0u8; 40];
        // SAFETY: Stamp is repr(C) of 40 bytes.
        unsafe { std::ptr::copy_nonoverlapping(self as *const Stamp as *const u8, b.as_mut_ptr(), 40) };
        b
    }
}

/// `PSTAMP_MAGIC`.
pub const MAGIC: u64 = 0x3250_5247_5054_4e50;
/// `PSTAMP_LM_SET`: `learn_main` was written by a host with the in-game cache.
pub const LM_SET: u32 = 0x8000_0000;

impl Program {
    /// A program of the file's bytes.
    pub fn from_bytes(b: &[u8; 64]) -> Program {
        // SAFETY: b has 64 bytes, a whole Program.
        unsafe { std::ptr::read_unaligned(b.as_ptr() as *const Program) }
    }

    /// Its bytes.
    pub fn bytes(&self) -> [u8; 64] {
        let mut b = [0u8; 64];
        // SAFETY: Program is repr(C) of 64 bytes.
        unsafe { std::ptr::copy_nonoverlapping(self as *const Program as *const u8, b.as_mut_ptr(), 64) };
        b
    }

    /// `prec_hash`: free of the stages' order, and 0 counted as 1.
    pub fn hash(&self) -> u64 {
        let mut h = 0u64;
        for i in 0..(self.n as usize).min(6) {
            h = h.wrapping_add(fnv(&self.md[i], FNV0).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        }
        // The state from `fs_variant` on, counted as zero when none of it is set.
        let b = self.bytes();
        let tail = &b[std::mem::offset_of!(Program, fs_variant)..];
        let any = self.fs_variant as u64 | self.alpha_func as u64 | self.a2c as u64 | self.depth_clamp as u64 | self.poly_mode as u64 | self.vin_u as u64 | self.vin_s as u64 | (self.samples > 1) as u64;
        h ^= fnv(tail, FNV0).wrapping_mul(if any != 0 { 1 } else { 0 });
        if h == 0 { 1 } else { h }
    }

    /// `pf_learn_draw`: the program of a draw whose stages have these keys, in the stages' order. None for
    /// the kinds no record holds: textures retyped, outputs retyped by the targets' formats, a geometry
    /// claim, more than six stages.
    pub fn of_draw(keys: &[u64], k: &GKey) -> Option<Program> {
        if k.fs_variant >= FS_RETYPE || k.gs_fx != 0 || keys.len() > 6 || (0..5).any(|i| k.tex_u[i] | k.tex_s[i] != 0) {
            return None;
        }
        let mut p = Program::plain(keys);
        p.fs_variant = k.fs_variant;
        p.alpha_func = k.alpha_func;
        p.a2c = k.a2c;
        p.samples = if k.samples != 0 { k.samples } else { 1 };
        p.depth_clamp = k.depth_clamp;
        p.poly_mode = k.poly_mode;
        p.vin_u = k.vin_u;
        p.vin_s = k.vin_s;
        Some(p)
    }

    /// A program of its stages' keys alone (the first six), with the usual state. A key's bytes are its
    /// 16 hexadecimal digits in reading order, as `nvnProgramSetShaders` makes them: big-endian.
    pub fn plain(keys: &[u64]) -> Program {
        let mut p = Program { samples: 1, ..Program::EMPTY };
        for (md, k) in p.md.iter_mut().zip(keys) {
            *md = k.to_be_bytes();
        }
        p.n = keys.len().min(6) as u8;
        p
    }

    /// All zero.
    pub const EMPTY: Program = Program { md: [[0; 8]; 6], n: 0, fs_variant: 0, alpha_func: 0, a2c: 0, samples: 0, depth_clamp: 0, poly_mode: 0, pad: 0, vin_u: 0, vin_s: 0 };
}

/// What a stamp says about how far the lists are done.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Resume {
    /// The pairs already prepared.
    pub pairs_done: u32,
    /// The learned ones already prepared.
    pub learn_done: u32,
    /// Of `learn_done`, those the main file holds (the rest are in the delta).
    pub learn_main: u32,
    /// The driver starts with the file's bytes. False: it starts empty.
    pub used: bool,
    /// ... and they are another library's or list's, or their stamp is gone: the lists are walked again.
    pub kept: bool,
    /// The depth mode: true is near = 0.
    pub depth_zero: Option<bool>,
}

/// What the stamp says of a cache file of `n` bytes (0: none of this driver's). A file of another library
/// or list is kept up to 640 MiB: the driver keys the parts by their shaders' bytes and state, so the
/// parts of unchanged shaders are found in it. Above, it starts empty, so stale parts cannot pile up.
pub fn resume(st: Option<&Stamp>, lib: u64, pairs_id: u64, n: usize) -> Resume {
    const KEEP_MAX: usize = 640 << 20;
    let mut r = Resume { pairs_done: 0, learn_done: 0, learn_main: 0, used: false, kept: false, depth_zero: None };
    if let Some(s) = st.filter(|s| s.magic == MAGIC) {
        // The last run's depth mode holds whatever the cache.
        r.depth_zero = Some(s.depth_zero != 0);
        if n != 0 && s.lib == lib && s.pairs_id == pairs_id {
            r.used = true;
            r.pairs_done = s.pairs_done;
            r.learn_done = s.learn_done;
            // An older host's stamp has no flag there: all of them are in the main file.
            let lm = if s.learn_main & LM_SET != 0 { s.learn_main & !LM_SET } else { s.learn_done };
            r.learn_main = lm.min(s.learn_done);
            return r;
        }
    }
    r.kept = n != 0 && n <= KEEP_MAX;
    r.used = r.kept;
    r
}

/// `prep_depth_count`: a list's graphics keys counted by `gl_depth`.
pub fn depth_of_list(d: &[u8]) -> Option<bool> {
    let (first, n) = super::list::header(d).ok()?;
    let mut zero = 0u64;
    let mut gl = 0u64;
    let mut rs = super::list::Records::new(d, first);
    let mut got = 0u32;
    while got < n {
        let Some(it) = rs.next() else { break };
        got += 1;
        if !it.ok || it.rec.kind == super::list::CS {
            continue;
        }
        let off = std::mem::offset_of!(GKey, gl_depth);
        if it.kb.len() <= off {
            continue;
        }
        if it.kb[off as usize] != 0 {
            gl += 1;
        } else {
            zero += 1;
        }
    }
    if zero + gl == 0 { None } else { Some(zero > gl) }
}

/// `pp_mark`: the first `upto` programs of this step are in the cache.
pub fn done(upto: u32, base_pairs: u32, np: u32, base_learn: u32) -> (u32, u32) {
    (base_pairs + upto.min(np), base_learn + upto.saturating_sub(np))
}

/// `pp_rec`: the i-th program to prepare, the pairs left then the learned ones left.
pub fn rec(pairs: &[Program], base_pairs: u32, learn: &[Program], base_learn: u32, i: u32) -> Option<Program> {
    let np = pairs.len() as u32 - base_pairs;
    if i < np {
        pairs.get(base_pairs as usize + i as usize).copied()
    } else {
        learn.get(base_learn as usize + (i - np) as usize).copied()
    }
}

/// The profile's programs and the learned ones, and the set of their hashes.
#[derive(Default)]
pub struct Lists {
    /// The pairs and the profile's program list and manifest, as one list.
    pub pairs: Vec<Program>,
    /// The learned programs.
    pub learn: Vec<Program>,
    /// The hashes known.
    set: std::collections::HashSet<u64>,
    /// How many of `learn` the last save wrote.
    pub saved: usize,
}

impl Lists {
    pub fn new() -> Lists {
        Lists::default()
    }

    /// The profile's pairs: 16 bytes a row, the vertex key then the pixel key, each its 16 hexadecimal
    /// digits as bytes.
    pub fn of_pairs(d: &[u8]) -> Vec<Program> {
        d.chunks_exact(16)
            .map(|c| {
                let mut p = Program { n: 2, samples: 1, ..Program::EMPTY };
                p.md[0].copy_from_slice(&c[..8]);
                p.md[1].copy_from_slice(&c[8..]);
                p
            })
            .collect()
    }

    /// The learned programs' file, or the profile's program list or manifest: 64 bytes a record. A record
    /// with more than 6 stages keeps its place with `n` = 0.
    pub fn of_records(d: &[u8]) -> Vec<Program> {
        d.chunks_exact(64)
            .map(|c| {
                let mut p = Program::from_bytes(c.try_into().unwrap());
                if p.n > 6 {
                    p.n = 0;
                }
                p
            })
            .collect()
    }

    /// The profile's programs: the pairs, then its program list and its manifest, as one list. Returns the
    /// list's id: the hash of the pairs' whole rows, and then of the records' as one block; 0 for none.
    pub fn add_pairs(&mut self, pairs: &[u8], programs: &[u8], manifest: &[u8]) -> u64 {
        let whole = |d: &[u8], row: usize| d.len() / row * row;
        let pairs = &pairs[..whole(pairs, 16)];
        let recs = [&programs[..whole(programs, 64)], &manifest[..whole(manifest, 64)]].concat();
        let mut id = 0;
        for (d, l) in [(pairs, Lists::of_pairs(pairs)), (&recs, Lists::of_records(&recs))] {
            if d.is_empty() {
                continue;
            }
            id = fnv(d, if id != 0 { id } else { FNV0 });
            self.set.extend(l.iter().map(Program::hash));
            self.pairs.extend(l);
        }
        id
    }

    /// The learned programs' file.
    pub fn add_learn(&mut self, d: &[u8]) {
        self.learn = Lists::of_records(d);
        self.set.extend(self.learn.iter().map(Program::hash));
        self.saved = self.learn.len();
    }

    /// A program the lists may lack: into the learned list, and its place there. None when it is known.
    pub fn learn(&mut self, p: Program) -> Option<usize> {
        if !self.set.insert(p.hash()) {
            return None;
        }
        self.learn.push(p);
        Some(self.learn.len() - 1)
    }

    /// Whether a program is known.
    pub fn has(&self, h: u64) -> bool {
        self.set.contains(&h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::key::GKey;
    use super::super::list::{header_bytes, CS, GFX};

    fn p(vs: u64, ps: u64) -> Program {
        Program::plain(&[vs, ps])
    }

    #[test]
    fn a_program_is_the_c_record() {
        assert_eq!(std::mem::size_of::<Program>(), 64);
        assert_eq!(std::mem::size_of::<Stamp>(), 40);
        let q = p(0x1111_2222_3333_4444, 0x5555_6666_7777_8888);
        assert_eq!(q.n, 2);
        assert_eq!(q.samples, 1);
        // 64 bytes in and out again.
        assert_eq!(Program::from_bytes(&q.bytes()), q);
        let st = Stamp { magic: MAGIC, lib: 7, pairs_id: 8, pairs_done: 9, learn_done: 10, depth_zero: 1, learn_main: 11 };
        assert_eq!(Stamp::from_bytes(&st.bytes()), st);
    }

    #[test]
    fn the_hash_is_free_of_the_stages_order() {
        // `prec_hash` sums the stages' hashes, so the order they were set in does not matter.
        let a = p(1, 2);
        let mut b = p(1, 2);
        b.md.swap(0, 1);
        assert_eq!(a.hash(), b.hash());
        // A different program with a different state is a different hash.
        let mut other = p(1, 2);
        other.a2c = 1;
        assert_ne!(p(1, 2).hash(), other.hash());
        // Zero counted as 1: a program with no stages is not the zero hash.
        assert_eq!(Program::plain(&[]).hash(), 1);
        // The state counts only when some of it is set.
        let mut st = p(1, 2);
        st.a2c = 1;
        assert_ne!(p(1, 2).hash(), st.hash());
    }

    #[test]
    fn of_draw_refuses_what_no_record_holds() {
        let k = GKey::ZERO;
        // A retyped fragment shader, a geometry claim, a retyped texture: none is kept.
        let mut r = k;
        r.fs_variant = 4;
        assert!(Program::of_draw(&[1, 2], &r).is_none());
        let mut r = k;
        r.gs_fx = 1;
        assert!(Program::of_draw(&[1, 2], &r).is_none());
        let mut r = k;
        r.tex_u[3] = 1;
        assert!(Program::of_draw(&[1, 2], &r).is_none());
        let mut r = k;
        r.tex_s[0] = 1;
        assert!(Program::of_draw(&[1, 2], &r).is_none());
        // Below all of them it is taken, with the state its parts are keyed by.
        let mut r = k;
        r.fs_variant = 3;
        r.alpha_func = 2;
        r.a2c = 1;
        r.samples = 4;
        r.depth_clamp = 1;
        r.poly_mode = 1;
        r.vin_u = 3;
        r.vin_s = 5;
        let q = Program::of_draw(&[7, 8], &r).unwrap();
        assert_eq!((q.n, q.fs_variant, q.alpha_func, q.a2c, q.samples, q.depth_clamp, q.poly_mode, q.vin_u, q.vin_s), (2, 3, 2, 1, 4, 1, 1, 3, 5));
        // The keys' bytes read as their hexadecimal digits do.
        assert_eq!(Program::of_draw(&[0x0102_0304_0506_0708], &k).unwrap().md[0], [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(Program::of_draw(&[1; 7], &k).is_none());
        assert_eq!(Program::of_draw(&[1; 6], &k).unwrap().n, 6);
        // No samples is one.
        assert_eq!(Program::of_draw(&[7], &k).unwrap().samples, 1);
    }

    #[test]
    fn a_record_of_more_than_six_stages_keeps_its_place_empty() {
        let mut b = [0u8; 64];
        b[48] = 7;
        let l = Lists::of_records(&b);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].n, 0);
        // A whole file of them is read a record at a time.
        assert_eq!(Lists::of_records(&[0u8; 128]).len(), 2);
        // Bytes left over are not a record.
        assert_eq!(Lists::of_records(&[0u8; 70]).len(), 1);
    }

    #[test]
    fn the_pairs_are_one_list_with_the_programs_after_them() {
        let mut l = Lists::new();
        let pd = [1u64, 2u64].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
        let id = l.add_pairs(&pd, &[], &[]);
        assert_eq!(l.pairs.len(), 1);
        assert_eq!(l.pairs[0].n, 2);
        assert_eq!(l.pairs[0].samples, 1);
        assert_ne!(id, 0);
        // The program list chains onto the pairs' id, and its programs join the same list.
        let q = p(3, 4);
        let id2 = l.add_pairs(&[], &q.bytes(), &[]);
        assert_ne!(id2, id);
        assert_eq!(l.pairs.len(), 2);
        // The three files at once: the records are hashed as one block after the pairs.
        let (a, b) = (p(7, 8).bytes(), p(9, 10).bytes());
        let mut l3 = Lists::new();
        let id3 = l3.add_pairs(&[&pd[..], &[1, 2, 3]].concat(), &a, &[&b[..], &[4; 9]].concat());
        assert_eq!(id3, fnv(&[a, b].concat(), fnv(&pd, FNV0)));
        assert_eq!(l3.pairs.len(), 3);
        assert_eq!(Lists::new().add_pairs(&[], &[], &[]), 0);
        assert_eq!(l.pairs[1], q);
        // Both are known by their hash.
        assert!(l.has(q.hash()));
    }

    #[test]
    fn resume_says_how_far_the_lists_are_done() {
        // No stamp: the file is kept up to 640 MiB and walked again, above it nothing is.
        let r = resume(None, 1, 1, 100);
        assert!(r.kept);
        assert_eq!((r.pairs_done, r.learn_done, r.learn_main), (0, 0, 0));
        assert!(r.used);
        let r = resume(None, 1, 1, (640 << 20) + 1);
        assert!(!r.kept && !r.used);
        // A stamp of another library or of another list: kept, walked again.
        let st = Stamp { magic: MAGIC, lib: 9, pairs_id: 9, pairs_done: 5, learn_done: 6, depth_zero: 1, learn_main: LM_SET | 4 };
        let r = resume(Some(&st), 1, 1, 100);
        assert!(r.kept);
        assert_eq!(r.pairs_done, 0);
        // Its own: how far it got, and the depth mode it says.
        let r = resume(Some(&st), 9, 9, 100);
        assert!(!r.kept && r.used);
        assert!(resume(Some(&st), 9, 9, (640 << 20) + 1).used);
        assert_eq!((r.pairs_done, r.learn_done, r.learn_main), (5, 6, 4));
        assert_eq!(r.depth_zero, Some(true));
        // An empty cache holds no stamp's numbers.
        assert_eq!(resume(Some(&st), 9, 9, 0), Resume { pairs_done: 0, learn_done: 0, learn_main: 0, used: false, kept: false, depth_zero: Some(true) });
        // An older stamp has no PSTAMP_LM_SET: all of learn_done is in the main file.
        let old = Stamp { learn_main: 0, ..st };
        assert_eq!(resume(Some(&old), 9, 9, 100).learn_main, 6);
        // More than learn_done is never taken.
        let more = Stamp { learn_main: 99, ..st };
        assert_eq!(resume(Some(&more), 9, 9, 100).learn_main, 6);
    }

    #[test]
    fn the_depth_mode_is_the_majority_of_the_graphics_keys() {
        fn list(gl: &[u8]) -> Vec<u8> {
            let put = |d: &mut Vec<u8>, r: super::super::list::Rec, g: u8| {
                d.extend_from_slice(&r.bytes());
                let mut k = vec![0u8; r.size() - std::mem::size_of::<super::super::list::Rec>()];
                k[std::mem::offset_of!(GKey, samples)] = 1;
                k[std::mem::offset_of!(GKey, gl_depth)] = g;
                d.extend_from_slice(&k);
            };
            let mut d = header_bytes((gl.len() + 1) as u32).to_vec();
            // A compute record first: not a graphics key, and counted by neither.
            put(
                &mut d,
                super::super::list::Rec { kind: CS, bad: 0, inst: [0; 2], klen: std::mem::size_of::<GKey>() as u32, key: [1; 5] },
                0,
            );
            for g in gl {
                put(
                    &mut d,
                    super::super::list::Rec { kind: GFX, bad: 0, inst: [0; 2], klen: std::mem::size_of::<GKey>() as u32, key: [1; 5] },
                    *g,
                );
            }
            d
        }
        assert_eq!(depth_of_list(&list(&[0])), Some(true));
        assert_eq!(depth_of_list(&list(&[0, 1])), Some(false));
        assert_eq!(depth_of_list(&list(&[1, 1, 1, 0])), Some(false));
        // A tie is not a majority: near = -w, as the C's `zero > gl` says.
        assert_eq!(depth_of_list(&list(&[1, 1, 0, 0])), Some(false));
        assert_eq!(depth_of_list(&list(&[1, 0, 0, 0])), Some(true));
        // A list with no graphics keys says nothing.
        assert_eq!(depth_of_list(&list(&[])), None);
        assert_eq!(depth_of_list(&[]), None);
        assert_eq!(depth_of_list(&header_bytes(0).to_vec()), None);
    }

    #[test]
    fn pp_mark_and_pp_rec_walk_the_pairs_then_the_learned() {
        // `pp_mark`: upto under the pairs' count marks the pairs only; over it, the rest is learned.
        assert_eq!(done(3, 10, 12, 4), (13, 4));
        assert_eq!(done(12, 10, 12, 4), (22, 4));
        assert_eq!(done(15, 10, 12, 4), (22, 7));
        // `pp_rec`: the pairs left, then the learned ones left.
        let pairs: Vec<Program> = (0..4u64).map(|i| p(i, i)).collect();
        let learn: Vec<Program> = (0..3u64).map(|i| p(100 + i, 100 + i)).collect();
        assert_eq!(rec(&pairs, 2, &learn, 1, 0), Some(p(2, 2)));
        assert_eq!(rec(&pairs, 2, &learn, 1, 1), Some(p(3, 3)));
        assert_eq!(rec(&pairs, 2, &learn, 1, 2), Some(p(101, 101)));
        assert_eq!(rec(&pairs, 2, &learn, 1, 4), None);
    }

    #[test]
    fn a_program_the_game_sets_goes_into_the_learned_list_once() {
        let mut l = Lists::new();
        let q = p(5, 6);
        assert_eq!(l.learn(q).unwrap(), 0);
        assert_eq!(l.learn(q), None);
        for i in 0..1023u64 {
            assert!(l.learn(p(1000 + i, 0)).is_some());
        }
        assert_eq!(l.learn.len(), 1024);
        assert_eq!(l.learn(p(2000, 0)), None);
        assert_eq!(l.learn(p(1, 0)), Some(1024));
    }
}

