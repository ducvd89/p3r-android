//! `Declarations.cs`. Not ported (not reached): shared memory spilled to a storage buffer, task / mesh programs, and everything of
//! transform feedback (never on for this game).

use std::collections::HashSet;

use super::context::{CodeGenContext, ImageDeclaration, SamplerDeclaration};
use super::io_map;
use crate::ast::{
    BufferDefinition, IoDefinition, MemoryDefinition, StructuredFunction, TextureDefinition,
};
use crate::defs::PixelImap;
use crate::error::{Error, Result, fail};
use crate::net_map::{NetMap, NetSet};
use crate::spv::{BuiltIn, Capability, Decoration, Dim, Id, ImageFormat, StorageClass};
use crate::types::*;

/// Where LDTRAM's per-vertex inputs start, past every attribute location.
pub const PER_VERTEX_LOCATION_BASE: i32 = 64;

pub(super) fn declare_parameters(
    ctx: &mut CodeGenContext,
    function: &StructuredFunction,
) -> Result<()> {
    let arguments = function.in_arguments.iter().chain(&function.out_arguments);
    for (index, &kind) in arguments.enumerate() {
        let ty = ctx.get_type(kind, 1)?;
        let pointer_type = ctx.type_pointer(StorageClass::FUNCTION, ty);
        let argument = ctx.function_parameter(pointer_type);
        ctx.declare_argument(index as i32, argument);
    }
    Ok(())
}

pub(super) fn declare_locals(
    ctx: &mut CodeGenContext,
    function: &StructuredFunction,
) -> Result<()> {
    for &local in function.locals.iter() {
        let kind = ctx.ast.var_type(local)?;
        let ty = ctx.get_type(kind, 1)?;
        let pointer_type = ctx.type_pointer(StorageClass::FUNCTION, ty);
        let variable = ctx.variable(pointer_type, StorageClass::FUNCTION, None);
        ctx.add_local_variable(variable);
        ctx.declare_local(local, variable);
    }
    Ok(())
}

pub(super) fn declare_all(
    ctx: &mut CodeGenContext,
    io_definitions: &NetSet<IoDefinition>,
) -> Result<()> {
    let properties = ctx.properties;
    declare_buffers(ctx, &properties.constant_buffers, false)?;
    declare_buffers(ctx, &properties.storage_buffers, true)?;
    declare_memories(ctx, &properties.local_memories, false)?;
    declare_memories(ctx, &properties.shared_memories, true)?;
    declare_samplers(ctx, &properties.textures)?;
    declare_images(ctx, &properties.images)?;
    declare_inputs_and_outputs(ctx, io_definitions)?;
    if properties.shared_spill.is_some() {
        fail!("unsupported: shared memory in a storage buffer");
    }
    Ok(())
}

fn declare_memories(
    ctx: &mut CodeGenContext,
    memories: &NetMap<i32, MemoryDefinition>,
    shared: bool,
) -> Result<()> {
    let storage = if shared {
        StorageClass::WORKGROUP
    } else {
        StorageClass::PRIVATE
    };
    for (&id, memory) in memories.iter() {
        // An array type of its own: a shared one may carry an explicit layout.
        let ty = if memory.kind.0 & AggregateType::Array.0 != 0 && memory.array_length > 0 {
            let element = ctx.get_type(memory.kind & !AggregateType::Array, 1)?;
            let u32_type = ctx.type_u32();
            let length = ctx.constant(u32_type, memory.array_length);
            ctx.type_array_unique(element, length)
        } else {
            ctx.get_type(memory.kind, memory.array_length)?
        };
        let pointer_type = ctx.type_pointer(storage, ty);
        let initializer = memory.zero_init.then(|| ctx.constant_null(ty));
        let variable = ctx.variable(pointer_type, storage, initializer);
        ctx.add_global_variable(variable);
        if shared {
            ctx.shared_memories.insert(id, variable);
        } else {
            ctx.local_memories.insert(id, variable);
        }
    }
    Ok(())
}

