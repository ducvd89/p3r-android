//! `Instructions.cs`: the dispatch, and the arithmetic, logic, comparison, conversion, subgroup and control instructions. Textures and
//! images are in `texture`, buffers and atomics in `memory`.

use super::context::CodeGenContext;
use super::{OperationResult, memory, texture};
use crate::ast::{AstOperation, IoDefinition};
use crate::error::{Error, Result, fail};
use crate::spv::{Decoration, Id, MemorySemantics, Module, Scope};
use crate::types::*;

type Unary = fn(&mut Module, Id, Id) -> Id;
type Binary = fn(&mut Module, Id, Id, Id) -> Id;
type Ternary = fn(&mut Module, Id, Id, Id, Id) -> Id;

pub(super) const DEFAULT_MEMORY_SEMANTICS: MemorySemantics = MemorySemantics(
    MemorySemantics::IMAGE_MEMORY.0
        | MemorySemantics::ATOMIC_COUNTER_MEMORY.0
        | MemorySemantics::WORKGROUP_MEMORY.0
        | MemorySemantics::UNIFORM_MEMORY.0
        | MemorySemantics::ACQUIRE_RELEASE.0,
);

/// `GetSource(index)`.
pub(super) fn source(operation: &AstOperation, index: usize) -> Result<crate::ast::AstId> {
    operation
        .sources()
        .get(index)
        .copied()
        .ok_or_else(|| Error(format!("{:?} has no source {index}", operation.inst)))
}

