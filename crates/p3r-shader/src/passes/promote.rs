//! The control-flow passes: the translator's GlobalToStorage helpers simplified, single-store locals promoted, and
//! the pool table search turned into a loop.

use super::module::*;
use super::offsets::lower_image_offsets;
use std::collections::{HashMap, HashSet};

const LOOP_DONT_UNROLL: u32 = 2;
/// DMSH_GMEM_MAP_*: the words of entry 0 that hold the address of a scratch word for accesses out of every pool
const GMEM_MAP_SINK_WORDS: [u32; 2] = [6, 7];

fn w(x: &[u32], i: usize) -> Result<u32> {
    x.get(i).copied().ok_or_else(|| "instruction too short".into())
}

/// Replaces the id operands of one instruction.
fn remap_operands(x: &mut Inst, remap: &HashMap<u32, u32>) {
    let n = x.len();
    let o = x[0] & 0xffff;
    let set = |x: &mut Inst, i: usize| {
        if let Some(v) = x.get_mut(i) {
            if let Some(&r) = remap.get(v) {
                *v = r;
            }
        }
    };
    match o {
        OP_EXT_INST => (5..n).for_each(|i| set(x, i)),
        OP_COMPOSITE_EXTRACT => set(x, 3),
        OP_COMPOSITE_INSERT | OP_VECTOR_SHUFFLE => {
            set(x, 3);
            set(x, 4);
        }
        OP_LOOP_MERGE | OP_SELECTION_MERGE => {}
        // image, coordinate, texel, then the image operands mask (a literal) and its ids
        OP_IMAGE_WRITE => [1, 2, 3].into_iter().chain(5..n).for_each(|i| set(x, i)),
        OP_ATOMIC_STORE => (1..n).for_each(|i| set(x, i)),
        OP_SWITCH => set(x, 1),
        _ if no_result(o) => (1..n).for_each(|i| set(x, i)),
        _ => (3..n).for_each(|i| set(x, i)),
    }
}

/// result id → position in `body`, for the instructions that have one (labels left out)
fn defs_of(body: &[Inst]) -> HashMap<u32, usize> {
    body.iter()
        .enumerate()
        .filter(|(_, x)| x.len() > 2 && !no_result(op(x)) && op(x) != OP_LABEL)
        .map(|(k, x)| (x[2], k))
        .collect()
}

fn const_single(m: &Module, i: u32) -> Option<u32> {
    match m.consts.get(i) {
        Some((_, v)) if v.len() == 1 => Some(v[0]),
        _ => None,
    }
}

/// Takes the sink address for an access out of every pool, and makes its write log write nothing then.
/// True when done; `body` is left alone otherwise.
fn gmem_sink(m: &mut Module, body: &mut Vec<Inst>, cond: u32) -> Result<bool> {
    let cu: Vec<usize> = (0..body.len()).filter(|&k| op(&body[k]) == OP_CONVERT_U_TO_PTR).collect();
    let ac = body.iter().position(|x| op(x) == OP_ACCESS_CHAIN && x.len() == 6);
    let Some(ac) = ac.map(|k| body[k].clone()) else { return Ok(false) };
    if cu.len() != 1 || !m.consts.contains(ac[4]) {
        return Ok(false);
    }
    // The definitions as they are now: the instructions looked up below keep their operands.
    let defs: HashMap<u32, Inst> = defs_of(body).into_iter().map(|(i, k)| (i, body[k].clone())).collect();
    let Some(bc) = defs.get(&body[cu[0]][3]) else { return Ok(false) };
    if op(bc) != OP_BITCAST {
        return Ok(false);
    }
    let Some(cc) = defs.get(&bc[3]) else { return Ok(false) };
    if op(cc) != OP_COMPOSITE_CONSTRUCT || cc.len() != 5 {
        return Ok(false);
    }
    let mut cc = cc.clone();
    let cc_at = body.iter().position(|x| *x == cc).ok_or("lost the address")?;
    let u32t = m.types.get(cc[1]).and_then(|t| t.get(2)).copied().unwrap_or(0);
    let pointee = m.pointee(ac[1])?;
    if pointee != (SC_UNIFORM, u32t) && pointee != (SC_STORAGE_BUFFER, u32t) {
        return Ok(false);
    }
    let ity = m.consts.get(ac[4]).ok_or("no constant")?.0;
    let mut ins = Vec::new();
    for (k, word) in [3usize, 4].into_iter().zip(GMEM_MAP_SINK_WORDS) {
        let (p, v, s) = (m.new_id(), m.new_id(), m.new_id());
        let c = m.add_const(ity, word)?;
        ins.push(vec![head(OP_ACCESS_CHAIN, 6), ac[1], p, ac[3], ac[4], c]);
        ins.push(vec![head(OP_LOAD, 4), u32t, v, p]);
        ins.push(vec![head(OP_SELECT, 6), u32t, s, cond, cc[k], v]);
        cc[k] = s;
    }
    body[cc_at] = cc;
    body.splice(cc_at..cc_at, ins);
    let never = m.add_const(u32t, 0xffff_ffff)?;
    let nothing = m.add_const(u32t, 0)?;
    // An atomic on a storage buffer word (the log), not on the physical pointer.
    let log_word = |m: &Module, x: &Inst| -> Result<bool> {
        match defs.get(&x[3]) {
            Some(ch) if op(ch) == OP_ACCESS_CHAIN => Ok(m.pointee(ch[1])?.0 == SC_STORAGE_BUFFER),
            _ => Ok(false),
        }
    };
    let mut k = 0;
    while k < body.len() {
        let (slot, other) = match op(&body[k]) {
            OP_ATOMIC_COMPARE_EXCHANGE if log_word(m, &body[k])? => (8, never),
            OP_ATOMIC_OR if log_word(m, &body[k])? => (6, nothing),
            _ => {
                k += 1;
                continue;
            }
        };
        let s = m.new_id();
        let old = w(&body[k], slot)?;
        body[k][slot] = s;
        body.insert(k, vec![head(OP_SELECT, 6), u32t, s, cond, old, other]);
        k += 2;
    }
    Ok(true)
}

