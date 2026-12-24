//! `CodeGenContext.cs`: the module being built (it derefs to the builder, as the C# class extends `Module`) and what has been
//! declared in it. The dictionaries the C# only looks up are std maps; the four it lists in the entry point are `NetMap`s.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};

use super::{CodeGenParameters, OperationResult, alu};
use crate::ast::{Ast, AstId, AstKind, IoDefinition, StructuredProgramInfo};
use crate::defs::{AttributeUsage, HostCapabilities, ShaderDefinitions};
use crate::error::{Error, Result, fail};
use crate::net_map::NetMap;
use crate::spv::{Id, Module};
use crate::types::ir_consts;
use crate::types::{AggregateType, OperandType, SamplerType, SetBindingPair, TargetApi};

const SPIRV_VERSION: u32 = crate::spv::VERSION_1_3;

#[derive(Clone, Copy)]
pub struct SamplerDeclaration {
    pub image_type: Id,
    pub sampled_image_type: Id,
    pub sampled_image_pointer_type: Id,
    pub image: Id,
    pub is_indexed: bool,
    pub is_shader_indexed: bool,
    pub is_separate: bool,
}

impl SamplerDeclaration {
    pub const SHADER_INDEXED_MAX_LENGTH: i32 = 256;
}

#[derive(Clone, Copy)]
pub struct ImageDeclaration {
    pub image_type: Id,
    pub image_pointer_type: Id,
    pub image: Id,
    pub is_indexed: bool,
}

#[derive(Default)]
pub(super) struct BlockState {
    entry_count: usize,
    labels: Vec<Id>,
}

pub(super) struct FunctionDeclaration {
    pub return_type: AggregateType,
    pub id: Id,
}

pub struct CodeGenContext<'a> {
    module: Module,
    pub ast: &'a Ast,
    pub info: &'a StructuredProgramInfo,

    pub attribute_usage: &'a AttributeUsage,
    pub definitions: &'a ShaderDefinitions,
    pub properties: &'a crate::ast::ShaderProperties,
    pub host_capabilities: HostCapabilities,
    pub target_api: TargetApi,

    pub constant_buffers: HashMap<i32, Id>,
    pub storage_buffers: HashMap<i32, Id>,
    pub local_memories: HashMap<i32, Id>,
    pub shared_memories: HashMap<i32, Id>,
    pub samplers_types: HashMap<SetBindingPair, SamplerType>,
    pub samplers: HashMap<SetBindingPair, SamplerDeclaration>,
    pub images: HashMap<SetBindingPair, ImageDeclaration>,

    pub inputs: NetMap<IoDefinition, Id>,
    pub outputs: NetMap<IoDefinition, Id>,
    pub inputs_per_patch: NetMap<IoDefinition, Id>,
    pub outputs_per_patch: NetMap<IoDefinition, Id>,

    /// `CurrentFunction.ReturnType`.
    pub return_type: AggregateType,
    pub extra_interface: Vec<Id>,
    locals: HashMap<AstId, Id>,
    func_args: HashMap<i32, Id>,
    pub(super) functions: Vec<FunctionDeclaration>,

    labels: HashMap<AstId, BlockState>,
    /// By loop block: the loop's header and its continue target.
    pub loop_targets: HashMap<AstId, (Id, Id)>,
    pub current_block: AstId,

    pub is_main_function: bool,
    pub may_have_returned: bool,
    pub was_non_uniform_access_declared: bool,
}

impl Deref for CodeGenContext<'_> {
    type Target = Module;
    fn deref(&self) -> &Module {
        &self.module
    }
}

impl DerefMut for CodeGenContext<'_> {
    fn deref_mut(&mut self) -> &mut Module {
        &mut self.module
    }
}

impl<'a> CodeGenContext<'a> {
    pub(super) fn new(
        ast: &'a Ast,
        info: &'a StructuredProgramInfo,
        parameters: CodeGenParameters<'a>,
    ) -> Result<Self> {
        let Some(main) = info.functions.first() else {
            fail!("a program without functions");
        };
        Ok(Self {
            module: Module::new(SPIRV_VERSION),
            ast,
            info,
            attribute_usage: parameters.attribute_usage,
            definitions: parameters.definitions,
            properties: parameters.properties,
            host_capabilities: parameters.host_capabilities,
            target_api: parameters.target_api,
            constant_buffers: HashMap::new(),
            storage_buffers: HashMap::new(),
            local_memories: HashMap::new(),
            shared_memories: HashMap::new(),
            samplers_types: HashMap::new(),
            samplers: HashMap::new(),
            images: HashMap::new(),
            inputs: NetMap::new(),
            outputs: NetMap::new(),
            inputs_per_patch: NetMap::new(),
            outputs_per_patch: NetMap::new(),
            return_type: main.return_type,
            extra_interface: Vec::new(),
            locals: HashMap::new(),
            func_args: HashMap::new(),
            functions: Vec::new(),
            labels: HashMap::new(),
            loop_targets: HashMap::new(),
            current_block: main.main_block,
            is_main_function: false,
            may_have_returned: false,
            was_non_uniform_access_declared: false,
        })
    }

