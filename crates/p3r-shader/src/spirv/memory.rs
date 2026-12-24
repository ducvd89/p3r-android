//! `Instructions.cs`: loads, stores, atomics and the pointers they go through. Not ported (not reached): the bounds tables of the
//! Metal host (bounded uniform and storage buffers: only for jobs without `ssbo_align`), shared memory spilled to a storage buffer
//! and the mesh plane stores.

use super::alu::source;
use super::context::CodeGenContext;
use super::{OperationResult, io_map};
use crate::ast::{AstId, AstOperation, IoDefinition};
use crate::error::{Error, Result, fail};
use crate::spv::{Id, Module, StorageClass};
use crate::types::*;

type Atomic = fn(&mut Module, Id, Id, Id, Id, Id) -> Id;

macro_rules! atomics {
    ($($name:ident = $emit:ident;)*) => {$(
        pub fn $name<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
            atomic_binary(ctx, op, Module::$emit)
        }
    )*};
}

atomics! {
    atomic_add = atomic_iadd;
    atomic_and = atomic_and;
    atomic_min_s32 = atomic_smin;
    atomic_min_u32 = atomic_umin;
    atomic_max_s32 = atomic_smax;
    atomic_max_u32 = atomic_umax;
    atomic_or = atomic_or;
    atomic_swap = atomic_exchange;
    atomic_xor = atomic_xor;
}

/// The source `back` places from the end.
fn last_source(op: &AstOperation, back: usize) -> Result<AstId> {
    let index = op
        .sources_count()
        .checked_sub(back)
        .ok_or_else(|| Error(format!("{:?} has too few sources", op.inst)))?;
    source(op, index)
}

/// The constants `one` (the scope: device) and `zero` (no memory semantics) of an atomic.
fn one_and_zero(ctx: &mut CodeGenContext) -> (Id, Id) {
    let u32_type = ctx.type_u32();
    let one = ctx.constant(u32_type, 1i32);
    let u32_type = ctx.type_u32();
    let zero = ctx.constant(u32_type, 0i32);
    (one, zero)
}

fn atomic_binary<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
    emit: Atomic,
) -> Result<OperationResult> {
    let (pointer, kind) = storage_pointer(ctx, op)?;
    let value = ctx.get(kind, last_source(op, 1)?)?;
    let (one, zero) = one_and_zero(ctx);
    let ty = ctx.get_type(kind, 1)?;
    let result = emit(ctx, ty, pointer, one, zero, value);
    Ok(OperationResult::new(kind, result))
}

pub fn atomic_compare_and_swap<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let (pointer, kind) = storage_pointer(ctx, op)?;
    let value0 = ctx.get(kind, last_source(op, 2)?)?;
    let value1 = ctx.get(kind, last_source(op, 1)?)?;
    let (one, zero) = one_and_zero(ctx);
    let ty = ctx.get_type(kind, 1)?;
    let result = ctx.atomic_compare_exchange(ty, pointer, one, zero, zero, value1, value0);
    Ok(OperationResult::new(kind, result))
}

pub fn load<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    if op.storage_kind == StorageKind::GlobalMemoryVector {
        return raw_vector_load(ctx, op);
    }
    let (pointer, kind) = storage_pointer(ctx, op)?;
    let ty = ctx.get_type(kind, 1)?;
    // A physical storage buffer pointer must state its alignment (a 32-bit word).
    let result = if op.storage_kind == StorageKind::GlobalMemory {
        ctx.load_aligned(ty, pointer, 4)
    } else {
        ctx.load(ty, pointer)
    };
    Ok(OperationResult::new(kind, result))
}

pub fn store<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let (pointer, kind) = storage_pointer(ctx, op)?;
    let value = ctx.get(kind, last_source(op, 1)?)?;
    if op.storage_kind == StorageKind::GlobalMemory {
        ctx.store_aligned(pointer, value, 4);
    } else {
        ctx.store(pointer, value);
    }
    Ok(OperationResult::INVALID)
}

/// The value of a source the C# requires to be a constant.
fn constant_source(ctx: &CodeGenContext, op: &AstOperation, index: usize) -> Result<i32> {
    ctx.ast
        .as_operand(source(op, index)?)
        .filter(|o| o.kind == OperandType::Constant)
        .map(|o| o.value)
        .ok_or_else(|| {
            Error(format!(
                "source {index} of {:?} with {} storage must be a constant",
                op.inst,
                op.storage_kind.name()
            ))
        })
}

