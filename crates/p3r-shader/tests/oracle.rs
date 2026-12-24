//! Rebuilds the C# translator's modules (`corpus/<key>/out.spv`) call by call and compares the words.
//! The modules are game content and stay outside the tree: set `P3R_ORACLE` to the oracle folder; skipped without it.

use std::collections::HashMap;

use p3r_shader::spv::{op::*, *};

type Ins<'a> = (u16, &'a [u32]);

/// (instruction, index of the word holding the result id)
fn result_at(opcode: u16) -> Option<usize> {
    match opcode {
        EXT_INST_IMPORT | LABEL => Some(0),
        TYPE_VOID..=TYPE_FUNCTION => Some(0),
        CONSTANT_TRUE..=CONSTANT_NULL
        | FUNCTION
        | FUNCTION_PARAMETER
        | FUNCTION_CALL
        | VARIABLE => Some(1),
        STORE
        | DECORATE
        | MEMBER_DECORATE
        | IMAGE_WRITE
        | EMIT_VERTEX
        | END_PRIMITIVE
        | CONTROL_BARRIER
        | MEMORY_BARRIER
        | LOOP_MERGE
        | SELECTION_MERGE
        | BRANCH
        | BRANCH_CONDITIONAL
        | KILL
        | RETURN
        | RETURN_VALUE
        | FUNCTION_END
        | BEGIN_INVOCATION_INTERLOCK_EXT
        | END_INVOCATION_INTERLOCK_EXT
        | NAME
        | MEMBER_NAME
        | EXTENSION
        | MEMORY_MODEL
        | ENTRY_POINT
        | EXECUTION_MODE
        | CAPABILITY => None,
        _ => Some(1),
    }
}

fn string(words: &[u32]) -> (String, usize) {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let n = bytes.iter().position(|&b| b == 0).unwrap();
    (String::from_utf8(bytes[..n].to_vec()).unwrap(), n / 4 + 1)
}

struct Replay<'a> {
    m: Module,
    ids: HashMap<u32, Id>,
    defs: HashMap<u32, Ins<'a>>,
}

impl<'a> Replay<'a> {
    /// The handle of an id; a label not yet placed is made here (a forward reference).
    fn h(&mut self, id: u32) -> Id {
        if let Some(&h) = self.ids.get(&id) {
            return h;
        }
        assert_eq!(self.defs[&id].0, LABEL, "use of id {id} before it exists");
        let h = self.m.label();
        self.ids.insert(id, h);
        h
    }

    fn hs(&mut self, ids: &[u32]) -> Vec<Id> {
        ids.iter().map(|&i| self.h(i)).collect()
    }

    fn declare_type(&mut self, opcode: u16, w: &[u32], unique: bool) -> Id {
        match opcode {
            TYPE_VOID => self.m.type_void(),
            TYPE_BOOL => self.m.type_bool(),
            TYPE_INT => self.m.type_int(w[1], w[2] != 0),
            TYPE_FLOAT => self.m.type_float(w[1]),
            TYPE_VECTOR => {
                let t = self.h(w[1]);
                self.m.type_vector(t, w[2])
            }
            TYPE_IMAGE => {
                assert_eq!(w.len(), 8);
                let t = self.h(w[1]);
                self.m.type_image(
                    t,
                    Dim(w[2]),
                    w[3] != 0,
                    w[4] != 0,
                    w[5] != 0,
                    w[6],
                    ImageFormat(w[7]),
                )
            }
            TYPE_SAMPLER => self.m.type_sampler(),
            TYPE_SAMPLED_IMAGE => {
                let t = self.h(w[1]);
                self.m.type_sampled_image(t)
            }
            TYPE_ARRAY => {
                let (e, l) = (self.h(w[1]), self.h(w[2]));
                if unique {
                    self.m.type_array_unique(e, l)
                } else {
                    self.m.type_array(e, l)
                }
            }
            TYPE_RUNTIME_ARRAY => {
                let t = self.h(w[1]);
                self.m.type_runtime_array(t)
            }
            TYPE_STRUCT => {
                let members = self.hs(&w[1..]);
                self.m.type_struct(unique, &members)
            }
            TYPE_POINTER => {
                let t = self.h(w[2]);
                self.m.type_pointer(StorageClass(w[1]), t)
            }
            TYPE_FUNCTION => {
                let r = self.h(w[1]);
                let p = self.hs(&w[2..]);
                self.m.type_function(r, &p)
            }
            _ => panic!("type opcode {opcode}"),
        }
    }

