//! The passes on a stage's inputs and outputs.

use super::caps::ensure_glsl;
use super::module::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const BUILTIN_POSITION: u32 = 0;
const BUILTIN_VIEWPORT_MASK_NV: u32 = 5253;
const CAP_VIEWPORT_MASK_NV: u32 = 5255;
const CAP_VIEWPORT_INDEX_LAYER: u32 = 5254;

/// Location-decorated Input / Output variables of the entry point → location: (variable, value type)
pub fn io(m: &Module, sc: u32) -> Result<BTreeMap<u32, (u32, u32)>> {
    let mut out = BTreeMap::new();
    for vid in m.interface()? {
        let Some(&(ptr, c)) = m.vars.get(vid) else { continue };
        if c != sc {
            continue;
        }
        if let Some(loc) = m.deco_value(vid, DEC_LOCATION)? {
            out.insert(loc, (vid, m.pointee(ptr)?.1));
        }
    }
    Ok(out)
}

/// location → element type, an array spread over one location per element
pub fn io_locations(m: &Module, sc: u32) -> Result<BTreeMap<u32, u32>> {
    let mut out = BTreeMap::new();
    for (loc, (_, t)) in io(m, sc)? {
        let (el, n) = if m.type_op(t) == OP_TYPE_ARRAY { m.strip_arrays(t)? } else { (t, 1) };
        if n > 4096 {
            return Err("interface array too long".into());
        }
        for i in 0..n.max(1) as u32 {
            out.insert(loc.wrapping_add(i), el);
        }
    }
    Ok(out)
}

/// (variable, member index) of a builtin in the interface
fn builtin_var(m: &Module, sc: u32, builtin: u32) -> Result<Option<(u32, Option<u32>)>> {
    for vid in m.interface()? {
        let Some(&(ptr, c)) = m.vars.get(vid) else { continue };
        if c != sc {
            continue;
        }
        if m.is_builtin(vid, builtin) {
            return Ok(Some((vid, None)));
        }
        let t = m.pointee(ptr)?.1;
        for x in &m.ins {
            if op(x) == OP_MEMBER_DECORATE && x[1] == t && x[3] == DEC_BUILTIN && x.get(4) == Some(&builtin) {
                return Ok(Some((vid, Some(x[2]))));
            }
        }
    }
    Ok(None)
}

fn vec4_const(m: &mut Module, f32t: u32, vals: [f32; 4]) -> Result<u32> {
    let vt = m.add_type(OP_TYPE_VECTOR, &[f32t, 4])?;
    let mut ids = [0u32; 4];
    for (i, v) in ids.iter_mut().zip(vals) {
        *i = m.add_const(f32t, v.to_bits())?;
    }
    if let Some(x) = m.ins.iter().find(|x| op(x) == OP_CONSTANT_COMPOSITE && x[1] == vt && x[3..] == ids) {
        return Ok(x[2]);
    }
    let c = m.new_id();
    m.insert_decl(vec![head(OP_CONSTANT_COMPOSITE, 7), vt, c, ids[0], ids[1], ids[2], ids[3]])?;
    Ok(c)
}

/// Vertex outputs start as (0, 0, 0, 1); `extra` locations get new outputs holding that value. Returns those added.
pub fn init_outputs(m: &mut Module, extra: &BTreeSet<u32>) -> Result<Vec<u32>> {
    let mut outs = io(m, SC_OUTPUT)?;
    let Some(f32t) = m.find_type(OP_TYPE_FLOAT, &[32]) else { return Ok(Vec::new()) };
    let one = vec4_const(m, f32t, [0.0, 0.0, 0.0, 1.0])?;
    let vt = m.find_type(OP_TYPE_VECTOR, &[f32t, 4]).ok_or("no vec4 type")?;
    let mut added = Vec::new();
    let new: Vec<u32> = extra.iter().copied().filter(|l| !outs.contains_key(l)).collect();
    for loc in new {
        let ptr = m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt])?;
        let v = m.new_id();
        m.insert_decl(vec![head(OP_VARIABLE, 4), ptr, v, SC_OUTPUT])?;
        m.vars.insert(v, (ptr, SC_OUTPUT));
        let at = m.first_decorate()?;
        m.ins.insert(at, vec![head(OP_DECORATE, 4), v, DEC_LOCATION, loc]);
        m.set_deco(v, DEC_LOCATION, &[loc]);
        let mut name = vec![v];
        name.extend(lit_string(&format!("dm_pad{loc}")));
        m.ins.insert(at, inst(OP_NAME, &name));
        m.add_interface(v)?;
        outs.insert(loc, (v, vt));
        added.push(loc);
    }
    let k = m.first_block_insert_point(m.entry_function()?)?;
    let stores: Vec<Inst> =
        outs.values().filter(|&&(_, t)| t == vt).map(|&(v, _)| vec![head(OP_STORE, 3), v, one]).collect();
    m.ins.splice(k..k, stores);
    Ok(added)
}

