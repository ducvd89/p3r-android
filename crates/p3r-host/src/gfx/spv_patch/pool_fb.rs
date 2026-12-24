//! Every read of the texture pool records the slot it reads, in a storage buffer the replay binds at
//! (`fb_set`, `fb_binding`): bit `id & 0xfffff` of a bit array, set before the read. A read is a one-index
//! access chain into a variable at (`set`, `tex_binding`); any other use of those variables refuses the
//! module. Once per index value in each block; an atomic only for a bit still clear, except in a loop
//! header's block, which cannot be split.
//!
//! The write would make a pixel shader's depth and stencil tests run late: `flags & EARLY` asks for
//! `EarlyFragmentTests`, added only where the tests' result cannot change.

use std::ffi::c_uint;

use super::spv::{Emit, Ids, Module, builtin, dec, header, head, has_no_result, is_access_chain, is_annotation, is_terminator, op, refuse, sc};

/// The device has `vertexPipelineStoresAndAtomics`.
const VTX_STORES: c_uint = 1;
const EARLY: c_uint = 2;

const EARLY_FRAGMENT_TESTS: u32 = 9;
const DEPTH_REPLACING: u32 = 12;
const FRAGMENT: u32 = 4;

#[derive(Clone, Copy)]
struct Want {
    set: u32,
    tex_binding: u32,
    fb_set: u32,
    fb_binding: u32,
    flags: c_uint,
    alpha_spec: u32,
}

pub struct Feedback {
    pub module: Vec<u32>,
    /// Reads given feedback code.
    pub sites: i32,
    /// 0: no mode added; 1: the tests may always run early; 2: only when the alpha test is off.
    pub early: i32,
}

/// Word `k` of a function-body instruction is a literal, not an id.
pub(super) fn is_literal(o: u32, k: usize) -> bool {
    match o {
        op::EXT_INST => k == 4,
        op::LOAD => k >= 4,
        op::STORE => k >= 3,
        op::VECTOR_SHUFFLE => k >= 5,
        op::COMPOSITE_EXTRACT => k >= 4,
        op::COMPOSITE_INSERT => k >= 5,
        op::SELECTION_MERGE => k == 2,
        op::LOOP_MERGE => k >= 3,
        op::BRANCH_CONDITIONAL => k >= 4, // branch weights
        op::SWITCH => k >= 3 && (k - 3) & 1 == 0,
        // the image operands' mask; the operands after it are ids
        87 | 88 | 91 | 92 | 95 | 98 => k == 5,
        89 | 90 | 93 | 94 | 96 | 97 => k == 6,
        _ => false,
    }
}

fn is_memory(c: u32) -> bool {
    matches!(c, sc::UNIFORM | sc::IMAGE | sc::STORAGE_BUFFER | sc::PHYSICAL_STORAGE_BUFFER)
}