    /// `other` picks the second literal kind the C# may have used for the same words (int under a uint type, or back).
    fn declare_constant(&mut self, opcode: u16, w: &[u32], other: bool) -> Id {
        let t = self.h(w[0]);
        match opcode {
            CONSTANT_TRUE => self.m.constant_true(t),
            CONSTANT_FALSE => self.m.constant_false(t),
            CONSTANT_NULL => self.m.constant_null(t),
            CONSTANT_COMPOSITE => {
                let parts = self.hs(&w[2..]);
                self.m.constant_composite(t, &parts)
            }
            _ => {
                let ty = self.defs[&w[0]];
                let v = &w[2..];
                let wide = || v[0] as u64 | (v[1] as u64) << 32;
                let value = match (ty.0, ty.1[1]) {
                    (TYPE_FLOAT, 32) => Literal::F32(f32::from_bits(v[0])),
                    (TYPE_FLOAT, 64) => Literal::F64(f64::from_bits(wide())),
                    (TYPE_INT, 32) if (ty.1[2] != 0) != other => Literal::I32(v[0] as i32),
                    (TYPE_INT, 32) => Literal::U32(v[0]),
                    (TYPE_INT, 64) if (ty.1[2] != 0) != other => Literal::I64(wide() as i64),
                    (TYPE_INT, 64) => Literal::U64(wide()),
                    _ => panic!("constant of type {ty:?}"),
                };
                self.m.constant(t, value)
            }
        }
    }

    fn declaration(&mut self, id: u32) {
        let (opcode, w) = self.defs[&id];
        let h = if (TYPE_VOID..=TYPE_FUNCTION).contains(&opcode) {
            let mut h = self.declare_type(opcode, w, false);
            if self.ids.values().any(|&x| x == h) {
                h = self.declare_type(opcode, w, true);
            }
            // Asking again gives the newest one and takes no id.
            assert_eq!(self.declare_type(opcode, w, false), h);
            h
        } else {
            let mut h = self.declare_constant(opcode, w, false);
            let mut other = false;
            if self.ids.values().any(|&x| x == h) {
                other = true;
                h = self.declare_constant(opcode, w, true);
                assert!(
                    !self.ids.values().any(|&x| x == h),
                    "constant {id} deduplicated away"
                );
            }
            assert_eq!(self.declare_constant(opcode, w, other), h);
            h
        };
        self.ids.insert(id, h);
    }

