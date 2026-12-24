//! The state objects the game builds and binds.
//!
//! They are packed bit fields inside the game's own objects ([`super::obj`]), so a setter changes only
//! its own bits and an index out of range changes nothing. The defaults are the C's, not Rust's: the
//! multisample state's `enable` is 1 while [`super::obj::MsSt`]'s default is 0.

use super::obj::{BlendSt, ChMaskSt, ColorSt, DsSt, MsSt, PolySt, VaSt, VsSt};
use std::ffi::{c_int, c_uint};

/// `B(x)`: a Switch caller does not extend a boolean parameter, so only its low 8 bits are looked at.
const fn b8(x: u32) -> bool {
    x & 0xff != 0
}

// ---- blend ----

/// `nvnBlendStateSetDefaults`: target 0, ONE / ZERO, ADD.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetDefaults(s: *mut BlendSt) {
    // SAFETY: s is the game's blend state object.
    unsafe { *s = BlendSt::new(0) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetBlendTarget(s: *mut BlendSt, t: c_int) {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).set_target(t as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetBlendFunc(s: *mut BlendSt, sr: c_int, dr: c_int, sa: c_int, da: c_int) {
    // SAFETY: s is the game's blend state object.
    unsafe {
        let o = &mut *s;
        o.set_src_rgb(sr as u32);
        o.set_dst_rgb(dr as u32);
        o.set_src_a(sa as u32);
        o.set_dst_a(da as u32);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetBlendEquation(s: *mut BlendSt, er: c_int, ea: c_int) {
    // SAFETY: s is the game's blend state object.
    unsafe {
        let o = &mut *s;
        o.set_eq_rgb(er as u32);
        o.set_eq_a(ea as u32);
    }
}

/// While an advanced mode is set the hardware ignores the blend functions; mode 0 is the default.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetAdvancedMode(s: *mut BlendSt, mode: c_int) {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).set_adv_mode(mode) };
}

/// The source is not premultiplied: the state keeps the negation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetAdvancedPremultipliedSrc(s: *mut BlendSt, pm: c_uint) {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).set_adv_npm(b8(pm)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateSetAdvancedOverlap(s: *mut BlendSt, o: c_int) {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).set_adv_ovl(o as u32 & 3) };
}

// ---- colour ----

/// `nvnColorStateSetDefaults`: logic op COPY, alpha test ALWAYS.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateSetDefaults(s: *mut ColorSt) {
    // SAFETY: s is the game's colour state object.
    unsafe { *s = ColorSt::new() };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateSetBlendEnable(s: *mut ColorSt, i: c_int, en: c_uint) {
    if i < 0 || i > 7 {
        return;
    }
    // SAFETY: s is the game's colour state object.
    unsafe { (*s).set_blend_en_bit(i as u32, b8(en)) };
}

// ---- channel mask ----

/// `nvnChannelMaskStateSetDefaults`: every channel of every target writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnChannelMaskStateSetDefaults(s: *mut ChMaskSt) {
    // SAFETY: s is the game's channel mask object.
    unsafe { *s = ChMaskSt::new() };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnChannelMaskStateSetChannelMask(s: *mut ChMaskSt, i: c_int, r: c_uint, g: c_uint, b: c_uint, a: c_uint) {
    if i < 0 || i > 7 {
        return;
    }
    // SAFETY: s is the game's channel mask object.
    unsafe { (*s).set_channel(i as u32, b8(r), b8(g), b8(b), b8(a)) };
}

// ---- multisample ----

/// `nvnMultisampleStateSetDefaults`: every field 0 but `enable`, which is 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetDefaults(s: *mut MsSt) {
    // SAFETY: s is the game's multisample state object, of size_of::<MsSt>() bytes.
    unsafe {
        s.write_bytes(0, 1);
        (*s).enable = 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetMultisampleEnable(s: *mut MsSt, e: c_uint) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).enable = u8::from(b8(e)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetSamples(s: *mut MsSt, n: c_int) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).samples = n as u8 };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetAlphaToCoverageEnable(s: *mut MsSt, e: c_uint) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).a2c = u8::from(b8(e)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetSampleLocationsEnable(s: *mut MsSt, e: c_uint) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).sl_en = u8::from(b8(e)) };
}