fn declare_buffers(
    ctx: &mut CodeGenContext,
    buffers: &NetMap<i32, BufferDefinition>,
    is_buffer: bool,
) -> Result<()> {
    // Only asked, never listed.
    let mut decorated: HashSet<Id> = HashSet::new();

    for buffer in buffers.values() {
        let set = if ctx.target_api == TargetApi::Vulkan {
            buffer.set
        } else {
            0
        };
        let alignment: i32 = if buffer.layout == BufferLayout::Std140 {
            16
        } else {
            4
        };
        let mut offset = 0i32;
        let mut types = Vec::with_capacity(buffer.kind.fields.len());
        let mut offsets = Vec::with_capacity(buffer.kind.fields.len());

        for field in &buffer.kind.fields {
            let size = (field.kind.size_in_bytes() + (alignment - 1)) & !(alignment - 1);
            let ty = ctx.get_type(field.kind, field.array_length)?;
            types.push(ty);
            offsets.push(offset);

            if field.kind.0 & AggregateType::Array.0 != 0 {
                // A type can't be decorated twice.
                if decorated.insert(ty) {
                    ctx.decorate(ty, Decoration::ARRAY_STRIDE, &[size as u32]);
                }
                offset = offset.wrapping_add(size.wrapping_mul(field.array_length));
            } else {
                offset = offset.wrapping_add(size);
            }
        }

        let struct_type = ctx.type_struct(false, &types);
        if decorated.insert(struct_type) {
            let decoration = if is_buffer {
                Decoration::BUFFER_BLOCK
            } else {
                Decoration::BLOCK
            };
            ctx.decorate(struct_type, decoration, &[]);
            for (index, &offset) in offsets.iter().enumerate() {
                ctx.member_decorate(
                    struct_type,
                    index as u32,
                    Decoration::OFFSET,
                    &[offset as u32],
                );
            }
        }

        let pointer_type = ctx.type_pointer(StorageClass::UNIFORM, struct_type);
        let variable = ctx.variable(pointer_type, StorageClass::UNIFORM, None);
        ctx.name(variable, &buffer.name);
        ctx.decorate(variable, Decoration::DESCRIPTOR_SET, &[set as u32]);
        ctx.decorate(variable, Decoration::BINDING, &[buffer.binding as u32]);
        ctx.add_global_variable(variable);

        let map = if is_buffer {
            &mut ctx.storage_buffers
        } else {
            &mut ctx.constant_buffers
        };
        if map.insert(buffer.binding, variable).is_some() {
            fail!("two buffers at binding {}", buffer.binding);
        }
    }
    Ok(())
}

fn dim(kind: SamplerType) -> Result<Dim> {
    Ok(match kind & SamplerType::Mask {
        SamplerType::Texture1D => Dim::DIM1_D,
        SamplerType::Texture2D => Dim::DIM2_D,
        SamplerType::Texture3D => Dim::DIM3_D,
        SamplerType::TextureCube => Dim::CUBE,
        SamplerType::TextureBuffer => Dim::BUFFER,
        other => fail!("Invalid sampler type \"{}\".", other.0),
    })
}

/// `UniformConstant` pointer to the resource, or to an array of it (`array_length` 0 is a runtime array).
fn resource_pointer_type(
    ctx: &mut CodeGenContext,
    element: Id,
    pointer: Id,
    array_length: i32,
) -> Id {
    if array_length == 0 {
        let array = ctx.type_runtime_array(element);
        ctx.type_pointer(StorageClass::UNIFORM_CONSTANT, array)
    } else if array_length != 1 {
        let u32_type = ctx.type_u32();
        let length = ctx.constant(u32_type, array_length);
        let array = ctx.type_array(element, length);
        ctx.type_pointer(StorageClass::UNIFORM_CONSTANT, array)
    } else {
        pointer
    }
}