/// z' = fma(z, 0.5, w * 0.5) of the position output under a specialization constant. True when there is a position.
pub fn gl_depth(m: &mut Module, spec_id: u32) -> Result<bool> {
    let Some((pos, member)) = builtin_var(m, SC_OUTPUT, BUILTIN_POSITION)? else { return Ok(false) };
    let f32t = m.find_type(OP_TYPE_FLOAT, &[32]).ok_or("no float type")?;
    let vt = m.find_type(OP_TYPE_VECTOR, &[f32t, 4]).ok_or("no vec4 type")?;
    let pvec = m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt])?;
    let half = m.add_const(f32t, 0x3f00_0000)?;
    let i32t = match m.find_type(OP_TYPE_INT, &[32, 1]) {
        Some(t) => t,
        None => m.add_type(OP_TYPE_INT, &[32, 1])?,
    };
    let midx = match member {
        Some(n) => Some(m.add_const(i32t, n)?),
        None => None,
    };
    let glsl = ensure_glsl(m)?;
    let boolean = m.add_type(OP_TYPE_BOOL, &[])?;
    let spec = m.new_id();
    m.insert_decl(vec![head(OP_SPEC_CONSTANT_FALSE, 3), boolean, spec])?;
    let at = m.first_decorate()?;
    m.ins.insert(at, vec![head(OP_DECORATE, 4), spec, DEC_SPEC_ID, spec_id]);
    m.set_deco(spec, DEC_SPEC_ID, &[spec_id]);
    m.insert_name(spec, "dm_gl_depth")?;
    let (a, e) = m.function_range(m.entry_function()?)?;
    let gs = m.model() == Some(3);
    let stop = |o| if gs { matches!(o, OP_EMIT_VERTEX | OP_EMIT_STREAM_VERTEX) } else { matches!(o, OP_RETURN | OP_RETURN_VALUE) };
    let old = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old.len() + 16);
    let mut n = 0;
    for (k, x) in old.into_iter().enumerate() {
        if a < k && k < e && stop(op(&x)) {
            let mut p = pos;
            if let Some(midx) = midx {
                p = m.new_id();
                out.push(vec![head(OP_ACCESS_CHAIN, 5), pvec, p, pos, midx]);
            }
            let [v, z, w, wh, z2, z3, v2] = std::array::from_fn(|_| m.new_id());
            out.push(vec![head(OP_LOAD, 4), vt, v, p]);
            out.push(vec![head(OP_COMPOSITE_EXTRACT, 5), f32t, z, v, 2]);
            out.push(vec![head(OP_COMPOSITE_EXTRACT, 5), f32t, w, v, 3]);
            out.push(vec![head(OP_FMUL, 5), f32t, wh, w, half]);
            out.push(vec![head(OP_EXT_INST, 8), f32t, z2, glsl, 50, z, half, wh]);
            out.push(vec![head(OP_SELECT, 6), f32t, z3, spec, z2, z]);
            out.push(vec![head(OP_COMPOSITE_INSERT, 6), vt, v2, z3, v, 2]);
            out.push(vec![head(OP_STORE, 3), p, v2]);
            n += 1;
        }
        out.push(x);
    }
    m.ins = out;
    Ok(n > 0)
}

