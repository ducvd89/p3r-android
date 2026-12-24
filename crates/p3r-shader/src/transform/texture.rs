//! `TexturePass`.
//!
//! Left out, as this host's answers never ask for them: coordinate normalization (coordinates are always normalized),
//! non-constant offset emulation (offsets and gather offsets are supported) and SNORM buffer textures (supported).

use super::TransformContext;
use crate::error::Result;
use crate::ir::{OpId, OperandId, TextureData};
use crate::types::{HelperFunctionName, Instruction, SamplerType, ShaderStage, TextureFlags};

pub fn run_pass(context: &mut TransformContext, node: OpId) -> Result<OpId> {
    if context.ir[node].texture().is_some() {
        insert_texel_fetch_scale(context, node)?;
        insert_texture_size_unscale(context, node)?;
        if context.ir[node].inst() == Instruction::TextureSample {
            insert_coord_gather_bias(context, node)?;
        }
    }
    Ok(node)
}

fn data(context: &TransformContext, node: OpId) -> Result<TextureData> {
    match context.ir[node].texture() {
        Some(&data) => Ok(data),
        None => crate::error::fail!("not a texture operation"),
    }
}

fn supports_scale(kind: SamplerType) -> bool {
    (kind & SamplerType::Mask) == SamplerType::Texture2D
}

fn insert_texel_fetch_scale(context: &mut TransformContext, node: OpId) -> Result<()> {
    let tex = data(context, node)?;
    let inst = context.ir[node].inst();
    let is_bindless = tex.flags.intersects(TextureFlags::Bindless);
    let int_coords = tex.flags.intersects(TextureFlags::IntCoords);
    // Images that are modified are not scaled, so only the load matters.
    let is_image = inst == Instruction::ImageLoad;
    let is_indexed = context
        .resource_manager
        .is_array_of_textures_or_images(tex.binding, is_image);

    if (inst == Instruction::TextureSample || is_image)
        && (int_coords || is_image)
        && !is_bindless
        && !is_indexed
        && context.stage.supports_render_scale()
        && supports_scale(tex.sampler_type)
    {
        let function_id = context
            .hfm
            .get_or_create_function_id(context.ir, HelperFunctionName::TexelFetchScale)?;
        let rm = &*context.resource_manager;
        let sampler_index = if is_image {
            rm.get_texture_descriptors(false).len() as i32
                + rm.find_image_descriptor_index(tex.binding)
        } else {
            rm.find_texture_descriptor_index(tex.binding)
        };
        let coords_count = tex.sampler_type.dimensions()?;
        // Not bindless here, so the coordinates come first.
        for index in 0..coords_count {
            let ir = &mut *context.ir;
            let scaled = ir.local();
            let coordinate = ir[node].src(index as usize)?;
            let id = ir.constant(function_id);
            let sampler = ir.constant(sampler_index);
            let mut arguments = vec![id, coordinate, sampler];
            if context.stage == ShaderStage::Fragment {
                arguments.push(ir.constant(index));
            }
            let call = ir.new_op(Instruction::Call, Some(scaled), &arguments);
            ir.add_before(node, call);
            ir.set_source(node, index as usize, Some(scaled))?;
        }
    }
    Ok(())
}

fn insert_texture_size_unscale(context: &mut TransformContext, node: OpId) -> Result<()> {
    let tex = data(context, node)?;
    let is_indexed = context
        .resource_manager
        .is_array_of_textures_or_images(tex.binding, false);

    if context.ir[node].inst() == Instruction::TextureQuerySize
        && context.ir[node].index < 2
        && !tex.flags.intersects(TextureFlags::Bindless)
        && !is_indexed
        && context.stage.supports_render_scale()
        && supports_scale(tex.sampler_type)
    {
        let function_id = context
            .hfm
            .get_or_create_function_id(context.ir, HelperFunctionName::TextureSizeUnscale)?;
        let sampler_index = context
            .resource_manager
            .find_texture_descriptor_index(tex.binding);
        for index in (0..context.ir[node].dests_count()).rev() {
            let ir = &mut *context.ir;
            let Some(dest) = ir[node].get_dest(index) else {
                crate::error::fail!("a null destination");
            };
            let unscaled = ir.local();
            // Before the call is added, which is a use of the original size too.
            replace_uses(context, dest, unscaled)?;
            let ir = &mut *context.ir;
            let id = ir.constant(function_id);
            let sampler = ir.constant(sampler_index);
            let call = ir.new_op(Instruction::Call, Some(unscaled), &[id, dest, sampler]);
            ir.add_after(node, call);
        }
    }
    Ok(())
}

fn replace_uses(context: &mut TransformContext, from: OperandId, to: OperandId) -> Result<()> {
    let ir = &mut *context.ir;
    // The C# enumerates the set while the body removes from it: a removed entry is not visited.
    for user in ir.uses(from) {
        if !ir[from].is_used_by(user) {
            continue;
        }
        for index in 0..ir[user].sources_count() {
            if ir[user].get_source(index) == Some(from) {
                ir.set_source(user, index, Some(to))?;
            }
        }
    }
    Ok(())
}

/// A gather in the middle of two texels is not well defined: the coordinate is moved by the least amount that changes it.
fn insert_coord_gather_bias(context: &mut TransformContext, node: OpId) -> Result<()> {
    let tex = data(context, node)?;
    let is_bindless = tex.flags.intersects(TextureFlags::Bindless);
    let precision = context.accessor.query_host_gather_bias_precision();
    if !tex.flags.intersects(TextureFlags::Gather) || precision == 0 {
        return Ok(());
    }
    let is_indexed = context
        .resource_manager
        .is_array_of_textures_or_images(tex.binding, false);
    let coords_count = tex.sampler_type.dimensions()?;
    let coords_index = usize::from(is_bindless || is_indexed);
    let count = if (tex.sampler_type & SamplerType::Mask) == SamplerType::TextureCube {
        2
    } else {
        coords_count
    };

    for index in 0..count {
        let ir = &mut *context.ir;
        let coord_size = ir.local();
        let scaled_size = ir.local();
        let bias = ir.local();
        let mut size_sources = Vec::new();
        if is_bindless || is_indexed {
            size_sources.push(ir[node].src(0)?);
        }
        size_sources.push(ir.constant(0));
        let query = ir.new_texture_op(
            Instruction::TextureQuerySize,
            tex.sampler_type,
            tex.format,
            tex.flags,
            tex.set,
            tex.binding,
            index,
            &[Some(coord_size)],
            &size_sources,
        );
        ir.add_before(node, query);

        let converted = ir.local();
        let convert = ir.new_op(
            Instruction::ConvertS32ToFP32,
            Some(converted),
            &[coord_size],
        );
        ir.add_before(node, convert);
        let factor = ir.const_f((1 << (precision + 1)) as f32);
        let multiply = ir.new_op(
            Instruction::FP32 | Instruction::Multiply,
            Some(scaled_size),
            &[converted, factor],
        );
        ir.add_before(node, multiply);
        let one = ir.const_f(1.0);
        let divide = ir.new_op(
            Instruction::FP32 | Instruction::Divide,
            Some(bias),
            &[one, scaled_size],
        );
        ir.add_before(node, divide);

        let at = coords_index + index as usize;
        let source = ir[node].src(at)?;
        let biased = ir.local();
        let add = ir.new_op(
            Instruction::FP32 | Instruction::Add,
            Some(biased),
            &[source, bias],
        );
        ir.add_before(node, add);
        ir.set_source(node, at, Some(biased))?;
    }
    Ok(())
}