    pub(super) fn into_module(self) -> Module {
        self.module
    }

    pub(super) fn start_function(&mut self, is_main_function: bool) {
        self.is_main_function = is_main_function;
        self.may_have_returned = false;
        self.locals.clear();
        self.func_args.clear();
    }

    // ---- blocks and labels

    fn block_label(&mut self, block: AstId, index: Option<usize>, increment: bool) -> Id {
        let state = self.labels.entry(block).or_default();
        let index = index.unwrap_or(state.entry_count);
        if increment {
            state.entry_count += 1;
        }
        while index >= state.labels.len() {
            state.labels.push(self.module.label());
        }
        state.labels[index]
    }

    pub(super) fn enter_block(&mut self, block: AstId) {
        self.current_block = block;
        let label = self.block_label(block, None, true);
        self.module.add_label(label);
    }

    pub fn first_label(&mut self, block: AstId) -> Id {
        self.block_label(block, Some(0), false)
    }

    pub fn next_label(&mut self, block: AstId) -> Id {
        self.block_label(block, None, false)
    }

    pub fn new_block(&mut self) -> Id {
        let label = self.label();
        self.branch(label);
        self.add_label(label);
        label
    }

    pub fn parent_block(&self, block: AstId) -> Result<AstId> {
        self.ast[block]
            .parent()
            .ok_or_else(|| Error("a block without a parent".into()))
    }

    // ---- declarations

    pub(super) fn main_interface(&self) -> Vec<Id> {
        let mut interface = Vec::new();
        for map in [
            &self.inputs,
            &self.outputs,
            &self.inputs_per_patch,
            &self.outputs_per_patch,
        ] {
            interface.extend(map.values().copied());
        }
        interface.extend_from_slice(&self.extra_interface);
        interface
    }

    pub(super) fn declare_local(&mut self, local: AstId, spv_local: Id) {
        self.locals.insert(local, spv_local);
    }

    pub(super) fn declare_argument(&mut self, index: i32, spv_local: Id) {
        self.func_args.insert(index, spv_local);
    }