fn label_at(body: &[Inst], from: usize, label: u32) -> Option<usize> {
    (from..body.len()).find(|&i| op(&body[i]) == OP_LABEL && body[i][1] == label)
}

struct Func {
    fid: u32,
    body: Vec<Inst>,
}

impl Func {
    fn take(m: &Module, fid: u32) -> Result<Func> {
        let (a, e) = m.function_range(fid)?;
        Ok(Func { fid, body: m.ins[a..=e].to_vec() })
    }
    /// Writes the body back over the function (which declarations added since may have moved).
    fn put(&self, m: &mut Module) -> Result<()> {
        let (a, e) = m.function_range(self.fid)?;
        m.ins.splice(a..=e, self.body.iter().cloned());
        Ok(())
    }
}

/// Collapses the 8-probe write log to one probe.
fn collapse_log(m: &mut Module, f: &mut Func) -> Result<()> {
    let body = &mut f.body;
    let cas: Vec<usize> = (0..body.len()).filter(|&i| op(&body[i]) == OP_ATOMIC_COMPARE_EXCHANGE).collect();
    if cas.len() != 8 {
        return Ok(());
    }
    let k0 = cas[0];
    let Some(ksel) = (k0 + 1..(k0 + 12).min(body.len())).find(|&i| op(&body[i]) == OP_SELECTION_MERGE) else {
        return Ok(());
    };
    let Some(km) = label_at(body, ksel + 2, body[ksel][1]) else { return Ok(()) };
    let mut gone = HashSet::new();
    for y in &body[k0 + 1..=km] {
        if y.len() > 2 && !no_result(op(y)) {
            gone.insert(y[2]);
        }
        if op(y) == OP_LABEL {
            gone.insert(y[1]);
        }
    }
    let (a, e) = m.function_range(f.fid)?;
    body.drain(k0 + 1..=km);
    m.ins.splice(a..=e, body.iter().cloned());
    m.drop_names(&gone);
    *f = Func::take(m, f.fid)?;
    Ok(())
}

