//! The pixel shader's inputs a geometry shader does not write. A passthrough geometry shader hands the
//! rasterizer every vertex attribute as the vertex shader wrote it; the translator emits the vertices
//! itself and, translating each shader alone, leaves those copies out. Turnip links that (the input reads
//! undefined values); Qualcomm's driver refuses the whole pipeline. Here, where the three modules are
//! known: each scalar or vector pixel input (32-bit float, int or uint) at a location the geometry shader
//! has no output for gets an output, written before every `OpEmitVertex` from the vertex shader's output
//! at that location for the vertex being emitted (the `gl_in` index of that vertex's position read, which
//! the translator writes right before; else vertex 0), or a null value when the vertex shader does not
//! write that location either.

use super::spv::{Emit, Ids, Module, builtin, dec, header, head, is_access_chain, is_annotation, op, refuse, sc};

/// What each id declared before the first function is: its opcode and operands. A type: the operands
/// after its result. A variable or constant: its type, then the operands after its result.
pub(super) struct Decls<'m> {
    pub op: Ids<'m, u32>,
    pub a1: Ids<'m, u32>,
    pub a2: Ids<'m, u32>,
}

impl<'m> Decls<'m> {
    pub fn read(m: &'m Module) -> Result<Self, String> {
        let mut d = Decls { op: m.ids(0)?, a1: m.ids(0)?, a2: m.ids(0)? };
        for x in m.insts(5) {
            let x = x?;
            if x.op == op::FUNCTION {
                break;
            }
            let a = |k| m.at(x.i + k);
            let (r, a1, a2) = match x.op {
                op::TYPE_FLOAT | op::TYPE_INT | op::TYPE_VECTOR | op::TYPE_POINTER | op::TYPE_ARRAY | op::TYPE_STRUCT => {
                    (a(1), if x.len > 2 { a(2) } else { 0 }, if x.len > 3 { a(3) } else { 0 })
                }
                op::VARIABLE | op::CONSTANT if x.len >= 4 => (a(2), a(1), a(3)),
                _ => continue,
            };
            if r != 0 && r < m.bound() {
                d.op.set(r, x.op);
                d.a1.set(r, a1);
                d.a2.set(r, a2);
            }
        }
        Ok(d)
    }

    /// The first id that is what `is` says, 0 when none.
    pub fn find(&self, is: impl Fn(u32, u32, u32) -> bool) -> u32 {
        let (op, a1, a2) = (self.op.slice(), self.a1.slice(), self.a2.slice());
        (1..op.len()).find(|&t| is(op[t], a1[t], a2[t])).unwrap_or(0) as u32
    }

    /// A type's signature: kind (1 float, 2 int, 3 uint, all 32-bit) << 4 | components; 0 when it is
    /// not a 32-bit scalar or vector.
    fn signature(&self, mut t: u32) -> u32 {
        let mut n = 1;
        if self.op.peek(t) == op::TYPE_VECTOR {
            n = self.a2.peek(t);
            t = self.a1.peek(t);
            if !(2..=4).contains(&n) {
                return 0;
            }
        }
        if self.op.peek(t) == op::TYPE_FLOAT && self.a1.peek(t) == 32 {
            1 << 4 | n
        } else if self.op.peek(t) == op::TYPE_INT && self.a1.peek(t) == 32 {
            (if self.a2.peek(t) != 0 { 2 } else { 3 }) << 4 | n
        } else {
            0
        }
    }