/// The host has no sample locations to keep: the call is accepted and does nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetSampleLocations(_s: *mut MsSt, _start: c_int, _n: c_int, _v: *const f32) {}

/// Monster Hunter Rise reads its multisample state back while it builds a draw.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetSamples(s: *const MsSt) -> c_int {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).samples as c_int }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetMultisampleEnable(s: *const MsSt) -> u8 {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).enable }
}

// ---- polygon ----

/// `nvnPolygonStateSetDefaults`: no cull, CCW, fill.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateSetDefaults(s: *mut PolySt) {
    // SAFETY: s is the game's polygon state object.
    unsafe { *s = PolySt::new() };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateSetCullFace(s: *mut PolySt, f: c_int) {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).set_cull(f as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateSetFrontFace(s: *mut PolySt, f: c_int) {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).set_front(f as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateSetPolygonMode(s: *mut PolySt, m: c_int) {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).set_mode(m as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateSetPolygonOffsetEnables(s: *mut PolySt, e: c_int) {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).set_offset_en(e as u32) };
}

// ---- depth stencil ----

/// `nvnDepthStencilStateSetDefaults`: depth test off, write on, LESS; stencil test off, ALWAYS, KEEP.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetDefaults(s: *mut DsSt) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { *s = DsSt::new() };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetDepthTestEnable(s: *mut DsSt, e: c_uint) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_dt(u32::from(b8(e))) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetDepthWriteEnable(s: *mut DsSt, e: c_uint) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_dw(u32::from(b8(e))) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetDepthFunc(s: *mut DsSt, f: c_int) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_df(f as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetStencilTestEnable(s: *mut DsSt, e: c_uint) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_st(u32::from(b8(e))) };
}

/// The face's two bits say which of the two halves of the state this sets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetStencilFunc(s: *mut DsSt, f: c_int, fn_: c_int) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_stencil_func(f, fn_) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateSetStencilOp(s: *mut DsSt, f: c_int, fail: c_int, zfail: c_int, zpass: c_int) {
    // SAFETY: s is the game's depth-stencil state object.
    unsafe { (*s).set_stencil_op(f, fail, zfail, zpass) };
}

// ---- vertex attribute and stream ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexAttribStateSetDefaults(s: *mut VaSt) {
    // SAFETY: s is the game's vertex attribute object.
    unsafe { *s = VaSt::default() };
}

