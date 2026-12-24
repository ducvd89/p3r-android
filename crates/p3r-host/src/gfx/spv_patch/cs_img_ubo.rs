//! Compute shaders whose bindless storage image handles come from constant byte offsets of a buffer whose
//! address is in the constant buffer (`c0[33 + reg]`). The translator cannot trace through those global
//! loads, so it emits a 32-element storage image array that the build marks as unbound. Each access chain
//! into it that is resolved here becomes a scalar storage image variable at a set 0 binding, which the
//! replay binds from the handle at (`reg`, `off`).

use super::spv::{Emit, Ids, Module, Rewrite, dec, header, head, is_access_chain, op, refuse, sc};

const GLSL_U_MIN: u32 = 38;
const GLSL_S_MIN: u32 = 39;
const MAX_SITES: usize = 32;

/// The C's `vka_csimg_site`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub binding: u32,
    pub orig_bind: u32,
    pub ubo_reg: i16,
    pub ubo_off: u16,
    pub writes: u8,
}

/// What the module's bindings are.
#[derive(Clone, Copy)]
pub struct Bindings<'a> {
    /// Bindings of the buffers read through an address, and the register of each.
    pub uboptr: &'a [u32],
    pub uboptr_regs: &'a [i16],
    pub c0: u32,
    /// Bindings of the arrays the build marked unbound.
    pub noslot: &'a [u32],
    /// Bindings below 64 that are taken.
    pub used: u64,
}

/// The module's definitions that an image index or a handle offset is traced through.
struct Defs<'m, 'a> {
    m: &'m Module<'a>,
    at: Ids<'m, usize>,
    constant: Ids<'m, Option<u32>>,
    c0: u32,
}

impl Defs<'_, '_> {
    /// The instruction that defines `id`: its opcode and words.
    fn of(&self, id: u32) -> Option<(u32, &[u32])> {
        let at = self.at.peek(id);
        if at == 0 {
            return None;
        }
        let x = self.m.inst(at).ok()?;
        Some((x.op, self.m.words(x)))
    }

    fn value(&self, id: u32) -> Option<u32> {
        self.constant.peek(id)
    }

    /// The other operand of a mask, when one is a constant.
    fn unmasked(&self, d: &[u32]) -> Option<u32> {
        if self.value(d[4]).is_some() {
            Some(d[3])
        } else if self.value(d[3]).is_some() {
            Some(d[4])
        } else {
            None
        }
    }

    /// `{c0, 0, <word>, 0}`: the constant buffer word an access chain reads.
    fn c0_word(&self, d: &[u32]) -> Option<u32> {
        (d.len() == 7 && d[3] == self.c0 && self.value(d[4]) == Some(0) && self.value(d[6]) == Some(0)).then(|| self.value(d[5]))?
    }

    /// The c0 word a value was loaded from, through bit-casts, a load and the mask that aligns an address
    /// down to the storage buffer alignment.
    fn c0_source(&self, mut id: u32) -> Option<u32> {
        for _ in 0..8 {
            let (o, d) = self.of(id)?;
            match (o, d.len()) {
                (op::BITCAST, 4) | (op::LOAD, 4..) => id = d[3],
                (op::BITWISE_AND, 5) => id = self.unmasked(d)?,
                (op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN, _) => return self.c0_word(d),
                _ => return None,
            }
        }
        None
    }

    /// The byte offset behind `buffer[index]`: `((c0[33 + reg] + off) - base) >> 2`.
    fn offset(&self, mut id: u32, reg: i16) -> Option<u32> {
        let word = 33 + i32::from(reg);
        let (mut off, mut sub, mut shifted) = (0u32, 0, false);
        for _ in 0..12 {
            let (o, d) = self.of(id)?;
            match (o, d.len()) {
                (op::BITCAST, 4) | (op::LOAD, 4..) => id = d[3],
                (op::SHIFT_RIGHT_LOGICAL, 5) if self.value(d[4]) == Some(2) => {
                    shifted = true;
                    id = d[3];
                }
                // (base + off) - base: the subtrahend is checked below
                (op::I_SUB, 5) if sub == 0 => (sub, id) = (d[4], d[3]),
                (op::I_ADD, 5) => {
                    let (c, rest) = match (self.value(d[4]), self.value(d[3])) {
                        (Some(c), _) => (c, d[3]),
                        (None, Some(c)) => (c, d[4]),
                        _ => return None,
                    };
                    off = off.wrapping_add(c);
                    id = rest;
                }
                (op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN, _) => {
                    let ok = self.c0_word(d) == Some(word as u32)
                        && shifted
                        && off <= 0xFFFF
                        && (sub == 0 || self.c0_source(sub).map(|w| w as i32) == Some(word));
                    return ok.then_some(off);
                }
                _ => return None,
            }
        }
        None
    }

