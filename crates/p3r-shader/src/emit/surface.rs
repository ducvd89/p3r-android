//! The surface helpers of `InstEmitSurface.cs` that the Ampere emitters call (`EmitSuatom`, `EmitSuld`, `EmitSured`, `EmitSust`),
//! and the two `ShaderProperties` format queries they need. (Row T13.) No emitter is dispatched here: `tex` calls what this holds.
//!
//! Left out, as every Ampere caller passes the same value: the cache operation (`Ca` / `Wb`, never coherent), byte addressing,
//! clamp 0, compare-and-swap and predicate results.

use super::common::{sign_extend_to_32, zero_extend_to_32};
use super::context::EmitterContext;
use super::resources::TextureBindingRequest;
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{
    Instruction, RegisterType, SamplerType, SetBindingPair, TextureFlags, TextureFormat,
    TranslationFlags, register_consts,
};

const RZ: i32 = register_consts::REGISTER_ZERO_INDEX;

/// The Maxwell decoder's enums, as plain numbers from the instruction bits.
pub mod su_dim {
    pub const D1: i32 = 0;
    pub const D1_BUFFER: i32 = 1;
    pub const D1_ARRAY: i32 = 2;
    pub const D2: i32 = 3;
    pub const D2_ARRAY: i32 = 4;
    pub const D3: i32 = 5;
}

pub mod su_size {
    pub const U8: i32 = 0;
    pub const S8: i32 = 1;
    pub const U16: i32 = 2;
    pub const S16: i32 = 3;
    pub const B32: i32 = 4;
    pub const B64: i32 = 5;
    pub const B128: i32 = 6;
    pub const UB128: i32 = 7;
}

pub mod suatom_size {
    pub const U32: i32 = 0;
    pub const S32: i32 = 1;
    pub const U64: i32 = 2;
    pub const F32_FTZ_RN: i32 = 3;
    pub const F16X2_FTZ_RN: i32 = 4;
    pub const S64: i32 = 5;
    pub const SD32: i32 = 6;
    pub const SD64: i32 = 7;
}

/// `RedOp`'s numbers are the first eight of these.
pub mod suatom_op {
    pub const ADD: i32 = 0;
    pub const MIN: i32 = 1;
    pub const MAX: i32 = 2;
    pub const INC: i32 = 3;
    pub const DEC: i32 = 4;
    pub const AND: i32 = 5;
    pub const OR: i32 = 6;
    pub const XOR: i32 = 7;
    pub const EXCH: i32 = 8;
}

/// What the callers of the four helpers say about the handle.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceHandle {
    pub handle: i32,
    pub cbuf_slot: i32,
    pub bindless: bool,
}

/// `context.ResourceManager.GetTextureOrImageBinding` with the default array length and `separate`; `default` when bindless.
pub fn surface_binding(
    context: &mut EmitterContext,
    inst: Instruction,
    kind: SamplerType,
    format: TextureFormat,
    flags: TextureFlags,
    cbuf_slot: i32,
    handle: i32,
) -> Result<SetBindingPair> {
    context
        .resources
        .get_texture_or_image_binding(TextureBindingRequest {
            inst,
            kind,
            format,
            flags,
            cbuf_slot,
            handle,
            array_length: 1,
            separate: false,
        })
}

fn binding_unless_bindless(
    context: &mut EmitterContext,
    inst: Instruction,
    kind: SamplerType,
    format: TextureFormat,
    flags: TextureFlags,
    at: SurfaceHandle,
) -> Result<SetBindingPair> {
    if at.bindless {
        Ok(SetBindingPair::new(0, 0))
    } else {
        surface_binding(context, inst, kind, format, flags, at.cbuf_slot, at.handle)
    }
}

/// `ShaderProperties.GetTextureFormat`.
fn get_texture_format(context: &EmitterContext, handle: i32) -> TextureFormat {
    let accessor = context.tc.accessor;
    if accessor.query_host_supports_image_load_formatted() {
        return TextureFormat::Unknown;
    }
    let format = accessor.query_texture_format(handle, -1);
    if format == TextureFormat::Unknown {
        accessor.log(&format!("Unknown format for texture {handle}."));
        return TextureFormat::R8G8B8A8Unorm;
    }
    format
}

