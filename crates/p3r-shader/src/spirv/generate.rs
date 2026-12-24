//! `SpirvGenerator.cs`: capabilities, functions, structured control flow and the entry point. Not ported: the task / mesh wrapper.

use super::context::{CodeGenContext, FunctionDeclaration};
use super::{CodeGenParameters, alu, declare, io_map};
use crate::ast::{
    Ast, AstBlockVisitor, AstId, AstKind, IoDefinition, StructuredFunction, StructuredProgramInfo,
    Visit,
};
use crate::error::{Result, fail};
use crate::net_map::NetSet;
use crate::spv::{
    AddressingModel, Capability, ExecutionMode, Id, LoopControl, MemoryModel, SelectionControl,
    StorageClass,
};
use crate::types::*;

pub fn generate(
    ast: &Ast,
    info: &StructuredProgramInfo,
    parameters: CodeGenParameters,
) -> Result<Vec<u32>> {
    let mut ctx = CodeGenContext::new(ast, info, parameters)?;
    let definitions = ctx.definitions;
    let stage = definitions.stage;
    let uses = |kind, variable| {
        info.io_definitions
            .contains(&IoDefinition::new(kind, variable, 0, 0))
    };
    let input = |variable| uses(StorageKind::Input, variable);
    let output = |variable| uses(StorageKind::Output, variable);

    ctx.add_capability(Capability::SHADER);

    // Raw global memory goes through physical storage buffer pointers, which take 64-bit physical addressing.
    if ctx.properties.uses_physical_pointers {
        ctx.add_capability(Capability::PHYSICAL_STORAGE_BUFFER_ADDRESSES);
        ctx.add_capability(Capability::INT64);
        ctx.add_extension("SPV_KHR_physical_storage_buffer");
        ctx.set_memory_model(
            AddressingModel::PHYSICAL_STORAGE_BUFFER64,
            MemoryModel::GLSL450,
        );
    } else {
        ctx.set_memory_model(AddressingModel::LOGICAL, MemoryModel::GLSL450);
    }

    for capability in [
        Capability::GROUP_NON_UNIFORM_BALLOT,
        Capability::GROUP_NON_UNIFORM_SHUFFLE,
        Capability::GROUP_NON_UNIFORM_VOTE,
        Capability::IMAGE_BUFFER,
        Capability::IMAGE_GATHER_EXTENDED,
        Capability::IMAGE_QUERY,
        Capability::SAMPLED_BUFFER,
    ] {
        ctx.add_capability(capability);
    }

    if ctx.host_capabilities.supports_shader_float64 {
        ctx.add_capability(Capability::FLOAT64);
    }

    match stage {
        ShaderStage::Fragment => {
            if input(IoVariable::Layer) || input(IoVariable::PrimitiveId) {
                ctx.add_capability(Capability::GEOMETRY);
            }
            if input(IoVariable::SampleId) {
                ctx.add_capability(Capability::SAMPLE_RATE_SHADING);
            }
            if input(IoVariable::BaryCoord) || input(IoVariable::BaryCoordNoPersp) {
                ctx.add_extension("SPV_KHR_fragment_shader_barycentric");
                ctx.add_capability(Capability::FRAGMENT_BARYCENTRIC_KHR);
            }
            if ctx.host_capabilities.supports_fragment_shader_interlock {
                ctx.add_capability(Capability::FRAGMENT_SHADER_PIXEL_INTERLOCK_EXT);
                ctx.add_extension("SPV_EXT_fragment_shader_interlock");
            }
        }
        ShaderStage::Geometry => {
            ctx.add_capability(Capability::GEOMETRY);
            if definitions.gp_passthrough
                && ctx.host_capabilities.supports_geometry_shader_passthrough
            {
                ctx.add_extension("SPV_NV_geometry_shader_passthrough");
                ctx.add_capability(Capability::GEOMETRY_SHADER_PASSTHROUGH_NV);
            }
        }
        ShaderStage::TessellationControl | ShaderStage::TessellationEvaluation => {
            ctx.add_capability(Capability::TESSELLATION);
        }
        ShaderStage::Vertex => ctx.add_capability(Capability::DRAW_PARAMETERS),
        _ => {}
    }

    if !matches!(
        stage,
        ShaderStage::Fragment | ShaderStage::Geometry | ShaderStage::Compute
    ) && (output(IoVariable::Layer) || output(IoVariable::ViewportIndex))
    {
        ctx.add_extension("SPV_EXT_shader_viewport_index_layer");
        ctx.add_capability(Capability::SHADER_VIEWPORT_INDEX_LAYER_EXT);
    }

    if output(IoVariable::ViewportMask) {
        ctx.add_extension("SPV_NV_viewport_array2");
        ctx.add_capability(Capability::SHADER_VIEWPORT_MASK_NV);
    }

    // The C# adds it to the program's own set.
    let mut io_definitions: NetSet<IoDefinition> = info.io_definitions.clone();
    if info
        .helper_functions_mask
        .intersects(HelperFunctionsMask::SwizzleAdd)
    {
        io_definitions.insert(IoDefinition::new(
            StorageKind::Input,
            IoVariable::SubgroupLaneId,
            0,
            0,
        ));
    }

    declare::declare_all(&mut ctx, &io_definitions)?;

    for function in &info.functions {
        let return_type = ctx.get_type(function.return_type, 1)?;
        let count = function.in_arguments.len() + function.out_arguments.len();
        let mut arguments = Vec::with_capacity(count);
        for index in 0..count {
            let ty = ctx.get_type(function.argument_type(index)?, 1)?;
            arguments.push(ctx.type_pointer(StorageClass::FUNCTION, ty));
        }
        let function_type = ctx.type_function(return_type, &arguments);
        let id = ctx.function(
            return_type,
            crate::spv::FunctionControl::NONE,
            function_type,
        );
        // Helpers whose body the shader build replaces keep their name.
        if function.name.starts_with("dmsh_") {
            ctx.name(id, &function.name);
        }
        ctx.functions.push(FunctionDeclaration {
            return_type: function.return_type,
            id,
        });
    }

    for (index, function) in info.functions.iter().enumerate() {
        generate_function(&mut ctx, index, function, &uses)?;
    }

    Ok(ctx.into_module().finish())
}

