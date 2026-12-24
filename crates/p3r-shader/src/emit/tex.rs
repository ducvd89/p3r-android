//! Textures, surfaces and the barrier: the texture part of `InstEmitAmpereMem.cs`. (Row T12.)

use super::common::*;
use super::context::{C, EmitterContext, F};
use super::surface::{
    BINDLESS, SurfaceHandle, emit_suatom, emit_suld, emit_sured, emit_sust, suatom_size,
    surface_binding,
};
use crate::decode::AmpereOp;
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{
    Instruction, RegisterType, SamplerType, SetBindingPair, TextureFlags, TextureFormat,
    register_consts,
};

const RZ: i32 = register_consts::REGISTER_ZERO_INDEX;
/// `TextureOperation.DefaultCbufSlot`.
const DEFAULT_CBUF_SLOT: i32 = -1;
/// A plain 1D fetch reads 2D rows of 1 << 14 texels.
const FETCH_1D_WIDTH_BITS: i32 = 14;

/// The constant buffer word that holds the texture handle (40..59: word offset 0..14, bank 14..19). NVN keeps the handle table in
/// c[2]; a handle in another bank is passed with its bank.
fn a_tex_handle(context: &EmitterContext, x: AmpereOp) -> Result<(i32, i32)> {
    let (bank, offset) = a_map_c0(context, x.bits(54, 59), x.bits(40, 54) * 4)?;
    let slot = if bank == 2 { DEFAULT_CBUF_SLOT } else { bank };
    Ok((offset >> 2, slot))
}

/// A surface instruction's handle; the register forms hold it in the register at 64..72.
fn a_surface_handle(context: &EmitterContext, x: AmpereOp) -> Result<SurfaceHandle> {
    if matches!(
        x.opcode(),
        0x394 | 0x396 | 0x3a0 | 0x998 | 0x99a | 0x99c | 0x99e
    ) {
        return Ok(BINDLESS);
    }
    let (handle, cbuf_slot) = a_tex_handle(context, x)?;
    Ok(SurfaceHandle {
        handle,
        cbuf_slot,
        bindless: false,
    })
}

/// SULD Rd, [Ra] and SUST [Ra], Rb: the dimension at 61..64.
pub fn a_surface(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let at = a_surface_handle(context, x)?;
    let formatted = matches!(x.opcode(), 0xb97 | 0xb9b | 0x998 | 0x99c);
    let dim = x.bits(61, 64);
    let size = if formatted { 0 } else { x.bits(73, 76) };
    let mask = if formatted { x.bits(72, 76) } else { 0 };

    if matches!(x.opcode(), 0xb97 | 0xb99 | 0x998 | 0x99a) {
        emit_suld(
            context,
            dim,
            size,
            at,
            mask,
            x.ra(),
            x.rd(),
            x.rc(),
            formatted,
        )
    } else {
        emit_sust(
            context,
            dim,
            size,
            at,
            mask,
            x.ra(),
            x.rb(),
            x.rc(),
            formatted,
        )
    }
}

/// SURED [Ra], Rb: an image reduction, laid out as SUATOM with no result.
pub fn a_sured(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let size = x.bits(73, 76); // 0 U32, 2 U64
    let handle_reg = if x.opcode() == 0x3a0 { 0xff } else { 0 };

    let form = x.bits(64, 96);
    if (form & !(0xf << 23) & !(0x7 << 9) & !handle_reg) != 0x0010_e000
        || x.bits(59, 61) != 0
        || (size != 0 && size != suatom_size::U64)
    {
        fail!("{}", a_fail(context, format_args!("SURED form {form:08x}")));
    }

    let at = a_surface_handle(context, x)?;
    let (dim, op) = (x.bits(61, 64), x.bits(87, 91));

    // U64: a 64-bit max / min with no result, the value in the pair Rb, Rb + 1.
    if size == suatom_size::U64 {
        return emit_suatom(
            context,
            dim,
            op,
            suatom_size::U64,
            at,
            x.ra(),
            x.rb(),
            x.rc(),
            RZ,
        );
    }
    emit_sured(
        context,
        dim,
        op,
        suatom_size::U32,
        at,
        x.ra(),
        x.rb(),
        x.rc(),
    )
}

