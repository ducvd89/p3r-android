//! Images and textures the translator types as float, bound to textures of an integer format. On the
//! console the bound format decides how a register's bits are read and written; Vulkan leaves another
//! class than the view's undefined, and a float view of the same size converts. So the image variables
//! at set 0 bindings `base + n` (n in `umask` / `smask`) become images of uint / int sampled type, each
//! read, fetch, sample or gather is bit-cast back to the float vector the body expects and each texel
//! written is the bit-cast of its float vector. Taken: non-arrayed bindings of an unknown-format float
//! storage image, a float sampled image or a combined float image and sampler (not a depth image); any
//! other use of them refuses the module.

use super::spv::{Emit, Module, Rewrite, dec, header, hex, is_naming, op, refuse, sc};

const INT: u32 = 3; // 1: uint, 2: int
const VARIABLE: u32 = 16; // a retyped variable, else a loaded image
const COMBINED: u32 = 32; // a sampled image
const MAX_TYPES: usize = 16;
const MAX_VARS: usize = 64;

/// A read whose result is the texel vector (operand 3 the image or sampled image).
fn is_texel_read(o: u32) -> bool {
    matches!(
        o,
        op::IMAGE_SAMPLE_IMPLICIT_LOD
            | op::IMAGE_SAMPLE_EXPLICIT_LOD
            | op::IMAGE_SAMPLE_PROJ_IMPLICIT_LOD
            | op::IMAGE_SAMPLE_PROJ_EXPLICIT_LOD
            | op::IMAGE_FETCH
            | op::IMAGE_GATHER
            | op::IMAGE_READ
    )
}

pub fn retype(w: &[u32], base: u32, umask: u64, smask: u64) -> Rewrite {
    let m = Module::open(w)?;
    if (umask | smask) == 0 || umask & smask != 0 {
        refuse!("no image, or an image both uint and int");
    }
    let r = run(&m, base, umask, smask);
    m.done(r)
}

/// An `OpTypeImage`: its id and the words after it (sampled type, dim, depth, arrayed, ms, sampled, format).
struct Image {
    id: u32,
    f: [u32; 7],
}

