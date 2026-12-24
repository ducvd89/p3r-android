use std::collections::HashMap;

use super::spec::*;

pub const VERSION_1_3: u32 = 0x0001_0300;
pub const VERSION_1_4: u32 = 0x0001_0400;

const MAGIC: u32 = 0x0723_0203;

/// A handle of something that can be referred to: a type, constant, variable, label, function or value.
/// It is not the SPIR-V id, which a label only gets when placed and a variable changes when added; `finish` writes the final one.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Id(u32);

/// A constant's value. The original keeps the C# static type of a literal and treats `3` (int) and `3u` (uint) as different
/// constants even under the same result type, so the variant matters.
#[derive(Clone, Copy, Debug)]
pub enum Literal {
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
}

impl Literal {
    /// Kind, raw bits (sign extended like the C# `(ulong)value`) and word count.
    fn parts(self) -> (u32, u64, usize) {
        match self {
            Literal::U32(v) => (0, v as u64, 1),
            Literal::I32(v) => (1, v as u64, 1),
            Literal::U64(v) => (2, v, 2),
            Literal::I64(v) => (3, v as u64, 2),
            Literal::F32(v) => (4, v.to_bits() as u64, 1),
            Literal::F64(v) => (5, v.to_bits(), 2),
        }
    }
}

macro_rules! literal_from {
    ($($t:ty => $v:ident,)*) => {$(
        impl From<$t> for Literal {
            fn from(v: $t) -> Self { Literal::$v(v) }
        }
    )*};
}
literal_from!(i32 => I32, u32 => U32, i64 => I64, u64 => U64, f32 => F32, f64 => F64,);

// The C# converts an enum to an int literal.
impl From<bool> for Literal {
    fn from(v: bool) -> Self {
        Literal::I32(v as i32)
    }
}
impl From<Scope> for Literal {
    fn from(v: Scope) -> Self {
        Literal::I32(v.0 as i32)
    }
}
impl From<MemorySemantics> for Literal {
    fn from(v: MemorySemantics) -> Self {
        Literal::I32(v.0 as i32)
    }
}

impl std::ops::BitOr for MemorySemantics {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }
}
impl std::ops::BitOr for ImageOperands {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }
}

/// One section of the module: words, and the positions that hold a handle still to be replaced by its id.
#[derive(Default)]
struct Section {
    words: Vec<u32>,
    refs: Vec<u32>,
}

impl Section {
    fn begin(&mut self, opcode: u16) -> Inst<'_> {
        let start = self.words.len();
        self.words.push(opcode as u32);
        Inst { s: self, start }
    }
}

/// An instruction being written; the word count goes into the first word when it is dropped.
struct Inst<'a> {
    s: &'a mut Section,
    start: usize,
}

impl Inst<'_> {
    fn id(&mut self, h: Id) -> &mut Self {
        self.s.refs.push(self.s.words.len() as u32);
        self.s.words.push(h.0);
        self
    }

    fn ids(&mut self, hs: &[Id]) -> &mut Self {
        for &h in hs {
            self.id(h);
        }
        self
    }

    fn word(&mut self, w: u32) -> &mut Self {
        self.s.words.push(w);
        self
    }

    fn words(&mut self, w: &[u32]) -> &mut Self {
        self.s.words.extend_from_slice(w);
        self
    }

    /// Nul terminated and padded to a word. The C# writes it as ASCII, one `?` per other UTF-16 unit.
    fn string(&mut self, text: &str) -> &mut Self {
        let mut w = 0u32;
        let mut n = 0;
        for c in text.encode_utf16() {
            let b = if c < 0x80 { c as u32 } else { '?' as u32 };
            w |= b << (8 * n);
            n += 1;
            if n == 4 {
                self.word(w);
                (w, n) = (0, 0);
            }
        }
        // Always a last word, all zero when the length is a multiple of four.
        self.word(w)
    }
}

impl Drop for Inst<'_> {
    fn drop(&mut self) {
        let count = self.s.words.len() - self.start;
        debug_assert!(count <= u16::MAX as usize, "instruction too long");
        self.s.words[self.start] |= (count as u32) << 16;
    }
}