/// SUATOM Rd, [Ra], Rb: operation 87..91, size 73..76.
pub fn a_suatom(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let at = a_surface_handle(context, x)?;
    if x.bits(81, 84) != 7 {
        return Err(a_fail(context, "SUATOM with a predicate result"));
    }
    emit_suatom(
        context,
        x.bits(61, 64),
        x.bits(87, 91),
        x.bits(73, 76),
        at,
        x.ra(),
        x.rb(),
        x.rc(),
        x.rd(),
    )
}

/// BAR.SYNC: the workgroup barrier.
pub fn a_bar(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let mode = x.bits(77, 80);
    if mode != 0 && mode != 4 {
        return Err(a_fail(context, format_args!("BAR mode {mode}")));
    }
    context.barrier();
    Ok(())
}

/// Texture dimension (61..64) as the sampler type: the C#'s `ATexDim` and `ConvertSamplerType`.
fn a_tex_type(context: &EmitterContext, dim: i32) -> Result<SamplerType> {
    Ok(match dim {
        0 => SamplerType::Texture1D,
        4 => SamplerType::Texture1D | SamplerType::Array,
        1 => SamplerType::Texture2D,
        5 => SamplerType::Texture2D | SamplerType::Array,
        2 => SamplerType::Texture3D,
        3 => SamplerType::TextureCube,
        7 => SamplerType::TextureCube | SamplerType::Array,
        _ => {
            return Err(a_fail(context, format_args!("texture dimension {dim}")));
        }
    })
}

fn is_1d(kind: SamplerType) -> bool {
    (kind & SamplerType::Mask) == SamplerType::Texture1D
}

fn as_2d(kind: SamplerType) -> SamplerType {
    if kind.has_flag(SamplerType::Array) {
        SamplerType::Texture2D | SamplerType::Array
    } else {
        SamplerType::Texture2D
    }
}

/// `n` registers from `first`, copied; zero for RZ and past it.
fn take_registers(context: &mut EmitterContext, seq: &mut Vec<OperandId>, first: i32, n: i32) {
    for k in 0..n {
        let value = if first + k >= RZ {
            context.constant(0)
        } else {
            let register = context.register(first + k, RegisterType::Gpr);
            context.copy(register)
        };
        seq.push(value);
    }
}

/// The two source blocks of a texture instruction from Ra and Rb (n0 and n1 registers). With .SCR (60) the whole sequence was
/// spread over the two registers instead (4 -> 2 + 2, 3 -> 2 + 1, 2 -> 1 + 1).
fn a_tex_blocks(
    context: &mut EmitterContext,
    x: AmpereOp,
    n0: i32,
    n1: i32,
) -> Result<(Vec<OperandId>, Vec<OperandId>)> {
    let mut seq = Vec::new();
    if x.bit(60) {
        let total = n0 + n1;
        if total > 4 {
            return Err(a_fail(context, "texture .SCR with more than four sources"));
        }
        let k0 = if total >= 3 { 2 } else { 1 };
        take_registers(context, &mut seq, x.ra(), k0.min(total));
        take_registers(context, &mut seq, x.rb(), total - k0.min(total));
    } else {
        take_registers(context, &mut seq, x.ra(), n0);
        take_registers(context, &mut seq, x.rb(), n1);
    }
    let b = seq.split_off((n0.max(0) as usize).min(seq.len()));
    Ok((seq, b))
}

fn write_register(context: &mut EmitterContext, register: i32, value: OperandId) {
    if register < RZ {
        let dest = context.register(register, RegisterType::Gpr);
        context.copy_to(dest, value);
    }
}