pub fn generate<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    use Instruction as I;
    match op.inst & I::Mask {
        I::Absolute => unary(ctx, op, Some(Module::glsl_f_abs), Some(Module::glsl_s_abs)),
        I::Add => binary(ctx, op, Some(Module::fadd), Some(Module::iadd)),
        I::AtomicAdd => memory::atomic_add(ctx, op),
        I::AtomicAnd => memory::atomic_and(ctx, op),
        I::AtomicCompareAndSwap => memory::atomic_compare_and_swap(ctx, op),
        I::AtomicMinS32 => memory::atomic_min_s32(ctx, op),
        I::AtomicMinU32 => memory::atomic_min_u32(ctx, op),
        I::AtomicMaxS32 => memory::atomic_max_s32(ctx, op),
        I::AtomicMaxU32 => memory::atomic_max_u32(ctx, op),
        I::AtomicOr => memory::atomic_or(ctx, op),
        I::AtomicSwap => memory::atomic_swap(ctx, op),
        I::AtomicXor => memory::atomic_xor(ctx, op),
        I::Ballot => ballot(ctx, op),
        I::Barrier => barrier(ctx),
        I::SubgroupBarrier => subgroup_barrier(ctx),
        I::BitCount => unary_s32(ctx, op, Module::bit_count),
        I::BitfieldExtractS32 => bitfield_extract_s32(ctx, op),
        I::BitfieldExtractU32 => ternary_u32(ctx, op, Module::bit_field_u_extract),
        I::BitfieldInsert => bitfield_insert(ctx, op),
        I::BitfieldReverse => unary_s32(ctx, op, Module::bit_reverse),
        I::BitwiseAnd => binary_s32(ctx, op, Module::bitwise_and),
        I::BitwiseExclusiveOr => binary_s32(ctx, op, Module::bitwise_xor),
        I::BitwiseNot => unary_s32(ctx, op, Module::not),
        I::BitwiseOr => binary_s32(ctx, op, Module::bitwise_or),
        I::Call => call(ctx, op),
        I::Ceiling => unary(ctx, op, Some(Module::glsl_ceil), None),
        I::Clamp => ternary(
            ctx,
            op,
            Some(Module::glsl_f_clamp),
            Some(Module::glsl_s_clamp),
        ),
        I::ClampU32 => ternary_u32(ctx, op, Module::glsl_u_clamp),
        I::Comment => Ok(OperationResult::INVALID),
        I::CompareEqual => compare(ctx, op, Module::ford_equal, Module::iequal),
        I::CompareGreater => compare(ctx, op, Module::ford_greater_than, Module::sgreater_than),
        I::CompareGreaterOrEqual => compare(
            ctx,
            op,
            Module::ford_greater_than_equal,
            Module::sgreater_than_equal,
        ),
        I::CompareGreaterOrEqualU32 => compare_u32(ctx, op, Module::ugreater_than_equal),
        I::CompareGreaterU32 => compare_u32(ctx, op, Module::ugreater_than),
        I::CompareLess => compare(ctx, op, Module::ford_less_than, Module::sless_than),
        I::CompareLessOrEqual => compare(
            ctx,
            op,
            Module::ford_less_than_equal,
            Module::sless_than_equal,
        ),
        I::CompareLessOrEqualU32 => compare_u32(ctx, op, Module::uless_than_equal),
        I::CompareLessU32 => compare_u32(ctx, op, Module::uless_than),
        I::CompareNotEqual => compare(ctx, op, Module::ford_not_equal, Module::inot_equal),
        I::ConditionalSelect => conditional_select(ctx, op),
        I::ConvertFP32ToFP64 => convert(ctx, op, F32, F64, Module::f_convert),
        I::ConvertFP32ToS32 => convert(ctx, op, F32, S32, Module::convert_f_to_s),
        I::ConvertFP32ToU32 => convert(ctx, op, F32, U32, Module::convert_f_to_u),
        I::ConvertFP64ToFP32 => convert(ctx, op, F64, F32, Module::f_convert),
        I::ConvertFP64ToS32 => convert(ctx, op, F64, S32, Module::convert_f_to_s),
        I::ConvertFP64ToU32 => convert(ctx, op, F64, U32, Module::convert_f_to_u),
        I::ConvertS32ToFP32 => convert(ctx, op, S32, F32, Module::convert_s_to_f),
        I::ConvertS32ToFP64 => convert(ctx, op, S32, F64, Module::convert_s_to_f),
        I::ConvertU32ToFP32 => convert(ctx, op, U32, F32, Module::convert_u_to_f),
        I::ConvertU32ToFP64 => convert(ctx, op, U32, F64, Module::convert_u_to_f),
        I::Cosine => unary(ctx, op, Some(Module::glsl_cos), None),
        I::Ddx => unary_fp32(ctx, op, Module::dpdx),
        I::Ddy => unary_fp32(ctx, op, Module::dpdy),
        I::Discard => {
            ctx.kill();
            Ok(OperationResult::INVALID)
        }
        I::Divide => binary(ctx, op, Some(Module::fdiv), Some(Module::sdiv)),
        I::EmitVertex => {
            ctx.emit_vertex();
            Ok(OperationResult::INVALID)
        }
        I::EndPrimitive => {
            ctx.end_primitive();
            Ok(OperationResult::INVALID)
        }
        I::ExponentB2 => unary(ctx, op, Some(Module::glsl_exp2), None),
        I::FSIBegin => {
            if ctx.host_capabilities.supports_fragment_shader_interlock {
                ctx.begin_invocation_interlock();
            }
            Ok(OperationResult::INVALID)
        }
        I::FSIEnd => {
            if ctx.host_capabilities.supports_fragment_shader_interlock {
                ctx.end_invocation_interlock();
            }
            Ok(OperationResult::INVALID)
        }
        I::FindLSB => find(ctx, op, U32, Module::glsl_find_i_lsb),
        I::FindMSBS32 => find(ctx, op, S32, Module::glsl_find_s_msb),
        I::FindMSBU32 => find(ctx, op, U32, Module::glsl_find_u_msb),
        I::Floor => unary(ctx, op, Some(Module::glsl_floor), None),
        I::FusedMultiplyAdd => ternary(ctx, op, Some(Module::glsl_fma), None),
        I::GroupMemoryBarrier => memory_barrier(ctx, Scope::WORKGROUP),
        I::ImageAtomic => texture::image_atomic(ctx, op),
        I::ImageLoad => texture::image_load(ctx, op),
        I::ImageStore => texture::image_store(ctx, op),
        I::IsNan => is_nan(ctx, op),
        I::Load => memory::load(ctx, op),
        I::Lod => texture::lod(ctx, op),
        I::LogarithmB2 => unary(ctx, op, Some(Module::glsl_log2), None),
        I::LogicalAnd => binary_bool(ctx, op, Module::logical_and),
        I::LogicalExclusiveOr => binary_bool(ctx, op, Module::logical_not_equal),
        I::LogicalNot => unary_bool(ctx, op, Module::logical_not),
        I::LogicalOr => binary_bool(ctx, op, Module::logical_or),
        I::LoopBreak => loop_break(ctx),
        I::LoopContinue => loop_continue(ctx),
        I::Maximum => binary(ctx, op, Some(Module::glsl_f_max), Some(Module::glsl_s_max)),
        I::MaximumU32 => binary_u32(ctx, op, Module::glsl_u_max),
        I::MemoryBarrier => memory_barrier(ctx, Scope::DEVICE),
        I::Minimum => binary(ctx, op, Some(Module::glsl_f_min), Some(Module::glsl_s_min)),
        I::MinimumU32 => binary_u32(ctx, op, Module::glsl_u_min),
        I::Modulo => binary(ctx, op, Some(Module::fmod), None),
        I::Multiply => binary(ctx, op, Some(Module::fmul), Some(Module::imul)),
        I::MultiplyHighS32 => multiply_high(ctx, op, S32, Module::smul_extended),
        I::MultiplyHighU32 => multiply_high(ctx, op, U32, Module::umul_extended),
        I::Negate => unary(ctx, op, Some(Module::f_negate), Some(Module::s_negate)),
        I::PackDouble2x32 => pack(ctx, op, U32, F64, Module::glsl_pack_double2x32),
        I::PackHalf2x16 => pack(ctx, op, F32, U32, Module::glsl_pack_half2x16),
        I::ReciprocalSquareRoot => unary(ctx, op, Some(Module::glsl_inverse_sqrt), None),
        I::Return => return_(ctx, op),
        I::Round => unary(ctx, op, Some(Module::glsl_round_even), None),
        I::ShiftLeft => binary_s32(ctx, op, Module::shift_left_logical),
        I::ShiftRightS32 => binary_s32(ctx, op, Module::shift_right_arithmetic),
        I::ShiftRightU32 => binary_s32(ctx, op, Module::shift_right_logical),
        I::Shuffle => shuffle(ctx, op, Module::group_non_uniform_shuffle),
        I::ShuffleDown => shuffle(ctx, op, Module::group_non_uniform_shuffle_down),
        I::ShuffleUp => shuffle(ctx, op, Module::group_non_uniform_shuffle_up),
        I::ShuffleXor => shuffle(ctx, op, Module::group_non_uniform_shuffle_xor),
        I::Sine => unary(ctx, op, Some(Module::glsl_sin), None),
        I::SquareRoot => unary(ctx, op, Some(Module::glsl_sqrt), None),
        I::Store => memory::store(ctx, op),
        I::Subtract => binary(ctx, op, Some(Module::fsub), Some(Module::isub)),
        I::SwizzleAdd => swizzle_add(ctx, op),
        I::TextureSample => texture::texture_sample(ctx, op),
        I::TextureQuerySamples => texture::texture_query_samples(ctx, op),
        I::TextureQuerySize => texture::texture_query_size(ctx, op),
        I::Truncate => unary(ctx, op, Some(Module::glsl_trunc), None),
        I::UnpackDouble2x32 => unpack(ctx, op, F64, U32, Module::glsl_unpack_double2x32),
        I::UnpackHalf2x16 => unpack(ctx, op, U32, F32, Module::glsl_unpack_half2x16),
        I::VectorExtract => vector_extract(ctx, op),
        I::VoteAll => vote(ctx, op, Module::group_non_uniform_all),
        I::VoteAllEqual => vote(ctx, op, Module::group_non_uniform_all_equal),
        I::VoteAny => vote(ctx, op, Module::group_non_uniform_any),
        other => fail!("unsupported instruction {}", other.name()),
    }
}

