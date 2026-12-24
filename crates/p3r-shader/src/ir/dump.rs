//! The oracle's dumps B and C to the arena and back.

use std::collections::HashMap;

use super::{BlockId, Function, Ir, NodeKind, OpId, OperandId, TextureData};
use crate::ast::ShaderProperties;
use crate::dump::{self, BlockRef, Body, Node as DumpNode, OpRef, RegisterFile};
use crate::error::{Error, Result, fail};
use crate::types::{
    FeatureFlags, Instruction, OperandType, RegisterType, SamplerType, StorageKind, TextureFlags,
    TextureFormat,
};

pub enum Code {
    /// Dump B: each function's linear list.
    Linear(Vec<Vec<OpId>>),
    /// Dump C: control flow graphs.
    Functions(Vec<Function>),
}

/// What a B or C dump holds.
pub struct Loaded {
    pub ir: Ir,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub code: Code,
    pub properties: ShaderProperties,
}

fn file_of(kind: RegisterType) -> RegisterFile {
    match kind {
        RegisterType::Flag => RegisterFile::Flag,
        RegisterType::Gpr => RegisterFile::Gpr,
        RegisterType::Predicate => RegisterFile::Predicate,
        RegisterType::Uniform => RegisterFile::Uniform,
        RegisterType::UniformPredicate => RegisterFile::UniformPredicate,
        RegisterType::Shadow => RegisterFile::Shadow,
    }
}

fn kind_of(file: RegisterFile) -> RegisterType {
    match file {
        RegisterFile::Flag => RegisterType::Flag,
        RegisterFile::Gpr => RegisterType::Gpr,
        RegisterFile::Predicate => RegisterType::Predicate,
        RegisterFile::Uniform => RegisterType::Uniform,
        RegisterFile::UniformPredicate => RegisterType::UniformPredicate,
        RegisterFile::Shadow => RegisterType::Shadow,
    }
}

#[derive(Default)]
struct Loader {
    ir: Ir,
    // All only looked up.
    locals: HashMap<u32, OperandId>,
    labels: HashMap<u32, OperandId>,
    listed: HashMap<u32, OpId>,
    detached: HashMap<u32, OpId>,
}

impl Loader {
    /// Locals and labels are one object each; the dumps do not say which other operands were shared, so each gets its own.
    fn operand(&mut self, word: &dump::Operand) -> Result<OperandId> {
        let ir = &mut self.ir;
        Ok(match *word {
            dump::Operand::Local(n) => *self.locals.entry(n).or_insert_with(|| ir.local()),
            dump::Operand::Label(n) => *self.labels.entry(n).or_insert_with(|| ir.label()),
            dump::Operand::Constant(v) => ir.constant(v as i32),
            dump::Operand::ConstantBuffer { slot, offset } => ir.cbuf(slot as i32, offset as i32),
            dump::Operand::Register(file, index) => {
                let value = (kind_of(file).value() << 24) | index as i32;
                ir.new_operand(OperandType::Register, value)
            }
            dump::Operand::Argument(n) => ir.argument(n as i32),
            dump::Operand::Undefined => ir.undef(),
            dump::Operand::Other(ref kind, _) => fail!("unknown operand {kind}"),
        })
    }

    fn operands(&mut self, words: &[Option<dump::Operand>]) -> Result<Vec<Option<OperandId>>> {
        words
            .iter()
            .map(|w| w.as_ref().map(|w| self.operand(w)).transpose())
            .collect()
    }

