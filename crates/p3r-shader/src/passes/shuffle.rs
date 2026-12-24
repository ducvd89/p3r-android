//! A compute module's subgroup shuffles through workgroup memory, for drivers without the instruction.

use super::module::*;
use std::collections::{BTreeSet, HashMap, HashSet};

const SCOPE_SUBGROUP: u32 = 3;
const SEM_ACQ_REL_WORKGROUP: u32 = 0x8 | 0x100;
const BUILTIN_SUBGROUP_SIZE: u32 = 36;
const BUILTIN_SUBGROUP_ID: u32 = 40;
const BUILTIN_SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
const CAP_GROUP_NON_UNIFORM: u32 = 61;
const EXEC_MODE_LOCAL_SIZE: u32 = 17;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Value {
    Id(u32),
    Load(u32, u32),
    Input(Vec<u32>),
    Op(u32, usize, usize),
}

/// Value numbers within a block of the translator's code, which keeps its registers in Function variables.
struct BlockValues {
    /// input access chain → variable and indices
    inptr: HashMap<u32, Vec<u32>>,
    fvars: HashSet<u32>,
    fbase: HashMap<u32, u32>,
    ver: HashMap<u32, u32>,
    stored: HashMap<u32, u32>,
    vn: HashMap<u32, usize>,
    /// equal values have one number
    table: HashMap<Value, usize>,
}

