//! The binding layout and the facts the library's entry holds (vk_android_build.py classify, storage_slots, place,
//! facts_of).

use super::json::Value;
use super::names::*;
use crate::passes::caps::subgroup_used;
use crate::passes::io::{int_outputs, io, io_locations};
use crate::passes::module::*;
use std::collections::{BTreeMap, HashSet};

// VkDescriptorType
const SAMPLER: u8 = 0;
const COMBINED: u8 = 1;
const SAMPLED_IMAGE: u8 = 2;
const STORAGE_IMAGE: u8 = 3;
const UNIFORM_TEXEL: u8 = 4;
const STORAGE_TEXEL: u8 = 5;
const UNIFORM_BUFFER: u8 = 6;
const STORAGE_BUFFER: u8 = 7;

/// DMSH_VK_KIND_*
pub mod kind {
    pub const CBUF: u8 = 1;
    pub const C1: u8 = 2;
    pub const DRVCB: u8 = 3;
    pub const SUPPORT: u8 = 4;
    pub const SBUF: u8 = 5;
    pub const SBUF_UBO: u8 = 6;
    pub const UBO_PTR: u8 = 7;
    pub const TEX: u8 = 8;
    pub const TBUF: u8 = 9;
    pub const IMG: u8 = 10;
    pub const SAMP: u8 = 11;
    pub const SAMP_TEX: u8 = 12;
    pub const SAMP_ID: u8 = 13;
    pub const TEX_UBO: u8 = 14;
    pub const SAMP_UBO: u8 = 15;
    pub const TEX_C2A: u8 = 16;
    pub const SAMP_C2A: u8 = 17;
    pub const TEX_POOL: u8 = 18;
    pub const SAMP_POOL: u8 = 19;
    pub const GMEM_MAP: u8 = 20;
    pub const GMEM_LOG: u8 = 21;
    pub const SHARED_SPILL: u8 = 22;
    pub const TEX_DYN: u8 = 23;
    pub const SAMP_DYN: u8 = 24;
    pub const IMG_UBO: u8 = 25;
    pub const UNKNOWN: u8 = 255;
}
use kind::*;

pub const BF_RW: u8 = 1;
pub const BF_ATOMIC: u8 = 2;
pub const BF_FETCH1D: u8 = 4;
pub const BF_NOSLOT: u8 = 8;
pub const BF_SAMP_RAW: u8 = 16;

pub const SET_POOL: u16 = 1;
const STAGE_BINDINGS: u32 = 64;

/// The stage numbers of dmsh_abi_vk.h.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vs = 0,
    Hs = 1,
    Ds = 2,
    Gs = 3,
    Ps = 4,
    Cs = 5,
}

impl Stage {
    pub fn parse(s: &str) -> Result<Stage> {
        Ok(match s {
            "vs" => Stage::Vs,
            "hs" => Stage::Hs,
            "ds" => Stage::Ds,
            "gs" => Stage::Gs,
            "ps" => Stage::Ps,
            "cs" => Stage::Cs,
            _ => return Err(format!("stage {s} is not ported")),
        })
    }
}

struct Dim {
    dim: u32,
    depth: bool,
    array: bool,
    ms: bool,
    int: Option<(u32, u32)>,
}

/// A descriptor variable.
struct Resource {
    id: u32,
    name: String,
    binding: u32,
    count: u64,
    desc: u8,
    dim: Option<Dim>,
}

/// One binding record.
#[derive(Debug, Clone, Default)]
pub struct Binding {
    pub name: String,
    pub kind: u8,
    pub desc: u8,
    pub binding: u32,
    pub set: u16,
    pub flags: u8,
    pub count: u64,
    pub reg: Option<i64>,
    pub off: u64,
    pub skind: u8,
    pub dim: u8,
    pub sreg: Option<i64>,
    pub soff: Option<u64>,
    pub step: u64,
    pub bytes: u64,
    /// the variable, its binding in the translated module, and the storage buffer's index in its name
    pub id: u32,
    pub tbind: u32,
    pub index: u64,
}

