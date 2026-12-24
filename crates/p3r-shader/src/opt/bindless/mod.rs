//! `Optimizations/BindlessElimination.cs`: bindless texture accesses become bound ones, or indexed accesses into the pools.
//!
//! The C#'s Metal refusal of an unresolved image atomic is left out (no job of this game is for Metal), and its
//! `DMSH_BINDLESS_TRACE` diagnostic.

mod local;
mod table;
pub mod utils;

pub use local::forward_local_handles;

use crate::accessor::Accessor;
use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir, OpId, OperandId, TextureData};
use crate::resources::ResourceManager;
use crate::transform::to_array::MINIMUM_ARRAY_LENGTH;
use crate::types::{
    AggregateType, Instruction, OperandType, SamplerType, StorageKind, TextureFlags, TextureFormat,
    TextureHandleType, texture_handle,
};
use table::TableHandle;
use utils::{asg_operation, delete_node, find_last_operation};

const NVN_TEXTURE_BUFFER_INDEX: i32 = 2;
/// The arrays that are not indexed in the pools.
const NVN_SLOT_ARRAY_LENGTH: i32 = 32;
/// `c[2]`'s separate sampler table.
const NVN_SEPARATE_SAMPLER_BASE: i32 = 0x568;
const NVN_SEPARATE_SAMPLER_END: i32 = NVN_SEPARATE_SAMPLER_BASE + 8 * 128;

struct Pass<'c, 'a> {
    ir: &'c mut Ir,
    block: BlockId,
    rm: &'c mut ResourceManager<'a>,
    accessor: &'c Accessor<'a>,
}

/// `RunPass`. `defer_several` leaves the reads whose handle merges several `c[2]` handles to a second sweep.
pub fn run_pass<'a>(
    ir: &mut Ir,
    block: BlockId,
    resource_manager: &mut ResourceManager<'a>,
    accessor: &Accessor<'a>,
    defer_several: bool,
) -> Result<()> {
    let mut pass = Pass {
        ir,
        block,
        rm: resource_manager,
        accessor,
    };
    let mut next = pass.ir[block].first();
    while let Some(node) = next {
        next = pass.ir[node].next();
        let Some(tex) = pass.ir[node].texture() else {
            continue;
        };
        if !tex.flags.intersects(TextureFlags::Bindless) || pass.try_convert_bindless(node)? {
            continue;
        }
        let table = pass.try_table_handle(node, defer_several)?;
        if table == TableHandle::Deferred {
            continue;
        }
        let converted = table == TableHandle::Set && pass.try_convert_bindless(node)?;
        if !converted && !pass.generate_bindless_access(node)? {
            pass.remove_access(node)?;
        }
    }
    Ok(())
}

fn data(ir: &Ir, node: OpId) -> Result<TextureData> {
    match ir[node].texture() {
        Some(&data) => Ok(data),
        None => fail!("not a texture operation"),
    }
}

/// A sampled texture other than a buffer texture: it is indexed in the whole pools.
fn is_pooled(ir: &Ir, node: OpId) -> Result<bool> {
    Ok(!ir[node].inst().is_image()
        && (data(ir, node)?.sampler_type & SamplerType::Mask) != SamplerType::TextureBuffer)
}

fn is_c2_word(ir: &Ir, operand: OperandId) -> bool {
    ir[operand].kind() == OperandType::ConstantBuffer
        && ir[operand].cbuf_slot() == NVN_TEXTURE_BUFFER_INDEX
}

fn is_sampler_word(ir: &Ir, operand: OperandId) -> bool {
    if !is_c2_word(ir, operand) {
        return false;
    }
    let offset = ir[operand].cbuf_offset().wrapping_mul(4);
    (NVN_SEPARATE_SAMPLER_BASE..NVN_SEPARATE_SAMPLER_END).contains(&offset)
}

fn constant(ir: &Ir, operand: OperandId) -> Option<i32> {
    (ir[operand].kind() == OperandType::Constant).then(|| ir[operand].value())
}

