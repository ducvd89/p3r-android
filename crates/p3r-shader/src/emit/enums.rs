//! The Maxwell decoder's enums that the shared helpers take. They are newtypes: the Ampere emitters read them from instruction bits,
//! where any number can occur, and notes print them as `Enum.ToString` does.

macro_rules! decoder_enum {
    ($name:ident { $($member:ident = $value:expr),+ $(,)? }) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
        pub struct $name(pub i32);

        #[allow(non_upper_case_globals)]
        impl $name {
            $(pub const $member: $name = $name($value);)+
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match *self {
                    $(Self::$member => f.write_str(stringify!($member)),)+
                    Self(other) => write!(f, "{other}"),
                }
            }
        }
    };
}

decoder_enum!(IDstFmt {
    U16 = 1,
    U32 = 2,
    U64 = 3,
    S16 = 5,
    S32 = 6,
    S64 = 7
});
decoder_enum!(ISrcDstFmt {
    U8 = 0,
    U16 = 1,
    U32 = 2,
    S8 = 4,
    S16 = 5,
    S32 = 6
});
decoder_enum!(BoolOp {
    And = 0,
    Or = 1,
    Xor = 2
});
decoder_enum!(LsSize {
    U8 = 0,
    S8 = 1,
    U16 = 2,
    S16 = 3,
    B32 = 4,
    B64 = 5,
    B128 = 6,
    UB128 = 7
});
decoder_enum!(LsSize2 {
    U8 = 0,
    S8 = 1,
    U16 = 2,
    S16 = 3,
    B32 = 4,
    B64 = 5,
    B128 = 6
});
decoder_enum!(AtomOp {
    Add = 0,
    Min = 1,
    Max = 2,
    Inc = 3,
    Dec = 4,
    And = 5,
    Or = 6,
    Xor = 7,
    Exch = 8,
    Safeadd = 10
});
decoder_enum!(AtomSize {
    U32 = 0,
    S32 = 1,
    U64 = 2,
    F32FtzRn = 3,
    F16x2FtzRn = 4,
    S64 = 5
});
decoder_enum!(OFmt {
    F16 = 0,
    F32 = 1,
    MrgH0 = 2,
    MrgH1 = 3
});
decoder_enum!(HalfSwizzle {
    F16 = 0,
    F32 = 1,
    H0H0 = 2,
    H1H1 = 3
});
decoder_enum!(IpaOp {
    Pass = 0,
    Multiply = 1,
    Constant = 2,
    Sc = 3
});
