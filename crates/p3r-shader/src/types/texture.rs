//! Sampler types, formats, texture flags, handles and the descriptors of the resources.

use super::macros::{net_enum, net_flags};
use super::{AggregateType, BufferUsageFlags};
use crate::error::{Result, fail};

net_flags!(SamplerType: u32 {
    None = 0,
    Texture1D = 1,
    TextureBuffer = 2,
    Texture2D = 3,
    Texture3D = 4,
    TextureCube = 5,
    Mask = 0xff,
    Array = 1 << 8,
    Multisample = 1 << 9,
    Shadow = 1 << 10,
});

impl SamplerType {
    pub fn dimensions(self) -> Result<i32> {
        match self & Self::Mask {
            Self::Texture1D | Self::TextureBuffer => Ok(1),
            Self::Texture2D => Ok(2),
            Self::Texture3D | Self::TextureCube => Ok(3),
            _ => fail!("Invalid sampler type {}.", self.0),
        }
    }

    pub fn short_type_name(self) -> Result<String> {
        let mut name = match self & Self::Mask {
            Self::Texture1D => "1d",
            Self::TextureBuffer => "b",
            Self::Texture2D => "2d",
            Self::Texture3D => "3d",
            Self::TextureCube => "cube",
            _ => fail!("Invalid sampler type {}.", self.0),
        }
        .to_string();
        for (flag, suffix) in [
            (Self::Multisample, "ms"),
            (Self::Array, "a"),
            (Self::Shadow, "s"),
        ] {
            if self.intersects(flag) {
                name.push_str(suffix);
            }
        }
        Ok(name)
    }
}

net_enum!(TextureFormat: u8 {
    Unknown, R8Unorm, R8Snorm, R8Uint, R8Sint, R16Float, R16Unorm, R16Snorm, R16Uint, R16Sint, R32Float, R32Uint,
    R32Sint, R8G8Unorm, R8G8Snorm, R8G8Uint, R8G8Sint, R16G16Float, R16G16Unorm, R16G16Snorm, R16G16Uint,
    R16G16Sint, R32G32Float, R32G32Uint, R32G32Sint, R8G8B8A8Unorm, R8G8B8A8Snorm, R8G8B8A8Uint, R8G8B8A8Sint,
    R16G16B16A16Float, R16G16B16A16Unorm, R16G16B16A16Snorm, R16G16B16A16Uint, R16G16B16A16Sint,
    R32G32B32A32Float, R32G32B32A32Uint, R32G32B32A32Sint, R10G10B10A2Unorm, R10G10B10A2Uint, R11G11B10Float,
});

impl TextureFormat {
    pub fn to_glsl_format(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::R8Unorm => "r8",
            Self::R8Snorm => "r8_snorm",
            Self::R8Uint => "r8ui",
            Self::R8Sint => "r8i",
            Self::R16Float => "r16f",
            Self::R16Unorm => "r16",
            Self::R16Snorm => "r16_snorm",
            Self::R16Uint => "r16ui",
            Self::R16Sint => "r16i",
            Self::R32Float => "r32f",
            Self::R32Uint => "r32ui",
            Self::R32Sint => "r32i",
            Self::R8G8Unorm => "rg8",
            Self::R8G8Snorm => "rg8_snorm",
            Self::R8G8Uint => "rg8ui",
            Self::R8G8Sint => "rg8i",
            Self::R16G16Float => "rg16f",
            Self::R16G16Unorm => "rg16",
            Self::R16G16Snorm => "rg16_snorm",
            Self::R16G16Uint => "rg16ui",
            Self::R16G16Sint => "rg16i",
            Self::R32G32Float => "rg32f",
            Self::R32G32Uint => "rg32ui",
            Self::R32G32Sint => "rg32i",
            Self::R8G8B8A8Unorm => "rgba8",
            Self::R8G8B8A8Snorm => "rgba8_snorm",
            Self::R8G8B8A8Uint => "rgba8ui",
            Self::R8G8B8A8Sint => "rgba8i",
            Self::R16G16B16A16Float => "rgba16f",
            Self::R16G16B16A16Unorm => "rgba16",
            Self::R16G16B16A16Snorm => "rgba16_snorm",
            Self::R16G16B16A16Uint => "rgba16ui",
            Self::R16G16B16A16Sint => "rgba16i",
            Self::R32G32B32A32Float => "rgba32f",
            Self::R32G32B32A32Uint => "rgba32ui",
            Self::R32G32B32A32Sint => "rgba32i",
            Self::R10G10B10A2Unorm => "rgb10_a2",
            Self::R10G10B10A2Uint => "rgb10_a2ui",
            Self::R11G11B10Float => "r11f_g11f_b10f",
        }
    }

    pub fn component_type(self) -> AggregateType {
        match self {
            Self::R8Uint
            | Self::R16Uint
            | Self::R32Uint
            | Self::R8G8Uint
            | Self::R16G16Uint
            | Self::R32G32Uint
            | Self::R8G8B8A8Uint
            | Self::R16G16B16A16Uint
            | Self::R32G32B32A32Uint
            | Self::R10G10B10A2Uint => AggregateType::U32,
            Self::R8Sint
            | Self::R16Sint
            | Self::R32Sint
            | Self::R8G8Sint
            | Self::R16G16Sint
            | Self::R32G32Sint
            | Self::R8G8B8A8Sint
            | Self::R16G16B16A16Sint
            | Self::R32G32B32A32Sint => AggregateType::S32,
            _ => AggregateType::FP32,
        }
    }
}

