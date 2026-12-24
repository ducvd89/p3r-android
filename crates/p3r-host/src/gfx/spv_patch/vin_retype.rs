//! Vertex inputs fed integer formats. The translator declares every vertex input a vec4 of floats and a
//! shader that uses one as integer bits bit-casts it. The console puts the integer itself into that
//! register, which Vulkan cannot do for a float input, so the inputs of `umask` / `smask` become
//! uvec4 / ivec4 and each load is bit-cast back to float.

use super::spv::{Emit, Module, Rewrite, dec, header, hex, is_access_chain, is_naming, op, refuse, sc};

const INT: u32 = 3; // 1: uint, 2: int
const VEC: u32 = 16; // a pointer to the whole vec4
const CONVERT: u32 = 32; // the load converts (the number as a float) instead of bit-casting

/// A bit `16 + n` of either mask (`VKA_VIN_CVT`) converts location `n`'s loads to float.
pub fn vin_retype(w: &[u32], umask: u32, smask: u32) -> Rewrite {
    let m = Module::open(w)?;
    let r = run(&m, umask, smask);
    m.done(r)
}

fn run(m: &Module, umask: u32, smask: u32) -> Rewrite {
    let convert = (umask | smask) >> 16;
    let (umask, smask) = (umask & 0xffff, smask & 0xffff);
    let bound = m.bound();
    // by id: 0 untouched, else a retyped input or a chain into one
    let mut cls = m.ids(0u32)?;
    let both = umask | smask;
    if both == 0 || umask & smask != 0 {
        refuse!("no input, or an input both uint and int");
    }
    if convert & !both != 0 {
        refuse!("inputs {} converted but not retyped", hex((convert & !both).into()));
    }
    let mut loc = m.ids(u32::MAX)?;
    let (mut t_f32, mut t_u32, mut t_i32, mut t_v4f, mut t_v4u, mut t_v4i, mut p_in_v4f) = (0, 0, 0, 0, 0, 0, 0);
    let mut p_in = [[0u32; 2]; 2]; // [uint/int][scalar/vec4]: Input pointers the module has
    let mut first_fn = m.nw();
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::DECORATE if x.len >= 4 && a(2) == dec::LOCATION && a(1) < bound => loc.set(a(1), a(3)),
            op::TYPE_FLOAT if x.len >= 3 && a(2) == 32 => t_f32 = a(1),
            op::TYPE_INT if x.len >= 4 && a(2) == 32 => {
                if a(3) != 0 {
                    t_i32 = a(1)
                } else {
                    t_u32 = a(1)
                }
            }
            op::TYPE_VECTOR if x.len >= 4 && a(3) == 4 => {
                if a(2) == t_f32 && t_f32 != 0 {
                    t_v4f = a(1);
                } else if a(2) == t_u32 && t_u32 != 0 {
                    t_v4u = a(1);
                } else if a(2) == t_i32 && t_i32 != 0 {
                    t_v4i = a(1);
                }
            }
            op::TYPE_POINTER if x.len >= 4 && a(2) == sc::INPUT => {
                let t = a(3);
                if t == t_v4f && t != 0 {
                    p_in_v4f = a(1);
                }
                for (c, (s, v)) in [(t_u32, t_v4u), (t_i32, t_v4i)].into_iter().enumerate() {
                    if t == s && t != 0 {
                        p_in[c][0] = a(1);
                    }
                    if t == v && t != 0 {
                        p_in[c][1] = a(1);
                    }
                }
            }
            op::FUNCTION if first_fn == m.nw() => first_fn = x.i,
            _ => {}
        }
    }
    if t_f32 == 0 || t_v4f == 0 || p_in_v4f == 0 {
        refuse!("no vec4 float input type");
    }
    // new ids for the types the module lacks
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let need = [umask != 0, smask != 0];
    let mut t_s = [t_u32, t_i32];
    let mut t_v = [t_v4u, t_v4i];
    let (mut mk_s, mut mk_v, mut mk_p) = ([0u32; 2], [0u32; 2], [[0u32; 2]; 2]);
    for c in 0..2 {
        if !need[c] {
            continue;
        }
        if t_s[c] == 0 {
            mk_s[c] = new_id();
            t_s[c] = mk_s[c];
        }
        if t_v[c] == 0 {
            mk_v[c] = new_id();
            t_v[c] = mk_v[c];
        }
        for k in 0..2 {
            if p_in[c][k] == 0 {
                mk_p[c][k] = new_id();
                p_in[c][k] = mk_p[c][k];
            }
        }
    }
    // the input variables to retype: a location in a mask, a pointer to a vec4 of floats
    let mut moved = Vec::new();
    let mut found = 0u32;
    for x in m.insts(5) {
        let x = x?;
        if x.i >= first_fn {
            break;
        }
        let a = |k| m.at(x.i + k);
        if x.op == op::VARIABLE && x.len >= 4 && a(3) == sc::INPUT && a(2) < bound && a(1) == p_in_v4f {
            let (id, l) = (a(2), loc.get(a(2)));
            if l < 32 && both >> l & 1 != 0 {
                cls.set(id, if umask >> l & 1 != 0 { 1 } else { 2 } | VEC | if convert >> l & 1 != 0 { CONVERT } else { 0 });
                if moved.len() < 32 {
                    moved.push(id);
                }
                found |= 1 << l;
            }
        }
    }
    if found != both {
        refuse!("inputs {} are not vec4 float Input variables", hex((both & !found).into()));
    }
    // the globals without the moved variables, then the new types and the variables, then the functions
    let mut o = header(m);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.i == first_fn {
            for c in 0..2 {
                if !need[c] {
                    continue;
                }
                if mk_s[c] != 0 {
                    o.op(op::TYPE_INT, &[mk_s[c], 32, c as u32]);
                }
                if mk_v[c] != 0 {
                    o.op(op::TYPE_VECTOR, &[mk_v[c], t_s[c], 4]);
                }
                if mk_p[c][0] != 0 {
                    o.op(op::TYPE_POINTER, &[mk_p[c][0], sc::INPUT, t_s[c]]);
                }
                if mk_p[c][1] != 0 {
                    o.op(op::TYPE_POINTER, &[mk_p[c][1], sc::INPUT, t_v[c]]);
                }
            }
            for &id in &moved {
                let c = (cls.get(id) & INT).wrapping_sub(1) as usize & 1;
                o.op(op::VARIABLE, &[p_in[c][1], id, sc::INPUT]);
            }
        }
        if x.op == op::VARIABLE && x.len >= 4 && cls.peek(a(2)) != 0 && x.i < first_fn {
            continue; // declared again above
        }
        if is_access_chain(x.op) && x.len >= 4 && cls.peek(a(3)) != 0 {
            let from = cls.get(a(3));
            let c = ((from & INT).wrapping_sub(1) & 1) as usize;
            let r = a(2);
            if r >= bound {
                refuse!("bad id");
            }
            // the result is the vector itself (no index) or a component
            let vec = x.len == 4;
            if !vec && x.len != 5 {
                refuse!("an access chain of {} indexes into a retyped input", x.len - 4);
            }
            cls.set(r, (c as u32 + 1) | if vec { VEC } else { 0 } | (from & CONVERT));
            let at = o.copy(m.words(x));
            o[at + 1] = p_in[c][vec as usize];
            continue;
        }
        if x.op == op::LOAD && x.len >= 4 && cls.peek(a(3)) != 0 {
            let from = cls.get(a(3));
            let c = ((from & INT).wrapping_sub(1) & 1) as usize;
            let (ft, r, tmp) = (a(1), a(2), nb);
            nb = nb.wrapping_add(1);
            let at = o.copy(m.words(x));
            o[at + 1] = if from & VEC != 0 { t_v[c] } else { t_s[c] };
            o[at + 2] = tmp;
            let cast = if from & CONVERT == 0 {
                op::BITCAST
            } else if c == 1 {
                op::CONVERT_S_TO_F
            } else {
                op::CONVERT_U_TO_F
            };
            o.op(cast, &[ft, r, tmp]);
            continue;
        }
        // any other use of a retyped variable or chain (a call argument, a copy) is not understood
        if !is_naming(x.op) && x.i >= first_fn && x.op != op::VARIABLE {
            for k in 1..x.len {
                if !(x.op == op::EXT_INST && k == 4) && cls.peek(a(k)) != 0 {
                    refuse!("opcode {} uses a retyped input (id {})", x.op, a(k));
                }
            }
        }
        o.copy(m.words(x));
    }
    o[3] = nb;
    Ok(Some(o))
}