enum Kind {
    /// A value, constant, ext import: nothing more to do.
    Plain,
    /// The result of an `OpConstant` (no other constant instruction).
    Constant,
    /// A type keeps its opcode and operand words: constants are deduplicated by the content of their type, not its id.
    Type(Box<[u32]>),
    Label,
    /// Made, not yet added to the module.
    Variable {
        ty: Id,
        storage: StorageClass,
        init: Option<Id>,
    },
    Function {
        ret: Id,
        control: FunctionControl,
        ty: Id,
    },
}

struct Node {
    /// 0 until assigned.
    spv_id: u32,
    kind: Kind,
}

pub struct Module {
    version: u32,
    bound: u32,
    nodes: Vec<Node>,
    capabilities: Vec<Capability>,
    extensions: Vec<String>,
    imports: Vec<(String, Id)>,
    addressing: AddressingModel,
    memory: Option<MemoryModel>,
    entry_points: Section,
    execution_modes: Section,
    debug: Section,
    annotations: Section,
    /// Types, constants and global variables. Each takes its id as it is appended, so the order here is the id order the C#
    /// gets by sorting.
    declarations: Section,
    code: Section,
    // Lookup only: never iterated, so their order cannot reach the output.
    types: HashMap<Vec<u32>, Id>,
    constants: HashMap<Vec<u32>, Id>,
}

/// Methods for the instructions of the form `result = op type id...`.
macro_rules! values {
    ($($name:ident = $op:ident($($a:ident),*);)*) => {$(
        #[allow(clippy::too_many_arguments)]
        pub fn $name(&mut self, result_type: Id, $($a: Id),*) -> Id {
            self.value(op::$op, result_type, &[$($a),*])
        }
    )*};
}

/// Methods for the instructions without a result.
macro_rules! statements {
    ($($name:ident = $op:ident($($a:ident),*);)*) => {$(
        pub fn $name(&mut self, $($a: Id),*) {
            self.code.begin(op::$op).ids(&[$($a),*]);
        }
    )*};
}

macro_rules! glsl {
    ($($name:ident = $n:literal($($a:ident),*);)*) => {$(
        pub fn $name(&mut self, result_type: Id, $($a: Id),*) -> Id {
            self.glsl(result_type, $n, &[$($a),*])
        }
    )*};
}

impl Module {
    pub fn new(version: u32) -> Self {
        Module {
            version,
            bound: 1,
            nodes: Vec::new(),
            capabilities: Vec::new(),
            extensions: Vec::new(),
            imports: Vec::new(),
            addressing: AddressingModel::LOGICAL,
            memory: None,
            entry_points: Section::default(),
            execution_modes: Section::default(),
            debug: Section::default(),
            annotations: Section::default(),
            declarations: Section::default(),
            code: Section::default(),
            types: HashMap::new(),
            constants: HashMap::new(),
        }
    }

    // Handles and ids.

    fn node(&mut self, spv_id: u32, kind: Kind) -> Id {
        let h = Id(self.nodes.len() as u32);
        self.nodes.push(Node { spv_id, kind });
        h
    }

    fn take_id(&mut self) -> u32 {
        let id = self.bound;
        self.bound += 1;
        id
    }

    fn new_result(&mut self) -> Id {
        let id = self.take_id();
        self.node(id, Kind::Plain)
    }

    // Module level.

    /// Repeats are written again, as in the C#.
    pub fn add_capability(&mut self, c: Capability) {
        self.capabilities.push(c);
    }

    pub fn add_extension(&mut self, name: &str) {
        self.extensions.push(name.to_owned());
    }

    pub fn set_memory_model(&mut self, addressing: AddressingModel, memory: MemoryModel) {
        self.addressing = addressing;
        self.memory = Some(memory);
    }

    /// One import per name; the first use takes the id.
    pub fn ext_inst_import(&mut self, name: &str) -> Id {
        if let Some(&(_, h)) = self.imports.iter().find(|(n, _)| n == name) {
            return h;
        }
        let h = self.new_result();
        self.imports.push((name.to_owned(), h));
        h
    }

    pub fn add_entry_point(
        &mut self,
        model: ExecutionModel,
        function: Id,
        name: &str,
        interface: &[Id],
    ) {
        let mut i = self.entry_points.begin(op::ENTRY_POINT);
        i.word(model.0).id(function).string(name).ids(interface);
    }

    pub fn add_execution_mode(&mut self, function: Id, mode: ExecutionMode, literals: &[u32]) {
        let mut i = self.execution_modes.begin(op::EXECUTION_MODE);
        i.id(function).word(mode.0).words(literals);
    }

