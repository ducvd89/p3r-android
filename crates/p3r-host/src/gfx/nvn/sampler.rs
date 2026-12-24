//! The game's samplers.
//!
//! A sampler is the builder's parameters copied into the object with a magic. The defaults are GL's:
//! nearest mipmap linear, linear magnification, repeat in all three axes, less, and a lod range of
//! -1000 to 1000 with an anisotropy of 1.

use super::obj::{Dev, Samp, SampBuilder, SampPar, MAGIC_SAMP};
use std::ffi::{c_int, c_uint};
use std::mem::size_of;

const _: () = {
    // SetDefaults clears exactly sizeof(samp_builder_t) and Initialize exactly NVNsampler's bytes.
    assert!(size_of::<SampBuilder>() == 48);
    assert!(size_of::<Samp>() == 48);
};

// ---- the builder ----

/// `nvnSamplerBuilderSetDefaults`: the device survives the clear, the parameters are GL's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetDefaults(b: *mut SampBuilder) {
    // SAFETY: b is the builder the game gave.
    let dev = unsafe { (*b).dev };
    // SAFETY: b is the builder the game gave; the whole record is cleared.
    unsafe {
        *b = SampBuilder { dev, p: SampPar::new() };
    }
}

/// `nvnSamplerBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetDevice(b: *mut SampBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnSamplerBuilderSetMinMagFilter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetMinMagFilter(b: *mut SampBuilder, mi: c_int, ma: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).p.minf = mi as u8;
        (*b).p.magf = ma as u8;
    }
}

/// `nvnSamplerBuilderSetWrapMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetWrapMode(b: *mut SampBuilder, s: c_int, t: c_int, r: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).p.ws = s as u8;
        (*b).p.wt = t as u8;
        (*b).p.wr = r as u8;
    }
}

/// `nvnSamplerBuilderSetLodClamp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetLodClamp(b: *mut SampBuilder, lo: f32, hi: f32) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).p.lod_min = lo;
        (*b).p.lod_max = hi;
    }
}

/// `nvnSamplerBuilderSetLodBias`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetLodBias(b: *mut SampBuilder, v: f32) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).p.lod_bias = v };
}

/// `nvnSamplerBuilderSetCompare`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetCompare(b: *mut SampBuilder, m: c_int, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).p.cmp_mode = m as u8;
        (*b).p.cmp_func = f as u8;
    }
}

/// `nvnSamplerBuilderSetBorderColor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetBorderColor(b: *mut SampBuilder, c: *const f32) {
    // SAFETY: b is the builder the game gave and c is four floats.
    unsafe { std::ptr::copy_nonoverlapping(c, (*b).p.border.as_mut_ptr(), 4) };
}

/// `nvnSamplerBuilderSetBorderColori`: converted, not reinterpreted. Bit-casting integer 1 to float would
/// select transparent black instead of opaque black or white.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetBorderColori(b: *mut SampBuilder, c: *const c_int) {
    // SAFETY: b is the builder the game gave and c is four ints.
    unsafe {
        for i in 0..4 {
            (*b).p.border[i] = *c.add(i) as f32;
        }
    }
}

/// `nvnSamplerBuilderSetBorderColorui`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetBorderColorui(b: *mut SampBuilder, c: *const c_uint) {
    // SAFETY: b is the builder the game gave and c is four unsigned ints.
    unsafe {
        for i in 0..4 {
            (*b).p.border[i] = *c.add(i) as f32;
        }
    }
}

/// `nvnSamplerBuilderSetMaxAnisotropy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetMaxAnisotropy(b: *mut SampBuilder, v: f32) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).p.aniso = v };
}

/// `nvnSamplerBuilderSetLodSnap`: no equivalent here, ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetLodSnap(_b: *mut SampBuilder, _v: f32) {}

/// `nvnSamplerBuilderGetMinMagFilter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetMinMagFilter(b: *const SampBuilder, mi: *mut c_int, ma: *mut c_int) {
    // SAFETY: b is the builder the game filled and the out pointers are the caller's.
    unsafe {
        let o = &(*b).p;
        if !mi.is_null() {
            *mi = o.minf as c_int;
        }
        if !ma.is_null() {
            *ma = o.magf as c_int;
        }
    }
}

/// `nvnSamplerBuilderGetWrapMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetWrapMode(b: *const SampBuilder, s: *mut c_int, t: *mut c_int, r: *mut c_int) {
    // SAFETY: b is the builder the game filled and the out pointers are the caller's.
    unsafe {
        let o = &(*b).p;
        if !s.is_null() {
            *s = o.ws as c_int;
        }
        if !t.is_null() {
            *t = o.wt as c_int;
        }
        if !r.is_null() {
            *r = o.wr as c_int;
        }
    }
}

/// `nvnSamplerBuilderGetLodClamp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetLodClamp(b: *const SampBuilder, lo: *mut f32, hi: *mut f32) {
    // SAFETY: b is the builder the game filled and the out pointers are the caller's.
    unsafe {
        let o = &(*b).p;
        if !lo.is_null() {
            *lo = o.lod_min;
        }
        if !hi.is_null() {
            *hi = o.lod_max;
        }
    }
}

// ---- Initialize and Finalize ----

/// `nvnSamplerInitialize`. This game's SDK is 19 and built for the Switch 2, so the whole object is
/// cleared: NVNsampler is 0x30 bytes and the trailing bytes never hold stack garbage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerInitialize(s: *mut Samp, b: *const SampBuilder) -> c_uint {
    // SAFETY: s is the sampler object and b the builder the game filled.
    unsafe {
        // All 0x30 bytes of NVNsampler, as the C (the record has no bytes between its fields).
        *s = Samp { magic: MAGIC_SAMP, pad: 0, p: (*b).p };
    }
    1
}