    /// A node with its operands and nothing registered at them: the locals' records say what is.
    fn node(&mut self, node: &DumpNode, blocks: &mut Blocks) -> Result<OpId> {
        let (id, op) = match node {
            DumpNode::Comment { id, text } => (*id, self.ir.new_comment(text.clone())),
            DumpNode::Phi {
                id,
                destination,
                sources,
            } => {
                let destination = self.operands(std::slice::from_ref(destination))?;
                let mut list = Vec::new();
                let mut phi_blocks = Vec::new();
                for (index, operand) in sources {
                    phi_blocks.push(blocks.by_index(&mut self.ir, *index));
                    list.push(operand.as_ref().map(|w| self.operand(w)).transpose()?);
                }
                let dests = destination.into_iter().filter(Option::is_some).collect();
                let op = self
                    .ir
                    .push_node(Instruction(0), NodeKind::Phi(phi_blocks), dests, list);
                (*id, op)
            }
            DumpNode::Operation(o) => {
                let dests = self.operands(&o.destinations)?;
                let sources = self.operands(&o.sources)?;
                let Some(inst) = Instruction::from_dump_name(&o.inst) else {
                    fail!("unknown instruction {}", o.inst);
                };
                let kind = match &o.texture {
                    Some(t) => NodeKind::Texture(TextureData {
                        sampler_type: SamplerType(t.sampler_type),
                        format: format_of(&t.format)?,
                        flags: TextureFlags(t.flags),
                        set: t.set,
                        binding: t.binding,
                        sampler_set: t.sampler_set,
                        sampler_binding: t.sampler_binding,
                    }),
                    None => NodeKind::Operation,
                };
                let op = self.ir.push_node(inst, kind, dests, sources);
                let data = &mut self.ir[op];
                data.storage_kind = StorageKind::from_name(&o.storage)
                    .ok_or_else(|| Error(format!("unknown storage kind {}", o.storage)))?;
                data.force_precise = o.force_precise;
                data.index = o.index;
                data.global_vector_count = o.vector_count;
                data.global_vector_word = o.vector_word;
                data.global_vector_group = o.vector_group;
                (o.id, op)
            }
        };
        self.listed.insert(id, op);
        Ok(op)
    }

    fn op_ref(&mut self, word: OpRef) -> Result<OpId> {
        match word {
            OpRef::Listed(n) => self
                .listed
                .get(&n)
                .copied()
                .ok_or_else(|| Error(format!("no operation o{n}"))),
            OpRef::Detached(n) => {
                let ir = &mut self.ir;
                Ok(*self.detached.entry(n).or_insert_with(|| {
                    ir.push_node(Instruction(0), NodeKind::Operation, Vec::new(), Vec::new())
                }))
            }
        }
    }
}

pub(crate) fn format_of(name: &str) -> Result<TextureFormat> {
    TextureFormat::from_name(name).ok_or_else(|| Error(format!("unknown texture format {name}")))
}

/// The blocks of one function, and the stand-ins for those no longer in it.
struct Blocks {
    present: Vec<BlockId>,
    gone: HashMap<i32, BlockId>,
}

impl Blocks {
    fn stale(&mut self, ir: &mut Ir, index: i32) -> BlockId {
        *self
            .gone
            .entry(index)
            .or_insert_with(|| ir.new_block(index))
    }

    /// A phi names a block by its `Index`.
    fn by_index(&mut self, ir: &mut Ir, index: u32) -> BlockId {
        let index = index as i32;
        match self.present.iter().find(|&&b| ir[b].index == index) {
            Some(&block) => block,
            None => self.stale(ir, index),
        }
    }

    fn by_ref(&mut self, ir: &mut Ir, word: Option<BlockRef>) -> Result<Option<BlockId>> {
        Ok(match word {
            None => None,
            Some(BlockRef::Gone) => Some(self.stale(ir, -1)),
            Some(BlockRef::Index(n)) => Some(
                *self
                    .present
                    .get(n as usize)
                    .ok_or_else(|| Error(format!("no block {n}")))?,
            ),
        })
    }
}

