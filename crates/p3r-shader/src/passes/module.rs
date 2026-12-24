//! A parsed module: the instructions as word lists, and the tables of ids the passes look things up in.
//! Instructions are checked at parse to be long enough for the fixed operands a pass reads, so a damaged module is an
//! error and never an out-of-range index.

use std::collections::HashMap;

pub type Inst = Vec<u32>;
pub type Result<T> = std::result::Result<T, String>;

pub const MAGIC: u32 = 0x0723_0203;

pub const OP_NAME: u32 = 5;
pub const OP_EXTENSION: u32 = 10;
pub const OP_EXT_INST_IMPORT: u32 = 11;
pub const OP_EXT_INST: u32 = 12;
pub const OP_MEMORY_MODEL: u32 = 14;
pub const OP_ENTRY_POINT: u32 = 15;
pub const OP_EXECUTION_MODE: u32 = 16;
pub const OP_CAPABILITY: u32 = 17;
pub const OP_TYPE_BOOL: u32 = 20;
pub const OP_TYPE_INT: u32 = 21;
pub const OP_TYPE_FLOAT: u32 = 22;
pub const OP_TYPE_VECTOR: u32 = 23;
pub const OP_TYPE_IMAGE: u32 = 25;
pub const OP_TYPE_SAMPLER: u32 = 26;
pub const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
pub const OP_TYPE_ARRAY: u32 = 28;
pub const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
pub const OP_TYPE_STRUCT: u32 = 30;
pub const OP_TYPE_POINTER: u32 = 32;
pub const OP_TYPE_FUNCTION: u32 = 33;
pub const OP_CONSTANT_TRUE: u32 = 41;
pub const OP_CONSTANT_FALSE: u32 = 42;
pub const OP_CONSTANT: u32 = 43;
pub const OP_CONSTANT_COMPOSITE: u32 = 44;
pub const OP_CONSTANT_NULL: u32 = 46;
pub const OP_SPEC_CONSTANT_FALSE: u32 = 49;
pub const OP_SPEC_CONSTANT: u32 = 50;
pub const OP_FUNCTION: u32 = 54;
pub const OP_FUNCTION_PARAMETER: u32 = 55;
pub const OP_FUNCTION_END: u32 = 56;
pub const OP_FUNCTION_CALL: u32 = 57;
pub const OP_VARIABLE: u32 = 59;
pub const OP_IMAGE_TEXEL_POINTER: u32 = 60;
pub const OP_LOAD: u32 = 61;
pub const OP_STORE: u32 = 62;
pub const OP_ACCESS_CHAIN: u32 = 65;
pub const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
pub const OP_DECORATE: u32 = 71;
pub const OP_MEMBER_DECORATE: u32 = 72;
pub const OP_VECTOR_INSERT_DYNAMIC: u32 = 78;
pub const OP_VECTOR_SHUFFLE: u32 = 79;
pub const OP_COMPOSITE_CONSTRUCT: u32 = 80;
pub const OP_COMPOSITE_EXTRACT: u32 = 81;
pub const OP_COMPOSITE_INSERT: u32 = 82;
pub const OP_COPY_OBJECT: u32 = 83;
pub const OP_SAMPLED_IMAGE: u32 = 86;
pub const OP_IMAGE_FETCH: u32 = 95;
pub const OP_IMAGE_READ: u32 = 98;
pub const OP_IMAGE_WRITE: u32 = 99;
pub const OP_IMAGE: u32 = 100;
pub const OP_CONVERT_U_TO_PTR: u32 = 120;
pub const OP_BITCAST: u32 = 124;
pub const OP_IADD: u32 = 128;
pub const OP_FADD: u32 = 129;
pub const OP_ISUB: u32 = 130;
pub const OP_IMUL: u32 = 132;
pub const OP_FMUL: u32 = 133;
pub const OP_LOGICAL_OR: u32 = 166;
pub const OP_LOGICAL_AND: u32 = 167;
pub const OP_SELECT: u32 = 169;
pub const OP_IEQUAL: u32 = 170;
pub const OP_INOT_EQUAL: u32 = 171;
pub const OP_ULESS_THAN: u32 = 176;
pub const OP_ULESS_THAN_EQUAL: u32 = 178;
pub const OP_SHR_LOGICAL: u32 = 194;
pub const OP_SHR_ARITH: u32 = 195;
pub const OP_SHL_LOGICAL: u32 = 196;
pub const OP_BITWISE_OR: u32 = 197;
pub const OP_BITWISE_XOR: u32 = 198;
pub const OP_BITWISE_AND: u32 = 199;
pub const OP_EMIT_VERTEX: u32 = 218;
pub const OP_EMIT_STREAM_VERTEX: u32 = 220;
pub const OP_CONTROL_BARRIER: u32 = 224;
pub const OP_MEMORY_BARRIER: u32 = 225;
pub const OP_ATOMIC_STORE: u32 = 228;
pub const OP_ATOMIC_COMPARE_EXCHANGE: u32 = 230;
pub const OP_ATOMIC_OR: u32 = 241;
pub const OP_PHI: u32 = 245;
pub const OP_LOOP_MERGE: u32 = 246;
pub const OP_SELECTION_MERGE: u32 = 247;
pub const OP_LABEL: u32 = 248;
pub const OP_BRANCH: u32 = 249;
pub const OP_BRANCH_CONDITIONAL: u32 = 250;
pub const OP_SWITCH: u32 = 251;
pub const OP_KILL: u32 = 252;
pub const OP_RETURN: u32 = 253;
pub const OP_RETURN_VALUE: u32 = 254;
pub const OP_GROUP_NON_UNIFORM_SHUFFLE: u32 = 345;

