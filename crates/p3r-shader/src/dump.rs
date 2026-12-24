//! The oracle's four dumps (DUMPS.md beside the corpus): plain structs, a parser and a writer. Writing a parsed dump gives the same bytes, so
//! a port stage can build these structs from its own data and compare text.

use std::fmt::{self, Write as _};
use std::str::FromStr;

#[derive(Debug)]
pub struct DumpError {
    pub line: usize,
    pub what: String,
}

impl fmt::Display for DumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "dump line {}: {}", self.line, self.what)
    }
}

impl std::error::Error for DumpError {}

#[derive(Debug, PartialEq)]
pub enum Dump {
    /// A: the decoded program.
    Decoded(Program),
    /// B: the IR as the instruction emitters leave it.
    Emitted(Ir),
    /// C: the IR after SSA, optimizations and transforms.
    Transformed(Ir),
    /// D: the structured program.
    Structured(Structured),
}

// ---- A

#[derive(Debug, Default, PartialEq)]
pub struct Program {
    pub local_memory_size: i32,
    pub size: i32,
    pub used_features: u32,
    pub clip_distances_written: u8,
    pub cb1_data_size: i32,
    /// Shader definitions: name, then its values as written.
    pub definitions: Vec<(String, Vec<String>)>,
    pub attributes: Vec<(String, String)>,
    pub functions: Vec<DecodedFunction>,
}

#[derive(Debug, PartialEq)]
pub struct DecodedFunction {
    pub address: u64,
    pub kind: String,
    pub blocks: Vec<DecodedBlock>,
}

#[derive(Debug, PartialEq)]
pub struct DecodedBlock {
    pub address: u64,
    pub end: u64,
    pub successors: Vec<u64>,
    pub predecessors: Vec<u64>,
    pub instructions: Vec<Instruction>,
}

#[derive(Debug, PartialEq)]
pub struct Instruction {
    pub address: u64,
    pub low: u64,
    pub high: u64,
    pub name: String,
    pub emitter: String,
    pub props: u32,
}

// ---- resources (B, C, D)

#[derive(Debug, Default, PartialEq)]
pub struct Resources {
    pub constant_buffers: Vec<Buffer>,
    pub storage_buffers: Vec<Buffer>,
    pub textures: Vec<Texture>,
    pub images: Vec<Texture>,
    pub local_memories: Vec<Memory>,
    pub shared_memories: Vec<Memory>,
    pub shared_spill: Option<SharedSpill>,
    pub physical_pointers: bool,
}

#[derive(Debug, PartialEq)]
pub struct Buffer {
    /// The dictionary key.
    pub key: i32,
    pub layout: String,
    pub set: i32,
    pub binding: i32,
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, PartialEq)]
pub struct Field {
    pub kind: u32,
    pub name: String,
    pub array_length: i32,
}

#[derive(Debug, PartialEq)]
pub struct Texture {
    pub key_set: i32,
    pub key_binding: i32,
    pub set: i32,
    pub binding: i32,
    pub name: String,
    pub sampler_type: u32,
    pub format: String,
    pub flags: u32,
    pub array_length: i32,
    pub separate: bool,
}

#[derive(Debug, PartialEq)]
pub struct Memory {
    pub key: i32,
    pub name: String,
    pub kind: u32,
    pub array_length: i32,
    pub zero_init: bool,
}

#[derive(Debug, PartialEq)]
pub struct SharedSpill {
    pub memory: i32,
    pub binding: i32,
    pub words: i32,
}