/// Vertex inputs declared float that the shader only uses as integer bits.
pub fn integer_only_inputs(m: &Module) -> Result<Vec<u32>> {
    let u = value_uses(m);
    let uses = |v: u32| u.get(&v).map_or(&[][..], |v| &v[..]);
    // Every value reached from `val` must only be bit-cast to integers, copied, or go through a local.
    let int_bits = |val: u32, seen: &mut HashSet<u32>| -> bool {
        let mut todo = vec![val];
        while let Some(val) = todo.pop() {
            if !seen.insert(val) {
                continue;
            }
            let users = uses(val);
            if users.is_empty() {
                return false;
            }
            for &(k, p) in users {
                let x = &m.ins[k];
                match op(x) {
                    OP_BITCAST if m.int_type(m.scalar_of(x[1])).is_some() => {}
                    OP_COPY_OBJECT | OP_COMPOSITE_EXTRACT if p == 3 => todo.push(x[2]),
                    OP_STORE if p == 2 => {
                        let var = x[1];
                        if m.vars.get(var).map(|v| v.1) != Some(SC_FUNCTION) {
                            return false;
                        }
                        for &(k, q) in uses(var) {
                            let y = &m.ins[k];
                            match op(y) {
                                OP_LOAD => {
                                    if q == 3 {
                                        todo.push(y[2]);
                                    }
                                }
                                OP_STORE => {}
                                _ => return false,
                            }
                        }
                    }
                    _ => return false,
                }
            }
        }
        true
    };
    let mut out = Vec::new();
    for (loc, (var, t)) in io(m, SC_INPUT)? {
        if m.int_type(m.scalar_of(t)).is_some() {
            continue;
        }
        let mut vals = Vec::new();
        let mut ok = true;
        for &(k, p) in uses(var) {
            let x = &m.ins[k];
            match op(x) {
                OP_LOAD if p == 3 => vals.push(x[2]),
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if p == 3 => {
                    for &(k, q) in uses(x[2]) {
                        let y = &m.ins[k];
                        if op(y) == OP_LOAD && q == 3 {
                            vals.push(y[2]);
                        } else {
                            ok = false;
                        }
                    }
                }
                _ => ok = false,
            }
        }
        if ok && !vals.is_empty() && vals.iter().all(|&v| int_bits(v, &mut HashSet::new())) {
            out.push(loc);
        }
    }
    Ok(out)
}