pub const DEC_SPEC_ID: u32 = 1;
pub const DEC_BUFFER_BLOCK: u32 = 3;
pub const DEC_ARRAY_STRIDE: u32 = 6;
pub const DEC_BUILTIN: u32 = 11;
pub const DEC_LOCATION: u32 = 30;
pub const DEC_BINDING: u32 = 33;
pub const DEC_SET: u32 = 34;
pub const DEC_NON_UNIFORM: u32 = 5300;

pub const SC_UNIFORM_CONSTANT: u32 = 0;
pub const SC_INPUT: u32 = 1;
pub const SC_UNIFORM: u32 = 2;
pub const SC_OUTPUT: u32 = 3;
pub const SC_WORKGROUP: u32 = 4;
pub const SC_PRIVATE: u32 = 6;
pub const SC_FUNCTION: u32 = 7;
pub const SC_STORAGE_BUFFER: u32 = 12;
pub const SC_PHYSICAL_STORAGE_BUFFER: u32 = 5349;

/// The first word of an instruction of `n` words.
pub const fn head(op: u32, n: usize) -> u32 {
    (n as u32) << 16 | op
}

#[inline]
pub fn op(x: &[u32]) -> u32 {
    x[0] & 0xffff
}

pub fn is_type_op(o: u32) -> bool {
    (19..=39).contains(&o)
}

/// An instruction with these operands.
pub fn inst(o: u32, operands: &[u32]) -> Inst {
    let mut x = Vec::with_capacity(operands.len() + 1);
    x.push(head(o, operands.len() + 1));
    x.extend_from_slice(operands);
    x
}

/// Instructions that have no result, so their ids start at operand 1.
pub fn no_result(o: u32) -> bool {
    matches!(o, 56 | 62..=64 | 99 | 218..=221 | 224 | 225 | 228 | 246 | 247 | 249..=254 | 5294 | 5295)
}

/// The fewest words an instruction of this opcode may have.
fn min_words(o: u32) -> usize {
    match o {
        OP_NAME | OP_EXT_INST_IMPORT | OP_EXECUTION_MODE | OP_DECORATE => 3,
        OP_EXT_INST | OP_COMPOSITE_INSERT | OP_VECTOR_SHUFFLE | OP_SAMPLED_IMAGE | OP_IMAGE_FETCH | OP_IMAGE_READ => 5,
        OP_MEMORY_MODEL | OP_STORE => 3,
        OP_ENTRY_POINT => 4,
        OP_CAPABILITY => 2,
        OP_TYPE_INT | OP_TYPE_VECTOR | OP_TYPE_ARRAY | OP_TYPE_POINTER => 4,
        OP_TYPE_FLOAT | OP_TYPE_SAMPLED_IMAGE | OP_TYPE_RUNTIME_ARRAY | OP_TYPE_FUNCTION => 3,
        OP_TYPE_IMAGE => 9,
        19..=39 => 2,
        OP_CONSTANT_TRUE | OP_CONSTANT_FALSE | OP_CONSTANT_COMPOSITE | OP_CONSTANT_NULL | OP_SPEC_CONSTANT_FALSE => 3,
        OP_CONSTANT | OP_SPEC_CONSTANT | OP_VARIABLE | OP_LOAD | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => 4,
        OP_FUNCTION => 5,
        OP_FUNCTION_PARAMETER => 3,
        OP_FUNCTION_CALL | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_IMAGE | OP_BITCAST | OP_CONVERT_U_TO_PTR => 4,
        OP_IMAGE_TEXEL_POINTER => 6,
        OP_MEMBER_DECORATE => 4,
        OP_VECTOR_INSERT_DYNAMIC => 6,
        OP_IMAGE_WRITE => 4,
        OP_IADD | OP_ISUB | OP_IMUL | OP_SHR_LOGICAL | OP_SHR_ARITH | OP_SHL_LOGICAL => 5,
        OP_BITWISE_OR | OP_BITWISE_XOR | OP_BITWISE_AND | OP_ULESS_THAN => 5,
        103 => 5,
        104 => 4,
        OP_SELECT => 6,
        OP_ATOMIC_COMPARE_EXCHANGE => 9,
        OP_ATOMIC_OR => 7,
        OP_LOOP_MERGE => 4,
        OP_SELECTION_MERGE | OP_SWITCH => 3,
        OP_LABEL | OP_BRANCH | OP_RETURN_VALUE => 2,
        OP_BRANCH_CONDITIONAL => 4,
        OP_GROUP_NON_UNIFORM_SHUFFLE => 6,
        _ => 1,
    }
}