// ---- B and C

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegisterFile {
    Gpr,
    Predicate,
    Uniform,
    UniformPredicate,
    Shadow,
    Flag,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Operand {
    Local(u32),
    Label(u32),
    Constant(u32),
    ConstantBuffer {
        slot: u32,
        offset: u32,
    },
    Register(RegisterFile, u32),
    Argument(u32),
    Undefined,
    /// D only: an operand type the tree should not hold.
    Other(String, u32),
}

/// A use or a definition: an operation of the dump, or one that is in no list any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpRef {
    Listed(u32),
    Detached(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockRef {
    Index(u32),
    /// A block that is no longer in the function.
    Gone,
}

#[derive(Debug, PartialEq)]
pub struct Ir {
    pub used_features: u32,
    pub clip_distances_written: u8,
    pub functions: Vec<IrFunction>,
    /// In the order of their numbers.
    pub locals: Vec<Local>,
    pub resources: Resources,
}

#[derive(Debug, PartialEq)]
pub struct IrFunction {
    pub index: u32,
    /// "-" in B.
    pub name: String,
    pub returns_value: bool,
    pub in_arguments: u32,
    pub out_arguments: u32,
    pub body: Body,
}

#[derive(Debug, PartialEq)]
pub enum Body {
    /// B: the linear operation list.
    Linear(Vec<Node>),
    /// C: the control flow graph.
    Blocks(Vec<Block>),
}

#[derive(Debug, PartialEq)]
pub struct Block {
    pub index: u32,
    pub next: Option<BlockRef>,
    pub branch: Option<BlockRef>,
    pub predecessors: Vec<Option<BlockRef>>,
    pub immediate_dominator: Option<BlockRef>,
    pub dominance_frontiers: Vec<Option<BlockRef>>,
    pub nodes: Vec<Node>,
}

#[derive(Debug, PartialEq)]
pub enum Node {
    Operation(Operation),
    Comment {
        id: u32,
        text: String,
    },
    Phi {
        id: u32,
        destination: Option<Operand>,
        sources: Vec<(u32, Option<Operand>)>,
    },
}

#[derive(Debug, PartialEq)]
pub struct Operation {
    pub id: u32,
    pub inst: String,
    pub storage: String,
    pub force_precise: bool,
    pub index: i32,
    pub vector_count: i32,
    pub vector_word: i32,
    pub vector_group: i32,
    pub destinations: Vec<Option<Operand>>,
    pub sources: Vec<Option<Operand>>,
    /// Present on a texture operation.
    pub texture: Option<TextureInfo>,
}

#[derive(Debug, PartialEq)]
pub struct TextureInfo {
    pub sampler_type: u32,
    pub format: String,
    pub flags: u32,
    pub set: i32,
    pub binding: i32,
    pub sampler_set: i32,
    pub sampler_binding: i32,
}

#[derive(Debug, PartialEq)]
pub struct Local {
    pub number: u32,
    pub definition: Option<OpRef>,
    pub uses: Vec<OpRef>,
}

// ---- D

#[derive(Debug, PartialEq)]
pub struct Structured {
    pub used_features: u32,
    pub clip_distances_written: u8,
    pub helpers: u32,
    pub io_definitions: Vec<IoDefinition>,
    pub resources: Resources,
    pub functions: Vec<StructuredFunction>,
}

#[derive(Debug, PartialEq)]
pub struct IoDefinition {
    pub storage: String,
    pub variable: String,
    pub location: i32,
    pub component: i32,
}

#[derive(Debug, PartialEq)]
pub struct StructuredFunction {
    pub index: u32,
    pub name: String,
    pub return_type: u32,
    pub in_types: Vec<u32>,
    pub out_types: Vec<u32>,
    /// The locals set in its order: operand and variable type.
    pub locals: Vec<(Operand, u32)>,
    pub main: AstNode,
    pub def_use: Vec<DefUse>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Condition,
    Destination,
    Source,
}

#[derive(Debug, PartialEq)]
pub struct AstNode {
    pub id: u32,
    pub role: Role,
    pub kind: AstKind,
    pub children: Vec<AstNode>,
}

#[derive(Debug, PartialEq)]
pub enum AstKind {
    Block(String),
    Assignment,
    Operation {
        inst: String,
        storage: String,
        force_precise: bool,
        index: i32,
    },
    Texture {
        inst: String,
        index: i32,
        info: TextureInfo,
    },
    Variable {
        operand: Operand,
        var_type: u32,
    },
    Comment(String),
}

#[derive(Debug, PartialEq)]
pub struct DefUse {
    pub local: Operand,
    pub definitions: Vec<NodeRef>,
    pub uses: Vec<NodeRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeRef {
    Id(u32),
    Detached(u32),
}

// ---- words

/// A field of a record, as a value: how it is read and written.
trait Word: Sized {
    fn read(s: &str) -> Option<Self>;
    fn put(&self, out: &mut String);
}

macro_rules! decimal_words {
    ($($t:ty),*) => {$(
        impl Word for $t {
            fn read(s: &str) -> Option<Self> {
                <$t>::from_str(s).ok()
            }
            fn put(&self, out: &mut String) {
                let _ = write!(out, "{self}");
            }
        }
    )*};
}
decimal_words!(i32, u32, u8);

impl Word for bool {
    fn read(s: &str) -> Option<Self> {
        match s {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }
    fn put(&self, out: &mut String) {
        out.push(if *self { '1' } else { '0' });
    }
}

impl Word for String {
    fn read(s: &str) -> Option<Self> {
        Some(s.to_string())
    }
    fn put(&self, out: &mut String) {
        out.push_str(self);
    }
}

fn number(s: &str) -> Option<u32> {
    s.parse().ok()
}

impl Word for Operand {
    fn read(s: &str) -> Option<Self> {
        if s == "U" {
            return Some(Operand::Undefined);
        }
        if let Some((kind, value)) = s.split_once(':')
            && !kind.starts_with('c')
        {
            return Some(Operand::Other(
                kind.to_string(),
                u32::from_str_radix(value, 16).ok()?,
            ));
        }
        let (tag, rest) = s.split_at_checked(1)?;
        let file = |f| Some(Operand::Register(f, number(rest)?));
        match tag {
            "L" => Some(Operand::Local(number(rest)?)),
            "B" => Some(Operand::Label(number(rest)?)),
            "#" => Some(Operand::Constant(u32::from_str_radix(rest, 16).ok()?)),
            "c" => {
                let (slot, offset) = rest.split_once(':')?;
                Some(Operand::ConstantBuffer {
                    slot: number(slot)?,
                    offset: u32::from_str_radix(offset, 16).ok()?,
                })
            }
            "r" => file(RegisterFile::Gpr),
            "p" => file(RegisterFile::Predicate),
            "u" => file(RegisterFile::Uniform),
            "q" => file(RegisterFile::UniformPredicate),
            "s" => file(RegisterFile::Shadow),
            "f" => file(RegisterFile::Flag),
            "a" => Some(Operand::Argument(number(rest)?)),
            _ => None,
        }
    }

    fn put(&self, out: &mut String) {
        let _ = match self {
            Operand::Local(n) => write!(out, "L{n}"),
            Operand::Label(n) => write!(out, "B{n}"),
            Operand::Constant(v) => write!(out, "#{v:x}"),
            Operand::ConstantBuffer { slot, offset } => write!(out, "c{slot}:{offset:x}"),
            Operand::Register(file, n) => {
                let tag = match file {
                    RegisterFile::Gpr => 'r',
                    RegisterFile::Predicate => 'p',
                    RegisterFile::Uniform => 'u',
                    RegisterFile::UniformPredicate => 'q',
                    RegisterFile::Shadow => 's',
                    RegisterFile::Flag => 'f',
                };
                write!(out, "{tag}{n}")
            }
            Operand::Argument(n) => write!(out, "a{n}"),
            Operand::Undefined => write!(out, "U"),
            Operand::Other(kind, v) => write!(out, "{kind}:{v:x}"),
        };
    }
}

/// `-` for nothing.
impl<T: Word> Word for Option<T> {
    fn read(s: &str) -> Option<Self> {
        if s == "-" {
            Some(None)
        } else {
            T::read(s).map(Some)
        }
    }
    fn put(&self, out: &mut String) {
        match self {
            Some(v) => v.put(out),
            None => out.push('-'),
        }
    }
}

impl Word for OpRef {
    fn read(s: &str) -> Option<Self> {
        let (tag, rest) = s.split_at_checked(1)?;
        match tag {
            "o" => number(rest).map(OpRef::Listed),
            "x" => number(rest).map(OpRef::Detached),
            _ => None,
        }
    }
    fn put(&self, out: &mut String) {
        let _ = match self {
            OpRef::Listed(n) => write!(out, "o{n}"),
            OpRef::Detached(n) => write!(out, "x{n}"),
        };
    }
}

impl Word for NodeRef {
    fn read(s: &str) -> Option<Self> {
        match s.strip_prefix('x') {
            Some(rest) => number(rest).map(NodeRef::Detached),
            None => number(s).map(NodeRef::Id),
        }
    }
    fn put(&self, out: &mut String) {
        let _ = match self {
            NodeRef::Id(n) => write!(out, "{n}"),
            NodeRef::Detached(n) => write!(out, "x{n}"),
        };
    }
}

impl Word for BlockRef {
    fn read(s: &str) -> Option<Self> {
        if s == "x" {
            Some(BlockRef::Gone)
        } else {
            number(s).map(BlockRef::Index)
        }
    }
    fn put(&self, out: &mut String) {
        match self {
            BlockRef::Index(n) => n.put(out),
            BlockRef::Gone => out.push('x'),
        }
    }
}

/// A hex word.
struct Hex<T>(T);

impl Word for Hex<u32> {
    fn read(s: &str) -> Option<Self> {
        u32::from_str_radix(s, 16).ok().map(Hex)
    }
    fn put(&self, out: &mut String) {
        let _ = write!(out, "{:x}", self.0);
    }
}

impl Word for Hex<u64> {
    fn read(s: &str) -> Option<Self> {
        u64::from_str_radix(s, 16).ok().map(Hex)
    }
    fn put(&self, out: &mut String) {
        let _ = write!(out, "{:x}", self.0);
    }
}

/// `key:value`, as in a phi's sources.
impl Word for (u32, Option<Operand>) {
    fn read(s: &str) -> Option<Self> {
        let (block, operand) = s.split_once(':')?;
        Some((number(block)?, Word::read(operand)?))
    }
    fn put(&self, out: &mut String) {
        let _ = write!(out, "{}:", self.0);
        self.1.put(out);
    }
}

impl Word for Field {
    fn read(s: &str) -> Option<Self> {
        let mut parts = s.split(':');
        let field = Field {
            kind: u32::from_str_radix(parts.next()?, 16).ok()?,
            name: parts.next()?.to_string(),
            array_length: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(field)
    }
    fn put(&self, out: &mut String) {
        let _ = write!(out, "{:x}:{}:{}", self.kind, self.name, self.array_length);
    }
}

// ---- records

struct Lines<'a> {
    lines: std::iter::Peekable<std::str::Lines<'a>>,
    number: usize,
}

impl<'a> Lines<'a> {
    fn fail<T>(&self, what: impl Into<String>) -> Result<T, DumpError> {
        Err(DumpError {
            line: self.number,
            what: what.into(),
        })
    }

    /// The next record's tag, without taking the record.
    fn tag(&mut self) -> Option<&'a str> {
        self.lines.peek().map(|l| l.split(' ').next().unwrap_or(""))
    }

    fn record(&mut self) -> Result<Record<'a>, DumpError> {
        let line = self.lines.next();
        self.number += 1;
        match line {
            Some(rest) => {
                let mut record = Record {
                    rest,
                    number: self.number,
                };
                record.raw()?;
                Ok(record)
            }
            None => self.fail("unexpected end"),
        }
    }

    /// Every following record with this tag, each read whole.
    fn all<T>(
        &mut self,
        tag: &str,
        mut read: impl FnMut(&mut Record<'a>) -> Result<T, DumpError>,
    ) -> Result<Vec<T>, DumpError> {
        let mut out = Vec::new();
        while self.tag() == Some(tag) {
            let mut record = self.record()?;
            out.push(read(&mut record)?);
            record.end()?;
        }
        Ok(out)
    }

    fn one<T>(
        &mut self,
        tag: &str,
        read: impl FnOnce(&mut Record<'a>) -> Result<T, DumpError>,
    ) -> Result<T, DumpError> {
        if self.tag() != Some(tag) {
            self.number += 1;
            return self.fail(format!("expected a {tag} record"));
        }
        let mut record = self.record()?;
        let value = read(&mut record)?;
        record.end()?;
        Ok(value)
    }
}

struct Record<'a> {
    rest: &'a str,
    number: usize,
}

impl<'a> Record<'a> {
    fn fail<T>(&self, what: impl Into<String>) -> Result<T, DumpError> {
        Err(DumpError {
            line: self.number,
            what: what.into(),
        })
    }

    /// The next field as written (not for strings).
    fn raw(&mut self) -> Result<&'a str, DumpError> {
        if self.rest.is_empty() {
            return self.fail("missing field");
        }
        let (field, rest) = self.rest.split_once(' ').unwrap_or((self.rest, ""));
        self.rest = rest;
        Ok(field)
    }

    fn get<T: Word>(&mut self) -> Result<T, DumpError> {
        let field = self.raw()?;
        match T::read(field) {
            Some(v) => Ok(v),
            None => self.fail(format!("bad field {field}")),
        }
    }

    fn hex(&mut self) -> Result<u32, DumpError> {
        Ok(self.get::<Hex<u32>>()?.0)
    }

    fn address(&mut self) -> Result<u64, DumpError> {
        Ok(self.get::<Hex<u64>>()?.0)
    }

    fn list<T: Word>(&mut self) -> Result<Vec<T>, DumpError> {
        let field = self.raw()?;
        let Some(inner) = field.strip_prefix('[').and_then(|f| f.strip_suffix(']')) else {
            return self.fail(format!("expected a list, got {field}"));
        };
        if inner.is_empty() {
            return Ok(Vec::new());
        }
        inner
            .split(',')
            .map(|item| {
                T::read(item).map_or_else(|| self.fail(format!("bad list item {item}")), Ok)
            })
            .collect()
    }

    fn string(&mut self) -> Result<String, DumpError> {
        let Some(body) = self.rest.strip_prefix('"') else {
            return self.fail("expected a string");
        };
        let mut out = String::new();
        let mut chars = body.char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    let rest = &body[at + 1..];
                    self.rest = rest.strip_prefix(' ').unwrap_or(rest);
                    return Ok(out);
                }
                '\\' => out.push(match chars.next() {
                    Some((_, 'n')) => '\n',
                    Some((_, 'r')) => '\r',
                    Some((_, 't')) => '\t',
                    Some((_, 'u')) => {
                        let digits: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let unit = u32::from_str_radix(&digits, 16)
                            .ok()
                            .and_then(char::from_u32);
                        match unit {
                            Some(c) => c,
                            None => return self.fail("bad \\u escape"),
                        }
                    }
                    Some((_, c)) => c,
                    None => break,
                }),
                c => out.push(c),
            }
        }
        self.fail("unterminated string")
    }

    fn end(&self) -> Result<(), DumpError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            self.fail(format!("extra fields: {}", self.rest))
        }
    }
}

