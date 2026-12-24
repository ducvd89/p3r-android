//! Dump D to the tree and back, and the resources of every dump.

use std::collections::HashMap;

use super::{
    Ast, AstId, AstKind, BufferDefinition, IoDefinition, MemoryDefinition, ShaderProperties,
    SharedSpillInfo, StructureField, StructureType, StructuredFunction, StructuredProgramInfo,
    TextureDefinition,
};
use crate::dump::{self, NodeRef, Role};
use crate::error::{Error, Result, fail};
use crate::ir::TextureData;
use crate::net_map::NetMap;
use crate::types::{
    AggregateType, AstBlockType, BufferLayout, FeatureFlags, HelperFunctionsMask, Instruction,
    IoVariable, OperandType, SamplerType, SetBindingPair, StorageKind, TextureFlags,
    TextureUsageFlags,
};

fn unknown(what: &str, name: &str) -> Error {
    Error(format!("unknown {what} {name}"))
}

impl ShaderProperties {
    pub fn from_dump(r: &dump::Resources) -> Result<Self> {
        fn buffer(b: &dump::Buffer) -> Result<BufferDefinition> {
            Ok(BufferDefinition {
                layout: BufferLayout::from_name(&b.layout)
                    .ok_or_else(|| unknown("layout", &b.layout))?,
                set: b.set,
                binding: b.binding,
                name: b.name.clone(),
                kind: StructureType {
                    fields: b
                        .fields
                        .iter()
                        .map(|f| {
                            StructureField::new(AggregateType(f.kind), &f.name, f.array_length)
                        })
                        .collect(),
                },
            })
        }
        fn texture(t: &dump::Texture) -> Result<TextureDefinition> {
            Ok(TextureDefinition {
                set: t.set,
                binding: t.binding,
                array_length: t.array_length,
                separate: t.separate,
                name: t.name.clone(),
                kind: SamplerType(t.sampler_type),
                format: crate::ir::dump::format_of(&t.format)?,
                flags: TextureUsageFlags(t.flags),
            })
        }
        fn memory(m: &dump::Memory) -> MemoryDefinition {
            MemoryDefinition {
                name: m.name.clone(),
                kind: AggregateType(m.kind),
                array_length: m.array_length,
                zero_init: m.zero_init,
            }
        }
        let mut p = ShaderProperties::new();
        for b in &r.constant_buffers {
            p.constant_buffers.insert(b.key, buffer(b)?);
        }
        for b in &r.storage_buffers {
            p.storage_buffers.insert(b.key, buffer(b)?);
        }
        for t in &r.textures {
            let key = SetBindingPair::new(t.key_set, t.key_binding);
            p.textures.insert(key, texture(t)?);
        }
        for t in &r.images {
            let key = SetBindingPair::new(t.key_set, t.key_binding);
            p.images.insert(key, texture(t)?);
        }
        for m in &r.local_memories {
            p.local_memories.insert(m.key, memory(m));
        }
        for m in &r.shared_memories {
            p.shared_memories.insert(m.key, memory(m));
        }
        p.shared_spill = r.shared_spill.as_ref().map(|s| SharedSpillInfo {
            memory_id: s.memory,
            binding: s.binding,
            words: s.words,
        });
        p.uses_physical_pointers = r.physical_pointers;
        Ok(p)
    }