const F32: AggregateType = AggregateType::FP32;
const F64: AggregateType = AggregateType::FP64;
const S32: AggregateType = AggregateType::S32;
const U32: AggregateType = AggregateType::U32;

// ---- subgroups and barriers

fn ballot<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let source = source(op, 0)?;
    let u32_type = ctx.type_u32();
    let uvec4_type = ctx.type_vector(u32_type, 4);
    let u32_type = ctx.type_u32();
    let execution = ctx.constant(u32_type, Scope::SUBGROUP);
    let predicate = ctx.get(AggregateType::Bool, source)?;
    let mask_vector = ctx.group_non_uniform_ballot(uvec4_type, execution, predicate);
    let u32_type = ctx.type_u32();
    let mask = ctx.composite_extract(u32_type, mask_vector, &[op.index as u32]);
    Ok(OperationResult::new(U32, mask))
}

/// `Constant(TypeU32(), value)` for a scope or memory semantics.
fn u32_typed(ctx: &mut CodeGenContext, value: impl Into<crate::spv::Literal>) -> Id {
    let u32_type = ctx.type_u32();
    ctx.constant(u32_type, value)
}

/// The memory a workgroup barrier orders.
fn shared_semantics(ctx: &CodeGenContext) -> MemorySemantics {
    let semantics = MemorySemantics::WORKGROUP_MEMORY | MemorySemantics::ACQUIRE_RELEASE;
    if ctx.properties.shared_spill.is_some() {
        semantics | MemorySemantics::UNIFORM_MEMORY
    } else {
        semantics
    }
}

