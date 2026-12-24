//! What a graphics pipeline is made from beyond its shaders and layout (`vka_gkey.h`), with the hash
//! and the layout fingerprint of the prewarm list's keys (`vka_pwlist.h`).
//!
//! The list stores keys as these bytes, so the struct is compared and written bytewise: every field,
//! the pads included, is part of it, and a change of a field or of an order makes the lists of older
//! hosts unreadable. That is what [`layout`] fingerprints.

/// The offset basis every hash of the list starts from (`VKA_PW_FNV0`).
pub const FNV0: u64 = 1469598103934665603;

/// One colour attachment: its blend state and its write mask.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Att {
    pub en: u8,
    pub src: u8,
    pub dst: u8,
    pub op: u8,
    pub srca: u8,
    pub dsta: u8,
    pub opa: u8,
    pub mask: u8,
}

/// A vertex attribute, by location.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Va {
    pub fmt: u32,
    pub offset: u32,
    pub binding: u8,
    pub used: u8,
    pub pad: [u8; 2],
}

/// A vertex input binding, by binding. The last of the 33 is the default attribute of the inputs no
/// attribute feeds.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Vb {
    pub stride: u32,
    pub divisor: u32,
    pub used: u8,
    pub pad: [u8; 3],
}

/// A graphics pipeline's state beyond its shaders and its layout. Zero-filled, then compared bytewise.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GKey {
    /// Attachment formats; `VK_FORMAT_UNDEFINED` is none.
    pub cfmt: [u32; 8],
    pub dfmt: u32,
    pub sfmt: u32,
    pub ncolor: u8,
    pub samples: u8,
    pub topo: u8,
    pub poly_mode: u8,
    pub depth_clamp: u8,
    pub a2c: u8,
    pub logic_en: u8,
    pub logic_op: u8,
    pub gl_depth: u8,
    pub fs_variant: u8,
    pub alpha_func: u8,
    /// 1: the geometry module with the claim.
    pub gs_fx: u8,
    /// Float vertex inputs fed integer formats, by location.
    pub vin_u: u32,
    pub vin_s: u32,
    /// A patch-list pipeline's control points, 0 otherwise.
    pub patch_cp: u8,
    pub pad_tess: [u8; 3],
    /// Float textures and images bound to integer texture views, by stage range and binding.
    pub tex_u: [u64; 5],
    pub tex_s: [u64; 5],
    pub att: [Att; 8],
    /// No vertex input dynamic state: the attributes and bindings below are part of the pipeline.
    pub vin_static: u32,
    pub va: [Va; 32],
    pub vb: [Vb; 33],
}

impl GKey {
    pub const ZERO: GKey = GKey {
        cfmt: [0; 8],
        dfmt: 0,
        sfmt: 0,
        ncolor: 0,
        samples: 0,
        topo: 0,
        poly_mode: 0,
        depth_clamp: 0,
        a2c: 0,
        logic_en: 0,
        logic_op: 0,
        gl_depth: 0,
        fs_variant: 0,
        alpha_func: 0,
        gs_fx: 0,
        vin_u: 0,
        vin_s: 0,
        patch_cp: 0,
        pad_tess: [0; 3],
        tex_u: [0; 5],
        tex_s: [0; 5],
        att: [Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 0 }; 8],
        vin_static: 0,
        va: [Va { fmt: 0, offset: 0, binding: 0, used: 0, pad: [0; 2] }; 32],
        vb: [Vb { stride: 0, divisor: 0, used: 0, pad: [0; 3] }; 33],
    };

    /// The key as the list stores it.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: GKey is repr(C) with no padding beyond its declared pads, so its bytes are its fields'.
        unsafe { std::slice::from_raw_parts(self as *const GKey as *const u8, std::mem::size_of::<GKey>()) }
    }

    /// A key from the first `b.len()` bytes of `b`, the rest zero; a longer `b` gives the first 992.
    pub fn from_bytes(b: &[u8]) -> GKey {
        let mut k = GKey::ZERO;
        let n = b.len().min(std::mem::size_of::<GKey>());
        // SAFETY: k is a whole GKey and n is at most its size, so the copy stays inside it.
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), std::ptr::addr_of_mut!(k) as *mut u8, n) };
        k
    }
}

/// The keys' hash, 8 bytes a step (`vka_pw_fnv`): the draw path hashes a pipeline key per draw with it.
pub fn fnv(b: &[u8], mut h: u64) -> u64 {
    let mut i = 0;
    while i + 8 <= b.len() {
        let w = u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
        i += 8;
    }
    while i < b.len() {
        h = (h ^ u64::from(b[i])).wrapping_mul(1099511628211);
        i += 1;
    }
    h ^ (h >> 32)
}

