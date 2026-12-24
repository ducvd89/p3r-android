//! The Ampere decoder: the program as functions of basic blocks of instructions (DecodedProgram, DecodedFunction, Block, InstOp) and
//! `Translator.DecodeShader`. Blocks are an arena per function, in address order; `BlockId` indexes it.

mod ampere;
mod op;
mod table;

pub use ampere::{ampere_target, decode_ampere};
pub use op::{AmpereOp, Register, RegisterType, register_consts};
pub use table::{Entry, InstEmitter, InstName};

use std::collections::HashMap;
use std::fmt;

use crate::accessor::Accessor;
use crate::defs::{AttributeUsage, IoUsage, ShaderDefinitions, ShaderHeader};
use crate::types::{FeatureFlags, TranslationFlags};
use crate::types::ShaderStage;

pub const AMPERE_INST_SIZE: u64 = 16;
const AMPERE_HEADER_SIZE: u64 = 0x80;

#[derive(Debug, PartialEq)]
pub struct DecodeError(pub String);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

pub(crate) fn fail<T>(what: impl Into<String>) -> Result<T, DecodeError> {
    Err(DecodeError(what.into()))
}

/// The opcodes the decoder and the emitters name (`AmpereOpcodes`).
pub mod opcodes {
    pub const BRA: u16 = 0x947;
    pub const BRX: u16 = 0x949;
    /// BRX on a uniform register.
    pub const BRXU: u16 = 0x958;
    pub const EXIT: u16 = 0x94d;
    pub const KILL: u16 = 0x95b;
    pub const RET: u16 = 0x950;
    pub const CALL: u16 = 0x944;
    pub const IPA: u16 = 0x326;
    pub const IPA_IDX: u16 = 0x526;
    pub const ALD: u16 = 0x321;
    pub const AST: u16 = 0x322;
    pub const LDC: u16 = 0xb82;
    pub const LDL: u16 = 0x983;
}

/// The bits of `InstProps` that the Ampere table sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct InstProps(pub u16);

impl InstProps {
    pub const NONE: Self = Self(0);
    pub const TEX: Self = Self(1 << 12);
    pub const BRA: Self = Self(1 << 14);

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

pub fn lookup(opcode: u16) -> Option<Entry> {
    table::exact(opcode).or_else(|| table::alu(opcode & 0x1ff))
}

/// Whether a uniform-datapath instruction: its guard names a uniform predicate.
pub fn has_uniform_guard(opcode: u16) -> bool {
    lookup(opcode).is_some_and(|e| e.uniform_guard)
}

pub fn writes_rd(opcode: u16) -> bool {
    lookup(opcode).is_none_or(|e| e.writes_rd)
}

/// Whether the instruction reads a constant buffer word with its bank in bits 54..59.
pub fn reads_constant_bank(x: AmpereOp) -> bool {
    if matches!(x.opcode(), opcodes::LDC | 0xab9 | 0xabb) {
        return true;
    }
    table::exact(x.opcode()).is_none()
        && table::alu(x.opcode() & 0x1ff).is_some_and(|e| !e.uniform_guard)
        && matches!(x.form(), 3 | 5)
}

/// One decoded instruction. The default is the C#'s `default(InstOp)`, the last op of an empty block.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct InstOp {
    pub address: u64,
    pub lo: u64,
    pub hi: u64,
    pub name: InstName,
    pub emitter: Option<InstEmitter>,
    pub props: InstProps,
}

impl InstOp {
    /// `AmpereTable.GetOp`.
    pub fn decode(address: u64, lo: u64, hi: u64) -> Self {
        let (name, emitter, props) = match lookup((lo & 0xfff) as u16) {
            Some(e) => (e.name, e.emitter, e.props),
            None => (
                InstName::Invalid,
                InstEmitter::AUnsupported,
                InstProps::NONE,
            ),
        };
        Self {
            address,
            lo,
            hi,
            name,
            emitter: Some(emitter),
            props,
        }
    }

    pub fn ampere(self) -> AmpereOp {
        AmpereOp::new(self.lo, self.hi)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

impl BlockId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug)]
pub struct Block {
    pub address: u64,
    pub end_address: u64,
    pub predecessors: Vec<BlockId>,
    pub successors: Vec<BlockId>,
    pub op_codes: Vec<InstOp>,
}

impl Block {
    pub fn new(address: u64) -> Self {
        Self {
            address,
            end_address: 0,
            predecessors: Vec::new(),
            successors: Vec::new(),
            op_codes: Vec::new(),
        }
    }

