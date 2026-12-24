//! The raw global memory load helpers' calls replaced by one generated function per helper and run length: the pool
//! table entry of the last access kept, and a run of up to four words read at once when the entry holds them all.

use super::module::*;
use std::collections::{BTreeSet, HashMap, HashSet};

const GMEM_RUN_WORDS: usize = 4;
/// A module with fewer raw load calls is left as it is.
const GMEM_CACHE_MIN_CALLS: usize = 4;
const LOOP_DONT_UNROLL: u32 = 2;

/// Instructions that may not lie between the calls of one run: they write or order memory, or end the invocation.
fn breaks_run(o: u32) -> bool {
    matches!(o, 63 | 64 | 99 | 218..=221 | 224 | 225 | 252 | 4416 | 4448 | 5294 | 5295 | 5364 | 5365 | 5380 | 227..=242)
}

/// result id → instruction index within `body`, for instructions with a result (labels left out)
fn defs_of(body: &[Inst]) -> HashMap<u32, usize> {
    body.iter()
        .enumerate()
        .filter(|(_, x)| x.len() > 2 && !no_result(op(x)) && op(x) != OP_LABEL)
        .map(|(k, x)| (x[2], k))
        .collect()
}

struct Defs<'a> {
    body: &'a [Inst],
    at: HashMap<u32, usize>,
}

impl<'a> Defs<'a> {
    fn new(body: &'a [Inst]) -> Self {
        Defs { body, at: defs_of(body) }
    }
    fn get(&self, v: u32) -> Option<&'a Inst> {
        let body: &'a [Inst] = self.body;
        self.at.get(&v).map(|&k| &body[k])
    }
    /// The value through bit-preserving casts.
    fn root(&self, mut v: u32) -> u32 {
        for _ in 0..=self.body.len() {
            match self.get(v) {
                Some(x) if matches!(op(x), OP_BITCAST | OP_COPY_OBJECT) => v = x[3],
                _ => break,
            }
        }
        v
    }
}

/// The storage class of the variable a pointer is into.
fn store_class(m: &Module, defs: &Defs, mut p: u32) -> Option<u32> {
    for _ in 0..=defs.body.len() {
        match defs.get(p) {
            Some(x) if matches!(op(x), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COPY_OBJECT) => p = x[3],
            _ => break,
        }
    }
    m.vars.get(p).map(|v| v.1)
}

#[derive(Clone)]
struct Helper {
    lo: u32,
    hi: u32,
    table: u32,
    tptr: u32,
    ity: u32,
    word: u32,
    pptr: u32,
    member: Option<(u32, u32)>,
    mem: Vec<u32>,
}

fn is_zero_const(m: &Module, i: u32) -> bool {
    m.consts.get(i).is_some_and(|c| c.1[..] == [0])
}