struct Writer(String);

impl Writer {
    fn record(&mut self, tag: &str) -> &mut Self {
        if !self.0.is_empty() {
            self.0.push('\n');
        }
        self.0.push_str(tag);
        self
    }

    fn put(&mut self, value: &impl Word) -> &mut Self {
        self.0.push(' ');
        value.put(&mut self.0);
        self
    }

    fn hex(&mut self, value: u32) -> &mut Self {
        self.put(&Hex(value))
    }

    fn address(&mut self, value: u64) -> &mut Self {
        self.put(&Hex(value))
    }

    fn list<'a, T: Word + 'a>(&mut self, items: impl IntoIterator<Item = &'a T>) -> &mut Self {
        self.0.push_str(" [");
        for (i, item) in items.into_iter().enumerate() {
            if i != 0 {
                self.0.push(',');
            }
            item.put(&mut self.0);
        }
        self.0.push(']');
        self
    }

    fn string(&mut self, s: &str) -> &mut Self {
        self.0.push_str(" \"");
        for c in s.chars() {
            match c {
                '\\' => self.0.push_str("\\\\"),
                '"' => self.0.push_str("\\\""),
                '\n' => self.0.push_str("\\n"),
                '\r' => self.0.push_str("\\r"),
                '\t' => self.0.push_str("\\t"),
                ' '..='~' => self.0.push(c),
                c => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        let _ = write!(self.0, "\\u{unit:04x}");
                    }
                }
            }
        }
        self.0.push('"');
        self
    }
}