fn barrier(ctx: &mut CodeGenContext) -> Result<OperationResult> {
    // A barrier in divergent control flow may hang the GPU: it is left out.
    if !ctx.host_capabilities.supports_shader_barrier_divergence
        && (ctx.ast.block_kind(ctx.current_block) != Some(AstBlockType::Main)
            || ctx.may_have_returned
            || !ctx.is_main_function)
    {
        return Ok(OperationResult::INVALID);
    }
    control_barrier(ctx, Scope::WORKGROUP)
}

fn subgroup_barrier(ctx: &mut CodeGenContext) -> Result<OperationResult> {
    control_barrier(ctx, Scope::SUBGROUP)
}

fn control_barrier(ctx: &mut CodeGenContext, scope: Scope) -> Result<OperationResult> {
    let execution = u32_typed(ctx, scope);
    let memory = u32_typed(ctx, scope);
    let semantics = shared_semantics(ctx);
    let semantics = u32_typed(ctx, semantics);
    ctx.control_barrier(execution, memory, semantics);
    Ok(OperationResult::INVALID)
}

fn memory_barrier(ctx: &mut CodeGenContext, scope: Scope) -> Result<OperationResult> {
    let scope = u32_typed(ctx, scope);
    let semantics = u32_typed(ctx, DEFAULT_MEMORY_SEMANTICS);
    ctx.memory_barrier(scope, semantics);
    Ok(OperationResult::INVALID)
}

fn shuffle<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Ternary,
) -> Result<OperationResult> {
    let value = ctx.get_fp32(source(op, 0)?)?;
    let index = ctx.get_u32(source(op, 1)?)?;
    let f32_type = ctx.type_f32();
    let scope = u32_typed(ctx, Scope::SUBGROUP);
    let result = emit(ctx, f32_type, scope, value, index);
    Ok(OperationResult::new(F32, result))
}