/// `GlslTextureTypeName` and `GetGlslImageTypeName`, for the log message.
fn glsl_type_name(kind: SamplerType, image: Option<AggregateType>) -> Result<String> {
    let base = if image.is_some() { "image" } else { "texture" };
    let shape = match kind & SamplerType::Mask {
        SamplerType::Texture1D => "1D",
        SamplerType::TextureBuffer => "Buffer",
        SamplerType::Texture2D => "2D",
        SamplerType::Texture3D => "3D",
        SamplerType::TextureCube => "Cube",
        _ => fail!("Invalid sampler type {}", kind.0),
    };
    let prefix = match image {
        Some(AggregateType::U32) => "u",
        Some(AggregateType::S32) => "i",
        _ => "",
    };
    let mut name = format!("{prefix}{base}{shape}");
    if kind.intersects(SamplerType::Multisample) {
        name.push_str("MS");
    }
    if kind.intersects(SamplerType::Array) {
        name.push_str("Array");
    }
    Ok(name)
}

impl Pass<'_, '_> {
    /// Removes a read with no handle source; its results are 0.
    fn remove_access(&mut self, node: OpId) -> Result<()> {
        let tex = data(self.ir, node)?;
        let inst = self.ir[node].inst();
        let image = inst.is_image().then(|| tex.format.component_type());
        let name = glsl_type_name(tex.sampler_type, image)?;
        self.accessor.log(&format!(
            "Failed to find handle source for bindless access of type \"{name}\"."
        ));
        for index in 0..self.ir[node].dests_count() {
            let dest = self.ir[node].get_dest(index);
            let zero = self.ir.constant(0);
            let copy = self.ir.new_op(Instruction::Copy, dest, &[zero]);
            self.ir.add_before(node, copy);
        }
        delete_node(self.ir, node)
    }

    fn generate_bindless_access(&mut self, node: OpId) -> Result<bool> {
        if !self.accessor.query_host_supports_separate_sampler() {
            return Ok(false);
        }
        let handle = self.ir[node].src(0)?;
        let pooled = is_pooled(self.ir, node)?;
        // A pooled read takes its handle from any source.
        if !pooled && !self.is_bindless_handle_allowed(handle)? {
            return Ok(false);
        }

        let texture_handle_local = self.ir.local();
        let sampler_handle = self.ir.local();
        let texture_index = self.ir.local();
        self.insert(
            node,
            Instruction::BitwiseAnd,
            texture_handle_local,
            handle,
            0xfffff,
        );
        self.insert(node, Instruction::ShiftRightU32, sampler_handle, handle, 20);
        let texture_length = if pooled {
            MINIMUM_ARRAY_LENGTH.max(self.accessor.query_texture_array_length_from_pool())
        } else {
            NVN_SLOT_ARRAY_LENGTH
        };
        self.insert(
            node,
            Instruction::MinimumU32,
            texture_index,
            texture_handle_local,
            texture_length - 1,
        );
        self.ir.set_source(node, 0, Some(texture_index))?;

        let has_sampler = !self.ir[node].inst().is_image();
        let direct = texture_handle::pack_offsets(0, 0, TextureHandleType::Direct);
        let tex = data(self.ir, node)?;
        let texture_pair = self.rm.get_texture_or_image_binding(
            self.ir[node].inst(),
            tex.sampler_type,
            tex.format,
            tex.flags & !TextureFlags::Bindless,
            0,
            direct,
            texture_length,
            has_sampler,
        )?;

        let mut sampler_pair = None;
        if has_sampler {
            let sampler_index = self.ir.local();
            let sampler_length = if pooled {
                MINIMUM_ARRAY_LENGTH.max(self.accessor.query_sampler_array_length_from_pool())
            } else {
                NVN_SLOT_ARRAY_LENGTH
            };
            self.insert(
                node,
                Instruction::MinimumU32,
                sampler_index,
                sampler_handle,
                sampler_length - 1,
            );
            self.ir.insert_source(node, 1, Some(sampler_index))?;
            sampler_pair = Some(self.rm.get_texture_or_image_binding(
                self.ir[node].inst(),
                SamplerType::None,
                tex.format,
                TextureFlags::None,
                0,
                direct,
                sampler_length,
                false,
            )?);
        }
        self.ir.turn_into_array(node, texture_pair, sampler_pair)?;
        Ok(true)
    }

    /// `dest = inst(source, Const(value))` before `node`.
    fn insert(
        &mut self,
        node: OpId,
        inst: Instruction,
        dest: OperandId,
        source: OperandId,
        value: i32,
    ) {
        let value = self.ir.constant(value);
        let op = self.ir.new_op(inst, Some(dest), &[source, value]);
        self.ir.add_before(node, op);
    }