/// Colour outputs some store writes from integer bits.
pub fn int_outputs(m: &Module) -> Result<BTreeSet<u32>> {
    let u = value_uses(m);
    let uses = |v: u32| u.get(&v).map_or(&[][..], |v| &v[..]);
    let mut bitcasts = HashSet::new();
    for x in &m.ins {
        match op(x) {
            OP_BITCAST => {
                bitcasts.insert(x[2]);
            }
            // Any later definition of the id replaces it.
            19..=39 | OP_LABEL | OP_EXT_INST_IMPORT => {
                bitcasts.remove(&x[1]);
            }
            OP_LOAD | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_VARIABLE
            | OP_CONSTANT | OP_CONSTANT_COMPOSITE => {
                bitcasts.remove(&x[2]);
            }
            _ => {}
        }
    }
    let mut found = BTreeSet::new();
    for (loc, (var, _)) in io(m, SC_OUTPUT)? {
        let mut ptrs = vec![var];
        ptrs.extend(uses(var).iter().filter_map(|&(k, p)| {
            let x = &m.ins[k];
            (matches!(op(x), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && p == 3).then(|| x[2])
        }));
        for ptr in ptrs {
            for &(k, p) in uses(ptr) {
                let x = &m.ins[k];
                if op(x) == OP_STORE && p == 1 && bitcasts.contains(&x[2]) {
                    found.insert(loc);
                }
            }
        }
    }
    Ok(found)
}

/// (component count, float32 type) of a float scalar or vector type
fn float_vec(m: &Module, t: u32) -> Result<Option<(u32, u32)>> {
    let s = m.scalar_of(t);
    if m.type_op(s) != OP_TYPE_FLOAT || m.type_word(s, 2)? != 32 {
        return Ok(None);
    }
    Ok(Some((if m.type_op(t) == OP_TYPE_VECTOR { m.type_word(t, 3)? } else { 1 }, s)))
}

/// The outputs every store to which writes a constant; empty unless every written output is such.
pub fn const_written_outputs(m: &Module) -> Result<BTreeSet<u32>> {
    let consts: HashSet<u32> = m
        .ins
        .iter()
        .filter(|x| matches!(op(x), OP_CONSTANT | OP_CONSTANT_COMPOSITE | OP_CONSTANT_NULL))
        .map(|x| x[2])
        .collect();
    let mut ptrs: HashMap<u32, u32> = io(m, SC_OUTPUT)?.into_iter().map(|(loc, (var, _))| (var, loc)).collect();
    for x in &m.ins {
        if matches!(op(x), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) {
            if let Some(&l) = ptrs.get(&x[3]) {
                ptrs.insert(x[2], l);
            }
        }
    }
    let mut stored = BTreeSet::new();
    for x in &m.ins {
        if op(x) == OP_STORE {
            if let Some(&l) = ptrs.get(&x[1]) {
                if !consts.contains(&x[2]) {
                    return Ok(BTreeSet::new());
                }
                stored.insert(l);
            }
        }
    }
    Ok(stored)
}

/// The float outputs at `locs` retyped to unsigned integers of the same width. Returns the locations retyped.
pub fn retype_outputs(m: &mut Module, locs: &BTreeSet<u32>) -> Result<Vec<u32>> {
    let outs = io(m, SC_OUTPUT)?;
    let u32t = m.add_type(OP_TYPE_INT, &[32, 0])?;
    // variable → (location, float type, components), in location order
    let mut want: IdMap<(u32, u32, u32)> = IdMap::new();
    for &loc in locs {
        let Some(&(var, t)) = outs.get(&loc) else { continue };
        if let Some((n, _)) = float_vec(m, t)? {
            want.insert(var, (loc, t, n));
        }
    }
    if want.list.is_empty() {
        return Ok(Vec::new());
    }
    fn utype(m: &mut Module, u32t: u32, n: u32) -> Result<u32> {
        if n == 1 { Ok(u32t) } else { m.add_type(OP_TYPE_VECTOR, &[u32t, n]) }
    }
    let mut newptr = Vec::new();
    for &(var, (_, _, n)) in &want.list {
        let t = utype(m, u32t, n)?;
        newptr.push((var, m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, t])?));
    }
    // pointer id → (float value type, uint value type)
    let mut ptr_of: HashMap<u32, (u32, u32)> = HashMap::new();
    for &(var, (_, t, n)) in &want.list {
        ptr_of.insert(var, (t, utype(m, u32t, n)?));
    }
    let mut chains = Vec::new();
    for x in &m.ins {
        if matches!(op(x), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && ptr_of.contains_key(&x[3]) {
            let et = m.pointee(x[1])?.1;
            let Some((n, _)) = float_vec(m, et)? else { return Err("colour output access chain to a non-float".into()) };
            chains.push((x[2], et, n));
        }
    }
    let mut chain_types = HashMap::new();
    for (id, et, n) in chains {
        let ut = utype(m, u32t, n)?;
        ptr_of.insert(id, (et, ut));
        let ut = utype(m, u32t, n)?;
        chain_types.insert(id, m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, ut])?);
    }
    for x in &mut m.ins {
        if matches!(op(x), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) {
            if let Some(&t) = chain_types.get(&x[2]) {
                x[1] = t;
            }
        }
    }
    let old = std::mem::take(&mut m.ins);
    let mut out: Vec<Inst> = Vec::with_capacity(old.len() + 16);
    let mut in_fn = false;
    for x in old {
        let o = op(&x);
        in_fn = (in_fn || o == OP_FUNCTION) && o != OP_FUNCTION_END;
        if o == OP_VARIABLE && want.contains(x[2]) {
            continue;
        }
        if o == OP_STORE {
            if let Some(&(_, ut)) = ptr_of.get(&x[1]) {
                if x.len() != 3 {
                    return Err("colour output store with memory operands".into());
                }
                let v = m.new_id();
                out.push(vec![head(OP_BITCAST, 4), ut, v, x[2]]);
                out.push(vec![head(OP_STORE, 3), x[1], v]);
                continue;
            }
        }
        if o == OP_LOAD {
            if let Some(&(_, ut)) = ptr_of.get(&x[3]) {
                let v = m.new_id();
                let mut load = vec![x[0], ut, v];
                load.extend_from_slice(&x[3..]);
                out.push(load);
                out.push(vec![head(OP_BITCAST, 4), x[1], x[2], v]);
                continue;
            }
        }
        if !matches!(o, OP_STORE | OP_LOAD | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
            && in_fn
            && maybe_ids(&x).iter().any(|v| ptr_of.contains_key(v))
        {
            return Err(format!("colour output used by opcode {o}"));
        }
        out.push(x);
    }
    m.ins = out;
    for &(var, ptr) in &newptr {
        m.insert_decl(vec![head(OP_VARIABLE, 4), ptr, var, SC_OUTPUT])?;
    }
    m.index();
    let mut r: Vec<u32> = want.list.iter().map(|w| w.1 .0).collect();
    r.sort_unstable();
    Ok(r)
}