    // Debug and annotations.

    pub fn name(&mut self, target: Id, name: &str) {
        self.debug.begin(op::NAME).id(target).string(name);
    }

    pub fn member_name(&mut self, ty: Id, member: u32, name: &str) {
        self.debug
            .begin(op::MEMBER_NAME)
            .id(ty)
            .word(member)
            .string(name);
    }

    pub fn decorate(&mut self, target: Id, decoration: Decoration, literals: &[u32]) {
        self.annotations
            .begin(op::DECORATE)
            .id(target)
            .word(decoration.0)
            .words(literals);
    }

    pub fn member_decorate(
        &mut self,
        ty: Id,
        member: u32,
        decoration: Decoration,
        literals: &[u32],
    ) {
        self.annotations
            .begin(op::MEMBER_DECORATE)
            .id(ty)
            .word(member)
            .word(decoration.0)
            .words(literals);
    }

    // Types. Equal content gives the same handle and takes no id.

    /// `key` is the opcode and the operands, handles as their index: a handle stands for one id, so this is the C#'s
    /// equality by id. A forced declaration replaces what later requests find.
    fn declare_type(&mut self, key: Vec<u32>, ids: std::ops::Range<usize>, force: bool) -> Id {
        if !force && let Some(&h) = self.types.get(&key) {
            return h;
        }
        let spv_id = self.take_id();
        let h = self.node(spv_id, Kind::Type(key.clone().into_boxed_slice()));
        let mut i = self.declarations.begin(key[0] as u16);
        i.id(h);
        for (n, &w) in key.iter().enumerate().skip(1) {
            if ids.contains(&n) {
                i.id(Id(w));
            } else {
                i.word(w);
            }
        }
        drop(i);
        self.types.insert(key, h);
        h
    }

    pub fn type_void(&mut self) -> Id {
        self.declare_type(vec![op::TYPE_VOID as u32], 0..0, false)
    }

    pub fn type_bool(&mut self) -> Id {
        self.declare_type(vec![op::TYPE_BOOL as u32], 0..0, false)
    }

    pub fn type_int(&mut self, width: u32, signed: bool) -> Id {
        self.declare_type(vec![op::TYPE_INT as u32, width, signed as u32], 0..0, false)
    }

    pub fn type_float(&mut self, width: u32) -> Id {
        self.declare_type(vec![op::TYPE_FLOAT as u32, width], 0..0, false)
    }

    pub fn type_s32(&mut self) -> Id {
        self.type_int(32, true)
    }

    pub fn type_u32(&mut self) -> Id {
        self.type_int(32, false)
    }

    pub fn type_f32(&mut self) -> Id {
        self.type_float(32)
    }

    pub fn type_f64(&mut self) -> Id {
        self.type_float(64)
    }

    pub fn type_vector(&mut self, component: Id, count: u32) -> Id {
        self.declare_type(
            vec![op::TYPE_VECTOR as u32, component.0, count],
            1..2,
            false,
        )
    }

    /// `sampled` is 1 for textures; the C# passes `AccessQualifier.ReadWrite` (2) for storage images.
    #[allow(clippy::too_many_arguments)]
    pub fn type_image(
        &mut self,
        sampled_type: Id,
        dim: Dim,
        depth: bool,
        arrayed: bool,
        multisampled: bool,
        sampled: u32,
        format: ImageFormat,
    ) -> Id {
        let key = vec![
            op::TYPE_IMAGE as u32,
            sampled_type.0,
            dim.0,
            depth as u32,
            arrayed as u32,
            multisampled as u32,
            sampled,
            format.0,
        ];
        self.declare_type(key, 1..2, false)
    }

    pub fn type_sampler(&mut self) -> Id {
        self.declare_type(vec![op::TYPE_SAMPLER as u32], 0..0, false)
    }

    pub fn type_sampled_image(&mut self, image: Id) -> Id {
        self.declare_type(vec![op::TYPE_SAMPLED_IMAGE as u32, image.0], 1..2, false)
    }

    pub fn type_array(&mut self, element: Id, length: Id) -> Id {
        self.declare_type(
            vec![op::TYPE_ARRAY as u32, element.0, length.0],
            1..3,
            false,
        )
    }

    /// A new array type even if an equal one exists (`forceIdAllocation: true`).
    pub fn type_array_unique(&mut self, element: Id, length: Id) -> Id {
        self.declare_type(vec![op::TYPE_ARRAY as u32, element.0, length.0], 1..3, true)
    }