/// Removes the inPool branch around the access, the address going to the sink instead.
fn remove_in_pool_branch(m: &mut Module, f: &mut Func) -> Result<()> {
    let Some(ksel) = f.body.iter().position(|x| op(x) == OP_SELECTION_MERGE) else { return Ok(()) };
    if ksel + 2 >= f.body.len() || op(&f.body[ksel + 1]) != OP_BRANCH_CONDITIONAL {
        return Ok(());
    }
    let merge = f.body[ksel][1];
    let kbr = ksel + 1;
    let (cond, true_lbl) = (f.body[kbr][1], f.body[kbr][2]);
    let Some(km) = label_at(&f.body, ksel + 2, merge) else { return Ok(()) };
    let around = (kbr..km).any(|i| op(&f.body[i]) == OP_CONVERT_U_TO_PTR);
    let returns = |x: Option<&Inst>| x.is_some_and(|x| matches!(op(x), OP_RETURN | OP_RETURN_VALUE));
    if !around || !returns(f.body.get(km + 1)) || !gmem_sink(m, &mut f.body, cond)? {
        return Ok(());
    }
    let body = &mut f.body;
    let km = label_at(body, ksel + 2, merge).ok_or("lost the merge block")?;
    let ret_true = km - 1;
    let (rt, rf) = (op(&body[ret_true]), op(body.get(km + 1).ok_or("no return")?));
    if rt == OP_RETURN_VALUE && rf == OP_RETURN_VALUE {
        let (vt, vf) = (body[ret_true][1], body[km + 1][1]);
        let t = body.iter().find(|x| x.len() > 2 && x[2] == vt).ok_or("untyped return value")?;
        let ret_ty = t[1];
        let res = m.new_id();
        body[ret_true][1] = res;
        body.drain(km..km + 2);
        body.drain(ksel..ksel + 3);
        let idx = (ksel..body.len())
            .find(|&i| op(&body[i]) == OP_RETURN_VALUE && body[i][1] == res)
            .ok_or("lost the return")?;
        body.insert(idx, vec![head(OP_SELECT, 6), ret_ty, res, cond, vt, vf]);
    } else if rt == OP_RETURN && rf == OP_RETURN {
        body.drain(km..km + 2);
        body.drain(ksel..ksel + 3);
    } else {
        return Err("helper returns a value on one path only".into());
    }
    f.put(m)?;
    m.drop_names(&[merge, true_lbl].into_iter().collect());
    *f = Func::take(m, f.fid)?;
    Ok(())
}

/// Read-only Function pointer parameters passed by value, and in the raw global memory helpers the write log cut to
/// one probe and the inPool branch removed.
pub fn simplify_helpers(m: &mut Module) -> Result<()> {
    let ent = m.entry_function()?;
    // function → [(parameter index, value type)] of the parameters now passed by value
    let mut ro_fns: HashMap<u32, Vec<(usize, u32)>> = HashMap::new();
    let fns: Vec<u32> = m.functions().into_iter().filter(|&f| f != ent).collect();
    for fid in fns {
        let (a, e) = m.function_range(fid)?;
        let raw = m.ins[a..=e].iter().any(|x| op(x) == OP_CONVERT_U_TO_PTR);
        // Only a raw helper or a function with parameters is looked at further.
        if !raw && m.ins.get(a + 1).map_or(true, |x| op(x) != OP_FUNCTION_PARAMETER) {
            continue;
        }
        let mut f = Func::take(m, fid)?;
        if raw {
            collapse_log(m, &mut f)?;
            remove_in_pool_branch(m, &mut f)?;
        }
        let body = &mut f.body;
        let mut params = Vec::new(); // (type, id)
        let mut k = 1;
        while body.get(k).is_some_and(|x| op(x) == OP_FUNCTION_PARAMETER) {
            params.push((body[k][1], body[k][2]));
            k += 1;
        }
        if params.is_empty() {
            continue;
        }
        let p_ids: HashSet<u32> = params.iter().map(|p| p.1).collect();
        let mut bad = HashSet::new();
        for x in &body[k..] {
            if op(x) == OP_LOAD && x.len() == 4 && p_ids.contains(&x[3]) {
                continue;
            }
            bad.extend(x[1..].iter().copied().filter(|v| p_ids.contains(v)));
        }
        let mut ro = Vec::new();
        let mut ro_pid = HashSet::new();
        let mut new_types = Vec::new();
        for (idx, &(pty, pid)) in params.iter().enumerate() {
            if !bad.contains(&pid) && m.type_op(pty) == OP_TYPE_POINTER && m.type_word(pty, 2)? == SC_FUNCTION {
                let vty = m.type_word(pty, 3)?;
                ro.push((idx, vty));
                ro_pid.insert(pid);
                body[idx + 1][1] = vty;
                new_types.push(vty);
            } else {
                new_types.push(pty);
            }
        }
        if ro.is_empty() {
            continue;
        }
        let mut remap = HashMap::new();
        let old = std::mem::take(body);
        for mut x in old {
            if op(&x) == OP_LOAD && x.len() == 4 && ro_pid.contains(&x[3]) {
                remap.insert(x[2], x[3]);
                continue;
            }
            if !remap.is_empty() {
                remap_operands(&mut x, &remap);
            }
            body.push(x);
        }
        let mut sig = vec![body[0][1]];
        sig.extend_from_slice(&new_types);
        body[0][4] = m.add_type(OP_TYPE_FUNCTION, &sig)?;
        f.put(m)?;
        ro_fns.insert(fid, ro);
    }
    if !ro_fns.is_empty() {
        let old = std::mem::take(&mut m.ins);
        let mut out = Vec::with_capacity(old.len() + 64);
        for mut x in old {
            if op(&x) == OP_FUNCTION_CALL {
                if let Some(ro) = ro_fns.get(&x[3]) {
                    for &(idx, vty) in ro {
                        let r = m.new_id();
                        let arg = w(&x, 4 + idx)?;
                        out.push(vec![head(OP_LOAD, 4), vty, r, arg]);
                        x[4 + idx] = r;
                    }
                }
            }
            out.push(x);
        }
        m.ins = out;
    }
    m.index();
    Ok(())
}