fn run(m: &Module, base: u32, umask: u64, smask: u64) -> Rewrite {
    let bound = m.bound();
    let mut cls = m.ids(0u32)?;
    let mut bind = m.ids(u32::MAX)?;
    let mut set = m.ids(u32::MAX)?;
    let mut ty = m.ids(0u32)?; // components of a float scalar or vector type
    let mut rt = m.ids(0u32)?; // an id's result type
    let mut ptee = m.ids(0u32)?;
    let mut si_of = m.ids(0u32)?; // the image type of a sampled image type
    let mut limg = m.ids(0u32)?; // 1 + the index of a loaded image's type
    let mut img: Vec<Image> = Vec::new();
    let mut t_f32 = 0;
    let mut t_int = [0u32; 2];
    let mut t_ivec = [[0u32; 5]; 2];
    let mut first_fn = m.nw();
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::DECORATE if x.len >= 4 && a(1) < bound => {
                if a(2) == dec::BINDING {
                    bind.set(a(1), a(3));
                } else if a(2) == dec::DESCRIPTOR_SET {
                    set.set(a(1), a(3));
                }
            }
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
            op::TYPE_IMAGE if x.len >= 9 && a(1) < bound => {
                if img.len() == MAX_TYPES {
                    refuse!("more than {MAX_TYPES} image types");
                }
                img.push(Image { id: a(1), f: std::array::from_fn(|k| a(2 + k)) });
            }
            op::TYPE_SAMPLED_IMAGE if x.len >= 3 && a(1) < bound => si_of.set(a(1), a(2)),
            op::TYPE_POINTER if x.len >= 4 && a(2) == sc::UNIFORM_CONSTANT && a(1) < bound => ptee.set(a(1), a(3)),
            op::FUNCTION if first_fn == m.nw() => first_fn = x.i,
            _ => {}
        }
        if (x.i >= first_fn || matches!(x.op, op::CONSTANT | op::CONSTANT_COMPOSITE | op::CONSTANT_NULL | op::UNDEF))
            && x.len >= 3
            && a(1) < bound
            && a(2) < bound
            && !matches!(x.op, op::STORE | op::IMAGE_WRITE | op::DECORATE | op::NAME | op::FUNCTION)
        {
            rt.set(a(2), a(1));
        }
    }
    for c in 0..2 {
        t_ivec[c][1] = t_int[c];
    }
    // the variables to retype: (id, image type index)
    let both = umask | smask;
    let mut vars: Vec<(u32, usize)> = Vec::new();
    let mut found = 0u64;
    for x in m.insts(5) {
        let x = x?;
        if x.i >= first_fn {
            break;
        }
        let a = |k| m.at(x.i + k);
        if x.op != op::VARIABLE || x.len < 4 || a(3) != sc::UNIFORM_CONSTANT || a(2) >= bound || a(1) >= bound {
            continue;
        }
        let (id, b) = (a(2), bind.get(a(2)));
        if set.get(id) != 0 || b < base || b - base >= 64 || both >> (b - base) & 1 == 0 {
            continue;
        }
        let mut pt = ptee.get(a(1));
        let mut combined = false;
        if pt != 0 && si_of.peek(pt) != 0 {
            pt = si_of.peek(pt);
            combined = true;
        }
        let Some(k) = img.iter().position(|i| i.id == pt) else {
            refuse!("binding {b} is not an image (or an array of them)");
        };
        let f = &img[k].f;
        let storage = f[5] == 2 && f[6] == 0 && !combined;
        let sampled = f[5] == 1 && f[2] != 1;
        if f[0] != t_f32 || !(storage || sampled) {
            refuse!("binding {b} is not a float storage image of unknown format or a float texture");
        }
        if vars.len() == MAX_VARS {
            refuse!("too many images");
        }
        let c = u32::from(umask >> (b - base) & 1 == 0);
        cls.set(id, (c + 1) | VARIABLE | if combined { COMBINED } else { 0 });
        vars.push((id, k));
        found |= 1 << (b - base);
    }
    if found != both {
        refuse!("bindings {} are not image or texture variables", hex(both & !found));
    }
    // the integer types the module lacks, an integer twin of each image type taken (or the existing
    // one), its sampled image type (for a texture), and pointers to them
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let class = |v: u32| ((v & INT).wrapping_sub(1) & 1) as usize;
    let mut need = [false; 2];
    for &(id, _) in &vars {
        need[class(cls.get(id))] = true;
    }
    let mut mk_t = [[0u32; 5]; 2];
    for c in 0..2 {
        for n in 1..=4 {
            if need[c] && t_ivec[c][n] == 0 {
                mk_t[c][n] = new_id();
                t_ivec[c][n] = mk_t[c][n];
            }
        }
    }
    let zero = [[0u32; 2]; MAX_TYPES];
    let (mut twin, mut mk_twin) = (zero, zero);
    let (mut stwin, mut mk_stwin) = (zero, zero);
    // pointers to the twin [0] and to its sampled image [1]
    let (mut ptr, mut mk_ptr) = ([zero; 2], [zero; 2]);
    for &(id, k) in &vars {
        let v = cls.get(id);
        let c = class(v);
        let combined = usize::from(v & COMBINED != 0);
        if twin[k][c] == 0 {
            for j in &img {
                if j.f[0] == t_int[c] && t_int[c] != 0 && j.f[1..] == img[k].f[1..] {
                    twin[k][c] = j.id;
                }
            }
            if twin[k][c] == 0 {
                mk_twin[k][c] = new_id();
                twin[k][c] = mk_twin[k][c];
            }
            // a texture: its sampled image type (OpSampledImage of a separate one makes it too)
            if img[k].f[5] == 1 {
                if mk_twin[k][c] == 0
                    && let Some(s) = (0..bound).find(|&s| s != 0 && si_of.get(s) == twin[k][c])
                {
                    stwin[k][c] = s;
                }
                if stwin[k][c] == 0 {
                    mk_stwin[k][c] = new_id();
                    stwin[k][c] = mk_stwin[k][c];
                }
            }
        }
        let pointee = if combined != 0 { stwin[k][c] } else { twin[k][c] };
        if ptr[combined][k][c] != 0 {
            continue;
        }
        if pointee < bound
            && let Some(p) = (1..bound).find(|&p| ptee.get(p) == pointee)
        {
            ptr[combined][k][c] = p;
        }
        if ptr[combined][k][c] == 0 {
            mk_ptr[combined][k][c] = new_id();
            ptr[combined][k][c] = mk_ptr[combined][k][c];
        }
    }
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
            }
            for (k, image) in img.iter().enumerate() {
                for c in 0..2 {
                    if mk_twin[k][c] != 0 {
                        let f = image.f;
                        o.op(op::TYPE_IMAGE, &[mk_twin[k][c], t_ivec[c][1], f[1], f[2], f[3], f[4], f[5], f[6]]);
                    }
                    if mk_stwin[k][c] != 0 {
                        o.op(op::TYPE_SAMPLED_IMAGE, &[mk_stwin[k][c], twin[k][c]]);
                    }
                    if mk_ptr[0][k][c] != 0 {
                        o.op(op::TYPE_POINTER, &[mk_ptr[0][k][c], sc::UNIFORM_CONSTANT, twin[k][c]]);
                    }
                    if mk_ptr[1][k][c] != 0 {
                        o.op(op::TYPE_POINTER, &[mk_ptr[1][k][c], sc::UNIFORM_CONSTANT, stwin[k][c]]);
                    }
                }
            }
            for &(id, k) in &vars {
                let v = cls.get(id);
                o.op(op::VARIABLE, &[ptr[usize::from(v & COMBINED != 0)][k][class(v)], id, sc::UNIFORM_CONSTANT]);
            }
        }
        if x.op == op::VARIABLE && x.len >= 4 && cls.peek(a(2)) != 0 && x.i < first_fn {
            continue; // declared again above
        }
        if x.op == op::LOAD && x.len >= 4 && cls.peek(a(3)) & VARIABLE != 0 && a(2) < bound {
            let from = cls.get(a(3));
            let c = class(from);
            let Some(&(_, k)) = vars.iter().find(|&&(id, _)| id == a(3)) else {
                refuse!("a retyped variable not known (id {})", a(3));
            };
            cls.set(a(2), (c as u32 + 1) | (from & COMBINED));
            limg.set(a(2), k as u32 + 1);
            let at = o.copy(m.words(x));
            o[at + 1] = if from & COMBINED != 0 { stwin[k][c] } else { twin[k][c] };
            continue;
        }
        // a copy of a loaded image is the same image under another id: it takes the twin type too
        if x.op == op::COPY_OBJECT && x.len == 4 && cls.peek(a(3)) != 0 && cls.get(a(3)) & VARIABLE == 0 && limg.get(a(3)) != 0 && a(2) < bound {
            let from = cls.get(a(3));
            let c = class(from);
            let k = (limg.get(a(3)) - 1) as usize;
            cls.set(a(2), from);
            limg.set(a(2), limg.get(a(3)));
            let at = o.copy(m.words(x));
            o[at + 1] = if from & COMBINED != 0 { stwin[k][c] } else { twin[k][c] };
            continue;
        }
        // a texture and a sampler combined, or the image of a combined one
        if (x.op == op::SAMPLED_IMAGE || x.op == op::IMAGE) && x.len >= 4 && cls.peek(a(3)) != 0 && a(2) < bound {
            let x3 = a(3);
            let from = cls.get(x3);
            let c = class(from);
            let combine = x.op == op::SAMPLED_IMAGE;
            if limg.get(x3) == 0 || combine == (from & COMBINED != 0) {
                refuse!("opcode {} on a retyped image of the other kind (id {x3})", x.op);
            }
            let k = (limg.get(x3) - 1) as usize;
            if combine && stwin[k][c] == 0 {
                refuse!("a storage image combined with a sampler (id {x3})");
            }
            cls.set(a(2), (c as u32 + 1) | if combine { COMBINED } else { 0 });
            limg.set(a(2), k as u32 + 1);
            let at = o.copy(m.words(x));
            o[at + 1] = if combine { stwin[k][c] } else { twin[k][c] };
            continue;
        }
        if is_texel_read(x.op) && x.len >= 5 && cls.peek(a(3)) != 0 {
            let c = class(cls.get(a(3)));
            let (ft, r) = (a(1), a(2));
            let n = ty.peek(ft) as usize;
            let tmp = nb;
            nb = nb.wrapping_add(1);
            if n == 0 {
                refuse!("a read of a retyped image into a non-float type {ft}");
            }
            let at = o.copy(m.words(x));
            o[at + 1] = t_ivec[c][n];
            o[at + 2] = tmp;
            o.op(op::BITCAST, &[ft, r, tmp]);
            continue;
        }
        if x.op == op::IMAGE_WRITE && x.len >= 4 && cls.peek(a(1)) != 0 {
            let c = class(cls.get(a(1)));
            let texel = a(3);
            let n = ty.peek(rt.peek(texel)) as usize;
            let tmp = nb;
            nb = nb.wrapping_add(1);
            if n == 0 || rt.peek(texel) == 0 {
                refuse!("a write of a non-float texel (id {texel}) into a retyped image");
            }
            o.op(op::BITCAST, &[t_ivec[c][n], tmp, texel]);
            let at = o.copy(m.words(x));
            o[at + 3] = tmp;
            continue;
        }
        // the image operand only: a query's result is an integer, or the LOD
        let query = matches!(
            x.op,
            op::IMAGE_QUERY_SIZE | op::IMAGE_QUERY_SIZE_LOD | op::IMAGE_QUERY_LEVELS | op::IMAGE_QUERY_SAMPLES | op::IMAGE_QUERY_LOD
        );
        if !query && !is_naming(x.op) && x.i >= first_fn {
            for k in 1..x.len {
                if !(x.op == op::EXT_INST && k == 4) && cls.peek(a(k)) != 0 {
                    refuse!("opcode {} uses a retyped image (id {})", x.op, a(k));
                }
            }
        }
        o.copy(m.words(x));
    }
    o[3] = nb;
    Ok(Some(o))
}