// ---- reading and writing each dump

impl Program {
    fn read(lines: &mut Lines) -> Result<Self, DumpError> {
        let mut p = lines.one("prog", |r| {
            Ok(Program {
                local_memory_size: r.get()?,
                size: r.get()?,
                used_features: r.hex()?,
                clip_distances_written: r.get()?,
                cb1_data_size: r.get()?,
                ..Default::default()
            })
        })?;
        p.definitions = lines.all("def", |r| {
            let name = r.get()?;
            let mut values = Vec::new();
            while !r.rest.is_empty() {
                values.push(r.get()?);
            }
            Ok((name, values))
        })?;
        p.attributes = lines.all("attr", |r| Ok((r.get()?, r.get()?)))?;
        while lines.tag() == Some("func") {
            let (address, kind) = lines.one("func", |r| Ok((r.address()?, r.get()?)))?;
            let mut blocks = Vec::new();
            while lines.tag() == Some("block") {
                let mut block = lines.one("block", |r| {
                    Ok(DecodedBlock {
                        address: r.address()?,
                        end: r.address()?,
                        successors: r.list::<Hex<u64>>()?.into_iter().map(|h| h.0).collect(),
                        predecessors: r.list::<Hex<u64>>()?.into_iter().map(|h| h.0).collect(),
                        instructions: Vec::new(),
                    })
                })?;
                block.instructions = lines.all("inst", |r| {
                    Ok(Instruction {
                        address: r.address()?,
                        low: r.address()?,
                        high: r.address()?,
                        name: r.get()?,
                        emitter: r.get()?,
                        props: r.hex()?,
                    })
                })?;
                blocks.push(block);
            }
            p.functions.push(DecodedFunction {
                address,
                kind,
                blocks,
            });
        }
        Ok(p)
    }

