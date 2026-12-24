//! Capabilities, types and small instruction rewrites: the passes that leave the control flow alone.

use super::module::*;
use std::collections::{HashSet, BTreeSet};

pub const CAP_FLOAT64: u32 = 10;
pub const CAP_INTERLOCK: [u32; 3] = [5363, 5372, 5378];
const CAP_SUBGROUP: [u32; 10] = [61, 62, 63, 64, 65, 66, 67, 68, 4423, 4431];
pub const CAP_IMAGE_QUERY: u32 = 50;
const CAP_STORAGE_EXTENDED: u32 = 49;
const CAP_READ_WITHOUT_FORMAT: u32 = 55;
const CAP_WRITE_WITHOUT_FORMAT: u32 = 56;

fn is_subgroup_op(o: u32) -> bool {
    (333..367).contains(&o) || matches!(o, 4421 | 4422 | 4428 | 4429 | 4430 | 4432)
}

fn is_subgroup_builtin(b: u32) -> bool {
    matches!(b, 36 | 37 | 40 | 41 | 4416..=4420)
}

pub fn subgroup_used(m: &Module) -> bool {
    m.ins.iter().any(|x| is_subgroup_op(op(x)))
        || m.decos.list.iter().any(|(_, d)| d.iter().any(|(k, v)| *k == DEC_BUILTIN && v.first().is_some_and(|&b| is_subgroup_builtin(b))))
        || m.ins.iter().any(|x| op(x) == OP_MEMBER_DECORATE && x[3] == DEC_BUILTIN && x.get(4).is_some_and(|&b| is_subgroup_builtin(b)))
}

/// Capabilities the translator declares whatever the module uses, dropped where nothing needs them.
/// Returns how many capability ids were dropped.
pub fn strip_unused_caps(m: &mut Module) -> usize {
    let mut drop: HashSet<u32> = HashSet::new();
    if !m.ins.iter().any(|x| op(x) == OP_TYPE_FLOAT && x[2] == 64) {
        drop.insert(CAP_FLOAT64);
    }
    if !m.ins.iter().any(|x| matches!(op(x), 5364 | 5365)) {
        drop.extend(CAP_INTERLOCK);
    }
    if !subgroup_used(m) {
        drop.extend(CAP_SUBGROUP);
    }
    drop.retain(|c| m.caps.contains(c));
    let interlock = CAP_INTERLOCK.iter().any(|c| drop.contains(c));
    m.ins.retain(|x| match op(x) {
        OP_CAPABILITY => !drop.contains(&x[1]),
        OP_EXTENSION => !(interlock && string_at(x, 1).0 == b"SPV_EXT_fragment_shader_interlock"),
        OP_EXECUTION_MODE => !(interlock && (5366..=5371).contains(&x[2])),
        _ => true,
    });
    m.index();
    drop.len()
}

/// The capabilities a read or write of a storage image of format Unknown needs.
pub fn formatless_storage_caps(m: &mut Module) -> Result<usize> {
    let imgs: HashSet<u32> =
        m.types.list.iter().filter(|(_, x)| op(x) == OP_TYPE_IMAGE && x[7] == 2 && x[8] == 0).map(|&(i, _)| i).collect();
    if imgs.is_empty() {
        return Ok(0);
    }
    let typed: HashSet<u32> = m.ins.iter().filter(|x| op(x) == OP_LOAD && imgs.contains(&x[1])).map(|x| x[2]).collect();
    let mut need = BTreeSet::new();
    for x in &m.ins {
        match op(x) {
            OP_IMAGE_READ if typed.contains(&x[3]) => {
                need.insert(CAP_READ_WITHOUT_FORMAT);
            }
            OP_IMAGE_WRITE if typed.contains(&x[1]) => {
                need.insert(CAP_WRITE_WITHOUT_FORMAT);
            }
            _ => {}
        }
    }
    need.retain(|c| !m.caps.contains(c));
    if need.is_empty() {
        return Ok(0);
    }
    // Each one is inserted at the same place, so they end up in descending order.
    let at = m.last_of(&[OP_CAPABILITY]).ok_or("no capability")? + 1;
    for &c in &need {
        m.ins.insert(at, vec![head(OP_CAPABILITY, 2), c]);
    }
    m.index();
    Ok(need.len())
}

