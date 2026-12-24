//! `IntermediateRepresentation/Instruction.cs`: the IR's operation codes with their `FP32` / `FP64` flags.

/// An operation code, possibly with `FP32` or `FP64`. Match on `inst & Instruction::Mask` or, as the C# often does, on the whole value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Instruction(pub u32);

macro_rules! instructions {
    ($($member:ident),+ $(,)?) => {
        #[allow(dead_code, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum Code {
            Zero,
            $($member,)+
            Count,
        }

        #[allow(non_upper_case_globals)]
        impl Instruction {
            $(pub const $member: Instruction = Instruction(Code::$member as u32);)+
        }

        /// By number; 0 is no instruction.
        const NAMES: [&str; Code::Count as usize] = ["0", $(stringify!($member)),+];
    };
}

instructions!(
    Absolute,
    Add,
    AtomicAdd,
    AtomicAnd,
    AtomicCompareAndSwap,
    AtomicMinS32,
    AtomicMinU32,
    AtomicMaxS32,
    AtomicMaxU32,
    AtomicOr,
    AtomicSwap,
    AtomicXor,
    Ballot,
    Barrier,
    BitCount,
    BitfieldExtractS32,
    BitfieldExtractU32,
    BitfieldInsert,
    BitfieldReverse,
    BitwiseAnd,
    BitwiseExclusiveOr,
    BitwiseNot,
    BitwiseOr,
    Branch,
    BranchIfFalse,
    BranchIfTrue,
    Call,
    Ceiling,
    Clamp,
    ClampU32,
    Comment,
    CompareEqual,
    CompareGreater,
    CompareGreaterOrEqual,
    CompareGreaterOrEqualU32,
    CompareGreaterU32,
    CompareLess,
    CompareLessOrEqual,
    CompareLessOrEqualU32,
    CompareLessU32,
    CompareNotEqual,
    ConditionalSelect,
    ConvertFP32ToFP64,
    ConvertFP64ToFP32,
    ConvertFP32ToS32,
    ConvertFP32ToU32,
    ConvertFP64ToS32,
    ConvertFP64ToU32,
    ConvertS32ToFP32,
    ConvertS32ToFP64,
    ConvertU32ToFP32,
    ConvertU32ToFP64,
    Copy,
    Cosine,
    Ddx,
    Ddy,
    Discard,
    Divide,
    EmitVertex,
    EndPrimitive,
    ExponentB2,
    FSIBegin,
    FSIEnd,
    FindLSB,
    FindMSBS32,
    FindMSBU32,
    Floor,
    FusedMultiplyAdd,
    GroupMemoryBarrier,
    ImageLoad,
    ImageStore,
    ImageAtomic,
    IsNan,
    Load,
    Lod,
    LogarithmB2,
    LogicalAnd,
    LogicalExclusiveOr,
    LogicalNot,
    LogicalOr,
    LoopBreak,
    LoopContinue,
    MarkLabel,
    Maximum,
    MaximumU32,
    MemoryBarrier,
    Minimum,
    MinimumU32,
    Modulo,
    Multiply,
    MultiplyHighS32,
    MultiplyHighU32,
    Negate,
    PackDouble2x32,
    PackHalf2x16,
    ReciprocalSquareRoot,
    Return,
    Round,
    ShiftLeft,
    ShiftRightS32,
    ShiftRightU32,
    Shuffle,
    ShuffleDown,
    ShuffleUp,
    ShuffleXor,
    Sine,
    SquareRoot,
    Store,
    Subtract,
    SwizzleAdd,
    TextureSample,
    TextureQuerySamples,
    TextureQuerySize,
    Truncate,
    UnpackDouble2x32,
    UnpackHalf2x16,
    VectorExtract,
    VoteAll,
    VoteAllEqual,
    VoteAny,
    MatrixMultiplyAdd,
    SubgroupBarrier,
    MatrixLoad,
);

#[allow(non_upper_case_globals)]
impl Instruction {
    /// `Instruction.Count`: the size of a table indexed by the masked value.
    pub const Count: usize = Code::Count as usize;
    pub const FP32: Instruction = Instruction(1 << 16);
    pub const FP64: Instruction = Instruction(1 << 17);
    pub const Mask: Instruction = Instruction(0xffff);

    /// The index of a table by instruction.
    pub fn index(self) -> usize {
        (self.0 & Self::Mask.0) as usize
    }

    pub fn intersects(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    /// The masked member's name.
    pub fn name(self) -> &'static str {
        NAMES.get(self.index()).copied().unwrap_or("?")
    }

    /// The dumps' word: the name, with `.FP32` or `.FP64`.
    pub fn dump_name(self) -> String {
        let suffix = if self.intersects(Self::FP32) {
            ".FP32"
        } else if self.intersects(Self::FP64) {
            ".FP64"
        } else {
            ""
        };
        format!("{}{suffix}", self.name())
    }

    pub fn from_dump_name(word: &str) -> Option<Self> {
        let (name, flag) = match word.split_once('.') {
            Some((name, "FP32")) => (name, Self::FP32),
            Some((name, "FP64")) => (name, Self::FP64),
            Some(_) => return None,
            None => (word, Instruction(0)),
        };
        let index = NAMES.iter().position(|&n| n == name)?;
        Some(Instruction(index as u32) | flag)
    }

    pub fn is_atomic(self) -> bool {
        matches!(
            self & Self::Mask,
            Self::AtomicAdd
                | Self::AtomicAnd
                | Self::AtomicCompareAndSwap
                | Self::AtomicMaxS32
                | Self::AtomicMaxU32
                | Self::AtomicMinS32
                | Self::AtomicMinU32
                | Self::AtomicOr
                | Self::AtomicSwap
                | Self::AtomicXor
        )
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self & Self::Mask,
            Self::CompareEqual
                | Self::CompareGreater
                | Self::CompareGreaterOrEqual
                | Self::CompareGreaterOrEqualU32
                | Self::CompareGreaterU32
                | Self::CompareLess
                | Self::CompareLessOrEqual
                | Self::CompareLessOrEqualU32
                | Self::CompareLessU32
                | Self::CompareNotEqual
        )
    }

    pub fn is_texture_query(self) -> bool {
        matches!(
            self & Self::Mask,
            Self::Lod | Self::TextureQuerySamples | Self::TextureQuerySize
        )
    }

    pub fn is_image(self) -> bool {
        matches!(
            self & Self::Mask,
            Self::ImageAtomic | Self::ImageLoad | Self::ImageStore
        )
    }

    pub fn is_image_store(self) -> bool {
        matches!(self & Self::Mask, Self::ImageAtomic | Self::ImageStore)
    }
}

impl std::ops::BitOr for Instruction {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitAnd for Instruction {
    type Output = Self;
    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl std::ops::Not for Instruction {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0)
    }
}

impl std::fmt::Debug for Instruction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.dump_name())
    }
}
