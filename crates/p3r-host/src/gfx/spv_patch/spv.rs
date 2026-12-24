//! Reading and writing SPIR-V words, and the numbers the rewrites share.

use std::cell::Cell;

pub const MAGIC: u32 = 0x0723_0203;
/// SPIR-V's own limit on a module's id bound; tables are sized by it.
const MAX_BOUND: u32 = 0x3f_ffff;

/// A rewritten module; `None` when there is nothing to do; or why it cannot be done.
pub type Rewrite = Result<Option<Vec<u32>>, String>;

macro_rules! refuse {
    ($($a:tt)*) => { return Err(format!($($a)*)) };
}
pub(super) use refuse;

/// C's `%#x`.
pub fn hex(v: u64) -> String {
    if v == 0 { "0".into() } else { format!("{v:#x}") }
}

/// A module's words. A read past them, or an id past the bound in a table, gives 0 and marks the module:
/// `done` then refuses whatever was made of it.
pub struct Module<'a> {
    pub w: &'a [u32],
    bad: Cell<bool>,
}

#[derive(Clone, Copy)]
pub struct Inst {
    /// The word the instruction starts at.
    pub i: usize,
    pub op: u32,
    pub len: usize,
}

impl<'a> Module<'a> {
    pub fn open(w: &'a [u32]) -> Result<Self, String> {
        if w.len() < 5 || w[0] != MAGIC {
            refuse!("not SPIR-V");
        }
        Ok(Module { w, bad: Cell::new(false) })
    }

    pub fn nw(&self) -> usize {
        self.w.len()
    }

    pub fn version(&self) -> u32 {
        self.w[1]
    }

    pub fn bound(&self) -> u32 {
        self.w[3]
    }

    #[inline]
    pub fn at(&self, i: usize) -> u32 {
        match self.w.get(i) {
            Some(&v) => v,
            None => {
                self.bad.set(true);
                0
            }
        }
    }

    pub fn inst(&self, i: usize) -> Result<Inst, String> {
        let x = self.at(i);
        let len = (x >> 16) as usize;
        if len == 0 || len > self.w.len().saturating_sub(i) {
            refuse!("bad instruction at word {i}");
        }
        Ok(Inst { i, op: x & 0xffff, len })
    }

    /// The instructions from word `from`; one that does not fit ends them with an error.
    pub fn insts(&self, from: usize) -> impl Iterator<Item = Result<Inst, String>> + '_ {
        let mut i = from;
        std::iter::from_fn(move || {
            if i >= self.w.len() {
                return None;
            }
            let x = self.inst(i);
            i = x.as_ref().map_or(self.w.len(), |x| x.i + x.len);
            Some(x)
        })
    }

    /// The words of one instruction that `inst` gave.
    pub fn words(&self, x: Inst) -> &'a [u32] {
        &self.w[x.i..x.i + x.len]
    }

    /// Whether the string literal at word `i` starts with `s`.
    pub fn text_is(&self, i: usize, s: &[u8]) -> bool {
        s.iter().enumerate().all(|(k, &c)| (self.at(i + k / 4) >> (8 * (k % 4))) as u8 == c)
    }

    /// A table with one `fill` for every id below the bound.
    pub fn ids<T: Copy + Default>(&self, fill: T) -> Result<Ids<'_, T>, String> {
        if self.bound() > MAX_BOUND {
            refuse!("out of memory");
        }
        Ok(Ids { v: vec![fill; self.bound() as usize], bad: &self.bad })
    }

    /// The result, unless something was read out of bounds on the way.
    pub fn done<T>(&self, r: Result<T, String>) -> Result<T, String> {
        if self.bad.get() { Err("malformed module".into()) } else { r }
    }
}

pub struct Ids<'m, T> {
    v: Vec<T>,
    bad: &'m Cell<bool>,
}

impl<T: Copy + Default> Ids<'_, T> {
    #[inline]
    pub fn get(&self, id: u32) -> T {
        match self.v.get(id as usize) {
            Some(&v) => v,
            None => {
                self.bad.set(true);
                T::default()
            }
        }
    }
    /// `get` for an id that may lie past the bound: nothing is known of it.
    #[inline]
    pub fn peek(&self, id: u32) -> T {
        self.v.get(id as usize).copied().unwrap_or_default()
    }
    #[inline]
    pub fn set(&mut self, id: u32, x: T) {
        match self.v.get_mut(id as usize) {
            Some(v) => *v = x,
            None => self.bad.set(true),
        }
    }
    pub fn slice(&self) -> &[T] {
        &self.v
    }
}