/// `ShaderProperties.GetTextureFormatAtomic`.
fn get_texture_format_atomic(
    context: &EmitterContext,
    handle: i32,
    strict: bool,
) -> Result<TextureFormat> {
    let accessor = context.tc.accessor;
    let format = accessor.query_texture_format(handle, -1);
    if matches!(format, TextureFormat::R32Sint | TextureFormat::R32Uint) {
        return Ok(format);
    }
    if strict {
        fail!(
            "Metal image atomics require an R32 integer descriptor format, got {}.",
            format.name()
        );
    }
    accessor.log(&format!(
        "Unsupported format for texture {handle}: {}.",
        format.name()
    ));
    Ok(TextureFormat::R32Sint)
}

fn convert_sampler_type(dim: i32) -> SamplerType {
    match dim {
        su_dim::D1 => SamplerType::Texture1D,
        su_dim::D1_BUFFER => SamplerType::TextureBuffer,
        su_dim::D1_ARRAY => SamplerType::Texture1D | SamplerType::Array,
        su_dim::D2 => SamplerType::Texture2D,
        su_dim::D2_ARRAY => SamplerType::Texture2D | SamplerType::Array,
        su_dim::D3 => SamplerType::Texture3D,
        _ => SamplerType::None,
    }
}

fn suatom_format(size: i32) -> TextureFormat {
    use suatom_size as s;
    match size {
        s::S32 => TextureFormat::R32Sint,
        s::U64 | s::S64 | s::SD64 => TextureFormat::R32G32Uint,
        s::F32_FTZ_RN => TextureFormat::R32Float,
        s::F16X2_FTZ_RN => TextureFormat::R16G16Float,
        _ => TextureFormat::R32Uint,
    }
}

fn atomic_op_flags(op: i32) -> TextureFlags {
    use suatom_op as o;
    match op {
        o::MIN => TextureFlags::Minimum,
        o::MAX => TextureFlags::Maximum,
        o::INC => TextureFlags::Increment,
        o::DEC => TextureFlags::Decrement,
        o::AND => TextureFlags::BitwiseAnd,
        o::OR => TextureFlags::BitwiseOr,
        o::XOR => TextureFlags::BitwiseXor,
        o::EXCH => TextureFlags::Swap,
        _ => TextureFlags::Add,
    }
}

fn components(size: i32) -> i32 {
    match size {
        su_size::B64 => 2,
        su_size::B128 | su_size::UB128 => 4,
        _ => 1,
    }
}

fn size_format(size: i32) -> TextureFormat {
    use su_size as s;
    match size {
        s::U8 => TextureFormat::R8Uint,
        s::S8 => TextureFormat::R8Sint,
        s::U16 => TextureFormat::R16Uint,
        s::S16 => TextureFormat::R16Sint,
        s::B64 => TextureFormat::R32G32Uint,
        s::B128 | s::UB128 => TextureFormat::R32G32B32A32Uint,
        _ => TextureFormat::R32Uint,
    }
}

/// The local functions `Ra()` / `Rb()`: the next register of a run, copied; zero past RZ (RZ itself is a copied zero).
fn next_register(context: &mut EmitterContext, reg: &mut i32) -> OperandId {
    if *reg > RZ {
        return context.constant(0);
    }
    let value = context.register(*reg, RegisterType::Gpr);
    *reg += 1;
    context.copy(value)
}

/// The handle (when bindless), the coordinates and the array index; `kind` gets the 1D-as-2D change.
fn surface_sources(
    context: &mut EmitterContext,
    kind: &mut SamplerType,
    bindless: bool,
    src_a: &mut i32,
    src_c: i32,
) -> Result<Vec<OperandId>> {
    let mut sources = Vec::new();
    if bindless {
        let handle = context.register(src_c, RegisterType::Gpr);
        sources.push(context.copy(handle));
    }
    for _ in 0..kind.dimensions()? {
        sources.push(next_register(context, src_a));
    }
    // Sample1DAs2D.
    if (*kind & SamplerType::Mask) == SamplerType::Texture1D {
        sources.push(context.constant(0));
        let array = kind.has_flag(SamplerType::Array);
        *kind = SamplerType::Texture2D;
        if array {
            *kind |= SamplerType::Array;
        }
    }
    if kind.has_flag(SamplerType::Array) {
        sources.push(next_register(context, src_a));
    }
    Ok(sources)
}

