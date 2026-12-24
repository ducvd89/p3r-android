//! `StructuredProgram.MakeStructuredProgram`: the IR after the passes to the structured program. Only what the game reaches: the target
//! is SPIR-V, and `DebugMode` is always on, so `AstOptimizer` does nothing but `RemoveEmptyBlocks`.

use std::collections::{HashSet, VecDeque};

use super::context::{StructureResources, StructuredProgramContext};
use super::{
    Ast, AstId, IoDefinition, StructuredProgramInfo, get_dest_var_type, get_src_var_type,
    get_var_type, goto, loop_exit, optimizer, phi_functions,
};
use crate::defs::{AttributeUsage, ShaderDefinitions};
use crate::error::{Error, Result, fail};
use crate::ir::{Function, Ir, NodeKind, OpId, OperandId, TextureData};
use crate::types::{
    AggregateType, HelperFunctionsMask, Instruction, IoVariable, OperandType, SamplerType,
    StorageKind,
};

// The parameters of every function are S32.
const FUNC_PARAMETER_TYPE: AggregateType = AggregateType::S32;

pub fn make_structured_program(
    ir: &mut Ir,
    functions: &[Function],
    attribute_usage: &AttributeUsage,
    definitions: &ShaderDefinitions,
    resource_manager: &mut dyn StructureResources,
) -> Result<(Ast, StructuredProgramInfo)> {
    let mut context = StructuredProgramContext::new(attribute_usage, definitions, resource_manager);

    // Which functions run subgroup operations (themselves or in a callee), for LoopExitCohort.
    let subgroup_functions = loop_exit::subgroup_functions(ir, functions)?;

    for function in functions {
        let return_type = if function.returns_value {
            FUNC_PARAMETER_TYPE
        } else {
            AggregateType::Void
        };
        let arguments = |count: i32| {
            usize::try_from(count)
                .map(|count| vec![FUNC_PARAMETER_TYPE; count])
                .map_err(|_| Error("a negative argument count".into()))
        };
        let in_arguments = arguments(function.in_arguments_count)?;
        let out_arguments = arguments(function.out_arguments_count)?;

        context.enter_function(
            function.blocks.len(),
            function.name.clone(),
            return_type,
            in_arguments,
            out_arguments,
        );

        phi_functions::remove(ir, &function.blocks)?;

        for &block in &function.blocks {
            context.enter_block(ir, block)?;

            let mut node = ir[block].first();
            while let Some(op) = node {
                if is_branch_inst(ir[op].inst()) {
                    context.leave_block(ir, block, op)?;
                } else {
                    add_operation(&mut context, ir, op, functions)?;
                }
                node = ir[op].next();
            }
        }

        let gotos = context.take_gotos();
        goto::eliminate(&mut context.ast, gotos)?;

        let main_block = context.current_function()?.main_block;
        loop_exit::apply(&mut context.ast, main_block, &subgroup_functions)?;

        optimizer::remove_empty_blocks(&mut context.ast, main_block)?;

        context.leave_function();
    }

    Ok((context.ast, context.info))
}