/// Descriptor variables in declaration order.
fn resources(m: &Module) -> Result<Vec<Resource>> {
    let mut out = Vec::new();
    for &(vid, (ptr, sc)) in &m.vars.list {
        let Some(binding) = m.deco_value(vid, DEC_BINDING)? else { continue };
        let t = m.pointee(ptr)?.1;
        let (elem, count) = m.strip_arrays(t)?;
        let name = m.names.get(&vid).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        let eop = m.type_op(elem);
        let mut dim = None;
        let desc = if sc == SC_UNIFORM && eop == OP_TYPE_STRUCT {
            if m.has_deco(elem, DEC_BUFFER_BLOCK) { STORAGE_BUFFER } else { UNIFORM_BUFFER }
        } else if sc == SC_STORAGE_BUFFER {
            STORAGE_BUFFER
        } else if sc == SC_UNIFORM_CONSTANT {
            if eop == OP_TYPE_SAMPLER {
                SAMPLER
            } else {
                let img = if eop == OP_TYPE_SAMPLED_IMAGE { m.type_word(elem, 2)? } else { elem };
                if m.type_op(img) != OP_TYPE_IMAGE {
                    return Err(format!("resource {name}: type {eop} is not an image, sampler or block"));
                }
                let x = m.type_inst(img)?;
                let (sampled_t, d, depth, arrayed, ms, sampled) = (x[2], x[3], x[4], x[5], x[6], x[7]);
                dim = Some(Dim { dim: d, depth: depth == 1, array: arrayed != 0, ms: ms != 0, int: m.int_type(sampled_t) });
                if eop == OP_TYPE_SAMPLED_IMAGE {
                    COMBINED
                } else if sampled == 2 {
                    if d == 5 { STORAGE_TEXEL } else { STORAGE_IMAGE }
                } else if d == 5 {
                    UNIFORM_TEXEL
                } else {
                    SAMPLED_IMAGE
                }
            }
        } else {
            return Err(format!("resource {name}: storage class {sc}"));
        };
        out.push(Resource { id: vid, name, binding, count, desc, dim });
    }
    Ok(out)
}

/// The number of `<stage>_<letter><digits>` names.
fn numbered(name: &str, letter: u8) -> Option<u64> {
    let (stage, rest) = name.split_once('_')?;
    let rest = rest.as_bytes();
    if stage.is_empty() || !stage.bytes().all(|c| c.is_ascii_lowercase()) || rest.first() != Some(&letter) {
        return None;
    }
    let d = &rest[1..];
    if d.is_empty() || !d.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(d).ok()?.parse().ok()
}

fn stage_prefix<'a>(name: &'a str) -> Option<&'a str> {
    let (stage, rest) = name.split_once('_')?;
    (!stage.is_empty() && stage.bytes().all(|c| c.is_ascii_lowercase())).then_some(rest)
}

/// The sampler of a texture name: (kind, reg, off)
fn sampler_half(name: &str) -> (u8, Option<i64>, u64) {
    if let Some((slot, off)) = type2_sampler(name) {
        return (SAMP_UBO, Some(slot as i64), off);
    }
    if let Some((_, s)) = decode_ubo_tex(name) {
        return match s {
            UboSampler::Id(id) => (SAMP_ID, Some(id as i64), 0),
            UboSampler::At(slot, off) => (SAMP_UBO, Some(slot as i64), off),
        };
    }
    match decode_tex(name) {
        None => (UNKNOWN, None, 0),
        Some((_, _, 3)) => (SAMP_ID, const_sampler(name).map(|v| v as i64), 0),
        Some((t, s, ty)) => {
            if ty != 0 { (SAMP, s.map(|v| v as i64), 0) } else { (SAMP_TEX, t.map(|v| v as i64), 0) }
        }
    }
}