    /// (`reg`, byte offset) of the handle an image array is indexed by.
    fn handle(&self, mut id: u32, uboptr_reg: &Ids<Option<i16>>) -> Option<(i16, u32)> {
        for _ in 0..16 {
            let (o, d) = self.of(id)?;
            match (o, d.len()) {
                (op::BITCAST, 4) | (op::LOAD, 4..) => id = d[3],
                (op::EXT_INST, 7) if d[4] == GLSL_U_MIN || d[4] == GLSL_S_MIN => {
                    id = if self.value(d[5]).is_some() { d[6] } else { d[5] };
                }
                (op::BITWISE_AND, 5) => id = self.unmasked(d)?,
                (op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN, 6) => {
                    let reg = uboptr_reg.peek(d[3])?;
                    return self.offset(d[5], reg).map(|off| (reg, off));
                }
                _ => return None,
            }
        }
        None
    }
}

/// `Ok(Some((module, sites)))`; `Ok(None)` when no access is resolved.
pub fn rewrite(w: &[u32], b: &Bindings, max_sites: usize) -> Result<Option<(Vec<u32>, Vec<Site>)>, String> {
    let Ok(m) = Module::open(w) else { return Ok(None) };
    if m.bound() == 0 || m.bound() > 0x3fffff || b.uboptr.is_empty() || b.noslot.is_empty() || max_sites == 0 {
        return Ok(None);
    }
    let mut sites = Vec::new();
    let r = run(&m, b, max_sites.min(MAX_SITES), &mut sites);
    m.done(r).map(|o| o.map(|o| (o, sites)))
}

