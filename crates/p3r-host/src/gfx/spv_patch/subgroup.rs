//! Subgroup operations in a stage the device has none for, rewritten as subgroups of one invocation,
//! which every warp-level algorithm must already handle (a warp with one active lane): the invocation's
//! id is 0 and the subgroup size 1, a ballot is its predicate in bit 0, the equal / less-or-equal /
//! greater-or-equal masks are bit 0 and the less / greater masks 0, a shuffle or broadcast returns its
//! own value, all / any return the predicate, all-equal and elect are true. Ballot counts, finds and
//! inverse ballots are refused.

use super::spv::{Emit, Module, Rewrite, after_name, dec, header, head, is_access_chain, op, refuse};

const SUBGROUP_SIZE: u32 = 36;
const SUBGROUP_MAX_SIZE: u32 = 37;
const NUM_SUBGROUPS: u32 = 38;
const SUBGROUP_ID: u32 = 40;
const LOCAL_ID: u32 = 41;
const EQ_MASK: u32 = 4416;
const GE_MASK: u32 = 4417;
const GT_MASK: u32 = 4418;
const LE_MASK: u32 = 4419;
const LT_MASK: u32 = 4420;
const CAP_GROUP_NON_UNIFORM: u32 = 61;
const CAP_GROUP_NON_UNIFORM_QUAD: u32 = 68;

/// By id: a subgroup built-in that reads 0 (1) or 1 (2); bit 2 for a vec4 mask.
fn kind(builtin: u32) -> u8 {
    let k = match builtin {
        LOCAL_ID | LT_MASK | GT_MASK => 1,
        SUBGROUP_SIZE | EQ_MASK | LE_MASK | GE_MASK => 2,
        _ => return 0,
    };
    if builtin >= EQ_MASK { k | 4 } else { k }
}

/// Whether the module addresses whole subgroups (`SubgroupId`, `NumSubgroups`), which `single` leaves as
/// the device has them.
pub fn rows(w: &[u32]) -> bool {
    let Ok(m) = Module::open(w) else { return false };
    for x in m.insts(5) {
        let Ok(x) = x else { return false };
        if x.op == op::DECORATE && x.len >= 4 && m.at(x.i + 2) == dec::BUILT_IN && matches!(m.at(x.i + 3), NUM_SUBGROUPS | SUBGROUP_ID) {
            return true;
        }
        if x.op == op::FUNCTION {
            break; // decorations come before the functions
        }
    }
    false
}

/// The second value: whether any instruction was rewritten (a module can also only lose declarations).
pub fn single(w: &[u32]) -> (Rewrite, bool) {
    let mut changed = false;
    let r = Module::open(w).and_then(|m| {
        let r = run(&m, &mut changed);
        m.done(r)
    });
    (r, changed)
}