/// `f`'s facts when it is a raw load helper of one of the pool tables, else None.
fn raw_load_helper(m: &Module, f: u32, tables: &HashSet<u32>) -> Result<Option<Helper>> {
    let (a, e) = m.function_range(f)?;
    let body = &m.ins[a..=e];
    if body.len() < 4 {
        return Ok(None);
    }
    let rty = body[0][1];
    let params: Vec<&Inst> = body[1..3].iter().filter(|x| op(x) == OP_FUNCTION_PARAMETER).collect();
    if params.len() != 2 || op(&body[3]) == OP_FUNCTION_PARAMETER {
        return Ok(None);
    }
    let width = |t: u32| m.int_type(t).map_or(0, |t| t.0);
    if [rty, params[0][1], params[1][1]].iter().any(|&t| width(t) != 32) {
        return Ok(None);
    }
    let cu: Vec<&Inst> = body.iter().filter(|x| op(x) == OP_CONVERT_U_TO_PTR).collect();
    if cu.len() != 1 {
        return Ok(None);
    }
    let cu = cu[0];
    let (sc, mut pt) = m.pointee(cu[1])?;
    if sc != SC_PHYSICAL_STORAGE_BUFFER {
        return Ok(None);
    }
    let mut ptr = cu[2];
    let mut member = None;
    let has = |x: &Inst, v: u32| x[1..].contains(&v);
    if m.type_op(pt) == OP_TYPE_STRUCT {
        // a block of one word: its member 0
        let uses: Vec<&Inst> = body.iter().filter(|x| has(x, ptr) && !std::ptr::eq(*x, cu)).collect();
        if uses.len() != 1
            || op(uses[0]) != OP_ACCESS_CHAIN
            || uses[0].len() != 5
            || uses[0][3] != ptr
            || !is_zero_const(m, uses[0][4])
        {
            return Ok(None);
        }
        member = Some((uses[0][1], uses[0][4]));
        ptr = uses[0][2];
        pt = m.pointee(uses[0][1])?.1;
    }
    if width(pt) != 32 {
        return Ok(None);
    }
    let uses: Vec<&Inst> = body.iter().filter(|x| has(x, ptr) && x.get(2) != Some(&ptr)).collect();
    if uses.len() != 1 || op(uses[0]) != OP_LOAD || uses[0][3] != ptr {
        return Ok(None);
    }
    let load = uses[0];
    let defs = Defs::new(body);
    for x in body {
        let o = op(x);
        if breaks_run(o)
            || o == OP_FUNCTION_CALL
            || (o == OP_STORE && !matches!(store_class(m, &defs, x[1]), Some(SC_FUNCTION | SC_PRIVATE)))
        {
            return Ok(None);
        }
    }
    let chains: Vec<&Inst> = body.iter().filter(|x| op(x) == OP_ACCESS_CHAIN && tables.contains(&x[3])).collect();
    if chains.is_empty()
        || chains.iter().any(|x| x[3] != chains[0][3])
        || chains.iter().any(|x| x.len() != 6 || !is_zero_const(m, x[4]))
    {
        return Ok(None);
    }
    let tptr = chains[0][1];
    let (tsc, tpt) = m.pointee(tptr)?;
    if !matches!(tsc, SC_UNIFORM | SC_STORAGE_BUFFER) || width(tpt) != 32 {
        return Ok(None);
    }
    let zero = |v: u32| is_zero_const(m, v) || m.ins[..a].iter().any(|y| op(y) == OP_CONSTANT_NULL && y[2] == v);
    let rets: Vec<u32> = body.iter().filter(|x| op(x) == OP_RETURN_VALUE).map(|x| x[1]).collect();
    if rets.is_empty()
        || rets.iter().any(|&v| defs.root(v) != load[2] && !zero(v))
        || !rets.iter().any(|&v| defs.root(v) == load[2])
    {
        return Ok(None);
    }
    Ok(Some(Helper {
        lo: params[0][1],
        hi: params[1][1],
        table: chains[0][3],
        tptr,
        ity: m.consts.get(chains[0][4]).ok_or("no constant")?.0,
        word: pt,
        pptr: cu[1],
        member,
        mem: load[4..].to_vec(),
    }))
}

/// (base, high word, offset): the address is (high:base) + offset
type Address = (u32, u32, u32);

fn address(m: &Module, d: &Defs, lo: u32, hi: u32) -> Option<Address> {
    let cval = |v: u32| match m.consts.get(d.root(v)) {
        Some((_, c)) if c.len() == 1 => Some(c[0]),
        _ => None,
    };
    let Some(x) = d.get(d.root(lo)).filter(|x| op(x) == OP_IADD && (cval(x[3]).is_some() != cval(x[4]).is_some())) else {
        return Some((d.root(lo), d.root(hi), 0));
    };
    let (b, c) = match cval(x[3]) {
        Some(c) => (d.root(x[4]), c),
        None => (d.root(x[3]), cval(x[4])?),
    };
    let Some(y) = d.get(d.root(hi)).filter(|y| op(y) == OP_IADD) else {
        return (c == 0).then(|| (b, d.root(hi), c));
    };
    // the high word with the translator's carry (b + c < b)
    for (h, s) in [(y[3], y[4]), (y[4], y[3])] {
        let Some(s) = d.get(d.root(s)).filter(|s| op(s) == OP_SELECT && cval(s[4]) == Some(1) && cval(s[5]) == Some(0)) else {
            continue;
        };
        if let Some(lt) = d.get(d.root(s[3])) {
            if op(lt) == OP_ULESS_THAN && d.root(lt[3]) == d.root(lo) && d.root(lt[4]) == b {
                return Some((b, d.root(h), c));
            }
        }
    }
    None
}