#[allow(clippy::too_many_arguments)]
pub fn emit_suatom(
    context: &mut EmitterContext,
    dim: i32,
    op: i32,
    size: i32,
    at: SurfaceHandle,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
    dest: i32,
) -> Result<()> {
    let metal = context
        .tc
        .flags
        .has_flag(TranslationFlags::MetalImageAtomics);
    let wide = metal && size == suatom_size::U64;
    if wide
        && (dest != RZ
            || !(op == suatom_op::MAX || op == suatom_op::MIN)
            || at.bindless
            || (dim != su_dim::D2 && dim != su_dim::D2_ARRAY && dim != su_dim::D3))
    {
        fail!(
            "Metal 64-bit image atomics: only a 2D / 2D-array / 3D U64 max or min with no result."
        );
    }
    if metal
        && !wide
        && !matches!(
            size,
            suatom_size::U32 | suatom_size::S32 | suatom_size::SD32
        )
    {
        fail!("Metal image atomics require a 32-bit integer source size.");
    }

    let mut kind = convert_sampler_type(dim);
    if kind == SamplerType::None {
        context
            .tc
            .accessor
            .log("Invalid image atomic sampler type.");
        return Ok(());
    }

    let dest_reg = context.register(dest, RegisterType::Gpr);
    let mut sources = surface_sources(context, &mut kind, at.bindless, &mut src_a, src_c)?;

    let format = if size == suatom_size::SD32 || size == suatom_size::SD64 {
        if at.bindless {
            TextureFormat::Unknown
        } else {
            get_texture_format_atomic(context, at.handle, metal)?
        }
    } else {
        suatom_format(size)
    };

    sources.push(next_register(context, &mut src_b));
    if wide {
        sources.push(next_register(context, &mut src_b)); // the high word
    }

    let mut flags = atomic_op_flags(op);
    if metal {
        flags |= TextureFlags::AtomicMetal;
    }
    if dest == RZ {
        flags |= TextureFlags::AtomicDiscardResult;
    }
    if at.bindless {
        flags |= TextureFlags::Bindless;
    }

    let binding =
        binding_unless_bindless(context, Instruction::ImageAtomic, kind, format, flags, at)?;
    let res = context.image_atomic(kind, format, flags, binding, &sources);
    context.copy_to(dest_reg, res);
    Ok(())
}

/// The destination registers of an image load, stopping at RZ.
fn load_dests(context: &mut EmitterContext, first: i32, count: i32) -> Vec<Option<OperandId>> {
    (0..count)
        .take_while(|i| first + i < RZ)
        .map(|i| Some(context.register(first + i, RegisterType::Gpr)))
        .collect()
}

