//! A geometry shader that may end without emitting anything, made to emit one degenerate primitive
//! instead (its vertices all at (0, 0, 0, -1), outside the clip volume), so that every input primitive
//! has the same output count. Adreno renders in tiles and runs the vertex and geometry stages twice, to
//! bin and to draw; a shader that culls by a float test can decide differently in the two, and Qualcomm's
//! driver then draws stray triangles and stops the GPU.
//!
//! Taken: one Geometry entry point, a strip or point output whose OutputVertices holds one primitive,
//! every emit in the entry function (no streams), gl_Position a vec4 of 32-bit floats. A Private flag is
//! cleared at the start of the entry function and set after each `OpEmitVertex`; before each `OpReturn`,
//! when it is still clear, the degenerate primitive is emitted.

use super::gs_link::Decls;
use super::spv::{Emit, Module, Rewrite, builtin, dec, header, head, op, refuse, sc};

const GEOMETRY: u32 = 3;
const OUTPUT_VERTICES: u32 = 26;
const OUTPUT_POINTS: u32 = 27;
const OUTPUT_LINE_STRIP: u32 = 28;
const OUTPUT_TRIANGLE_STRIP: u32 = 29;

pub fn fill(w: &[u32]) -> Rewrite {
    let m = Module::open(w)?;
    let d = Decls::read(&m).map_err(|_| "not SPIR-V".to_string())?;
    let r = run(&m, &d);
    m.done(r)
}

