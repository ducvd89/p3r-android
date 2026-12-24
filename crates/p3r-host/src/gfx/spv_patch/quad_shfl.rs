//! Warp shuffles of a pixel shader that stay inside a quad, as quad operations.
//!
//! The translator calls a helper of its own for SHFL (4 parameters: value, index, mask, valid pointer;
//! one `OpGroupNonUniformShuffle` of lane ^ index (BFLY) or of (index & ~segment) | (lane & segment)
//! (IDX)). With a constant index and mask whose segment and clamp keep every lane's source inside its own
//! quad (a game's own derivatives), a BFLY of 1, 2 or 3 is exactly a quad swap and an IDX a quad
//! broadcast: a Maxwell quad's lanes 0-3 are Vulkan's quad indices. Vulkan keeps helper invocations for
//! quad operations; a plain shuffle may read a lane the driver has already ended, garbage on every quad a
//! triangle edge crosses on Turnip.

use super::spv::{Emit, Module, Rewrite, op, refuse};

const CAP_GROUP_NON_UNIFORM_QUAD: u32 = 68;
const SUBGROUP: usize = 3; // the scope, a uint constant 3

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Shuffle {
    #[default]
    None,
    Bfly,
    Idx,
}

/// A helper function: its shuffle and its valid flag's type.
#[derive(Clone, Copy, Default)]
struct Helper {
    shuffle: Shuffle,
    flag_type: u32,
}

#[derive(Clone, Copy, Default)]
struct Constant {
    is: bool,
    ty: u32,
    value: u32,
}

/// The quad operation that is exactly the helper's call for every lane: 0-2 a swap's direction, 4 + q a
/// broadcast of quad lane q. Every source lane must pass the helper's test (source <= its segment's top),
/// so the helper never returns its own value instead.
fn quad_op(kind: Shuffle, b: u32, c: u32) -> Option<u32> {
    let (clamp, seg) = (c & 0x1f, (c >> 8) & 0x1f);
    if kind == Shuffle::Bfly && !(1..=3).contains(&b) {
        return None;
    }
    let mut q = None;
    for lane in 0..32u32 {
        let src = if kind == Shuffle::Bfly { lane ^ b } else { (b & !seg) | (lane & seg) };
        let top = (clamp & !seg) | (lane & seg);
        if src > top || (src & !3) != (lane & !3) {
            return None;
        }
        if kind == Shuffle::Idx {
            if q.is_some_and(|q| q != src & 3) {
                return None;
            }
            q = Some(src & 3);
        }
    }
    if kind == Shuffle::Bfly { Some(b - 1) } else { q.map(|q| 4 + q) }
}

pub fn quad_shfl(w: &[u32]) -> Result<Option<(Vec<u32>, i32)>, String> {
    let Ok(m) = Module::open(w) else { return Ok(None) };
    if m.bound() == 0 || m.bound() > 0x3fffff {
        return Ok(None);
    }
    let mut sites = 0;
    let r = run(&m, &mut sites);
    m.done(r).map(|o| o.map(|o| (o, sites)))
}