/// StorageImageExtendedFormats for an image format outside the base set.
pub fn extended_format_caps(m: &mut Module) -> Result<usize> {
    const BASE: [u32; 14] = [0, 1, 2, 3, 4, 5, 21, 22, 23, 24, 30, 31, 32, 33];
    if m.caps.contains(&CAP_STORAGE_EXTENDED)
        || !m.types.list.iter().any(|(_, x)| op(x) == OP_TYPE_IMAGE && !BASE.contains(&x[8]) && x[8] < 40)
    {
        return Ok(0);
    }
    m.insert_capability(CAP_STORAGE_EXTENDED)?;
    m.index();
    Ok(1)
}

/// No ArrayStride on a workgroup variable's type: Vulkan allows no explicit layout there.
pub fn workgroup_plain_arrays(m: &mut Module) -> Result<usize> {
    let mut done = 0;
    let mut made: std::collections::HashMap<u32, u32> = Default::default();
    let vars = m.vars.list.clone();
    for (vid, (ptr, sc)) in vars {
        if sc != SC_WORKGROUP {
            continue;
        }
        let t = m.pointee(ptr)?.1;
        if m.type_op(t) != OP_TYPE_ARRAY || !m.has_deco(t, DEC_ARRAY_STRIDE) {
            continue;
        }
        let mut k = m.ins.iter().position(|x| op(x) == OP_VARIABLE && x[2] == vid).ok_or("no variable")?;
        let p = match made.get(&t) {
            Some(&p) => p,
            None => {
                let (arr, p) = (m.new_id(), m.new_id());
                let ty = m.type_inst(t)?;
                let new = [
                    vec![head(OP_TYPE_ARRAY, 4), arr, ty[2], ty[3]],
                    vec![head(OP_TYPE_POINTER, 4), p, sc, arr],
                ];
                m.ins.splice(k..k, new);
                made.insert(t, p);
                k += 2;
                p
            }
        };
        m.ins[k][1] = p;
        done += 1;
    }
    if done > 0 {
        m.index();
    }
    Ok(done)
}

/// FMin / FMax / FClamp → NMin / NMax / NClamp on float results.
pub fn precise_minmax(m: &mut Module) -> usize {
    let glsl: HashSet<u32> = m
        .ins
        .iter()
        .filter(|x| op(x) == OP_EXT_INST_IMPORT && string_at(x, 2).0 == b"GLSL.std.450")
        .map(|x| x[1])
        .collect();
    let mut n = 0;
    for k in 0..m.ins.len() {
        let x = &m.ins[k];
        if op(x) != OP_EXT_INST || !glsl.contains(&x[3]) {
            continue;
        }
        let new = match x[4] {
            37 => 79,
            40 => 80,
            43 => 81,
            _ => continue,
        };
        if m.type_op(x[1]) != OP_TYPE_INT && m.type_op(m.scalar_of(x[1])) == OP_TYPE_FLOAT {
            m.ins[k][4] = new;
            n += 1;
        }
    }
    n
}