/// NVN's alpha test before every return, under a specialization constant. True when added.
pub fn alpha_test(m: &mut Module, spec_id: u32) -> Result<bool> {
    let outs = io(m, SC_OUTPUT)?;
    let Some(&(c0, t)) = outs.get(&0) else { return Ok(false) };
    let Some((4, f32t)) = float_vec(m, t)? else { return Ok(false) };
    let Some(sb) = m.vars.list.iter().find(|(v, (_, sc))| {
        *sc == SC_UNIFORM && m.names.get(v).is_some_and(|n| n == b"support_buffer")
    }) else {
        return Ok(false);
    };
    let (sb, sb_ptr) = (sb.0, sb.1 .0);
    let st = m.pointee(sb_ptr)?.1;
    if m.type_op(st) != OP_TYPE_STRUCT || m.int_type(m.type_word(st, 2)?) != Some((32, 0)) {
        return Ok(false);
    }
    let u32t = m.type_word(st, 2)?;
    let i32t = match m.find_type(OP_TYPE_INT, &[32, 1]) {
        Some(t) => t,
        None => m.add_type(OP_TYPE_INT, &[32, 1])?,
    };
    let boolean = m.add_type(OP_TYPE_BOOL, &[])?;
    let pu = m.add_type(OP_TYPE_POINTER, &[SC_UNIFORM, u32t])?;
    let zero = m.add_const(i32t, 0)?;
    // NVN_ALPHA_FUNC_*: 1 never, then less .. gequal with their comparisons
    const FUNCS: [(u32, u32); 7] = [(1, 0), (2, 184), (3, 180), (4, 188), (5, 186), (6, 183), (7, 190)];
    let mut fconst = [0u32; 7];
    for (c, (n, _)) in fconst.iter_mut().zip(FUNCS) {
        *c = m.add_const(u32t, n)?;
    }
    let spec = m.new_id();
    m.insert_decl(vec![head(OP_SPEC_CONSTANT, 4), u32t, spec, 0])?;
    let constant = |m: &mut Module, o: u32| -> Result<u32> {
        if let Some(x) = m.ins.iter().find(|x| op(x) == o && x[1] == boolean) {
            return Ok(x[2]);
        }
        let i = m.new_id();
        m.insert_decl(vec![head(o, 3), boolean, i])?;
        Ok(i)
    };
    let true_ = constant(m, OP_CONSTANT_TRUE)?;
    let false_ = constant(m, OP_CONSTANT_FALSE)?;
    let at = m.first_decorate()?;
    m.ins.insert(at, vec![head(OP_DECORATE, 4), spec, DEC_SPEC_ID, spec_id]);
    m.insert_name(spec, "dm_alpha_func")?;
    let (a, e) = m.function_range(m.entry_function()?)?;
    let old = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old.len() + 64);
    let mut n = 0;
    for (k, x) in old.into_iter().enumerate() {
        if a < k && k < e && op(&x) == OP_RETURN {
            let [col, al, pw, rw, rf] = std::array::from_fn(|_| m.new_id());
            out.push(vec![head(OP_LOAD, 4), t, col, c0]);
            out.push(vec![head(OP_COMPOSITE_EXTRACT, 5), f32t, al, col, 3]);
            out.push(vec![head(OP_ACCESS_CHAIN, 5), pu, pw, sb, zero]);
            out.push(vec![head(OP_LOAD, 4), u32t, rw, pw]);
            out.push(vec![head(OP_BITCAST, 4), f32t, rf, rw]);
            let mut res = true_; // an unknown function (0, 8 always) passes
            for (i, (func, cmp_op)) in FUNCS.into_iter().enumerate() {
                let [is_fn, mut cmp, r2] = std::array::from_fn(|_| m.new_id());
                out.push(vec![head(OP_IEQUAL, 5), boolean, is_fn, spec, fconst[i]]);
                if func == 1 {
                    cmp = false_;
                } else {
                    out.push(vec![head(cmp_op, 5), boolean, cmp, al, rf]);
                }
                out.push(vec![head(OP_SELECT, 6), boolean, r2, is_fn, cmp, res]);
                res = r2;
            }
            let (ok, kill) = (m.new_id(), m.new_id());
            out.push(vec![head(OP_SELECTION_MERGE, 3), ok, 0]);
            out.push(vec![head(OP_BRANCH_CONDITIONAL, 4), res, ok, kill]);
            out.push(vec![head(OP_LABEL, 2), kill]);
            out.push(vec![head(OP_KILL, 1)]);
            out.push(vec![head(OP_LABEL, 2), ok]);
            n += 1;
        }
        out.push(x);
    }
    m.ins = out;
    m.index();
    Ok(n > 0)
}