/// A descriptor variable → its binding record: the kind and slot from its name.
fn classify(r: &Resource, fetch1d: &HashSet<i64>) -> Binding {
    let nm = r.name.as_str();
    let desc = r.desc;
    let mut e = Binding {
        name: r.name.clone(),
        desc,
        count: r.count,
        id: r.id,
        tbind: r.binding,
        dim: r.dim.as_ref().map_or(0, dim_byte),
        ..Binding::default()
    };
    let reg = |v: u64| Some(v as i64);
    let texlike = matches!(desc, COMBINED | SAMPLED_IMAGE | UNIFORM_TEXEL | STORAGE_IMAGE | STORAGE_TEXEL | SAMPLER);
    let pooled = texlike && nm.ends_with("_cb0_40000000");
    if nm == "support_buffer" {
        e.kind = SUPPORT;
    } else if desc == UNIFORM_BUFFER && numbered(nm, b'c').is_some() {
        let n = numbered(nm, b'c').unwrap_or(0);
        if (3..=16).contains(&n) {
            (e.kind, e.reg) = (CBUF, reg(n - 3));
        } else {
            (e.kind, e.reg) = (if n == 1 { C1 } else { DRVCB }, reg(n));
        }
    } else if desc == STORAGE_BUFFER && numbered(nm, b's').is_some() {
        (e.kind, e.index) = (SBUF, numbered(nm, b's').unwrap_or(0));
    } else if pooled
        && r.count == 32
        && matches!(stage_prefix(nm), Some("tb_cb0_40000000" | "s_cb0_40000000"))
        && matches!(desc, UNIFORM_TEXEL | SAMPLER)
    {
        e.kind = if desc == SAMPLER { SAMP_DYN } else { TEX_DYN };
    } else if pooled && r.count >= 33 {
        e.kind = if desc == SAMPLER { SAMP_POOL } else { TEX_POOL };
        if !matches!(desc, SAMPLER | SAMPLED_IMAGE) {
            e.kind = UNKNOWN; // a pool of combined or storage images: not in the ABI
        }
    } else if let Some(((tslot, toff), sampler)) = decode_ubo_tex(nm).filter(|_| texlike) {
        if desc == SAMPLER {
            match sampler {
                UboSampler::Id(id) => (e.kind, e.reg) = (SAMP_ID, reg(id)),
                UboSampler::At(slot, off) => (e.kind, e.reg, e.off) = (SAMP_UBO, reg(slot), off),
            }
        } else if desc == UNIFORM_TEXEL {
            e.kind = UNKNOWN; // a bindless buffer texture: not implemented in the replay
        } else {
            (e.kind, e.reg, e.off, e.step) = (TEX_UBO, reg(tslot), toff, ubo_tex_step(nm));
        }
    } else if let Some((slot, off)) = ubo_img(nm).filter(|_| matches!(desc, STORAGE_IMAGE | STORAGE_TEXEL)) {
        (e.kind, e.reg, e.off) = (IMG_UBO, reg(slot), off);
    } else if let Some((off, soff)) = c2_array(nm).filter(|_| texlike && r.count > 1) {
        (e.kind, e.off) = (if desc == SAMPLER { SAMP_C2A } else { TEX_C2A }, off);
        if desc == COMBINED {
            (e.skind, e.soff) = (SAMP_C2A, Some(soff.unwrap_or(0xFFFF)));
        } else if soff.is_some() {
            e.soff = soff;
        }
    } else if let Some(((tslot, toff), s)) = ubo_tex_c2_sampler(nm).filter(|_| texlike && desc != UNIFORM_TEXEL) {
        if desc == SAMPLER {
            (e.kind, e.reg) = (SAMP, s.map(|v| v as i64));
        } else {
            (e.kind, e.reg, e.off) = (TEX_UBO, reg(tslot), toff);
        }
    } else if texlike {
        match decode_tex(nm) {
            None => e.kind = UNKNOWN,
            Some((t, s, ty)) if desc == SAMPLER => {
                (e.kind, e.reg) = match ty {
                    3 => (SAMP_ID, const_sampler(nm).map(|v| v as i64)),
                    0 => (SAMP_TEX, t.map(|v| v as i64)),
                    _ => (SAMP, s.map(|v| v as i64)),
                };
            }
            Some((t, _, _)) => {
                let img = stage_prefix(nm).is_some_and(|r| r.starts_with('i'));
                e.kind = if img { IMG } else if desc == UNIFORM_TEXEL { TBUF } else { TEX };
                e.reg = t.map(|v| v as i64);
                if !img && type2_sampler(nm).is_some() {
                    e.reg = type2_texture(nm).map(|v| v as i64);
                }
                if e.kind == TEX && e.reg.is_some_and(|r| fetch1d.contains(&r)) {
                    e.flags |= BF_FETCH1D;
                }
            }
        }
    } else {
        e.kind = UNKNOWN;
    }
    if desc == COMBINED && matches!(e.kind, TEX | TEX_UBO) {
        let (k, r, off) = sampler_half(nm);
        (e.skind, e.sreg, e.soff) = (k, r, Some(off));
        if type2_sampler(nm).is_some() {
            e.flags |= BF_SAMP_RAW;
        }
    }
    e
}