    pub fn to_dump(&self) -> dump::Resources {
        fn buffers(map: &NetMap<i32, BufferDefinition>) -> Vec<dump::Buffer> {
            map.iter()
                .map(|(&key, b)| dump::Buffer {
                    key,
                    layout: b.layout.name().to_string(),
                    set: b.set,
                    binding: b.binding,
                    name: b.name.clone(),
                    fields: b
                        .kind
                        .fields
                        .iter()
                        .map(|f| dump::Field {
                            kind: f.kind.0,
                            name: f.name.clone(),
                            array_length: f.array_length,
                        })
                        .collect(),
                })
                .collect()
        }
        fn textures(map: &NetMap<SetBindingPair, TextureDefinition>) -> Vec<dump::Texture> {
            map.iter()
                .map(|(key, t)| dump::Texture {
                    key_set: key.set_index,
                    key_binding: key.binding,
                    set: t.set,
                    binding: t.binding,
                    name: t.name.clone(),
                    sampler_type: t.kind.0,
                    format: t.format.name().to_string(),
                    flags: t.flags.0,
                    array_length: t.array_length,
                    separate: t.separate,
                })
                .collect()
        }
        fn memories(map: &NetMap<i32, MemoryDefinition>) -> Vec<dump::Memory> {
            map.iter()
                .map(|(&key, m)| dump::Memory {
                    key,
                    name: m.name.clone(),
                    kind: m.kind.0,
                    array_length: m.array_length,
                    zero_init: m.zero_init,
                })
                .collect()
        }
        dump::Resources {
            constant_buffers: buffers(&self.constant_buffers),
            storage_buffers: buffers(&self.storage_buffers),
            textures: textures(&self.textures),
            images: textures(&self.images),
            local_memories: memories(&self.local_memories),
            shared_memories: memories(&self.shared_memories),
            shared_spill: self.shared_spill.map(|s| dump::SharedSpill {
                memory: s.memory_id,
                binding: s.binding,
                words: s.words,
            }),
            physical_pointers: self.uses_physical_pointers,
        }
    }
}

/// What a D dump holds.
pub struct Loaded {
    pub ast: Ast,
    pub info: StructuredProgramInfo,
    pub properties: ShaderProperties,
    pub used_features: FeatureFlags,
    pub clip_distances_written: u8,
}

struct Loader {
    ast: Ast,
    // All only looked up. Dump ids of the nodes that are not operands.
    nodes: HashMap<u32, AstId>,
    detached: HashMap<u32, AstId>,
    locals: HashMap<u32, AstId>,
}

impl Loader {
    fn operand(&mut self, word: &dump::Operand, var_type: AggregateType) -> Result<AstId> {
        let (kind, value) = match *word {
            dump::Operand::Local(n) => {
                let ast = &mut self.ast;
                return Ok(*self.locals.entry(n).or_insert_with(|| ast.local(var_type)));
            }
            dump::Operand::Constant(v) => (OperandType::Constant, v as i32),
            dump::Operand::Argument(n) => (OperandType::Argument, n as i32),
            dump::Operand::Undefined => (OperandType::Undefined, 0),
            dump::Operand::Other(ref kind, v) => (
                OperandType::from_name(kind).ok_or_else(|| unknown("operand", kind))?,
                v as i32,
            ),
            _ => fail!("an operand the tree cannot hold"),
        };
        let id = self.ast.new_operand(kind, value);
        if let AstKind::Operand(o) = &mut self.ast[id].kind {
            o.var_type = var_type;
        }
        Ok(id)
    }

    /// The node without its registrations at operands: the `du` records say what is in the sets.
    fn node(&mut self, node: &dump::AstNode) -> Result<AstId> {
        let children = node
            .children
            .iter()
            .map(|c| self.node(c))
            .collect::<Result<Vec<_>>>()?;
        let id = match &node.kind {
            dump::AstKind::Variable { operand, var_type } => {
                return self.operand(operand, AggregateType(*var_type));
            }
            dump::AstKind::Block(kind) => {
                let kind =
                    AstBlockType::from_name(kind).ok_or_else(|| unknown("block type", kind))?;
                let block = self.ast.block(kind, None);
                for (child, &id) in node.children.iter().zip(&children) {
                    if child.role == Role::Condition {
                        if let AstKind::Block(b) = &mut self.ast[block].kind {
                            b.condition = Some(id);
                        }
                    } else {
                        self.ast.add(block, id)?;
                    }
                }
                block
            }
            dump::AstKind::Assignment => {
                let [destination, source] = children[..] else {
                    fail!("an assignment has two children");
                };
                self.ast
                    .push(AstKind::Assignment(super::node::AstAssignment {
                        destination,
                        source,
                    }))
            }
            dump::AstKind::Operation {
                inst,
                storage,
                force_precise,
                index,
            } => self.ast.push(AstKind::Operation(super::node::AstOperation {
                inst: Instruction::from_dump_name(inst)
                    .ok_or_else(|| unknown("instruction", inst))?,
                storage_kind: StorageKind::from_name(storage)
                    .ok_or_else(|| unknown("storage kind", storage))?,
                force_precise: *force_precise,
                index: *index,
                sources: children,
                texture: None,
            })),
            dump::AstKind::Texture { inst, index, info } => {
                self.ast.push(AstKind::Operation(super::node::AstOperation {
                    inst: Instruction::from_dump_name(inst)
                        .ok_or_else(|| unknown("instruction", inst))?,
                    storage_kind: StorageKind::None,
                    force_precise: false,
                    index: *index,
                    sources: children,
                    texture: Some(TextureData {
                        sampler_type: SamplerType(info.sampler_type),
                        format: crate::ir::dump::format_of(&info.format)?,
                        flags: TextureFlags(info.flags),
                        set: info.set,
                        binding: info.binding,
                        sampler_set: info.sampler_set,
                        sampler_binding: info.sampler_binding,
                    }),
                }))
            }
            dump::AstKind::Comment(text) => self.ast.comment(text.clone()),
        };
        self.nodes.insert(node.id, id);
        Ok(id)
    }

