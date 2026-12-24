//! `Instructions.cs`: textures and images. The operands are taken in the C#'s order: each value and type gets its id where it is
//! first used. Metal's buffer image bias (`BiasBufferImageCoordinate`) is left out: no Android job asks for it.

use super::OperationResult;
use super::alu::{source, swizzled_result};
use super::context::{CodeGenContext, ImageDeclaration, SamplerDeclaration};
use crate::ast::AstOperation;
use crate::error::{Error, Result, fail};
use crate::ir::TextureData;
use crate::spv::{Capability, Decoration, Id, ImageOperands, SelectionControl, StorageClass};
use crate::types::{AggregateType, SamplerType, SetBindingPair, ShaderStage, TextureFlags, TextureFormat};

const F32: AggregateType = AggregateType::FP32;
const S32: AggregateType = AggregateType::S32;

/// A texture operation whose sources are taken one after the other.
struct Sources<'a> {
    op: &'a AstOperation,
    texture: TextureData,
    next: usize,
}

impl<'a> Sources<'a> {
    fn new(op: &'a AstOperation) -> Result<Self> {
        let Some(texture) = op.texture else {
            fail!("{:?} is not a texture operation", op.inst);
        };
        Ok(Self {
            op,
            texture,
            next: 0,
        })
    }

    fn binding(&self) -> SetBindingPair {
        SetBindingPair::new(self.texture.set, self.texture.binding)
    }

    fn value(&mut self, ctx: &mut CodeGenContext<'a>, kind: AggregateType) -> Result<Id> {
        let node = source(self.op, self.next)?;
        self.next += 1;
        ctx.get(kind, node)
    }

    /// `count` values of one type: a vector, or the value itself when it is one.
    fn vector(
        &mut self,
        ctx: &mut CodeGenContext<'a>,
        kind: AggregateType,
        count: i32,
    ) -> Result<Id> {
        if count <= 1 {
            return self.value(ctx, kind);
        }
        let elems = self.values(ctx, kind, count)?;
        let vector = vector_type(ctx, kind, count)?;
        Ok(ctx.composite_construct(vector, &elems))
    }

    fn values(
        &mut self,
        ctx: &mut CodeGenContext<'a>,
        kind: AggregateType,
        count: i32,
    ) -> Result<Vec<Id>> {
        (0..count).map(|_| self.value(ctx, kind)).collect()
    }

    /// The integer coordinates of an image access, the layer last.
    fn image_coordinates(&mut self, ctx: &mut CodeGenContext<'a>) -> Result<(Id, i32)> {
        let kind = self.texture.sampler_type;
        let count = kind.dimensions()? + i32::from(kind.intersects(SamplerType::Array));
        Ok((self.vector(ctx, S32, count)?, count))
    }
}

fn vector_type(ctx: &mut CodeGenContext, kind: AggregateType, count: i32) -> Result<Id> {
    let element = ctx.get_type(kind, 1)?;
    Ok(ctx.type_vector(element, count as u32))
}

fn sampler(ctx: &CodeGenContext, at: SetBindingPair) -> Result<SamplerDeclaration> {
    ctx.samplers
        .get(&at)
        .copied()
        .ok_or_else(|| Error(format!("undeclared texture {at:?}")))
}

fn mark_non_uniform(ctx: &mut CodeGenContext, value: Id, always: bool) {
    if !always && !ctx.host_capabilities.supports_shader_non_uniform_indexing {
        return;
    }
    if !ctx.was_non_uniform_access_declared {
        ctx.add_extension("SPV_EXT_descriptor_indexing");
        ctx.add_capability(Capability::SHADER_NON_UNIFORM);
        ctx.add_capability(Capability::SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING);
        ctx.add_capability(Capability::STORAGE_IMAGE_ARRAY_NON_UNIFORM_INDEXING);
    }
    ctx.decorate(value, Decoration::NON_UNIFORM, &[]);
    ctx.was_non_uniform_access_declared = true;
}

