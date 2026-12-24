//! The controllers' own settings — their button map, their dead zones and rumble, kept per model — and which of them is player 1.

pub mod calls;
pub mod map;
pub mod players;
pub mod setup;
pub mod store;

/// AYN's vendor ID. On the AYN Thor its mapping service takes every controller that connects and sends it on under this ID, so
/// there only the name tells the Thor's own controls from a friend's controller.
const AYN: i32 = 0x2020;

fn ayn_own(name: &str) -> bool {
    trim(name).to_lowercase().starts_with("odin")
}

/// Names and maps were always cut this way: up to U+0020 at both ends, other blanks kept.
fn trim(s: &str) -> &str {
    s.trim_matches(|c| c <= ' ')
}