/// The emulated passthrough's viewport mask output becomes a Private variable. True when rewritten.
pub fn private_viewport_mask(m: &mut Module) -> Result<bool> {
    let Some(var) = m
        .decos
        .list
        .iter()
        .map(|d| d.0)
        .find(|&v| m.is_builtin(v, BUILTIN_VIEWPORT_MASK_NV) && m.vars.get(v).map(|x| x.1) == Some(SC_OUTPUT))
    else {
        return Ok(false);
    };
    let ptr = m.vars.get(var).ok_or("no variable")?.0;
    let t = m.pointee(ptr)?.1;
    let pptr = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, t])?;
    let mut chain_types = Vec::new(); // distinct pointer types of the access chains, in order
    let mut in_fn = false;
    for x in &m.ins {
        let o = op(x);
        in_fn = (in_fn || o == OP_FUNCTION) && o != OP_FUNCTION_END;
        if matches!(o, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && x[3] == var {
            if m.pointee(x[1])?.0 != SC_OUTPUT {
                return Err("viewport mask access chain not in Output".into());
            }
            if !chain_types.contains(&x[1]) {
                chain_types.push(x[1]);
            }
        } else if in_fn && !matches!(o, OP_LOAD | OP_STORE) && maybe_ids(x).contains(&var) {
            return Err(format!("viewport mask used by opcode {o}"));
        }
    }
    let mut twins = HashMap::new();
    for old in chain_types {
        let el = m.pointee(old)?.1;
        twins.insert(old, m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, el])?);
    }
    let old_version = m.header[1] < 0x10400;
    let old = std::mem::take(&mut m.ins);
    m.ins = old
        .into_iter()
        .filter_map(|mut x| {
            match op(&x) {
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if x[3] == var => x[1] = twins[&x[1]],
                OP_DECORATE if x[1] == var => return None,
                OP_VARIABLE if x[2] == var => return None, // declared again below, after its new pointer type
                OP_ENTRY_POINT if old_version => {
                    let k = Module::interface_start(&x);
                    let rest: Vec<u32> = x[k..].iter().copied().filter(|&v| v != var).collect();
                    x.truncate(k);
                    x.extend(rest);
                    x[0] = head(OP_ENTRY_POINT, x.len());
                }
                _ => {}
            }
            Some(x)
        })
        .collect();
    m.insert_decl(vec![head(OP_VARIABLE, 4), pptr, var, SC_PRIVATE])?;
    m.index();
    let still = m.decos.list.iter().any(|d| m.is_builtin(d.0, BUILTIN_VIEWPORT_MASK_NV))
        || m.ins.iter().any(|x| {
            op(x) == OP_MEMBER_DECORATE && x[3] == DEC_BUILTIN && x.get(4) == Some(&BUILTIN_VIEWPORT_MASK_NV)
        });
    if !still {
        let layer = m.caps.contains(&CAP_VIEWPORT_INDEX_LAYER);
        m.ins.retain(|x| {
            !(op(x) == OP_CAPABILITY && x[1] == CAP_VIEWPORT_MASK_NV)
                && !(op(x) == OP_EXTENSION && !layer && string_at(x, 1).0 == b"SPV_NV_viewport_array2")
        });
        m.index();
    }
    Ok(true)
}