/// A size query's component past the image's dimensions, taken as 1.
pub fn txq_extra_components(m: &mut Module) -> Result<usize> {
    let sizes: std::collections::HashMap<u32, u32> =
        m.ins.iter().filter(|x| matches!(op(x), 103 | 104) && x.len() >= 4).map(|x| (x[2], x[1])).collect();
    if sizes.is_empty() {
        return Ok(0);
    }
    let Some(i32t) = m.find_type(OP_TYPE_INT, &[32, 1]) else { return Ok(0) };
    let mut bad = Vec::new();
    for x in &m.ins {
        if op(x) != OP_COMPOSITE_EXTRACT || x.len() != 5 || x[1] != i32t {
            continue;
        }
        let Some(&t) = sizes.get(&x[3]) else { continue };
        let n = if m.type_op(t) == OP_TYPE_VECTOR { m.type_word(t, 3)? } else { 1 };
        if x[4] >= n {
            bad.push(x[2]);
        }
    }
    if bad.is_empty() {
        return Ok(0);
    }
    let one = m.add_const(i32t, 1)?;
    let set: HashSet<u32> = bad.iter().copied().collect();
    for x in &mut m.ins {
        if op(x) == OP_COMPOSITE_EXTRACT && x.len() == 5 && set.contains(&x[2]) {
            *x = vec![head(OP_COPY_OBJECT, 4), x[1], x[2], one];
        }
    }
    Ok(bad.len())
}

/// A buffer texture declared as a combined image and sampler of Dim Buffer becomes a texel buffer.
pub fn buffer_textures_split(m: &mut Module) -> Result<usize> {
    let imgs: HashSet<u32> =
        m.types.list.iter().filter(|(_, x)| op(x) == OP_TYPE_IMAGE && x[3] == 5 && x[7] == 1).map(|&(i, _)| i).collect();
    let si: std::collections::HashMap<u32, u32> = m
        .types
        .list
        .iter()
        .filter(|(_, x)| op(x) == OP_TYPE_SAMPLED_IMAGE && imgs.contains(&x[2]))
        .map(|(i, x)| (*i, x[2]))
        .collect();
    if si.is_empty() {
        return Ok(0);
    }
    let loaded: HashSet<u32> =
        m.ins.iter().filter(|x| matches!(op(x), OP_LOAD | OP_SAMPLED_IMAGE) && si.contains_key(&x[1])).map(|x| x[2]).collect();
    let mut body = false;
    for x in &m.ins {
        let o = op(x);
        body = body || o == OP_FUNCTION;
        if !body
            || o == OP_LOAD
            || (o == OP_SAMPLED_IMAGE && si.contains_key(&x[1]))
            || (o == OP_IMAGE && loaded.contains(&x[3]) && x.len() == 4)
        {
            continue;
        }
        let used = x.get(3..).is_some_and(|w| w.iter().any(|w| loaded.contains(w)));
        if (used && !matches!(o, OP_STORE | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN))
            || (o == OP_STORE && loaded.contains(&x[2]))
        {
            return Ok(0);
        }
    }
    for x in &mut m.ins {
        let o = op(x);
        match o {
            OP_TYPE_POINTER | OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY => {
                let k = if o == OP_TYPE_POINTER { 3 } else { 2 };
                if let Some(&v) = x.get(k).and_then(|t| si.get(t)) {
                    x[k] = v;
                }
            }
            OP_LOAD => {
                if let Some(&v) = si.get(&x[1]) {
                    x[1] = v;
                }
            }
            OP_SAMPLED_IMAGE => {
                if let Some(&v) = si.get(&x[1]) {
                    *x = vec![head(OP_COPY_OBJECT, 4), v, x[2], x[3]];
                }
            }
            OP_IMAGE if loaded.contains(&x[3]) => x[0] = head(OP_COPY_OBJECT, 4),
            _ => {}
        }
    }
    let used: HashSet<u32> = m
        .ins
        .iter()
        .filter(|x| !matches!(op(x), OP_NAME | OP_DECORATE))
        .flat_map(|x| x.iter().skip(if is_type_op(op(x)) { 2 } else { 1 }).copied())
        .collect();
    m.ins.retain(|x| !(op(x) == OP_TYPE_SAMPLED_IMAGE && si.contains_key(&x[1]) && !used.contains(&x[1])));
    m.index();
    Ok(si.len())
}