    fn write(&self, w: &mut Writer) {
        w.record("prog")
            .put(&self.local_memory_size)
            .put(&self.size)
            .hex(self.used_features);
        w.put(&self.clip_distances_written).put(&self.cb1_data_size);
        for (name, values) in &self.definitions {
            w.record("def").put(name);
            for v in values {
                w.put(v);
            }
        }
        for (name, value) in &self.attributes {
            w.record("attr").put(name).put(value);
        }
        for f in &self.functions {
            w.record("func").address(f.address).put(&f.kind);
            for b in &f.blocks {
                let hex = |a: &[u64]| a.iter().map(|&a| Hex(a)).collect::<Vec<_>>();
                w.record("block")
                    .address(b.address)
                    .address(b.end)
                    .list(&hex(&b.successors))
                    .list(&hex(&b.predecessors));
                for i in &b.instructions {
                    w.record("inst").address(i.address);
                    // The two halves of the instruction keep their leading zeros.
                    let _ = write!(w.0, " {:016x} {:016x}", i.low, i.high);
                    w.put(&i.name).put(&i.emitter).hex(i.props);
                }
            }
        }
    }
}

impl Resources {
    fn read(lines: &mut Lines) -> Result<Self, DumpError> {
        fn buffer(r: &mut Record) -> Result<Buffer, DumpError> {
            Ok(Buffer {
                key: r.get()?,
                layout: r.get()?,
                set: r.get()?,
                binding: r.get()?,
                name: r.string()?,
                fields: r.list()?,
            })
        }
        fn texture(r: &mut Record) -> Result<Texture, DumpError> {
            Ok(Texture {
                key_set: r.get()?,
                key_binding: r.get()?,
                set: r.get()?,
                binding: r.get()?,
                name: r.string()?,
                sampler_type: r.hex()?,
                format: r.get()?,
                flags: r.hex()?,
                array_length: r.get()?,
                separate: r.get()?,
            })
        }
        fn memory(r: &mut Record) -> Result<Memory, DumpError> {
            Ok(Memory {
                key: r.get()?,
                name: r.string()?,
                kind: r.hex()?,
                array_length: r.get()?,
                zero_init: r.get()?,
            })
        }
        let constant_buffers = lines.all("cbuf", buffer)?;
        let storage_buffers = lines.all("sbuf", buffer)?;
        let textures = lines.all("texdef", texture)?;
        let images = lines.all("imgdef", texture)?;
        let local_memories = lines.all("lmem", memory)?;
        let shared_memories = lines.all("smem", memory)?;
        let shared_spill = lines
            .all("spill", |r| {
                Ok(SharedSpill {
                    memory: r.get()?,
                    binding: r.get()?,
                    words: r.get()?,
                })
            })?
            .pop();
        let physical_pointers = lines.one("phys", |r| r.get())?;
        Ok(Resources {
            constant_buffers,
            storage_buffers,
            textures,
            images,
            local_memories,
            shared_memories,
            shared_spill,
            physical_pointers,
        })
    }