fn dim_byte(d: &Dim) -> u8 {
    let mut v = (d.dim & 7) as u8;
    if d.array {
        v |= 8;
    }
    if d.ms {
        v |= 16;
    }
    if d.depth {
        v |= 32;
    }
    if let Some((_, signed)) = d.int {
        v |= if signed != 0 { 64 } else { 128 };
    }
    v
}

struct Sbuf {
    binding: i64,
    cb_slot: i64,
    cb_offset: i64,
    flags: i64,
}

/// The translator's `<key>.res.json`, as far as the library needs it.
#[derive(Default)]
pub struct Res {
    sbufs: Vec<Sbuf>,
    pub notes: Vec<String>,
    fetch1d: HashSet<i64>,
    /// (bytes, workgroup)
    pub shared_spill: Option<(u64, u64)>,
    pub mesh: bool,
}

impl Res {
    pub fn parse(data: &[u8]) -> Result<Res> {
        let v = super::json::parse(data)?;
        let int = |o: &Value, k: &str| o.get(k).and_then(Value::int).ok_or_else(|| format!("res.json: no {k}"));
        let list = |k: &str| v.get(k).map_or(&[][..], Value::arr);
        let mut sbufs = Vec::new();
        for b in v.get("sbufs").ok_or("res.json: no sbufs")?.arr() {
            sbufs.push(Sbuf {
                binding: int(b, "binding")?,
                cb_slot: int(b, "cb_slot")?,
                cb_offset: int(b, "cb_offset")?,
                flags: int(b, "flags")?,
            });
        }
        let notes = v.get("notes").ok_or("res.json: no notes")?.arr();
        let spill = match v.get("shared_spill").filter(|s| s.truthy()) {
            Some(s) => Some((int(s, "bytes")? as u64, int(s, "workgroup")? as u64)),
            None => None,
        };
        Ok(Res {
            sbufs,
            notes: notes.iter().filter_map(|n| n.str().map(str::to_owned)).collect(),
            fetch1d: list("fetch1d").iter().filter_map(Value::int).collect(),
            shared_spill: spill,
            mesh: v.get("mesh").is_some_and(Value::truthy),
        })
    }
}