impl BlockValues {
    fn number(&mut self, v: Value) -> usize {
        let n = self.table.len();
        *self.table.entry(v).or_insert(n)
    }
    fn get(&mut self, i: u32) -> usize {
        match self.vn.get(&i) {
            Some(&n) => n,
            None => self.number(Value::Id(i)),
        }
    }
    fn base(&self, p: u32) -> u32 {
        self.fbase.get(&p).copied().unwrap_or(p)
    }
    fn local(&self, p: u32) -> bool {
        self.fvars.contains(&p) || self.fbase.contains_key(&p)
    }
    fn bump(&mut self, p: u32) {
        let b = self.base(p);
        *self.ver.entry(b).or_insert(0) += 1;
        self.stored.remove(&b);
    }
    fn see(&mut self, m: &Module, x: &[u32]) {
        let o = op(x);
        let is_input = |v: u32| m.vars.get(v).is_some_and(|v| v.1 == SC_INPUT);
        match o {
            OP_FUNCTION => {
                self.fvars.clear();
                self.fbase.clear();
                self.ver.clear();
                self.stored.clear();
                self.vn.clear();
            }
            OP_LABEL => self.stored.clear(),
            OP_VARIABLE if x.len() > 3 && x[3] == SC_FUNCTION => {
                self.fvars.insert(x[2]);
            }
            OP_FUNCTION_PARAMETER
                if m.type_op(x[1]) == OP_TYPE_POINTER && m.types.get(x[1]).map(|t| t[2]) == Some(SC_FUNCTION) =>
            {
                self.fvars.insert(x[2]);
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if self.local(x[3]) => {
                let b = self.base(x[3]);
                self.fbase.insert(x[2], b);
            }
            OP_STORE if self.local(x[1]) => {
                self.bump(x[1]);
                if self.fvars.contains(&x[1]) {
                    self.stored.insert(x[1], x[2]);
                }
            }
            OP_LOAD if self.fvars.contains(&x[3]) => {
                let p = x[3];
                let n = match self.stored.get(&p) {
                    Some(&s) => self.get(s),
                    None => {
                        let b = self.base(p);
                        let v = self.ver.get(&b).copied().unwrap_or(0);
                        self.number(Value::Load(b, v))
                    }
                };
                self.vn.insert(x[2], n);
            }
            OP_LOAD if self.inptr.contains_key(&x[3]) || is_input(x[3]) => {
                let key = self.inptr.get(&x[3]).cloned().unwrap_or_else(|| vec![x[3]]);
                let n = self.number(Value::Input(key));
                self.vn.insert(x[2], n);
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if is_input(x[3]) && x[4..].iter().all(|&i| m.consts.contains(i)) => {
                self.inptr.insert(x[2], x[3..].to_vec());
            }
            OP_BITCAST | OP_COPY_OBJECT => {
                let n = self.get(x[3]);
                self.vn.insert(x[2], n);
            }
            OP_IADD | OP_ISUB | OP_IMUL | OP_SHR_LOGICAL | OP_SHR_ARITH | OP_SHL_LOGICAL | OP_BITWISE_OR | OP_BITWISE_XOR
            | OP_BITWISE_AND => {
                let (a, b) = (self.get(x[3]), self.get(x[4]));
                let n = self.number(Value::Op(o, a, b));
                self.vn.insert(x[2], n);
            }
            OP_FUNCTION_CALL => {
                for &p in x.iter().skip(4) {
                    if self.local(p) {
                        self.bump(p);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The Input variable of a builtin, added when the module has none.
fn input_builtin(m: &mut Module, builtin: u32, ty: u32) -> Result<u32> {
    for vid in m.interface()? {
        let Some(&(ptr, c)) = m.vars.get(vid) else { continue };
        if c != SC_INPUT {
            continue;
        }
        if m.is_builtin(vid, builtin) {
            return Ok(vid);
        }
        let t = m.pointee(ptr)?.1;
        if m.ins.iter().any(|x| op(x) == OP_MEMBER_DECORATE && x[1] == t && x[3] == DEC_BUILTIN && x.get(4) == Some(&builtin)) {
            break; // a block member: a variable of its own is needed
        }
    }
    let p = m.add_type(OP_TYPE_POINTER, &[SC_INPUT, ty])?;
    let v = m.new_id();
    m.insert_decl(vec![head(OP_VARIABLE, 4), p, v, SC_INPUT])?;
    let at = m.first_decorate()?;
    m.ins.insert(at, vec![head(OP_DECORATE, 4), v, DEC_BUILTIN, builtin]);
    m.add_interface(v)?;
    m.index();
    Ok(v)
}

/// Bytes of the Workgroup variables (arrays of 32-bit scalars or vectors); None for another type.
fn workgroup_bytes(m: &Module) -> Result<Option<u64>> {
    let mut n = 0u64;
    for &(_, (ptr, sc)) in &m.vars.list {
        if sc != SC_WORKGROUP {
            continue;
        }
        let (t, count) = m.strip_arrays(m.pointee(ptr)?.1)?;
        let comps = if m.type_op(t) == OP_TYPE_VECTOR { m.type_word(t, 3)? } else { 1 };
        let s = m.scalar_of(t);
        if !matches!(m.type_op(s), OP_TYPE_INT | OP_TYPE_FLOAT) || m.type_word(s, 2)? != 32 || count == 0 {
            return Ok(None);
        }
        n = n.saturating_add(4u64.saturating_mul(u64::from(comps)).saturating_mul(count));
    }
    Ok(Some(n))
}

/// Returns the bytes of workgroup memory added; 0 leaves the module unchanged.
pub fn shuffle_lds(m: &mut Module, shared_max: u32) -> Result<u32> {
    if m.model() != Some(5) {
        return Ok(0);
    }
    let shuf: HashSet<u32> = m
        .ins
        .iter()
        .filter(|x| {
            op(x) == OP_GROUP_NON_UNIFORM_SHUFFLE
                && matches!(m.type_op(x[1]), OP_TYPE_INT | OP_TYPE_FLOAT)
                && m.types.get(x[1]).map(|t| t[2]) == Some(32)
                && m.consts.get(x[3]).is_some_and(|c| c.1[..] == [SCOPE_SUBGROUP])
        })
        .map(|x| x[2])
        .collect();
    let ls = m.modes.iter().find(|x| x.first() == Some(&EXEC_MODE_LOCAL_SIZE) && x.len() >= 4).map(|x| [x[1], x[2], x[3]]);
    let used = workgroup_bytes(m)?;
    let (Some(ls), Some(used)) = (ls, used) else { return Ok(0) };
    if shuf.is_empty() {
        return Ok(0);
    }
    // a row: SubgroupId * SubgroupSize + lane, subgroups of up to 128 lanes
    let words = ls.iter().fold(1u128, |a, &b| a.saturating_mul(u128::from(b))).div_ceil(128).saturating_mul(128);
    if u128::from(used).saturating_add(words.saturating_mul(8)) > u128::from(shared_max) {
        return Ok(0);
    }
    let words = words as u32;
    let u32t = m.add_type(OP_TYPE_INT, &[32, 0])?;
    let len = m.add_const(u32t, 2 * words)?;
    let arr = m.add_type(OP_TYPE_ARRAY, &[u32t, len])?;
    let p_arr = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, arr])?;
    let p_u = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, u32t])?;
    let xs = m.new_id();
    m.insert_decl(vec![head(OP_VARIABLE, 4), p_arr, xs, SC_WORKGROUP])?;
    let row_off = m.add_const(u32t, words)?;
    let scope = m.add_const(u32t, SCOPE_SUBGROUP)?;
    let semantics = m.add_const(u32t, SEM_ACQ_REL_WORKGROUP)?;
    let sgid = input_builtin(m, BUILTIN_SUBGROUP_ID, u32t)?;
    let sgsz = input_builtin(m, BUILTIN_SUBGROUP_SIZE, u32t)?;
    let sgl = input_builtin(m, BUILTIN_SUBGROUP_LOCAL_INVOCATION_ID, u32t)?;
    if !m.caps.contains(&CAP_GROUP_NON_UNIFORM) {
        m.insert_capability(CAP_GROUP_NON_UNIFORM)?;
    }
    m.insert_name(xs, "dm_shuffle_rows")?;
    let barrier = vec![head(OP_CONTROL_BARRIER, 4), scope, scope, semantics];
    m.index();
    // Functions that exchange, themselves or through a call: a call of one ends the caller's run of exchanges.
    let mut calls: HashMap<u32, (bool, BTreeSet<u32>)> = HashMap::new();
    let mut cur = None;
    for x in &m.ins {
        match op(x) {
            OP_FUNCTION => {
                cur = Some(x[2]);
                calls.insert(x[2], Default::default());
            }
            OP_GROUP_NON_UNIFORM_SHUFFLE if shuf.contains(&x[2]) => {
                calls.get_mut(&cur.ok_or("shuffle outside a function")?).ok_or("no function")?.0 = true;
            }
            OP_FUNCTION_CALL => {
                calls.get_mut(&cur.ok_or("call outside a function")?).ok_or("no function")?.1.insert(x[3]);
            }
            _ => {}
        }
    }
    let mut exch: HashSet<u32> = calls.iter().filter(|(_, c)| c.0).map(|(&f, _)| f).collect();
    loop {
        let more: Vec<u32> = calls
            .iter()
            .filter(|(f, c)| !exch.contains(f) && c.1.iter().any(|x| exch.contains(x)))
            .map(|(&f, _)| f)
            .collect();
        if more.is_empty() {
            break;
        }
        exch.extend(more);
    }
    let mut v = BlockValues {
        inptr: HashMap::new(),
        fvars: HashSet::new(),
        fbase: HashMap::new(),
        ver: HashMap::new(),
        stored: HashMap::new(),
        vn: HashMap::new(),
        table: HashMap::new(),
    };
    let old = std::mem::take(&mut m.ins);
    let mut out: Vec<Inst> = Vec::with_capacity(old.len() + shuf.len() * 12);
    let mut trail: BTreeSet<usize> = BTreeSet::new(); // positions in `out` after an exchange's read that take a barrier
    // the value each row holds in this block, rows read since the last barrier, the last exchange's read
    let mut rows: [Option<usize>; 2] = [None, None];
    let mut dirty = [false, false];
    let mut last: Option<usize> = None;
    let em = |m: &mut Module, out: &mut Vec<Inst>, o: u32, ty: u32, operands: &[u32]| {
        let r = m.new_id();
        let mut x = vec![head(o, 3 + operands.len()), ty, r];
        x.extend_from_slice(operands);
        out.push(x);
        r
    };
    for x in old {
        let o = op(&x);
        if matches!(o, OP_LABEL | OP_FUNCTION_END) || (o == OP_FUNCTION_CALL && exch.contains(&x[3])) {
            // the last exchange gets a trailing barrier, and the rows' contents count as unknown after it
            trail.extend(last);
            (rows, dirty, last) = ([None, None], [false, false], None);
        }
        v.see(m, &x);
        if o != OP_GROUP_NON_UNIFORM_SHUFFLE || !shuf.contains(&x[2]) {
            out.push(x);
            continue;
        }
        let key = v.get(x[4]);
        let row = (0..2).find(|&r| rows[r] == Some(key));
        let a = em(m, &mut out, OP_LOAD, u32t, &[sgid]);
        let b = em(m, &mut out, OP_LOAD, u32t, &[sgsz]);
        let sg = em(m, &mut out, OP_IMUL, u32t, &[a, b]);
        let (row, base) = match row {
            Some(row) => {
                let base = if row == 0 { sg } else { em(m, &mut out, OP_IADD, u32t, &[sg, row_off]) };
                (row, base)
            }
            None => {
                // store into a row nothing has read since the last barrier
                let mut clean: Vec<usize> = (0..2).filter(|&r| !dirty[r]).collect();
                if clean.is_empty() {
                    trail.extend(last);
                    clean = vec![0, 1];
                }
                let row = clean.iter().copied().find(|&r| rows[r].is_none()).unwrap_or(clean[0]);
                let base = if row == 0 { sg } else { em(m, &mut out, OP_IADD, u32t, &[sg, row_off]) };
                let val = if x[1] == u32t { x[4] } else { em(m, &mut out, OP_BITCAST, u32t, &[x[4]]) };
                let lane = em(m, &mut out, OP_LOAD, u32t, &[sgl]);
                let at = em(m, &mut out, OP_IADD, u32t, &[base, lane]);
                let p = em(m, &mut out, OP_ACCESS_CHAIN, p_u, &[xs, at]);
                out.push(vec![head(OP_STORE, 3), p, val]);
                out.push(barrier.clone());
                rows[row] = Some(key);
                dirty = [false, false]; // the barrier orders every earlier read
                (row, base)
            }
        };
        dirty[row] = true;
        let at = em(m, &mut out, OP_IADD, u32t, &[base, x[5]]);
        let p = em(m, &mut out, OP_ACCESS_CHAIN, p_u, &[xs, at]);
        let r = em(m, &mut out, OP_LOAD, u32t, &[p]);
        let copy = if x[1] == u32t { OP_COPY_OBJECT } else { OP_BITCAST };
        out.push(vec![head(copy, 4), x[1], x[2], r]);
        last = Some(out.len());
    }
    let n = out.len();
    let mut with = Vec::with_capacity(n + trail.len());
    for (k, x) in out.into_iter().enumerate() {
        if trail.contains(&k) {
            with.push(barrier.clone());
        }
        with.push(x);
    }
    if trail.contains(&n) {
        with.push(barrier.clone());
    }
    m.ins = with;
    m.index();
    Ok(8 * words)
}