/// The results (mask 72..76) to their registers: in order to Rd, Rd + 1, ...; with a second destination (64..72) the first two to
/// Rd and the others to it. .F16 (79): two results a register, packed as halves.
fn a_tex_results(context: &mut EmitterContext, x: AmpereOp, results: &[OperandId], f16: bool) {
    let (d0, d1) = (x.rd(), x.rc());
    let split = d1 != RZ;
    if d0 == RZ {
        return;
    }

    if f16 {
        for (pair, values) in (0..).zip(results.chunks(2)) {
            let lo = values[0];
            let hi = match values.get(1) {
                Some(&hi) => hi,
                None => context.const_f(0.0),
            };
            let packed = context.pack_half_2x16(lo, hi);
            let register = if pair == 0 {
                d0
            } else if split {
                d1
            } else {
                d0 + 1
            };
            write_register(context, register, packed);
        }
        return;
    }

    for (i, &value) in (0..).zip(results) {
        let register = if !split || i < 2 { d0 + i } else { d1 + i - 2 };
        write_register(context, register, value);
    }
}

/// The next source of block B; the C#'s index exception is an error.
fn next_source(
    context: &EmitterContext,
    block: &[OperandId],
    index: &mut usize,
) -> Result<OperandId> {
    let Some(&value) = block.get(*index) else {
        return Err(a_fail(context, "texture source past its block"));
    };
    *index += 1;
    Ok(value)
}

/// What `ATex` reads from the instruction's bits by opcode.
#[derive(Default)]
struct TexOp {
    lod: i32,
    offset: bool,
    depth: bool,
    ms: bool,
    /// TLD4's offset per texel.
    ptp: bool,
    n1: i32,
    flags: TextureFlags,
}

fn a_tex_op(context: &EmitterContext, x: AmpereOp, opcode: u16) -> Result<TexOp> {
    let mut t = TexOp::default();
    match opcode {
        // TEX: lod 87..90 (0 auto, 1 zero, 2 bias, 3 level), AOFFI 76, depth reference 78.
        0xb60 => {
            t.lod = x.bits(87, 90);
            t.offset = x.bit(76);
            t.depth = x.bit(78);
            if t.lod > 3 {
                return Err(a_fail(context, format_args!("TEX lod mode {}", t.lod)));
            }
            t.n1 = i32::from(t.lod >= 2) + i32::from(t.offset) + i32::from(t.depth);
        }
        // TLD: lod 87..90 (1 zero, 3 level), AOFFI 76, multisample 78.
        0xb66 => {
            t.lod = x.bits(87, 90);
            t.offset = x.bit(76);
            t.ms = x.bit(78);
            if t.lod != 1 && t.lod != 3 {
                return Err(a_fail(context, format_args!("TLD lod mode {}", t.lod)));
            }
            t.flags |= TextureFlags::IntCoords;
            t.n1 = i32::from(t.lod == 3) + i32::from(t.offset) + i32::from(t.ms);
        }
        // TLD4: offset mode 76..78 (1 AOFFI, 2 per texel), depth reference 78, component 87..89.
        0xb63 => {
            let off_mode = x.bits(76, 78);
            t.depth = x.bit(78);
            if off_mode == 3 {
                return Err(a_fail(context, "TLD4 offset mode 3"));
            }
            t.offset = off_mode != 0;
            t.ptp = off_mode == 2;
            t.flags |= TextureFlags::Gather;
            t.n1 = (if off_mode == 2 { 2 } else { off_mode }) + i32::from(t.depth);
        }
        // TXD: AOFFI 76.
        0xb6c => {
            t.offset = x.bit(76);
            t.flags |= TextureFlags::Derivatives;
        }
        _ => {}
    }
    Ok(t)
}