    /// An instruction of a function body; returns its result.
    fn body(&mut self, opcode: u16, w: &[u32]) -> Option<Id> {
        let at = |r: &mut Self, i: usize| r.h(w[i]);
        macro_rules! a {
            ($($i:literal),*) => { ($(at(self, $i)),*) };
        }
        macro_rules! v {
            ($f:ident) => {{
                let t = a!(0);
                Some(self.m.$f(t))
            }};
            ($f:ident, $x:literal) => {{
                let (t, x) = a!(0, $x);
                Some(self.m.$f(t, x))
            }};
            ($f:ident, $x:literal, $y:literal) => {{
                let (t, x, y) = a!(0, $x, $y);
                Some(self.m.$f(t, x, y))
            }};
            ($f:ident, $x:literal, $y:literal, $z:literal) => {{
                let (t, x, y, z) = a!(0, $x, $y, $z);
                Some(self.m.$f(t, x, y, z))
            }};
            ($f:ident, $x:literal, $y:literal, $z:literal, $u:literal) => {{
                let (t, x, y, z, u) = a!(0, $x, $y, $z, $u);
                Some(self.m.$f(t, x, y, z, u))
            }};
            ($f:ident, $x:literal, $y:literal, $z:literal, $u:literal, $q:literal, $s:literal) => {{
                let (t, x, y, z, u) = a!(0, $x, $y, $z, $u);
                let (q, s) = a!($q, $s);
                Some(self.m.$f(t, x, y, z, u, q, s))
            }};
        }
        macro_rules! img {
            ($f:ident, $n:tt) => {{
                let t = a!(0);
                let args = self.hs(&w[2..2 + $n]);
                let mask = ImageOperands(w[2 + $n]);
                let ids = self.hs(&w[3 + $n..]);
                Some(img!(@call $n, self, $f, t, args, mask, ids))
            }};
            (@call 2, $s:ident, $f:ident, $t:ident, $a:ident, $m:ident, $i:ident) => { $s.m.$f($t, $a[0], $a[1], $m, &$i) };
            (@call 3, $s:ident, $f:ident, $t:ident, $a:ident, $m:ident, $i:ident) => { $s.m.$f($t, $a[0], $a[1], $a[2], $m, &$i) };
        }
        match opcode {
            FUNCTION_PARAMETER => v!(function_parameter),
            FUNCTION_CALL => {
                let (t, f) = a!(0, 2);
                let args = self.hs(&w[3..]);
                Some(self.m.function_call(t, f, &args))
            }
            ACCESS_CHAIN => {
                let (t, b) = a!(0, 2);
                let ix = self.hs(&w[3..]);
                Some(self.m.access_chain(t, b, &ix))
            }
            ARRAY_LENGTH => {
                let (t, s) = a!(0, 2);
                Some(self.m.array_length(t, s, w[3]))
            }
            LOAD => {
                let (t, p) = a!(0, 2);
                Some(match w[3..] {
                    [] => self.m.load(t, p),
                    [2, align] => self.m.load_aligned(t, p, align),
                    _ => panic!("load operands"),
                })
            }
            STORE => {
                let (p, o) = a!(0, 1);
                match w[2..] {
                    [] => self.m.store(p, o),
                    [2, align] => self.m.store_aligned(p, o, align),
                    _ => panic!("store operands"),
                }
                None
            }
            COMPOSITE_CONSTRUCT => {
                let t = a!(0);
                let p = self.hs(&w[2..]);
                Some(self.m.composite_construct(t, &p))
            }
            COMPOSITE_EXTRACT => {
                let (t, c) = a!(0, 2);
                Some(self.m.composite_extract(t, c, &w[3..]))
            }
            VECTOR_SHUFFLE => {
                let (t, x, y) = a!(0, 2, 3);
                Some(self.m.vector_shuffle(t, x, y, &w[4..]))
            }
            PHI => {
                let t = a!(0);
                let p = self.hs(&w[2..]);
                Some(self.m.phi(t, &p))
            }
            EXT_INST => self.glsl(w),
            IMAGE_SAMPLE_IMPLICIT_LOD => img!(image_sample_implicit_lod, 2),
            IMAGE_SAMPLE_EXPLICIT_LOD => img!(image_sample_explicit_lod, 2),
            IMAGE_SAMPLE_DREF_IMPLICIT_LOD => img!(image_sample_dref_implicit_lod, 3),
            IMAGE_SAMPLE_DREF_EXPLICIT_LOD => img!(image_sample_dref_explicit_lod, 3),
            IMAGE_FETCH => img!(image_fetch, 2),
            IMAGE_GATHER => img!(image_gather, 3),
            IMAGE_DREF_GATHER => img!(image_dref_gather, 3),
            IMAGE_READ => img!(image_read, 2),
            IMAGE_WRITE => {
                let (i, c, t) = a!(0, 1, 2);
                let ids = self.hs(&w[4..]);
                self.m.image_write(i, c, t, ImageOperands(w[3]), &ids);
                None
            }
            IMAGE_TEXEL_POINTER => v!(image_texel_pointer, 2, 3, 4),
            SAMPLED_IMAGE => v!(sampled_image, 2, 3),
            IMAGE => v!(image, 2),
            IMAGE_QUERY_SIZE_LOD => v!(image_query_size_lod, 2, 3),
            IMAGE_QUERY_SIZE => v!(image_query_size, 2),
            IMAGE_QUERY_LOD => v!(image_query_lod, 2, 3),
            IMAGE_QUERY_LEVELS => v!(image_query_levels, 2),
            IMAGE_QUERY_SAMPLES => v!(image_query_samples, 2),
            CONVERT_F_TO_U => v!(convert_f_to_u, 2),
            CONVERT_F_TO_S => v!(convert_f_to_s, 2),
            CONVERT_S_TO_F => v!(convert_s_to_f, 2),
            CONVERT_U_TO_F => v!(convert_u_to_f, 2),
            F_CONVERT => v!(f_convert, 2),
            CONVERT_U_TO_PTR => v!(convert_u_to_ptr, 2),
            BITCAST => v!(bitcast, 2),
            VECTOR_EXTRACT_DYNAMIC => v!(vector_extract_dynamic, 2, 3),
            S_NEGATE => v!(s_negate, 2),
            F_NEGATE => v!(f_negate, 2),
            I_ADD => v!(iadd, 2, 3),
            F_ADD => v!(fadd, 2, 3),
            I_SUB => v!(isub, 2, 3),
            F_SUB => v!(fsub, 2, 3),
            I_MUL => v!(imul, 2, 3),
            F_MUL => v!(fmul, 2, 3),
            U_DIV => v!(udiv, 2, 3),
            S_DIV => v!(sdiv, 2, 3),
            F_DIV => v!(fdiv, 2, 3),
            U_MOD => v!(umod, 2, 3),
            F_MOD => v!(fmod, 2, 3),
            U_MUL_EXTENDED => v!(umul_extended, 2, 3),
            S_MUL_EXTENDED => v!(smul_extended, 2, 3),
            SHIFT_RIGHT_LOGICAL => v!(shift_right_logical, 2, 3),
            SHIFT_RIGHT_ARITHMETIC => v!(shift_right_arithmetic, 2, 3),
            SHIFT_LEFT_LOGICAL => v!(shift_left_logical, 2, 3),
            BITWISE_OR => v!(bitwise_or, 2, 3),
            BITWISE_XOR => v!(bitwise_xor, 2, 3),
            BITWISE_AND => v!(bitwise_and, 2, 3),
            NOT => v!(not, 2),
            BIT_FIELD_INSERT => v!(bit_field_insert, 2, 3, 4, 5),
            BIT_FIELD_S_EXTRACT => v!(bit_field_s_extract, 2, 3, 4),
            BIT_FIELD_U_EXTRACT => v!(bit_field_u_extract, 2, 3, 4),
            BIT_REVERSE => v!(bit_reverse, 2),
            BIT_COUNT => v!(bit_count, 2),
            ALL => v!(all, 2),
            IS_NAN => v!(is_nan, 2),
            LOGICAL_NOT_EQUAL => v!(logical_not_equal, 2, 3),
            LOGICAL_OR => v!(logical_or, 2, 3),
            LOGICAL_AND => v!(logical_and, 2, 3),
            LOGICAL_NOT => v!(logical_not, 2),
            SELECT => v!(select, 2, 3, 4),
            I_EQUAL => v!(iequal, 2, 3),
            I_NOT_EQUAL => v!(inot_equal, 2, 3),
            U_GREATER_THAN => v!(ugreater_than, 2, 3),
            S_GREATER_THAN => v!(sgreater_than, 2, 3),
            U_GREATER_THAN_EQUAL => v!(ugreater_than_equal, 2, 3),
            S_GREATER_THAN_EQUAL => v!(sgreater_than_equal, 2, 3),
            U_LESS_THAN => v!(uless_than, 2, 3),
            S_LESS_THAN => v!(sless_than, 2, 3),
            U_LESS_THAN_EQUAL => v!(uless_than_equal, 2, 3),
            S_LESS_THAN_EQUAL => v!(sless_than_equal, 2, 3),
            F_ORD_EQUAL => v!(ford_equal, 2, 3),
            F_ORD_NOT_EQUAL => v!(ford_not_equal, 2, 3),
            F_ORD_LESS_THAN => v!(ford_less_than, 2, 3),
            F_ORD_GREATER_THAN => v!(ford_greater_than, 2, 3),
            F_ORD_LESS_THAN_EQUAL => v!(ford_less_than_equal, 2, 3),
            F_ORD_GREATER_THAN_EQUAL => v!(ford_greater_than_equal, 2, 3),
            D_PDX => v!(dpdx, 2),
            D_PDY => v!(dpdy, 2),
            ATOMIC_EXCHANGE => v!(atomic_exchange, 2, 3, 4, 5),
            ATOMIC_COMPARE_EXCHANGE => v!(atomic_compare_exchange, 2, 3, 4, 5, 6, 7),
            ATOMIC_I_INCREMENT => v!(atomic_iincrement, 2, 3, 4),
            ATOMIC_I_DECREMENT => v!(atomic_idecrement, 2, 3, 4),
            ATOMIC_I_ADD => v!(atomic_iadd, 2, 3, 4, 5),
            ATOMIC_S_MIN => v!(atomic_smin, 2, 3, 4, 5),
            ATOMIC_U_MIN => v!(atomic_umin, 2, 3, 4, 5),
            ATOMIC_S_MAX => v!(atomic_smax, 2, 3, 4, 5),
            ATOMIC_U_MAX => v!(atomic_umax, 2, 3, 4, 5),
            ATOMIC_AND => v!(atomic_and, 2, 3, 4, 5),
            ATOMIC_OR => v!(atomic_or, 2, 3, 4, 5),
            ATOMIC_XOR => v!(atomic_xor, 2, 3, 4, 5),
            GROUP_NON_UNIFORM_ALL => v!(group_non_uniform_all, 2, 3),
            GROUP_NON_UNIFORM_ANY => v!(group_non_uniform_any, 2, 3),
            GROUP_NON_UNIFORM_ALL_EQUAL => v!(group_non_uniform_all_equal, 2, 3),
            GROUP_NON_UNIFORM_BALLOT => v!(group_non_uniform_ballot, 2, 3),
            GROUP_NON_UNIFORM_SHUFFLE => v!(group_non_uniform_shuffle, 2, 3, 4),
            GROUP_NON_UNIFORM_SHUFFLE_XOR => v!(group_non_uniform_shuffle_xor, 2, 3, 4),
            GROUP_NON_UNIFORM_SHUFFLE_UP => v!(group_non_uniform_shuffle_up, 2, 3, 4),
            GROUP_NON_UNIFORM_SHUFFLE_DOWN => v!(group_non_uniform_shuffle_down, 2, 3, 4),
            _ => {
                match opcode {
                    BRANCH => {
                        let t = a!(0);
                        self.m.branch(t);
                    }
                    BRANCH_CONDITIONAL => {
                        let (c, t, f) = a!(0, 1, 2);
                        self.m.branch_conditional(c, t, f);
                    }
                    LOOP_MERGE => {
                        let (x, y) = a!(0, 1);
                        self.m.loop_merge(x, y, LoopControl(w[2]));
                    }
                    SELECTION_MERGE => {
                        let x = a!(0);
                        self.m.selection_merge(x, SelectionControl(w[1]));
                    }
                    KILL => self.m.kill(),
                    RETURN => self.m.ret(),
                    RETURN_VALUE => {
                        let x = a!(0);
                        self.m.return_value(x);
                    }
                    FUNCTION_END => self.m.function_end(),
                    EMIT_VERTEX => self.m.emit_vertex(),
                    END_PRIMITIVE => self.m.end_primitive(),
                    CONTROL_BARRIER => {
                        let (x, y, z) = a!(0, 1, 2);
                        self.m.control_barrier(x, y, z);
                    }
                    MEMORY_BARRIER => {
                        let (x, y) = a!(0, 1);
                        self.m.memory_barrier(x, y);
                    }
                    BEGIN_INVOCATION_INTERLOCK_EXT => self.m.begin_invocation_interlock(),
                    END_INVOCATION_INTERLOCK_EXT => self.m.end_invocation_interlock(),
                    _ => panic!("body opcode {opcode}"),
                }
                None
            }
        }
    }

