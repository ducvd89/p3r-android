//! The other direction of `img_retype`. Without a format for a surface access the translator types it as
//! an integer image: a raw access as R32 / R32G32 / R32G32B32A32 Uint by its size, a formatted one whose
//! handle the shader facts do not answer as R32G32B32A32Uint. Bound to a float texture, both read
//! garbage through an integer view: a raw 64-bit access wants the texel's bits as two words, a formatted
//! one the texel converted to 32-bit floats. So the integer storage images at set 0 bindings `base + n`
//! (n in `fmask`) become float images of unknown format, viewed in the texture's own format, and each
//! read hands the shader the bits the console does: the texel's halves packed (PackHalf2x16) when the
//! texture is RGBA16F (`h4mask`) and the image R32G32, or RG16F (`h2mask`) and R32; otherwise the floats,
//! bit-cast. Writes go the other way. Non-arrayed single-sample storage images only; an atomic, a copy
//! into memory, a call argument or a narrower write refuses the module.

use std::ffi::c_char;

use super::spv::{Emit, Module, Rewrite, dec, header, hex, is_naming, op, refuse, sc};
use super::{answer, words};

const MAX_TYPES: usize = 16;
const MAX_VARS: usize = 16;
const CAP_READ_WITHOUT_FORMAT: u32 = 55;
const CAP_WRITE_WITHOUT_FORMAT: u32 = 56;
const PACK_HALF_2X16: u32 = 58;
const UNPACK_HALF_2X16: u32 = 62;
const FMT_UNKNOWN: u32 = 0;
const FMT_R32I: u32 = 24;
const FMT_RG32I: u32 = 25;
const FMT_R32UI: u32 = 33;
const FMT_RG32UI: u32 = 35;

pub fn floatize(w: &[u32], base: u32, fmask: u64, h4mask: u64, h2mask: u64) -> Rewrite {
    let m = Module::open(w)?;
    if fmask == 0 {
        refuse!("no image");
    }
    let r = run(&m, base, fmask, h4mask, h2mask);
    m.done(r)
}

struct Image {
    id: u32,
    f: [u32; 7], // sampled type, dim, depth, arrayed, ms, sampled, format
}

#[derive(Clone, Copy)]
struct Var {
    id: u32,
    image: usize,
    halves: u32, // 2: two words of an RGBA16F texel; 1: one word of an RG16F one
}

