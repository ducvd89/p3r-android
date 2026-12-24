//! Image offsets Vulkan does not allow to be computed, folded into the coordinates.

use super::caps::{CAP_IMAGE_QUERY, ensure_glsl};
use super::module::*;
use std::collections::HashMap;

/// Bias, Lod, Grad, ConstOffset, Offset, ConstOffsets, Sample, MinLod
const OPERAND_WORDS: [(u32, usize); 8] = [(1, 1), (2, 1), (4, 2), (8, 1), (16, 1), (32, 1), (64, 1), (128, 1)];

/// result id → its result type
fn result_types(m: &Module) -> HashMap<u32, u32> {
    m.ins.iter().filter(|x| x.len() >= 3 && m.types.contains(x[1])).map(|x| (x[2], x[1])).collect()
}

fn word(x: &[u32], i: usize) -> Result<u32> {
    x.get(i).copied().ok_or_else(|| "image instruction too short".into())
}

/// The mask's operands after the mask, without Offset.
fn keep_operands(x: &[u32], mask: u32, mut cur: usize) -> Vec<u32> {
    let mut out = Vec::new();
    for (bit, n) in OPERAND_WORDS {
        if mask & bit != 0 {
            if bit != 0x10 {
                out.extend_from_slice(x.get(cur..(cur + n).min(x.len())).unwrap_or(&[]));
            }
            cur += n;
        }
    }
    out
}

/// Offset on OpImageFetch becomes an addition to the coordinate. Then the sample offsets.
pub fn lower_image_offsets(m: &mut Module) -> Result<bool> {
    let mut changed = false;
    if m.ins.iter().any(|x| op(x) == OP_IMAGE_FETCH && x.len() >= 6 && x[5] & 0x10 != 0) {
        let type_of = result_types(m);
        let old = std::mem::take(&mut m.ins);
        let mut out = Vec::with_capacity(old.len() + 8);
        for x in old {
            if op(&x) == OP_IMAGE_FETCH && x.len() >= 6 && x[5] & 0x10 != 0 {
                let mask = x[5];
                let mut off = 6;
                for (bit, n) in &OPERAND_WORDS[..4] {
                    if mask & bit != 0 {
                        off += n;
                    }
                }
                let offset = word(&x, off)?;
                let coord = x[4];
                let ct = *type_of.get(&coord).or_else(|| type_of.get(&offset)).ok_or("untyped coordinate")?;
                let new_coord = m.new_id();
                out.push(vec![head(OP_IADD, 5), ct, new_coord, coord, offset]);
                let mut y = x[..4].to_vec();
                y.push(new_coord);
                if mask & !0x10 != 0 {
                    y.push(mask & !0x10);
                    y.extend(keep_operands(&x, mask, 6));
                }
                y[0] = head(OP_IMAGE_FETCH, y.len());
                out.push(y);
                changed = true;
                continue;
            }
            out.push(x);
        }
        m.ins = out;
        m.index();
    }
    Ok(lower_sample_offsets(m)? || changed)
}

/// The index of the image operands mask of the sample instructions.
fn mask_index(o: u32) -> Option<usize> {
    match o {
        87 | 88 => Some(5),
        89 | 90 => Some(6),
        _ => None,
    }
}

fn has_offset(x: &[u32]) -> bool {
    mask_index(op(x)).is_some_and(|mi| x.len() > mi && x[mi] & 0x10 != 0)
}

struct Emit<'a> {
    m: &'a mut Module,
    pre: Vec<Inst>,
}

impl Emit<'_> {
    fn em(&mut self, o: u32, ty: u32, operands: &[u32]) -> u32 {
        let r = self.m.new_id();
        let mut x = vec![head(o, 3 + operands.len()), ty, r];
        x.extend_from_slice(operands);
        self.pre.push(x);
        r
    }
}