struct Call {
    k: usize,
    helper: u32,
    lo: u32,
    hi: u32,
    ty: u32,
    id: u32,
    address: Option<Address>,
}

/// Calls in one block with nothing between them that writes or orders memory, at addresses a word apart.
fn find_runs(m: &Module, body: &[Inst], helpers: &HashMap<u32, Helper>, mut push: impl FnMut(Vec<Call>)) {
    let defs = Defs::new(body);
    let mut cur: Vec<Call> = Vec::new();
    for (k, x) in body.iter().enumerate() {
        let o = op(x);
        if o == OP_FUNCTION_CALL && helpers.contains_key(&x[3]) && x.len() == 6 {
            let ad = address(m, &defs, x[4], x[5]);
            let call = Call { k, helper: x[3], lo: x[4], hi: x[5], ty: x[1], id: x[2], address: ad };
            let follows = match (cur.last(), ad) {
                (Some(prev), Some(ad)) => prev.address.is_some_and(|p| {
                    call.helper == prev.helper && ad.0 == p.0 && ad.1 == p.1 && u64::from(ad.2) == u64::from(p.2) + 4
                }),
                _ => false,
            };
            if follows && cur.len() < GMEM_RUN_WORDS {
                cur.push(call);
                continue;
            }
            if !cur.is_empty() {
                push(std::mem::take(&mut cur));
            }
            cur.push(call);
            continue;
        }
        if o == OP_LABEL
            || breaks_run(o)
            || o == OP_FUNCTION_CALL
            || (o == OP_STORE && !matches!(store_class(m, &defs, x[1]), Some(SC_FUNCTION | SC_PRIVATE)))
        {
            if !cur.is_empty() {
                push(std::mem::take(&mut cur));
            }
        }
    }
    if !cur.is_empty() {
        push(cur);
    }
}

#[derive(Clone, Copy)]
struct Types {
    bty: u32,
    u32t: u32,
    v2: u32,
    v4: u32,
    u64t: u32,
    z4: u32,
    /// constants 0, 1, 4, 11, 13, 21, 256, 8191, 0xffffffff, 8, 12
    zero: u32,
    one: u32,
    u4: u32,
    u11: u32,
    u13: u32,
    u21: u32,
    u256: u32,
    u8191: u32,
    all: u32,
    u8_: u32,
    u12: u32,
}

impl Types {
    /// The constant 4 k for k in 1..4.
    fn words(&self, k: usize) -> u32 {
        [self.zero, self.u4, self.u8_, self.u12][k & 3]
    }
}

/// The instruction list of a generated function.
struct Gen<'a> {
    m: &'a mut Module,
    ins: Vec<Inst>,
    t: Types,
    h: Helper,
    /// constants 0..=8 of the table index type
    idx: [u32; 9],
}