fn vote<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Binary,
) -> Result<OperationResult> {
    let execution = u32_typed(ctx, Scope::SUBGROUP);
    let bool_type = ctx.type_bool();
    let predicate = ctx.get(AggregateType::Bool, source(op, 0)?)?;
    let result = emit(ctx, bool_type, execution, predicate);
    Ok(OperationResult::new(AggregateType::Bool, result))
}

pub(super) fn scalar_input(ctx: &mut CodeGenContext, io_variable: IoVariable) -> Result<Id> {
    let Some((_, kind)) = super::io_map::spirv_built_in(io_variable) else {
        fail!("Unknown variable {}.", io_variable.name());
    };
    let definition = IoDefinition::new(StorageKind::Input, io_variable, 0, 0);
    let ty = ctx.get_type(kind & AggregateType::ElementTypeMask, 1)?;
    let pointer = ctx.input(definition)?;
    Ok(ctx.load(ty, pointer))
}

fn swizzle_add<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let x = ctx.get(F32, source(op, 0)?)?;
    let y = ctx.get(F32, source(op, 1)?)?;
    let mask = ctx.get(U32, source(op, 2)?)?;

    let f32_type = ctx.type_f32();
    let v4_type = ctx.type_vector(f32_type, 4);
    let one = ctx.get_constant(F32, 1.0f32.to_bits() as i32)?;
    let minus_one = ctx.get_constant(F32, (-1.0f32).to_bits() as i32)?;
    let zero = ctx.get_constant(F32, 0)?;
    let x_lut = ctx.constant_composite(v4_type, &[one, minus_one, one, zero]);
    let y_lut = ctx.constant_composite(v4_type, &[one, one, minus_one, one]);

    let three = u32_typed(ctx, 3i32);

    let thread_id = scalar_input(ctx, IoVariable::SubgroupLaneId)?;
    let u32_type = ctx.type_u32();
    let shift = ctx.bitwise_and(u32_type, thread_id, three);
    let one_shift = u32_typed(ctx, 1i32);
    let shift = ctx.shift_left_logical(u32_type, shift, one_shift);
    let lut_index = ctx.shift_right_logical(u32_type, mask, shift);
    let lut_index = ctx.bitwise_and(u32_type, lut_index, three);

    let f32_type = ctx.type_f32();
    let x_value = ctx.vector_extract_dynamic(f32_type, x_lut, lut_index);
    let y_value = ctx.vector_extract_dynamic(f32_type, y_lut, lut_index);

    let x_result = ctx.fmul(f32_type, x, x_value);
    let y_result = ctx.fmul(f32_type, y, y_value);
    let result = ctx.fadd(f32_type, x_result, y_result);
    Ok(OperationResult::new(F32, result))
}

// ---- control

fn call<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let ast = ctx.ast;
    let Some(function) = ast.as_operand(source(op, 0)?) else {
        fail!("a call without its function");
    };
    let (return_type, id) = ctx.function_declaration(function.value)?;

    let mut arguments = Vec::with_capacity(op.sources_count().saturating_sub(1));
    for &operand in op.sources().iter().skip(1) {
        arguments.push(ctx.local_pointer(operand)?);
    }

    let ty = ctx.get_type(return_type, 1)?;
    let result = ctx.function_call(ty, id, &arguments);
    Ok(OperationResult::new(return_type, result))
}

fn loop_block(ctx: &CodeGenContext) -> Result<crate::ast::AstId> {
    let mut block = ctx.current_block;
    while ctx.ast.block_kind(block) != Some(AstBlockType::DoWhile) {
        block = ctx.parent_block(block)?;
    }
    Ok(block)
}

fn loop_break(ctx: &mut CodeGenContext) -> Result<OperationResult> {
    let block = loop_block(ctx)?;
    let parent = ctx.parent_block(block)?;
    let label = ctx.next_label(parent);
    ctx.branch(label);
    Ok(OperationResult::INVALID)
}

fn loop_continue(ctx: &mut CodeGenContext) -> Result<OperationResult> {
    let block = loop_block(ctx)?;
    let Some(&(_, continue_target)) = ctx.loop_targets.get(&block) else {
        fail!("continue of a loop that was never entered");
    };
    ctx.branch(continue_target);
    Ok(OperationResult::INVALID)
}