/// dominates(a, b) over a function's blocks (index 0 the entry): the dominator tree of the blocks reachable from the
/// entry and the blocks without predecessors (Cooper, Harvey and Kennedy); a block no root reaches is dominated by all.
struct Dominance {
    num: Vec<usize>,
    pre: Vec<usize>,
    out: Vec<usize>,
}

const NONE: usize = usize::MAX;

impl Dominance {
    fn new(preds: &[Vec<usize>]) -> Dominance {
        let n = preds.len();
        let roots: Vec<usize> = (0..n).filter(|&b| b == 0 || preds[b].is_empty()).collect();
        let mut succs = vec![Vec::new(); n];
        for b in 1..n {
            for &p in &preds[b] {
                succs[p].push(b);
            }
        }
        let mut num = vec![NONE; n];
        let mut post = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        for &r in &roots {
            seen[r] = true;
        }
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for &r in &roots {
            stack.push((r, 0));
            while let Some(top) = stack.last_mut() {
                let b = top.0;
                if let Some(&s) = succs[b].get(top.1) {
                    top.1 += 1;
                    if !seen[s] {
                        seen[s] = true;
                        stack.push((s, 0));
                    }
                } else {
                    num[b] = post.len();
                    post.push(b);
                    stack.pop();
                }
            }
        }
        // By postorder number from here; the virtual root above every root is `top`.
        let top = post.len();
        let mut idom = vec![NONE; top + 1];
        idom[top] = top;
        let mut is_root = vec![false; top];
        for &r in &roots {
            idom[num[r]] = top;
            is_root[num[r]] = true;
        }
        let meet = |idom: &[usize], mut a: usize, mut b: usize| {
            while a != b {
                while a < b {
                    a = idom[a];
                }
                while b < a {
                    b = idom[b];
                }
            }
            a
        };
        let mut changed = true;
        while changed {
            changed = false;
            for nb in (0..top).rev() {
                if is_root[nb] {
                    continue;
                }
                let mut new = NONE;
                for &p in &preds[post[nb]] {
                    let np = num[p];
                    if np == NONE || idom[np] == NONE {
                        continue;
                    }
                    new = if new == NONE { np } else { meet(&idom, np, new) };
                }
                if new != NONE && idom[nb] != new {
                    idom[nb] = new;
                    changed = true;
                }
            }
        }
        let mut kids = vec![Vec::new(); top + 1];
        for (n, &d) in idom.iter().enumerate().take(top) {
            if d != NONE {
                kids[d].push(n);
            }
        }
        let (mut pre, mut out) = (vec![0; top + 1], vec![0; top + 1]);
        let mut t = 0;
        let mut stack = vec![(top, false)];
        while let Some((n, done)) = stack.pop() {
            if done {
                out[n] = t;
            } else {
                pre[n] = t;
                stack.push((n, true));
                stack.extend(kids[n].iter().map(|&k| (k, false)));
            }
            t += 1;
        }
        Dominance { num, pre, out }
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        let nb = self.num[b];
        if nb == NONE {
            return true;
        }
        let na = self.num[a];
        na != NONE && self.pre[na] <= self.pre[nb] && self.out[nb] <= self.out[na]
    }
}