/// An instruction's first word.
pub const fn head(op: u32, len: usize) -> u32 {
    (len as u32) << 16 | op
}

pub trait Emit {
    /// Appends `op` with its operands.
    fn op(&mut self, op: u32, operands: &[u32]);
    /// Appends an instruction of the module; gives where it starts.
    fn copy(&mut self, words: &[u32]) -> usize;
}

impl Emit for Vec<u32> {
    fn op(&mut self, op: u32, operands: &[u32]) {
        self.push(head(op, operands.len() + 1));
        self.extend_from_slice(operands);
    }
    fn copy(&mut self, words: &[u32]) -> usize {
        let at = self.len();
        self.extend_from_slice(words);
        at
    }
}

/// An output buffer that starts with the module's header.
pub fn header(m: &Module) -> Vec<u32> {
    let mut o = Vec::with_capacity(m.nw() + m.nw() / 8 + 256);
    o.extend_from_slice(&m.w[..5]);
    o
}

pub mod op {
    pub const UNDEF: u32 = 1;
    pub const NAME: u32 = 5;
    pub const MEMBER_NAME: u32 = 6;
    pub const LINE: u32 = 8;
    pub const EXTENSION: u32 = 10;
    pub const EXT_INST_IMPORT: u32 = 11;
    pub const EXT_INST: u32 = 12;
    pub const ENTRY_POINT: u32 = 15;
    pub const EXECUTION_MODE: u32 = 16;
    pub const CAPABILITY: u32 = 17;
    pub const TYPE_VOID: u32 = 19;
    pub const TYPE_BOOL: u32 = 20;
    pub const TYPE_INT: u32 = 21;
    pub const TYPE_FLOAT: u32 = 22;
    pub const TYPE_VECTOR: u32 = 23;
    pub const TYPE_IMAGE: u32 = 25;
    pub const TYPE_SAMPLER: u32 = 26;
    pub const TYPE_SAMPLED_IMAGE: u32 = 27;
    pub const TYPE_ARRAY: u32 = 28;
    pub const TYPE_RUNTIME_ARRAY: u32 = 29;
    pub const TYPE_STRUCT: u32 = 30;
    pub const TYPE_POINTER: u32 = 32;
    pub const TYPE_FORWARD_POINTER: u32 = 39;
    pub const CONSTANT_TRUE: u32 = 41;
    pub const CONSTANT: u32 = 43;
    pub const CONSTANT_COMPOSITE: u32 = 44;
    pub const CONSTANT_NULL: u32 = 46;
    pub const SPEC_CONSTANT: u32 = 50;
    pub const FUNCTION: u32 = 54;
    pub const FUNCTION_PARAMETER: u32 = 55;
    pub const FUNCTION_END: u32 = 56;
    pub const FUNCTION_CALL: u32 = 57;
    pub const VARIABLE: u32 = 59;
    pub const IMAGE_TEXEL_POINTER: u32 = 60;
    pub const LOAD: u32 = 61;
    pub const STORE: u32 = 62;
    pub const COPY_MEMORY: u32 = 63;
    pub const COPY_MEMORY_SIZED: u32 = 64;
    pub const ACCESS_CHAIN: u32 = 65;
    pub const IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
    pub const PTR_ACCESS_CHAIN: u32 = 67;
    pub const IN_BOUNDS_PTR_ACCESS_CHAIN: u32 = 70;
    pub const DECORATE: u32 = 71;
    pub const MEMBER_DECORATE: u32 = 72;
    pub const DECORATION_GROUP: u32 = 73;
    pub const GROUP_DECORATE: u32 = 74;
    pub const GROUP_MEMBER_DECORATE: u32 = 75;
    pub const VECTOR_SHUFFLE: u32 = 79;
    pub const COMPOSITE_CONSTRUCT: u32 = 80;
    pub const COMPOSITE_EXTRACT: u32 = 81;
    pub const COMPOSITE_INSERT: u32 = 82;
    pub const COPY_OBJECT: u32 = 83;
    pub const SAMPLED_IMAGE: u32 = 86;
    pub const IMAGE_SAMPLE_IMPLICIT_LOD: u32 = 87;
    pub const IMAGE_SAMPLE_EXPLICIT_LOD: u32 = 88;
    pub const IMAGE_SAMPLE_PROJ_IMPLICIT_LOD: u32 = 91;
    pub const IMAGE_SAMPLE_PROJ_EXPLICIT_LOD: u32 = 92;
    pub const IMAGE_FETCH: u32 = 95;
    pub const IMAGE_GATHER: u32 = 96;
    pub const IMAGE_READ: u32 = 98;
    pub const IMAGE_WRITE: u32 = 99;
    pub const IMAGE: u32 = 100;
    pub const IMAGE_QUERY_SIZE_LOD: u32 = 103;
    pub const IMAGE_QUERY_SIZE: u32 = 104;
    pub const IMAGE_QUERY_LOD: u32 = 105;
    pub const IMAGE_QUERY_LEVELS: u32 = 106;
    pub const IMAGE_QUERY_SAMPLES: u32 = 107;
    pub const CONVERT_S_TO_F: u32 = 111;
    pub const CONVERT_U_TO_F: u32 = 112;
    pub const CONVERT_U_TO_PTR: u32 = 120;
    pub const BITCAST: u32 = 124;
    pub const F_NEGATE: u32 = 127;
    pub const I_ADD: u32 = 128;
    pub const F_ADD: u32 = 129;
    pub const I_SUB: u32 = 130;
    pub const F_SUB: u32 = 131;
    pub const F_MUL: u32 = 133;
    pub const F_DIV: u32 = 136;
    pub const SELECT: u32 = 169;
    pub const I_EQUAL: u32 = 170;
    pub const SHIFT_RIGHT_LOGICAL: u32 = 194;
    pub const SHIFT_LEFT_LOGICAL: u32 = 196;
    pub const BITWISE_XOR: u32 = 198;
    pub const BITWISE_AND: u32 = 199;
    pub const EMIT_VERTEX: u32 = 218;
    pub const END_PRIMITIVE: u32 = 219;
    pub const EMIT_STREAM_VERTEX: u32 = 220;
    pub const END_STREAM_PRIMITIVE: u32 = 221;
    pub const ATOMIC_STORE: u32 = 228;
    pub const ATOMIC_EXCHANGE: u32 = 229;
    pub const ATOMIC_COMPARE_EXCHANGE: u32 = 230;
    pub const ATOMIC_COMPARE_EXCHANGE_WEAK: u32 = 231;
    pub const ATOMIC_OR: u32 = 241;
    pub const ATOMIC_XOR: u32 = 242;
    pub const PHI: u32 = 245;
    pub const LOOP_MERGE: u32 = 246;
    pub const SELECTION_MERGE: u32 = 247;
    pub const LABEL: u32 = 248;
    pub const BRANCH: u32 = 249;
    pub const BRANCH_CONDITIONAL: u32 = 250;
    pub const SWITCH: u32 = 251;
    pub const KILL: u32 = 252;
    pub const RETURN: u32 = 253;
    pub const RETURN_VALUE: u32 = 254;
    pub const UNREACHABLE: u32 = 255;
    pub const NO_LINE: u32 = 317;
    pub const DECORATE_ID: u32 = 332;
    pub const GROUP_ELECT: u32 = 333;
    pub const GROUP_ALL: u32 = 334;
    pub const GROUP_ANY: u32 = 335;
    pub const GROUP_ALL_EQUAL: u32 = 336;
    pub const GROUP_BROADCAST: u32 = 337;
    pub const GROUP_BROADCAST_FIRST: u32 = 338;
    pub const GROUP_BALLOT: u32 = 339;
    pub const GROUP_SHUFFLE: u32 = 345;
    pub const GROUP_SHUFFLE_XOR: u32 = 346;
    pub const GROUP_SHUFFLE_UP: u32 = 347;
    pub const GROUP_SHUFFLE_DOWN: u32 = 348;
    pub const GROUP_QUAD_BROADCAST: u32 = 365;
    pub const GROUP_QUAD_SWAP: u32 = 366;
    pub const TERMINATE_INVOCATION: u32 = 4416;
    pub const DEMOTE: u32 = 5380;
    pub const ATOMIC_F_MIN: u32 = 5614;
    pub const ATOMIC_F_MAX: u32 = 5615;
    pub const DECORATE_STRING: u32 = 5632;
    pub const MEMBER_DECORATE_STRING: u32 = 5633;
    pub const ATOMIC_F_ADD: u32 = 6035;
}