fn run(m: &Module, g: &Decls) -> Rewrite {
    let bound = m.bound();
    let (mut ep, mut ep_at, mut entry_points, mut nv, mut maxv, mut first_fn, mut t_bool) = (0, 0, 0, 0, 0, 0, 0);
    // 1: a struct whose member 0 is BuiltIn Position; 2: a variable decorated BuiltIn Position
    let mut position = m.ids(0u8)?;
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.op == op::FUNCTION {
            first_fn = x.i;
            break;
        }
        match x.op {
            op::ENTRY_POINT if x.len >= 3 => {
                entry_points += 1;
                if a(1) == GEOMETRY {
                    ep = a(2);
                    ep_at = x.i;
                }
            }
            op::EXECUTION_MODE if x.len >= 3 && a(1) == ep => match a(2) {
                OUTPUT_VERTICES if x.len >= 4 => maxv = a(3),
                OUTPUT_POINTS => nv = 1,
                OUTPUT_LINE_STRIP => nv = 2,
                OUTPUT_TRIANGLE_STRIP => nv = 3,
                _ => {}
            },
            op::MEMBER_DECORATE
                if x.len >= 5 && a(2) == 0 && a(3) == dec::BUILT_IN && a(4) == builtin::POSITION && a(1) < bound =>
            {
                position.set(a(1), 1)
            }
            op::DECORATE if x.len >= 4 && a(2) == dec::BUILT_IN && a(3) == builtin::POSITION && a(1) < bound => position.set(a(1), 2),
            op::TYPE_BOOL if x.len >= 2 => t_bool = a(1),
            _ => {}
        }
    }
    if ep == 0 || entry_points != 1 || nv == 0 || maxv < nv || first_fn == 0 {
        return Ok(None);
    }
    // the emits: all in the entry function, none to a stream
    let (mut fun, mut emits) = (0, 0);
    for x in m.insts(first_fn) {
        let Ok(x) = x else { refuse!("bad instruction length") };
        if x.op == op::FUNCTION && x.len >= 3 {
            fun = m.at(x.i + 2);
        }
        if x.op == op::EMIT_STREAM_VERTEX || x.op == op::END_STREAM_PRIMITIVE {
            return Ok(None);
        }
        if x.op == op::EMIT_VERTEX || x.op == op::END_PRIMITIVE {
            if fun != ep {
                return Ok(None);
            }
            emits += u32::from(x.op == op::EMIT_VERTEX);
        }
    }
    if emits == 0 {
        return Ok(None);
    }
    // gl_Position: an Output variable of a block with member 0 Position (a chain to member 0), or one
    // decorated Position itself
    let (mut posvar, mut v4, mut direct) = (0, 0, false);
    for v in 1..bound {
        if posvar != 0 {
            break;
        }
        if g.op.get(v) != op::VARIABLE || g.a2.get(v) != sc::OUTPUT || g.a1.get(v) >= bound {
            continue;
        }
        let t = g.a2.get(g.a1.get(v));
        if g.op.peek(t) == op::TYPE_STRUCT && position.peek(t) == 1 {
            posvar = v;
            v4 = g.a1.get(t);
        } else if position.get(v) == 2 {
            posvar = v;
            direct = true;
            v4 = t;
        }
    }
    if posvar == 0 || g.op.peek(v4) != op::TYPE_VECTOR || g.a2.peek(v4) != 4 {
        return Ok(None);
    }
    let t_f = g.a1.get(v4);
    if g.op.peek(t_f) != op::TYPE_FLOAT || g.a1.peek(t_f) != 32 {
        return Ok(None);
    }
    // declarations, types reused when the module has them
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let mut decl: Vec<u32> = Vec::new();
    let mut t_u = g.find(|o, a1, a2| o == op::TYPE_INT && a1 == 32 && a2 == 0);
    if t_u == 0 {
        t_u = new_id();
        decl.op(op::TYPE_INT, &[t_u, 32, 0]);
    }
    if t_bool == 0 {
        t_bool = new_id();
        decl.op(op::TYPE_BOOL, &[t_bool]);
    }
    let mut p_priv = g.find(|o, a1, a2| o == op::TYPE_POINTER && a1 == sc::PRIVATE && a2 == t_u);
    if p_priv == 0 {
        p_priv = new_id();
        decl.op(op::TYPE_POINTER, &[p_priv, sc::PRIVATE, t_u]);
    }
    let mut p_out = 0;
    if !direct {
        p_out = g.find(|o, a1, a2| o == op::TYPE_POINTER && a1 == sc::OUTPUT && a2 == v4);
        if p_out == 0 {
            p_out = new_id();
            decl.op(op::TYPE_POINTER, &[p_out, sc::OUTPUT, v4]);
        }
    }
    let (u0, u1, f0, fm1, dead, flag) = (new_id(), new_id(), new_id(), new_id(), new_id(), new_id());
    decl.op(op::CONSTANT, &[t_u, u0, 0]);
    decl.op(op::CONSTANT, &[t_u, u1, 1]);
    decl.op(op::CONSTANT, &[t_f, f0, 0]);
    decl.op(op::CONSTANT, &[t_f, fm1, (-1.0f32).to_bits()]);
    decl.op(op::CONSTANT_COMPOSITE, &[v4, dead, f0, f0, f0, fm1]);
    decl.op(op::VARIABLE, &[p_priv, flag, sc::PRIVATE]);
    let mut o = header(m);
    let (mut in_ep, mut cleared, mut returns) = (false, false, 0);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.i == first_fn {
            o.extend_from_slice(&decl);
        }
        // from SPIR-V 1.4 the interface names every global
        if x.i == ep_at && m.version() >= 0x10400 {
            let at = o.copy(m.words(x));
            o.push(flag);
            o[at] = head(op::ENTRY_POINT, o.len() - at);
            continue;
        }
        if x.op == op::FUNCTION && x.len >= 3 {
            in_ep = a(2) == ep;
            cleared = false;
        }
        if in_ep
            && !cleared
            && !matches!(x.op, op::FUNCTION | op::FUNCTION_PARAMETER | op::LABEL | op::VARIABLE | op::LINE | op::NO_LINE)
        {
            o.op(op::STORE, &[flag, u0]);
            cleared = true;
        }
        if in_ep && x.op == op::RETURN {
            let (ld, z, fill, merge) = (new_id(), new_id(), new_id(), new_id());
            o.op(op::LOAD, &[t_u, ld, flag]);
            o.op(op::I_EQUAL, &[t_bool, z, ld, u0]);
            o.op(op::SELECTION_MERGE, &[merge, 0]);
            o.op(op::BRANCH_CONDITIONAL, &[z, fill, merge]);
            o.op(op::LABEL, &[fill]);
            for _ in 0..nv {
                let mut dst = posvar;
                if !direct {
                    dst = new_id();
                    o.op(op::ACCESS_CHAIN, &[p_out, dst, posvar, u0]);
                }
                o.op(op::STORE, &[dst, dead]);
                o.op(op::EMIT_VERTEX, &[]);
            }
            o.op(op::END_PRIMITIVE, &[]);
            o.op(op::BRANCH, &[merge]);
            o.op(op::LABEL, &[merge]);
            returns += 1;
        }
        o.copy(m.words(x));
        if in_ep && x.op == op::EMIT_VERTEX {
            o.op(op::STORE, &[flag, u1]);
        }
    }
    if returns == 0 {
        refuse!("no OpReturn in the entry function");
    }
    o[3] = new_id();
    Ok(Some(o))
}