/// The pointer to an image, through its index when it is in an array.
fn image_pointer<'a>(
    ctx: &mut CodeGenContext<'a>,
    src: &mut Sources<'a>,
) -> Result<(ImageDeclaration, Id)> {
    let at = src.binding();
    let Some(declaration) = ctx.images.get(&at).copied() else {
        fail!("undeclared image {at:?}");
    };
    if !declaration.is_indexed {
        return Ok((declaration, declaration.image));
    }
    let index = src.value(ctx, S32)?;
    let pointer = ctx.access_chain(declaration.image_pointer_type, declaration.image, &[index]);
    mark_non_uniform(ctx, pointer, false);
    Ok((declaration, pointer))
}

fn loaded_image<'a>(ctx: &mut CodeGenContext<'a>, src: &mut Sources<'a>) -> Result<Id> {
    let (declaration, pointer) = image_pointer(ctx, src)?;
    let image = ctx.load(declaration.image_type, pointer);
    if declaration.is_indexed {
        mark_non_uniform(ctx, image, false);
    }
    Ok(image)
}

/// A load of `ty` from a texture or sampler declaration, through its index when it is in an array.
fn load_declared<'a>(
    ctx: &mut CodeGenContext<'a>,
    src: &mut Sources<'a>,
    declaration: &SamplerDeclaration,
    ty: Id,
) -> Result<Id> {
    let always = declaration.is_shader_indexed;
    let mut pointer = declaration.image;
    if declaration.is_indexed {
        let index = src.value(ctx, S32)?;
        pointer = ctx.access_chain(declaration.sampled_image_pointer_type, pointer, &[index]);
        mark_non_uniform(ctx, pointer, always);
    }
    let value = ctx.load(ty, pointer);
    if declaration.is_indexed {
        mark_non_uniform(ctx, value, always);
    }
    Ok(value)
}

/// `GenerateSampledImageLoad`: a sampled image, or the plain image of a separate texture used without a sampler.
fn sampled_image<'a>(
    ctx: &mut CodeGenContext<'a>,
    src: &mut Sources<'a>,
    declaration: &SamplerDeclaration,
) -> Result<Id> {
    if !src.op.is_separate() {
        let ty = if declaration.is_separate {
            declaration.image_type
        } else {
            declaration.sampled_image_type
        };
        return load_declared(ctx, src, declaration, ty);
    }
    let image = load_declared(ctx, src, declaration, declaration.image_type)?;
    let at = SetBindingPair::new(src.texture.sampler_set, src.texture.sampler_binding);
    let samplers = sampler(ctx, at)?;
    let sampler = load_declared(ctx, src, &samplers, samplers.image_type)?;
    let combined = ctx.sampled_image(declaration.sampled_image_type, image, sampler);
    if declaration.is_indexed || samplers.is_indexed {
        let always = declaration.is_shader_indexed || samplers.is_shader_indexed;
        mark_non_uniform(ctx, combined, always);
    }
    Ok(combined)
}

/// The image without its sampler, for a fetch or a query.
fn plain_image(
    ctx: &mut CodeGenContext,
    src: &Sources,
    declaration: &SamplerDeclaration,
    image: Id,
) -> Id {
    if declaration.is_separate && !src.op.is_separate() {
        return image; // loaded as one already
    }
    ctx.image(declaration.image_type, image)
}

