//! Take-overs that only give an answer.

/// Imports that only answer: `answer!(why; Type = value; "symbol" name ...)`, or without a type and value
/// for those that return nothing.
#[cfg(target_os = "android")]
macro_rules! answer {
    ($why:literal; $ret:ty = $value:expr; $($sym:literal $name:ident)+) => {
        $( $crate::hle_force!($sym, $why, fn $name() -> $ret { $value }); )+
    };
    ($why:literal; $($sym:literal $name:ident)+) => {
        $( $crate::hle_force!($sym, $why, fn $name() {}); )+
    };
}

