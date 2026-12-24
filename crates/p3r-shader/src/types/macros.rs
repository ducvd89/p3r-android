/// A C# enum without `[Flags]`: the C#'s numbers, and its member names both ways.
macro_rules! net_enum {
    ($(#[$meta:meta])* $name:ident: $repr:ty { $($member:ident $(= $value:expr)?),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr($repr)]
        pub enum $name {
            $($member $(= $value)?),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$member),+];

            /// The C#'s `ToString()`.
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$member => stringify!($member)),+
                }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($member) => Some($name::$member),)+
                    _ => None,
                }
            }

            pub fn value(self) -> i32 {
                self as i32
            }

            pub fn from_value(value: i32) -> Option<Self> {
                Self::ALL.iter().copied().find(|m| m.value() == value)
            }
        }
    };
}

/// A C# `[Flags]` enum: a number with the C#'s members as constants, any combination allowed.
macro_rules! net_flags {
    ($(#[$meta:meta])* $name:ident: $repr:ty { $($(#[$member_meta:meta])* $member:ident = $value:expr),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub $repr);

        #[allow(non_upper_case_globals)]
        impl $name {
            $($(#[$member_meta])* pub const $member: $name = $name($value);)+

            pub fn bits(self) -> $repr {
                self.0
            }

            /// `HasFlag`: all of `flag`'s bits.
            pub fn has_flag(self, flag: Self) -> bool {
                self.0 & flag.0 == flag.0
            }

            /// `(self & flag) != 0`.
            pub fn intersects(self, flag: Self) -> bool {
                self.0 & flag.0 != 0
            }
        }

        impl std::ops::BitOr for $name {
            type Output = Self;
            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }

        impl std::ops::BitAnd for $name {
            type Output = Self;
            fn bitand(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }
        }

        impl std::ops::Not for $name {
            type Output = Self;
            fn not(self) -> Self {
                Self(!self.0)
            }
        }

        impl std::ops::BitOrAssign for $name {
            fn bitor_assign(&mut self, other: Self) {
                self.0 |= other.0;
            }
        }

        impl std::ops::BitAndAssign for $name {
            fn bitand_assign(&mut self, other: Self) {
                self.0 &= other.0;
            }
        }
    };
}

pub(crate) use {net_enum, net_flags};