pub mod dec {
    pub const SPEC_ID: u32 = 1;
    /// `Block`. `fout::comps` and `gs_link` take it for `Component` (which is 31): see there.
    pub const BLOCK: u32 = 2;
    pub const BUFFER_BLOCK: u32 = 3;
    pub const ARRAY_STRIDE: u32 = 6;
    pub const BUILT_IN: u32 = 11;
    pub const FLAT: u32 = 14;
    pub const LOCATION: u32 = 30;
    pub const BINDING: u32 = 33;
    pub const DESCRIPTOR_SET: u32 = 34;
    pub const OFFSET: u32 = 35;
    pub const NO_CONTRACTION: u32 = 42;
    pub const NON_UNIFORM: u32 = 5300;
}

pub mod builtin {
    pub const POSITION: u32 = 0;
    pub const PRIMITIVE_ID: u32 = 7;
    pub const SAMPLE_MASK: u32 = 20;
    pub const FRAG_DEPTH: u32 = 22;
    pub const INSTANCE_INDEX: u32 = 43;
    pub const FRAG_STENCIL_REF: u32 = 5014;
}

/// Storage classes.
pub mod sc {
    pub const UNIFORM_CONSTANT: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const UNIFORM: u32 = 2;
    pub const OUTPUT: u32 = 3;
    pub const PRIVATE: u32 = 6;
    pub const IMAGE: u32 = 11;
    pub const STORAGE_BUFFER: u32 = 12;
    pub const PHYSICAL_STORAGE_BUFFER: u32 = 5349;
}