/// TEX, TLD, TLD4, TMML, TXD. Source blocks: A = array index, coordinates (TXD: coordinates, then the array index with the offsets
/// in its high half); B = LOD / bias, offset, depth reference, sample (TXD: the derivatives, x and y interleaved). The results are
/// read into locals, then written in Ampere's layout.
pub fn a_tex(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let mut opcode = x.opcode();

    // The handle in a register: at 40..46 a uniform one, else the first of the second block (0x36d: of the first).
    let mut bound_handle = None;
    let handle_in_b = matches!(opcode, 0x361 | 0x364 | 0x367 | 0x36a);
    let handle_in_a = opcode == 0x36d;
    let in_uniform = matches!(opcode, 0xf60 | 0xf63 | 0xf66 | 0xf6c | 0xf69);
    let bindless = handle_in_b || handle_in_a || in_uniform;

    if in_uniform {
        let ur = x.bits(40, 46);
        bound_handle = Some(if ur == register_consts::UNIFORM_ZERO_INDEX {
            context.constant(0)
        } else {
            let register = context.register(ur, RegisterType::Uniform);
            context.copy(register)
        });
    }

    if bindless {
        opcode = match opcode {
            0xf63 | 0xf66 | 0xf6c | 0xf69 => opcode - 0x400,
            0x364 | 0x367 | 0x36a | 0x36d => opcode + 0x7ff,
            _ => 0xb60,
        };
    }

    let mut kind = a_tex_type(context, x.bits(61, 64))?;
    let is_array = kind.has_flag(SamplerType::Array);
    let coords = kind.dimensions()?;
    let mask = x.bits(72, 76);
    let f16 = x.bit(79) && opcode != 0xb6c;

    if x.bits(81, 84) != register_consts::PREDICATE_TRUE_INDEX && opcode != 0xb69 {
        return Err(a_fail(context, "texture residency predicate"));
    }

    let t = a_tex_op(context, x, opcode)?;
    let mut flags = t.flags;

    let (handle, cbuf_slot) = if bindless {
        (0, DEFAULT_CBUF_SLOT)
    } else {
        a_tex_handle(context, x)?
    };
    let mut sources = Vec::new();
    let mut is_1d_to_2d = false;

    if bindless {
        flags |= TextureFlags::Bindless;
    }

    if opcode == 0xb6c {
        let n0 = coords + i32::from(is_array || t.offset);
        let (mut a, b) = a_tex_blocks(context, x, n0 + i32::from(handle_in_a), 2 * coords)?;

        if handle_in_a {
            bound_handle = Some(a.remove(0));
        }
        if bindless {
            sources.extend(bound_handle);
        }
        let coords = coords as usize;
        sources.extend_from_slice(&a[..coords]);

        if is_1d(kind) {
            sources.push(context.const_f(0.0));
            kind = as_2d(kind);
            is_1d_to_2d = true;
        }

        if is_array {
            let array_index = context.bitwise_and(a[coords], C(0xffff));
            sources.push(array_index);
        }

        sources.extend(b);

        if is_1d_to_2d {
            sources.push(context.const_f(0.0));
            sources.push(context.const_f(0.0));
        }

        if t.offset {
            for i in 0..coords as i32 {
                let value = context.bitfield_extract_s32(a[coords], C(16 + i * 4), C(4));
                sources.push(value);
            }
            if is_1d_to_2d {
                sources.push(context.constant(0));
            }
            flags |= TextureFlags::Offset;
        }
    } else {
        let n0 = coords + i32::from(is_array);
        let (a, b) = a_tex_blocks(context, x, n0, t.n1 + i32::from(handle_in_b))?;
        let (mut ia, mut ib) = (0, 0);

        if handle_in_b {
            bound_handle = Some(next_source(context, &b, &mut ib)?);
        }
        if bindless {
            sources.extend(bound_handle);
        }

        let array_index = if is_array {
            Some(next_source(context, &a, &mut ia)?)
        } else {
            None
        };

        for _ in 0..coords {
            sources.push(next_source(context, &a, &mut ia)?);
        }

        // The descriptor decides between a 1D texture and a texture buffer; a plain fetch reads 2D at (x & 0x3FFF, x >> 14).
        if is_1d(kind) {
            let plain_fetch = opcode == 0xb66 && !is_array && t.lod == 1 && !t.offset && !t.ms;

            if !plain_fetch
                || context.tc.accessor.query_sampler_type(handle, -1) != SamplerType::TextureBuffer
            {
                if plain_fetch {
                    let Some(last) = sources.pop() else {
                        return Err(a_fail(context, "a fetch with no coordinate"));
                    };
                    let low = context.bitwise_and(last, C((1 << FETCH_1D_WIDTH_BITS) - 1));
                    sources.push(low);
                    let high = context.shift_right_u32(last, C(FETCH_1D_WIDTH_BITS));
                    sources.push(high);
                    context.tc.accessor.record_texel_fetch_1d(handle);
                } else if opcode == 0xb66 {
                    sources.push(context.constant(0));
                } else {
                    sources.push(context.const_f(0.0));
                }

                kind = as_2d(kind);
                is_1d_to_2d = true;
            }
        }

        sources.extend(array_index);

        let mut lod_value = None;
        if (opcode == 0xb60 && t.lod >= 2) || (opcode == 0xb66 && t.lod == 3) {
            lod_value = Some(next_source(context, &b, &mut ib)?);
        }

        let off0 = if t.offset {
            Some(next_source(context, &b, &mut ib)?)
        } else {
            None
        };
        let off1 = if t.ptp {
            Some(next_source(context, &b, &mut ib)?)
        } else {
            None
        };

        if t.depth {
            sources.push(next_source(context, &b, &mut ib)?);
            kind |= SamplerType::Shadow;
        }

        if (opcode == 0xb60 || opcode == 0xb66) && !t.ms && (t.lod == 1 || t.lod == 3) {
            let value = match lod_value {
                Some(value) => value,
                None if opcode == 0xb66 => context.constant(0),
                None => context.arg(F(0.0)),
            };
            sources.push(value);
            flags |= TextureFlags::LodLevel;
        }

        // The sample index goes where an explicit LOD would, before the offsets.
        if t.ms {
            sources.push(next_source(context, &b, &mut ib)?);
            kind |= SamplerType::Multisample;
        }

        match off0 {
            Some(off0) if opcode != 0xb63 => {
                for i in 0..coords {
                    let value = context.bitfield_extract_s32(off0, C(i * 4), C(4));
                    sources.push(value);
                }
                if is_1d_to_2d {
                    sources.push(context.constant(0));
                }
                flags |= TextureFlags::Offset;
            }
            Some(off0) => {
                let texels = if t.ptp { 4 } else { 1 };
                for i in 0..coords * texels {
                    let packed = if (i >> 2) & 1 == 0 { Some(off0) } else { off1 };
                    let Some(packed) = packed else {
                        return Err(a_fail(context, "gather offsets past their register"));
                    };
                    let value = context.bitfield_extract_s32(packed, C((i & 3) * 8), C(6));
                    sources.push(value);
                }
                flags |= if t.ptp {
                    TextureFlags::Offsets
                } else {
                    TextureFlags::Offset
                };
            }
            None => {}
        }

        if opcode == 0xb60 && t.lod == 2 {
            sources.extend(lod_value);
            flags |= TextureFlags::LodBias;
        }

        if opcode == 0xb63 && !t.depth {
            sources.push(context.constant(x.bits(87, 89)));
        }

        if opcode == 0xb66
            && kind == SamplerType::Texture1D
            && t.lod == 1
            && !t.offset
            && context.tc.accessor.query_sampler_type(handle, -1) == SamplerType::TextureBuffer
        {
            kind = SamplerType::TextureBuffer;
            sources.pop();
            flags = TextureFlags(flags.0 & !TextureFlags::LodLevel.0);
        }
    }

    let results: Vec<OperandId> = (0..mask.count_ones()).map(|_| context.local()).collect();

    if opcode == 0xb69 {
        a_tmml(
            context, kind, flags, handle, cbuf_slot, mask, &results, &sources,
        )?;
    } else {
        let binding = if bindless {
            SetBindingPair::new(0, 0)
        } else {
            surface_binding(
                context,
                Instruction::TextureSample,
                kind,
                TextureFormat::Unknown,
                flags,
                cbuf_slot,
                handle,
            )?
        };
        let dests: Vec<Option<OperandId>> = results.iter().copied().map(Some).collect();
        context.texture_sample(kind, flags, binding, mask, &dests, &sources);
    }

    a_tex_results(context, x, &results, f16);
    Ok(())
}