fn return_<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    ctx.may_have_returned = true;
    if op.sources_count() != 0 {
        let return_type = ctx.return_type;
        let value = ctx.get(return_type, source(op, 0)?)?;
        ctx.return_value(value);
    } else {
        ctx.ret();
    }
    Ok(OperationResult::INVALID)
}

// ---- vectors and packing

fn vector_extract<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let (vector, vector_type) = ctx.get_with_type(source(op, 0)?)?;
    let scalar_type = vector_type & !AggregateType::ElementCountMask;
    let result_type = ctx.get_type(scalar_type, 1)?;
    let index_node = source(op, 1)?;
    let constant_index = ctx
        .ast
        .as_operand(index_node)
        .filter(|o| o.kind == OperandType::Constant)
        .map(|o| o.value);
    let result = match constant_index {
        Some(index) => ctx.composite_extract(result_type, vector, &[index as u32]),
        None => {
            let index = ctx.get(S32, index_node)?;
            ctx.vector_extract_dynamic(result_type, vector, index)
        }
    };
    Ok(OperationResult::new(scalar_type, result))
}

/// Two scalars of `from` to one `to`.
fn pack<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    from: AggregateType,
    to: AggregateType,
    emit: Unary,
) -> Result<OperationResult> {
    let value0 = ctx.get(from, source(op, 0)?)?;
    let value1 = ctx.get(from, source(op, 1)?)?;
    let element = ctx.get_type(from, 1)?;
    let vector_type = ctx.type_vector(element, 2);
    let vector = ctx.composite_construct(vector_type, &[value0, value1]);
    let result_type = ctx.get_type(to, 1)?;
    let result = emit(ctx, result_type, vector);
    Ok(OperationResult::new(to, result))
}

/// One `from` to two scalars of `to`, of which `Index` is taken.
fn unpack<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    from: AggregateType,
    to: AggregateType,
    emit: Unary,
) -> Result<OperationResult> {
    let value = ctx.get(from, source(op, 0)?)?;
    let element = ctx.get_type(to, 1)?;
    let vector_type = ctx.type_vector(element, 2);
    let vector = emit(ctx, vector_type, value);
    let element = ctx.get_type(to, 1)?;
    let result = ctx.composite_extract(element, vector, &[op.index as u32]);
    Ok(OperationResult::new(to, result))
}

// ---- conversions

fn convert<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    from: AggregateType,
    to: AggregateType,
    emit: Unary,
) -> Result<OperationResult> {
    let source = source(op, 0)?;
    let ty = ctx.get_type(to, 1)?;
    let value = ctx.get(from, source)?;
    let result = emit(ctx, ty, value);
    Ok(OperationResult::new(to, result))
}

/// `FindLSB` and `FindMSB`: the operand first, the result is unsigned.
fn find<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    from: AggregateType,
    emit: Unary,
) -> Result<OperationResult> {
    let value = ctx.get(from, source(op, 0)?)?;
    let u32_type = ctx.type_u32();
    let result = emit(ctx, u32_type, value);
    Ok(OperationResult::new(U32, result))
}

fn is_nan<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let source = source(op, 0)?;
    let kind = if op.inst.intersects(Instruction::FP64) {
        F64
    } else {
        F32
    };
    let bool_type = ctx.type_bool();
    let value = ctx.get(kind, source)?;
    let result = ctx.is_nan(bool_type, value);
    Ok(OperationResult::new(AggregateType::Bool, result))
}

// ---- the shapes

/// The type the instruction's flags name; `None` for integers.
fn float_kind(inst: Instruction) -> Option<AggregateType> {
    if inst.intersects(Instruction::FP64) {
        Some(F64)
    } else if inst.intersects(Instruction::FP32) {
        Some(F32)
    } else {
        None
    }
}