pub fn load(dump: &dump::Ir) -> Result<Loaded> {
    let mut l = Loader::default();
    let mut linear = Vec::new();
    let mut functions = Vec::new();

    for f in &dump.functions {
        let mut blocks = Blocks {
            present: Vec::new(),
            gone: HashMap::new(),
        };
        match &f.body {
            Body::Linear(nodes) => {
                let ops = nodes
                    .iter()
                    .map(|n| l.node(n, &mut blocks))
                    .collect::<Result<Vec<_>>>()?;
                linear.push(ops);
            }
            Body::Blocks(list) => {
                blocks.present = list
                    .iter()
                    .map(|b| l.ir.new_block(b.index as i32))
                    .collect();
                for (position, block) in list.iter().enumerate() {
                    let id = blocks.present[position];
                    let next = blocks.by_ref(&mut l.ir, block.next)?;
                    let branch = blocks.by_ref(&mut l.ir, block.branch)?;
                    l.ir.set_successors_raw(id, next, branch);
                    for &p in &block.predecessors {
                        let Some(p) = blocks.by_ref(&mut l.ir, p)? else {
                            fail!("a null predecessor");
                        };
                        l.ir[id].predecessors.push(p);
                    }
                    l.ir[id].immediate_dominator =
                        blocks.by_ref(&mut l.ir, block.immediate_dominator)?;
                    for &d in &block.dominance_frontiers {
                        let Some(d) = blocks.by_ref(&mut l.ir, d)? else {
                            fail!("a null dominance frontier");
                        };
                        l.ir[id].dominance_frontiers.insert(d);
                    }
                    for node in &block.nodes {
                        let op = l.node(node, &mut blocks)?;
                        l.ir.add_last(id, op);
                    }
                }
                functions.push(Function {
                    blocks: blocks.present,
                    name: f.name.clone(),
                    returns_value: f.returns_value,
                    in_arguments_count: f.in_arguments as i32,
                    out_arguments_count: f.out_arguments as i32,
                });
            }
        }
    }

    for local in &dump.locals {
        let operand = l.operand(&dump::Operand::Local(local.number))?;
        if let Some(definition) = local.definition {
            let op = l.op_ref(definition)?;
            l.ir[operand].asg_op = Some(op);
        }
        // In the dump's order, which is the set's.
        for &user in &local.uses {
            let op = l.op_ref(user)?;
            l.ir.add_use(operand, op);
        }
    }

    let code = if linear.is_empty() {
        Code::Functions(functions)
    } else {
        Code::Linear(linear)
    };
    Ok(Loaded {
        ir: l.ir,
        used_features: FeatureFlags(dump.used_features),
        clip_distances_written: dump.clip_distances_written,
        code,
        properties: ShaderProperties::from_dump(&dump.resources)?,
    })
}

struct Saver<'a> {
    ir: &'a Ir,
    // Both only looked up; the numbers are those of first appearance.
    locals: HashMap<OperandId, u32>,
    local_list: Vec<OperandId>,
    labels: HashMap<OperandId, u32>,
    ops: HashMap<OpId, OpRef>,
    listed: u32,
    detached: u32,
}

impl<'a> Saver<'a> {
    fn number(&mut self, op: OpId) {
        self.ops.insert(op, OpRef::Listed(self.listed));
        self.listed += 1;
    }

    fn op_ref(&mut self, op: OpId) -> OpRef {
        let detached = &mut self.detached;
        *self.ops.entry(op).or_insert_with(|| {
            *detached += 1;
            OpRef::Detached(*detached - 1)
        })
    }

    fn operand(&mut self, id: Option<OperandId>) -> Option<dump::Operand> {
        let id = id?;
        let operand = &self.ir[id];
        let value = operand.value();
        Some(match operand.kind() {
            OperandType::LocalVariable => {
                let list = &mut self.local_list;
                let n = *self.locals.entry(id).or_insert_with(|| {
                    list.push(id);
                    list.len() as u32 - 1
                });
                dump::Operand::Local(n)
            }
            OperandType::Label => {
                let next = self.labels.len() as u32;
                dump::Operand::Label(*self.labels.entry(id).or_insert(next))
            }
            OperandType::Constant => dump::Operand::Constant(value as u32),
            OperandType::ConstantBuffer => dump::Operand::ConstantBuffer {
                slot: operand.cbuf_slot() as u32,
                offset: operand.cbuf_offset() as u32,
            },
            OperandType::Register => {
                let register = operand.register();
                dump::Operand::Register(file_of(register.kind), register.index as u32)
            }
            OperandType::Argument => dump::Operand::Argument(value as u32),
            OperandType::Undefined => dump::Operand::Undefined,
        })
    }

    fn node(&mut self, op: OpId) -> DumpNode {
        let ir = self.ir;
        let node = &ir[op];
        let id = match self.op_ref(op) {
            OpRef::Listed(n) | OpRef::Detached(n) => n,
        };
        if let Some(text) = ir.comment_text(op) {
            return DumpNode::Comment {
                id,
                text: text.to_string(),
            };
        }
        if let NodeKind::Phi(blocks) = &node.kind {
            let destination = self.operand(node.dest());
            let sources = blocks
                .iter()
                .zip(node.sources())
                .map(|(&b, &s)| (ir[b].index as u32, self.operand(s)))
                .collect();
            return DumpNode::Phi {
                id,
                destination,
                sources,
            };
        }
        let destinations = node.dests().iter().map(|&d| self.operand(d)).collect();
        let sources = node.sources().iter().map(|&s| self.operand(s)).collect();
        DumpNode::Operation(dump::Operation {
            id,
            inst: node.inst().dump_name(),
            storage: node.storage_kind.name().to_string(),
            force_precise: node.force_precise,
            index: node.index,
            vector_count: node.global_vector_count,
            vector_word: node.global_vector_word,
            vector_group: node.global_vector_group,
            destinations,
            sources,
            texture: node.texture().map(|t| dump::TextureInfo {
                sampler_type: t.sampler_type.0,
                format: t.format.name().to_string(),
                flags: t.flags.0,
                set: t.set,
                binding: t.binding,
                sampler_set: t.sampler_set,
                sampler_binding: t.sampler_binding,
            }),
        })
    }