impl Gen<'_> {
    fn op(&mut self, o: u32, operands: &[u32]) {
        self.ins.push(inst(o, operands));
    }
    fn val(&mut self, o: u32, ty: u32, operands: &[u32]) -> u32 {
        let r = self.m.new_id();
        let mut x = vec![head(o, operands.len() + 3), ty, r];
        x.extend_from_slice(operands);
        self.ins.push(x);
        r
    }
    fn cast(&mut self, v: u32, from: u32, to: u32) -> u32 {
        if from == to { v } else { self.val(OP_BITCAST, to, &[v]) }
    }
    fn iadd(&mut self, a: u32, b: u32) -> u32 {
        self.val(OP_IADD, self.t.u32t, &[a, b])
    }
    fn u(&mut self, o: u32, a: u32, b: u32) -> u32 {
        self.val(o, self.t.u32t, &[a, b])
    }
    fn b(&mut self, o: u32, a: u32, b: u32) -> u32 {
        self.val(o, self.t.bty, &[a, b])
    }
    fn select(&mut self, c: u32, a: u32, b: u32) -> u32 {
        self.val(OP_SELECT, self.t.u32t, &[c, a, b])
    }
    /// Table word `w` of entry `idx` (of the index type) as u32.
    fn word(&mut self, idx: u32, w: usize) -> Result<u32> {
        let ity = self.h.ity;
        let mul = self.val(OP_IMUL, ity, &[idx, self.idx[8]]);
        let add = self.val(OP_IADD, ity, &[mul, self.idx[w]]);
        let p = self.val(OP_ACCESS_CHAIN, self.h.tptr, &[self.h.table, self.idx[0], add]);
        let t = self.m.pointee(self.h.tptr)?.1;
        let v = self.val(OP_LOAD, t, &[p]);
        Ok(self.cast(v, t, self.t.u32t))
    }
    /// (ahi:alo) < (bhi:blo), or <=
    fn lt(&mut self, ahi: u32, alo: u32, bhi: u32, blo: u32, eq: bool) -> u32 {
        let a = self.b(OP_ULESS_THAN, ahi, bhi);
        let c = self.b(OP_IEQUAL, ahi, bhi);
        let d = self.b(if eq { OP_ULESS_THAN_EQUAL } else { OP_ULESS_THAN }, alo, blo);
        let both = self.b(OP_LOGICAL_AND, c, d);
        self.b(OP_LOGICAL_OR, a, both)
    }
    fn add64(&mut self, alo: u32, ahi: u32, blo: u32, bhi: u32) -> (u32, u32) {
        let lo = self.iadd(alo, blo);
        let sum = self.iadd(ahi, bhi);
        let carry = self.b(OP_ULESS_THAN, lo, alo);
        let c = self.select(carry, self.t.one, self.t.zero);
        (lo, self.iadd(sum, c))
    }
    /// The word at a physical address.
    fn access(&mut self, alo: u32, ahi: u32) -> u32 {
        let pair = self.val(OP_COMPOSITE_CONSTRUCT, self.t.v2, &[alo, ahi]);
        let addr = self.val(OP_BITCAST, self.t.u64t, &[pair]);
        let mut p = self.val(OP_CONVERT_U_TO_PTR, self.h.pptr, &[addr]);
        if let Some((ty, zero)) = self.h.member {
            p = self.val(OP_ACCESS_CHAIN, ty, &[p, zero]);
        }
        let mut operands = vec![p];
        operands.extend_from_slice(&self.h.mem);
        let v = self.val(OP_LOAD, self.h.word, &operands);
        self.cast(v, self.h.word, self.t.u32t)
    }
}