    fn node_ref(&mut self, word: NodeRef) -> Result<AstId> {
        match word {
            NodeRef::Id(n) => self
                .nodes
                .get(&n)
                .copied()
                .ok_or_else(|| Error(format!("no node {n}"))),
            NodeRef::Detached(n) => {
                let ast = &mut self.ast;
                Ok(*self
                    .detached
                    .entry(n)
                    .or_insert_with(|| ast.comment(String::new())))
            }
        }
    }
}

pub fn load(d: &dump::Structured) -> Result<Loaded> {
    let mut l = Loader {
        ast: Ast::new(),
        nodes: HashMap::new(),
        detached: HashMap::new(),
        locals: HashMap::new(),
    };
    let mut info = StructuredProgramInfo {
        helper_functions_mask: HelperFunctionsMask(d.helpers),
        ..Default::default()
    };
    for io in &d.io_definitions {
        info.io_definitions.insert(IoDefinition::new(
            StorageKind::from_name(&io.storage)
                .ok_or_else(|| unknown("storage kind", &io.storage))?,
            IoVariable::from_name(&io.variable)
                .ok_or_else(|| unknown("io variable", &io.variable))?,
            io.location,
            io.component,
        ));
    }
    for f in &d.functions {
        l.locals.clear();
        let mut locals = Vec::new();
        for (operand, var_type) in &f.locals {
            locals.push(l.operand(operand, AggregateType(*var_type))?);
        }
        let main = l.node(&f.main)?;
        let mut function = StructuredFunction::new(
            main,
            f.name.clone(),
            AggregateType(f.return_type),
            f.in_types.iter().map(|&t| AggregateType(t)).collect(),
            f.out_types.iter().map(|&t| AggregateType(t)).collect(),
        );
        function.locals.extend(locals);
        for du in &f.def_use {
            let operand = l.operand(&du.local, AggregateType::S32)?;
            let defs = du
                .definitions
                .iter()
                .map(|&n| l.node_ref(n))
                .collect::<Result<Vec<_>>>()?;
            let uses = du
                .uses
                .iter()
                .map(|&n| l.node_ref(n))
                .collect::<Result<Vec<_>>>()?;
            l.ast.set_defs_uses(operand, &defs, &uses);
        }
        info.functions.push(function);
    }
    Ok(Loaded {
        ast: l.ast,
        info,
        properties: ShaderProperties::from_dump(&d.resources)?,
        used_features: FeatureFlags(d.used_features),
        clip_distances_written: d.clip_distances_written,
    })
}

struct Saver<'a> {
    ast: &'a Ast,
    // Both only looked up.
    locals: HashMap<AstId, u32>,
    nodes: HashMap<AstId, NodeRef>,
    count: u32,
    detached: u32,
}