/// A vertex shader's input array as one input per element. Returns the locations split.
pub fn split_input_arrays(m: &mut Module) -> Result<Vec<u32>> {
    if m.model() != Some(0) {
        return Ok(Vec::new());
    }
    let mut done = Vec::new();
    let vars: Vec<u32> = m
        .interface()?
        .into_iter()
        .filter(|&v| m.vars.get(v).map(|x| x.1) == Some(SC_INPUT) && m.has_deco(v, DEC_LOCATION))
        .collect();
    for var in vars {
        let ptr = m.vars.get(var).ok_or("no variable")?.0;
        let t = m.pointee(ptr)?.1;
        if m.type_op(t) != OP_TYPE_ARRAY {
            continue;
        }
        let el = m.type_word(t, 2)?;
        let n = match m.consts.get(m.type_word(t, 3)?) {
            Some((_, v)) => *v.first().ok_or("empty constant")?,
            None => 0,
        };
        let base = m.deco_value(var, DEC_LOCATION)?.ok_or("no location")?;
        if m.type_op(el) != OP_TYPE_VECTOR || n == 0 || i64::from(n) > 32 - i64::from(base) {
            continue;
        }
        let mut chain_types = Vec::new();
        let mut in_fn = false;
        for x in &m.ins {
            let o = op(x);
            in_fn = (in_fn || o == OP_FUNCTION) && o != OP_FUNCTION_END;
            if matches!(o, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && x[3] == var {
                if !chain_types.contains(&x[1]) {
                    chain_types.push(x[1]);
                }
            } else if in_fn && o != OP_LOAD && maybe_ids(x).contains(&var) {
                return Err(format!("input array used by opcode {o}"));
            }
        }
        let mut twins = HashMap::new();
        for old in chain_types {
            let e = m.pointee(old)?.1;
            twins.insert(old, m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, e])?);
        }
        let pptr = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, t])?;
        let pin = m.add_type(OP_TYPE_POINTER, &[SC_INPUT, el])?;
        let ins: Vec<u32> = (0..n).map(|_| m.new_id()).collect();
        let new_version = m.header[1] >= 0x10400;
        let old = std::mem::take(&mut m.ins);
        m.ins = old
            .into_iter()
            .filter_map(|mut x| {
                match op(&x) {
                    OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if x[3] == var => x[1] = twins[&x[1]],
                    OP_DECORATE if x[1] == var => return None,
                    OP_VARIABLE if x[2] == var => return None, // declared again below as Private
                    OP_ENTRY_POINT => {
                        let k = Module::interface_start(&x);
                        let rest: Vec<u32> = x[k..].iter().copied().filter(|&v| v != var || new_version).collect();
                        x.truncate(k);
                        x.extend(rest);
                        x.extend_from_slice(&ins);
                        x[0] = head(OP_ENTRY_POINT, x.len());
                    }
                    _ => {}
                }
                Some(x)
            })
            .collect();
        let at = m.first_decorate()?;
        m.ins.splice(at..at, ins.iter().zip(base..).map(|(&v, l)| vec![head(OP_DECORATE, 4), v, DEC_LOCATION, l]));
        m.insert_decl(vec![head(OP_VARIABLE, 4), pptr, var, SC_PRIVATE])?;
        for &v in &ins {
            m.insert_decl(vec![head(OP_VARIABLE, 4), pin, v, SC_INPUT])?;
        }
        m.index();
        let loads: Vec<u32> = ins.iter().map(|_| m.new_id()).collect();
        let whole = m.new_id();
        let k = m.first_block_insert_point(m.entry_function()?)?;
        let mut new: Vec<Inst> = loads.iter().zip(&ins).map(|(&l, &v)| vec![head(OP_LOAD, 4), el, l, v]).collect();
        let mut construct = vec![t, whole];
        construct.extend_from_slice(&loads);
        new.push(inst(OP_COMPOSITE_CONSTRUCT, &construct));
        new.push(vec![head(OP_STORE, 3), var, whole]);
        m.ins.splice(k..k, new);
        done.extend((0..n).map(|i| base + i));
    }
    if !done.is_empty() {
        m.index();
    }
    Ok(done)
}