pub fn image_atomic<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let TextureData {
        flags,
        format,
        sampler_type,
        ..
    } = src.texture;
    let kind = format.component_type();
    let operation = flags & TextureFlags::AtomicMask;
    let discard = flags.has_flag(TextureFlags::AtomicDiscardResult);

    // Every access is kept inside the image.
    let bounded = ctx.host_capabilities.metal_image_atomics;
    if bounded {
        if flags.intersects(TextureFlags::AtomicBoundsMask)
            || flags.has_flag(TextureFlags::AtomicPredicateResult)
        {
            fail!(
                "Metal image atomics require IGN without a predicate result; TRAP semantics are not implemented."
            );
        }
        if format == TextureFormat::R32G32Uint {
            fail!("64-bit image atomics are only made for Metal.");
        }
        let indexed = ctx.images.get(&src.binding()).is_some_and(|d| d.is_indexed);
        let shape = [
            SamplerType::TextureBuffer,
            SamplerType::Texture2D,
            SamplerType::Texture2D | SamplerType::Array,
            SamplerType::Texture3D,
        ];
        if (indexed && ctx.host_capabilities.metal_host)
            || !shape.contains(&sampler_type)
            || !matches!(format, TextureFormat::R32Uint | TextureFormat::R32Sint)
        {
            fail!(
                "Metal image atomics support non-indexed 32-bit buffer/2D/2D-array/3D images only."
            );
        }
    }

    let result_type = ctx.get_type(kind, 1)?;
    let pointer_type = ctx.type_pointer(StorageClass::IMAGE, result_type);
    let (declaration, image) = image_pointer(ctx, &mut src)?;
    let (coordinates, count) = src.image_coordinates(ctx)?;
    let value = src.value(ctx, kind)?;

    // The blocks of an access inside the image, after it, and outside.
    let mut blocks = None;
    if bounded {
        let mut uint_type = ctx.type_u32();
        if count != 1 {
            uint_type = ctx.type_vector(uint_type, count as u32);
        }
        let bool_type = ctx.type_bool();
        let compare_type = if count == 1 {
            bool_type
        } else {
            ctx.type_vector(bool_type, count as u32)
        };
        let unsigned = ctx.bitcast(uint_type, coordinates);
        let loaded = ctx.load(declaration.image_type, image);
        let extent = ctx.image_query_size(uint_type, loaded);
        let mut inside = ctx.uless_than(compare_type, unsigned, extent);
        if count != 1 {
            inside = ctx.all(bool_type, inside);
        }
        let valid = ctx.label();
        let merge = ctx.label();
        let invalid = if discard { merge } else { ctx.label() };
        ctx.selection_merge(merge, SelectionControl::NONE);
        ctx.branch_conditional(inside, valid, invalid);
        ctx.add_label(valid);
        blocks = Some((valid, merge, invalid));
    }

    let u32_type = ctx.type_u32();
    let sample = ctx.constant(u32_type, 0i32);
    let pointer = ctx.image_texel_pointer(pointer_type, image, coordinates, sample);
    let one = ctx.constant(u32_type, 1i32);
    let zero = ctx.constant(u32_type, 0i32);
    let (ty, signed) = (result_type, kind == S32);
    let mut result = match operation {
        TextureFlags::Minimum if signed => ctx.atomic_smin(ty, pointer, one, zero, value),
        TextureFlags::Minimum => ctx.atomic_umin(ty, pointer, one, zero, value),
        TextureFlags::Maximum if signed => ctx.atomic_smax(ty, pointer, one, zero, value),
        TextureFlags::Maximum => ctx.atomic_umax(ty, pointer, one, zero, value),
        TextureFlags::Increment => ctx.atomic_iincrement(ty, pointer, one, zero),
        TextureFlags::Decrement => ctx.atomic_idecrement(ty, pointer, one, zero),
        TextureFlags::BitwiseAnd => ctx.atomic_and(ty, pointer, one, zero, value),
        TextureFlags::BitwiseOr => ctx.atomic_or(ty, pointer, one, zero, value),
        TextureFlags::BitwiseXor => ctx.atomic_xor(ty, pointer, one, zero, value),
        TextureFlags::Swap => ctx.atomic_exchange(ty, pointer, one, zero, value),
        TextureFlags::CAS => {
            let new = src.value(ctx, kind)?;
            ctx.atomic_compare_exchange(ty, pointer, one, zero, zero, new, value)
        }
        _ => ctx.atomic_iadd(ty, pointer, one, zero, value),
    };

    if let Some((valid, merge, invalid)) = blocks {
        ctx.branch(merge);
        if discard {
            ctx.add_label(merge);
            result = ctx.constant(result_type, 0i32);
        } else {
            // outside the image the memory stays and the answer is 0
            ctx.add_label(invalid);
            ctx.branch(merge);
            ctx.add_label(merge);
            let nothing = ctx.constant(result_type, 0i32);
            result = ctx.phi(result_type, &[result, valid, nothing, invalid]);
        }
    }
    Ok(OperationResult::new(kind, result))
}