    fn is_bindless_handle_allowed(&self, handle: OperandId) -> Result<bool> {
        let ir = &*self.ir;
        match ir[handle].asg_op.filter(|&op| ir[op].is_phi()) {
            Some(phi) => {
                for index in 0..ir[phi].sources_count() {
                    let source = ir[phi].src(index)?;
                    if !ir[source].asg_op.is_some_and(|op| ir[op].is_phi())
                        && !self.is_bindless_access_allowed(source)
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            None => Ok(self.is_bindless_access_allowed(handle)),
        }
    }

    /// Handles from constant buffers, shader inputs and storage buffers.
    fn is_bindless_access_allowed(&self, handle: OperandId) -> bool {
        let ir = &*self.ir;
        ir[handle].kind() == OperandType::ConstantBuffer
            || asg_operation(ir, handle).is_some_and(|op| {
                ir[op].inst() == Instruction::Load
                    && matches!(
                        ir[op].storage_kind,
                        StorageKind::Input | StorageKind::StorageBuffer
                    )
            })
    }

    fn try_convert_bindless(&mut self, node: OpId) -> Result<bool> {
        let inst = self.ir[node].inst();
        if inst == Instruction::TextureSample || inst.is_texture_query() {
            self.try_convert_texture(node)
        } else if inst.is_image() {
            self.try_convert_image(node)
        } else {
            Ok(false)
        }
    }

    fn try_convert_texture(&mut self, node: OpId) -> Result<bool> {
        let ir = &*self.ir;
        let mut handle = ir[node].src(0)?;
        // Some textureGrad implementations get the handle through a shuffle.
        if let Some(shuffle) = asg_operation(ir, handle)
            && ir[shuffle].inst() == Instruction::Shuffle
        {
            handle = ir[shuffle].src(0)?;
        }
        handle = find_last_operation(ir, handle, self.block, true)?;

        let tex = data(ir, node)?;
        let inst = ir[node].inst();
        // The types these do not encode accurately are asked of the host.
        let rewrite = tex.sampler_type == SamplerType::TextureBuffer
            || inst == Instruction::TextureQuerySamples
            || inst == Instruction::TextureQuerySize;

        if ir[handle].kind() == OperandType::ConstantBuffer {
            let (offset, slot) = (ir[handle].cbuf_offset(), ir[handle].cbuf_slot());
            self.set_handle(node, offset, slot, rewrite, false)?;
            return Ok(true);
        }

        let Some(combine) = self.try_get_operation(ir[handle].asg_op)? else {
            return Ok(false);
        };
        if ir[combine].inst() != Instruction::BitwiseOr {
            return Ok(false);
        }
        let mut src0 = find_last_operation(ir, ir[combine].src(0)?, self.block, true)?;
        let mut src1 = find_last_operation(ir, ir[combine].src(1)?, self.block, true)?;
        // A constant is the second operand, and so is a sampler word: the compiler ORs in either order.
        if constant(ir, src0).is_some() && constant(ir, src1).is_none() {
            std::mem::swap(&mut src0, &mut src1);
        }
        if is_sampler_word(ir, src0) && !is_sampler_word(ir, src1) {
            std::mem::swap(&mut src0, &mut src1);
        }

        let mut kind = TextureHandleType::SeparateSamplerHandle;
        // `src << 20`: the shifted sampler ID.
        let sampler_id = |op: OpId| -> Result<Option<OperandId>> {
            Ok(
                if ir[op].inst() == Instruction::ShiftLeft
                    && constant(ir, ir[op].src(1)?) == Some(20)
                {
                    Some(ir[op].src(0)?)
                } else {
                    None
                },
            )
        };
        if let Some(op0) = asg_operation(ir, src0) {
            match asg_operation(ir, src1) {
                Some(op1)
                    if ir[op0].inst() == Instruction::BitwiseAnd
                        && ir[op1].inst() == Instruction::BitwiseAnd =>
                {
                    let mut pair = (
                        masked_source(ir, op0, 0xfffff)?,
                        masked_source(ir, op1, 0xfff0_0000)?,
                    );
                    // The OR is commutative: the other way round too.
                    if pair.0.is_none() || pair.1.is_none() {
                        pair = (
                            masked_source(ir, op1, 0xfffff)?,
                            masked_source(ir, op0, 0xfff0_0000)?,
                        );
                    }
                    let (Some(a), Some(b)) = pair else {
                        return Ok(false);
                    };
                    (src0, src1) = (a, b);
                }
                _ => {
                    if let Some(id) = sampler_id(op0)? {
                        src0 = src1;
                        src1 = id;
                        kind = TextureHandleType::SeparateSamplerId;
                    }
                }
            }
        } else if let Some(op1) = asg_operation(ir, src1)
            && ir[op1].inst() == Instruction::ShiftLeft
        {
            if let Some(id) = sampler_id(op1)? {
                src1 = id;
                kind = TextureHandleType::SeparateSamplerId;
            }
        } else if constant(ir, src1).is_some_and(|v| (v & 0xfffff) == 0) {
            kind = TextureHandleType::SeparateConstantSamplerHandle;
        }

        if ir[src0].kind() != OperandType::ConstantBuffer {
            return Ok(false);
        }
        let (offset0, slot0) = (ir[src0].cbuf_offset(), ir[src0].cbuf_slot());
        if kind == TextureHandleType::SeparateConstantSamplerHandle {
            let sampler = (ir[src1].value() >> 20) & 0xfff;
            self.set_handle(
                node,
                texture_handle::pack_offsets(offset0, sampler, kind),
                texture_handle::pack_slots(slot0, 0),
                rewrite,
                false,
            )?;
            Ok(true)
        } else if ir[src1].kind() == OperandType::ConstantBuffer {
            let (offset1, slot1) = (ir[src1].cbuf_offset(), ir[src1].cbuf_slot());
            self.set_handle(
                node,
                texture_handle::pack_offsets(offset0, offset1, kind),
                texture_handle::pack_slots(slot0, slot1),
                rewrite,
                false,
            )?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn try_convert_image(&mut self, node: OpId) -> Result<bool> {
        let handle = find_last_operation(self.ir, self.ir[node].src(0)?, self.block, true)?;
        if self.ir[handle].kind() != OperandType::ConstantBuffer {
            return Ok(false);
        }
        let (offset, slot) = (self.ir[handle].cbuf_offset(), self.ir[handle].cbuf_slot());
        let tex = data(self.ir, node)?;
        if tex.format == TextureFormat::Unknown {
            let format = if self.ir[node].inst() == Instruction::ImageAtomic {
                self.texture_format_atomic(
                    offset,
                    slot,
                    tex.flags.has_flag(TextureFlags::AtomicMetal),
                )?
            } else {
                self.texture_format(offset, slot)
            };
            if let Some(tex) = self.ir[node].texture_mut() {
                tex.format = format;
            }
        }
        let rewrite = tex.sampler_type == SamplerType::TextureBuffer;
        self.set_handle(node, offset, slot, rewrite, true)?;
        Ok(true)
    }

    /// `ShaderProperties.GetTextureFormat`.
    fn texture_format(&self, handle: i32, cbuf_slot: i32) -> TextureFormat {
        if self.accessor.query_host_supports_image_load_formatted() {
            return TextureFormat::Unknown;
        }
        let format = self.accessor.query_texture_format(handle, cbuf_slot);
        if format == TextureFormat::Unknown {
            self.accessor
                .log(&format!("Unknown format for texture {handle}."));
            return TextureFormat::R8G8B8A8Unorm;
        }
        format
    }

    /// `ShaderProperties.GetTextureFormatAtomic`: atomics need a declared format.
    fn texture_format_atomic(
        &self,
        handle: i32,
        cbuf_slot: i32,
        strict: bool,
    ) -> Result<TextureFormat> {
        let format = self.accessor.query_texture_format(handle, cbuf_slot);
        if matches!(format, TextureFormat::R32Sint | TextureFormat::R32Uint) {
            return Ok(format);
        }
        if strict {
            fail!(
                "Metal image atomics require an R32 integer descriptor format, got {}.",
                format.name()
            );
        }
        self.accessor.log(&format!(
            "Unsupported format for texture {handle}: {}.",
            format.name()
        ));
        Ok(TextureFormat::R32Sint)
    }

    /// The operation behind a value, seeing through phis whose inputs are all the same.
    fn try_get_operation(&self, asg_op: Option<OpId>) -> Result<Option<OpId>> {
        let ir = &*self.ir;
        let Some(mut op) = asg_op else {
            return Ok(None);
        };
        if ir[op].is_phi() {
            let mut first: Option<OperandId> = None;
            let mut visited = std::collections::HashSet::new(); // only looked up
            let mut pending = vec![op];
            while let Some(current) = pending.pop() {
                if !visited.insert(current) {
                    continue;
                }
                for index in 0..ir[current].sources_count() {
                    let source = ir[current].src(index)?;
                    if let Some(phi) = ir[source].asg_op.filter(|&o| ir[o].is_phi()) {
                        pending.push(phi);
                    } else if let Some(first) = first {
                        if !is_same_operand(ir, first, source)? {
                            return Ok(None);
                        }
                    } else {
                        first = Some(source);
                    }
                }
            }
            let Some(next) = first.and_then(|f| ir[f].asg_op) else {
                return Ok(None);
            };
            op = next;
        }
        Ok((!ir[op].is_phi()).then_some(op))
    }

    fn set_handle(
        &mut self,
        node: OpId,
        cbuf_offset: i32,
        cbuf_slot: i32,
        rewrite: bool,
        is_image: bool,
    ) -> Result<()> {
        let inst = self.ir[node].inst();
        if rewrite {
            let mut new_type = self.accessor.query_sampler_type(cbuf_offset, cbuf_slot);
            let tex = data(self.ir, node)?;
            if inst.is_texture_query() {
                self.set_sampler_type(node, new_type);
            } else if tex.sampler_type == SamplerType::TextureBuffer
                && new_type == SamplerType::Texture1D
            {
                // `Sample1DAs2D`.
                let mut coords_count = 2;
                new_type = SamplerType::Texture2D;
                let zero = self.ir.constant(0);
                self.ir.insert_source(node, coords_count, Some(zero))?;
                coords_count += 1;
                if !is_image
                    && tex.flags.intersects(TextureFlags::IntCoords)
                    && !tex.flags.intersects(TextureFlags::LodLevel)
                {
                    // IntCoords textures must always have an explicit LOD.
                    self.ir.set_lod_level_flag(node)?;
                    let zero = self.ir.constant(0);
                    self.ir.insert_source(node, coords_count, Some(zero))?;
                }
                self.set_sampler_type(node, new_type);
            }
        }
        let tex = data(self.ir, node)?;
        let pair = self.rm.get_texture_or_image_binding(
            inst,
            tex.sampler_type,
            tex.format,
            tex.flags & !TextureFlags::Bindless,
            cbuf_slot,
            cbuf_offset,
            1,
            false,
        )?;
        self.ir.set_binding(node, pair)
    }

    fn set_sampler_type(&mut self, node: OpId, kind: SamplerType) {
        if let Some(tex) = self.ir[node].texture_mut() {
            tex.sampler_type = kind;
        }
    }
}

/// This pass's own `IsSameOperand`.
fn is_same_operand(ir: &Ir, x: OperandId, y: OperandId) -> Result<bool> {
    if x == y {
        return Ok(true);
    }
    if ir[x].kind() != ir[y].kind() || !ir[x].is_local() {
        return Ok(false);
    }
    let (Some(a), Some(b)) = (asg_operation(ir, x), asg_operation(ir, y)) else {
        return Ok(false);
    };
    if ir[a].inst() != Instruction::BitwiseOr || ir[b].inst() != Instruction::BitwiseOr {
        return Ok(false);
    }
    let equal = |index: usize, kind: OperandType| -> Result<bool> {
        let (p, q) = (ir[a].src(index)?, ir[b].src(index)?);
        Ok(ir[p].kind() == ir[q].kind() && ir[p].value() == ir[q].value() && ir[p].kind() == kind)
    };
    Ok(equal(0, OperandType::ConstantBuffer)?
        && (equal(1, OperandType::ConstantBuffer)? || equal(1, OperandType::Constant)?))
}

/// The handle word of an `AND` with the given mask.
fn masked_source(ir: &Ir, op: OpId, mask: u32) -> Result<Option<OperandId>> {
    let (src0, src1) = (ir[op].src(0)?, ir[op].src(1)?);
    let cbuf = |s: OperandId| ir[s].kind() == OperandType::ConstantBuffer;
    Ok(if cbuf(src0) && cbuf(src1) {
        // Constant buffer 1 holds the compiler's constants.
        Some(if ir[src0].cbuf_slot() == 1 {
            src1
        } else {
            src0
        })
    } else if cbuf(src0) && constant(ir, src1).is_some_and(|v| v as u32 == mask) {
        Some(src0)
    } else if cbuf(src1) && constant(ir, src0).is_some_and(|v| v as u32 == mask) {
        Some(src1)
    } else {
        None
    })
}