fn run(m: &Module, b: &Bindings, max_sites: usize, sites: &mut Vec<Site>) -> Rewrite {
    let bound = m.bound();
    let mut dset = m.ids(None::<u32>)?;
    let mut dbind = m.ids(None::<u32>)?;
    let mut is_int32 = m.ids(false)?;
    let mut uboptr_reg = m.ids(None::<i16>)?;
    let mut noslot = m.ids(false)?;
    let mut defs = Defs { m, at: m.ids(0usize)?, constant: m.ids(None)?, c0: 0 };
    let (mut first_annot, mut first_fn) = (0, 0);
    let mut used = b.used;
    for x in m.insts(5) {
        let Ok(x) = x else { refuse!("malformed module") };
        let a = |k| m.at(x.i + k);
        if first_annot == 0
            && matches!(x.op, op::DECORATE | op::MEMBER_DECORATE | op::DECORATE_ID | op::DECORATE_STRING | op::MEMBER_DECORATE_STRING)
        {
            first_annot = x.i;
        }
        if first_fn == 0 && x.op == op::FUNCTION {
            first_fn = x.i;
        }
        match x.op {
            op::DECORATE if x.len >= 4 && a(1) < bound => {
                if a(2) == dec::DESCRIPTOR_SET {
                    dset.set(a(1), Some(a(3)));
                } else if a(2) == dec::BINDING {
                    dbind.set(a(1), Some(a(3)));
                }
            }
            op::TYPE_INT if x.len >= 4 && a(1) < bound && a(2) == 32 => is_int32.set(a(1), true),
            op::CONSTANT if x.len == 4 && a(1) < bound && a(2) < bound && is_int32.get(a(1)) => defs.constant.set(a(2), Some(a(3))),
            op::VARIABLE if x.len >= 4 && a(2) < bound => {
                let id = a(2);
                if let (Some(0), Some(binding)) = (dset.get(id), dbind.get(id)) {
                    if binding == b.c0 {
                        defs.c0 = id;
                    }
                    for (&at, &reg) in b.uboptr.iter().zip(b.uboptr_regs) {
                        if at == binding {
                            uboptr_reg.set(id, (reg >= 0).then_some(reg));
                        }
                    }
                    if a(3) == sc::UNIFORM_CONSTANT && b.noslot.iter().take(128).any(|&at| at == binding) {
                        noslot.set(id, true);
                    }
                }
            }
            op::LOAD
            | op::ACCESS_CHAIN
            | op::IN_BOUNDS_ACCESS_CHAIN
            | op::BITCAST
            | op::I_ADD
            | op::I_SUB
            | op::SHIFT_RIGHT_LOGICAL
            | op::BITWISE_AND
            | op::EXT_INST
                if first_fn != 0 && x.len >= 3 && a(2) < bound =>
            {
                defs.at.set(a(2), x.i)
            }
            _ => {}
        }
    }
    if first_fn == 0 || first_annot == 0 || defs.c0 == 0 {
        return Ok(None);
    }
    let into_array = |x: super::spv::Inst| is_access_chain(x.op) && x.len == 5 && noslot.peek(m.at(x.i + 3));
    // every use of the arrays in a function must be a one-index access chain
    let mut bad = m.ids(false)?;
    for x in m.insts(first_fn) {
        let x = x?;
        if into_array(x) {
            continue;
        }
        for k in 1..x.len {
            let id = m.at(x.i + k);
            if !(x.op == op::EXT_INST && k == 4) && noslot.peek(id) {
                bad.set(id, true);
            }
        }
    }
    // trace each chain's index to (register, offset)
    let mut found: Vec<(Site, u32, u32)> = Vec::new(); // (site, pointer type, array variable)
    let mut chain_site = m.ids(0u8)?; // 1 + site of a chain to rewrite
    for x in m.insts(first_fn) {
        let x = x?;
        if !into_array(x) || m.at(x.i + 2) >= bound {
            continue;
        }
        let (ptr_type, chain, var, index) = (m.at(x.i + 1), m.at(x.i + 2), m.at(x.i + 3), m.at(x.i + 4));
        if bad.get(var) {
            continue;
        }
        let Some((reg, off)) = defs.handle(index, &uboptr_reg) else {
            bad.set(var, true);
            continue;
        };
        let off = off as u16;
        let k = match found.iter().position(|(s, _, v)| *v == var && s.ubo_reg == reg && s.ubo_off == off) {
            Some(k) => k,
            None => {
                let orig = dbind.get(var).unwrap_or(u32::MAX);
                // the array's own binding serves its first site; the others take free ones
                let binding = if found.len() >= max_sites {
                    None
                } else if found.iter().any(|(s, _, _)| s.orig_bind == orig) {
                    (0..64u32).find(|&n| used >> n & 1 == 0).inspect(|&n| used |= 1 << n)
                } else {
                    Some(orig)
                };
                let Some(binding) = binding else {
                    bad.set(var, true);
                    continue;
                };
                found.push((Site { binding, orig_bind: orig, ubo_reg: reg, ubo_off: off, writes: 0 }, ptr_type, var));
                found.len() - 1
            }
        };
        chain_site.set(chain, k as u8 + 1);
    }
    // an array with any chain left unresolved keeps all of them
    let mut dead = m.ids(false)?; // array variables that go
    let mut kept: Vec<(u32, u32)> = Vec::new(); // (pointer type, new variable)
    let mut remap = [0u8; MAX_SITES];
    for (k, &(site, ptr_type, var)) in found.iter().enumerate() {
        if bad.get(var) {
            continue;
        }
        dead.set(var, true);
        sites.push(site);
        kept.push((ptr_type, bound + kept.len() as u32));
        remap[k] = sites.len() as u8;
    }
    if sites.is_empty() {
        return Ok(None);
    }
    for id in 0..bound {
        let s = chain_site.get(id);
        if s != 0 {
            chain_site.set(id, remap[s as usize - 1]);
        }
    }
    // loads of the rewritten chains, and which of the loaded images are written. IMAGE_READ here stands
    // where a texel pointer (opcode 60) was meant, so an atomic on such an image is not followed.
    let mut load_site = m.ids(0u8)?;
    for x in m.insts(first_fn) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::LOAD if x.len >= 4 && a(2) < bound && chain_site.peek(a(3)) != 0 => load_site.set(a(2), chain_site.get(a(3))),
            op::IMAGE_READ if x.len >= 4 && chain_site.peek(a(3)) != 0 => sites[chain_site.get(a(3)) as usize - 1].writes = 1,
            op::IMAGE_WRITE if x.len >= 4 && load_site.peek(a(1)) != 0 => sites[load_site.get(a(1)) as usize - 1].writes = 1,
            _ => {}
        }
    }
    let gone = |id: u32| dead.peek(id) || chain_site.peek(id) != 0;
    let mut o = header(m);
    for x in m.insts(5) {
        let x = x?;
        let w = m.words(x);
        if x.op == op::ENTRY_POINT && m.version() >= 0x10400 {
            // only the interface ids after the name are dropped or added
            let mut k = 3;
            while k < x.len && w[k] & 0xff00_0000 != 0 {
                k += 1;
            }
            if k >= x.len {
                refuse!("entry point name not terminated");
            }
            let at = o.copy(&w[..k + 1]);
            o.extend(w[k + 1..].iter().filter(|&&id| !dead.peek(id)));
            o.extend(kept.iter().map(|&(_, v)| v));
            let len = o.len() - at;
            if len > 0xffff {
                refuse!("entry point too long");
            }
            o[at] = head(op::ENTRY_POINT, len);
            continue;
        }
        if x.i == first_annot {
            for (s, &(_, v)) in sites.iter().zip(&kept) {
                o.op(op::DECORATE, &[v, dec::DESCRIPTOR_SET, 0]);
                o.op(op::DECORATE, &[v, dec::BINDING, s.binding]);
            }
        }
        if x.i == first_fn {
            for &(ptr_type, v) in &kept {
                o.op(op::VARIABLE, &[ptr_type, v, sc::UNIFORM_CONSTANT]);
            }
        }
        let skip = match x.op {
            op::NAME => x.len >= 2 && gone(w[1]),
            op::DECORATE => x.len >= 3 && (gone(w[1]) || (w[2] == dec::NON_UNIFORM && load_site.peek(w[1]) != 0)),
            op::VARIABLE => x.len >= 4 && dead.peek(w[2]),
            op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN => x.len == 5 && chain_site.peek(w[2]) != 0,
            _ => false,
        };
        if skip {
            continue;
        }
        let at = o.copy(w);
        if matches!(x.op, op::LOAD | op::IMAGE_READ) && x.len >= 4 && chain_site.peek(w[3]) != 0 {
            o[at + 3] = kept[chain_site.get(w[3]) as usize - 1].1;
        }
    }
    o[3] = bound + kept.len() as u32;
    Ok(Some(o))
}
