//! `nn::pl`'s built-in font queries.

use super::{Fonts, FONTS};
use crate::hle_force_big;
use std::sync::PoisonError;

/// `nn::pl::BuiltInFontData`: the plain TTF and its size.
#[repr(C)]
struct BuiltInFont {
    kind: u8,
    flag: u8,
    pad: [u8; 6],
    address: *const u8,
    size: u64,
}
const _: () = assert!(size_of::<BuiltInFont>() == 24 && std::mem::offset_of!(BuiltInFont, address) == 8 && std::mem::offset_of!(BuiltInFont, size) == 16);

/// # Safety
/// `out` is the game's structure.
unsafe fn fill(fonts: &mut Fonts, out: *mut BuiltInFont, kind: u8) -> bool {
    let Some(f) = fonts.get(kind.into()) else { return false };
    // SAFETY: the caller's promise.
    unsafe { out.write(BuiltInFont { kind, flag: 0, pad: [0; 6], address: f.data.as_ptr(), size: f.data.len() as u64 }) };
    true
}

// Both return bool: whether the fonts are loaded. A game asks again until they are.
hle_force_big!(c"_ZN2nn2pl18GetBuiltInFontDataEPNS0_20BuiltInFontDataOunceENS0_20BuiltInFontTypeOunceEb", c"one built-in font: the stand-in TTF", fn built_in(out: *mut BuiltInFont, kind: u32) -> u32 {
    let mut fonts = FONTS.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: the game's structure.
    u32::from(unsafe { fill(&mut fonts, out, kind as u8) })
});
// Up to 6 types, one type byte each, filled in the order asked.
hle_force_big!(c"_ZN2nn2pl21GetBuiltInFontDataSetEPiPNS0_20BuiltInFontDataOunceEPKNS0_20BuiltInFontTypeOunceEiNS_8settings12LanguageCodeEb", c"built-in fonts: the stand-in TTFs", fn built_in_set(count: *mut i32, out: *mut BuiltInFont, types: *const u8, n: i32) -> u32 {
    let mut fonts = FONTS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut k = 0;
    for i in 0..n.clamp(0, 6) as usize {
        // SAFETY: the game's `n` types, and an entry of `out` for each.
        k += usize::from(unsafe { fill(&mut fonts, out.add(k), *types.add(i)) });
    }
    // SAFETY: the game's count.
    unsafe { count.write(k as i32) };
    u32::from(k > 0)
});