    pub fn function_declaration(&self, index: i32) -> Result<(AggregateType, Id)> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.functions.get(i))
            .map(|f| (f.return_type, f.id))
            .ok_or_else(|| Error(format!("no function {index}")))
    }

    pub fn input(&self, definition: IoDefinition) -> Result<Id> {
        self.inputs
            .get(&definition)
            .copied()
            .ok_or_else(|| Error(format!("undeclared input {definition:?}")))
    }

    // ---- values

    pub fn get_fp32(&mut self, node: AstId) -> Result<Id> {
        self.get(AggregateType::FP32, node)
    }

    pub fn get_fp64(&mut self, node: AstId) -> Result<Id> {
        self.get(AggregateType::FP64, node)
    }

    pub fn get_s32(&mut self, node: AstId) -> Result<Id> {
        self.get(AggregateType::S32, node)
    }

    pub fn get_u32(&mut self, node: AstId) -> Result<Id> {
        self.get(AggregateType::U32, node)
    }

    pub fn get(&mut self, kind: AggregateType, node: AstId) -> Result<Id> {
        let ast = self.ast;
        match &ast[node].kind {
            AstKind::Operation(operation) => {
                let result = alu::generate(self, operation)?;
                let value = result.value()?;
                self.bitcast_if_needed(kind, result.kind, value)
            }
            AstKind::Operand(operand) => match operand.kind {
                OperandType::Argument => self.get_argument(kind, node),
                OperandType::Constant => self.get_constant(kind, operand.value),
                OperandType::LocalVariable => self.get_local(kind, node),
                OperandType::Undefined => self.get_undefined(kind),
                other => fail!("Invalid operand type \"{}\".", other.name()),
            },
            _ => fail!("a node that has no value"),
        }
    }

    /// `GetWithType`: the value and the type it has.
    pub fn get_with_type(&mut self, node: AstId) -> Result<(Id, AggregateType)> {
        let ast = self.ast;
        match &ast[node].kind {
            AstKind::Operation(operation) => {
                let result = alu::generate(self, operation)?;
                Ok((result.value()?, result.kind))
            }
            AstKind::Operand(operand) if operand.kind == OperandType::LocalVariable => {
                Ok((self.get_local(operand.var_type, node)?, operand.var_type))
            }
            _ => fail!("a node without a type"),
        }
    }

    pub fn operation_result(&mut self, node: AstId) -> Result<OperationResult> {
        let ast = self.ast;
        let Some(operation) = ast.as_operation(node) else {
            fail!("not an operation");
        };
        alu::generate(self, operation)
    }

    fn get_undefined(&mut self, kind: AggregateType) -> Result<Id> {
        Ok(match kind {
            AggregateType::Bool => {
                let ty = self.type_bool();
                self.constant_false(ty)
            }
            AggregateType::FP32 => {
                let ty = self.type_f32();
                self.constant(ty, 0f32)
            }
            AggregateType::FP64 => {
                let ty = self.type_f64();
                self.constant(ty, 0f64)
            }
            _ => {
                let ty = self.get_type(kind, 1)?;
                self.constant(ty, 0i32)
            }
        })
    }

    pub fn get_constant(&mut self, kind: AggregateType, value: i32) -> Result<Id> {
        Ok(match kind {
            AggregateType::Bool => {
                let ty = self.type_bool();
                if value != 0 {
                    self.constant_true(ty)
                } else {
                    self.constant_false(ty)
                }
            }
            AggregateType::FP32 => {
                let ty = self.type_f32();
                self.constant(ty, f32::from_bits(value as u32))
            }
            AggregateType::FP64 => {
                let ty = self.type_f64();
                self.constant(ty, f64::from(f32::from_bits(value as u32)))
            }
            AggregateType::S32 => {
                let ty = self.type_s32();
                self.constant(ty, value)
            }
            AggregateType::U32 => {
                let ty = self.type_u32();
                self.constant(ty, value as u32)
            }
            _ => fail!("Invalid type \"{}\".", kind.0),
        })
    }

    pub fn local_pointer(&self, local: AstId) -> Result<Id> {
        self.locals
            .get(&local)
            .copied()
            .ok_or_else(|| Error("undeclared local".into()))
    }

    pub fn argument_pointer(&self, index: i32) -> Result<Id> {
        self.func_args
            .get(&index)
            .copied()
            .ok_or_else(|| Error(format!("no argument {index}")))
    }

    pub fn get_local(&mut self, dst: AggregateType, local: AstId) -> Result<Id> {
        let src = self.ast.var_type(local)?;
        let ty = self.get_type(src, 1)?;
        let pointer = self.local_pointer(local)?;
        let value = self.load(ty, pointer);
        self.bitcast_if_needed(dst, src, value)
    }

    fn get_argument(&mut self, dst: AggregateType, argument: AstId) -> Result<Id> {
        let Some(operand) = self.ast.as_operand(argument) else {
            fail!("not an operand");
        };
        let (src, index) = (operand.var_type, operand.value);
        let ty = self.get_type(src, 1)?;
        let pointer = self.argument_pointer(index)?;
        let value = self.load(ty, pointer);
        self.bitcast_if_needed(dst, src, value)
    }

    // ---- types

    /// `GetType(type, length)`; the length is 1 where the C# leaves it out.
    pub fn get_type(&mut self, kind: AggregateType, length: i32) -> Result<Id> {
        if kind.0 & AggregateType::Array.0 != 0 {
            let element = self.get_type(kind & !AggregateType::Array, 1)?;
            return Ok(if length > 0 {
                let u32_type = self.type_u32();
                let length = self.constant(u32_type, length);
                self.type_array(element, length)
            } else {
                self.type_runtime_array(element)
            });
        }
        if (kind & AggregateType::ElementCountMask).0 != 0 {
            let count = match kind & AggregateType::ElementCountMask {
                AggregateType::Vector2 => 2,
                AggregateType::Vector3 => 3,
                AggregateType::Vector4 => 4,
                _ => 1,
            };
            let element = self.get_type(kind & !AggregateType::ElementCountMask, 1)?;
            return Ok(self.type_vector(element, count));
        }
        Ok(match kind {
            AggregateType::Void => self.type_void(),
            AggregateType::Bool => self.type_bool(),
            AggregateType::FP32 => self.type_f32(),
            AggregateType::FP64 => self.type_f64(),
            AggregateType::S32 => self.type_s32(),
            AggregateType::U32 => self.type_u32(),
            _ => fail!("Invalid attribute type \"{}\".", kind.0),
        })
    }

    pub fn bitcast_if_needed(
        &mut self,
        dst: AggregateType,
        src: AggregateType,
        value: Id,
    ) -> Result<Id> {
        if dst == src {
            return Ok(value);
        }
        if dst == AggregateType::Bool {
            let bool_type = self.type_bool();
            let value = self.bitcast_if_needed(AggregateType::S32, src, value)?;
            let s32_type = self.type_s32();
            let zero = self.constant(s32_type, 0i32);
            Ok(self.inot_equal(bool_type, value, zero))
        } else if src == AggregateType::Bool {
            let s32_type = self.type_s32();
            let int_true = self.constant(s32_type, ir_consts::TRUE);
            let s32_type = self.type_s32();
            let int_false = self.constant(s32_type, ir_consts::FALSE);
            let s32_type = self.type_s32();
            let selected = self.select(s32_type, value, int_true, int_false);
            self.bitcast_if_needed(dst, AggregateType::S32, selected)
        } else {
            let ty = self.get_type(dst, 1)?;
            Ok(self.bitcast(ty, value))
        }
    }
}