/// `nvnSamplerFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerFinalize(s: *mut Samp) {
    // SAFETY: s is the sampler object the game gave.
    unsafe { (*s).magic = 0 };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{compare_func, mag_filter, min_filter, wrap};
    use crate::gfx::nvn::sys::SERIAL;
    use std::ptr::null_mut;

    fn fresh() -> SampBuilder {
        SampBuilder { dev: null_mut(), p: SampPar::new() }
    }

    #[test]
    fn the_defaults_are_gl_s_and_the_device_survives() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = 0x1 as *mut Dev;
        let mut b = SampBuilder { dev: d, p: SampPar { minf: 0, magf: 0, ws: 0, wt: 0, wr: 0, cmp_func: 0, lod_min: 0.0, lod_max: 0.0, aniso: 0.0, ..SampPar::new() } };
        // SAFETY: b is the test's.
        unsafe { nvnSamplerBuilderSetDefaults(&mut b) };
        assert_eq!(b.dev, d);
        assert_eq!(b.p.minf, min_filter::NEAREST_MIPMAP_LINEAR as u8);
        assert_eq!(b.p.magf, mag_filter::LINEAR as u8);
        assert_eq!((b.p.ws, b.p.wt, b.p.wr), (wrap::REPEAT as u8, wrap::REPEAT as u8, wrap::REPEAT as u8));
        assert_eq!(b.p.cmp_func, compare_func::LESS as u8);
        assert_eq!(b.p.lod_min, -1000.0);
        assert_eq!(b.p.lod_max, 1000.0);
        assert_eq!(b.p.aniso, 1.0);
        assert_eq!(b.p.lod_bias, 0.0);
        assert_eq!(b.p.border, [0.0; 4]);
    }

    #[test]
    fn the_setters_and_getters_agree() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = fresh();
        let mut mi = -1;
        let mut ma = -1;
        let mut s = -1;
        let mut t = -1;
        let mut r = -1;
        let mut lo = 0.0;
        let mut hi = 0.0;
        // SAFETY: b and the out pointers are the test's.
        unsafe {
            nvnSamplerBuilderSetDefaults(&mut b);
            nvnSamplerBuilderGetMinMagFilter(&b, &mut mi, &mut ma);
            nvnSamplerBuilderGetWrapMode(&b, &mut s, &mut t, &mut r);
            nvnSamplerBuilderGetLodClamp(&b, &mut lo, &mut hi);
        }
        assert_eq!((mi, ma), (min_filter::NEAREST_MIPMAP_LINEAR as c_int, mag_filter::LINEAR as c_int));
        assert_eq!((s, t, r), (1, 1, 1));
        assert_eq!((lo, hi), (-1000.0, 1000.0));
        // SAFETY: b is the test's.
        unsafe {
            nvnSamplerBuilderSetMinMagFilter(&mut b, min_filter::NEAREST, mag_filter::NEAREST);
            nvnSamplerBuilderSetWrapMode(&mut b, 2, 3, 4);
            nvnSamplerBuilderSetLodClamp(&mut b, -2.5, 7.5);
            nvnSamplerBuilderSetLodBias(&mut b, 0.25);
            nvnSamplerBuilderSetCompare(&mut b, 1, compare_func::EQUAL);
            nvnSamplerBuilderSetMaxAnisotropy(&mut b, 8.0);
            nvnSamplerBuilderSetLodSnap(&mut b, 1.0);
            nvnSamplerBuilderGetMinMagFilter(&b, &mut mi, &mut ma);
            nvnSamplerBuilderGetWrapMode(&b, &mut s, &mut t, &mut r);
            nvnSamplerBuilderGetLodClamp(&b, &mut lo, &mut hi);
        }
        assert_eq!((mi, ma), (min_filter::NEAREST as c_int, mag_filter::NEAREST as c_int));
        assert_eq!((s, t, r), (2, 3, 4));
        assert_eq!((lo, hi), (-2.5, 7.5));
        assert_eq!(b.p.lod_bias, 0.25);
        assert_eq!(b.p.cmp_mode, 1);
        assert_eq!(b.p.cmp_func, compare_func::EQUAL as u8);
        assert_eq!(b.p.aniso, 8.0);
    }

    #[test]
    fn an_integer_border_colour_is_converted_not_reinterpreted() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = fresh();
        let ci = [1i32, 0, -1, 255];
        let cu = [0u32, 1, 2, 0xffff_ffff];
        let cf = [0.5f32, 0.25, 0.125, 1.0];
        // SAFETY: b and the colours are the test's.
        unsafe {
            nvnSamplerBuilderSetDefaults(&mut b);
            nvnSamplerBuilderSetBorderColori(&mut b, ci.as_ptr());
        }
        assert_eq!(b.p.border, [1.0, 0.0, -1.0, 255.0]);
        // SAFETY: b and cu are the test's.
        unsafe { nvnSamplerBuilderSetBorderColorui(&mut b, cu.as_ptr()) };
        assert_eq!(b.p.border, [0.0, 1.0, 2.0, 4294967295.0]);
        // SAFETY: b and cf are the test's.
        unsafe { nvnSamplerBuilderSetBorderColor(&mut b, cf.as_ptr()) };
        assert_eq!(b.p.border, cf);
    }

    #[test]
    fn initialize_clears_the_whole_object_and_copies_the_parameters() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = fresh();
        let ci = [1i32, 2, 3, 4];
        let mut s = Samp { magic: 0xdead_beef, pad: 0xfeed_face, p: SampPar::new() };
        // SAFETY: s, b and ci are the test's.
        assert_eq!(
            unsafe {
                nvnSamplerBuilderSetDefaults(&mut b);
                nvnSamplerBuilderSetBorderColori(&mut b, ci.as_ptr());
                nvnSamplerInitialize(&mut s, &b)
            },
            1
        );
        assert_eq!(s.magic, MAGIC_SAMP);
        assert_eq!(s.pad, 0, "the whole object is cleared");
        assert_eq!(s.p, b.p);
        assert_eq!(s.p.border, [1.0, 2.0, 3.0, 4.0]);
        // SAFETY: s is the test's.
        unsafe { nvnSamplerFinalize(&mut s) };
        assert_eq!(s.magic, 0);
        assert_eq!(s.p, b.p, "Finalize clears the magic only");
    }
}