/// The address words as the host's 64-bit address.
fn address_words(ctx: &mut CodeGenContext, op: &AstOperation) -> Result<Id> {
    let u32_type = ctx.type_u32();
    let vector_type = ctx.type_vector(u32_type, 2);
    let low = ctx.get_u32(source(op, 0)?)?;
    let high = ctx.get_u32(source(op, 1)?)?;
    Ok(ctx.composite_construct(vector_type, &[low, high]))
}

fn physical_pointer(ctx: &mut CodeGenContext, pointee: Id, words: Id) -> Id {
    let pointer_type = ctx.type_pointer(StorageClass::PHYSICAL_STORAGE_BUFFER, pointee);
    let u64_type = ctx.type_int(64, false);
    let address = ctx.bitcast(u64_type, words);
    ctx.convert_u_to_ptr(pointer_type, address)
}

/// One load of a vector of words through a physical pointer: word 0 is the value, the others go to a local memory.
fn raw_vector_load<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let count = constant_source(ctx, op, 2)?;
    let memory = constant_source(ctx, op, 3)?;
    let u32_type = ctx.type_u32();
    let vector_type = ctx.type_vector(u32_type, count as u32);
    let words = address_words(ctx, op)?;
    let pointer = physical_pointer(ctx, vector_type, words);
    let value = ctx.load_aligned(vector_type, pointer, 4);

    let u32_type = ctx.type_u32();
    let word_pointer_type = ctx.type_pointer(StorageClass::PRIVATE, u32_type);
    for word in 1..count {
        let array = local_memory(ctx, memory)?;
        let s32_type = ctx.type_s32();
        let index = ctx.constant(s32_type, word - 1);
        let element = ctx.access_chain(word_pointer_type, array, &[index]);
        let u32_type = ctx.type_u32();
        let part = ctx.composite_extract(u32_type, value, &[word as u32]);
        ctx.store(element, part);
    }

    let u32_type = ctx.type_u32();
    let first = ctx.composite_extract(u32_type, value, &[0]);
    Ok(OperationResult::new(AggregateType::U32, first))
}

fn local_memory(ctx: &CodeGenContext, id: i32) -> Result<Id> {
    ctx.local_memories
        .get(&id)
        .copied()
        .ok_or_else(|| Error(format!("no local memory {id}")))
}