fn declare_samplers(
    ctx: &mut CodeGenContext,
    samplers: &NetMap<SetBindingPair, TextureDefinition>,
) -> Result<()> {
    for sampler in samplers.values() {
        let set = if ctx.target_api == TargetApi::Vulkan {
            sampler.set
        } else {
            0
        };
        let (image_type, sampled_image_type) = if sampler.kind != SamplerType::None {
            let dim = dim(sampler.kind)?;
            let f32_type = ctx.type_f32();
            let image = ctx.type_image(
                f32_type,
                dim,
                sampler.kind.has_flag(SamplerType::Shadow),
                sampler.kind.has_flag(SamplerType::Array),
                sampler.kind.has_flag(SamplerType::Multisample),
                1,
                ImageFormat::UNKNOWN,
            );
            (image, ctx.type_sampled_image(image))
        } else {
            let ty = ctx.type_sampler();
            (ty, ty)
        };

        let element = if sampler.separate {
            image_type
        } else {
            sampled_image_type
        };
        let pointer = ctx.type_pointer(StorageClass::UNIFORM_CONSTANT, element);
        let array_pointer = resource_pointer_type(ctx, element, pointer, sampler.array_length);
        let variable = ctx.variable(array_pointer, StorageClass::UNIFORM_CONSTANT, None);

        let key = SetBindingPair::new(sampler.set, sampler.binding);
        let declaration = SamplerDeclaration {
            image_type,
            sampled_image_type,
            sampled_image_pointer_type: pointer,
            image: variable,
            is_indexed: sampler.array_length != 1,
            is_shader_indexed: sampler.array_length > 1
                && sampler.array_length <= SamplerDeclaration::SHADER_INDEXED_MAX_LENGTH,
            is_separate: sampler.separate,
        };
        if ctx.samplers.insert(key, declaration).is_some() {
            fail!(
                "two textures at set {} binding {}",
                key.set_index,
                key.binding
            );
        }
        ctx.samplers_types.insert(key, sampler.kind);

        ctx.name(variable, &sampler.name);
        ctx.decorate(variable, Decoration::DESCRIPTOR_SET, &[set as u32]);
        ctx.decorate(variable, Decoration::BINDING, &[sampler.binding as u32]);
        ctx.add_global_variable(variable);
    }
    Ok(())
}

fn declare_images(
    ctx: &mut CodeGenContext,
    images: &NetMap<SetBindingPair, TextureDefinition>,
) -> Result<()> {
    let mut extended_formats = false;

    for image in images.values() {
        let set = if ctx.target_api == TargetApi::Vulkan {
            image.set
        } else {
            0
        };
        let dim = dim(image.kind)?;

        // The rg32ui image of a 64-bit image atomic is an extended storage format.
        if ctx.host_capabilities.metal_image_atomics
            && image.format == TextureFormat::R32G32Uint
            && !extended_formats
        {
            extended_formats = true;
            ctx.add_capability(Capability::STORAGE_IMAGE_EXTENDED_FORMATS);
        }

        let component = ctx.get_type(image.format.component_type(), 1)?;
        let image_type = ctx.type_image(
            component,
            dim,
            image.kind.has_flag(SamplerType::Shadow),
            image.kind.has_flag(SamplerType::Array),
            image.kind.has_flag(SamplerType::Multisample),
            2, // AccessQualifier.ReadWrite
            image_format(image.format),
        );

        let pointer = ctx.type_pointer(StorageClass::UNIFORM_CONSTANT, image_type);
        let array_pointer = resource_pointer_type(ctx, image_type, pointer, image.array_length);
        let variable = ctx.variable(array_pointer, StorageClass::UNIFORM_CONSTANT, None);

        let key = SetBindingPair::new(image.set, image.binding);
        let declaration = ImageDeclaration {
            image_type,
            image_pointer_type: pointer,
            image: variable,
            is_indexed: image.array_length != 1,
        };
        if ctx.images.insert(key, declaration).is_some() {
            fail!(
                "two images at set {} binding {}",
                key.set_index,
                key.binding
            );
        }

        ctx.name(variable, &image.name);
        ctx.decorate(variable, Decoration::DESCRIPTOR_SET, &[set as u32]);
        ctx.decorate(variable, Decoration::BINDING, &[image.binding as u32]);
        if image.flags.has_flag(TextureUsageFlags::ImageCoherent) {
            ctx.decorate(variable, Decoration::COHERENT, &[]);
        }
        ctx.add_global_variable(variable);
    }
    Ok(())
}