/// The C# hands a null generator to the integer (or float) form of some instructions.
fn generator<T>(emit: Option<T>, inst: Instruction) -> Result<T> {
    emit.ok_or_else(|| Error(format!("{inst:?} has no form for this type")))
}

fn decorate_precision(ctx: &mut CodeGenContext, op: &AstOperation, result: Id) {
    if !ctx.host_capabilities.reduced_precision || op.force_precise {
        ctx.decorate(result, Decoration::NO_CONTRACTION, &[]);
    }
}

fn unary<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    float: Option<Unary>,
    int: Option<Unary>,
) -> Result<OperationResult> {
    let source = source(op, 0)?;
    let (kind, emit) = match float_kind(op.inst) {
        Some(kind) => (kind, float),
        None => (S32, int),
    };
    let ty = ctx.get_type(kind, 1)?;
    let value = ctx.get(kind, source)?;
    let result = generator(emit, op.inst)?(ctx, ty, value);
    Ok(OperationResult::new(kind, result))
}

fn unary_typed<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    kind: AggregateType,
    emit: Unary,
) -> Result<OperationResult> {
    let source = source(op, 0)?;
    let ty = ctx.get_type(kind, 1)?;
    let value = ctx.get(kind, source)?;
    let result = emit(ctx, ty, value);
    Ok(OperationResult::new(kind, result))
}

fn unary_bool<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Unary,
) -> Result<OperationResult> {
    unary_typed(ctx, op, AggregateType::Bool, emit)
}

fn unary_fp32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Unary,
) -> Result<OperationResult> {
    unary_typed(ctx, op, F32, emit)
}

fn unary_s32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Unary,
) -> Result<OperationResult> {
    unary_typed(ctx, op, S32, emit)
}

fn binary<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    float: Option<Binary>,
    int: Option<Binary>,
) -> Result<OperationResult> {
    let (src1, src2) = (source(op, 0)?, source(op, 1)?);
    let float_kind = float_kind(op.inst);
    let (kind, emit) = match float_kind {
        Some(kind) => (kind, float),
        None => (S32, int),
    };
    let ty = ctx.get_type(kind, 1)?;
    let a = ctx.get(kind, src1)?;
    let b = ctx.get(kind, src2)?;
    let result = generator(emit, op.inst)?(ctx, ty, a, b);
    if float_kind.is_some() {
        decorate_precision(ctx, op, result);
    }
    Ok(OperationResult::new(kind, result))
}

/// Two operands of `kind`, a result of `result_kind`.
fn binary_typed<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    result_kind: AggregateType,
    kind: AggregateType,
    emit: Binary,
) -> Result<OperationResult> {
    let (src1, src2) = (source(op, 0)?, source(op, 1)?);
    let ty = ctx.get_type(result_kind, 1)?;
    let a = ctx.get(kind, src1)?;
    let b = ctx.get(kind, src2)?;
    let result = emit(ctx, ty, a, b);
    Ok(OperationResult::new(result_kind, result))
}

fn binary_bool<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Binary,
) -> Result<OperationResult> {
    binary_typed(ctx, op, AggregateType::Bool, AggregateType::Bool, emit)
}

fn binary_s32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Binary,
) -> Result<OperationResult> {
    binary_typed(ctx, op, S32, S32, emit)
}

fn binary_u32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Binary,
) -> Result<OperationResult> {
    binary_typed(ctx, op, U32, U32, emit)
}

fn compare<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    float: Binary,
    int: Binary,
) -> Result<OperationResult> {
    let (kind, emit) = match float_kind(op.inst) {
        Some(kind) => (kind, float),
        None => (S32, int),
    };
    binary_typed(ctx, op, AggregateType::Bool, kind, emit)
}

fn compare_u32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Binary,
) -> Result<OperationResult> {
    binary_typed(ctx, op, AggregateType::Bool, U32, emit)
}

