//! A pixel shader's colour outputs.
//!
//! `retype`: float outputs drawn into integer targets. On the console an output is a 32-bit register per
//! component and the target's format decides how its bits are read; Vulkan leaves a float output to an
//! integer attachment undefined. The outputs at those locations become integers of as many components,
//! each store bit-casts its value and each load is bit-cast back.
//!
//! `comps`: which components each output's stores can write, for the colour write mask.

use super::spv::{Emit, Module, Rewrite, dec, header, hex, is_access_chain, is_naming, op, refuse, sc};

const INT: u32 = 3; // 1: uint, 2: int
const WHOLE: u32 = 16; // the variable, else a component chain

pub fn retype(w: &[u32], umask: u32, smask: u32) -> Rewrite {
    let m = Module::open(w)?;
    if (umask | smask) == 0 || umask & smask != 0 {
        refuse!("no output, or an output both uint and int");
    }
    let r = run(&m, umask, smask);
    m.done(r)
}

fn run(m: &Module, umask: u32, smask: u32) -> Rewrite {
    let bound = m.bound();
    let mut cls = m.ids(0u32)?;
    let mut loc = m.ids(u32::MAX)?;
    let mut ty = m.ids(0u32)?; // float type id -> its components
    let mut t_f32 = 0;
    let mut t_int = [0u32; 2];
    let mut t_ivec = [[0u32; 5]; 2]; // [uint/int][components]
    let mut p_out_int = [[0u32; 5]; 2];
    let mut ptee = m.ids(0u32)?; // Output pointer type -> its pointee
    let mut first_fn = m.nw();
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::DECORATE if x.len >= 4 && a(2) == dec::LOCATION && a(1) < bound => loc.set(a(1), a(3)),
            op::TYPE_FLOAT if x.len >= 3 && a(2) == 32 && a(1) < bound => {
                t_f32 = a(1);
                ty.set(t_f32, 1);
            }
            op::TYPE_INT if x.len >= 4 && a(2) == 32 => t_int[usize::from(a(3) != 0)] = a(1),
            op::TYPE_VECTOR if x.len >= 4 && (2..=4).contains(&a(3)) && a(1) < bound => {
                if a(2) == t_f32 && t_f32 != 0 {
                    ty.set(a(1), a(3));
                }
                for c in 0..2 {
                    if a(2) == t_int[c] && t_int[c] != 0 {
                        t_ivec[c][a(3) as usize] = a(1);
                    }
                }
            }
            op::TYPE_POINTER if x.len >= 4 && a(2) == sc::OUTPUT && a(1) < bound => {
                ptee.set(a(1), a(3));
                for c in 0..2 {
                    if a(3) == t_int[c] && t_int[c] != 0 {
                        p_out_int[c][1] = a(1);
                    }
                    for n in 2..=4 {
                        if a(3) == t_ivec[c][n] && t_ivec[c][n] != 0 {
                            p_out_int[c][n] = a(1);
                        }
                    }
                }
            }
            op::FUNCTION if first_fn == m.nw() => first_fn = x.i,
            _ => {}
        }
    }
    for c in 0..2 {
        t_ivec[c][1] = t_int[c];
    }
    // the output variables to retype, each with its component count
    let mut moved: Vec<(u32, usize)> = Vec::new();
    let both = umask | smask;
    let mut found = 0u32;
    let mut need = [0u32; 2]; // bit n: the integer type of n components is used
    for x in m.insts(5) {
        let x = x?;
        if x.i >= first_fn {
            break;
        }
        let a = |k| m.at(x.i + k);
        if x.op != op::VARIABLE || x.len < 4 || a(3) != sc::OUTPUT || a(1) >= bound || a(2) >= bound {
            continue;
        }
        let (id, l, pt) = (a(2), loc.get(a(2)), ptee.get(a(1)));
        let n = ty.peek(pt);
        if l < 32 && both >> l & 1 != 0 {
            if n == 0 {
                refuse!("output {l} is not a float or float vector");
            }
            // re-emitted without it, unwritten components would change
            if x.len > 4 {
                refuse!("output {l} has an initializer");
            }
            if moved.len() == 32 {
                refuse!("too many outputs");
            }
            let c = usize::from(umask >> l & 1 == 0);
            cls.set(id, (c as u32 + 1) | WHOLE);
            moved.push((id, n as usize));
            found |= 1 << l;
            need[c] |= 1 << n | 2; // and the scalar, for component chains
        }
    }
    if found != both {
        refuse!("outputs {} are not float Output variables", hex((both & !found).into()));
    }
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let (mut mk_t, mut mk_p) = ([[0u32; 5]; 2], [[0u32; 5]; 2]);
    for c in 0..2 {
        for n in 1..=4 {
            if need[c] >> n & 1 == 0 {
                continue;
            }
            if t_ivec[c][n] == 0 {
                mk_t[c][n] = new_id();
                t_ivec[c][n] = mk_t[c][n];
            }
            if p_out_int[c][n] == 0 {
                mk_p[c][n] = new_id();
                p_out_int[c][n] = mk_p[c][n];
            }
        }
    }
    if (need[0] != 0 && t_ivec[0][1] == 0) || (need[1] != 0 && t_ivec[1][1] == 0) {
        refuse!("no scalar type");
    }
    let class = |x: u32| ((x & INT).wrapping_sub(1) & 1) as usize;
    // the new types and the moved variables go right before the first function
    let mut o = header(m);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.i == first_fn {
            for c in 0..2 {
                if mk_t[c][1] != 0 {
                    o.op(op::TYPE_INT, &[mk_t[c][1], 32, c as u32]);
                }
                for n in 2..=4 {
                    if mk_t[c][n] != 0 {
                        o.op(op::TYPE_VECTOR, &[mk_t[c][n], t_ivec[c][1], n as u32]);
                    }
                }
                for n in 1..=4 {
                    if mk_p[c][n] != 0 {
                        o.op(op::TYPE_POINTER, &[mk_p[c][n], sc::OUTPUT, t_ivec[c][n]]);
                    }
                }
            }
            for &(id, n) in &moved {
                o.op(op::VARIABLE, &[p_out_int[class(cls.get(id))][n], id, sc::OUTPUT]);
            }
        }
        if x.op == op::VARIABLE && x.len >= 4 && cls.peek(a(2)) != 0 && x.i < first_fn {
            continue; // declared again above
        }
        // a variable's components, or 1 for a pointer to one of them
        let comps = |p: u32, v: u32| {
            if v & WHOLE != 0 { moved.iter().rev().find(|&&(id, _)| id == p).map_or(1, |&(_, n)| n) } else { 1 }
        };
        if is_access_chain(x.op) && x.len >= 4 && cls.peek(a(3)) != 0 {
            let from = cls.get(a(3));
            let r = a(2);
            if r >= bound {
                refuse!("bad id");
            }
            if x.len != 5 || from & WHOLE == 0 {
                refuse!("an access chain of {} indexes into a retyped output", (x.len as u32).wrapping_sub(4));
            }
            let c = class(from);
            cls.set(r, c as u32 + 1); // a pointer to the integer scalar
            let at = o.copy(m.words(x));
            o[at + 1] = p_out_int[c][1];
            continue;
        }
        if x.op == op::STORE && x.len >= 3 && cls.peek(a(1)) != 0 {
            let p = a(1);
            let v = cls.get(p);
            let tmp = nb;
            nb = nb.wrapping_add(1);
            o.op(op::BITCAST, &[t_ivec[class(v)][comps(p, v)], tmp, a(2)]);
            let at = o.copy(m.words(x));
            o[at + 2] = tmp;
            continue;
        }
        if x.op == op::LOAD && x.len >= 4 && cls.peek(a(3)) != 0 {
            let p = a(3);
            let v = cls.get(p);
            let (ft, r, tmp) = (a(1), a(2), nb);
            nb = nb.wrapping_add(1);
            let at = o.copy(m.words(x));
            o[at + 1] = t_ivec[class(v)][comps(p, v)];
            o[at + 2] = tmp;
            o.op(op::BITCAST, &[ft, r, tmp]);
            continue;
        }
        if !is_naming(x.op) && x.i >= first_fn {
            for k in 1..x.len {
                if !(x.op == op::EXT_INST && k == 4) && cls.peek(a(k)) != 0 {
                    refuse!("opcode {} uses a retyped output (id {})", x.op, a(k));
                }
            }
        }
        o.copy(m.words(x));
    }
    o[3] = nb;
    Ok(Some(o))
}