pub fn image_load<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let kind = src.texture.format.component_type();
    let image = loaded_image(ctx, &mut src)?;
    let (coordinates, _) = src.image_coordinates(ctx)?;
    let texel_type = vector_type(ctx, kind, 4)?;
    let texel = ctx.image_read(texel_type, image, coordinates, ImageOperands::NONE, &[]);
    let result = swizzled_result(ctx, texel, op.vector_type(kind), op.index)?;
    // the C# answers the component's type for a vector too
    Ok(OperationResult::new(kind, result))
}

pub fn image_store<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let image = loaded_image(ctx, &mut src)?;
    let (coordinates, _) = src.image_coordinates(ctx)?;
    let kind = src.texture.format.component_type();
    let mut parts = [image; 4];
    for part in &mut parts {
        *part = if src.next < op.sources_count() {
            src.value(ctx, kind)?
        } else {
            match kind {
                AggregateType::S32 => {
                    let ty = ctx.type_s32();
                    ctx.constant(ty, 0i32)
                }
                AggregateType::U32 => {
                    let ty = ctx.type_u32();
                    ctx.constant(ty, 0u32)
                }
                _ => {
                    let ty = ctx.type_f32();
                    ctx.constant(ty, 0f32)
                }
            }
        };
    }
    let texel_type = vector_type(ctx, kind, 4)?;
    let texel = ctx.composite_construct(texel_type, &parts);
    ctx.image_write(image, coordinates, texel, ImageOperands::NONE, &[]);
    Ok(OperationResult::INVALID)
}

pub fn lod<'a>(ctx: &mut CodeGenContext<'a>, op: &'a AstOperation) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let declaration = sampler(ctx, src.binding())?;
    let image = sampled_image(ctx, &mut src, &declaration)?;
    let count = src.texture.sampler_type.dimensions()?;
    let coordinates = src.vector(ctx, F32, count)?;
    let pair = vector_type(ctx, F32, 2)?;
    let packed = ctx.image_query_lod(pair, image, coordinates);
    let ty = ctx.type_f32();
    let result = ctx.composite_extract(ty, packed, &[op.index as u32]);
    Ok(OperationResult::new(F32, result))
}

/// The texel offset of a sample, and whether it is a constant.
fn offset<'a>(
    ctx: &mut CodeGenContext<'a>,
    src: &mut Sources<'a>,
    count: i32,
) -> Result<(Id, bool)> {
    if count <= 1 {
        let value = src.value(ctx, S32)?;
        return Ok((value, ctx.is_constant(value)));
    }
    let elems = src.values(ctx, S32, count)?;
    let vector = vector_type(ctx, S32, count)?;
    Ok(if elems.iter().all(|&e| ctx.is_constant(e)) {
        (ctx.constant_composite(vector, &elems), true)
    } else {
        (ctx.composite_construct(vector, &elems), false)
    })
}

/// The coordinates of a sample or fetch, the layer last.
fn sample_coordinates<'a>(
    ctx: &mut CodeGenContext<'a>,
    src: &mut Sources<'a>,
    texels: bool,
) -> Result<Id> {
    let kind = src.texture.sampler_type;
    let dimensions = kind.dimensions()?;
    let count = dimensions + i32::from(kind.intersects(SamplerType::Array));
    if texels {
        return src.vector(ctx, S32, count);
    }
    let coordinates = if count > 1 {
        let mut elems = src.values(ctx, F32, dimensions)?;
        if count > dimensions {
            let layer = src.value(ctx, S32)?;
            let ty = ctx.type_f32();
            elems.push(ctx.convert_s_to_f(ty, layer));
        }
        let vector = vector_type(ctx, F32, count)?;
        ctx.composite_construct(vector, &elems)
    } else {
        src.value(ctx, F32)?
    };

    // a coordinate that is no number reads at 0
    let f32_type = ctx.type_f32();
    let ty = if count > 1 {
        ctx.type_vector(f32_type, count as u32)
    } else {
        f32_type
    };
    let mut zero = ctx.constant(f32_type, 0f32);
    if count > 1 {
        zero = ctx.constant_composite(ty, &vec![zero; count as usize]);
    }
    let mut bool_type = ctx.type_bool();
    if count > 1 {
        bool_type = ctx.type_vector(bool_type, count as u32);
    }
    let nan = ctx.is_nan(bool_type, coordinates);
    Ok(ctx.select(ty, nan, zero, coordinates))
}