    fn glsl(&mut self, w: &[u32]) -> Option<Id> {
        let t = self.h(w[0]);
        let number = w[3];
        let x = self.hs(&w[4..]);
        let m = &mut self.m;
        macro_rules! pick {
            ($($n:literal $f:ident($($i:literal),*),)*) => {
                match number {
                    $($n => m.$f(t, $(x[$i]),*),)*
                    _ => panic!("GLSL.std.450 {number}"),
                }
            };
        }
        Some(pick! {
            2 glsl_round_even(0), 3 glsl_trunc(0), 4 glsl_f_abs(0), 5 glsl_s_abs(0), 8 glsl_floor(0), 9 glsl_ceil(0),
            13 glsl_sin(0), 14 glsl_cos(0), 29 glsl_exp2(0), 30 glsl_log2(0), 31 glsl_sqrt(0), 32 glsl_inverse_sqrt(0),
            37 glsl_f_min(0, 1), 38 glsl_u_min(0, 1), 39 glsl_s_min(0, 1), 40 glsl_f_max(0, 1), 41 glsl_u_max(0, 1),
            42 glsl_s_max(0, 1), 43 glsl_f_clamp(0, 1, 2), 44 glsl_u_clamp(0, 1, 2), 45 glsl_s_clamp(0, 1, 2),
            50 glsl_fma(0, 1, 2), 58 glsl_pack_half2x16(0), 59 glsl_pack_double2x32(0), 62 glsl_unpack_half2x16(0),
            65 glsl_unpack_double2x32(0), 73 glsl_find_i_lsb(0), 74 glsl_find_s_msb(0), 75 glsl_find_u_msb(0),
        })
    }
}