/// `mask`: the components of a formatted load (`use_components`), else `size` says how many words.
#[allow(clippy::too_many_arguments)]
pub fn emit_suld(
    context: &mut EmitterContext,
    dim: i32,
    size: i32,
    at: SurfaceHandle,
    mask: i32,
    mut src_a: i32,
    src_b: i32,
    src_c: i32,
    use_components: bool,
) -> Result<()> {
    if src_b == RZ {
        return Ok(());
    }
    let mut kind = convert_sampler_type(dim);
    if kind == SamplerType::None {
        context.tc.accessor.log("Invalid image store sampler type.");
        return Ok(());
    }

    let sources = surface_sources(context, &mut kind, at.bindless, &mut src_a, src_c)?;
    let flags = if at.bindless {
        TextureFlags::Bindless
    } else {
        TextureFlags::None
    };

    if use_components {
        let dests = load_dests(context, src_b, mask.count_ones() as i32);
        let format = if at.bindless {
            TextureFormat::Unknown
        } else {
            get_texture_format(context, at.handle)
        };
        let binding =
            binding_unless_bindless(context, Instruction::ImageLoad, kind, format, flags, at)?;
        context.image_load(kind, format, flags, binding, mask, &dests, &sources);
    } else {
        let count = components(size);
        let comp_mask = (1 << count) - 1;
        let dests = load_dests(context, src_b, count);
        let format = size_format(size);
        let binding =
            binding_unless_bindless(context, Instruction::ImageLoad, kind, format, flags, at)?;
        context.image_load(kind, format, flags, binding, comp_mask, &dests, &sources);

        // src_b is not RZ, so there is a first destination; the C# reads and writes that one operand.
        let Some(&Some(first)) = dests.first() else {
            return Ok(());
        };
        let value = match size {
            su_size::U8 => zero_extend_to_32(context, first, 8),
            su_size::U16 => zero_extend_to_32(context, first, 16),
            su_size::S8 => sign_extend_to_32(context, first, 8),
            su_size::S16 => sign_extend_to_32(context, first, 16),
            _ => return Ok(()),
        };
        context.copy_to(first, value);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn emit_sured(
    context: &mut EmitterContext,
    dim: i32,
    op: i32,
    size: i32,
    at: SurfaceHandle,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
) -> Result<()> {
    let metal = context
        .tc
        .flags
        .has_flag(TranslationFlags::MetalImageAtomics);
    if metal
        && !matches!(
            size,
            suatom_size::U32 | suatom_size::S32 | suatom_size::SD32
        )
    {
        fail!("Metal image atomics require a 32-bit integer source size.");
    }

    let mut kind = convert_sampler_type(dim);
    if kind == SamplerType::None {
        context
            .tc
            .accessor
            .log("Invalid image reduction sampler type.");
        return Ok(());
    }

    let mut sources = surface_sources(context, &mut kind, at.bindless, &mut src_a, src_c)?;

    let format = if size == suatom_size::SD32 || size == suatom_size::SD64 {
        if at.bindless {
            TextureFormat::Unknown
        } else {
            get_texture_format_atomic(context, at.handle, metal)?
        }
    } else {
        suatom_format(size)
    };

    sources.push(next_register(context, &mut src_b));

    let mut flags = atomic_op_flags(op) | TextureFlags::AtomicDiscardResult;
    if metal {
        flags |= TextureFlags::AtomicMetal;
    }
    if at.bindless {
        flags |= TextureFlags::Bindless;
    }

    let binding =
        binding_unless_bindless(context, Instruction::ImageAtomic, kind, format, flags, at)?;
    context.image_atomic(kind, format, flags, binding, &sources);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn emit_sust(
    context: &mut EmitterContext,
    dim: i32,
    size: i32,
    at: SurfaceHandle,
    mask: i32,
    mut src_a: i32,
    mut src_b: i32,
    src_c: i32,
    use_components: bool,
) -> Result<()> {
    let mut kind = convert_sampler_type(dim);
    if kind == SamplerType::None {
        context.tc.accessor.log("Invalid image store sampler type.");
        return Ok(());
    }

    let mut sources = surface_sources(context, &mut kind, at.bindless, &mut src_a, src_c)?;
    let mut format = TextureFormat::Unknown;

    if use_components {
        for _ in 0..mask.count_ones() {
            sources.push(next_register(context, &mut src_b));
        }
        if !at.bindless {
            format = get_texture_format(context, at.handle);
        }
    } else {
        for _ in 0..components(size) {
            sources.push(next_register(context, &mut src_b));
        }
        format = size_format(size);
    }

    let flags = if at.bindless {
        TextureFlags::Bindless
    } else {
        TextureFlags::None
    };
    let binding =
        binding_unless_bindless(context, Instruction::ImageStore, kind, format, flags, at)?;
    context.image_store(kind, format, flags, binding, &sources);
    Ok(())
}

/// `ASurfaceHandle`'s answer for a handle in a register: `(0, TextureOperation.DefaultCbufSlot, true)`.
pub const BINDLESS: SurfaceHandle = SurfaceHandle {
    handle: 0,
    cbuf_slot: -1,
    bindless: true,
};
