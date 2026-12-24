//! A later EQUAL depth pass may compare a shader's depth with one computed by another shader, so the
//! guest's separate arithmetic instructions stay separate: every one that feeds a store to `FragDepth`
//! is decorated `NoContraction`. Sampling coordinates and unrelated colour math stay fast.

use super::spv::{Module, builtin, dec, head, op};

const GLSL_FMA: u32 = 50;

#[derive(Clone, Copy, Default)]
struct Expr {
    at: usize,
    first: u8, // operand words: from `first`, every `stride`th
    stride: u8,
    arithmetic: bool,
    precise: bool,
    seen: bool,
}

/// `None`: nothing to decorate, or a module not followed.
pub fn precise_depth(w: &[u32]) -> Option<Vec<u32>> {
    let m = Module::open(w).ok()?;
    if m.bound() == 0 {
        return None;
    }
    let r = run(&m);
    m.done(r).ok()?
}

fn run(m: &Module) -> Result<Option<Vec<u32>>, String> {
    let bound = m.bound();
    let mut expr = m.ids(Expr::default())?;
    let (mut glsl, mut depth, mut insert) = (0, 0, 0);
    for x in m.insts(5) {
        let x = x?;
        if x.op == op::FUNCTION {
            break;
        }
        let a = |k| m.at(x.i + k);
        if x.op == op::EXT_INST_IMPORT && x.len == 6 && m.text_is(x.i + 2, b"GLSL.std.450\0") {
            glsl = a(1);
        }
        if x.op == op::DECORATE && x.len == 4 && a(2) == dec::BUILT_IN && a(3) == builtin::FRAG_DEPTH {
            (insert, depth) = (x.i, a(1));
        }
    }
    if depth == 0 || depth >= bound {
        return Ok(None);
    }
    let mut queue: Vec<u32> = Vec::new();
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.op == op::DECORATE && x.len == 3 && a(2) == dec::NO_CONTRACTION && a(1) < bound {
            expr.set(a(1), Expr { precise: true, ..expr.get(a(1)) });
        }
        if x.op == op::STORE && x.len >= 3 && a(1) == depth && a(2) < bound && !expr.get(a(2)).seen {
            expr.set(a(2), Expr { seen: true, ..expr.get(a(2)) });
            queue.push(a(2));
        }
        let (first, stride, arithmetic) = match (x.op, x.len) {
            (op::F_ADD | op::F_SUB | op::F_MUL | op::F_DIV, 5) => (3, 1, true),
            (op::EXT_INST, 8) if glsl != 0 && a(3) == glsl && a(4) == GLSL_FMA => (5, 1, true),
            (op::F_NEGATE | op::COPY_OBJECT, 4) => (3, 1, false),
            (op::SELECT, 6) => (4, 1, false),
            (op::PHI, 5..) => (3, 2, false),
            _ => continue,
        };
        if a(2) < bound {
            expr.set(a(2), Expr { at: x.i, first, stride, arithmetic, ..expr.get(a(2)) });
        }
    }
    let mut additions = 0;
    let mut q = 0;
    while q < queue.len() {
        let e = expr.get(queue[q]);
        q += 1;
        if e.first == 0 {
            continue;
        }
        additions += usize::from(e.arithmetic && !e.precise);
        let len = m.inst(e.at)?.len;
        for j in (e.first as usize..len).step_by(e.stride as usize) {
            let id = m.at(e.at + j);
            if id < bound && !expr.get(id).seen {
                expr.set(id, Expr { seen: true, ..expr.get(id) });
                queue.push(id);
            }
        }
    }
    if additions == 0 {
        return Ok(None);
    }
    let mut o = Vec::with_capacity(m.nw() + 3 * additions);
    o.extend_from_slice(&m.w[..insert]);
    for &id in &queue {
        let e = expr.get(id);
        if e.arithmetic && !e.precise {
            o.extend_from_slice(&[head(op::DECORATE, 3), id, dec::NO_CONTRACTION]);
        }
    }
    o.extend_from_slice(&m.w[insert..]);
    Ok(Some(o))
}