fn generate_function(
    ctx: &mut CodeGenContext,
    index: usize,
    function: &StructuredFunction,
    uses: &impl Fn(StorageKind, IoVariable) -> bool,
) -> Result<()> {
    let (_, id) = ctx.function_declaration(index as i32)?;

    ctx.return_type = function.return_type;
    ctx.add_function(id);
    ctx.start_function(index == 0);

    declare::declare_parameters(ctx, function)?;
    ctx.enter_block(function.main_block);
    declare::declare_locals(ctx, function)?;
    generate_block(ctx, function.main_block)?;

    // Functions must always end with a return.
    let ends = last_instruction(ctx.ast, function.main_block);
    if ends != Some(Instruction::Return) && ends != Some(Instruction::Discard) {
        ctx.ret();
    }
    ctx.function_end();

    if index == 0 {
        add_entry_point(ctx, id, uses)?;
    }
    Ok(())
}

/// The instruction of the block's last statement, when that is an operation.
fn last_instruction(ast: &Ast, block: AstId) -> Option<Instruction> {
    ast.last(block)
        .and_then(|last| ast.as_operation(last))
        .map(|operation| operation.inst)
}

fn add_entry_point(
    ctx: &mut CodeGenContext,
    function: Id,
    uses: &impl Fn(StorageKind, IoVariable) -> bool,
) -> Result<()> {
    let definitions = ctx.definitions;
    let model = io_map::execution_model(definitions.stage)?;
    let interface = ctx.main_interface();
    ctx.add_entry_point(model, function, "main", &interface);

    match definitions.stage {
        ShaderStage::TessellationControl => {
            let vertices = definitions.threads_per_input_primitive as u32;
            ctx.add_execution_mode(function, ExecutionMode::OUTPUT_VERTICES, &[vertices]);
        }
        ShaderStage::TessellationEvaluation => {
            let patch = match definitions.tess_patch_type() {
                TessPatchType::Isolines => ExecutionMode::ISOLINES,
                TessPatchType::Triangles => ExecutionMode::TRIANGLES,
                TessPatchType::Quads => ExecutionMode::QUADS,
            };
            ctx.add_execution_mode(function, patch, &[]);
            let spacing = match definitions.tess_spacing() {
                TessSpacing::EqualSpacing => ExecutionMode::SPACING_EQUAL,
                TessSpacing::FractionalEventSpacing => ExecutionMode::SPACING_FRACTIONAL_EVEN,
                TessSpacing::FractionalOddSpacing => ExecutionMode::SPACING_FRACTIONAL_ODD,
            };
            ctx.add_execution_mode(function, spacing, &[]);
            // The front face is inverted on Vulkan.
            let clockwise = definitions.tess_cw() ^ (ctx.target_api == TargetApi::Vulkan);
            let order = if clockwise {
                ExecutionMode::VERTEX_ORDER_CW
            } else {
                ExecutionMode::VERTEX_ORDER_CCW
            };
            ctx.add_execution_mode(function, order, &[]);
        }
        ShaderStage::Geometry => {
            let input = match definitions.input_topology() {
                InputTopology::Points => ExecutionMode::INPUT_POINTS,
                InputTopology::Lines => ExecutionMode::INPUT_LINES,
                InputTopology::LinesAdjacency => ExecutionMode::INPUT_LINES_ADJACENCY,
                InputTopology::Triangles => ExecutionMode::TRIANGLES,
                InputTopology::TrianglesAdjacency => ExecutionMode::INPUT_TRIANGLES_ADJACENCY,
            };
            ctx.add_execution_mode(function, input, &[]);
            let invocations = definitions.threads_per_input_primitive as u32;
            ctx.add_execution_mode(function, ExecutionMode::INVOCATIONS, &[invocations]);
            let output = match definitions.output_topology {
                OutputTopology::PointList => ExecutionMode::OUTPUT_POINTS,
                OutputTopology::LineStrip => ExecutionMode::OUTPUT_LINE_STRIP,
                OutputTopology::TriangleStrip => ExecutionMode::OUTPUT_TRIANGLE_STRIP,
                _ => fail!("Invalid output topology."),
            };
            ctx.add_execution_mode(function, output, &[]);
            let vertices = definitions.max_output_vertices as u32;
            ctx.add_execution_mode(function, ExecutionMode::OUTPUT_VERTICES, &[vertices]);
        }
        ShaderStage::Fragment => {
            let origin = if definitions.origin_upper_left() {
                ExecutionMode::ORIGIN_UPPER_LEFT
            } else {
                ExecutionMode::ORIGIN_LOWER_LEFT
            };
            ctx.add_execution_mode(function, origin, &[]);
            if uses(StorageKind::Output, IoVariable::FragmentOutputDepth) {
                ctx.add_execution_mode(function, ExecutionMode::DEPTH_REPLACING, &[]);
            }
            if definitions.early_z_force() {
                ctx.add_execution_mode(function, ExecutionMode::EARLY_FRAGMENT_TESTS, &[]);
            }
            if ctx
                .info
                .helper_functions_mask
                .intersects(HelperFunctionsMask::FSI)
                && ctx.host_capabilities.supports_fragment_shader_interlock
            {
                ctx.add_execution_mode(function, ExecutionMode::PIXEL_INTERLOCK_ORDERED_EXT, &[]);
            }
        }
        ShaderStage::Compute => {
            let size = [
                definitions.compute_local_size_x as u32,
                definitions.compute_local_size_y as u32,
                definitions.compute_local_size_z as u32,
            ];
            ctx.add_execution_mode(function, ExecutionMode::LOCAL_SIZE, &size);
        }
        _ => {}
    }
    Ok(())
}