    fn block_ref(&self, blocks: &[BlockId], block: Option<BlockId>) -> Option<BlockRef> {
        block.map(|b| {
            let index = self.ir[b].index;
            match usize::try_from(index).ok().and_then(|i| blocks.get(i)) {
                Some(&present) if present == b => BlockRef::Index(index as u32),
                _ => BlockRef::Gone,
            }
        })
    }

    fn function(&mut self, index: usize, f: &Function) -> dump::IrFunction {
        let ir = self.ir;
        let mut list = Vec::new();
        for &b in &f.blocks {
            let block = &ir[b];
            let next = self.block_ref(&f.blocks, block.next());
            let branch = self.block_ref(&f.blocks, block.branch());
            let predecessors = block
                .predecessors
                .iter()
                .map(|&p| self.block_ref(&f.blocks, Some(p)))
                .collect();
            let immediate_dominator = self.block_ref(&f.blocks, block.immediate_dominator);
            let dominance_frontiers = block
                .dominance_frontiers
                .iter()
                .map(|&d| self.block_ref(&f.blocks, Some(d)))
                .collect();
            let nodes = ir.ops(b).into_iter().map(|op| self.node(op)).collect();
            list.push(dump::Block {
                index: block.index as u32,
                next,
                branch,
                predecessors,
                immediate_dominator,
                dominance_frontiers,
                nodes,
            });
        }
        dump::IrFunction {
            index: index as u32,
            name: f.name.clone(),
            returns_value: f.returns_value,
            in_arguments: f.in_arguments_count as u32,
            out_arguments: f.out_arguments_count as u32,
            body: Body::Blocks(list),
        }
    }
}

/// The dump of `code`: B for linear functions, C for graphs.
pub fn save(
    ir: &Ir,
    code: &Code,
    used_features: FeatureFlags,
    clip_distances_written: u8,
    properties: &ShaderProperties,
) -> dump::Ir {
    let mut s = Saver {
        ir,
        locals: HashMap::new(),
        local_list: Vec::new(),
        labels: HashMap::new(),
        ops: HashMap::new(),
        listed: 0,
        detached: 0,
    };

    // Every listed operation has its number before any line: a use list may name a later one.
    match code {
        Code::Linear(functions) => {
            for &op in functions.iter().flatten() {
                s.number(op);
            }
        }
        Code::Functions(functions) => {
            for &b in functions.iter().flat_map(|f| &f.blocks) {
                for op in ir.ops(b) {
                    s.number(op);
                }
            }
        }
    }

    let functions = match code {
        Code::Linear(functions) => functions
            .iter()
            .enumerate()
            .map(|(index, ops)| dump::IrFunction {
                index: index as u32,
                name: "-".to_string(),
                returns_value: false,
                in_arguments: 0,
                out_arguments: 0,
                body: Body::Linear(ops.iter().map(|&op| s.node(op)).collect()),
            })
            .collect(),
        Code::Functions(functions) => functions
            .iter()
            .enumerate()
            .map(|(index, f)| s.function(index, f))
            .collect(),
    };

    let mut locals = Vec::new();
    for number in 0..s.local_list.len() {
        let operand = &ir[s.local_list[number]];
        let definition = operand.asg_op.map(|op| s.op_ref(op));
        let uses = operand.use_ops().map(|op| s.op_ref(op)).collect();
        locals.push(dump::Local {
            number: number as u32,
            definition,
            uses,
        });
    }

    dump::Ir {
        used_features: used_features.0,
        clip_distances_written,
        functions,
        locals,
        resources: properties.to_dump(),
    }
}