fn add_operation(
    context: &mut StructuredProgramContext,
    ir: &Ir,
    op: OpId,
    functions: &[Function],
) -> Result<()> {
    let operation = &ir[op];
    if operation.is_phi() {
        fail!("a phi node left in a block");
    }
    let mut inst = operation.inst();
    let storage_kind = operation.storage_kind;
    let sources_count = operation.sources_count();

    if inst == Instruction::Load || inst == Instruction::Store {
        if storage_kind.is_input_or_output() {
            let variable = ir[operation.src(0)?].value();
            let io_variable = IoVariable::from_value(variable)
                .ok_or_else(|| Error(format!("unknown io variable {variable}")))?;
            let is_output = storage_kind.is_output();
            let mut location = 0;
            let mut component = 0;

            if context
                .definitions
                .has_per_location_input_or_output(io_variable, is_output)
            {
                location = ir[operation.src(1)?].value();

                if sources_count > 2 {
                    let third = &ir[operation.src(2)?];
                    if third.kind() == OperandType::Constant
                        && context
                            .definitions
                            .has_per_location_input_or_output_component(
                                io_variable,
                                location,
                                third.value(),
                                is_output,
                            )
                    {
                        component = third.value();
                    }
                }
            }

            context.info.io_definitions.insert(IoDefinition::new(
                storage_kind,
                io_variable,
                location,
                component,
            ));
        } else if storage_kind == StorageKind::ConstantBuffer
            && ir[operation.src(0)?].kind() == OperandType::Constant
        {
            let binding = ir[operation.src(0)?].value();
            context
                .resource_manager
                .set_used_constant_buffer_binding(binding);

            if inst == Instruction::Load && sources_count == 4 {
                let (vec, elem) = (&ir[operation.src(2)?], &ir[operation.src(3)?]);
                let fixed_offset =
                    vec.kind() == OperandType::Constant && elem.kind() == OperandType::Constant;
                let word = if fixed_offset {
                    vec.value().wrapping_mul(4).wrapping_add(elem.value())
                } else {
                    0
                };
                context
                    .resource_manager
                    .note_uniform_read(binding, fixed_offset, word);
            }
        }
    }

    let vector_dest = is_vector_dest_inst(inst);
    let dests_count = operation.dests_count();
    let out_dests_count = if dests_count != 0 && !vector_dest {
        dests_count - 1
    } else {
        0
    };

    let mut sources = Vec::with_capacity(sources_count + out_dests_count);

    if inst == Instruction::Call {
        // SPIR-V wants every parameter copied to a local before the call. The first source is the function index.
        let func_index = &ir[operation.src(0)?];
        if func_index.kind() != OperandType::Constant {
            fail!("a call of a function that is not a constant");
        }
        let func_index = func_index.value();
        sources.push(context.ast.constant(func_index));

        let in_args_count = usize::try_from(func_index)
            .ok()
            .and_then(|i| functions.get(i))
            .ok_or_else(|| Error(format!("no function {func_index}")))?
            .in_arguments_count;

        for index in 1..sources_count {
            let source = context.get_operand_or_cb_load(ir, operation.src(index)?)?;

            if (index as i64 - 1) < i64::from(in_args_count) {
                let arg_temp = context.new_temp(FUNC_PARAMETER_TYPE)?;
                let asg = context.ast.assignment(arg_temp, source);
                context.add_node(asg)?;
                sources.push(arg_temp);
            } else {
                sources.push(source);
            }
        }
    } else {
        for index in 0..sources_count {
            sources.push(context.get_operand_or_cb_load(ir, operation.src(index)?)?);
        }
    }

    for index in 0..out_dests_count {
        let Some(dest) = operation.get_dest(1 + index) else {
            fail!("a null out destination");
        };
        let oper = context.get_operand(ir, dest)?;
        let var_type = get_src_var_type(inst, sources_count + index)?;
        set_var_type(&mut context.ast, oper, var_type)?;
        // `sources[sourcesCount + index]`: with no source before them the list is as long.
        sources.push(oper);
    }

    let texture = operation.texture().copied();
    let components_count = (operation.index as u32).count_ones();

    if vector_dest && components_count > 1 {
        let mut dest_type = get_dest_var_type(inst)?;

        let source = if let Some(data) = texture {
            if inst == Instruction::ImageLoad {
                dest_type = data.format.component_type();
            }
            texture_operation(context, inst, data, operation.index, sources)
        } else {
            context.ast.operation_indexed(
                inst,
                operation.storage_kind,
                operation.force_precise,
                operation.index,
                sources,
                sources_count,
            )
        };

        let dest_elem_type = dest_type;

        dest_type = match components_count {
            2 => dest_type | AggregateType::Vector2,
            3 => dest_type | AggregateType::Vector3,
            4 => dest_type | AggregateType::Vector4,
            _ => dest_type,
        };

        let dest_vec = context.new_temp(dest_type)?;
        let asg = context.ast.assignment(dest_vec, source);
        context.add_node(asg)?;

        for i in 0..dests_count {
            let Some(dest) = operation.get_dest(i) else {
                fail!("a null destination");
            };
            let dest = context.get_operand(ir, dest)?;
            let index = context.ast.constant(i as i32);
            set_var_type(&mut context.ast, dest, dest_elem_type)?;

            let extract = context.ast.operation(
                Instruction::VectorExtract,
                StorageKind::None,
                false,
                vec![dest_vec, index],
                2,
            );
            let asg = context.ast.assignment(dest, extract);
            context.add_node(asg)?;
        }
    } else if let Some(dest_operand) = operation.dest() {
        let dest = context.get_operand(ir, dest_operand)?;

        // Bitwise operations on bools only become logical ones.
        if is_bitwise_inst(inst)
            && are_all_source_types_equal(&context.ast, &sources, AggregateType::Bool)
        {
            inst = get_logical_from_bitwise_inst(inst)?;
        }

        let is_cond_sel = inst == Instruction::ConditionalSelect;
        let is_copy = inst == Instruction::Copy;

        let var_type = if is_cond_sel || is_copy {
            let var_type = get_var_type_from_uses(ir, dest_operand)?;
            if is_cond_sel && var_type == AggregateType::FP32 {
                inst = inst | Instruction::FP32;
            }
            var_type
        } else {
            get_dest_var_type(inst)?
        };
        set_var_type(&mut context.ast, dest, var_type)?;

        // The texture operation takes the instruction as it now is.
        let source = if let Some(data) = texture {
            if operation.inst() == Instruction::ImageLoad {
                set_var_type(&mut context.ast, dest, data.format.component_type())?;
            }
            texture_operation(context, inst, data, operation.index, sources)
        } else if !is_copy {
            context.ast.operation_indexed(
                inst,
                operation.storage_kind,
                operation.force_precise,
                operation.index,
                sources,
                sources_count,
            )
        } else {
            *sources
                .first()
                .ok_or_else(|| Error("a copy without a source".into()))?
        };

        let asg = context.ast.assignment(dest, source);
        context.add_node(asg)?;
    } else if operation.inst() == Instruction::Comment {
        let Some(text) = ir.comment_text(op) else {
            fail!("a comment without a text");
        };
        let comment = context.ast.comment(text);
        context.add_node(comment)?;
    } else if let Some(data) = texture {
        let source = texture_operation(context, inst, data, operation.index, sources);
        context.add_node(source)?;
    } else {
        let node = context.ast.operation_indexed(
            inst,
            operation.storage_kind,
            operation.force_precise,
            operation.index,
            sources,
            sources_count,
        );
        context.add_node(node)?;
    }

    // NVIDIA's instructions the code generator needs helper functions for.
    let mask = match operation.inst() {
        Instruction::MultiplyHighS32 => HelperFunctionsMask::MultiplyHighS32,
        Instruction::MultiplyHighU32 => HelperFunctionsMask::MultiplyHighU32,
        Instruction::SwizzleAdd => HelperFunctionsMask::SwizzleAdd,
        Instruction::FSIBegin | Instruction::FSIEnd => HelperFunctionsMask::FSI,
        _ => return Ok(()),
    };
    context.info.helper_functions_mask |= mask;
    Ok(())
}