fn image_format(format: TextureFormat) -> ImageFormat {
    use ImageFormat as I;
    use TextureFormat as T;
    match format {
        T::Unknown => I::UNKNOWN,
        T::R8Unorm => I::R8,
        T::R8Snorm => I::R8_SNORM,
        T::R8Uint => I::R8UI,
        T::R8Sint => I::R8I,
        T::R16Float => I::R16F,
        T::R16Unorm => I::R16,
        T::R16Snorm => I::R16_SNORM,
        T::R16Uint => I::R16UI,
        T::R16Sint => I::R16I,
        T::R32Float => I::R32F,
        T::R32Uint => I::R32UI,
        T::R32Sint => I::R32I,
        T::R8G8Unorm => I::RG8,
        T::R8G8Snorm => I::RG8_SNORM,
        T::R8G8Uint => I::RG8UI,
        T::R8G8Sint => I::RG8I,
        T::R16G16Float => I::RG16F,
        T::R16G16Unorm => I::RG16,
        T::R16G16Snorm => I::RG16_SNORM,
        T::R16G16Uint => I::RG16UI,
        T::R16G16Sint => I::RG16I,
        T::R32G32Float => I::RG32F,
        T::R32G32Uint => I::RG32UI,
        T::R32G32Sint => I::RG32I,
        T::R8G8B8A8Unorm => I::RGBA8,
        T::R8G8B8A8Snorm => I::RGBA8_SNORM,
        T::R8G8B8A8Uint => I::RGBA8UI,
        T::R8G8B8A8Sint => I::RGBA8I,
        T::R16G16B16A16Float => I::RGBA16F,
        T::R16G16B16A16Unorm => I::RGBA16,
        T::R16G16B16A16Snorm => I::RGBA16_SNORM,
        T::R16G16B16A16Uint => I::RGBA16UI,
        T::R16G16B16A16Sint => I::RGBA16I,
        T::R32G32B32A32Float => I::RGBA32F,
        T::R32G32B32A32Uint => I::RGBA32UI,
        T::R32G32B32A32Sint => I::RGBA32I,
        T::R10G10B10A2Unorm => I::RGB10_A2,
        T::R10G10B10A2Uint => I::RGB10A2UI,
        T::R11G11B10Float => I::R11F_G11F_B10F,
    }
}

fn declare_inputs_and_outputs(
    ctx: &mut CodeGenContext,
    io_definitions: &NetSet<IoDefinition>,
) -> Result<()> {
    let definitions = ctx.definitions;
    let fragment = definitions.stage == ShaderStage::Fragment;
    let mut first_location = i32::MAX;

    if fragment && definitions.dual_source_blend() {
        for io in io_definitions.iter() {
            if io.io_variable == IoVariable::FragmentOutputColor && io.location < first_location {
                first_location = io.location;
            }
        }
    }

    for &io in io_definitions.iter() {
        let mut iq = PixelImap::Unused;

        if fragment {
            if io.io_variable == IoVariable::UserDefined {
                iq = usize::try_from(io.location)
                    .ok()
                    .and_then(|i| definitions.imap_types.get(i))
                    .ok_or_else(|| Error(format!("no interpolation for location {}", io.location)))?
                    .first_used_type();
            } else if io.io_variable == IoVariable::UserDefinedPerVertex {
                iq = PixelImap::Constant; // a vertex's own word, not interpolated (LDTRAM)
            } else if let Some((_, kind)) = io_map::spirv_built_in(io.io_variable) {
                let element = kind & AggregateType::ElementTypeMask;
                if element == AggregateType::S32 || element == AggregateType::U32 {
                    iq = PixelImap::Constant;
                }
            }
        } else if io_map::is_per_vertex_built_in(io.io_variable) {
            continue;
        }

        let is_output = io.storage_kind.is_output();
        let is_per_patch = io.storage_kind.is_per_patch();
        declare_input_or_output(ctx, io, is_output, is_per_patch, iq, first_location)?;
    }

    declare_per_vertex_block(ctx)
}