/// A non-constant Offset on a sample moved into the coordinates: coord += offset / size of the level sampled.
pub fn lower_sample_offsets(m: &mut Module) -> Result<bool> {
    if !m.ins.iter().any(|x| has_offset(x)) {
        return Ok(false);
    }
    let glsl = ensure_glsl(m)?;
    if !m.caps.contains(&CAP_IMAGE_QUERY) {
        m.insert_capability(CAP_IMAGE_QUERY)?;
        m.caps.push(CAP_IMAGE_QUERY);
    }
    let f32t = m.add_type(OP_TYPE_FLOAT, &[32])?;
    let i32t = m.add_type(OP_TYPE_INT, &[32, 1])?;
    let v2f = m.add_type(OP_TYPE_VECTOR, &[f32t, 2])?;
    let mut ivec = [0, i32t, 0, 0, 0];
    for q in 2..5 {
        ivec[q] = m.add_type(OP_TYPE_VECTOR, &[i32t, q as u32])?;
    }
    let c0 = m.add_const(i32t, 0)?;
    let c1 = m.add_const(i32t, 1)?;
    let type_of = result_types(m);
    let typed = |id: u32| type_of.get(&id).copied().ok_or_else(|| String::from("untyped sample operand"));
    let old = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old.len() + 32);
    let mut lowered = false;
    let mut e = Emit { m, pre: Vec::new() };
    for x in old {
        if !has_offset(&x) {
            out.push(x);
            continue;
        }
        let o = op(&x);
        let mi = mask_index(o).ok_or("not a sample")?;
        let mask = x[mi];
        let (si, coord) = (x[3], x[4]);
        let img_t = e.m.type_word(typed(si)?, 2)?;
        let dim = e.m.type_word(img_t, 3)?;
        let arrayed = e.m.type_word(img_t, 5)? as usize;
        let n = match dim {
            0..=2 => dim as usize + 1,
            _ => {
                out.push(x);
                continue;
            }
        };
        let mut pos = HashMap::new();
        let mut cur = mi + 1;
        for (bit, cnt) in OPERAND_WORDS {
            if mask & bit != 0 {
                pos.insert(bit, cur);
                cur += cnt;
            }
        }
        let at = |bit: u32| word(&x, pos[&bit]);
        let img = e.em(100, img_t, &[si]);
        let lv = if pos.contains_key(&2) {
            Some(at(2)?)
        } else if pos.contains_key(&4) {
            None
        } else {
            let q = e.em(105, v2f, &[si, coord]);
            let mut lv = e.em(OP_COMPOSITE_EXTRACT, f32t, &[q, 0]);
            if pos.contains_key(&1) {
                lv = e.em(OP_FADD, f32t, &[lv, at(1)?]);
            }
            Some(lv)
        };
        let level = match lv {
            None => c0,
            Some(lv) => {
                let levels = e.em(106, i32t, &[img]);
                let top = e.em(130, i32t, &[levels, c1]);
                let round = e.em(OP_EXT_INST, f32t, &[glsl, 1, lv]);
                let l = e.em(110, i32t, &[round]);
                e.em(OP_EXT_INST, i32t, &[glsl, 45, l, c0, top])
            }
        };
        let nq = n + arrayed;
        let size_t = *ivec.get(nq).filter(|_| nq >= 1).ok_or("size query too wide")?;
        let size = e.em(103, size_t, &[img, level]);
        let off = at(0x10)?;
        let ct = typed(coord)?;
        let nc = if e.m.type_op(ct) == OP_TYPE_VECTOR { e.m.type_word(ct, 3)? } else { 1 };
        if nc > 4 || (nc.max(1) as usize) < n {
            return Err("sample coordinate of the wrong width".into());
        }
        let mut comps: Vec<u32> =
            if nc > 1 { (0..nc).map(|c| e.em(OP_COMPOSITE_EXTRACT, f32t, &[coord, c])).collect() } else { vec![coord] };
        for c in 0..n {
            let sc = if nq == 1 { size } else { e.em(OP_COMPOSITE_EXTRACT, i32t, &[size, c as u32]) };
            let oc = if n == 1 { off } else { e.em(OP_COMPOSITE_EXTRACT, i32t, &[off, c as u32]) };
            let fo = e.em(111, f32t, &[oc]);
            let fs = e.em(111, f32t, &[sc]);
            let q = e.em(136, f32t, &[fo, fs]);
            comps[c] = e.em(OP_FADD, f32t, &[comps[c], q]);
        }
        let nco = if nc == 1 { comps[0] } else { e.em(OP_COMPOSITE_CONSTRUCT, ct, &comps) };
        let nm = mask & !0x10;
        let mut y = x[..4].to_vec();
        y.push(nco);
        y.extend_from_slice(&x[5..mi]);
        if nm != 0 {
            y.push(nm);
            y.extend(keep_operands(&x, mask, mi + 1));
        }
        y[0] = head(o, y.len());
        out.append(&mut e.pre);
        out.push(y);
        lowered = true;
    }
    m.ins = out;
    if lowered {
        m.index();
    }
    Ok(lowered)
}