/// A nul-terminated literal string at `x[i..]` and the index of the word after it.
pub fn string_at(x: &[u32], mut i: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    while i < x.len() {
        let b = x[i].to_le_bytes();
        i += 1;
        if let Some(n) = b.iter().position(|&c| c == 0) {
            out.extend_from_slice(&b[..n]);
            break;
        }
        out.extend_from_slice(&b);
    }
    (out, i)
}

pub fn lit_string(text: &str) -> Vec<u32> {
    let mut b = text.as_bytes().to_vec();
    b.push(0);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// A map that remembers the order of first insertion, as a Python dict does.
#[derive(Clone, Default)]
pub struct IdMap<V> {
    at: HashMap<u32, usize>,
    pub list: Vec<(u32, V)>,
}

impl<V> IdMap<V> {
    pub fn new() -> Self {
        IdMap { at: HashMap::new(), list: Vec::new() }
    }
    pub fn insert(&mut self, k: u32, v: V) {
        match self.at.get(&k) {
            Some(&i) => self.list[i].1 = v,
            None => {
                self.at.insert(k, self.list.len());
                self.list.push((k, v));
            }
        }
    }
    pub fn get(&self, k: u32) -> Option<&V> {
        self.at.get(&k).map(|&i| &self.list[i].1)
    }
    pub fn get_mut(&mut self, k: u32) -> Option<&mut V> {
        self.at.get(&k).copied().map(move |i| &mut self.list[i].1)
    }
    pub fn contains(&self, k: u32) -> bool {
        self.at.contains_key(&k)
    }
}

pub type Decos = Vec<(u32, Vec<u32>)>;

#[derive(Clone)]
pub struct Module {
    pub header: [u32; 5],
    pub ins: Vec<Inst>,
    pub names: HashMap<u32, Vec<u8>>,
    pub decos: IdMap<Decos>,
    pub types: IdMap<Inst>,
    /// result id → (type, literal words) of OpConstant
    pub consts: IdMap<(u32, Vec<u32>)>,
    /// result id → (pointer type, storage class) of OpVariable
    pub vars: IdMap<(u32, u32)>,
    pub caps: Vec<u32>,
    pub exts: Vec<Vec<u8>>,
    pub modes: Vec<Vec<u32>>,
}

impl Module {
    pub fn parse(data: &[u8]) -> Result<Module> {
        if data.len() % 4 != 0 || data.len() < 20 {
            return Err("not a SPIR-V module (length)".into());
        }
        let w: Vec<u32> = data.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Self::from_words(&w)
    }

    pub fn from_words(w: &[u32]) -> Result<Module> {
        if w.len() < 5 || w[0] != MAGIC {
            return Err("not a SPIR-V module (magic)".into());
        }
        // Ids index nothing here, but a bound near u32::MAX would let new ids wrap onto old ones.
        if w[3] > 1 << 28 {
            return Err("SPIR-V id bound out of range".into());
        }
        let mut ins = Vec::new();
        let mut i = 5;
        while i < w.len() {
            let n = (w[i] >> 16) as usize;
            if n == 0 || i + n > w.len() || n < min_words(w[i] & 0xffff) {
                return Err(format!("malformed SPIR-V instruction at word {i}"));
            }
            ins.push(w[i..i + n].to_vec());
            i += n;
        }
        let mut m = Module {
            header: [w[0], w[1], w[2], w[3], w[4]],
            ins,
            names: HashMap::new(),
            decos: IdMap::new(),
            types: IdMap::new(),
            consts: IdMap::new(),
            vars: IdMap::new(),
            caps: Vec::new(),
            exts: Vec::new(),
            modes: Vec::new(),
        };
        m.index();
        Ok(m)
    }

    /// The same module parsed again from its own words, for a variant that is rewritten separately.
    pub fn copy(&self) -> Module {
        let mut m = self.clone();
        m.index();
        m
    }

    pub fn index(&mut self) {
        self.names.clear();
        self.decos = IdMap::new();
        self.types = IdMap::new();
        self.consts = IdMap::new();
        self.vars = IdMap::new();
        self.caps.clear();
        self.exts.clear();
        self.modes.clear();
        for x in &self.ins {
            match op(x) {
                OP_NAME => {
                    self.names.insert(x[1], string_at(x, 2).0);
                }
                OP_DECORATE => set_deco(&mut self.decos, x[1], x[2], &x[3..]),
                OP_CAPABILITY => self.caps.push(x[1]),
                OP_EXTENSION => self.exts.push(string_at(x, 1).0),
                OP_EXECUTION_MODE => self.modes.push(x[2..].to_vec()),
                19..=39 => self.types.insert(x[1], x.clone()),
                OP_CONSTANT => self.consts.insert(x[2], (x[1], x[3..].to_vec())),
                OP_VARIABLE => self.vars.insert(x[2], (x[1], x[3])),
                _ => {}
            }
        }
    }

    pub fn words(&self) -> Vec<u32> {
        let n = 5 + self.ins.iter().map(Vec::len).sum::<usize>();
        let mut w = Vec::with_capacity(n);
        w.extend_from_slice(&self.header);
        for x in &self.ins {
            debug_assert_eq!((x[0] >> 16) as usize, x.len());
            w.extend_from_slice(x);
        }
        w
    }

    pub fn data(&self) -> Vec<u8> {
        self.words().iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    pub fn new_id(&mut self) -> u32 {
        let i = self.header[3];
        self.header[3] = i.wrapping_add(1);
        i
    }

    /// The last OpEntryPoint (they all precede the first function).
    pub fn entry_index(&self) -> Option<usize> {
        let end = self.ins.iter().position(|x| op(x) == OP_FUNCTION).unwrap_or(self.ins.len());
        (0..end).rev().find(|&k| op(&self.ins[k]) == OP_ENTRY_POINT)
    }

    pub fn entry(&self) -> Result<&Inst> {
        self.entry_index().map(|k| &self.ins[k]).ok_or_else(|| "no entry point".into())
    }

    /// vs 0, hs 1, ds 2, gs 3, ps 4, cs 5
    pub fn model(&self) -> Option<u32> {
        self.entry().ok().map(|e| e[1])
    }

    /// Where the entry point's interface ids start.
    pub fn interface_start(e: &[u32]) -> usize {
        string_at(e, 3).1.min(e.len())
    }

    pub fn interface(&self) -> Result<Vec<u32>> {
        let e = self.entry()?;
        Ok(e[Self::interface_start(e)..].to_vec())
    }

    pub fn entry_function(&self) -> Result<u32> {
        Ok(self.entry()?[2])
    }

    pub fn type_inst(&self, t: u32) -> Result<&Inst> {
        self.types.get(t).ok_or_else(|| format!("no type {t}"))
    }

    /// The opcode of a type, 0 for an id that is not one.
    pub fn type_op(&self, t: u32) -> u32 {
        self.types.get(t).map_or(0, |x| op(x))
    }

    /// Operand `i` of type `t`.
    pub fn type_word(&self, t: u32, i: usize) -> Result<u32> {
        self.type_inst(t)?.get(i).copied().ok_or_else(|| format!("type {t} has no operand {i}"))
    }

    /// OpTypePointer → (storage class, type)
    pub fn pointee(&self, ptr: u32) -> Result<(u32, u32)> {
        Ok((self.type_word(ptr, 2)?, self.type_word(ptr, 3)?))
    }

    /// (element type, descriptor count): count 0 for a runtime array
    pub fn strip_arrays(&self, mut t: u32) -> Result<(u32, u64)> {
        let mut count = 1u64;
        for _ in 0..64 {
            match self.type_op(t) {
                OP_TYPE_RUNTIME_ARRAY => {
                    count = 0;
                    t = self.type_word(t, 2)?;
                }
                OP_TYPE_ARRAY => {
                    let len = self.type_word(t, 3)?;
                    let n = match self.consts.get(len) {
                        Some((_, v)) => *v.first().ok_or("empty constant")?,
                        None => 0,
                    };
                    count = count.saturating_mul(n as u64);
                    t = self.type_word(t, 2)?;
                }
                _ => return Ok((t, count)),
            }
        }
        Err("array types nest too deep".into())
    }

    /// (width, signed) of an OpTypeInt
    pub fn int_type(&self, t: u32) -> Option<(u32, u32)> {
        self.types.get(t).filter(|x| op(x) == OP_TYPE_INT).map(|x| (x[2], x[3]))
    }

    /// The component type of a scalar or vector.
    pub fn scalar_of(&self, t: u32) -> u32 {
        match self.types.get(t) {
            Some(x) if op(x) == OP_TYPE_VECTOR => x[2],
            _ => t,
        }
    }

    pub fn find_type(&self, o: u32, operands: &[u32]) -> Option<u32> {
        self.types.list.iter().find(|(_, x)| op(x) == o && &x[2..] == operands).map(|&(i, _)| i)
    }

    /// An existing type with these operands, or a new one placed after the last declaration.
    pub fn add_type(&mut self, o: u32, operands: &[u32]) -> Result<u32> {
        if let Some(i) = self.find_type(o, operands) {
            return Ok(i);
        }
        let i = self.new_id();
        let mut x = vec![head(o, 2 + operands.len()), i];
        x.extend_from_slice(operands);
        self.insert_decl(x.clone())?;
        self.types.insert(i, x);
        Ok(i)
    }

    pub fn add_const(&mut self, ty: u32, value: u32) -> Result<u32> {
        if let Some(&(i, _)) = self.consts.list.iter().find(|(_, (t, v))| *t == ty && v[..] == [value]) {
            return Ok(i);
        }
        let i = self.new_id();
        self.insert_decl(vec![head(OP_CONSTANT, 4), ty, i, value])?;
        self.consts.insert(i, (ty, vec![value]));
        Ok(i)
    }

    /// Before the first function: after the last type, constant or global variable.
    pub fn insert_decl(&mut self, x: Inst) -> Result<()> {
        let at = self.first_of(&[OP_FUNCTION]).ok_or("no function")?;
        self.ins.insert(at, x);
        Ok(())
    }

    pub fn first_of(&self, ops: &[u32]) -> Option<usize> {
        self.ins.iter().position(|x| ops.contains(&op(x)))
    }

    pub fn last_of(&self, ops: &[u32]) -> Option<usize> {
        self.ins.iter().rposition(|x| ops.contains(&op(x)))
    }

    pub fn first_decorate(&self) -> Result<usize> {
        self.first_of(&[OP_DECORATE]).ok_or_else(|| "no decoration".into())
    }

    /// An OpName goes before the first name or decoration.
    pub fn insert_name(&mut self, id: u32, name: &str) -> Result<()> {
        let at = self.first_of(&[OP_NAME, OP_DECORATE]).ok_or("no decoration")?;
        let mut x = vec![id];
        x.extend(lit_string(name));
        self.ins.insert(at, inst(OP_NAME, &x));
        Ok(())
    }

    /// A capability after the last one.
    pub fn insert_capability(&mut self, cap: u32) -> Result<usize> {
        let at = self.last_of(&[OP_CAPABILITY]).ok_or("no capability")? + 1;
        self.ins.insert(at, vec![head(OP_CAPABILITY, 2), cap]);
        Ok(at)
    }

    /// Adds a variable to the entry point's interface.
    pub fn add_interface(&mut self, id: u32) -> Result<()> {
        let k = self.entry_index().ok_or("no entry point")?;
        self.ins[k].push(id);
        self.ins[k][0] = head(OP_ENTRY_POINT, self.ins[k].len());
        Ok(())
    }

    /// (index of OpFunction, index of its OpFunctionEnd)
    pub fn function_range(&self, fid: u32) -> Result<(usize, usize)> {
        let a = self.ins.iter().position(|x| op(x) == OP_FUNCTION && x[2] == fid).ok_or("no such function")?;
        let e = a + self.ins[a..].iter().position(|x| op(x) == OP_FUNCTION_END).ok_or("function without end")?;
        Ok((a, e))
    }

    pub fn functions(&self) -> Vec<u32> {
        self.ins.iter().filter(|x| op(x) == OP_FUNCTION).map(|x| x[2]).collect()
    }

    /// The index after the function's first label and its variables.
    pub fn first_block_insert_point(&self, fid: u32) -> Result<usize> {
        let (a, _) = self.function_range(fid)?;
        let mut k = a + self.ins[a..].iter().position(|x| op(x) == OP_LABEL).ok_or("function without block")? + 1;
        while self.ins.get(k).is_some_and(|x| op(x) == OP_VARIABLE) {
            k += 1;
        }
        if k >= self.ins.len() {
            return Err("function ends inside its first block".into());
        }
        Ok(k)
    }

    /// The first operand of a decoration of `id`.
    pub fn deco(&self, id: u32, dec: u32) -> Option<&[u32]> {
        self.decos.get(id)?.iter().find(|d| d.0 == dec).map(|d| &d.1[..])
    }

    pub fn has_deco(&self, id: u32, dec: u32) -> bool {
        self.deco(id, dec).is_some()
    }

    /// The first word of a decoration that needs one.
    pub fn deco_value(&self, id: u32, dec: u32) -> Result<Option<u32>> {
        match self.deco(id, dec) {
            Some(v) => v.first().copied().map(Some).ok_or_else(|| "decoration without value".into()),
            None => Ok(None),
        }
    }

    pub fn is_builtin(&self, id: u32, builtin: u32) -> bool {
        self.deco(id, DEC_BUILTIN) == Some(&[builtin][..])
    }

    pub fn set_deco(&mut self, id: u32, dec: u32, operands: &[u32]) {
        set_deco(&mut self.decos, id, dec, operands);
    }

    /// Drops the names and decorations of ids that are gone.
    pub fn drop_names(&mut self, gone: &std::collections::HashSet<u32>) {
        if !gone.is_empty() {
            self.ins.retain(|y| !(matches!(op(y), OP_NAME | OP_DECORATE) && gone.contains(&y[1])));
        }
    }
}

fn set_deco(decos: &mut IdMap<Decos>, id: u32, dec: u32, operands: &[u32]) {
    if !decos.contains(id) {
        decos.insert(id, Vec::new());
    }
    if let Some(d) = decos.get_mut(id) {
        match d.iter_mut().find(|d| d.0 == dec) {
            Some(d) => d.1 = operands.to_vec(),
            None => d.push((dec, operands.to_vec())),
        }
    }
}

/// The words of a function-body instruction that may be ids: literals that could pass for one are left out.
pub fn maybe_ids(x: &[u32]) -> Vec<u32> {
    let part = |a: usize, b: usize| x.get(a..b.min(x.len())).unwrap_or(&[]);
    let n = x.len();
    let o = op(x);
    match o {
        OP_EXT_INST => return [part(1, 2), part(3, 4), part(5, n)].concat(),
        OP_COMPOSITE_EXTRACT => return part(1, 4).to_vec(),
        OP_COMPOSITE_INSERT | OP_VECTOR_SHUFFLE => return part(1, 5).to_vec(),
        OP_SWITCH => {
            let mut v = [part(1, 2), part(2, 3)].concat();
            v.extend(part(4, n).iter().step_by(2));
            return v;
        }
        _ => {}
    }
    // Image instructions: the image operands mask is a literal.
    let mask_at = match o {
        87 | 88 | 91 | 92 | 95 | 98 => Some(5),
        89 | 90 | 93 | 94 | 96 | 97 => Some(6),
        99 => Some(4),
        _ => None,
    };
    match mask_at {
        Some(k) if n > k => [part(1, k), part(k + 1, n)].concat(),
        _ => part(1, n).to_vec(),
    }
}

/// Where each id is used as an operand: id → [(instruction, operand position)]. Only the common instructions have
/// known positions; every word of any other one may be an id, which only widens the search.
pub fn value_uses(m: &Module) -> HashMap<u32, Vec<(usize, usize)>> {
    let mut u: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
    for (k, x) in m.ins.iter().enumerate() {
        let mut add = |p: usize| u.entry(x[p]).or_default().push((k, p));
        match op(x) {
            OP_LOAD | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_BITCAST => add(3),
            OP_STORE => {
                add(1);
                add(2);
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => (3..x.len()).for_each(add),
            OP_ENTRY_POINT | OP_NAME | OP_DECORATE | OP_MEMBER_DECORATE => {}
            _ => (1..x.len()).for_each(add),
        }
    }
    u
}