    fn write(&self, w: &mut Writer) {
        for (tag, buffers) in [
            ("cbuf", &self.constant_buffers),
            ("sbuf", &self.storage_buffers),
        ] {
            for b in buffers {
                w.record(tag)
                    .put(&b.key)
                    .put(&b.layout)
                    .put(&b.set)
                    .put(&b.binding)
                    .string(&b.name)
                    .list(&b.fields);
            }
        }
        for (tag, textures) in [("texdef", &self.textures), ("imgdef", &self.images)] {
            for t in textures {
                w.record(tag)
                    .put(&t.key_set)
                    .put(&t.key_binding)
                    .put(&t.set)
                    .put(&t.binding)
                    .string(&t.name);
                w.hex(t.sampler_type)
                    .put(&t.format)
                    .hex(t.flags)
                    .put(&t.array_length)
                    .put(&t.separate);
            }
        }
        for (tag, memories) in [
            ("lmem", &self.local_memories),
            ("smem", &self.shared_memories),
        ] {
            for m in memories {
                w.record(tag)
                    .put(&m.key)
                    .string(&m.name)
                    .hex(m.kind)
                    .put(&m.array_length)
                    .put(&m.zero_init);
            }
        }
        if let Some(s) = &self.shared_spill {
            w.record("spill")
                .put(&s.memory)
                .put(&s.binding)
                .put(&s.words);
        }
        w.record("phys").put(&self.physical_pointers);
    }
}

fn node(lines: &mut Lines) -> Result<Node, DumpError> {
    let tag = lines.tag().unwrap_or("");
    let mut r = lines.record()?;
    let OpRef::Listed(id) = r.get()? else {
        return r.fail("an operation in a list has an o number");
    };
    let node = match tag {
        "comment" => Node::Comment {
            id,
            text: r.string()?,
        },
        "phi" => Node::Phi {
            id,
            destination: r.get()?,
            sources: r.list()?,
        },
        _ => {
            let mut op = Operation {
                id,
                inst: r.get()?,
                storage: r.get()?,
                force_precise: r.get()?,
                index: r.get()?,
                vector_count: r.get()?,
                vector_word: r.get()?,
                vector_group: r.get()?,
                destinations: r.list()?,
                sources: r.list()?,
                texture: None,
            };
            if tag == "tex" {
                op.texture = Some(TextureInfo {
                    sampler_type: r.hex()?,
                    format: r.get()?,
                    flags: r.hex()?,
                    set: r.get()?,
                    binding: r.get()?,
                    sampler_set: r.get()?,
                    sampler_binding: r.get()?,
                });
            }
            Node::Operation(op)
        }
    };
    r.end()?;
    Ok(node)
}

fn nodes(lines: &mut Lines) -> Result<Vec<Node>, DumpError> {
    let mut out = Vec::new();
    while matches!(lines.tag(), Some("op" | "tex" | "comment" | "phi")) {
        out.push(node(lines)?);
    }
    Ok(out)
}

fn write_nodes(nodes: &[Node], w: &mut Writer) {
    for n in nodes {
        match n {
            Node::Comment { id, text } => {
                w.record("comment").put(&OpRef::Listed(*id)).string(text);
            }
            Node::Phi {
                id,
                destination,
                sources,
            } => {
                w.record("phi")
                    .put(&OpRef::Listed(*id))
                    .put(destination)
                    .list(sources);
            }
            Node::Operation(op) => {
                w.record(if op.texture.is_some() { "tex" } else { "op" })
                    .put(&OpRef::Listed(op.id));
                w.put(&op.inst)
                    .put(&op.storage)
                    .put(&op.force_precise)
                    .put(&op.index);
                w.put(&op.vector_count)
                    .put(&op.vector_word)
                    .put(&op.vector_group);
                w.list(&op.destinations).list(&op.sources);
                if let Some(t) = &op.texture {
                    w.hex(t.sampler_type)
                        .put(&t.format)
                        .hex(t.flags)
                        .put(&t.set)
                        .put(&t.binding);
                    w.put(&t.sampler_set).put(&t.sampler_binding);
                }
            }
        }
    }
}