    /// The user variables of storage class `class` by location: their type's signature; 0 none, 0xff a
    /// location whose variable has another type.
    fn interface(&self, m: &Module, class: u32) -> Result<[u8; 32], String> {
        let mut sig = [0u8; 32];
        let mut block = m.ids(false)?;
        let mut loc = m.ids(u32::MAX)?;
        for x in m.insts(5) {
            let x = x?;
            if x.op == op::FUNCTION {
                break;
            }
            let a = |k| m.at(x.i + k);
            if x.op == op::DECORATE && x.len >= 4 && a(1) < m.bound() {
                if a(2) == dec::LOCATION {
                    loc.set(a(1), a(3));
                } else if a(2) == dec::BLOCK {
                    block.set(a(1), true);
                }
            }
        }
        for v in 0..m.bound() {
            if self.op.get(v) != op::VARIABLE || self.a2.get(v) != class || loc.get(v) >= 32 {
                continue;
            }
            let pt = self.a1.get(v);
            let s = if self.op.peek(pt) == op::TYPE_POINTER { self.signature(self.a2.peek(pt)) } else { 0 };
            sig[loc.get(v) as usize] = if block.get(v) || s == 0 { 0xff } else { s as u8 };
        }
        Ok(sig)
    }
}

/// A geometry module with the locations added to it: those copied and those made null.
pub struct Linked {
    pub module: Vec<u32>,
    pub copied: u32,
    pub nulled: u32,
}

/// `Ok(None)`: the pixel shader reads nothing more.
pub fn link(gs: &[u32], vs: &[u32], fs: &[u32]) -> Result<Option<Linked>, String> {
    let not = |stage: &str| format!("not SPIR-V ({stage})");
    let g = Module::open(gs).map_err(|_| not("geometry"))?;
    let v = Module::open(vs).map_err(|_| not("vertex"))?;
    let f = Module::open(fs).map_err(|_| not("pixel"))?;
    let gd = Decls::read(&g).map_err(|_| not("geometry"))?;
    let vd = Decls::read(&v).map_err(|_| not("vertex"))?;
    let fd = Decls::read(&f).map_err(|_| not("pixel"))?;
    let r = run(&g, &gd, &v, &vd, &f, &fd);
    v.done(f.done(g.done(r)))
}