fn run(m: &Module, base: u32, fmask: u64, h4mask: u64, h2mask: u64) -> Rewrite {
    let bound = m.bound();
    let mut bind = m.ids(u32::MAX)?;
    let mut set = m.ids(u32::MAX)?;
    let mut ptee = m.ids(0u32)?;
    let mut rt = m.ids(0u32)?;
    // 1 + the index in `vars` of a retyped variable, or of the image a loaded or copied id is
    let mut mode = m.ids(0u32)?;
    let mut lanes = m.ids(0u32)?; // of a vector type
    let mut img: Vec<Image> = Vec::new();
    let (mut t_f32, mut t_u32, mut t_i32, mut glsl) = (0, 0, 0, 0);
    let mut t_fv = [0u32; 5];
    let mut t_uv = [0u32; 5];
    let (mut cap_r, mut cap_w) = (false, false);
    let mut first_fn = m.nw();
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        match x.op {
            op::CAPABILITY if x.len == 2 => {
                cap_r |= a(1) == CAP_READ_WITHOUT_FORMAT;
                cap_w |= a(1) == CAP_WRITE_WITHOUT_FORMAT;
            }
            op::EXT_INST_IMPORT if x.len >= 6 && m.text_is(x.i + 2, b"GLSL.std.450\0") => glsl = a(1),
            op::DECORATE if x.len >= 4 && a(1) < bound => {
                if a(2) == dec::BINDING {
                    bind.set(a(1), a(3));
                } else if a(2) == dec::DESCRIPTOR_SET {
                    set.set(a(1), a(3));
                }
            }
            op::TYPE_FLOAT if x.len >= 3 && a(2) == 32 => t_f32 = a(1),
            op::TYPE_INT if x.len >= 4 && a(2) == 32 => {
                if a(3) != 0 {
                    t_i32 = a(1)
                } else {
                    t_u32 = a(1)
                }
            }
            op::TYPE_VECTOR if x.len >= 4 && (2..=4).contains(&a(3)) && a(1) < bound => {
                if a(2) == t_f32 && t_f32 != 0 {
                    t_fv[a(3) as usize] = a(1);
                }
                if a(2) == t_u32 && t_u32 != 0 {
                    t_uv[a(3) as usize] = a(1);
                }
                lanes.set(a(1), a(3));
            }
            op::TYPE_IMAGE if x.len >= 9 && a(1) < bound => {
                if img.len() == MAX_TYPES {
                    refuse!("more than {MAX_TYPES} image types");
                }
                img.push(Image { id: a(1), f: std::array::from_fn(|k| a(2 + k)) });
            }
            op::TYPE_POINTER if x.len >= 4 && a(2) == sc::UNIFORM_CONSTANT && a(1) < bound => ptee.set(a(1), a(3)),
            op::FUNCTION if first_fn == m.nw() => first_fn = x.i,
            _ => {}
        }
        if x.i >= first_fn
            && x.len >= 3
            && a(1) < bound
            && a(2) < bound
            && !matches!(x.op, op::STORE | op::IMAGE_WRITE | op::NAME | op::FUNCTION | op::DECORATE)
        {
            rt.set(a(2), a(1));
        }
    }
    if t_f32 == 0 || t_u32 == 0 {
        refuse!("no 32-bit float or uint type");
    }
    t_fv[1] = t_f32;
    t_uv[1] = t_u32;
    let mut vars: Vec<Var> = Vec::new();
    let mut found = 0u64;
    let mut need_glsl = false;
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
        if set.get(id) != 0 || b < base || b - base >= 64 || fmask >> (b - base) & 1 == 0 {
            continue;
        }
        let pt = ptee.get(a(1));
        let Some(k) = img.iter().position(|i| i.id == pt) else {
            refuse!("binding {b} is not an image");
        };
        let f = &img[k].f;
        if (f[0] != t_u32 && (f[0] != t_i32 || t_i32 == 0)) || f[3] != 0 || f[4] != 0 || f[5] != 2 {
            refuse!("binding {b} is not a non-arrayed integer storage image");
        }
        if vars.len() == MAX_VARS {
            refuse!("too many images");
        }
        let n = b - base;
        let halves = if h4mask >> n & 1 != 0 && (f[6] == FMT_RG32UI || f[6] == FMT_RG32I) {
            2
        } else if h2mask >> n & 1 != 0 && (f[6] == FMT_R32UI || f[6] == FMT_R32I) {
            1
        } else {
            0
        };
        need_glsl |= halves != 0;
        vars.push(Var { id, image: k, halves });
        mode.set(id, vars.len() as u32);
        found |= 1 << n;
    }
    if found != fmask {
        refuse!("bindings {} are not image variables", hex(fmask & !found));
    }
    if need_glsl && glsl == 0 {
        refuse!("no GLSL.std.450 import for the half packing");
    }
    // the float vec2 / vec4 and uint vec2 the module lacks, a float twin (unknown format) of each image
    // type taken, a pointer to it
    let mut nb = bound;
    let mut new_id = || {
        nb += 1;
        nb - 1
    };
    let mut mk_fv = [0u32; 5];
    for n in [2, 4] {
        if t_fv[n] == 0 {
            mk_fv[n] = new_id();
            t_fv[n] = mk_fv[n];
        }
    }
    let mut mk_uv2 = 0;
    if t_uv[2] == 0 {
        mk_uv2 = new_id();
        t_uv[2] = mk_uv2;
    }
    let (mut twin, mut mk_twin) = ([0u32; MAX_TYPES], [0u32; MAX_TYPES]);
    let (mut ptr, mut mk_ptr) = ([0u32; MAX_TYPES], [0u32; MAX_TYPES]);
    for v in &vars {
        let k = v.image;
        if twin[k] != 0 {
            continue;
        }
        for j in &img {
            if j.f[0] == t_f32 && j.f[1..6] == img[k].f[1..6] && j.f[6] == FMT_UNKNOWN {
                twin[k] = j.id;
            }
        }
        // two integer image types that differ only in their format share one new twin and its pointer:
        // a second identical type would be invalid SPIR-V
        for j in 0..img.len() {
            if twin[k] != 0 {
                break;
            }
            if j != k && mk_twin[j] != 0 && img[j].f[1..6] == img[k].f[1..6] {
                twin[k] = twin[j];
                ptr[k] = ptr[j];
            }
        }
        if twin[k] == 0 {
            mk_twin[k] = new_id();
            twin[k] = mk_twin[k];
        }
        if ptr[k] == 0 && twin[k] < bound {
            ptr[k] = (1..bound).find(|&p| ptee.get(p) == twin[k]).unwrap_or(0);
        }
        if ptr[k] == 0 {
            mk_ptr[k] = new_id();
            ptr[k] = mk_ptr[k];
        }
    }
    let mut o = header(m);
    if !cap_r {
        o.op(op::CAPABILITY, &[CAP_READ_WITHOUT_FORMAT]);
    }
    if !cap_w {
        o.op(op::CAPABILITY, &[CAP_WRITE_WITHOUT_FORMAT]);
    }
    let mut id = new_id;
    for x in m.insts(5) {
        let x = x?;
        let a = |k| m.at(x.i + k);
        if x.i == first_fn {
            for n in [2, 4] {
                if mk_fv[n] != 0 {
                    o.op(op::TYPE_VECTOR, &[mk_fv[n], t_f32, n as u32]);
                }
            }
            if mk_uv2 != 0 {
                o.op(op::TYPE_VECTOR, &[mk_uv2, t_u32, 2]);
            }
            for (k, image) in img.iter().enumerate() {
                if mk_twin[k] != 0 {
                    let f = image.f;
                    o.op(op::TYPE_IMAGE, &[mk_twin[k], t_f32, f[1], f[2], f[3], f[4], f[5], FMT_UNKNOWN]);
                }
                if mk_ptr[k] != 0 {
                    o.op(op::TYPE_POINTER, &[mk_ptr[k], sc::UNIFORM_CONSTANT, twin[k]]);
                }
            }
            for v in &vars {
                o.op(op::VARIABLE, &[ptr[v.image], v.id, sc::UNIFORM_CONSTANT]);
            }
        }
        if x.op == op::VARIABLE && x.len >= 4 && mode.peek(a(2)) != 0 && x.i < first_fn {
            continue; // declared again above
        }
        // the image, or a copy of it
        if (x.op == op::LOAD || x.op == op::COPY_OBJECT) && x.len == 4 && mode.peek(a(3)) != 0 && a(2) < bound {
            let v = mode.get(a(3));
            mode.set(a(2), v);
            let at = o.copy(m.words(x));
            o[at + 1] = twin[vars[(v - 1) as usize].image];
            continue;
        }
        if x.op == op::IMAGE_READ && x.len >= 5 && mode.peek(a(3)) != 0 && x.i >= first_fn {
            let v = vars[(mode.get(a(3)) - 1) as usize];
            let (ty, r) = (a(1), a(2));
            let n = match lanes.peek(ty) {
                0 if ty < bound && (ty == t_u32 || (ty == t_i32 && t_i32 != 0)) => 1,
                n => n as usize,
            };
            if n == 0 || t_uv[n] == 0 {
                refuse!("a read of image binding {} into type {ty}", bind.get(v.id));
            }
            let tmp = id();
            let at = o.copy(m.words(x));
            o[at + 1] = t_fv[4];
            o[at + 2] = tmp;
            let bits;
            if v.halves != 0 {
                // the texel's halves packed into its words
                let (pair, lo) = (id(), id());
                let mut hi = lo;
                o.op(op::VECTOR_SHUFFLE, &[t_fv[2], pair, tmp, tmp, 0, 1]);
                o.op(op::EXT_INST, &[t_u32, lo, glsl, PACK_HALF_2X16, pair]);
                if v.halves == 2 {
                    let pair = id();
                    hi = id();
                    o.op(op::VECTOR_SHUFFLE, &[t_fv[2], pair, tmp, tmp, 2, 3]);
                    o.op(op::EXT_INST, &[t_u32, hi, glsl, PACK_HALF_2X16, pair]);
                }
                if n == 1 {
                    bits = lo;
                } else {
                    bits = id();
                    // lanes past the texel's words: repeated
                    let all = [t_uv[n], bits, lo, hi, lo, hi];
                    o.op(op::COMPOSITE_CONSTRUCT, &all[..2 + n]);
                }
            } else if n == 4 {
                bits = id();
                o.op(op::BITCAST, &[t_uv[4], bits, tmp]);
            } else {
                // fewer lanes: the first n floats
                let part = id();
                bits = id();
                if n == 1 {
                    o.op(op::COMPOSITE_EXTRACT, &[t_f32, part, tmp, 0]);
                } else {
                    if t_fv[n] == 0 {
                        refuse!("no float vector of {n}");
                    }
                    let all = [t_fv[n], part, tmp, tmp, 0, 1, 2, 3];
                    o.op(op::VECTOR_SHUFFLE, &all[..4 + n]);
                }
                o.op(op::BITCAST, &[t_uv[n], bits, part]);
            }
            // an int vector: bit-cast
            o.op(if ty == t_uv[n] { op::COPY_OBJECT } else { op::BITCAST }, &[ty, r, bits]);
            continue;
        }
        if x.op == op::IMAGE_WRITE && x.len >= 4 && mode.peek(a(1)) != 0 && x.i >= first_fn {
            let v = vars[(mode.get(a(1)) - 1) as usize];
            let texel = a(3);
            let ty = rt.peek(texel);
            let n = if ty != 0 && ty < bound { lanes.get(ty).max(1) as usize } else { 0 };
            let fv = id();
            if v.halves == 2 && n >= 2 && t_uv[n] != 0 {
                // two words: four halves
                let (u, lo, hi, first, second) = (id(), id(), id(), id(), id());
                o.op(op::BITCAST, &[t_uv[n], u, texel]);
                o.op(op::COMPOSITE_EXTRACT, &[t_u32, lo, u, 0]);
                o.op(op::COMPOSITE_EXTRACT, &[t_u32, hi, u, 1]);
                o.op(op::EXT_INST, &[t_fv[2], first, glsl, UNPACK_HALF_2X16, lo]);
                o.op(op::EXT_INST, &[t_fv[2], second, glsl, UNPACK_HALF_2X16, hi]);
                o.op(op::VECTOR_SHUFFLE, &[t_fv[4], fv, first, second, 0, 1, 2, 3]);
            } else if v.halves == 0 && n == 4 {
                o.op(op::BITCAST, &[t_fv[4], fv, texel]);
            } else {
                refuse!("a write of {n} lanes into image binding {}", bind.get(v.id));
            }
            let at = o.copy(m.words(x));
            o[at + 3] = fv;
            continue;
        }
        // the image operand only: a query's result is an integer
        let query = matches!(x.op, op::IMAGE_QUERY_SIZE | op::IMAGE_QUERY_SIZE_LOD);
        if !query && !is_naming(x.op) && x.i >= first_fn {
            for k in 1..x.len {
                if !(x.op == op::EXT_INST && k == 4) && mode.peek(a(k)) != 0 {
                    refuse!("opcode {} uses a retyped image (id {})", x.op, a(k));
                }
            }
        }
        o.copy(m.words(x));
    }
    o[3] = id();
    Ok(Some(o))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_spv_img_floatize(
    w: *const u32,
    nw: usize,
    base: u32,
    fmask: u64,
    h4mask: u64,
    h2mask: u64,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    answer(floatize(words(w, nw), base, fmask, h4mask, h2mask), out_nw, err, errn)
}
