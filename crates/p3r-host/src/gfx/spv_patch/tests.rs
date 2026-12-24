use super::spv::{MAGIC, builtin, dec, head, op, sc};
use super::*;

/// A module of `bound` ids from (opcode, operands).
fn module(bound: u32, insts: &[(u32, &[u32])]) -> Vec<u32> {
    let mut w = vec![MAGIC, 0x10300, 0, bound, 0];
    for (o, a) in insts {
        w.push(head(*o, a.len() + 1));
        w.extend_from_slice(a);
    }
    w
}

/// The first instruction of opcode `o`, its operands.
fn find(w: &[u32], o: u32) -> Option<&[u32]> {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if w[i] & 0xffff == o {
            return Some(&w[i + 1..i + len]);
        }
        i += len;
    }
    None
}

// ids of `VERTEX`: 1 main, 2 float, 3 vec4, 4 input pointer, 5 the input, 6 void, 7 fn type, 8 label, 9 load
fn vertex() -> Vec<u32> {
    module(10, &[
        (op::ENTRY_POINT, &[0, 1, 0x6e69616d, 0, 5]),
        (op::DECORATE, &[5, dec::LOCATION, 2]),
        (op::TYPE_FLOAT, &[2, 32]),
        (op::TYPE_VECTOR, &[3, 2, 4]),
        (op::TYPE_POINTER, &[4, sc::INPUT, 3]),
        (op::VARIABLE, &[4, 5, sc::INPUT]),
        (op::TYPE_VOID, &[6]),
        (op::FUNCTION, &[6, 1, 0, 7]),
        (op::LABEL, &[8]),
        (op::LOAD, &[3, 9, 5]),
        (op::RETURN, &[]),
        (op::FUNCTION_END, &[]),
    ])
}

#[test]
fn an_integer_input_is_loaded_as_integers_and_bit_cast_back() {
    let out = vin_retype::vin_retype(&vertex(), 1 << 2, 0).unwrap().unwrap();
    // the load has a new result of the new vector type, the old id is the bit-cast
    let load = find(&out, op::LOAD).unwrap();
    let cast = find(&out, op::BITCAST).unwrap();
    assert_eq!(cast, &[3, 9, load[1]]);
    assert_ne!(load[0], 3);
    // converted instead with the bit 16 above
    let out = vin_retype::vin_retype(&vertex(), 0, 1 << 2 | 1 << 18).unwrap().unwrap();
    assert!(find(&out, op::CONVERT_S_TO_F).is_some() && find(&out, op::BITCAST).is_none());
    assert_eq!(vin_retype::vin_retype(&vertex(), 1, 0).unwrap_err(), "inputs 0x1 are not vec4 float Input variables");
    assert_eq!(vin_retype::vin_retype(&vertex(), 4, 4).unwrap_err(), "no input, or an input both uint and int");
}

#[test]
fn any_words_are_refused_not_read_past() {
    let w = vertex();
    for n in 0..w.len() {
        let cut = &w[..n];
        let _ = vin_retype::vin_retype(cut, 4, 0);
        let _ = fout::retype(cut, 1, 0);
        let _ = subgroup::single(cut);
        let _ = gs_fill::fill(cut);
        let _ = precise_depth::precise_depth(cut);
        let _ = quad_shfl::quad_shfl(cut);
        let _ = img_retype::retype(cut, 0, 1, 0);
        let _ = img_floatize::floatize(cut, 0, 1, 0, 0);
    }
    assert_eq!(vin_retype::vin_retype(&w[..4], 4, 0).unwrap_err(), "not SPIR-V");
    let mut zero = w.clone();
    zero[5] = 0;
    assert_eq!(vin_retype::vin_retype(&zero, 4, 0).unwrap_err(), "bad instruction at word 5");
    // an id past the bound marks the module
    let mut bound = w.clone();
    bound[3] = 2;
    assert!(vin_retype::vin_retype(&bound, 4, 0).is_err());
}