impl Ir {
    fn read(lines: &mut Lines, blocks: bool) -> Result<Self, DumpError> {
        let (used_features, clip_distances_written) =
            lines.one("feat", |r| Ok((r.hex()?, r.get()?)))?;
        let mut functions = Vec::new();
        while lines.tag() == Some("func") {
            let mut f = lines.one("func", |r| {
                Ok(IrFunction {
                    index: r.get()?,
                    name: r.get()?,
                    returns_value: r.get()?,
                    in_arguments: r.get()?,
                    out_arguments: r.get()?,
                    body: Body::Linear(Vec::new()),
                })
            })?;
            f.body = if blocks {
                let mut list = Vec::new();
                while lines.tag() == Some("block") {
                    let mut block = lines.one("block", |r| {
                        Ok(Block {
                            index: r.get()?,
                            next: r.get()?,
                            branch: r.get()?,
                            predecessors: r.list()?,
                            immediate_dominator: r.get()?,
                            dominance_frontiers: r.list()?,
                            nodes: Vec::new(),
                        })
                    })?;
                    block.nodes = nodes(lines)?;
                    list.push(block);
                }
                Body::Blocks(list)
            } else {
                Body::Linear(nodes(lines)?)
            };
            functions.push(f);
        }
        let locals = lines.all("local", |r| {
            let Operand::Local(number) = r.get()? else {
                return r.fail("expected a local");
            };
            Ok(Local {
                number,
                definition: r.get()?,
                uses: r.list()?,
            })
        })?;
        let resources = Resources::read(lines)?;
        Ok(Ir {
            used_features,
            clip_distances_written,
            functions,
            locals,
            resources,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.record("feat")
            .hex(self.used_features)
            .put(&self.clip_distances_written);
        for f in &self.functions {
            w.record("func")
                .put(&f.index)
                .put(&f.name)
                .put(&f.returns_value)
                .put(&f.in_arguments)
                .put(&f.out_arguments);
            match &f.body {
                Body::Linear(nodes) => write_nodes(nodes, w),
                Body::Blocks(blocks) => {
                    for b in blocks {
                        w.record("block")
                            .put(&b.index)
                            .put(&b.next)
                            .put(&b.branch)
                            .list(&b.predecessors);
                        w.put(&b.immediate_dominator).list(&b.dominance_frontiers);
                        write_nodes(&b.nodes, w);
                    }
                }
            }
        }
        for l in &self.locals {
            w.record("local")
                .put(&Operand::Local(l.number))
                .put(&l.definition)
                .list(&l.uses);
        }
        self.resources.write(w);
    }
}

/// The tree from its pre-order records: a record deeper than the node on top is its child.
fn tree(lines: &mut Lines) -> Result<AstNode, DumpError> {
    // The open nodes, each with the number of sources its record announced.
    let mut stack: Vec<(AstNode, Option<usize>)> = Vec::new();
    while lines.tag() == Some("n") {
        let mut r = lines.record()?;
        let id = r.get()?;
        let depth = r.get::<u32>()? as usize;
        let role = match r.raw()? {
            "c" => Role::Condition,
            "d" => Role::Destination,
            "s" => Role::Source,
            _ => return r.fail("unknown role"),
        };
        let mut count = None;
        let kind = match r.raw()? {
            "block" => AstKind::Block(r.get()?),
            "asg" => AstKind::Assignment,
            "op" => {
                let kind = AstKind::Operation {
                    inst: r.get()?,
                    storage: r.get()?,
                    force_precise: r.get()?,
                    index: r.get()?,
                };
                count = Some(r.get::<u32>()? as usize);
                kind
            }
            "tex" => {
                let inst = r.get()?;
                let index = r.get()?;
                let info = TextureInfo {
                    sampler_type: r.hex()?,
                    format: r.get()?,
                    flags: r.hex()?,
                    set: r.get()?,
                    binding: r.get()?,
                    sampler_set: r.get()?,
                    sampler_binding: r.get()?,
                };
                count = Some(r.get::<u32>()? as usize);
                AstKind::Texture { inst, index, info }
            }
            "var" => AstKind::Variable {
                operand: r.get()?,
                var_type: r.hex()?,
            },
            "comment" => AstKind::Comment(r.string()?),
            _ => return r.fail("unknown node kind"),
        };
        r.end()?;
        if depth > stack.len() || (depth == 0 && !stack.is_empty()) {
            return r.fail("depth out of order");
        }
        if !close(&mut stack, depth.max(1)) {
            return r.fail("an operation before this record has another number of sources");
        }
        stack.push((
            AstNode {
                id,
                role,
                kind,
                children: Vec::new(),
            },
            count,
        ));
    }
    if !close(&mut stack, 1) {
        return lines.fail("an operation has another number of sources");
    }
    match stack.pop() {
        Some((node, count)) if count.is_none_or(|c| c == node.children.len()) => Ok(node),
        Some(_) => lines.fail("an operation has another number of sources"),
        None => lines.fail("a function without a tree"),
    }
}

/// Moves finished nodes into their parents until `depth` nodes are open. False when a finished node has the wrong number of children.
fn close(stack: &mut Vec<(AstNode, Option<usize>)>, depth: usize) -> bool {
    while stack.len() > depth {
        let Some((node, count)) = stack.pop() else {
            break;
        };
        if count.is_some_and(|c| c != node.children.len()) {
            return false;
        }
        if let Some((parent, _)) = stack.last_mut() {
            parent.children.push(node);
        }
    }
    true
}

fn write_tree(node: &AstNode, depth: u32, w: &mut Writer) {
    let role = match node.role {
        Role::Condition => "c",
        Role::Destination => "d",
        Role::Source => "s",
    };
    w.record("n")
        .put(&node.id)
        .put(&depth)
        .put(&role.to_string());
    let sources = node.children.len() as u32;
    match &node.kind {
        AstKind::Block(kind) => {
            w.put(&"block".to_string()).put(kind);
        }
        AstKind::Assignment => {
            w.put(&"asg".to_string());
        }
        AstKind::Operation {
            inst,
            storage,
            force_precise,
            index,
        } => {
            w.put(&"op".to_string())
                .put(inst)
                .put(storage)
                .put(force_precise)
                .put(index)
                .put(&sources);
        }
        AstKind::Texture {
            inst,
            index,
            info: t,
        } => {
            w.put(&"tex".to_string())
                .put(inst)
                .put(index)
                .hex(t.sampler_type)
                .put(&t.format)
                .hex(t.flags);
            w.put(&t.set)
                .put(&t.binding)
                .put(&t.sampler_set)
                .put(&t.sampler_binding)
                .put(&sources);
        }
        AstKind::Variable { operand, var_type } => {
            w.put(&"var".to_string()).put(operand).hex(*var_type);
        }
        AstKind::Comment(text) => {
            w.put(&"comment".to_string()).string(text);
        }
    }
    for child in &node.children {
        write_tree(child, depth + 1, w);
    }
}

impl Structured {
    fn read(lines: &mut Lines) -> Result<Self, DumpError> {
        let (used_features, clip_distances_written) =
            lines.one("feat", |r| Ok((r.hex()?, r.get()?)))?;
        let helpers = lines.one("helpers", |r| r.hex())?;
        let io_definitions = lines.all("io", |r| {
            Ok(IoDefinition {
                storage: r.get()?,
                variable: r.get()?,
                location: r.get()?,
                component: r.get()?,
            })
        })?;
        let resources = Resources::read(lines)?;
        let mut functions = Vec::new();
        while lines.tag() == Some("func") {
            let (index, name, return_type, in_types, out_types) = lines.one("func", |r| {
                let hex = |v: Vec<Hex<u32>>| v.into_iter().map(|h| h.0).collect();
                Ok((r.get()?, r.get()?, r.hex()?, hex(r.list()?), hex(r.list()?)))
            })?;
            let locals = lines.all("local", |r| Ok((r.get()?, r.hex()?)))?;
            let main = tree(lines)?;
            let def_use = lines.all("du", |r| {
                Ok(DefUse {
                    local: r.get()?,
                    definitions: r.list()?,
                    uses: r.list()?,
                })
            })?;
            functions.push(StructuredFunction {
                index,
                name,
                return_type,
                in_types,
                out_types,
                locals,
                main,
                def_use,
            });
        }
        Ok(Structured {
            used_features,
            clip_distances_written,
            helpers,
            io_definitions,
            resources,
            functions,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.record("feat")
            .hex(self.used_features)
            .put(&self.clip_distances_written);
        w.record("helpers").hex(self.helpers);
        for io in &self.io_definitions {
            w.record("io")
                .put(&io.storage)
                .put(&io.variable)
                .put(&io.location)
                .put(&io.component);
        }
        self.resources.write(w);
        for f in &self.functions {
            let hex = |v: &[u32]| v.iter().map(|&v| Hex(v)).collect::<Vec<_>>();
            w.record("func")
                .put(&f.index)
                .put(&f.name)
                .hex(f.return_type)
                .list(&hex(&f.in_types))
                .list(&hex(&f.out_types));
            for (operand, var_type) in &f.locals {
                w.record("local").put(operand).hex(*var_type);
            }
            write_tree(&f.main, 0, w);
            for d in &f.def_use {
                w.record("du")
                    .put(&d.local)
                    .list(&d.definitions)
                    .list(&d.uses);
            }
        }
    }
}

impl Dump {
    pub fn parse(text: &str) -> Result<Dump, DumpError> {
        let mut lines = Lines {
            lines: text.lines().peekable(),
            number: 0,
        };
        let which = lines.one("p3r-dump", |r| {
            let which = r.raw()?;
            if r.get::<u32>()? != 1 {
                return r.fail("unknown dump version");
            }
            Ok(which.to_string())
        })?;
        let dump = match which.as_str() {
            "a" => Dump::Decoded(Program::read(&mut lines)?),
            "b" => Dump::Emitted(Ir::read(&mut lines, false)?),
            "c" => Dump::Transformed(Ir::read(&mut lines, true)?),
            "d" => Dump::Structured(Structured::read(&mut lines)?),
            _ => return lines.fail("unknown dump"),
        };
        if lines.tag().is_some() {
            lines.number += 1;
            return lines.fail("a record out of place");
        }
        Ok(dump)
    }

    pub fn write(&self) -> String {
        let mut w = Writer(String::new());
        let which = match self {
            Dump::Decoded(_) => "a",
            Dump::Emitted(_) => "b",
            Dump::Transformed(_) => "c",
            Dump::Structured(_) => "d",
        };
        w.record("p3r-dump").put(&which.to_string()).put(&1u32);
        match self {
            Dump::Decoded(p) => p.write(&mut w),
            Dump::Emitted(ir) | Dump::Transformed(ir) => ir.write(&mut w),
            Dump::Structured(s) => s.write(&mut w),
        }
        w.0.push('\n');
        w.0
    }
}