fn run(m: &Module, changed: &mut bool) -> Rewrite {
    let bound = m.bound();
    let mut nb = bound;
    let mut bi = m.ids(0u8)?;
    let mut bi_keep = m.ids(false)?;
    let mut chain = m.ids(0u8)?;
    let mut cval = m.ids(-1i32)?;
    let (mut t_u32, mut t_v4u, mut t_bool) = (0, 0, 0);
    let mut first_fn = m.nw();
    let (mut any, mut keep_caps) = (false, false);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::DECORATE if x.len >= 4 && a(2) == dec::BUILT_IN && a(1) < bound => {
                if kind(a(3)) != 0 {
                    bi.set(a(1), kind(a(3)));
                } else if (SUBGROUP_MAX_SIZE..=SUBGROUP_ID).contains(&a(3)) {
                    keep_caps = true;
                }
            }
            op::TYPE_INT if x.len >= 4 && a(2) == 32 && a(3) == 0 => t_u32 = a(1),
            op::TYPE_BOOL if x.len >= 2 => t_bool = a(1),
            op::TYPE_VECTOR if x.len >= 4 && a(3) == 4 && a(2) == t_u32 && t_u32 != 0 => t_v4u = a(1),
            op::CONSTANT if x.len >= 4 && a(2) < bound => cval.set(a(2), a(3) as i32),
            op::FUNCTION if first_fn == m.nw() => first_fn = x.i,
            op::GROUP_ELECT..=op::GROUP_SHUFFLE_DOWN => any = true,
            _ => {}
        }
        // group operations that stay as they are: their capabilities must stay too
        if matches!(x.op, 349..=366) {
            keep_caps = true;
        }
        if x.i >= first_fn && x.op != op::LOAD && !is_access_chain(x.op) {
            for k in 1..x.len {
                if bi.peek(a(k)) != 0 {
                    bi_keep.set(a(k), true);
                }
            }
        }
    }
    if !any && bi.slice().iter().all(|&k| k == 0) {
        return Ok(None);
    }
    if t_u32 == 0 {
        refuse!("no 32-bit unsigned type");
    }
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let mk_v4 = if t_v4u != 0 { 0 } else { new_id() };
    let mk_bool = if t_bool != 0 { 0 } else { new_id() };
    if t_v4u == 0 {
        t_v4u = mk_v4;
    }
    if t_bool == 0 {
        t_bool = mk_bool;
    }
    // uint 0, uint 1, uvec4(0), uvec4(1, 0, 0, 0), true
    let (c0, c1, cv0, cv1, ctrue) = (new_id(), new_id(), new_id(), new_id(), new_id());
    let mut o = header(m);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        // a rewritten built-in that nothing else uses goes, with its capability: a driver rejects
        // the module otherwise
        let dead = |id: u32| bi.peek(id) != 0 && !bi_keep.peek(id);
        if !keep_caps && x.op == op::CAPABILITY && x.len >= 2 && (CAP_GROUP_NON_UNIFORM..=CAP_GROUP_NON_UNIFORM_QUAD).contains(&a(1)) {
            continue;
        }
        if x.i < first_fn {
            if matches!(x.op, op::NAME | op::DECORATE | op::DECORATE_ID | op::DECORATE_STRING) && x.len >= 2 && dead(a(1)) {
                continue;
            }
            if x.op == op::VARIABLE && x.len >= 4 && dead(a(2)) {
                continue;
            }
            if x.op == op::ENTRY_POINT && x.len >= 4 {
                let w = m.words(x);
                let k = after_name(w);
                let at = o.copy(&w[..k]);
                o.extend(w[k..].iter().filter(|&&id| !dead(id)));
                o[at] = head(op::ENTRY_POINT, o.len() - at);
                continue;
            }
        }
        if x.i == first_fn {
            if mk_bool != 0 {
                o.op(op::TYPE_BOOL, &[mk_bool]);
            }
            if mk_v4 != 0 {
                o.op(op::TYPE_VECTOR, &[mk_v4, t_u32, 4]);
            }
            o.op(op::CONSTANT, &[t_u32, c0, 0]);
            o.op(op::CONSTANT, &[t_u32, c1, 1]);
            o.op(op::CONSTANT_COMPOSITE, &[t_v4u, cv0, c0, c0, c0, c0]);
            o.op(op::CONSTANT_COMPOSITE, &[t_v4u, cv1, c1, c0, c0, c0]);
            o.op(op::CONSTANT_TRUE, &[t_bool, ctrue]);
        }
        if x.i >= first_fn {
            if is_access_chain(x.op) && x.len >= 4 && bi.peek(a(3)) != 0 {
                // a component of a mask: dropped, its loads become constants
                if x.len != 5 || a(4) >= bound || cval.get(a(4)) < 0 {
                    refuse!("an access chain into a subgroup mask with a non-constant index");
                }
                let k = bi.get(a(3)) & 3;
                // bit 0 only, for eq / le / ge
                chain.set(a(2), if k == 2 && cval.get(a(4)) == 0 { 2 } else { 1 });
                continue;
            }
            if x.op == op::LOAD && x.len >= 4 && (bi.peek(a(3)) != 0 || chain.peek(a(3)) != 0) {
                let (part, whole) = (chain.get(a(3)), bi.get(a(3)));
                let v = if part != 0 {
                    if part == 2 { c1 } else { c0 }
                } else if whole & 4 != 0 {
                    if whole & 3 == 2 { cv1 } else { cv0 }
                } else if whole & 3 == 2 {
                    c1
                } else {
                    c0
                };
                o.op(op::COPY_OBJECT, &[a(1), a(2), v]);
                *changed = true;
                continue;
            }
            if (op::GROUP_ELECT..=op::GROUP_SHUFFLE_DOWN).contains(&x.op) {
                let (rt, r) = (a(1), a(2));
                let v = match x.op {
                    op::GROUP_ELECT | op::GROUP_ALL_EQUAL => ctrue,
                    op::GROUP_ALL
                    | op::GROUP_ANY
                    | op::GROUP_BROADCAST
                    | op::GROUP_BROADCAST_FIRST
                    | op::GROUP_SHUFFLE
                    | op::GROUP_SHUFFLE_XOR
                    | op::GROUP_SHUFFLE_UP
                    | op::GROUP_SHUFFLE_DOWN => {
                        if x.len < 5 {
                            refuse!("short subgroup instruction {}", x.op);
                        }
                        a(4)
                    }
                    op::GROUP_BALLOT => {
                        if x.len < 5 || rt != t_v4u {
                            refuse!("a ballot of an unexpected type");
                        }
                        let tmp = nb;
                        nb = nb.wrapping_add(1);
                        o.op(op::SELECT, &[t_u32, tmp, a(4), c1, c0]);
                        o.op(op::COMPOSITE_CONSTRUCT, &[t_v4u, r, tmp, c0, c0, c0]);
                        *changed = true;
                        continue;
                    }
                    _ => refuse!("subgroup instruction {} not rewritten", x.op),
                };
                o.op(op::COPY_OBJECT, &[rt, r, v]);
                *changed = true;
                continue;
            }
        }
        o.copy(m.words(x));
    }
    o[3] = nb;
    Ok(Some(o))
}