/// One round over a function: true when a variable was promoted.
fn promote_round(m: &mut Module, fid: u32) -> Result<bool> {
    let (a, e) = m.function_range(fid)?;
    let body = &m.ins[a..=e];
    let labels: Vec<u32> = body.iter().filter(|x| op(x) == OP_LABEL).map(|x| x[1]).collect();
    let fvars: HashSet<u32> = body
        .iter()
        .filter(|x| op(x) == OP_VARIABLE && x.len() == 4 && x[3] == SC_FUNCTION && !m.decos.contains(x[2]))
        .map(|x| x[2])
        .collect();
    if fvars.is_empty() || labels.is_empty() {
        return Ok(false);
    }
    let block_of: HashMap<u32, usize> = labels.iter().enumerate().map(|(i, &l)| (l, i)).collect();
    let target = |l: u32| block_of.get(&l).copied().ok_or_else(|| String::from("branch to no block"));
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); labels.len()];
    let mut bad = HashSet::new();
    // variable → (block, position, value) of its one store
    let mut stores: HashMap<u32, (usize, usize, u32)> = HashMap::new();
    // variable → [(block, position, result)]
    let mut loads: HashMap<u32, Vec<(usize, usize, u32)>> = HashMap::new();
    let mut blk = NONE;
    for (idx, x) in body.iter().enumerate() {
        let o = op(x);
        let mut edge = |to: u32| -> Result<()> {
            let t = target(to)?;
            if blk == NONE {
                return Err("branch outside a block".into());
            }
            // Edges of one block come together, so a repeated one is at the end.
            if preds[t].last() != Some(&blk) {
                preds[t].push(blk);
            }
            Ok(())
        };
        match o {
            OP_LABEL => blk = target(x[1])?,
            OP_BRANCH => edge(x[1])?,
            OP_BRANCH_CONDITIONAL => {
                edge(x[2])?;
                edge(x[3])?;
            }
            OP_SWITCH => {
                edge(x[2])?;
                for &t in x.iter().skip(4).step_by(2) {
                    edge(t)?;
                }
            }
            _ => {}
        }
        if o == OP_VARIABLE && fvars.contains(&x[2]) {
            continue;
        }
        if o == OP_STORE && x.len() == 3 && fvars.contains(&x[1]) && !fvars.contains(&x[2]) {
            if stores.contains_key(&x[1]) {
                bad.insert(x[1]);
            } else {
                stores.insert(x[1], (blk, idx, x[2]));
            }
            continue;
        }
        if o == OP_LOAD && x.len() == 4 && fvars.contains(&x[3]) {
            loads.entry(x[3]).or_default().push((blk, idx, x[2]));
            continue;
        }
        bad.extend(x[1..].iter().copied().filter(|v| fvars.contains(v)));
    }
    let dom = Dominance::new(&preds);
    let mut good = HashSet::new();
    let mut remap: HashMap<u32, u32> = HashMap::new();
    for &v in fvars.iter().filter(|v| !bad.contains(v)) {
        let ls = loads.get(&v).map_or(&[][..], |l| &l[..]);
        let Some(&(sblk, sidx, val)) = stores.get(&v) else {
            if ls.is_empty() {
                good.insert(v);
            }
            continue;
        };
        if sblk == NONE && !ls.is_empty() {
            return Err("store outside a block".into());
        }
        if ls.iter().all(|&(lblk, lidx, _)| lblk != NONE && dom.dominates(sblk, lblk) && (lblk != sblk || lidx > sidx)) {
            good.insert(v);
            for &(_, _, lres) in ls {
                remap.insert(lres, val);
            }
        }
    }
    if good.is_empty() {
        return Ok(false);
    }
    // Follow chains of replaced values to their end.
    let mut ends = HashMap::with_capacity(remap.len());
    for (&k, &first) in &remap {
        let mut v = first;
        let mut steps = 0;
        while let Some(&n) = remap.get(&v) {
            v = *ends.get(&v).unwrap_or(&n);
            steps += 1;
            if steps > remap.len() {
                return Err("loads and stores form a cycle".into());
            }
        }
        ends.insert(k, v);
    }
    let remap = ends;
    let mut out = Vec::with_capacity(e - a + 1);
    for x in &mut m.ins[a..=e] {
        let o = op(x);
        if (o == OP_VARIABLE && good.contains(&x[2]))
            || (o == OP_STORE && x.len() == 3 && good.contains(&x[1]))
            || (o == OP_LOAD && x.len() == 4 && good.contains(&x[3]))
        {
            continue;
        }
        let mut x = std::mem::take(x);
        if !remap.is_empty() {
            remap_operands(&mut x, &remap);
        }
        out.push(x);
    }
    m.ins.splice(a..=e, out);
    m.drop_names(&good);
    Ok(true)
}