pub fn texture_sample<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let TextureData {
        flags,
        sampler_type,
        ..
    } = src.texture;
    let gather = flags.intersects(TextureFlags::Gather);
    let has_derivatives = flags.intersects(TextureFlags::Derivatives);
    let texels = flags.intersects(TextureFlags::IntCoords);
    let has_bias = flags.intersects(TextureFlags::LodBias);
    let mut has_lod = flags.intersects(TextureFlags::LodLevel);
    let has_offsets =
        flags.intersects(TextureFlags::Offsets) && !flags.intersects(TextureFlags::Offset);
    let multisample = sampler_type.intersects(SamplerType::Multisample);
    let shadow = sampler_type.intersects(SamplerType::Shadow);

    let declaration = sampler(ctx, src.binding())?;
    let mut image = sampled_image(ctx, &mut src, &declaration)?;
    let dimensions = sampler_type.dimensions()?;
    let coordinates = sample_coordinates(ctx, &mut src, texels)?;

    let reference = if shadow {
        Some(src.value(ctx, F32)?)
    } else {
        None
    };
    let mut derivatives = Vec::new();
    if has_derivatives {
        derivatives.push(src.vector(ctx, F32, dimensions)?);
        derivatives.push(src.vector(ctx, F32, dimensions)?);
    }
    let mut sample = None;
    let mut lod = None;
    if multisample {
        sample = Some(src.value(ctx, S32)?);
    } else if has_lod {
        lod = Some(src.value(ctx, if texels { S32 } else { F32 })?);
    }
    let offset_count = if flags.intersects(TextureFlags::Offset) {
        1
    } else if has_offsets {
        4
    } else {
        0
    };
    let mut offsets = Vec::new();
    let mut constant_offsets = true;
    for _ in 0..offset_count {
        let (value, constant) = offset(ctx, &mut src, dimensions)?;
        offsets.push(value);
        constant_offsets &= constant;
    }
    let mut bias = if has_bias {
        Some(src.value(ctx, F32)?)
    } else {
        None
    };
    if !gather
        && !texels
        && !multisample
        && !has_lod
        && !has_derivatives
        && ctx.definitions.stage != ShaderStage::Fragment
    {
        // only a pixel shader has an implicit level: the bias is the level
        lod = match bias.take() {
            Some(bias) => Some(bias),
            None => {
                let ty = ctx.type_f32();
                Some(ctx.constant(ty, 0f32))
            }
        };
        has_lod = true;
    }
    let component = if gather && !shadow {
        Some(src.value(ctx, S32)?)
    } else {
        None
    };

    let mut mask = ImageOperands::NONE.0;
    let mut operands = Vec::new();
    if let Some(bias) = bias {
        mask |= ImageOperands::BIAS.0;
        operands.push(bias);
    }
    if let Some(lod) = lod {
        mask |= ImageOperands::LOD.0;
        operands.push(lod);
    }
    if has_derivatives {
        mask |= ImageOperands::GRAD.0;
        operands.extend(&derivatives);
    }
    if offset_count == 1 {
        mask |= if constant_offsets {
            ImageOperands::CONST_OFFSET.0
        } else {
            ImageOperands::OFFSET.0
        };
        operands.push(offsets[0]);
    } else if has_offsets && constant_offsets {
        mask |= ImageOperands::CONST_OFFSETS.0;
        let pair = vector_type(ctx, S32, 2)?;
        let u32_type = ctx.type_u32();
        let four = ctx.constant(u32_type, 4i32);
        let array = ctx.type_array(pair, four);
        operands.push(ctx.constant_composite(array, &offsets));
    }
    if let Some(sample) = sample {
        mask |= ImageOperands::SAMPLE.0;
        operands.push(sample);
    }

    let vector = gather || !shadow;
    let result_type = if vector {
        vector_type(ctx, F32, 4)?
    } else {
        ctx.type_f32()
    };
    if texels {
        image = plain_image(ctx, &src, &declaration, image);
    }

    let gather_at = |ctx: &mut CodeGenContext<'a>, mask: u32, operands: &[Id]| {
        let mask = ImageOperands(mask);
        match (reference, component) {
            (Some(r), _) => {
                ctx.image_dref_gather(result_type, image, coordinates, r, mask, operands)
            }
            (None, Some(c)) => ctx.image_gather(result_type, image, coordinates, c, mask, operands),
            // `component` is there whenever a gather has no reference
            (None, None) => image,
        }
    };
    let operand_mask = ImageOperands(mask);
    let mut result = if texels {
        ctx.image_fetch(result_type, image, coordinates, operand_mask, &operands)
    } else if gather && has_offsets && !constant_offsets {
        // Four offsets that are not constant: texel i is component w of a gather at offset i.
        let mut parts = Vec::with_capacity(4);
        for &offset in &offsets {
            let mut with = operands.clone();
            with.push(offset);
            // the C# makes the scalar type as an argument, after the gather
            let texel = gather_at(ctx, mask | ImageOperands::OFFSET.0, &with);
            let ty = ctx.type_f32();
            parts.push(ctx.composite_extract(ty, texel, &[3]));
        }
        ctx.composite_construct(result_type, &parts)
    } else if gather {
        gather_at(ctx, mask, &operands)
    } else if let Some(r) = reference {
        if has_lod {
            ctx.image_sample_dref_explicit_lod(
                result_type,
                image,
                coordinates,
                r,
                operand_mask,
                &operands,
            )
        } else {
            ctx.image_sample_dref_implicit_lod(
                result_type,
                image,
                coordinates,
                r,
                operand_mask,
                &operands,
            )
        }
    } else if has_derivatives || has_lod {
        ctx.image_sample_explicit_lod(result_type, image, coordinates, operand_mask, &operands)
    } else {
        ctx.image_sample_implicit_lod(result_type, image, coordinates, operand_mask, &operands)
    };

    let mut kind = F32;
    if vector {
        kind = op.vector_type(F32);
        result = swizzled_result(ctx, result, kind, op.index)?;
    }
    Ok(OperationResult::new(kind, result))
}