/// A note `operation "Store|Atomic…" traced to no storage buffer`: the raw global memory is written.
fn writes_note(n: &str) -> bool {
    n.match_indices("operation \"").any(|(i, p)| {
        let rest = &n[i + p.len()..];
        let tail = |r: &str| r.starts_with("\" traced to no storage buffer");
        if let Some(r) = rest.strip_prefix("Store") {
            tail(r)
        } else if let Some(r) = rest.strip_prefix("Atomic") {
            tail(r.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_'))
        } else {
            false
        }
    })
}

/// Storage buffers: the translator's binding → c0 offset → slot.
fn storage_slots(stage: Stage, binds: &mut [Binding], res: &Res) {
    let base: Option<i64> = match stage {
        Stage::Vs => Some(0x110),
        Stage::Cs => Some(0x310),
        Stage::Gs => Some(0x410),
        Stage::Ps => Some(0x510),
        _ => None,
    };
    let mut sorted: Vec<&Sbuf> = res.sbufs.iter().collect();
    sorted.sort_by_key(|b| b.binding);
    for e in binds.iter_mut().filter(|e| e.kind == SBUF) {
        let b = res
            .sbufs
            .iter()
            .find(|b| b.binding == i64::from(e.tbind))
            .or_else(|| usize::try_from(e.index).ok().and_then(|i| sorted.get(i).copied()));
        let off = b.filter(|b| b.cb_slot == 0).map(|b| b.cb_offset * 4);
        if let Some(b) = b.filter(|b| b.cb_slot == 0xFF) {
            if b.cb_offset == 2 {
                // shared memory past the shared_max answer
                e.kind = SHARED_SPILL;
                e.flags |= BF_RW;
                continue;
            }
            e.kind = if b.cb_offset == 1 { GMEM_LOG } else { GMEM_MAP };
            if e.kind == GMEM_LOG || res.notes.iter().any(|n| writes_note(n)) {
                e.flags |= BF_RW;
            }
            continue;
        }
        const CS_UBO: i64 = 0x210;
        match (off, b) {
            (Some(off), _) if stage == Stage::Cs && (CS_UBO..CS_UBO + 0x10 * 16).contains(&off) && (off - CS_UBO) % 0x10 == 0 => {
                (e.kind, e.reg) = (UBO_PTR, Some((off - CS_UBO) / 0x10));
            }
            (_, Some(b)) if b.cb_slot >= 3 => {
                (e.kind, e.reg, e.off) = (SBUF_UBO, Some(b.cb_slot - 3), (b.cb_offset * 4) as u64);
            }
            _ => {
                e.reg = match (off, base) {
                    (Some(off), Some(base)) if (0..0x10 * 16).contains(&(off - base)) && (off - base) % 0x10 == 0 => {
                        Some((off - base) / 0x10)
                    }
                    _ => None,
                };
            }
        }
        if b.is_some_and(|b| b.flags & 1 != 0) {
            e.flags |= BF_RW;
        }
    }
}

fn image_atomic(m: &Module, vid: u32) -> bool {
    if m.ins.iter().any(|x| op(x) == OP_IMAGE_TEXEL_POINTER && x[3] == vid) {
        return true;
    }
    let chains: HashSet<u32> = m
        .ins
        .iter()
        .filter(|y| matches!(op(y), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && y[3] == vid)
        .map(|y| y[2])
        .collect();
    m.ins.iter().any(|x| op(x) == OP_IMAGE_TEXEL_POINTER && chains.contains(&x[3]))
}

fn image_writes(m: &Module, vid: u32) -> bool {
    let loads: HashSet<u32> = m.ins.iter().filter(|x| op(x) == OP_LOAD && x[3] == vid).map(|x| x[2]).collect();
    m.ins.iter().any(|x| op(x) == OP_IMAGE_WRITE && loads.contains(&x[1])) || image_atomic(m, vid)
}

fn set_binding(m: &mut Module, vid: u32, set: u32, binding: u32) -> Result<()> {
    for x in &mut m.ins {
        if op(x) == OP_DECORATE && x[1] == vid && matches!(x[2], DEC_SET | DEC_BINDING) {
            let v = if x[2] == DEC_SET { set } else { binding };
            *x.get_mut(3).ok_or("decoration without value")? = v;
        }
    }
    if !m.has_deco(vid, DEC_SET) {
        // a resource without a set decoration is in set 0: give it its set explicitly
        let at = m.ins.iter().position(|y| op(y) == OP_DECORATE && y[1] == vid).ok_or("no decoration")?;
        m.ins.insert(at, vec![head(OP_DECORATE, 4), vid, DEC_SET, set]);
    }
    m.set_deco(vid, DEC_SET, &[set]);
    m.set_deco(vid, DEC_BINDING, &[binding]);
    Ok(())
}

const SLOT_KINDS: [u8; 13] =
    [CBUF, SAMP, SAMP_TEX, TEX, IMG, TBUF, SBUF, UBO_PTR, SBUF_UBO, TEX_UBO, SAMP_UBO, SAMP_ID, IMG_UBO];

/// Set and binding of each record in the Vulkan ABI, written into the module.
fn place(stage: Stage, binds: &mut [Binding], m: &mut Module) -> Result<()> {
    // Compute uses the vertex stage's binding range.
    let base = if stage == Stage::Cs { 0 } else { stage as u32 * STAGE_BINDINGS };
    let mut n = 0;
    let mut order: Vec<usize> = (0..binds.len()).collect();
    order.sort_by_key(|&i| binds[i].tbind);
    for i in order {
        let e = &mut binds[i];
        if matches!(e.kind, TEX_POOL | SAMP_POOL) {
            let tex = e.kind == TEX_POOL;
            e.set = SET_POOL;
            e.binding = u32::from(!tex);
            e.count = if tex { 0x100000 } else { 0x1000 };
        } else {
            if n >= STAGE_BINDINGS {
                return Err(format!("more than {STAGE_BINDINGS} bindings in one stage"));
            }
            (e.set, e.binding) = (0, base + n);
            n += 1;
        }
        set_binding(m, e.id, e.set.into(), e.binding)?;
        if SLOT_KINDS.contains(&e.kind) && e.reg.is_none() {
            e.flags |= BF_NOSLOT;
        }
        if matches!(e.kind, IMG | IMG_UBO) {
            if image_atomic(m, e.id) {
                e.flags |= BF_ATOMIC;
            }
            if image_writes(m, e.id) {
                e.flags |= BF_RW;
            }
        }
    }
    Ok(())
}

/// The translated module's resources, classified and placed.
pub fn bind(stage: Stage, m: &mut Module, res: &Res) -> Result<Vec<Binding>> {
    let mut binds: Vec<Binding> = resources(m)?.iter().map(|r| classify(r, &res.fetch1d)).collect();
    storage_slots(stage, &mut binds, res);
    place(stage, &mut binds, m)?;
    Ok(binds)
}

// DMSH_VK_F_*
pub const F_EARLY_Z: u32 = 1;
pub const F_SOFTFLOAT64: u32 = 2;
pub const F_SUBGROUP: u32 = 4;
pub const F_TF: u32 = 8;
pub const F_NV_PASSTHROUGH: u32 = 16;
pub const F_NV_VIEWPORT: u32 = 32;
pub const F_INTERLOCK: u32 = 64;
pub const F_NO_FACTS: u32 = 256;
pub const F_INT_OUT: u32 = 512;
pub const F_GL_DEPTH: u32 = 1024;
pub const F_ALPHA_TEST: u32 = 2048;
pub const F_VIEWPORT_CULL: u32 = 4096;
pub const F_MESH_PRIM: u32 = 8192;

pub struct Facts {
    pub flags: u32,
    /// location → 0 float, 1 sint, 2 uint
    pub vin: BTreeMap<u32, u8>,
    pub fout: BTreeMap<u32, u8>,
}

fn type_of(m: &Module, t: u32) -> u8 {
    match m.int_type(m.scalar_of(t)) {
        None => 0,
        Some((_, 0)) => 2,
        Some(_) => 1,
    }
}

/// The flags that follow from the module, and its vertex inputs and colour outputs.
pub fn facts(stage: Stage, m: &Module, res: &Res) -> Result<Facts> {
    let mut f = 0;
    if res.notes.iter().any(|n| n.contains("FP64 lowered")) {
        f |= F_SOFTFLOAT64;
    }
    if subgroup_used(m) {
        f |= F_SUBGROUP;
    }
    for c in &m.caps {
        f |= match c {
            5251 => F_NV_PASSTHROUGH,
            5255 => F_NV_VIEWPORT,
            5363 | 5372 | 5378 => F_INTERLOCK,
            _ => 0,
        };
    }
    let mut vin = BTreeMap::new();
    if stage == Stage::Vs {
        for (loc, t) in io_locations(m, SC_INPUT)? {
            if loc < 32 {
                vin.insert(loc, type_of(m, t));
            }
        }
    }
    let mut fout = BTreeMap::new();
    if stage == Stage::Ps {
        for (loc, (_, t)) in io(m, SC_OUTPUT)? {
            fout.insert(loc, type_of(m, t));
        }
        if int_outputs(m)?.iter().any(|l| fout.get(l).map_or(true, |&t| t == 0)) {
            f |= F_INT_OUT;
        }
    }
    Ok(Facts { flags: f, vin, fout })
}