    pub fn last_op(&self) -> InstOp {
        self.op_codes.last().copied().unwrap_or_default()
    }

    /// Whether execution can go on to the block after it (`HasNext`).
    pub fn has_next(&self) -> bool {
        !self.op_codes.is_empty() && !is_unconditional_branch(self.last_op())
    }
}

/// Whether execution never continues at the next instruction.
pub fn is_unconditional_branch(op: InstOp) -> bool {
    op.props.has(InstProps::BRA) && ampere::is_unconditional_ampere(op.ampere())
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum FunctionType {
    User = 0,
    Unused = 1,
    BuiltInFsiBegin = 2,
    BuiltInFsiEnd = 3,
}

impl FunctionType {
    pub fn name(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Unused => "Unused",
            Self::BuiltInFsiBegin => "BuiltInFSIBegin",
            Self::BuiltInFsiEnd => "BuiltInFSIEnd",
        }
    }
}

#[derive(Debug)]
pub struct DecodedFunction {
    pub address: u64,
    pub kind: FunctionType,
    /// -1 until `add_function_and_set_id`.
    pub id: i32,
    /// In address order.
    pub blocks: Vec<Block>,
}

impl DecodedFunction {
    pub fn is_compiler_generated(&self) -> bool {
        self.kind != FunctionType::User
    }

    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.index()]
    }
}

#[derive(Debug)]
pub struct DecodedProgram {
    /// In the order found (the C#'s dictionary order); the first is the main function.
    pub functions: Vec<DecodedFunction>,
    by_address: HashMap<u64, usize>,
    with_id: Vec<usize>,
    pub attribute_usage: AttributeUsage,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub cb1_data_size: i32,
}

impl DecodedProgram {
    pub fn main_function(&self) -> &DecodedFunction {
        &self.functions[0]
    }

    /// The index in `functions`.
    pub fn function_by_address(&self, address: u64) -> Option<usize> {
        self.by_address.get(&address).copied()
    }

    pub fn functions_with_id_count(&self) -> usize {
        self.with_id.len()
    }

    /// The index in `functions` of the function with this id.
    pub fn function_by_id(&self, id: i32) -> Option<usize> {
        self.with_id.get(usize::try_from(id).ok()?).copied()
    }

    pub fn add_function_and_set_id(&mut self, index: usize) {
        self.functions[index].id = self.with_id.len() as i32;
        self.with_id.push(index);
    }

    pub fn io_usage(&self) -> IoUsage {
        IoUsage::new(
            self.used_features,
            self.clip_distances_written,
            self.attribute_usage.used_output_attributes,
        )
    }

    /// Whether a CALL is a jump: its target never returns, so it was not made a function.
    pub fn is_ampere_jump_call(&self, op: InstOp) -> bool {
        self.function_by_address(ampere_target(op)).is_none()
    }
}

/// What `DecodeShader` makes.
#[derive(Debug)]
pub struct DecodedShader {
    pub definitions: ShaderDefinitions,
    pub program: DecodedProgram,
    pub local_memory_size: i32,
    /// The header's size and the instructions' up to the last block's end.
    pub size: i32,
}

/// `Translator.DecodeShader` at address 0, for Ampere code (the game's only).
pub fn decode_shader(
    accessor: &Accessor,
    flags: TranslationFlags,
) -> Result<DecodedShader, DecodeError> {
    if !flags.has_flag(TranslationFlags::Ampere) {
        return fail("Maxwell code is not supported");
    }
    if flags.has_flag(TranslationFlags::TaskShader) || flags.has_flag(TranslationFlags::MeshShader) {
        return fail("task and mesh programs are not supported");
    }
    let compute = flags.has_flag(TranslationFlags::Compute);
    let (mut definitions, local_memory_size, start) = if compute {
        let definitions = ShaderDefinitions::compute(
            ShaderStage::Compute,
            accessor.query_compute_local_size_x(),
            accessor.query_compute_local_size_y(),
            accessor.query_compute_local_size_z(),
        );
        (definitions, accessor.query_compute_local_memory_size(), 0)
    } else {
        let header = ShaderHeader::new(accessor, 0).map_err(DecodeError)?;
        let definitions = ShaderDefinitions::graphics(accessor, &header).map_err(DecodeError)?;
        let size = header.local_memory_size();
        (definitions, size, AMPERE_HEADER_SIZE)
    };
    let program = decode_ampere(&mut definitions, accessor, start)?;
    let max_end = program
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .map(|b| b.end_address)
        .max()
        .unwrap_or(0);
    let header_size = if compute { 0 } else { AMPERE_HEADER_SIZE };
    Ok(DecodedShader {
        definitions,
        program,
        local_memory_size,
        size: (max_end as i32).wrapping_add(header_size as i32),
    })
}