/// A texture or image taken from a descriptor array at a computed index is marked NonUniform.
pub fn nonuniform_arrays(m: &mut Module) -> Result<usize> {
    let is_desc = |o| matches!(o, OP_TYPE_IMAGE | OP_TYPE_SAMPLER | OP_TYPE_SAMPLED_IMAGE);
    let mut arrays = HashSet::new();
    for &(vid, (ptr, sc)) in &m.vars.list {
        if sc != SC_UNIFORM_CONSTANT {
            continue;
        }
        let t = m.pointee(ptr)?.1;
        let el = m.strip_arrays(t)?.0;
        if matches!(m.type_op(t), OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY) && is_desc(m.type_op(el)) {
            arrays.insert(vid);
        }
    }
    let mut marked: BTreeSet<u32> = BTreeSet::new();
    let mut storage = false;
    for x in &m.ins {
        match op(x) {
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
                if arrays.contains(&x[3]) && x[4..].iter().any(|&i| !m.consts.contains(i)) =>
            {
                marked.insert(x[2]);
                let ptr = m.vars.get(x[3]).ok_or("no variable")?.0;
                let el = m.strip_arrays(m.pointee(ptr)?.1)?.0;
                storage = storage || (m.type_op(el) == OP_TYPE_IMAGE && m.type_word(el, 7)? == 2);
            }
            OP_LOAD | OP_COPY_OBJECT | OP_IMAGE if marked.contains(&x[3]) => {
                marked.insert(x[2]);
            }
            OP_SAMPLED_IMAGE if marked.contains(&x[3]) || marked.contains(&x[4]) => {
                marked.insert(x[2]);
            }
            _ => {}
        }
    }
    marked.retain(|&i| !m.has_deco(i, DEC_NON_UNIFORM));
    if marked.is_empty() {
        return Ok(0);
    }
    let want: &[u32] = if storage { &[5301, 5307, 5309] } else { &[5301, 5307] };
    let caps: Vec<u32> = want.iter().copied().filter(|c| !m.caps.contains(c)).collect();
    let k = m.last_of(&[OP_CAPABILITY]).ok_or("no capability")? + 1;
    m.ins.splice(k..k, caps.iter().map(|&c| vec![head(OP_CAPABILITY, 2), c]));
    if m.header[1] < 0x10500 && !m.exts.iter().any(|e| e == b"SPV_EXT_descriptor_indexing") {
        m.ins.insert(k + caps.len(), inst(OP_EXTENSION, &lit_string("SPV_EXT_descriptor_indexing")));
    }
    let d = m
        .last_of(&[
            OP_DECORATE, OP_MEMBER_DECORATE, OP_NAME, 6, 7, 3, 4, OP_EXTENSION, OP_CAPABILITY, OP_EXT_INST_IMPORT,
            OP_MEMORY_MODEL, OP_ENTRY_POINT, OP_EXECUTION_MODE,
        ])
        .ok_or("no header instruction")?
        + 1;
    m.ins.splice(d..d, marked.iter().map(|&i| vec![head(OP_DECORATE, 3), i, DEC_NON_UNIFORM]));
    m.index();
    Ok(marked.len())
}

/// The GLSL.std.450 import's id, added before OpMemoryModel when the module has none.
pub fn ensure_glsl(m: &mut Module) -> Result<u32> {
    if let Some(x) = m.ins.iter().find(|x| op(x) == OP_EXT_INST_IMPORT && string_at(x, 2).0 == b"GLSL.std.450") {
        return Ok(x[1]);
    }
    let i = m.new_id();
    let at = m.first_of(&[OP_MEMORY_MODEL]).ok_or("no memory model")?;
    let mut w = vec![i];
    w.extend(lit_string("GLSL.std.450"));
    m.ins.insert(at, inst(OP_EXT_INST_IMPORT, &w));
    Ok(i)
}