/// The function for runs of `n` words of helper `h`: (low, high) of the first word → uvec4 of the words' bits.
fn cached_load_fn(m: &mut Module, h: &Helper, n: usize, cache: &[u32; 6], t: Types) -> Result<u32> {
    let mut idx = [0; 9];
    for (i, v) in idx.iter_mut().enumerate() {
        *v = m.add_const(h.ity, i as u32)?;
    }
    let i4096 = m.add_const(h.ity, 4096)?;
    let fid = m.new_id();
    let plo = m.new_id();
    let phi = m.new_id();
    let fty = m.add_type(OP_TYPE_FUNCTION, &[t.v4, h.lo, h.hi])?;
    let [e, hot, cold, merge] = std::array::from_fn(|_| m.new_id());
    let ity = h.ity;
    let mut g = Gen { m, ins: Vec::with_capacity(256), t, h: h.clone(), idx };
    g.op(OP_FUNCTION, &[t.v4, fid, 0, fty]);
    g.op(OP_FUNCTION_PARAMETER, &[h.lo, plo]);
    g.op(OP_FUNCTION_PARAMETER, &[h.hi, phi]);
    g.op(OP_LABEL, &[e]);
    let lu = g.cast(plo, h.lo, t.u32t);
    let hu = g.cast(phi, h.hi, t.u32t);
    let (mut al, mut ah) = (vec![lu], vec![hu]);
    for k in 1..n {
        let (x, y) = g.add64(lu, hu, t.words(k), t.zero);
        al.push(x);
        ah.push(y);
    }
    let c: Vec<u32> = cache.iter().map(|&v| g.val(OP_LOAD, t.u32t, &[v])).collect();
    let from = g.lt(c[1], c[0], hu, lu, true);
    let to = g.lt(ah[n - 1], al[n - 1], c[3], c[2], false);
    let hit = g.b(OP_LOGICAL_AND, from, to);
    g.op(OP_SELECTION_MERGE, &[merge, 0]);
    g.op(OP_BRANCH_CONDITIONAL, &[hit, hot, cold]);
    // every word in the kept entry
    g.op(OP_LABEL, &[hot]);
    let mut hv = Vec::new();
    for k in 0..n {
        let (x, y) = g.add64(al[k], ah[k], c[4], c[5]);
        hv.push(g.access(x, y));
    }
    hv.resize(4, t.zero);
    let hr = g.val(OP_COMPOSITE_CONSTRUCT, t.v4, &hv);
    g.op(OP_BRANCH, &[merge]);
    // each word looked up: hint, else search; its entry kept when it holds the word
    let [lh, lb, lc, lm, sb, sh, sbb, sc, sm, smm] = std::array::from_fn(|_| g.m.new_id());
    let [k0, acc, k1, acc2, x0, s0, x1, s1] = std::array::from_fn(|_| g.m.new_id());
    g.op(OP_LABEL, &[cold]);
    g.op(OP_BRANCH, &[lh]);
    g.op(OP_LABEL, &[lh]);
    g.op(OP_PHI, &[t.u32t, k0, t.zero, cold, k1, lc]);
    g.op(OP_PHI, &[t.v4, acc, t.z4, cold, acc2, lc]);
    g.op(OP_LOOP_MERGE, &[lm, lc, LOOP_DONT_UNROLL]);
    g.op(OP_BRANCH, &[lb]);
    g.op(OP_LABEL, &[lb]);
    let off = g.u(OP_IMUL, k0, t.u4);
    let (x, y) = g.add64(lu, hu, off, t.zero);
    let shl = g.u(OP_SHL_LOGICAL, y, t.u11);
    let shr = g.u(OP_SHR_LOGICAL, x, t.u21);
    let chunk = g.u(OP_BITWISE_OR, shl, shr);
    let slot = g.u(OP_BITWISE_AND, chunk, t.u8191);
    let slot = g.cast(slot, t.u32t, ity);
    let hw = g.word(slot, 6)?;
    let hidx = g.u(OP_BITWISE_AND, hw, t.u8191);
    let used = g.b(OP_INOT_EQUAL, hidx, t.zero);
    let tag = g.u(OP_SHR_LOGICAL, hw, t.u13);
    let same = g.b(OP_IEQUAL, tag, chunk);
    let both = g.b(OP_LOGICAL_AND, used, same);
    let in_range = g.b(OP_ULESS_THAN, y, t.u256);
    let hok = g.b(OP_LOGICAL_AND, both, in_range);
    let hidx_i = g.cast(hidx, t.u32t, ity);
    let end_hi = g.word(hidx_i, 3)?;
    let end_lo = g.word(hidx_i, 2)?;
    let below = g.lt(y, x, end_hi, end_lo, false);
    let hok = g.b(OP_LOGICAL_AND, hok, below);
    g.op(OP_SELECTION_MERGE, &[smm, 0]);
    g.op(OP_BRANCH_CONDITIONAL, &[hok, smm, sb]);
    g.op(OP_LABEL, &[sb]);
    g.op(OP_BRANCH, &[sh]);
    g.op(OP_LABEL, &[sh]);
    g.op(OP_PHI, &[ity, x0, g.idx[0], sb, x1, sc]);
    g.op(OP_PHI, &[ity, s0, i4096, sb, s1, sc]);
    g.op(OP_LOOP_MERGE, &[sm, sc, LOOP_DONT_UNROLL]);
    g.op(OP_BRANCH, &[sbb]);
    g.op(OP_LABEL, &[sbb]);
    let nx = g.val(OP_IADD, ity, &[x0, s0]);
    let w1 = g.word(nx, 1)?;
    let w0 = g.word(nx, 0)?;
    let le = g.lt(w1, w0, y, x, true);
    g.op(OP_SELECT, &[ity, x1, le, nx, x0]);
    g.op(OP_SHR_LOGICAL, &[ity, s1, s0, g.idx[1]]);
    let more = g.b(OP_INOT_EQUAL, s1, g.idx[0]);
    g.op(OP_BRANCH, &[sc]);
    g.op(OP_LABEL, &[sc]);
    g.op(OP_BRANCH_CONDITIONAL, &[more, sh, sm]);
    g.op(OP_LABEL, &[sm]);
    g.op(OP_BRANCH, &[smm]);
    g.op(OP_LABEL, &[smm]);
    let found_at = g.val(OP_PHI, ity, &[hidx_i, lb, x1, sm]);
    let mut ws = [0; 6];
    for (w, v) in ws.iter_mut().enumerate() {
        *v = g.word(found_at, w)?;
    }
    let after = g.lt(ws[1], ws[0], y, x, true);
    let before = g.lt(y, x, ws[3], ws[2], false);
    let found = g.b(OP_LOGICAL_AND, after, before);
    for (&v, &wv) in cache.iter().zip(&ws) {
        let old = g.val(OP_LOAD, t.u32t, &[v]);
        let new = g.select(found, wv, old);
        g.op(OP_STORE, &[v, new]);
    }
    let (pl, ph) = g.add64(x, y, ws[4], ws[5]);
    let sink0 = g.word(g.idx[0], 6)?;
    let sink1 = g.word(g.idx[0], 7)?;
    let al_ = g.select(found, pl, sink0);
    let ah_ = g.select(found, ph, sink1);
    let got = g.access(al_, ah_);
    let kept = g.select(found, got, t.zero);
    g.op(OP_VECTOR_INSERT_DYNAMIC, &[t.v4, acc2, acc, kept, k0]);
    g.op(OP_IADD, &[t.u32t, k1, k0, t.one]);
    let count = g.m.add_const(t.u32t, n as u32)?;
    let more2 = g.b(OP_ULESS_THAN, k1, count);
    g.op(OP_BRANCH, &[lc]);
    g.op(OP_LABEL, &[lc]);
    g.op(OP_BRANCH_CONDITIONAL, &[more2, lh, lm]);
    g.op(OP_LABEL, &[lm]);
    g.op(OP_BRANCH, &[merge]);
    g.op(OP_LABEL, &[merge]);
    let r = g.val(OP_PHI, t.v4, &[hr, hot, acc2, lm]);
    g.op(OP_RETURN_VALUE, &[r]);
    g.op(OP_FUNCTION_END, &[]);
    let mut ins = std::mem::take(&mut g.ins);
    g.m.ins.append(&mut ins);
    Ok(fid)
}