impl DecodedShader {
    /// Dump A.
    pub fn dump(&self) -> crate::dump::Program {
        use crate::dump;
        let d = &self.definitions;
        let u = &self.program.attribute_usage;
        let word = |v: &dyn fmt::Display| v.to_string();
        let flag = |v: bool| if v { "1" } else { "0" }.to_string();
        let list = |items: Vec<String>| format!("[{}]", items.join(","));
        let mut definitions = vec![
            ("stage".to_string(), vec![d.stage.name().to_string()]),
            (
                "local-size".to_string(),
                vec![
                    word(&d.compute_local_size_x),
                    word(&d.compute_local_size_y),
                    word(&d.compute_local_size_z),
                ],
            ),
        ];
        if d.stage != ShaderStage::Compute {
            let mut def = |name: &str, values: Vec<String>| {
                definitions.push((name.to_string(), values));
            };
            def("gp-passthrough", vec![flag(d.gp_passthrough)]);
            def(
                "threads-per-input-primitive",
                vec![word(&d.threads_per_input_primitive)],
            );
            def(
                "input-topology",
                vec![d.input_topology().name().to_string()],
            );
            def(
                "output-topology",
                vec![d.output_topology.to_csharp_string()],
            );
            def("max-output-vertices", vec![word(&d.max_output_vertices)]);
            def("early-z", vec![flag(d.early_z_force())]);
            def("origin-upper-left", vec![flag(d.origin_upper_left())]);
            def(
                "omap",
                vec![
                    word(&d.omap_targets),
                    flag(d.omap_sample_mask),
                    flag(d.omap_depth),
                ],
            );
            def(
                "output-words",
                vec![list(d.output_words.iter().map(|w| word(w)).collect())],
            );
            def("per-patch-count", vec![word(&d.per_patch_attribute_count)]);
            def(
                "imap",
                vec![list(
                    d.imap_types
                        .iter()
                        .map(|t| {
                            format!(
                                "{}:{}:{}:{}",
                                t.x.name(),
                                t.y.name(),
                                t.z.name(),
                                t.w.name()
                            )
                        })
                        .collect(),
                )],
            );
        }
        let per_patch = |s: &crate::net_map::NetSet<i32>| list(s.iter().map(|v| word(v)).collect());
        let attributes = [
            ("used-input", format!("{:x}", u.used_input_attributes)),
            ("used-output", format!("{:x}", u.used_output_attributes)),
            ("passthrough", format!("{:x}", u.passthrough_attributes)),
            (
                "this-input-components",
                format!("{:x}", u.this_input_attributes_components),
            ),
            (
                "input-per-patch",
                per_patch(&u.used_input_attributes_per_patch),
            ),
            (
                "output-per-patch",
                per_patch(&u.used_output_attributes_per_patch),
            ),
        ]
        .into_iter()
        .map(|(n, v)| (n.to_string(), v))
        .collect();
        let functions = self
            .program
            .functions
            .iter()
            .map(|f| dump::DecodedFunction {
                address: f.address,
                kind: f.kind.name().to_string(),
                blocks: f
                    .blocks
                    .iter()
                    .map(|b| {
                        let addresses =
                            |ids: &[BlockId]| ids.iter().map(|&i| f.block(i).address).collect();
                        dump::DecodedBlock {
                            address: b.address,
                            end: b.end_address,
                            successors: addresses(&b.successors),
                            predecessors: addresses(&b.predecessors),
                            instructions: b
                                .op_codes
                                .iter()
                                .map(|op| dump::Instruction {
                                    address: op.address,
                                    low: op.lo,
                                    high: op.hi,
                                    name: op.name.name().to_string(),
                                    emitter: op.emitter.map_or("-", InstEmitter::name).to_string(),
                                    props: u32::from(op.props.0),
                                })
                                .collect(),
                        }
                    })
                    .collect(),
            })
            .collect();
        dump::Program {
            local_memory_size: self.local_memory_size,
            size: self.size,
            used_features: self.program.used_features.0,
            clip_distances_written: self.program.clip_distances_written,
            cb1_data_size: self.program.cb1_data_size,
            definitions,
            attributes,
            functions,
        }
    }
}