fn promote_all(m: &mut Module) -> Result<()> {
    for f in m.functions() {
        while promote_round(m, f)? {}
    }
    m.index();
    Ok(())
}

/// Single-store Function variables replaced by the stored value.
pub fn promote_locals(m: &mut Module) -> Result<()> {
    lower_image_offsets(m)?;
    simplify_helpers(m)?;
    promote_all(m)?;
    simplify_helpers(m)?;
    promote_all(m)
}

/// The search's selects, each (index of its IAdd, index of the select, step), in the first chain of two or more.
fn search_chain(m: &Module, body: &[Inst], at: &HashMap<u32, usize>) -> Option<Vec<(usize, usize, u32)>> {
    // s = Select(c, prev + step, prev)
    let step_of = |s: &Inst, prev: u32| -> Option<(usize, u32)> {
        if op(s) != OP_SELECT || s.len() != 6 || s[5] != prev {
            return None;
        }
        let &k = at.get(&s[4])?;
        let t = &body[k];
        if op(t) != OP_IADD || t[3] != prev {
            return None;
        }
        Some((k, const_single(m, t[4])?))
    };
    // The next select after position k whose false operand is the one at k.
    let mut followers: HashMap<u32, Vec<usize>> = HashMap::new();
    for (j, x) in body.iter().enumerate() {
        if op(x) == OP_SELECT && x.len() == 6 {
            followers.entry(x[5]).or_default().push(j);
        }
    }
    for (k, s) in body.iter().enumerate() {
        if op(s) != OP_SELECT || s.len() != 6 || const_single(m, s[5]) != Some(0) {
            continue;
        }
        let Some(st) = step_of(s, s[5]) else { continue };
        let mut ch = vec![(st.0, k, st.1)];
        loop {
            let last = ch[ch.len() - 1].1;
            let prev = body[last][2];
            let nxt = followers.get(&prev).and_then(|v| v.iter().copied().find(|&j| j > last));
            let Some(j) = nxt else { break };
            let Some(st) = step_of(&body[j], prev) else { break };
            ch.push((st.0, j, st.1));
        }
        if ch.len() >= 2 {
            return Some(ch);
        }
    }
    None
}