    pub fn type_runtime_array(&mut self, element: Id) -> Id {
        self.declare_type(vec![op::TYPE_RUNTIME_ARRAY as u32, element.0], 1..2, false)
    }

    /// `unique` is the C#'s first argument, `forceIdAllocation`.
    pub fn type_struct(&mut self, unique: bool, members: &[Id]) -> Id {
        let mut key = vec![op::TYPE_STRUCT as u32];
        key.extend(members.iter().map(|m| m.0));
        let end = key.len();
        self.declare_type(key, 1..end, unique)
    }

    pub fn type_pointer(&mut self, storage: StorageClass, ty: Id) -> Id {
        self.declare_type(vec![op::TYPE_POINTER as u32, storage.0, ty.0], 2..3, false)
    }

    pub fn type_function(&mut self, return_type: Id, parameters: &[Id]) -> Id {
        let mut key = vec![op::TYPE_FUNCTION as u32, return_type.0];
        key.extend(parameters.iter().map(|p| p.0));
        let end = key.len();
        self.declare_type(key, 1..end, false)
    }

    // Constants. Equal opcode, operands and result type content give the same handle.

    fn declare_constant(
        &mut self,
        opcode: u16,
        result_type: Id,
        literal: &[u32],
        tag: u32,
        parts: &[Id],
    ) -> Id {
        let mut key = vec![opcode as u32, tag, literal.len() as u32];
        key.extend_from_slice(literal);
        key.push(parts.len() as u32);
        key.extend(parts.iter().map(|p| p.0));
        match self.nodes.get(result_type.0 as usize).map(|n| &n.kind) {
            Some(Kind::Type(content)) => key.extend_from_slice(content),
            _ => debug_assert!(false, "a constant's result type must be a type"),
        }
        if let Some(&h) = self.constants.get(&key) {
            return h;
        }
        let h = self.new_result();
        self.declarations
            .begin(opcode)
            .id(result_type)
            .id(h)
            .words(literal)
            .ids(parts);
        self.constants.insert(key, h);
        h
    }

    pub fn constant(&mut self, result_type: Id, value: impl Into<Literal>) -> Id {
        let (tag, bits, n) = value.into().parts();
        let words = [bits as u32, (bits >> 32) as u32];
        let h = self.declare_constant(op::CONSTANT, result_type, &words[..n], tag, &[]);
        if let Some(node) = self.nodes.get_mut(h.0 as usize) {
            node.kind = Kind::Constant;
        }
        h
    }

    /// Whether `value` is the result of an `OpConstant`.
    pub fn is_constant(&self, value: Id) -> bool {
        self.nodes
            .get(value.0 as usize)
            .is_some_and(|n| matches!(n.kind, Kind::Constant))
    }

    pub fn constant_true(&mut self, result_type: Id) -> Id {
        self.declare_constant(op::CONSTANT_TRUE, result_type, &[], 0, &[])
    }

    pub fn constant_false(&mut self, result_type: Id) -> Id {
        self.declare_constant(op::CONSTANT_FALSE, result_type, &[], 0, &[])
    }

    pub fn constant_null(&mut self, result_type: Id) -> Id {
        self.declare_constant(op::CONSTANT_NULL, result_type, &[], 0, &[])
    }

    pub fn constant_composite(&mut self, result_type: Id, parts: &[Id]) -> Id {
        self.declare_constant(op::CONSTANT_COMPOSITE, result_type, &[], 0, parts)
    }

    // Variables, functions and labels: made first, placed later.

    /// Takes an id now, and another when added: the C# burns the first one.
    pub fn variable(
        &mut self,
        pointer_type: Id,
        storage: StorageClass,
        initializer: Option<Id>,
    ) -> Id {
        let id = self.take_id();
        self.node(
            id,
            Kind::Variable {
                ty: pointer_type,
                storage,
                init: initializer,
            },
        )
    }

    pub fn add_global_variable(&mut self, variable: Id) {
        self.place_variable(variable, true);
    }

    pub fn add_local_variable(&mut self, variable: Id) {
        self.place_variable(variable, false);
    }