fn run(m: &Module, sites: &mut i32) -> Rewrite {
    let bound = m.bound();
    let mut consts = m.ids(Constant::default())?;
    let mut ptee = m.ids(0u32)?;
    let mut helper = m.ids(Helper::default())?;
    let (mut t_u32, mut has_quad, mut cap_end, mut func0) = (0, false, 0, 0);
    // declarations: 32-bit constants, pointer pointees, the capability
    for x in m.insts(5) {
        let Ok(x) = x else { refuse!("malformed module") };
        let a = |k| m.at(x.i + k);
        if x.op == op::FUNCTION {
            func0 = x.i;
            break;
        }
        match (x.op, x.len) {
            (op::CAPABILITY, 2) => {
                cap_end = x.i + 2;
                has_quad |= a(1) == CAP_GROUP_NON_UNIFORM_QUAD;
            }
            (op::TYPE_INT, 4) if a(2) == 32 && a(3) == 0 => t_u32 = a(1),
            (op::CONSTANT, 4) if a(2) < bound => consts.set(a(2), Constant { is: true, ty: a(1), value: a(3) }),
            (op::TYPE_POINTER, 4) if a(1) < bound => ptee.set(a(1), a(3)),
            _ => {}
        }
    }
    if func0 == 0 || cap_end == 0 || t_u32 == 0 {
        return Ok(None);
    }
    // functions of a helper's shape
    let mut i = func0;
    while i < m.nw() {
        let Ok(x) = m.inst(i) else { refuse!("malformed module") };
        i += x.len;
        if x.op != op::FUNCTION || x.len != 5 {
            continue;
        }
        let f = m.at(x.i + 2);
        let mut params = [0u32; 4];
        let (mut np, mut shuffles, mut other, mut xor, mut and, mut flag_ptr) = (0, 0, false, false, false, 0);
        while i < m.nw() {
            let Ok(y) = m.inst(i) else { refuse!("malformed module") };
            let w = m.words(y);
            i += y.len;
            if y.op == op::FUNCTION_END {
                break;
            }
            if y.op == op::FUNCTION_PARAMETER && y.len == 3 {
                if np < 4 {
                    params[np] = w[2];
                }
                if np == 3 {
                    flag_ptr = w[1];
                }
                np += 1;
            } else if y.op == op::GROUP_SHUFFLE {
                shuffles += 1;
            } else if (op::GROUP_ELECT..=op::GROUP_QUAD_SWAP).contains(&y.op) {
                other = true; // any other non-uniform group operation: not the helper
            } else if matches!(y.op, op::BITWISE_XOR | op::BITWISE_AND) && y.len == 5 && np == 4 && (w[3] == params[1] || w[4] == params[1]) {
                if y.op == op::BITWISE_XOR {
                    xor = true;
                } else {
                    and = true;
                }
            }
        }
        if np == 4 && shuffles == 1 && !other && (xor || and) && f < bound && ptee.peek(flag_ptr) != 0 {
            let shuffle = if xor { Shuffle::Bfly } else { Shuffle::Idx };
            helper.set(f, Helper { shuffle, flag_type: ptee.get(flag_ptr) });
        }
    }
    // a call's quad operation and the flag type it stores to
    let call = |x: super::spv::Inst| {
        if x.op != op::FUNCTION_CALL || x.len != 8 {
            return None;
        }
        let w = m.words(x);
        let h = helper.peek(w[3]);
        let (b, c) = (consts.peek(w[5]), consts.peek(w[6]));
        if h.shuffle == Shuffle::None || !b.is || !c.is {
            return None;
        }
        quad_op(h.shuffle, b.value, c.value).map(|q| (q, h.flag_type))
    };
    // the constants the operations need: directions and quad lanes 0-3 (one of them also the scope), and
    // -1 for each valid flag type
    let mut next = bound;
    let mut kid = [0u32; 4];
    for (q, k) in kid.iter_mut().enumerate() {
        *k = (1..bound).find(|&id| matches!(consts.get(id), Constant { is: true, ty, value } if ty == t_u32 && value == q as u32)).unwrap_or(0);
    }
    let mut minus1: Vec<(u32, u32)> = Vec::new(); // (type, id)
    for x in m.insts(func0) {
        let x = x?;
        let Some((_, ty)) = call(x) else { continue };
        if !minus1.iter().any(|&(t, _)| t == ty) {
            if minus1.len() == 8 {
                refuse!("more than 8 valid flag types");
            }
            let id = (1..bound).find(|&id| matches!(consts.get(id), Constant { is: true, ty: t, value: u32::MAX } if t == ty)).unwrap_or(0);
            minus1.push((ty, id));
        }
        *sites += 1;
    }
    if *sites == 0 {
        return Ok(None);
    }
    // the capability, the new constants before the first function, each call a quad operation and a store
    // of true into its valid flag
    let mut o = Vec::with_capacity(m.nw() + 64);
    o.extend_from_slice(&m.w[..cap_end]);
    if !has_quad {
        o.op(op::CAPABILITY, &[CAP_GROUP_NON_UNIFORM_QUAD]);
    }
    o.extend_from_slice(&m.w[cap_end..func0]);
    for (q, k) in kid.iter_mut().enumerate() {
        if *k == 0 {
            *k = next;
            next += 1;
            o.op(op::CONSTANT, &[t_u32, *k, q as u32]);
        }
    }
    for (ty, id) in &mut minus1 {
        if *id == 0 {
            *id = next;
            next += 1;
            o.op(op::CONSTANT, &[*ty, *id, u32::MAX]);
        }
    }
    for x in m.insts(func0) {
        let x = x?;
        let w = m.words(x);
        let Some((q, ty)) = call(x) else {
            o.copy(w);
            continue;
        };
        let m1 = minus1.iter().find(|&&(t, _)| t == ty).map_or(0, |&(_, id)| id);
        // the call's result type and id; the value is the helper's int parameter, of the result's type
        let quad = if q < 4 { op::GROUP_QUAD_SWAP } else { op::GROUP_QUAD_BROADCAST };
        o.op(quad, &[w[1], w[2], kid[SUBGROUP], w[4], kid[q as usize & 3]]);
        o.op(op::STORE, &[w[7], m1]);
    }
    o[3] = next;
    Ok(Some(o))
}