fn run(m: &Module, g: &Decls, vm: &Module, vd: &Decls, fm: &Module, fd: &Decls) -> Result<Option<Linked>, String> {
    let fin = fd.interface(fm, sc::INPUT)?;
    let vout = vd.interface(vm, sc::OUTPUT)?;
    let gout = g.interface(m, sc::OUTPUT)?;
    let need: Vec<usize> = (0..32).filter(|&l| fin[l] != 0 && fin[l] != 0xff && gout[l] == 0).collect();
    if need.is_empty() {
        return Ok(None);
    }
    let bound = m.bound();
    // gl_in: the Input array of a block whose member 0 is BuiltIn Position
    let mut position = m.ids(false)?; // blocks with a Position member 0
    let mut gloc = m.ids(u32::MAX)?;
    let mut gblock = m.ids(false)?;
    let (mut ep_at, mut first_fn, mut first_annot) = (0, 0, 0);
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.op == op::FUNCTION {
            first_fn = x.i;
            break;
        }
        if x.op == op::ENTRY_POINT {
            ep_at = x.i;
        }
        if is_annotation(x.op) && first_annot == 0 {
            first_annot = x.i;
        }
        if x.op == op::MEMBER_DECORATE && x.len >= 5 && a(2) == 0 && a(3) == dec::BUILT_IN && a(4) == builtin::POSITION && a(1) < bound {
            position.set(a(1), true);
        }
        if x.op == op::DECORATE && x.len >= 4 && a(1) < bound {
            if a(2) == dec::LOCATION {
                gloc.set(a(1), a(3));
            } else if a(2) == dec::BLOCK {
                gblock.set(a(1), true);
            }
        }
    }
    if first_fn == 0 || ep_at == 0 || first_annot == 0 {
        refuse!("no function, entry point or decoration");
    }
    let (mut glin, mut nvert) = (0, 0);
    for v in 0..bound {
        if g.op.get(v) != op::VARIABLE || g.a2.get(v) != sc::INPUT {
            continue;
        }
        let at = g.a2.peek(g.a1.get(v));
        if g.op.peek(at) == op::TYPE_ARRAY && position.peek(g.a1.peek(at)) {
            let length = g.a2.peek(at);
            if g.op.peek(length) == op::CONSTANT {
                glin = v;
                nvert = g.a2.get(length);
            }
        }
    }
    if glin == 0 || nvert == 0 || nvert > 6 {
        refuse!("no gl_in array");
    }
    // the input arrays the module already has, by location: reused, a second Input variable at one
    // location being invalid
    let mut gin = [0u32; 32];
    let mut gin_sig = [0u32; 32];
    for v in 0..bound {
        if g.op.get(v) != op::VARIABLE || g.a2.get(v) != sc::INPUT || gloc.get(v) >= 32 || gblock.get(v) {
            continue;
        }
        let pt = g.a1.get(v);
        let at = if g.op.peek(pt) == op::TYPE_POINTER { g.a2.peek(pt) } else { 0 };
        if at < bound && g.op.get(at) == op::TYPE_ARRAY {
            let length = g.a2.get(at);
            if g.op.peek(length) == op::CONSTANT && g.a2.peek(length) == nvert {
                let s = g.signature(g.a1.get(at));
                if s != 0 {
                    gin[gloc.get(v) as usize] = v;
                    gin_sig[gloc.get(v) as usize] = s;
                }
            }
        }
    }
    let is_int_const = |v: u32| g.op.peek(v) == op::CONSTANT && g.op.peek(g.a1.peek(v)) == op::TYPE_INT;
    // types are reused when the module has them (a second declaration of a scalar, vector or pointer
    // type is invalid), else declared before the first function
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let mut decl: Vec<u32> = Vec::new();
    let mut annot: Vec<u32> = Vec::new();
    let mut scalar = [0u32; 4];
    let mut vector = [[0u32; 5]; 4];
    let mut pointers: Vec<(u32, u32, u32)> = Vec::new(); // (class, pointee, id) made here
    let (mut outv, mut inv, mut pin, mut nul, mut ty) = ([0u32; 32], [0u32; 32], [0u32; 32], [0u32; 32], [0u32; 32]);
    let mut inv_new = [false; 32];
    let (mut copied, mut nulled) = (0u32, 0u32);
    for &l in &need {
        let s = u32::from(fin[l]);
        let (k, n) = ((s >> 4) as usize, (s & 15) as usize);
        if scalar[k] == 0 {
            scalar[k] = if k == 1 {
                g.find(|o, a1, _| o == op::TYPE_FLOAT && a1 == 32)
            } else {
                g.find(|o, a1, a2| o == op::TYPE_INT && a1 == 32 && a2 == u32::from(k == 2))
            };
            if scalar[k] == 0 {
                scalar[k] = new_id();
                if k == 1 {
                    decl.op(op::TYPE_FLOAT, &[scalar[k], 32]);
                } else {
                    decl.op(op::TYPE_INT, &[scalar[k], 32, u32::from(k == 2)]);
                }
            }
        }
        let mut t = scalar[k];
        if n > 1 {
            if vector[k][n] == 0 {
                vector[k][n] = g.find(|o, a1, a2| o == op::TYPE_VECTOR && a1 == scalar[k] && a2 == n as u32);
                if vector[k][n] == 0 {
                    vector[k][n] = new_id();
                    decl.op(op::TYPE_VECTOR, &[vector[k][n], scalar[k], n as u32]);
                }
            }
            t = vector[k][n];
        }
        ty[l] = t;
        // the Output pointer, then (a copy) the Input pointer to the same type
        for class in [sc::OUTPUT, sc::INPUT] {
            if class == sc::INPUT && u32::from(vout[l]) != s {
                break;
            }
            let mut p = g.find(|o, a1, a2| o == op::TYPE_POINTER && a1 == class && a2 == t);
            if p == 0 {
                p = pointers.iter().find(|x| x.0 == class && x.1 == t).map_or(0, |x| x.2);
            }
            if p == 0 {
                if pointers.len() == 64 {
                    refuse!("too many types");
                }
                p = new_id();
                pointers.push((class, t, p));
                decl.op(op::TYPE_POINTER, &[p, class, t]);
            }
            if class == sc::OUTPUT {
                outv[l] = new_id();
                decl.op(op::VARIABLE, &[p, outv[l], sc::OUTPUT]);
            } else {
                pin[l] = p;
            }
        }
        annot.op(op::DECORATE, &[outv[l], dec::LOCATION, l as u32]);
        if pin[l] != 0 {
            if gin[l] != 0 && gin_sig[l] == s {
                inv[l] = gin[l];
            } else {
                // uint length, the array type, its Input pointer, the variable
                let mut u = g.find(|o, a1, a2| o == op::TYPE_INT && a1 == 32 && a2 == 0);
                if u == 0 {
                    if scalar[3] == 0 {
                        scalar[3] = new_id();
                        decl.op(op::TYPE_INT, &[scalar[3], 32, 0]);
                    }
                    u = scalar[3];
                }
                let (length, array, pointer) = (new_id(), new_id(), new_id());
                inv[l] = new_id();
                inv_new[l] = true;
                decl.op(op::CONSTANT, &[u, length, nvert]);
                decl.op(op::TYPE_ARRAY, &[array, t, length]);
                decl.op(op::TYPE_POINTER, &[pointer, sc::INPUT, array]);
                decl.op(op::VARIABLE, &[pointer, inv[l], sc::INPUT]);
                annot.op(op::DECORATE, &[inv[l], dec::LOCATION, l as u32]);
            }
            copied |= 1 << l;
        } else {
            nul[l] = new_id();
            decl.op(op::CONSTANT_NULL, &[t, nul[l]]);
            nulled |= 1 << l;
        }
    }
    // vertex 0 when no gl_in read names the vertex: a uint constant
    let mut u = scalar[3];
    if u == 0 {
        u = g.find(|o, a1, a2| o == op::TYPE_INT && a1 == 32 && a2 == 0);
    }
    if u == 0 {
        u = new_id();
        decl.op(op::TYPE_INT, &[u, 32, 0]);
    }
    let zero = new_id();
    decl.op(op::CONSTANT, &[u, zero, 0]);
    // annotations before the first one, declarations before the first function, the entry point's
    // interface grown, the copies before each vertex emitted
    let mut o = header(m);
    let mut vtx = zero;
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.i == first_annot {
            o.extend_from_slice(&annot);
        }
        if x.i == first_fn {
            o.extend_from_slice(&decl);
        }
        if x.i == ep_at {
            let at = o.copy(m.words(x));
            for l in 0..32 {
                if outv[l] != 0 {
                    o.push(outv[l]);
                }
                if inv_new[l] {
                    o.push(inv[l]);
                }
            }
            o[at] = head(op::ENTRY_POINT, o.len() - at);
            continue;
        }
        if x.op == op::FUNCTION {
            vtx = zero;
        }
        if is_access_chain(x.op) && x.len >= 5 && a(3) == glin && is_int_const(a(4)) {
            vtx = a(4);
        }
        if x.op == op::EMIT_VERTEX || x.op == op::EMIT_STREAM_VERTEX {
            for l in 0..32 {
                if outv[l] == 0 {
                    continue;
                }
                let mut val = nul[l];
                if inv[l] != 0 {
                    let p = new_id();
                    val = new_id();
                    o.op(op::ACCESS_CHAIN, &[pin[l], p, inv[l], vtx]);
                    o.op(op::LOAD, &[ty[l], val, p]);
                }
                o.op(op::STORE, &[outv[l], val]);
            }
        }
        o.copy(m.words(x));
    }
    o[3] = new_id();
    Ok(Some(Linked { module: o, copied, nulled }))
}