fn multiply_high<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    kind: AggregateType,
    emit: Binary,
) -> Result<OperationResult> {
    let (src1, src2) = (source(op, 0)?, source(op, 1)?);
    let element = ctx.get_type(kind, 1)?;
    let struct_type = ctx.type_struct(false, &[element, element]);
    let a = ctx.get(kind, src1)?;
    let b = ctx.get(kind, src2)?;
    let product = emit(ctx, struct_type, a, b);
    let element = ctx.get_type(kind, 1)?;
    let result = ctx.composite_extract(element, product, &[1]);
    Ok(OperationResult::new(kind, result))
}

fn conditional_select<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let (src1, src2, src3) = (source(op, 0)?, source(op, 1)?, source(op, 2)?);
    let condition = ctx.get(AggregateType::Bool, src1)?;
    let kind = float_kind(op.inst).unwrap_or(S32);
    let ty = ctx.get_type(kind, 1)?;
    let a = ctx.get(kind, src2)?;
    let b = ctx.get(kind, src3)?;
    let result = ctx.select(ty, condition, a, b);
    Ok(OperationResult::new(kind, result))
}

fn ternary<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    float: Option<Ternary>,
    int: Option<Ternary>,
) -> Result<OperationResult> {
    let (src1, src2, src3) = (source(op, 0)?, source(op, 1)?, source(op, 2)?);
    let float_kind = float_kind(op.inst);
    let (kind, emit) = match float_kind {
        Some(kind) => (kind, float),
        None => (S32, int),
    };
    let ty = ctx.get_type(kind, 1)?;
    let a = ctx.get(kind, src1)?;
    let b = ctx.get(kind, src2)?;
    let c = ctx.get(kind, src3)?;
    let result = generator(emit, op.inst)?(ctx, ty, a, b, c);
    if float_kind.is_some() {
        decorate_precision(ctx, op, result);
    }
    Ok(OperationResult::new(kind, result))
}

fn ternary_u32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Ternary,
) -> Result<OperationResult> {
    let (src1, src2, src3) = (source(op, 0)?, source(op, 1)?, source(op, 2)?);
    let ty = ctx.type_u32();
    let a = ctx.get_u32(src1)?;
    let b = ctx.get_u32(src2)?;
    let c = ctx.get_u32(src3)?;
    let result = emit(ctx, ty, a, b, c);
    Ok(OperationResult::new(U32, result))
}

fn bitfield_extract_s32<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let (src1, src2, src3) = (source(op, 0)?, source(op, 1)?, source(op, 2)?);
    let ty = ctx.type_s32();
    let a = ctx.get_s32(src1)?;
    let b = ctx.get_u32(src2)?;
    let c = ctx.get_u32(src3)?;
    let result = ctx.bit_field_s_extract(ty, a, b, c);
    Ok(OperationResult::new(S32, result))
}

fn bitfield_insert<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let (src1, src2) = (source(op, 0)?, source(op, 1)?);
    let (src3, src4) = (source(op, 2)?, source(op, 3)?);
    let ty = ctx.type_u32();
    let a = ctx.get_u32(src1)?;
    let b = ctx.get_u32(src2)?;
    let c = ctx.get_u32(src3)?;
    let d = ctx.get_u32(src4)?;
    let result = ctx.bit_field_insert(ty, a, b, c, d);
    Ok(OperationResult::new(U32, result))
}

/// `GetSwizzledResult`: the components of `mask` out of a vector.
pub(super) fn swizzled_result(
    ctx: &mut CodeGenContext,
    vector: Id,
    result_type: AggregateType,
    mask: i32,
) -> Result<Id> {
    let ty = ctx.get_type(result_type, 1)?;
    Ok(if (result_type & AggregateType::ElementCountMask).0 != 0 {
        let components: Vec<u32> = (0..4).filter(|i| mask & (1 << i) != 0).collect();
        ctx.vector_shuffle(ty, vector, vector, &components)
    } else {
        ctx.composite_extract(ty, vector, &[mask.trailing_zeros()])
    })
}