    fn place_variable(&mut self, h: Id, global: bool) {
        let id = self.take_id();
        let Some(node) = self.nodes.get_mut(h.0 as usize) else {
            return;
        };
        let Kind::Variable { ty, storage, init } = node.kind else {
            debug_assert!(false, "not an unplaced variable");
            return;
        };
        node.spv_id = id;
        node.kind = Kind::Plain;
        let section = if global {
            &mut self.declarations
        } else {
            &mut self.code
        };
        let mut i = section.begin(op::VARIABLE);
        i.id(ty).id(h).word(storage.0);
        if let Some(init) = init {
            i.id(init);
        }
    }

    pub fn label(&mut self) -> Id {
        self.node(0, Kind::Label)
    }

    /// Places a label, which gets its id here; branches may already refer to it.
    pub fn add_label(&mut self, label: Id) {
        let id = self.take_id();
        let Some(node) = self.nodes.get_mut(label.0 as usize) else {
            return;
        };
        debug_assert!(
            matches!(node.kind, Kind::Label) && node.spv_id == 0,
            "not a fresh label"
        );
        node.spv_id = id;
        self.code.begin(op::LABEL).id(label);
    }

    /// Takes the id now; `add_function` writes it.
    pub fn function(&mut self, return_type: Id, control: FunctionControl, function_type: Id) -> Id {
        let id = self.take_id();
        self.node(
            id,
            Kind::Function {
                ret: return_type,
                control,
                ty: function_type,
            },
        )
    }

    pub fn add_function(&mut self, function: Id) {
        let Some(&Node {
            kind: Kind::Function { ret, control, ty },
            ..
        }) = self.nodes.get(function.0 as usize)
        else {
            debug_assert!(false, "not a function");
            return;
        };
        self.code
            .begin(op::FUNCTION)
            .id(ret)
            .id(function)
            .word(control.0)
            .id(ty);
    }

    // Function bodies.

    fn value(&mut self, opcode: u16, result_type: Id, operands: &[Id]) -> Id {
        let h = self.new_result();
        self.code.begin(opcode).id(result_type).id(h).ids(operands);
        h
    }

    pub fn function_parameter(&mut self, result_type: Id) -> Id {
        self.value(op::FUNCTION_PARAMETER, result_type, &[])
    }

    pub fn function_call(&mut self, result_type: Id, function: Id, arguments: &[Id]) -> Id {
        let h = self.new_result();
        self.code
            .begin(op::FUNCTION_CALL)
            .id(result_type)
            .id(h)
            .id(function)
            .ids(arguments);
        h
    }

    pub fn access_chain(&mut self, result_type: Id, base: Id, indexes: &[Id]) -> Id {
        let h = self.new_result();
        self.code
            .begin(op::ACCESS_CHAIN)
            .id(result_type)
            .id(h)
            .id(base)
            .ids(indexes);
        h
    }

    pub fn array_length(&mut self, result_type: Id, structure: Id, member: u32) -> Id {
        let h = self.new_result();
        self.code
            .begin(op::ARRAY_LENGTH)
            .id(result_type)
            .id(h)
            .id(structure)
            .word(member);
        h
    }

    pub fn load(&mut self, result_type: Id, pointer: Id) -> Id {
        self.value(op::LOAD, result_type, &[pointer])
    }

    /// A load with `MemoryAccess::ALIGNED` and its alignment (physical storage pointers).
    pub fn load_aligned(&mut self, result_type: Id, pointer: Id, alignment: u32) -> Id {
        let h = self.new_result();
        let mut i = self.code.begin(op::LOAD);
        i.id(result_type)
            .id(h)
            .id(pointer)
            .word(MemoryAccess::ALIGNED.0)
            .word(alignment);
        h
    }

    pub fn store(&mut self, pointer: Id, object: Id) {
        self.code.begin(op::STORE).id(pointer).id(object);
    }

    pub fn store_aligned(&mut self, pointer: Id, object: Id, alignment: u32) {
        let mut i = self.code.begin(op::STORE);
        i.id(pointer)
            .id(object)
            .word(MemoryAccess::ALIGNED.0)
            .word(alignment);
    }

    pub fn composite_construct(&mut self, result_type: Id, parts: &[Id]) -> Id {
        self.value(op::COMPOSITE_CONSTRUCT, result_type, parts)
    }

    pub fn composite_extract(&mut self, result_type: Id, composite: Id, indexes: &[u32]) -> Id {
        let h = self.new_result();
        self.code
            .begin(op::COMPOSITE_EXTRACT)
            .id(result_type)
            .id(h)
            .id(composite)
            .words(indexes);
        h
    }