/// `GetAstTextureOperation`.
fn texture_operation(
    context: &mut StructuredProgramContext,
    inst: Instruction,
    data: TextureData,
    index: i32,
    sources: Vec<AstId>,
) -> AstId {
    if (data.sampler_type & SamplerType::Mask) == SamplerType::TextureBuffer {
        context
            .resource_manager
            .note_buffer_resource(inst.is_image(), data.set, data.binding);
    }
    context.ast.texture_operation(inst, data, index, sources)
}

fn set_var_type(ast: &mut Ast, operand: AstId, var_type: AggregateType) -> Result<()> {
    let Some(o) = ast.as_operand_mut(operand) else {
        fail!("not an operand");
    };
    o.var_type = var_type;
    Ok(())
}

fn get_var_type_from_uses(ir: &Ir, dest: OperandId) -> Result<AggregateType> {
    // Only looked up.
    let mut visited = HashSet::from([dest]);
    let mut pending = VecDeque::from([dest]);

    while let Some(operand) = pending.pop_front() {
        for use_node in ir[operand].use_ops() {
            let node = &ir[use_node];
            // A `PhiNode` is not an `Operation`.
            if matches!(node.kind, NodeKind::Phi(_)) {
                continue;
            }

            if node.inst() == Instruction::Copy {
                let Some(target) = node.dest() else {
                    fail!("a copy without a destination");
                };
                if ir[target].kind() == OperandType::LocalVariable {
                    if visited.insert(target) {
                        pending.push_back(target);
                        break;
                    }
                } else {
                    return get_var_type(ir[target].kind());
                }
            } else {
                for index in 0..node.sources_count() {
                    if node.get_source(index) == Some(operand) {
                        return get_src_var_type(node.inst(), index);
                    }
                }
            }
        }
    }

    Ok(AggregateType::S32)
}

fn are_all_source_types_equal(ast: &Ast, sources: &[AstId], kind: AggregateType) -> bool {
    sources
        .iter()
        .all(|&s| ast.as_operand(s).is_some_and(|o| o.var_type == kind))
}

fn is_vector_dest_inst(inst: Instruction) -> bool {
    matches!(inst, Instruction::ImageLoad | Instruction::TextureSample)
}

fn is_branch_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::Branch | Instruction::BranchIfFalse | Instruction::BranchIfTrue
    )
}

fn is_bitwise_inst(inst: Instruction) -> bool {
    matches!(
        inst,
        Instruction::BitwiseAnd
            | Instruction::BitwiseExclusiveOr
            | Instruction::BitwiseNot
            | Instruction::BitwiseOr
    )
}

fn get_logical_from_bitwise_inst(inst: Instruction) -> Result<Instruction> {
    Ok(match inst {
        Instruction::BitwiseAnd => Instruction::LogicalAnd,
        Instruction::BitwiseExclusiveOr => Instruction::LogicalExclusiveOr,
        Instruction::BitwiseNot => Instruction::LogicalNot,
        Instruction::BitwiseOr => Instruction::LogicalOr,
        _ => fail!("Unexpected instruction \"{inst:?}\"."),
    })
}