/// TMML: the LOD a sample would use, x and y in 8.8 fixed point. The binding is asked for bindless handles too.
#[allow(clippy::too_many_arguments)]
fn a_tmml(
    context: &mut EmitterContext,
    kind: SamplerType,
    flags: TextureFlags,
    handle: i32,
    cbuf_slot: i32,
    mask: i32,
    results: &[OperandId],
    sources: &[OperandId],
) -> Result<()> {
    let binding = surface_binding(
        context,
        Instruction::Lod,
        kind,
        TextureFormat::Unknown,
        flags,
        cbuf_slot,
        handle,
    )?;
    let mut r = 0;

    for comp in 0..4 {
        if mask & (1 << comp) == 0 {
            continue;
        }
        let dest = results[r];
        r += 1;
        if comp >= 2 {
            context.copy_to(dest, C(0));
            continue;
        }
        let res = context.lod(kind, flags, binding, comp ^ 1, sources);
        // Unsigned 24.8 with a negative LOD clamped to 0, as the hardware returns it.
        let clamped = context.fp_maximum(res, F(0.0), Instruction::FP32);
        let scaled = context.fp_multiply(clamped, F(256.0), Instruction::FP32);
        let value = context.fp32_convert_to_u32(scaled);
        context.copy_to(dest, value);
    }
    Ok(())
}

