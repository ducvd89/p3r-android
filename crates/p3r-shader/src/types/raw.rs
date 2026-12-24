//! What the header, the accessor and the notes need of the shared types beside the C#'s names and numbers.

use super::*;

impl SamplerType {
    /// `Enum.ToString` of the [Flags] enum, which the translator's notes hold.
    pub fn to_csharp_string(self) -> String {
        const NAMES: [(u32, &str); 10] = [
            (0, "None"),
            (1, "Texture1D"),
            (2, "TextureBuffer"),
            (3, "Texture2D"),
            (4, "Texture3D"),
            (5, "TextureCube"),
            (0xff, "Mask"),
            (1 << 8, "Array"),
            (1 << 9, "Multisample"),
            (1 << 10, "Shadow"),
        ];
        if let Some((_, name)) = NAMES.iter().find(|(v, _)| *v == self.0) {
            return name.to_string();
        }
        let mut rest = self.0;
        let mut found = Vec::new();
        for &(value, name) in NAMES.iter().rev() {
            if value != 0 && rest & value == value {
                rest -= value;
                found.push(name);
            }
        }
        if rest != 0 {
            return self.0.to_string();
        }
        found.reverse();
        found.join(", ")
    }
}

impl ShaderStage {
    /// The stage a header or a job names by number.
    pub fn from_raw(value: u32) -> Option<Self> {
        use ShaderStage::*;
        [
            Compute,
            Vertex,
            TessellationControl,
            TessellationEvaluation,
            Geometry,
            Fragment,
        ]
        .get(value as usize)
        .copied()
    }
}

/// Not an enum: a header holds any four bits here (a vertex shader's hold 0).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub struct OutputTopology(pub u8);

#[allow(non_upper_case_globals)]
impl OutputTopology {
    pub const PointList: Self = Self(1);
    pub const LineStrip: Self = Self(6);
    pub const TriangleStrip: Self = Self(7);

    pub fn to_csharp_string(self) -> String {
        match self {
            Self::PointList => "PointList".into(),
            Self::LineStrip => "LineStrip".into(),
            Self::TriangleStrip => "TriangleStrip".into(),
            Self(other) => other.to_string(),
        }
    }
}

/// `TextureHandle.UnpackOffsets`: two word offsets and the raw `TextureHandleType`.
pub fn unpack_offsets(handle: i32) -> (i32, i32, u32) {
    (
        handle & 0x3fff,
        (handle >> 14) & 0x3fff,
        handle as u32 >> 28,
    )
}

/// The C#'s `default(T)`: the member numbered 0.
macro_rules! first_is_default {
    ($($name:ident :: $member:ident),+ $(,)?) => {
        $(impl Default for $name {
            fn default() -> Self {
                Self::$member
            }
        })+
    };
}

first_is_default!(ShaderStage::Compute, InputTopology::Points, TessPatchType::Isolines, TessSpacing::EqualSpacing, AlphaTestOp::Unset);