    pub fn vector_shuffle(&mut self, result_type: Id, a: Id, b: Id, components: &[u32]) -> Id {
        let h = self.new_result();
        self.code
            .begin(op::VECTOR_SHUFFLE)
            .id(result_type)
            .id(h)
            .id(a)
            .id(b)
            .words(components);
        h
    }

    /// `operands` are (value, label) pairs, flattened. Labels may be placed later.
    pub fn phi(&mut self, result_type: Id, operands: &[Id]) -> Id {
        self.value(op::PHI, result_type, operands)
    }

    /// Image instructions whose operand mask is always written (0 too), followed by its ids.
    fn image_op(
        &mut self,
        opcode: u16,
        result_type: Id,
        args: &[Id],
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        let h = self.new_result();
        self.code
            .begin(opcode)
            .id(result_type)
            .id(h)
            .ids(args)
            .word(mask.0)
            .ids(ids);
        h
    }

    pub fn image_sample_implicit_lod(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_SAMPLE_IMPLICIT_LOD,
            rt,
            &[sampled, coord],
            mask,
            ids,
        )
    }

    pub fn image_sample_explicit_lod(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_SAMPLE_EXPLICIT_LOD,
            rt,
            &[sampled, coord],
            mask,
            ids,
        )
    }

    pub fn image_sample_dref_implicit_lod(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        dref: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_SAMPLE_DREF_IMPLICIT_LOD,
            rt,
            &[sampled, coord, dref],
            mask,
            ids,
        )
    }

    pub fn image_sample_dref_explicit_lod(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        dref: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_SAMPLE_DREF_EXPLICIT_LOD,
            rt,
            &[sampled, coord, dref],
            mask,
            ids,
        )
    }

    pub fn image_fetch(
        &mut self,
        rt: Id,
        image: Id,
        coord: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(op::IMAGE_FETCH, rt, &[image, coord], mask, ids)
    }

    pub fn image_gather(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        component: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_GATHER,
            rt,
            &[sampled, coord, component],
            mask,
            ids,
        )
    }

    pub fn image_dref_gather(
        &mut self,
        rt: Id,
        sampled: Id,
        coord: Id,
        dref: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(
            op::IMAGE_DREF_GATHER,
            rt,
            &[sampled, coord, dref],
            mask,
            ids,
        )
    }

    pub fn image_read(
        &mut self,
        rt: Id,
        image: Id,
        coord: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) -> Id {
        self.image_op(op::IMAGE_READ, rt, &[image, coord], mask, ids)
    }

    pub fn image_write(
        &mut self,
        image: Id,
        coord: Id,
        texel: Id,
        mask: ImageOperands,
        ids: &[Id],
    ) {
        let mut i = self.code.begin(op::IMAGE_WRITE);
        i.id(image).id(coord).id(texel).word(mask.0).ids(ids);
    }

    pub fn loop_merge(&mut self, merge: Id, continue_target: Id, control: LoopControl) {
        self.code
            .begin(op::LOOP_MERGE)
            .id(merge)
            .id(continue_target)
            .word(control.0);
    }

    pub fn selection_merge(&mut self, merge: Id, control: SelectionControl) {
        self.code
            .begin(op::SELECTION_MERGE)
            .id(merge)
            .word(control.0);
    }

    fn glsl(&mut self, result_type: Id, number: u32, operands: &[Id]) -> Id {
        // The C# evaluates the import argument before the call takes the result's id.
        let set = self.ext_inst_import("GLSL.std.450");
        let h = self.new_result();
        self.code
            .begin(op::EXT_INST)
            .id(result_type)
            .id(h)
            .id(set)
            .word(number)
            .ids(operands);
        h
    }

    glsl! {
        glsl_round_even = 2(x); glsl_trunc = 3(x); glsl_f_abs = 4(x); glsl_s_abs = 5(x); glsl_floor = 8(x);
        glsl_ceil = 9(x); glsl_sin = 13(x); glsl_cos = 14(x); glsl_exp2 = 29(x); glsl_log2 = 30(x); glsl_sqrt = 31(x);
        glsl_inverse_sqrt = 32(x); glsl_f_min = 37(x, y); glsl_u_min = 38(x, y); glsl_s_min = 39(x, y);
        glsl_f_max = 40(x, y); glsl_u_max = 41(x, y); glsl_s_max = 42(x, y); glsl_f_clamp = 43(x, lo, hi);
        glsl_u_clamp = 44(x, lo, hi); glsl_s_clamp = 45(x, lo, hi); glsl_fma = 50(a, b, c);
        glsl_pack_half2x16 = 58(v); glsl_pack_double2x32 = 59(v); glsl_unpack_half2x16 = 62(v);
        glsl_unpack_double2x32 = 65(v); glsl_find_i_lsb = 73(v); glsl_find_s_msb = 74(v); glsl_find_u_msb = 75(v);
    }

    values! {
        image_texel_pointer = IMAGE_TEXEL_POINTER(image, coordinate, sample);
        sampled_image = SAMPLED_IMAGE(image, sampler);
        image = IMAGE(sampled_image);
        image_query_size_lod = IMAGE_QUERY_SIZE_LOD(image, lod);
        image_query_size = IMAGE_QUERY_SIZE(image);
        image_query_lod = IMAGE_QUERY_LOD(sampled_image, coordinate);
        image_query_levels = IMAGE_QUERY_LEVELS(image);
        image_query_samples = IMAGE_QUERY_SAMPLES(image);
        convert_f_to_u = CONVERT_F_TO_U(x);
        convert_f_to_s = CONVERT_F_TO_S(x);
        convert_s_to_f = CONVERT_S_TO_F(x);
        convert_u_to_f = CONVERT_U_TO_F(x);
        f_convert = F_CONVERT(x);
        convert_u_to_ptr = CONVERT_U_TO_PTR(x);
        bitcast = BITCAST(x);
        vector_extract_dynamic = VECTOR_EXTRACT_DYNAMIC(vector, index);
        s_negate = S_NEGATE(x);
        f_negate = F_NEGATE(x);
        iadd = I_ADD(a, b);
        fadd = F_ADD(a, b);
        isub = I_SUB(a, b);
        fsub = F_SUB(a, b);
        imul = I_MUL(a, b);
        fmul = F_MUL(a, b);
        udiv = U_DIV(a, b);
        sdiv = S_DIV(a, b);
        fdiv = F_DIV(a, b);
        umod = U_MOD(a, b);
        fmod = F_MOD(a, b);
        umul_extended = U_MUL_EXTENDED(a, b);
        smul_extended = S_MUL_EXTENDED(a, b);
        shift_right_logical = SHIFT_RIGHT_LOGICAL(base, shift);
        shift_right_arithmetic = SHIFT_RIGHT_ARITHMETIC(base, shift);
        shift_left_logical = SHIFT_LEFT_LOGICAL(base, shift);
        bitwise_or = BITWISE_OR(a, b);
        bitwise_xor = BITWISE_XOR(a, b);
        bitwise_and = BITWISE_AND(a, b);
        not = NOT(x);
        bit_field_insert = BIT_FIELD_INSERT(base, insert, offset, count);
        bit_field_s_extract = BIT_FIELD_S_EXTRACT(base, offset, count);
        bit_field_u_extract = BIT_FIELD_U_EXTRACT(base, offset, count);
        bit_reverse = BIT_REVERSE(x);
        bit_count = BIT_COUNT(x);
        all = ALL(vector);
        is_nan = IS_NAN(x);
        logical_not_equal = LOGICAL_NOT_EQUAL(a, b);
        logical_or = LOGICAL_OR(a, b);
        logical_and = LOGICAL_AND(a, b);
        logical_not = LOGICAL_NOT(x);
        select = SELECT(condition, a, b);
        iequal = I_EQUAL(a, b);
        inot_equal = I_NOT_EQUAL(a, b);
        ugreater_than = U_GREATER_THAN(a, b);
        sgreater_than = S_GREATER_THAN(a, b);
        ugreater_than_equal = U_GREATER_THAN_EQUAL(a, b);
        sgreater_than_equal = S_GREATER_THAN_EQUAL(a, b);
        uless_than = U_LESS_THAN(a, b);
        sless_than = S_LESS_THAN(a, b);
        uless_than_equal = U_LESS_THAN_EQUAL(a, b);
        sless_than_equal = S_LESS_THAN_EQUAL(a, b);
        ford_equal = F_ORD_EQUAL(a, b);
        ford_not_equal = F_ORD_NOT_EQUAL(a, b);
        ford_less_than = F_ORD_LESS_THAN(a, b);
        ford_greater_than = F_ORD_GREATER_THAN(a, b);
        ford_less_than_equal = F_ORD_LESS_THAN_EQUAL(a, b);
        ford_greater_than_equal = F_ORD_GREATER_THAN_EQUAL(a, b);
        dpdx = D_PDX(p);
        dpdy = D_PDY(p);
        atomic_exchange = ATOMIC_EXCHANGE(pointer, scope, semantics, value);
        atomic_compare_exchange = ATOMIC_COMPARE_EXCHANGE(pointer, scope, equal, unequal, value, comparator);
        atomic_iincrement = ATOMIC_I_INCREMENT(pointer, scope, semantics);
        atomic_idecrement = ATOMIC_I_DECREMENT(pointer, scope, semantics);
        atomic_iadd = ATOMIC_I_ADD(pointer, scope, semantics, value);
        atomic_smin = ATOMIC_S_MIN(pointer, scope, semantics, value);
        atomic_umin = ATOMIC_U_MIN(pointer, scope, semantics, value);
        atomic_smax = ATOMIC_S_MAX(pointer, scope, semantics, value);
        atomic_umax = ATOMIC_U_MAX(pointer, scope, semantics, value);
        atomic_and = ATOMIC_AND(pointer, scope, semantics, value);
        atomic_or = ATOMIC_OR(pointer, scope, semantics, value);
        atomic_xor = ATOMIC_XOR(pointer, scope, semantics, value);
        group_non_uniform_all = GROUP_NON_UNIFORM_ALL(scope, predicate);
        group_non_uniform_any = GROUP_NON_UNIFORM_ANY(scope, predicate);
        group_non_uniform_all_equal = GROUP_NON_UNIFORM_ALL_EQUAL(scope, value);
        group_non_uniform_ballot = GROUP_NON_UNIFORM_BALLOT(scope, predicate);
        group_non_uniform_shuffle = GROUP_NON_UNIFORM_SHUFFLE(scope, value, id);
        group_non_uniform_shuffle_xor = GROUP_NON_UNIFORM_SHUFFLE_XOR(scope, value, mask);
        group_non_uniform_shuffle_up = GROUP_NON_UNIFORM_SHUFFLE_UP(scope, value, delta);
        group_non_uniform_shuffle_down = GROUP_NON_UNIFORM_SHUFFLE_DOWN(scope, value, delta);
    }

    statements! {
        branch = BRANCH(target);
        branch_conditional = BRANCH_CONDITIONAL(condition, if_true, if_false);
        kill = KILL();
        ret = RETURN();
        return_value = RETURN_VALUE(value);
        function_end = FUNCTION_END();
        emit_vertex = EMIT_VERTEX();
        end_primitive = END_PRIMITIVE();
        control_barrier = CONTROL_BARRIER(execution, scope, semantics);
        memory_barrier = MEMORY_BARRIER(scope, semantics);
        begin_invocation_interlock = BEGIN_INVOCATION_INTERLOCK_EXT();
        end_invocation_interlock = END_INVOCATION_INTERLOCK_EXT();
    }

    /// The module's words: header, then the sections in the order of the SPIR-V logical layout.
    pub fn finish(self) -> Vec<u32> {
        let mut out = vec![MAGIC, self.version, 0, self.bound, 0];

        let mut head = Section::default();
        for c in &self.capabilities {
            head.begin(op::CAPABILITY).word(c.0);
        }
        for e in &self.extensions {
            head.begin(op::EXTENSION).string(e);
        }
        for (name, h) in &self.imports {
            head.begin(op::EXT_INST_IMPORT).id(*h).string(name);
        }
        // The C# starts from Logical / Simple (0).
        head.begin(op::MEMORY_MODEL)
            .word(self.addressing.0)
            .word(self.memory.map_or(0, |m| m.0));

        for s in [
            &head,
            &self.entry_points,
            &self.execution_modes,
            &self.debug,
            &self.annotations,
            &self.declarations,
            &self.code,
        ] {
            let base = out.len();
            out.extend_from_slice(&s.words);
            for &at in &s.refs {
                let word = &mut out[base + at as usize];
                let id = self.nodes.get(*word as usize).map_or(0, |n| n.spv_id);
                debug_assert!(id != 0, "a reference to something never placed");
                *word = id;
            }
        }
        out
    }
}