/// `GetStoragePointer`: the pointer and the type it points at.
fn storage_pointer<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<(Id, AggregateType)> {
    let storage_kind = op.storage_kind;
    let mut source_index = 0;
    let mut per_vertex_built_in = None;

    let (storage_class, base, kind) = match storage_kind {
        StorageKind::GlobalMemory => {
            // An address traced to no storage buffer, already moved to the host's address.
            let words = address_words(ctx, op)?;
            let u32_type = ctx.type_u32();
            let pointer = physical_pointer(ctx, u32_type, words);
            return Ok((pointer, AggregateType::U32));
        }
        StorageKind::ConstantBuffer | StorageKind::StorageBuffer => {
            let binding = constant_source(ctx, op, source_index)?;
            source_index += 1;
            let field = constant_source(ctx, op, source_index)?;
            let is_storage = storage_kind == StorageKind::StorageBuffer;
            let (definitions, variables) = if is_storage {
                (&ctx.properties.storage_buffers, &ctx.storage_buffers)
            } else {
                (&ctx.properties.constant_buffers, &ctx.constant_buffers)
            };
            let missing = || Error(format!("no buffer {binding} with a field {field}"));
            let field = usize::try_from(field)
                .ok()
                .and_then(|f| definitions.get(&binding)?.kind.fields.get(f))
                .ok_or_else(missing)?;
            let base = *variables.get(&binding).ok_or_else(missing)?;
            (
                StorageClass::UNIFORM,
                base,
                field.kind & AggregateType::ElementTypeMask,
            )
        }
        StorageKind::LocalMemory | StorageKind::SharedMemory => {
            let id = constant_source(ctx, op, source_index)?;
            source_index += 1;
            let missing = || Error(format!("no memory {id}"));
            if storage_kind == StorageKind::LocalMemory {
                let memory = ctx.properties.local_memories.get(&id).ok_or_else(missing)?;
                (
                    StorageClass::PRIVATE,
                    local_memory(ctx, id)?,
                    memory.kind & AggregateType::ElementTypeMask,
                )
            } else {
                if ctx
                    .properties
                    .shared_spill
                    .is_some_and(|s| s.memory_id == id)
                {
                    fail!("unsupported: shared memory in a storage buffer");
                }
                let memory = ctx
                    .properties
                    .shared_memories
                    .get(&id)
                    .ok_or_else(missing)?;
                (
                    StorageClass::WORKGROUP,
                    *ctx.shared_memories.get(&id).ok_or_else(missing)?,
                    memory.kind & AggregateType::ElementTypeMask,
                )
            }
        }
        StorageKind::Input
        | StorageKind::InputPerPatch
        | StorageKind::Output
        | StorageKind::OutputPerPatch => {
            let number = constant_source(ctx, op, source_index)?;
            source_index += 1;
            let mut io_variable = IoVariable::from_value(number)
                .ok_or_else(|| Error(format!("no IO variable {number}")))?;
            let definitions = ctx.definitions;
            let is_output = storage_kind.is_output();
            let is_per_patch = storage_kind.is_per_patch();
            let mut location = 0;
            let mut component = 0;

            if definitions.has_per_location_input_or_output(io_variable, is_output) {
                location = constant_source(ctx, op, source_index)?;
                source_index += 1;

                if op.sources_count() > source_index
                    && let Ok(element) = constant_source(ctx, op, source_index)
                    && definitions.has_per_location_input_or_output_component(
                        io_variable,
                        location,
                        element,
                        is_output,
                    )
                {
                    component = element;
                    source_index += 1;
                }
            }

            let no_type = || Error(format!("no type at location {location}"));
            let kind = match io_variable {
                IoVariable::UserDefined => definitions
                    .user_defined_type(location, is_output)
                    .ok_or_else(no_type)?,
                IoVariable::UserDefinedPerVertex => AggregateType::Vector4 | AggregateType::FP32,
                IoVariable::FragmentOutputColor => definitions
                    .fragment_output_color_type(location)
                    .ok_or_else(no_type)?,
                _ => {
                    let Some((_, kind)) = io_map::spirv_built_in(io_variable) else {
                        fail!("Unknown variable {}.", io_variable.name());
                    };
                    if io_map::is_per_vertex_built_in(io_variable) {
                        per_vertex_built_in = Some(io_variable);
                        io_variable = IoVariable::Position;
                    }
                    kind
                }
            };

            let key = IoDefinition::new(storage_kind, io_variable, location, component);
            let map = match (is_per_patch, is_output) {
                (true, true) => &ctx.outputs_per_patch,
                (true, false) => &ctx.inputs_per_patch,
                (false, true) => &ctx.outputs,
                (false, false) => &ctx.inputs,
            };
            let base = *map
                .get(&key)
                .ok_or_else(|| Error(format!("undeclared {key:?}")))?;
            let class = if is_output {
                StorageClass::OUTPUT
            } else {
                StorageClass::INPUT
            };
            (class, base, kind & AggregateType::ElementTypeMask)
        }
        other => fail!("Invalid storage kind {}.", other.name()),
    };

    let is_store_or_atomic = op.inst == Instruction::Store || op.inst.is_atomic();
    let mut inputs = op
        .sources_count()
        .checked_sub(source_index + usize::from(is_store_or_atomic))
        .ok_or_else(|| Error(format!("{:?} has too few sources", op.inst)))?;

    if let Some(built_in) = per_vertex_built_in {
        let field = io_map::per_vertex_struct_field_index(built_in)?;
        let mut indexes = Vec::with_capacity(inputs + 1);

        if io_map::is_per_vertex_array_built_in(storage_kind, ctx.definitions.stage) {
            indexes.push(ctx.get_s32(source(op, source_index)?)?);
            source_index += 1;
        }
        let s32_type = ctx.type_s32();
        indexes.push(ctx.constant(s32_type, field));

        while indexes.len() < inputs + 1 {
            indexes.push(ctx.get_s32(source(op, source_index)?)?);
            source_index += 1;
        }

        let pointee = ctx.get_type(kind, 1)?;
        let pointer_type = ctx.type_pointer(storage_class, pointee);
        return Ok((ctx.access_chain(pointer_type, base, &indexes), kind));
    }

    if op.inst == Instruction::AtomicCompareAndSwap {
        inputs = inputs
            .checked_sub(1)
            .ok_or_else(|| Error("a compare and swap without a comparator".into()))?;
    }

    if inputs == 0 {
        return Ok((base, kind));
    }

    let mut indexes = Vec::with_capacity(inputs);
    for index in source_index..source_index + inputs {
        indexes.push(ctx.get_s32(source(op, index)?)?);
    }
    let pointee = ctx.get_type(kind, 1)?;
    let pointer_type = ctx.type_pointer(storage_class, pointee);
    Ok((ctx.access_chain(pointer_type, base, &indexes), kind))
}