fn replay(words: &[u32]) -> Vec<u32> {
    let (bound, mut rest) = (words[3], &words[5..]);
    // (opcode, operand words with the result id still in place)
    let mut all: Vec<Ins> = Vec::new();
    while let Some(&first) = rest.first() {
        let n = (first >> 16) as usize;
        all.push((first as u16, &rest[1..n]));
        rest = &rest[n..];
    }
    let first_function = all.iter().position(|i| i.0 == FUNCTION).unwrap();
    let (head, body) = all.split_at(first_function);

    let mut defs: HashMap<u32, Ins> = HashMap::new();
    for &(opcode, w) in &all {
        if let Some(at) = result_at(opcode) {
            assert!(defs.insert(w[at], (opcode, w)).is_none());
        }
    }
    let mut r = Replay {
        m: Module::new(words[1]),
        ids: HashMap::new(),
        defs,
    };

    for &(opcode, w) in head {
        match opcode {
            CAPABILITY => r.m.add_capability(Capability(w[0])),
            EXTENSION => r.m.add_extension(&string(w).0),
            MEMORY_MODEL => {
                r.m.set_memory_model(AddressingModel(w[0]), MemoryModel(w[1]))
            }
            _ => {}
        }
    }

    // Everything that takes an id, in id order; instructions without one go out just before the next one of the body.
    let mut done = 0;
    let flush = |r: &mut Replay, done: &mut usize, upto: usize| {
        while *done < upto {
            let (opcode, w) = body[*done];
            if opcode == FUNCTION {
                let f = r.ids[&w[1]];
                r.m.add_function(f);
            } else {
                assert!(
                    result_at(opcode).is_none(),
                    "result out of id order: opcode {opcode}"
                );
                r.body(opcode, w);
            }
            *done += 1;
        }
    };
    let position: HashMap<u32, usize> = body
        .iter()
        .enumerate()
        .filter_map(|(n, &(o, w))| Some((w[result_at(o)?], n)))
        .collect();
    let mut id = 1;
    while id < bound {
        let Some(&(opcode, w)) = r.defs.get(&id) else {
            // A hole is the id a variable burns when it is made.
            id += 1;
            let (opcode, w) = r.defs[&id];
            assert_eq!(opcode, VARIABLE, "unexplained free id {}", id - 1);
            let t = r.h(w[0]);
            let init = w.get(3).map(|&i| r.h(i));
            let v = r.m.variable(t, StorageClass(w[2]), init);
            r.ids.insert(id, v);
            if let Some(&n) = position.get(&id) {
                flush(&mut r, &mut done, n);
                r.m.add_local_variable(v);
                done += 1;
            } else {
                r.m.add_global_variable(v);
            }
            id += 1;
            continue;
        };
        match opcode {
            EXT_INST_IMPORT => {
                let h = r.m.ext_inst_import(&string(&w[1..]).0);
                r.ids.insert(id, h);
            }
            FUNCTION => {
                let (ret, ty) = (r.h(w[0]), r.h(w[3]));
                let f = r.m.function(ret, FunctionControl(w[2]), ty);
                r.ids.insert(id, f);
            }
            LABEL => {
                let h = r.h(id);
                flush(&mut r, &mut done, position[&id]);
                r.m.add_label(h);
                done += 1;
            }
            _ => {
                if let Some(&n) = position.get(&id) {
                    flush(&mut r, &mut done, n);
                    let h = r.body(opcode, w).unwrap();
                    r.ids.insert(id, h);
                    done += 1;
                } else {
                    r.declaration(id);
                }
            }
        }
        id += 1;
    }
    flush(&mut r, &mut done, body.len());

    for &(opcode, w) in head {
        match opcode {
            ENTRY_POINT => {
                let (name, n) = string(&w[2..]);
                let f = r.h(w[1]);
                let io = r.hs(&w[2 + n..]);
                r.m.add_entry_point(ExecutionModel(w[0]), f, &name, &io);
            }
            EXECUTION_MODE => {
                let f = r.h(w[0]);
                r.m.add_execution_mode(f, ExecutionMode(w[1]), &w[2..]);
            }
            NAME => {
                let t = r.h(w[0]);
                r.m.name(t, &string(&w[1..]).0);
            }
            MEMBER_NAME => {
                let t = r.h(w[0]);
                r.m.member_name(t, w[1], &string(&w[2..]).0);
            }
            DECORATE => {
                let t = r.h(w[0]);
                r.m.decorate(t, Decoration(w[1]), &w[2..]);
            }
            MEMBER_DECORATE => {
                let t = r.h(w[0]);
                r.m.member_decorate(t, w[1], Decoration(w[2]), &w[3..]);
            }
            _ => {}
        }
    }
    r.m.finish()
}