#[test]
fn a_pool_read_marks_its_slot_with_a_device_scope_or() {
    // 1 main, 2 uint, 3 image, 4 array, 5 array pointer, 6 the pool, 7 element pointer, 8 index, 9 void, 10 fn type, 11 label, 12 chain
    let w = module(13, &[
        (op::ENTRY_POINT, &[4, 1, 0x6e69616d, 0]),
        (op::DECORATE, &[6, dec::DESCRIPTOR_SET, 1]),
        (op::DECORATE, &[6, dec::BINDING, 0]),
        (op::TYPE_INT, &[2, 32, 0]),
        (op::TYPE_POINTER, &[5, sc::UNIFORM_CONSTANT, 4]),
        (op::VARIABLE, &[5, 6, sc::UNIFORM_CONSTANT]),
        (op::CONSTANT, &[2, 8, 7]),
        (op::TYPE_VOID, &[9]),
        (op::FUNCTION, &[9, 1, 0, 10]),
        (op::LABEL, &[11]),
        (op::ACCESS_CHAIN, &[7, 12, 6, 8]),
        (op::RETURN, &[]),
        (op::FUNCTION_END, &[]),
    ]);
    let f = pool_fb::pool_fb(&w, 1, 0, 2, 0, 2, 1).unwrap().unwrap();
    let out = f.module;
    assert_eq!((f.sites, f.early), (1, 1));
    let or = find(&out, op::ATOMIC_OR).unwrap();
    // the scope and semantics operands are ids of the constants 1 and 0
    let constant = |v: u32| {
        let mut i = 5;
        loop {
            if out[i] == head(op::CONSTANT, 4) && out[i + 3] == v {
                return out[i + 2];
            }
            i += (out[i] >> 16) as usize;
        }
    };
    assert_eq!((or[3], or[4]), (constant(1), constant(0)));
    // no pool at that binding: nothing to do, no error
    assert!(pool_fb::pool_fb(&w, 1, 5, 2, 0, 0, 1).unwrap().is_none());
}

#[test]
fn a_subgroup_of_one() {
    let w = module(9, &[
        (op::CAPABILITY, &[61]),
        (op::TYPE_BOOL, &[2]),
        (op::TYPE_INT, &[3, 32, 0]),
        (op::TYPE_VOID, &[4]),
        (op::FUNCTION, &[4, 1, 0, 5]),
        (op::LABEL, &[6]),
        (op::GROUP_ELECT, &[2, 7, 8]),
        (op::RETURN, &[]),
        (op::FUNCTION_END, &[]),
    ]);
    let (out, changed) = subgroup::single(&w);
    let out = out.unwrap().unwrap();
    assert!(changed && find(&out, op::CAPABILITY).is_none() && find(&out, op::GROUP_ELECT).is_none());
    assert_eq!(find(&out, op::COPY_OBJECT).unwrap()[1], 7);
    assert!(!subgroup::rows(&w));
    let rows = module(3, &[(op::DECORATE, &[2, dec::BUILT_IN, 40])]);
    assert!(subgroup::rows(&rows));
    assert_eq!(subgroup::single(&vertex()).0, Ok(None));
}

#[test]
fn arithmetic_feeding_the_depth_is_not_contracted() {
    // 1 depth, 2 float, 3 a, 4 b, 5 their product, 6 an unrelated sum
    let w = module(10, &[
        (op::DECORATE, &[1, dec::BUILT_IN, builtin::FRAG_DEPTH]),
        (op::FUNCTION, &[7, 8, 0, 9]),
        (op::F_MUL, &[2, 5, 3, 4]),
        (op::F_ADD, &[2, 6, 3, 4]),
        (op::STORE, &[1, 5]),
    ]);
    let out = precise_depth::precise_depth(&w).unwrap();
    assert_eq!(out.len(), w.len() + 3);
    assert_eq!(&out[5..8], &[head(op::DECORATE, 3), 5, dec::NO_CONTRACTION]);
    assert_eq!(precise_depth::precise_depth(&vertex()), None);
}

#[test]
fn a_refusal_names_its_reason() {
    assert_eq!(vin_retype::vin_retype(&[0u32; 5], 1, 0).unwrap_err(), "not SPIR-V");
}