/// The pool table search of each raw helper, a chain of selects, made one loop. Returns how many.
pub fn loop_pool_search(m: &mut Module) -> Result<usize> {
    let ent = m.entry_function()?;
    let i32b = m.find_type(OP_TYPE_BOOL, &[]);
    let mut done = 0;
    let fns: Vec<u32> = m.functions().into_iter().filter(|&f| f != ent).collect();
    for f in fns {
        let (a, e) = m.function_range(f)?;
        let body = &m.ins[a..=e];
        if !body.iter().any(|x| op(x) == OP_CONVERT_U_TO_PTR) {
            continue;
        }
        let at = defs_of(body);
        let Some(chain) = search_chain(m, body, &at) else { continue };
        let n = chain.len();
        let ity = body[chain[0].1][1];
        let first_step = chain[0].2;
        if (0..n).any(|k| chain[k].2 != first_step.checked_shr(k as u32).unwrap_or(0)) || chain[n - 1].2 != 1 {
            continue;
        }
        if (0..n - 1).any(|k| chain[k + 1].0 != chain[k].1 + 1) {
            continue; // the steps follow each other
        }
        let (lo_k, hi_k) = (chain[0].0, chain[n - 1].1);
        if lo_k > hi_k
            || body[lo_k..=hi_k].iter().any(|x| matches!(op(x), OP_LABEL | OP_FUNCTION_CALL) || no_result(op(x)))
        {
            continue;
        }
        let defs: HashSet<u32> = body[lo_k..=hi_k].iter().filter(|x| x.len() > 2).map(|x| x[2]).collect();
        let last = body[hi_k][2];
        if body[..lo_k]
            .iter()
            .chain(&body[hi_k + 1..])
            .any(|x| x[1..].iter().any(|v| *v != last && defs.contains(v)))
        {
            continue; // something after the search reads a step's values
        }
        let s1 = body[chain[0].1][2];
        let mut tpl: Vec<Inst> = body[chain[1].0..=chain[1].1].to_vec();
        let tdefs: HashSet<u32> = tpl.iter().filter(|x| x.len() > 2).map(|x| x[2]).collect();
        if tpl.iter().any(|x| x.iter().skip(3).any(|v| defs.contains(v) && !tdefs.contains(v) && *v != s1)) {
            continue; // step 2 reads only its own values and step 1's index
        }
        // Declarations first (they move the function).
        let pty = m.add_type(OP_TYPE_POINTER, &[SC_FUNCTION, ity])?;
        let bty = match i32b {
            Some(t) => t,
            None => m.add_type(OP_TYPE_BOOL, &[])?,
        };
        let c0 = m.add_const(ity, 0)?;
        let c1 = m.add_const(ity, 1)?;
        let cstart = m.add_const(ity, first_step)?;
        let [vlo, vst, lbl_h, lbl_b, lbl_c, lbl_m] = std::array::from_fn(|_| m.new_id());
        let [lo, st, snew, stn, more] = std::array::from_fn(|_| m.new_id());
        for x in &mut tpl {
            for v in x.iter_mut().skip(3) {
                if *v == s1 {
                    *v = lo;
                }
            }
        }
        let n_tpl = tpl.len();
        if tpl[0].len() < 5 || tpl[n_tpl - 1].len() < 3 {
            return Err("pool search step too short".into());
        }
        tpl[0][4] = st; // step 2's IAdd: idx + step
        tpl[n_tpl - 1][2] = snew;
        let mut f_ = Func::take(m, f)?;
        let body = &mut f_.body;
        let mut lp = vec![
            vec![head(OP_STORE, 3), vlo, c0],
            vec![head(OP_STORE, 3), vst, cstart],
            vec![head(OP_BRANCH, 2), lbl_h],
            vec![head(OP_LABEL, 2), lbl_h],
            vec![head(OP_LOOP_MERGE, 4), lbl_m, lbl_c, LOOP_DONT_UNROLL],
            vec![head(OP_BRANCH, 2), lbl_b],
            vec![head(OP_LABEL, 2), lbl_b],
            vec![head(OP_LOAD, 4), ity, lo, vlo],
            vec![head(OP_LOAD, 4), ity, st, vst],
        ];
        lp.append(&mut tpl);
        lp.extend([
            vec![head(OP_STORE, 3), vlo, snew],
            vec![head(OP_SHR_LOGICAL, 5), ity, stn, st, c1],
            vec![head(OP_STORE, 3), vst, stn],
            vec![head(OP_INOT_EQUAL, 5), bty, more, stn, c0],
            vec![head(OP_BRANCH, 2), lbl_c],
            vec![head(OP_LABEL, 2), lbl_c],
            vec![head(OP_BRANCH_CONDITIONAL, 4), more, lbl_h, lbl_m],
            vec![head(OP_LABEL, 2), lbl_m],
            vec![head(OP_LOAD, 4), ity, last, vlo],
        ]);
        let pre = (0..=lo_k).rev().find(|&j| op(&body[j]) == OP_LABEL).map(|j| body[j][1]).ok_or("no block")?;
        for x in body.iter_mut() {
            // the block's end moves to the loop's merge block
            if op(x) == OP_PHI {
                for p in x.iter_mut().skip(4).step_by(2) {
                    if *p == pre {
                        *p = lbl_m;
                    }
                }
            }
        }
        body.splice(lo_k..=hi_k, lp);
        let k0 = body.iter().position(|x| op(x) == OP_LABEL).ok_or("no block")?;
        body.splice(
            k0 + 1..k0 + 1,
            [vec![head(OP_VARIABLE, 4), pty, vlo, SC_FUNCTION], vec![head(OP_VARIABLE, 4), pty, vst, SC_FUNCTION]],
        );
        f_.put(m)?;
        let gone: HashSet<u32> = defs.iter().copied().filter(|d| !tdefs.contains(d) && *d != last).collect();
        m.drop_names(&gone);
        done += 1;
    }
    if done > 0 {
        m.index();
    }
    Ok(done)
}