#[test]
fn corpus_modules_rebuild_equal() {
    let Ok(root) = std::env::var("P3R_ORACLE") else {
        println!("skipped: P3R_ORACLE is not set");
        return;
    };
    let mut dir = std::path::PathBuf::from(root);
    if dir.join("corpus").is_dir() {
        dir.push("corpus");
    }
    let (mut equal, mut absent, mut bad) = (0, 0, Vec::new());
    for entry in std::fs::read_dir(&dir).unwrap() {
        let key = entry.unwrap().path();
        // A corpus folder, or (for a flat folder such as `all/out`) a module file.
        let file = match key.extension() {
            Some(e) if e == "spv" => key.clone(),
            _ if key.is_dir() => key.join("out.spv"),
            _ => continue,
        };
        let Ok(bytes) = std::fs::read(file) else {
            absent += 1; // the C# failed on it
            continue;
        };
        let words: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c))
            .collect();
        match std::panic::catch_unwind(|| replay(&words)) {
            Ok(got) if got == words => equal += 1,
            _ => bad.push(key.file_name().unwrap().to_string_lossy().into_owned()),
        }
    }
    println!(
        "{equal} equal, {absent} without out.spv, {} different",
        bad.len()
    );
    assert!(bad.is_empty(), "differ: {:?}", &bad[..bad.len().min(10)]);
    assert!(equal > 0, "no modules in {}", dir.display());
}