/// Bit `c` of `comp[l]`: a store can write component `c` of the output at location `l` (`l < 8`). A
/// whole-variable store writes all of the variable's components, a chain with a constant index its
/// component, any other use all of them. `false` when the module is not followed (outputs split by
/// `Component`, not SPIR-V): the caller then masks nothing.
pub fn comps(w: &[u32], comp: &mut [u8; 8]) -> bool {
    comp.fill(0);
    let Ok(m) = Module::open(w) else { return false };
    let r = read_comps(&m, comp);
    m.done(r).is_ok()
}

fn read_comps(m: &Module, comp: &mut [u8; 8]) -> Result<(), String> {
    let bound = m.bound();
    let mut loc = m.ids(u32::MAX)?;
    let mut ty = m.ids(0u32)?;
    let mut ptee = m.ids(0u32)?;
    let mut cval = m.ids(0u32)?;
    let mut constant = m.ids(false)?;
    let mut var = m.ids(false)?;
    let mut ncomp = [0u32; 8];
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::DECORATE if x.len >= 4 && a(1) < bound => {
                if a(2) == dec::LOCATION {
                    loc.set(a(1), a(3));
                } else if a(2) == dec::BLOCK {
                    // Meant for Component (31), but 2 is Block, so every module with a uniform block
                    // ends here and masks nothing. Kept: masking is a change in what is drawn.
                    refuse!("outputs split by Component");
                }
            }
            op::TYPE_FLOAT if x.len >= 3 && a(2) == 32 && a(1) < bound => ty.set(a(1), 1),
            // an integer output's components count the same
            op::TYPE_INT if x.len >= 4 && a(2) == 32 && a(1) < bound => ty.set(a(1), 1),
            op::TYPE_VECTOR if x.len >= 4 && ty.peek(a(2)) != 0 && a(1) < bound => ty.set(a(1), a(3)),
            op::TYPE_POINTER if x.len >= 4 && a(2) == sc::OUTPUT && a(1) < bound => ptee.set(a(1), a(3)),
            op::CONSTANT if x.len >= 4 && a(2) < bound => {
                constant.set(a(2), true);
                cval.set(a(2), a(3));
            }
            op::VARIABLE if x.len >= 4 && a(3) == sc::OUTPUT && a(1) < bound && a(2) < bound => {
                let (id, l) = (a(2), loc.get(a(2)));
                let n = ty.peek(ptee.get(a(1)));
                if l < 8 && (1..=4).contains(&n) {
                    var.set(id, true);
                    ncomp[l as usize] = n;
                    if x.len > 4 {
                        comp[l as usize] = (1 << n) - 1; // an initializer writes them all
                    }
                }
            }
            _ => {}
        }
    }
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        // not the literals of debug, mode and constant instructions
        if matches!(x.op, op::VARIABLE | op::DECORATE | op::NAME | op::ENTRY_POINT | op::LOAD | op::CONSTANT) || x.op <= 17 {
            continue;
        }
        let chain = is_access_chain(x.op) && x.len >= 5;
        for k in 1..x.len {
            let id = a(k);
            if !var.peek(id) {
                continue;
            }
            let l = loc.get(id) as usize;
            if l >= 8 {
                refuse!("an output moved after its variable");
            }
            let all = (1u32 << ncomp[l]).wrapping_sub(1) as u8;
            comp[l] |= if chain && k == 3 {
                let index = a(4);
                if constant.peek(index) && cval.peek(index) < ncomp[l] { 1 << cval.peek(index) } else { all }
            } else {
                all
            };
        }
    }
    Ok(())
}