impl Saver<'_> {
    fn name(&mut self, id: AstId) -> Result<dump::Operand> {
        let ast = self.ast;
        let Some(o) = ast.as_operand(id) else {
            fail!("not an operand");
        };
        Ok(match o.kind {
            OperandType::LocalVariable => {
                let next = self.locals.len() as u32;
                dump::Operand::Local(*self.locals.entry(id).or_insert(next))
            }
            OperandType::Constant => dump::Operand::Constant(o.value as u32),
            OperandType::Argument => dump::Operand::Argument(o.value as u32),
            OperandType::Undefined => dump::Operand::Undefined,
            other => dump::Operand::Other(other.name().to_string(), o.value as u32),
        })
    }

    fn node(&mut self, id: AstId, role: Role) -> Result<dump::AstNode> {
        let ast = self.ast;
        let number = self.count;
        self.count += 1;
        if ast.as_operand(id).is_none() {
            self.nodes.entry(id).or_insert(NodeRef::Id(number));
        }
        let mut children = Vec::new();
        let kind = match &ast[id].kind {
            AstKind::Block(b) => {
                if let Some(condition) = b.condition {
                    children.push(self.node(condition, Role::Condition)?);
                }
                for child in ast.children(id) {
                    children.push(self.node(child, Role::Source)?);
                }
                dump::AstKind::Block(b.kind.name().to_string())
            }
            AstKind::Operation(o) => {
                for &source in o.sources() {
                    children.push(self.node(source, Role::Source)?);
                }
                match o.texture {
                    Some(t) => dump::AstKind::Texture {
                        inst: o.inst.dump_name(),
                        index: o.index,
                        info: dump::TextureInfo {
                            sampler_type: t.sampler_type.0,
                            format: t.format.name().to_string(),
                            flags: t.flags.0,
                            set: t.set,
                            binding: t.binding,
                            sampler_set: t.sampler_set,
                            sampler_binding: t.sampler_binding,
                        },
                    },
                    None => dump::AstKind::Operation {
                        inst: o.inst.dump_name(),
                        storage: o.storage_kind.name().to_string(),
                        force_precise: o.force_precise,
                        index: o.index,
                    },
                }
            }
            AstKind::Assignment(a) => {
                children.push(self.node(a.destination, Role::Destination)?);
                children.push(self.node(a.source(), Role::Source)?);
                dump::AstKind::Assignment
            }
            AstKind::Operand(o) => dump::AstKind::Variable {
                var_type: o.var_type.0,
                operand: self.name(id)?,
            },
            AstKind::Comment(_) => {
                dump::AstKind::Comment(ast.comment_text(id).unwrap_or_default().to_string())
            }
        };
        Ok(dump::AstNode {
            id: number,
            role,
            kind,
            children,
        })
    }

    fn node_ref(&mut self, id: AstId) -> NodeRef {
        let detached = &mut self.detached;
        *self.nodes.entry(id).or_insert_with(|| {
            *detached += 1;
            NodeRef::Detached(*detached - 1)
        })
    }
}

pub fn save(
    ast: &Ast,
    info: &StructuredProgramInfo,
    used_features: FeatureFlags,
    clip_distances_written: u8,
    properties: &ShaderProperties,
) -> Result<dump::Structured> {
    let mut s = Saver {
        ast,
        locals: HashMap::new(),
        nodes: HashMap::new(),
        count: 0,
        detached: 0,
    };
    let mut functions = Vec::new();
    for (index, f) in info.functions.iter().enumerate() {
        // Locals are numbered per function, in the set's order.
        s.locals.clear();
        let mut locals = Vec::new();
        for &local in f.locals.iter() {
            let var_type = ast.as_operand(local).map_or(0, |o| o.var_type.0);
            locals.push((s.name(local)?, var_type));
        }
        let main = s.node(f.main_block, Role::Source)?;
        let mut def_use = Vec::new();
        for &local in f.locals.iter() {
            let name = s.name(local)?;
            let Some(o) = ast.as_operand(local) else {
                fail!("not an operand");
            };
            def_use.push(dump::DefUse {
                local: name,
                definitions: o.defs().map(|n| s.node_ref(n)).collect(),
                uses: o.uses().map(|n| s.node_ref(n)).collect(),
            });
        }
        functions.push(dump::StructuredFunction {
            index: index as u32,
            name: f.name.clone(),
            return_type: f.return_type.0,
            in_types: f.in_arguments.iter().map(|t| t.0).collect(),
            out_types: f.out_arguments.iter().map(|t| t.0).collect(),
            locals,
            main,
            def_use,
        });
    }
    Ok(dump::Structured {
        used_features: used_features.0,
        clip_distances_written,
        helpers: info.helper_functions_mask.0,
        io_definitions: info
            .io_definitions
            .iter()
            .map(|io| dump::IoDefinition {
                storage: io.storage_kind.name().to_string(),
                variable: io.io_variable.name().to_string(),
                location: io.location,
                component: io.component,
            })
            .collect(),
        resources: properties.to_dump(),
        functions,
    })
}