pub fn is_annotation(o: u32) -> bool {
    matches!(
        o,
        op::DECORATE
            | op::MEMBER_DECORATE
            | op::DECORATION_GROUP
            | op::GROUP_DECORATE
            | op::GROUP_MEMBER_DECORATE
            | op::DECORATE_ID
            | op::DECORATE_STRING
            | op::MEMBER_DECORATE_STRING
    )
}

/// Instructions that name an id without using its value: debug names, decorations, the interface.
pub fn is_naming(o: u32) -> bool {
    matches!(
        o,
        op::NAME | op::MEMBER_NAME | op::ENTRY_POINT | op::DECORATE | op::MEMBER_DECORATE | op::DECORATE_ID | op::DECORATE_STRING | op::MEMBER_DECORATE_STRING
    )
}

pub fn is_terminator(o: u32) -> bool {
    matches!(o, op::BRANCH | op::BRANCH_CONDITIONAL | op::SWITCH | op::KILL | op::RETURN | op::RETURN_VALUE | op::UNREACHABLE | op::TERMINATE_INVOCATION)
}

pub fn is_access_chain(o: u32) -> bool {
    matches!(o, op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN)
}

/// Function-body instructions without a result type; the rest have `[type, result]` in words 1 and 2.
pub fn has_no_result(o: u32) -> bool {
    matches!(
        o,
        op::STORE
            | op::BRANCH
            | op::BRANCH_CONDITIONAL
            | op::SWITCH
            | op::RETURN
            | op::RETURN_VALUE
            | op::KILL
            | op::UNREACHABLE
            | op::SELECTION_MERGE
            | op::LOOP_MERGE
            | op::LABEL
            | op::COPY_MEMORY
            | op::COPY_MEMORY_SIZED
            | op::IMAGE_WRITE
            | op::ATOMIC_STORE
            | op::TERMINATE_INVOCATION
            | op::FUNCTION_END
            | 224
            | 225
            | op::LINE
            | op::NO_LINE
            | op::DEMOTE
            | op::EMIT_VERTEX
            | op::END_PRIMITIVE
    )
}

/// The first word after an entry point's name (a word with a zero byte ends it), at most `len`.
pub fn after_name(words: &[u32]) -> usize {
    let len = words.len();
    let mut k = 3;
    while k < len && words[k].to_le_bytes().iter().all(|&b| b != 0) {
        k += 1;
    }
    (k + 1).min(len)
}