/// Returns the number of calls replaced. `tables` are the pool table variables.
pub fn cache_raw_loads(m: &mut Module, tables: &HashSet<u32>) -> Result<usize> {
    if tables.is_empty() {
        return Ok(0);
    }
    let ent = m.entry_function()?;
    let fns = m.functions();
    let mut helpers: HashMap<u32, Helper> = HashMap::new();
    let mut helper_order = Vec::new();
    for &f in &fns {
        if f != ent {
            if let Some(h) = raw_load_helper(m, f, tables)? {
                helpers.insert(f, h);
                helper_order.push(f);
            }
        }
    }
    if helpers.is_empty() {
        return Ok(0);
    }
    // (calling function, its run)
    let mut runs: Vec<(u32, Vec<Call>)> = Vec::new();
    for &f in &fns {
        if helpers.contains_key(&f) {
            continue;
        }
        let (a, e) = m.function_range(f)?;
        find_runs(m, &m.ins[a..=e], &helpers, |r| runs.push((f, r)));
    }
    if runs.iter().map(|r| r.1.len()).sum::<usize>() < GMEM_CACHE_MIN_CALLS {
        return Ok(0);
    }
    // declarations
    let bty = m.add_type(OP_TYPE_BOOL, &[])?;
    let u32t = m.add_type(OP_TYPE_INT, &[32, 0])?;
    let v2 = m.add_type(OP_TYPE_VECTOR, &[u32t, 2])?;
    let v4 = m.add_type(OP_TYPE_VECTOR, &[u32t, 4])?;
    let u64t = m.add_type(OP_TYPE_INT, &[64, 0])?;
    let ppriv = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, u32t])?;
    let mut c = [0; 11];
    for (c, v) in c.iter_mut().zip([0, 1, 4, 11, 13, 21, 256, 8191, 0xffff_ffff, 8, 12]) {
        *c = m.add_const(u32t, v)?;
    }
    let [zero, one, u4, u11, u13, u21, u256, u8191, all, u8_, u12] = c;
    let z4 = m.new_id();
    m.insert_decl(vec![head(OP_CONSTANT_NULL, 3), v4, z4])?;
    let t = Types { bty, u32t, v2, v4, u64t, z4, zero, one, u4, u11, u13, u21, u256, u8191, all, u8_, u12 };
    // table → start (low, high), end (low, high), delta (low, high): an empty entry at first (start ~0, end 0)
    let mut caches: HashMap<u32, [u32; 6]> = HashMap::new();
    let mut new_globals = Vec::new();
    for f in &helper_order {
        let table = helpers[f].table;
        if caches.contains_key(&table) {
            continue;
        }
        let mut cv = [0; 6];
        for (k, v) in cv.iter_mut().enumerate() {
            let i = m.new_id();
            m.insert_decl(vec![head(OP_VARIABLE, 5), ppriv, i, SC_PRIVATE, if k < 2 { t.all } else { t.zero }])?;
            *v = i;
            new_globals.push(i);
        }
        caches.insert(table, cv);
    }
    if m.header[1] >= 0x10400 {
        // SPIR-V 1.4: the entry point lists every global variable it uses
        for &v in &new_globals {
            m.add_interface(v)?;
        }
    }
    // (helper, run length) → generated function
    let mut gfns: HashMap<(u32, usize), u32> = HashMap::new();
    for &f in &helper_order {
        let lengths: BTreeSet<usize> = runs.iter().filter(|r| r.1[0].helper == f).map(|r| r.1.len()).collect();
        let h = helpers[&f].clone();
        for n in lengths {
            let g = cached_load_fn(m, &h, n, &caches[&h.table], t)?;
            gfns.insert((f, n), g);
        }
    }
    // the call sites
    let mut done = 0;
    for &f in &fns {
        if helpers.contains_key(&f) {
            continue;
        }
        let mut rep: HashMap<usize, Vec<Inst>> = HashMap::new();
        for (_, c) in runs.iter().filter(|r| r.0 == f) {
            let first = &c[0];
            let n = c.len();
            let r = m.new_id();
            let mut new = vec![vec![head(OP_FUNCTION_CALL, 6), v4, r, gfns[&(first.helper, n)], first.lo, first.hi]];
            for (j, call) in c.iter().enumerate() {
                let word = m.new_id();
                new.push(vec![head(OP_COMPOSITE_EXTRACT, 5), u32t, word, r, j as u32]);
                let copy = if call.ty == u32t { OP_COPY_OBJECT } else { OP_BITCAST };
                new.push(vec![head(copy, 4), call.ty, call.id, word]);
            }
            rep.insert(first.k, new);
            for call in &c[1..] {
                rep.insert(call.k, Vec::new());
            }
            done += n;
        }
        if rep.is_empty() {
            continue;
        }
        let (a, e) = m.function_range(f)?;
        let mut out = Vec::with_capacity(e - a + 1);
        for (k, x) in m.ins[a..=e].iter_mut().enumerate() {
            match rep.remove(&k) {
                Some(new) => out.extend(new),
                None => out.push(std::mem::take(x)),
            }
        }
        m.ins.splice(a..=e, out);
    }
    // helpers no call is left to
    let called: HashSet<u32> = m.ins.iter().filter(|x| op(x) == OP_FUNCTION_CALL).map(|x| x[3]).collect();
    for &f in &helper_order {
        if called.contains(&f) {
            continue;
        }
        let (a, e) = m.function_range(f)?;
        let gone: HashSet<u32> = m.ins[a..=e]
            .iter()
            .filter(|x| op(x) == OP_LABEL || (!no_result(op(x)) && x.len() > 2))
            .map(|x| if op(x) == OP_LABEL { x[1] } else { x[2] })
            .collect();
        m.ins.drain(a..=e);
        m.drop_names(&gone);
    }
    m.index();
    Ok(done)
}