net_flags!(TextureFlags: u32 {
    None = 0,
    Bindless = 1 << 0,
    Gather = 1 << 1,
    Derivatives = 1 << 2,
    IntCoords = 1 << 3,
    LodBias = 1 << 4,
    LodLevel = 1 << 5,
    Offset = 1 << 6,
    Offsets = 1 << 7,
    Coherent = 1 << 8,
    AtomicBoundsMask = 3 << 20,
    AtomicDiscardResult = 1 << 22,
    AtomicMetal = 1 << 23,
    AtomicPredicateResult = 1 << 24,
    AtomicMask = 15 << 16,
    Add = 0 << 16,
    Minimum = 1 << 16,
    Maximum = 2 << 16,
    Increment = 3 << 16,
    Decrement = 4 << 16,
    BitwiseAnd = 5 << 16,
    BitwiseOr = 6 << 16,
    BitwiseXor = 7 << 16,
    Swap = 8 << 16,
    CAS = 9 << 16,
});

net_flags!(TextureUsageFlags: u32 {
    None = 0,
    ResScaleUnsupported = 1 << 0,
    NeedsScaleValue = 1 << 1,
    ImageStore = 1 << 2,
    ImageCoherent = 1 << 3,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SetBindingPair {
    pub set_index: i32,
    pub binding: i32,
}

impl SetBindingPair {
    pub fn new(set_index: i32, binding: i32) -> Self {
        Self { set_index, binding }
    }
}

net_enum!(TextureHandleType: u8 {
    CombinedSampler = 0, SeparateSamplerHandle = 1, SeparateSamplerId = 2, SeparateConstantSamplerHandle = 3,
    Direct = 4, CombinedSamplerRecords = 5,
});

/// The static class `TextureHandle`.
pub mod texture_handle {
    use super::TextureHandleType;

    pub fn pack_slots(cbuf_slot0: i32, cbuf_slot1: i32) -> i32 {
        cbuf_slot0 | ((cbuf_slot1.wrapping_add(1)) << 16)
    }

    pub fn unpack_slots(slots: i32, default_texture_buffer_index: i32) -> (i32, i32) {
        if slots < 0 {
            return (default_texture_buffer_index, default_texture_buffer_index);
        }
        let high = (slots as u32) >> 16;
        let texture = i32::from(slots as u16);
        let sampler = if high != 0 { high as i32 - 1 } else { texture };
        (texture, sampler)
    }

    pub fn pack_offsets(cbuf_offset0: i32, cbuf_offset1: i32, kind: TextureHandleType) -> i32 {
        cbuf_offset0 | (cbuf_offset1 << 14) | (kind.value() << 28)
    }

    /// The C#'s type is any number 0 to 15; `None` for one without a member.
    pub fn unpack_offsets(handle: i32) -> (i32, i32, Option<TextureHandleType>) {
        (
            handle & 0x3fff,
            (handle >> 14) & 0x3fff,
            TextureHandleType::from_value(((handle as u32) >> 28) as i32),
        )
    }

    pub fn unpack_texture_id(packed: i32) -> i32 {
        packed & 0xfffff
    }

    pub fn unpack_sampler_id(packed: i32) -> i32 {
        (packed >> 20) & 0xfff
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureDescriptor {
    pub set: i32,
    pub binding: i32,
    pub kind: SamplerType,
    pub format: TextureFormat,
    pub cbuf_slot: i32,
    pub handle_index: i32,
    pub array_length: i32,
    pub separate: bool,
    pub flags: TextureUsageFlags,
    /// -1: none.
    pub buffer_bias: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDescriptor {
    pub set: i32,
    pub binding: i32,
    pub slot: u8,
    pub sb_cb_slot: u8,
    pub sb_cb_offset: u16,
    pub flags: BufferUsageFlags,
    pub fixed_size: i32,
}

impl BufferDescriptor {
    /// The constant buffer form.
    pub fn new(set: i32, binding: i32, slot: i32, fixed_size: i32) -> Self {
        Self {
            set,
            binding,
            slot: slot as u8,
            sb_cb_slot: 0,
            sb_cb_offset: 0,
            flags: BufferUsageFlags::None,
            fixed_size,
        }
    }

    /// The storage buffer form.
    pub fn storage(
        set: i32,
        binding: i32,
        slot: i32,
        sb_cb_slot: i32,
        sb_cb_offset: i32,
        flags: BufferUsageFlags,
    ) -> Self {
        Self {
            set,
            binding,
            slot: slot as u8,
            sb_cb_slot: sb_cb_slot as u8,
            sb_cb_offset: sb_cb_offset as u16,
            flags,
            fixed_size: 0,
        }
    }
}