pub fn texture_query_samples<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let declaration = sampler(ctx, src.binding())?;
    let image = sampled_image(ctx, &mut src, &declaration)?;
    let image = plain_image(ctx, &src, &declaration, image);
    let ty = ctx.type_s32();
    let result = ctx.image_query_samples(ty, image);
    Ok(OperationResult::new(S32, result))
}

pub fn texture_query_size<'a>(
    ctx: &mut CodeGenContext<'a>,
    op: &'a AstOperation,
) -> Result<OperationResult> {
    let mut src = Sources::new(op)?;
    let at = src.binding();
    let declaration = sampler(ctx, at)?;
    let image = sampled_image(ctx, &mut src, &declaration)?;
    let image = plain_image(ctx, &src, &declaration, image);
    if op.index == 3 {
        let ty = ctx.type_s32();
        let levels = ctx.image_query_levels(ty, image);
        return Ok(OperationResult::new(S32, levels));
    }

    let Some(kind) = ctx.samplers_types.get(&at).copied() else {
        fail!("undeclared texture {at:?}");
    };
    let mut dimensions = if kind & SamplerType::Mask == SamplerType::TextureCube {
        2
    } else {
        kind.dimensions()?
    };
    if kind.has_flag(SamplerType::Array) {
        dimensions += 1;
    }
    let ty = if dimensions == 1 {
        ctx.type_s32()
    } else {
        vector_type(ctx, S32, dimensions)?
    };
    let has_lod = !kind.has_flag(SamplerType::Multisample) && kind != SamplerType::TextureBuffer;
    let mut result = if has_lod {
        let lod = src.value(ctx, S32)?;
        ctx.image_query_size_lod(ty, image, lod)
    } else {
        ctx.image_query_size(ty, image)
    };
    if dimensions != 1 {
        let ty = ctx.type_s32();
        result = ctx.composite_extract(ty, result, &[op.index as u32]);
    }
    Ok(OperationResult::new(S32, result))
}