fn declare_per_vertex_block(ctx: &mut CodeGenContext) -> Result<()> {
    let definitions = ctx.definitions;
    let stage = definitions.stage;
    if !stage.is_vtg() {
        return Ok(());
    }

    if stage != ShaderStage::Vertex {
        let struct_type = create_per_vertex_struct_type(ctx);
        let size = if stage == ShaderStage::Geometry {
            definitions.input_topology().input_vertex_count()
        } else {
            32
        };
        let u32_type = ctx.type_u32();
        let length = ctx.constant(u32_type, size);
        let array_type = ctx.type_array(struct_type, length);
        let pointer_type = ctx.type_pointer(StorageClass::INPUT, array_type);
        let variable = ctx.variable(pointer_type, StorageClass::INPUT, None);

        ctx.name(variable, "gl_in");
        ctx.add_global_variable(variable);
        let key = IoDefinition::new(StorageKind::Input, IoVariable::Position, 0, 0);
        if !ctx.inputs.try_add(key, variable) {
            fail!("the input position is declared twice");
        }

        if stage == ShaderStage::Geometry
            && definitions.gp_passthrough
            && ctx.host_capabilities.supports_geometry_shader_passthrough
        {
            for member in 0..4 {
                ctx.member_decorate(struct_type, member, Decoration::PASSTHROUGH_NV, &[]);
            }
        }
    }

    let output_struct_type = create_per_vertex_struct_type(ctx);
    let output_type = if stage == ShaderStage::TessellationControl {
        let u32_type = ctx.type_u32();
        let length = ctx.constant(u32_type, definitions.threads_per_input_primitive);
        ctx.type_array(output_struct_type, length)
    } else {
        output_struct_type
    };
    let pointer_type = ctx.type_pointer(StorageClass::OUTPUT, output_type);
    let variable = ctx.variable(pointer_type, StorageClass::OUTPUT, None);

    ctx.add_global_variable(variable);
    let key = IoDefinition::new(StorageKind::Output, IoVariable::Position, 0, 0);
    if !ctx.outputs.try_add(key, variable) {
        fail!("the output position is declared twice");
    }
    Ok(())
}

fn create_per_vertex_struct_type(ctx: &mut CodeGenContext) -> Id {
    let f32_type = ctx.type_f32();
    let vec4_type = ctx.type_vector(f32_type, 4);
    let float_type = ctx.type_f32();
    let u32_type = ctx.type_u32();
    let eight = ctx.constant(u32_type, 8i32);
    let array8_type = ctx.type_array(float_type, eight);
    let u32_type = ctx.type_u32();
    let one = ctx.constant(u32_type, 1i32);
    let array1_type = ctx.type_array(float_type, one);

    let struct_type = ctx.type_struct(true, &[vec4_type, float_type, array8_type, array1_type]);

    ctx.name(struct_type, "gl_PerVertex");
    let members = [
        ("gl_Position", BuiltIn::POSITION),
        ("gl_PointSize", BuiltIn::POINT_SIZE),
        ("gl_ClipDistance", BuiltIn::CLIP_DISTANCE),
        ("gl_CullDistance", BuiltIn::CULL_DISTANCE),
    ];
    for (member, (name, _)) in members.iter().enumerate() {
        ctx.member_name(struct_type, member as u32, name);
    }
    ctx.decorate(struct_type, Decoration::BLOCK, &[]);
    if ctx.host_capabilities.reduced_precision {
        ctx.member_decorate(struct_type, 0, Decoration::INVARIANT, &[]);
    }
    for (member, (_, built_in)) in members.iter().enumerate() {
        ctx.member_decorate(
            struct_type,
            member as u32,
            Decoration::BUILT_IN,
            &[built_in.0],
        );
    }
    struct_type
}