fn is_else(ast: &Ast, node: Option<AstId>, or_else_if: bool) -> bool {
    node.and_then(|n| ast.block_kind(n)).is_some_and(|kind| {
        kind == AstBlockType::Else || (or_else_if && kind == AstBlockType::ElseIf)
    })
}

fn condition(ctx: &mut CodeGenContext, block: AstId) -> Result<Id> {
    let Some(condition) = ctx.ast.condition(block) else {
        fail!("a block without its condition");
    };
    ctx.get(AggregateType::Bool, condition)
}

fn generate_block(ctx: &mut CodeGenContext, main: AstId) -> Result<()> {
    let ast = ctx.ast;
    let mut visitor = AstBlockVisitor::new(main);
    ctx.loop_targets.clear();

    while let Some(visit) = visitor.next(ast) {
        match visit {
            Visit::Entered(block) => {
                let merge_block = ctx.parent_block(block)?;
                if ast.block_kind(block) == Some(AstBlockType::If) {
                    let next = ast.next(block);
                    let if_false = match next {
                        Some(next) if is_else(ast, Some(next), false) => next,
                        _ => merge_block,
                    };
                    let condition = condition(ctx, block)?;
                    let merge = ctx.next_label(merge_block);
                    ctx.selection_merge(merge, SelectionControl::NONE);
                    let when_true = ctx.next_label(block);
                    let when_false = ctx.next_label(if_false);
                    ctx.branch_conditional(condition, when_true, when_false);
                } else if ast.block_kind(block) == Some(AstBlockType::DoWhile) {
                    let continue_target = ctx.label();
                    let header = ctx.new_block();
                    ctx.loop_targets.insert(block, (header, continue_target));
                    let merge = ctx.next_label(merge_block);
                    ctx.loop_merge(merge, continue_target, LoopControl::NONE);
                    let first = ctx.first_label(block);
                    ctx.branch(first);
                }
                ctx.enter_block(block);
            }
            Visit::Left(block) => {
                let Some(parent) = ast[block].parent() else {
                    continue;
                };
                if ast.block_kind(block) == Some(AstBlockType::DoWhile) {
                    // Jump back to the loop's header while the condition holds.
                    let Some(&(header, continue_target)) = ctx.loop_targets.get(&block) else {
                        fail!("a loop that was never entered");
                    };
                    ctx.branch(continue_target);
                    ctx.add_label(continue_target);
                    let condition = condition(ctx, block)?;
                    let merge = ctx.next_label(parent);
                    ctx.branch_conditional(condition, header, merge);
                } else {
                    // Only if the last instruction did not already leave.
                    let leaves = matches!(
                        last_instruction(ast, block),
                        Some(
                            Instruction::Discard
                                | Instruction::LoopBreak
                                | Instruction::LoopContinue
                                | Instruction::Return
                        )
                    );
                    if !leaves {
                        let next = ctx.next_label(parent);
                        ctx.branch(next);
                    }
                }
                // Re-enter the parent block.
                if !is_else(ast, ast.next(block), true) {
                    ctx.enter_block(parent);
                }
            }
            Visit::Node(node) => match &ast[node].kind {
                AstKind::Assignment(assignment) => {
                    let Some(destination) = ast.as_operand(assignment.destination) else {
                        fail!("an assignment to something that is no operand");
                    };
                    match destination.kind {
                        OperandType::LocalVariable => {
                            let source = ctx.get(destination.var_type, assignment.source())?;
                            let pointer = ctx.local_pointer(assignment.destination)?;
                            ctx.store(pointer, source);
                        }
                        OperandType::Argument => {
                            let source = ctx.get(destination.var_type, assignment.source())?;
                            let pointer = ctx.argument_pointer(destination.value)?;
                            ctx.store(pointer, source);
                        }
                        other => fail!("unsupported destination {}", other.name()),
                    }
                }
                AstKind::Operation(operation) => {
                    alu::generate(ctx, operation)?;
                }
                _ => {}
            },
        }
    }
    Ok(())
}