/// A source register of TXQ, copied; zero for RZ.
fn a_txq_source(context: &mut EmitterContext, reg: i32) -> OperandId {
    if reg >= RZ {
        return context.constant(0);
    }
    let register = context.register(reg, RegisterType::Gpr);
    context.copy(register)
}

/// TXQ Rd, Ra: query 62..64 (dimensions with Ra the LOD, texture type); results as the other texture instructions.
pub fn a_txq(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let query = x.bits(62, 64);
    let mask = x.bits(72, 76);
    // 0x370: the handle in Ra, the LOD after it; 0xf6f: the handle in a uniform register at 40..46, Ra the LOD.
    let in_uniform = x.opcode() == 0xf6f;
    let bindless = x.opcode() == 0x370 || in_uniform;
    let (handle, cbuf_slot) = if bindless {
        (0, DEFAULT_CBUF_SLOT)
    } else {
        a_tex_handle(context, x)?
    };
    let kind = if bindless {
        SamplerType::Texture2D
    } else {
        context.tc.accessor.query_sampler_type(handle, -1)
    };
    let flags = if bindless {
        TextureFlags::Bindless
    } else {
        TextureFlags::None
    };

    let results: Vec<OperandId> = (0..mask.count_ones()).map(|_| context.local()).collect();

    let sources = if in_uniform {
        let ur = x.bits(40, 46);
        let handle = if ur == register_consts::UNIFORM_ZERO_INDEX {
            context.constant(0)
        } else {
            let register = context.register(ur, RegisterType::Uniform);
            context.copy(register)
        };
        vec![handle, a_txq_source(context, x.ra())]
    } else if bindless {
        let first = a_txq_source(context, x.ra());
        vec![first, a_txq_source(context, x.ra() + 1)]
    } else {
        vec![a_txq_source(context, x.ra())]
    };

    let inst = match query {
        0 => Instruction::TextureQuerySize,
        1 => Instruction::TextureQuerySamples,
        _ => return Err(a_fail(context, format_args!("TXQ query {query}"))),
    };
    let binding = if bindless {
        SetBindingPair::new(0, 0)
    } else {
        surface_binding(
            context,
            inst,
            kind,
            TextureFormat::Unknown,
            TextureFlags::None,
            cbuf_slot,
            handle,
        )?
    };

    let mut r = 0;
    for comp in 0..4 {
        if mask & (1 << comp) == 0 {
            continue;
        }
        let value = if query == 0 {
            context.texture_query_size(kind, flags, binding, comp, &sources)
        } else if comp == 2 {
            context.texture_query_samples(kind, flags, binding, &sources)
        } else {
            context.constant(0)
        };
        context.copy_to(results[r], value);
        r += 1;
    }

    a_tex_results(context, x, &results, false);
    Ok(())
}