/// Run twice as `gs_claim::pass` is: the first records where split blocks end, for the phis. `Ok(None)`:
/// no pool read.
fn pass(m: &Module, want: Want, last: Option<&Ids<u32>>, mut rec: Option<&mut Ids<u32>>) -> Result<Option<Feedback>, String> {
    let bound = m.bound();
    let mut nb = bound;
    let mut psc = m.ids(0u32)?; // pointer type -> storage class + 1
    let mut rt = m.ids(0u32)?; // result type
    let mut dset = m.ids(u32::MAX)?;
    let mut dbind = m.ids(u32::MAX)?;
    let mut ity = m.ids(0u32)?; // int type: width, bit 8 signed
    let mut bi = m.ids(0u32)?; // built-in + 1
    let mut vsc = m.ids(0u32)?; // variable's storage class + 1
    let mut pool = m.ids(false)?;
    let (mut t_u32, mut t_bool, mut p_uni_u32) = (0, 0, 0);
    let mut model = None;
    // from 1.3: StorageBuffer and Block; before: Uniform and BufferBlock
    let modern = m.version() >= 0x10300;
    let scb = if modern { sc::STORAGE_BUFFER } else { sc::UNIFORM };
    let block = if modern { dec::BLOCK } else { dec::BUFFER_BLOCK };
    let (mut vtx, mut kill, mut mem_writes, mut has_early, mut depth_mode, mut nsites, mut aspec) = (false, 0, false, false, false, 0, false);
    let (mut first_fn, mut first_annot, mut last_ep) = (m.nw(), m.nw(), m.nw());
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::ENTRY_POINT if x.len >= 3 => {
                last_ep = x.i;
                if model.is_some_and(|v| v != a(1)) {
                    refuse!("entry points of two execution models");
                }
                model = Some(a(1));
                vtx |= a(1) <= 3;
            }
            op::EXECUTION_MODE if x.len >= 3 => {
                has_early |= a(2) == EARLY_FRAGMENT_TESTS;
                depth_mode |= a(2) == DEPTH_REPLACING || (14..=16).contains(&a(2));
            }
            op::DECORATE if x.len >= 4 && a(1) < bound => match a(2) {
                dec::DESCRIPTOR_SET => dset.set(a(1), a(3)),
                dec::BINDING => dbind.set(a(1), a(3)),
                dec::BUILT_IN => bi.set(a(1), a(3).wrapping_add(1)),
                dec::SPEC_ID if a(3) == want.alpha_spec => aspec = true,
                _ => {}
            },
            op::TYPE_INT if x.len >= 4 && a(1) < bound => {
                ity.set(a(1), a(2) | if a(3) != 0 { 0x100 } else { 0 });
                if a(2) == 32 && a(3) == 0 && t_u32 == 0 {
                    t_u32 = a(1);
                }
            }
            op::TYPE_BOOL if x.len >= 2 && t_bool == 0 => t_bool = a(1),
            op::TYPE_POINTER | op::TYPE_FORWARD_POINTER if x.len >= 3 && a(1) < bound => {
                psc.set(a(1), a(2).wrapping_add(1));
                if x.op == op::TYPE_POINTER && x.len >= 4 && a(2) == scb && a(3) != 0 && a(3) == t_u32 && p_uni_u32 == 0 {
                    p_uni_u32 = a(1);
                }
            }
            op::VARIABLE if x.len >= 4 && a(2) < bound => {
                rt.set(a(2), a(1));
                vsc.set(a(2), a(3).wrapping_add(1));
                if dset.get(a(2)) == want.set && dbind.get(a(2)) == want.tex_binding {
                    pool.set(a(2), true);
                }
            }
            op::CONSTANT | op::SPEC_CONSTANT | op::CONSTANT_NULL | op::UNDEF if x.len >= 3 && a(2) < bound => rt.set(a(2), a(1)),
            _ => {}
        }
        if is_annotation(x.op) && first_annot == m.nw() {
            first_annot = x.i;
        }
        if x.op == op::FUNCTION && first_fn == m.nw() {
            first_fn = x.i;
        }
        if first_fn == m.nw() {
            continue;
        }
        // a function's body
        if matches!(x.op, op::KILL | op::TERMINATE_INVOCATION | op::DEMOTE) {
            kill += 1;
        }
        let writes = matches!(x.op, op::STORE | op::COPY_MEMORY | op::COPY_MEMORY_SIZED | op::ATOMIC_STORE..=op::ATOMIC_XOR)
            || matches!(x.op, op::ATOMIC_F_MIN | op::ATOMIC_F_MAX | op::ATOMIC_F_ADD);
        if x.op == op::IMAGE_WRITE {
            mem_writes = true;
        } else if writes && x.len >= 2 {
            let p = if matches!(x.op, op::STORE | op::COPY_MEMORY | op::COPY_MEMORY_SIZED | op::ATOMIC_STORE) {
                a(1)
            } else if x.len >= 4 {
                a(3)
            } else {
                0
            };
            // a pointer of unknown class counts as memory
            let class = match psc.peek(rt.peek(p)) {
                0 => sc::UNIFORM,
                c => c - 1,
            };
            mem_writes |= is_memory(class);
        }
        if !has_no_result(x.op) && x.len >= 3 && a(2) < bound {
            rt.set(a(2), a(1));
        }
        let site = is_access_chain(x.op) && x.len >= 4 && pool.peek(a(3));
        if site {
            if x.len != 5 {
                refuse!("a texture pool access chain with {} indices", (x.len as u32).wrapping_sub(4));
            }
            let t = rt.peek(a(4));
            if t == 0 || t >= bound || ity.get(t) & 0xff != 32 {
                refuse!("a texture pool index that is not a 32-bit integer");
            }
            nsites += 1;
        }
        for k in 1..x.len {
            if pool.peek(a(k)) && !(site && k == 3) && !is_literal(x.op, k) {
                refuse!("the texture pool used by opcode {}, not a one-index access chain", x.op);
            }
        }
    }
    if nsites == 0 {
        return Ok(None);
    }
    let Some(model) = model.filter(|_| first_fn != m.nw()) else { refuse!("no entry point or function") };
    if vtx && want.flags & VTX_STORES == 0 {
        refuse!("a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics");
    }
    let mut exports = depth_mode;
    for id in 1..bound {
        let b = bi.get(id);
        if b != 0
            && vsc.get(id) == sc::OUTPUT + 1
            && matches!(b - 1, builtin::FRAG_DEPTH | builtin::SAMPLE_MASK | builtin::FRAG_STENCIL_REF)
        {
            exports = true;
        }
    }
    // Early tests give the result late ones do: kind 1 always, kind 2 when the alpha test is off (its one
    // discard, under the alpha_spec constant, being the only one), 0 never.
    let kind = if model != FRAGMENT || has_early || exports || mem_writes {
        0
    } else if kill == 0 {
        1
    } else if kill == 1 && aspec {
        2
    } else {
        0
    };
    let add_early = want.flags & EARLY != 0 && kind != 0;
    first_annot = first_annot.min(first_fn);
    // new ids, the same in both passes: missing types, the buffer's types and variable, the constants;
    // then each site's
    let mut new_id = || {
        nb = nb.wrapping_add(1);
        nb.wrapping_sub(1)
    };
    let mk_u32 = if t_u32 != 0 { 0 } else { new_id() };
    let mk_bool = if t_bool != 0 { 0 } else { new_id() };
    if t_u32 == 0 {
        t_u32 = mk_u32;
    }
    if t_bool == 0 {
        t_bool = mk_bool;
    }
    let mk_pu = if p_uni_u32 != 0 && mk_u32 == 0 { 0 } else { new_id() };
    if mk_pu != 0 {
        p_uni_u32 = mk_pu;
    }
    let (rta, st, pst, fbv) = (new_id(), new_id(), new_id(), new_id());
    let (c0, c1, c5, c31, cmask) = (new_id(), new_id(), new_id(), new_id(), new_id());
    let mut o = header(m);
    let mut cur_orig = 0;
    let mut done: Vec<u32> = Vec::with_capacity(16);
    let mut in_fn = false;
    let mut sites = 0;
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        // from SPIR-V 1.4 the interface lists every global the entry point uses
        if x.op == op::ENTRY_POINT && m.version() >= 0x10400 {
            let at = o.copy(m.words(x));
            o[at] = head(op::ENTRY_POINT, x.len + 1);
            o.push(fbv);
            if x.i == last_ep && add_early {
                o.op(op::EXECUTION_MODE, &[a(2), EARLY_FRAGMENT_TESTS]);
            }
            continue;
        }
        if x.i == first_annot {
            o.op(op::DECORATE, &[rta, dec::ARRAY_STRIDE, 4]);
            o.op(op::DECORATE, &[st, block]);
            o.op(op::MEMBER_DECORATE, &[st, 0, dec::OFFSET, 0]);
            o.op(op::DECORATE, &[fbv, dec::DESCRIPTOR_SET, want.fb_set]);
            o.op(op::DECORATE, &[fbv, dec::BINDING, want.fb_binding]);
        }
        if x.i == first_fn {
            if mk_u32 != 0 {
                o.op(op::TYPE_INT, &[mk_u32, 32, 0]);
            }
            if mk_bool != 0 {
                o.op(op::TYPE_BOOL, &[mk_bool]);
            }
            if mk_pu != 0 {
                o.op(op::TYPE_POINTER, &[mk_pu, scb, t_u32]);
            }
            o.op(op::TYPE_RUNTIME_ARRAY, &[rta, t_u32]);
            o.op(op::TYPE_STRUCT, &[st, rta]);
            o.op(op::TYPE_POINTER, &[pst, scb, st]);
            o.op(op::VARIABLE, &[pst, fbv, scb]);
            for (id, v) in [(c0, 0), (c1, 1), (c5, 5), (c31, 31), (cmask, 0xFFFFF)] {
                o.op(op::CONSTANT, &[t_u32, id, v]);
            }
        }
        if x.op == op::FUNCTION {
            in_fn = true;
        } else if x.op == op::FUNCTION_END {
            in_fn = false;
        }
        // before 1.4: the mode after the last entry point
        if x.op == op::ENTRY_POINT && x.i == last_ep && add_early {
            o.copy(m.words(x));
            o.op(op::EXECUTION_MODE, &[a(2), EARLY_FRAGMENT_TESTS]);
            continue;
        }
        if x.op == op::LABEL {
            cur_orig = a(1);
            done.clear();
            o.copy(m.words(x));
            continue;
        }
        if x.op == op::PHI
            && let Some(last) = last
        {
            // a parent block that was split ends in its last piece
            o.copy(&[a(0), a(1), a(2)]);
            let mut k = 3;
            while k + 1 < x.len {
                let parent = a(k + 1);
                let to = last.peek(parent);
                o.extend_from_slice(&[a(k), if to != 0 { to } else { parent }]);
                k += 2;
            }
            continue;
        }
        if in_fn && is_access_chain(x.op) && x.len == 5 && pool.peek(a(3)) && !done.contains(&a(4)) {
            let index = a(4);
            if done.len() < 16 {
                done.push(index);
            }
            sites += 1;
            let mut in_header = false;
            let mut j = x.i;
            while j < m.nw() {
                let b = m.inst(j)?;
                in_header |= b.op == op::LOOP_MERGE;
                if is_terminator(b.op) {
                    break;
                }
                j += b.len;
            }
            let mut new_id = || {
                nb = nb.wrapping_add(1);
                nb.wrapping_sub(1)
            };
            let mut iu = index;
            if rt.get(index) != t_u32 {
                iu = new_id();
                o.op(op::BITCAST, &[t_u32, iu, index]);
            }
            let (slot, word, bit_no, bit, p) = (new_id(), new_id(), new_id(), new_id(), new_id());
            o.op(op::BITWISE_AND, &[t_u32, slot, iu, cmask]);
            o.op(op::SHIFT_RIGHT_LOGICAL, &[t_u32, word, slot, c5]);
            o.op(op::BITWISE_AND, &[t_u32, bit_no, slot, c31]);
            o.op(op::SHIFT_LEFT_LOGICAL, &[t_u32, bit, c1, bit_no]);
            o.op(op::ACCESS_CHAIN, &[p_uni_u32, p, fbv, c0, word]);
            if in_header {
                let r = new_id();
                o.op(op::ATOMIC_OR, &[t_u32, r, p, c1, c0, bit]); // scope Device (c1), semantics None
            } else {
                let (old, has, clear, set, l, r) = (new_id(), new_id(), new_id(), new_id(), new_id(), new_id());
                o.op(op::LOAD, &[t_u32, old, p]);
                o.op(op::BITWISE_AND, &[t_u32, has, old, bit]);
                o.op(op::I_EQUAL, &[t_bool, clear, has, c0]);
                o.op(op::SELECTION_MERGE, &[l, 0]);
                o.op(op::BRANCH_CONDITIONAL, &[clear, set, l]);
                o.op(op::LABEL, &[set]);
                o.op(op::ATOMIC_OR, &[t_u32, r, p, c1, c0, bit]);
                o.op(op::BRANCH, &[l]);
                o.op(op::LABEL, &[l]);
                if let Some(rec) = rec.as_deref_mut()
                    && cur_orig < bound
                {
                    rec.set(cur_orig, l);
                }
            }
        }
        o.copy(m.words(x));
    }
    o[3] = nb;
    Ok(Some(Feedback { module: o, sites, early: if add_early { kind } else { 0 } }))
}

fn feedback(w: &[u32], want: Want) -> Result<Option<Feedback>, String> {
    let m = Module::open(w)?;
    let r = (|| {
        let mut rec = m.ids(0u32)?;
        if pass(&m, want, None, Some(&mut rec))?.is_none() {
            return Ok(None);
        }
        pass(&m, want, Some(&rec), None)
    })();
    m.done(r)
}

/// The feedback of a module: `Ok(None)` when it reads no pool, `Err` with the reason when it cannot be
/// followed.
pub fn pool_fb(w: &[u32], set: u32, tex_binding: u32, fb_set: u32, fb_binding: u32, flags: u32, alpha_spec: u32) -> Result<Option<Feedback>, String> {
    feedback(w, Want { set, tex_binding, fb_set, fb_binding, flags, alpha_spec })
}