/// The offset is 19 bits of the packed object: one past that does not fit, its low bits are kept and the
/// game is told, since the draw would then read the attribute from the wrong place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexAttribStateSetFormat(s: *mut VaSt, f: c_int, off: i64) {
    // SAFETY: s is the game's vertex attribute object.
    if !unsafe { (*s).set_fmt_off(f, off) } {
        crate::log!("[RED] vertex attribute offset {off} exceeds the packed range");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexAttribStateSetStreamIndex(s: *mut VaSt, i: c_int) {
    // SAFETY: s is the game's vertex attribute object.
    unsafe { (*s).set_stream(i as u32) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexAttribStateGetFormat(s: *const VaSt, f: *mut c_int, off: *mut i64) {
    // SAFETY: s is the game's vertex attribute object and f / off are the caller's out pointers or null.
    unsafe {
        let o = &*s;
        if !f.is_null() {
            *f = o.fmt() as c_int;
        }
        if !off.is_null() {
            *off = o.offset() as i64;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexAttribStateGetStreamIndex(s: *const VaSt) -> c_int {
    // SAFETY: s is the game's vertex attribute object.
    unsafe { (*s).stream() as c_int }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexStreamStateSetDefaults(s: *mut VsSt) {
    // SAFETY: s is the game's vertex stream object.
    unsafe { *s = VsSt::default() };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexStreamStateSetStride(s: *mut VsSt, st: i64) {
    // SAFETY: s is the game's vertex stream object.
    unsafe { (*s).stride = st as u32 };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexStreamStateSetDivisor(s: *mut VsSt, d: c_int) {
    // SAFETY: s is the game's vertex stream object.
    unsafe { (*s).divisor = d as u32 };
}

/// Monster Hunter Rise reads its stream states back when it builds a draw (about 24,000 calls in its
/// character creation).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexStreamStateGetStride(s: *const VsSt) -> i64 {
    // SAFETY: s is the game's vertex stream object.
    unsafe { (*s).stride as i64 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnVertexStreamStateGetDivisor(s: *const VsSt) -> c_int {
    // SAFETY: s is the game's vertex stream object.
    unsafe { (*s).divisor as c_int }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{blend_adv, blend_eq, blend_func, depth_func, face, front_face, polygon_mode, stencil_func, stencil_op};
    use std::mem::{size_of, transmute};

    /// The bytes of an object, as the game sees them.
    fn bytes<T>(s: &T) -> Vec<u8> {
        // SAFETY: s is a valid object of size_of::<T>() bytes.
        unsafe { std::slice::from_raw_parts((s as *const T).cast::<u8>(), size_of::<T>()).to_vec() }
    }

    fn w32(x: u32) -> [u8; 4] {
        x.to_le_bytes()
    }

    fn w64(x: u64) -> [u8; 8] {
        x.to_le_bytes()
    }

    // ---- blend ----

    /// Target 0, ONE / ZERO, ADD: the seven fields the C's compound literal sets.
    const BLEND_DEF: u64 = 0x10 | 0x400 | 0x4_0000 | 0x100_0000 | 0x8000_0000 | 0x4_0000_0000;

    #[test]
    fn the_blend_state_bytes_after_its_defaults_and_each_setter() {
        let mut s = BlendSt::default();
        unsafe { nvnBlendStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), w64(BLEND_DEF));

        unsafe { nvnBlendStateSetBlendTarget(&mut s, 3) };
        assert_eq!(bytes(&s), w64(BLEND_DEF | 3));

        unsafe { nvnBlendStateSetBlendFunc(&mut s, blend_func::SRC_COLOR, blend_func::ONE_MINUS_SRC_ALPHA, blend_func::DST_COLOR, blend_func::ONE) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x8000_0000 | 0x4_0000_0000));

        unsafe { nvnBlendStateSetBlendEquation(&mut s, blend_eq::MIN, blend_eq::MAX) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000));

        unsafe { nvnBlendStateSetAdvancedMode(&mut s, blend_adv::SRC_OVER) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000 | 0x100_0000_0000));

        // A mode past HSL_LUMINOSITY is kept as none, so the advanced field is cleared.
        unsafe { nvnBlendStateSetAdvancedMode(&mut s, blend_adv::HSL_LUMINOSITY + 1) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000));

        unsafe { nvnBlendStateSetAdvancedMode(&mut s, blend_adv::NONE) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000));

        // B(pm): only the low 8 bits are looked at, so 0x100 is not premultiplied.
        unsafe { nvnBlendStateSetAdvancedPremultipliedSrc(&mut s, 0x100) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000 | 0x800_0000_0000));

        unsafe { nvnBlendStateSetAdvancedPremultipliedSrc(&mut s, 1) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000));

        // The overlap keeps its low two bits.
        unsafe { nvnBlendStateSetAdvancedOverlap(&mut s, 5) };
        assert_eq!(bytes(&s), w64(0x1b | 0x1800 | 0x12_0000 | 0x200_0000 | 0x2_0000_0000 | 0x14_0000_0000 | 0x1000_0000_0000));
    }

    // ---- colour ----

    #[test]
    fn the_colour_state_bytes_after_its_defaults_and_each_setter() {
        let mut s = ColorSt::default();
        unsafe { nvnColorStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), w32(0x300 | 0x8000));

        unsafe { nvnColorStateSetBlendEnable(&mut s, 2, 1) };
        assert_eq!(bytes(&s), w32(0x300 | 0x8000 | 0x4));

        // B(en): 0x100 has no low bit, so target 2 stays on and target 0 stays off.
        unsafe { nvnColorStateSetBlendEnable(&mut s, 0, 0x100) };
        assert_eq!(bytes(&s), w32(0x300 | 0x8000 | 0x4));

        unsafe { nvnColorStateSetBlendEnable(&mut s, 2, 0) };
        assert_eq!(bytes(&s), w32(0x300 | 0x8000));

        // An index out of range changes nothing.
        unsafe { nvnColorStateSetBlendEnable(&mut s, 8, 1) };
        unsafe { nvnColorStateSetBlendEnable(&mut s, -1, 1) };
        assert_eq!(bytes(&s), w32(0x300 | 0x8000));
    }

    // ---- channel mask ----

    #[test]
    fn the_channel_mask_bytes_after_its_defaults_and_each_setter() {
        let mut s = ChMaskSt::default();
        unsafe { nvnChannelMaskStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), w32(0xffff_ffff));

        unsafe { nvnChannelMaskStateSetChannelMask(&mut s, 1, 0, 0, 0, 0) };
        assert_eq!(bytes(&s), w32(0xffff_ff0f));

        // B(r): 0x100 is not red, so target 0 keeps no channel.
        unsafe { nvnChannelMaskStateSetChannelMask(&mut s, 0, 0x100, 0, 0, 0) };
        assert_eq!(bytes(&s), w32(0xffff_ff00));

        unsafe { nvnChannelMaskStateSetChannelMask(&mut s, 3, 0, 1, 0, 1) };
        assert_eq!(bytes(&s), w32(0xffff_af00));

        unsafe { nvnChannelMaskStateSetChannelMask(&mut s, 8, 1, 1, 1, 1) };
        unsafe { nvnChannelMaskStateSetChannelMask(&mut s, -1, 1, 1, 1, 1) };
        assert_eq!(bytes(&s), w32(0xffff_af00));
    }

    // ---- multisample ----

    #[test]
    fn the_multisample_bytes_after_its_defaults_and_each_setter() {
        let mut s = MsSt::default();
        unsafe { nvnMultisampleStateSetDefaults(&mut s) };
        // The C's defaults are not Rust's: enable is 1 while every other field is 0.
        assert_eq!(bytes(&s), &[1u8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(size_of::<MsSt>(), 10);

        unsafe { nvnMultisampleStateSetSamples(&mut s, 4) };
        assert_eq!(bytes(&s), &[1u8, 4, 0, 0, 0, 0, 0, 0, 0, 0]);

        // B(e): 0x100 has no low bit, so multisampling is off.
        unsafe { nvnMultisampleStateSetMultisampleEnable(&mut s, 0x100) };
        assert_eq!(bytes(&s), &[0u8, 4, 0, 0, 0, 0, 0, 0, 0, 0]);

        unsafe { nvnMultisampleStateSetMultisampleEnable(&mut s, 1) };
        assert_eq!(bytes(&s), &[1u8, 4, 0, 0, 0, 0, 0, 0, 0, 0]);

        unsafe { nvnMultisampleStateSetAlphaToCoverageEnable(&mut s, 1) };
        assert_eq!(bytes(&s), &[1u8, 4, 1, 0, 0, 0, 0, 0, 0, 0]);

        unsafe { nvnMultisampleStateSetSampleLocationsEnable(&mut s, 1) };
        assert_eq!(bytes(&s), &[1u8, 4, 1, 0, 0, 0, 0, 0, 1, 0]);

        // The host has no sample locations: the call changes nothing.
        unsafe { nvnMultisampleStateSetSampleLocations(&mut s, 0, 4, std::ptr::null()) };
        assert_eq!(bytes(&s), &[1u8, 4, 1, 0, 0, 0, 0, 0, 1, 0]);

        assert_eq!(unsafe { nvnMultisampleStateGetSamples(&s) }, 4);
        assert_eq!(unsafe { nvnMultisampleStateGetMultisampleEnable(&s) }, 1);
    }

    // ---- polygon ----

    #[test]
    fn the_polygon_state_bytes_after_its_defaults_and_each_setter() {
        let mut s = PolySt::default();
        unsafe { nvnPolygonStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), w32(0x4 | 0x10));

        unsafe { nvnPolygonStateSetCullFace(&mut s, face::BACK) };
        assert_eq!(bytes(&s), w32(0x4 | 0x10 | 0x2));

        unsafe { nvnPolygonStateSetFrontFace(&mut s, front_face::CW) };
        assert_eq!(bytes(&s), w32(0x10 | 0x2));

        unsafe { nvnPolygonStateSetPolygonMode(&mut s, polygon_mode::LINE) };
        assert_eq!(bytes(&s), w32(0x8 | 0x2));

        unsafe { nvnPolygonStateSetPolygonOffsetEnables(&mut s, 5) };
        assert_eq!(bytes(&s), w32(0x8 | 0x2 | 0xa0));
    }

    // ---- depth stencil ----

    #[test]
    fn the_depth_stencil_bytes_after_its_defaults_and_each_setter() {
        let mut s = DsSt::default();
        unsafe { nvnDepthStencilStateSetDefaults(&mut s) };
        // Depth test off, write on, LESS; stencil test off, ALWAYS on both faces, KEEP on all six.
        let mut w = 0x2 | (2 << 2) | (8 << 7) | (8 << 11) | (1 << 15) | (1 << 19) | (1 << 23) | (1 << 27) | (1 << 31) | (1 << 35);
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetDepthTestEnable(&mut s, 1) };
        w |= 1;
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetDepthWriteEnable(&mut s, 0) };
        w &= !0x2;
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetDepthFunc(&mut s, depth_func::GREATER) };
        w = (w & !(0xf << 2)) | (5 << 2);
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetStencilTestEnable(&mut s, 1) };
        w |= 1 << 6;
        assert_eq!(bytes(&s), w64(w));

        // The face's two bits say which half of the state this sets.
        unsafe { nvnDepthStencilStateSetStencilFunc(&mut s, face::FRONT, stencil_func::EQUAL) };
        w = (w & !(0xf << 7)) | (3 << 7);
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetStencilFunc(&mut s, face::BACK, stencil_func::NEVER) };
        w = (w & !(0xf << 11)) | (1 << 11);
        assert_eq!(bytes(&s), w64(w));

        unsafe { nvnDepthStencilStateSetStencilOp(&mut s, face::FRONT_AND_BACK, stencil_op::ZERO, stencil_op::REPLACE, stencil_op::INCR) };
        w = (w & !((0xf << 15) | (0xf << 19) | (0xf << 23) | (0xf << 27) | (0xf << 31) | (0xf << 35)))
            | (2 << 15)
            | (3 << 19)
            | (4 << 23)
            | (2 << 27)
            | (3 << 31)
            | (4 << 35);
        assert_eq!(bytes(&s), w64(w));

        // Only the front: the back's three ops keep their defaults.
        let mut t = DsSt::default();
        unsafe { nvnDepthStencilStateSetDefaults(&mut t) };
        unsafe { nvnDepthStencilStateSetStencilOp(&mut t, face::FRONT, stencil_op::INVERT, stencil_op::INCR, stencil_op::DECR) };
        let want = w64((0x2 | (2 << 2) | (8 << 7) | (8 << 11)) | (6 << 15) | (4 << 19) | (5 << 23) | (1 << 27) | (1 << 31) | (1 << 35));
        assert_eq!(bytes(&t), want);
    }

    // ---- vertex attribute ----

    #[test]
    fn the_vertex_attribute_bytes_after_its_defaults_and_each_setter() {
        let mut s = VaSt::default();
        unsafe { nvnVertexAttribStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), w32(0));

        unsafe { nvnVertexAttribStateSetFormat(&mut s, 7, 0x1234) };
        assert_eq!(bytes(&s), w32(0x12_3400 | 0x7));

        unsafe { nvnVertexAttribStateSetStreamIndex(&mut s, 3) };
        assert_eq!(bytes(&s), w32(0x1_8123_407));

        // An offset of 2^19 does not fit the 19 bits: its low bits are kept, so the offset reads 0.
        unsafe { nvnVertexAttribStateSetFormat(&mut s, 9, 1 << 19) };
        assert_eq!(bytes(&s), w32(0x1800_0000 | 0x9));

        // A negative offset keeps its low 19 bits.
        unsafe { nvnVertexAttribStateSetFormat(&mut s, 9, -1) };
        assert_eq!(bytes(&s), w32(0x1800_0000 | 0x7ffff00 | 0x9));

        let mut f = 0;
        let mut off = 0;
        unsafe { nvnVertexAttribStateGetFormat(&s, &mut f, &mut off) };
        assert_eq!(f, 9);
        assert_eq!(off, 0x7_ffff);
        assert_eq!(unsafe { nvnVertexAttribStateGetStreamIndex(&s) }, 3);

        // A null out pointer is left alone.
        unsafe { nvnVertexAttribStateGetFormat(&s, std::ptr::null_mut(), std::ptr::null_mut()) };
    }

    // ---- vertex stream ----

    #[test]
    fn the_vertex_stream_bytes_after_its_defaults_and_each_setter() {
        let mut s = VsSt::default();
        unsafe { nvnVertexStreamStateSetDefaults(&mut s) };
        assert_eq!(bytes(&s), [0u8; 8]);

        unsafe { nvnVertexStreamStateSetStride(&mut s, 48) };
        assert_eq!(bytes(&s), cat4(&w32(48), &[0u8; 4]));
        assert_eq!(bytes(&s)[4..], [0u8; 4]);

        unsafe { nvnVertexStreamStateSetDivisor(&mut s, 2) };
        assert_eq!(bytes(&s), cat4(&w32(48), &w32(2)));

        // The stride is a uint32_t read back as a ptrdiff_t: -1 is kept as its low 32 bits and read back
        // as that unsigned value, not as -1.
        unsafe { nvnVertexStreamStateSetStride(&mut s, -1) };
        assert_eq!(bytes(&s), cat4(&w32(0xffff_ffff), &w32(2)));
        assert_eq!(unsafe { nvnVertexStreamStateGetStride(&s) }, 0xffff_ffff);
        assert_eq!(unsafe { nvnVertexStreamStateGetDivisor(&s) }, 2);
    }

    fn cat4(a: &[u8; 4], b: &[u8; 4]) -> [u8; 8] {
        let mut o = [0u8; 8];
        o[..4].copy_from_slice(a);
        o[4..].copy_from_slice(b);
        o
    }

    // The objects are the game's own: a setter of one does not touch another.
    #[test]
    fn the_state_objects_are_the_size_the_game_allocates() {
        assert_eq!(size_of::<BlendSt>(), 8);
        assert_eq!(size_of::<ColorSt>(), 4);
        assert_eq!(size_of::<ChMaskSt>(), 4);
        assert_eq!(size_of::<PolySt>(), 4);
        assert_eq!(size_of::<DsSt>(), 8);
        assert_eq!(size_of::<VaSt>(), 4);
        assert_eq!(size_of::<VsSt>(), 8);
        let _ = transmute::<BlendSt, u64>;
    }
}