pub(super) fn declare_input_or_output(
    ctx: &mut CodeGenContext,
    io: IoDefinition,
    is_output: bool,
    is_per_patch: bool,
    iq: PixelImap,
    first_location: i32,
) -> Result<()> {
    let definitions = ctx.definitions;
    let variable_name = io.io_variable;
    let storage = if is_output {
        StorageClass::OUTPUT
    } else {
        StorageClass::INPUT
    };
    let no_type = || Error(format!("no type at location {}", io.location));

    let mut built_in = None;
    let kind = match variable_name {
        IoVariable::UserDefined => definitions
            .user_defined_type(io.location, is_output)
            .ok_or_else(no_type)?,
        // LDTRAM's inputs: the words of a vec4.
        IoVariable::UserDefinedPerVertex => AggregateType::Vector4 | AggregateType::FP32,
        IoVariable::FragmentOutputColor => definitions
            .fragment_output_color_type(io.location)
            .ok_or_else(no_type)?,
        _ => {
            let Some((b, kind)) = io_map::spirv_built_in(variable_name) else {
                fail!("Unknown variable {}.", variable_name.name());
            };
            built_in = Some(b);
            kind
        }
    };

    let mut spv_type = ctx.get_type(kind, io_map::built_in_array_length(variable_name))?;
    let mut built_in_passthrough = false;

    if !is_per_patch && io_map::is_per_vertex(variable_name, definitions.stage, is_output) {
        let size = if definitions.stage == ShaderStage::Geometry {
            definitions.input_topology().input_vertex_count()
        } else {
            32
        };
        let u32_type = ctx.type_u32();
        let length = ctx.constant(u32_type, size);
        spv_type = ctx.type_array(spv_type, length);

        if definitions.gp_passthrough && ctx.host_capabilities.supports_geometry_shader_passthrough
        {
            built_in_passthrough = true;
        }
    }

    if definitions.stage == ShaderStage::TessellationControl && is_output && !is_per_patch {
        let u32_type = ctx.type_u32();
        let length = ctx.constant(u32_type, definitions.threads_per_input_primitive);
        spv_type = ctx.type_array(spv_type, length);
    }

    let pointer_type = ctx.type_pointer(storage, spv_type);
    let variable = ctx.variable(pointer_type, storage, None);

    if built_in_passthrough {
        ctx.decorate(variable, Decoration::PASSTHROUGH_NV, &[]);
    }

    if let Some(built_in) = built_in {
        if is_per_patch {
            ctx.decorate(variable, Decoration::PATCH, &[]);
        }
        if ctx.host_capabilities.reduced_precision && variable_name == IoVariable::Position {
            ctx.decorate(variable, Decoration::INVARIANT, &[]);
        }
        ctx.decorate(variable, Decoration::BUILT_IN, &[built_in.0]);
    } else if is_per_patch {
        ctx.decorate(variable, Decoration::PATCH, &[]);
        if variable_name == IoVariable::UserDefined {
            let location = ctx
                .attribute_usage
                .per_patch_attribute_location(io.location);
            ctx.decorate(variable, Decoration::LOCATION, &[location as u32]);
        }
    } else if variable_name == IoVariable::UserDefined {
        ctx.decorate(variable, Decoration::LOCATION, &[io.location as u32]);
        if !is_output
            && ctx.attribute_usage.passthrough_attributes & 1i32.wrapping_shl(io.location as u32)
                != 0
            && ctx.host_capabilities.supports_geometry_shader_passthrough
        {
            ctx.decorate(variable, Decoration::PASSTHROUGH_NV, &[]);
        }
    } else if variable_name == IoVariable::UserDefinedPerVertex {
        // One input for each vertex of the attribute, past the attributes' own locations.
        let location = PER_VERTEX_LOCATION_BASE.wrapping_add(io.location);
        ctx.decorate(variable, Decoration::LOCATION, &[location as u32]);
        ctx.name(
            variable,
            &format!("dm_pv{}_{}", io.location / 3, io.location % 3),
        );
    } else if variable_name == IoVariable::FragmentOutputColor {
        let location = io.location;
        if definitions.stage == ShaderStage::Fragment && definitions.dual_source_blend() {
            let index = location.wrapping_sub(first_location);
            if (index as u32) < 2 {
                ctx.decorate(variable, Decoration::LOCATION, &[first_location as u32]);
                ctx.decorate(variable, Decoration::INDEX, &[index as u32]);
            } else {
                ctx.decorate(variable, Decoration::LOCATION, &[location as u32]);
            }
        } else {
            ctx.decorate(variable, Decoration::LOCATION, &[location as u32]);
        }
    }

    if !is_output {
        match iq {
            PixelImap::Constant => ctx.decorate(variable, Decoration::FLAT, &[]),
            PixelImap::ScreenLinear => ctx.decorate(variable, Decoration::NO_PERSPECTIVE, &[]),
            _ => {}
        }
    }

    ctx.add_global_variable(variable);

    let map = match (is_per_patch, is_output) {
        (true, true) => &mut ctx.outputs_per_patch,
        (true, false) => &mut ctx.inputs_per_patch,
        (false, true) => &mut ctx.outputs,
        (false, false) => &mut ctx.inputs,
    };
    if !map.try_add(io, variable) {
        fail!("{} is declared twice", variable_name.name());
    }
    Ok(())
}