/// The key's field offsets and size, hashed (`vka_pw_layout`): a list written by one host says which
/// layout its keys were made with, so a reordering that kept the size is still refused.
pub fn layout() -> u32 {
    use std::mem::offset_of;
    const O: [u32; 16] = [
        offset_of!(GKey, dfmt) as u32,
        offset_of!(GKey, ncolor) as u32,
        offset_of!(GKey, samples) as u32,
        offset_of!(GKey, topo) as u32,
        offset_of!(GKey, poly_mode) as u32,
        offset_of!(GKey, fs_variant) as u32,
        offset_of!(GKey, alpha_func) as u32,
        offset_of!(GKey, gs_fx) as u32,
        offset_of!(GKey, vin_u) as u32,
        offset_of!(GKey, tex_u) as u32,
        offset_of!(GKey, att) as u32,
        offset_of!(GKey, vin_static) as u32,
        offset_of!(GKey, va) as u32,
        offset_of!(GKey, vb) as u32,
        std::mem::size_of::<GKey>() as u32,
        3, // the format's own version
    ];
    let mut b = [0u8; 64];
    for (i, v) in O.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    fnv(&b, FNV0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    const B: &[u8] = b"0123456789abcdefXYZ";

    #[test]
    fn key_is_ninety_nine_two_bytes_with_the_c_offsets() {
        assert_eq!(size_of::<GKey>(), 992);
        assert_eq!(offset_of!(GKey, patch_cp), 60);
        assert_eq!(offset_of!(GKey, tex_u), 64);
        assert_eq!(offset_of!(GKey, dfmt), 32);
        assert_eq!(offset_of!(GKey, ncolor), 40);
        assert_eq!(offset_of!(GKey, samples), 41);
        assert_eq!(offset_of!(GKey, topo), 42);
        assert_eq!(offset_of!(GKey, poly_mode), 43);
        assert_eq!(offset_of!(GKey, fs_variant), 49);
        assert_eq!(offset_of!(GKey, alpha_func), 50);
        assert_eq!(offset_of!(GKey, gs_fx), 51);
        assert_eq!(offset_of!(GKey, vin_u), 52);
        assert_eq!(offset_of!(GKey, att), 144);
        assert_eq!(offset_of!(GKey, vin_static), 208);
        assert_eq!(offset_of!(GKey, va), 212);
        assert_eq!(offset_of!(GKey, vb), 596);
        assert_eq!(size_of::<Att>(), 8);
        assert_eq!(size_of::<Va>(), 12);
        assert_eq!(size_of::<Vb>(), 12);
    }

    #[test]
    fn fnv_is_the_c_one() {
        assert_eq!(fnv(&B[..0], FNV0), 0x1465_0fb0_67f8_0c33);
        assert_eq!(fnv(&B[..1], FNV0), 0x44bd_5bd4_3770_12fd);
        assert_eq!(fnv(&B[..7], FNV0), 0x54b8_f34f_d611_b069);
        assert_eq!(fnv(&B[..8], FNV0), 0xa884_b751_730a_d15a);
        assert_eq!(fnv(&B[..9], FNV0), 0xe7e9_b318_f51e_1bb1);
        assert_eq!(fnv(&B[..16], FNV0), 0x01aa_4b80_0885_94af);
        assert_eq!(fnv(&B[..19], FNV0), 0x72fe_f254_514c_4f6e);
    }

    #[test]
    fn layout_is_the_c_fingerprint() {
        assert_eq!(layout(), 0x3710_792d);
    }

    #[test]
    fn bytes_and_from_bytes_round_trip() {
        let mut k = GKey::ZERO;
        k.cfmt[3] = 37;
        k.ncolor = 4;
        k.samples = 4;
        k.topo = 9;
        k.att[2] = Att { en: 1, src: 5, dst: 6, op: 1, srca: 0, dsta: 0, opa: 4, mask: 0xf };
        k.vin_static = 1;
        k.va[7] = Va { fmt: 9, offset: 128, binding: 3, used: 1, pad: [0; 2] };
        k.vb[32] = Vb { stride: 16, divisor: 2, used: 1, pad: [0; 3] };
        k.tex_u[4] = 0x0102_0304_0506_0708;
        k.patch_cp = 32;
        let b = k.bytes();
        assert_eq!(b.len(), 992);
        assert_eq!(GKey::from_bytes(b), k);
        // A short input leaves the rest zero; a long one takes the first 992 bytes.
        let mut short = b.to_vec();
        short.truncate(212);
        let s = GKey::from_bytes(&short);
        assert_eq!(s.cfmt, k.cfmt);
        assert_eq!(s.va[0], k.va[0]);
        assert_eq!(s.vb[0], GKey::ZERO.vb[0]);
        let mut long = b.to_vec();
        long.extend_from_slice(b);
        assert_eq!(GKey::from_bytes(&long), k);
    }
}
