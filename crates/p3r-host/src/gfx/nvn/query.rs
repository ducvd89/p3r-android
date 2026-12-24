//! The getters, the setters that only change an object and the debug labels of the newer SDK's
//! interfaces: the queries of the samplers, the textures, the views, the builders, the states, the
//! device, the window and the command buffer.
//!
//! They only read and write the object itself and record no commands. Where the host has no matching
//! capability (a texture's channel swizzle, the depth / stencil sampling mode, a sampler's reduction)
//! the first occurrence logs one line and the call returns normally.
//!
//! An out pointer is written only where the C tests it; the rest are the C's own unconditional writes.

use super::obj::{
    ds_mode, face, swizzle, BlendSt, BufBuilder, ChMaskSt, Cmd, ColorSt, Dev, DsSt, EvBuilder, MsSt, Pool, PolySt, Prog, Queue,
    QueueBuilder, Samp, SampBuilder, SampPar, ShaderData, Tex, TexBuilder, View, Win, WinBuilder,
};
use super::program;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The guest's clock in nanoseconds; off Android and in the tests the host's monotonic clock stands in.
/// `crate::clock` is built only for the Android release, so the tests take the other branch.
fn guest_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::clock::guest_ns()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: an out parameter.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
    }
}

/// `shader_data_ext`: an `NVNshaderData` plus one 8-byte extension field.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ShaderDataExt {
    pub data: u64,
    pub control: *const c_void,
    pub ext: u64,
}

/// `prog_builder_t`: NVN2 builds a program from a builder that only keeps the caller's
/// array, which the game keeps until it initializes the program.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProgBuilder {
    pub dev: *mut Dev,
    pub sd: *const ShaderData,
    pub n: c_int,
}

/// `NVNcounterData`: the host reads only the timestamp.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CounterData {
    pub counter: u64,
    pub timestamp: u64,
}

/// `B(x)`: a Switch caller does not extend a boolean parameter, so only its low 8 bits are looked at.
fn b(x: u32) -> bool {
    x & 0xff != 0
}

/// C's `%#llx`: a plain 0 for zero.
fn hx(v: u64) -> String {
    if v == 0 { String::from("0") } else { format!("{v:#x}") }
}

/// `ONCE_LOG`: one line for the whole run, not one per object.
macro_rules! once_log {
    ($at:expr, $($a:tt)*) => {
        if $at.swap(1, Relaxed) == 0 { crate::log!("[nvn] {}", ::core::format_args!($($a)*)); }
    };
}

static SWZ_BUILDER: AtomicU64 = AtomicU64::new(0);
static SWZ_VIEW: AtomicU64 = AtomicU64::new(0);
static EXT_FIELD: AtomicU64 = AtomicU64::new(0);
static NUM_ACTIVE: AtomicU64 = AtomicU64::new(0);
static WINDOW_NUM_ACTIVE: AtomicU64 = AtomicU64::new(0);
static SAMPLE_SHADING: AtomicU64 = AtomicU64::new(0);

// ---- samplers ----

/// `nvnSamplerBuilderSetReductionFilter`: no Metal or Vulkan equivalent before Metal 26's sampler
/// reduction mode; kept in the builder so the getter answers it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderSetReductionFilter(b: *mut SampBuilder, r: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).p.reduction = r as u8 };
}

/// `nvnSamplerSetDebugLabel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerSetDebugLabel(_s: *mut Samp, _l: *const c_char) {}

/// `SP(s)`: the sampler's parameters.
fn sp(s: *const Samp) -> *const SampPar {
    // SAFETY: s is the sampler object the game gave.
    unsafe { &raw const (*s).p }
}

/// `nvnSamplerGetMinMagFilter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetMinMagFilter(s: *const Samp, mi: *mut c_int, ma: *mut c_int) {
    // SAFETY: s is the sampler object and the out pointers are the caller's.
    unsafe {
        let o = &*sp(s);
        *mi = o.minf as c_int;
        *ma = o.magf as c_int;
    }
}

/// `nvnSamplerGetWrapMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetWrapMode(s: *const Samp, a: *mut c_int, b: *mut c_int, c: *mut c_int) {
    // SAFETY: s is the sampler object and the out pointers are the caller's.
    unsafe {
        let o = &*sp(s);
        *a = o.ws as c_int;
        *b = o.wt as c_int;
        *c = o.wr as c_int;
    }
}

/// `nvnSamplerGetLodClamp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetLodClamp(s: *const Samp, lo: *mut f32, hi: *mut f32) {
    // SAFETY: s is the sampler object and the out pointers are the caller's.
    unsafe {
        let o = &*sp(s);
        *lo = o.lod_min;
        *hi = o.lod_max;
    }
}

/// `nvnSamplerGetLodBias`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetLodBias(s: *const Samp) -> f32 {
    // SAFETY: s is the sampler object.
    unsafe { (*sp(s)).lod_bias }
}

/// `nvnSamplerGetCompare`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetCompare(s: *const Samp, m: *mut c_int, f: *mut c_int) {
    // SAFETY: s is the sampler object and the out pointers are the caller's.
    unsafe {
        let o = &*sp(s);
        *m = o.cmp_mode as c_int;
        *f = o.cmp_func as c_int;
    }
}

/// `nvnSamplerGetBorderColor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetBorderColor(s: *const Samp, c: *mut f32) {
    // SAFETY: s is the sampler object and c holds four floats.
    unsafe { std::ptr::copy_nonoverlapping((*sp(s)).border.as_ptr(), c, 4) };
}

/// `nvnSamplerGetMaxAnisotropy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetMaxAnisotropy(s: *const Samp) -> f32 {
    // SAFETY: s is the sampler object.
    unsafe { (*sp(s)).aniso }
}

/// `nvnSamplerGetReductionFilter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerGetReductionFilter(s: *const Samp) -> c_int {
    // SAFETY: s is the sampler object.
    unsafe { (*sp(s)).reduction as c_int }
}

/// `nvnSamplerBuilderGetLodBias`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetLodBias(b: *const SampBuilder) -> f32 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).p.lod_bias }
}

/// `nvnSamplerBuilderGetCompare`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetCompare(b: *const SampBuilder, m: *mut c_int, f: *mut c_int) {
    // SAFETY: b is the builder the game filled and the out pointers are the caller's.
    unsafe {
        let o = &(*b).p;
        *m = o.cmp_mode as c_int;
        *f = o.cmp_func as c_int;
    }
}

/// `nvnSamplerBuilderGetBorderColor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetBorderColor(b: *const SampBuilder, c: *mut f32) {
    // SAFETY: b is the builder the game filled and c holds four floats.
    unsafe { std::ptr::copy_nonoverlapping((*b).p.border.as_ptr(), c, 4) };
}

/// `nvnSamplerBuilderGetBorderColori`: what SetBorderColori stored, as numbers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetBorderColori(b: *const SampBuilder, c: *mut c_int) {
    // SAFETY: b is the builder the game filled and c holds four ints.
    unsafe {
        for i in 0..4 {
            *c.add(i) = (*b).p.border[i] as c_int;
        }
    }
}

/// `nvnSamplerBuilderGetBorderColorui`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetBorderColorui(b: *const SampBuilder, c: *mut c_uint) {
    // SAFETY: b is the builder the game filled and c holds four unsigned ints.
    unsafe {
        for i in 0..4 {
            *c.add(i) = (*b).p.border[i] as c_uint;
        }
    }
}

/// `nvnSamplerBuilderGetMaxAnisotropy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetMaxAnisotropy(b: *const SampBuilder) -> f32 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).p.aniso }
}

/// `nvnSamplerBuilderGetReductionFilter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetReductionFilter(b: *const SampBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).p.reduction as c_int }
}

/// `nvnSamplerBuilderGetLodSnap`: SetLodSnap is ignored, so the default, 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerBuilderGetLodSnap(_b: *const SampBuilder) -> f32 {
    0.0
}

/// `nvnSamplerCompare`: whether two samplers have the same state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerCompare(a: *const Samp, b: *const Samp) -> c_uint {
    // SAFETY: a and b are sampler objects.
    let (x, y) = unsafe { (&*sp(a), &*sp(b)) };
    c_uint::from(
        x.minf == y.minf
            && x.magf == y.magf
            && x.ws == y.ws
            && x.wt == y.wt
            && x.wr == y.wr
            && x.cmp_mode == y.cmp_mode
            && x.cmp_func == y.cmp_func
            && x.reduction == y.reduction
            && x.lod_min == y.lod_min
            && x.lod_max == y.lod_max
            && x.lod_bias == y.lod_bias
            && x.aniso == y.aniso
            // (the bytes, as the C: a NaN equals itself and the two zeros differ)
            && x.border.map(f32::to_bits) == y.border.map(f32::to_bits),
    )
}

// ---- the texture builder, the texture and the view ----

/// `nvnTextureBuilderSetSize2D`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetSize2D(b: *mut TexBuilder, w: c_int, h: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).d.width = w as u32;
        (*b).d.height = h as u32;
        (*b).d.depth = 1;
    }
}

/// `nvnTextureBuilderSetSize3D`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetSize3D(b: *mut TexBuilder, w: c_int, h: c_int, d: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).d.width = w as u32;
        (*b).d.height = h as u32;
        (*b).d.depth = d as u32;
    }
}

/// `nvnTextureBuilderSetSwizzle`: three bits a channel, and one line when it is not the identity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetSwizzle(b: *mut TexBuilder, r: c_int, g: c_int, bl: c_int, a: c_int) {
    // SAFETY: b is the builder the game gave.
    let o = unsafe { &mut *b };
    o.mark_set_swz();
    o.swz = ((r & 7) as u16) | ((g & 7) as u16) << 3 | ((bl & 7) as u16) << 6 | ((a & 7) as u16) << 9;
    if r != swizzle::R || g != swizzle::G || bl != swizzle::B || a != swizzle::A {
        once_log!(
            SWZ_BUILDER,
            "TextureBuilderSetSwizzle not identity ({r} {g} {bl} {a}): remapped with a Metal view when sampling"
        );
    }
}

/// `nvnTextureBuilderSetDepthStencilMode`: the texture reads the stencil of its depth-stencil storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetDepthStencilMode(b: *mut TexBuilder, m: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).mark_stencil(m == ds_mode::STENCIL) };
}

/// `nvnTextureBuilderGetStorageClass`: the host has none, 0 as for the builder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetStorageClass(_b: *const TexBuilder) -> c_int {
    0
}

/// `nvnTextureGetSwizzle`: the texture's channel mapping, identity R G B A when unset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetSwizzle(t: *const Tex, r: *mut c_int, g: *mut c_int, b: *mut c_int, a: *mut c_int) {
    // SAFETY: t is the texture object and the out pointers are the caller's or null.
    let w = super::obj::tex_swz(unsafe { &*t });
    if !r.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *r = (w & 7) as c_int };
    }
    if !g.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *g = (w >> 3 & 7) as c_int };
    }
    if !b.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *b = (w >> 6 & 7) as c_int };
    }
    if !a.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *a = (w >> 9 & 7) as c_int };
    }
}

/// `nvnTextureGetStorageClass`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetStorageClass(_t: *const Tex) -> c_int {
    0
}

/// `nvnTextureBuilderGetZCullStorageSize`: as for the texture.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetZCullStorageSize(b: *const TexBuilder) -> usize {
    // SAFETY: b is the builder the game filled.
    super::texture::zcull_size(&unsafe { &*b }.d)
}

/// `nvnTextureBuilderSetPackagedTextureData`: NVN copies it into the texture storage at Initialize.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetPackagedTextureData(b: *mut TexBuilder, data: *const c_void) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).pkg_data = data };
}

/// `nvnTextureGetFormat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetFormat(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.format as c_int }
}

/// `nvnTextureGetTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetTarget(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.target as c_int }
}

/// `nvnTextureSetDebugLabel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureSetDebugLabel(_t: *mut Tex, _s: *const c_char) {}

/// `nvnTextureViewGetLevels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetLevels(v: *const View, base: *mut c_int, n: *mut c_int) -> c_uint {
    // SAFETY: v is the view object and the out pointers are the caller's.
    unsafe {
        let w = &*v;
        *base = i32::from(w.base_level);
        *n = i32::from(w.nlevels);
        c_uint::from(w.set_levels())
    }
}

/// `nvnTextureViewGetTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetTarget(v: *const View, t: *mut c_int) -> c_uint {
    // SAFETY: v is the view object and t is the caller's.
    unsafe {
        let w = &*v;
        *t = w.target as c_int;
        c_uint::from(w.set_target())
    }
}

/// `nvnTextureViewSetDepthStencilMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetDepthStencilMode(v: *mut View, m: c_int) {
    // SAFETY: v is the view object.
    unsafe {
        (*v).mark_set_dsmode();
        (*v).set_dsmode_to(m as u8);
    }
}

/// `nvnTextureViewSetSwizzle`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetSwizzle(v: *mut View, r: c_int, g: c_int, bl: c_int, a: c_int) {
    // SAFETY: v is the view object.
    let w = unsafe { &mut *v };
    w.mark_set_swizzle();
    w.swz = [r as u8, g as u8, bl as u8, a as u8];
    if r != swizzle::R || g != swizzle::G || bl != swizzle::B || a != swizzle::A {
        once_log!(
            SWZ_VIEW,
            "TextureViewSetSwizzle not identity ({r} {g} {bl} {a}): remapped with a Metal view when sampling"
        );
    }
}

/// `nvnTextureViewGetFormat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetFormat(v: *const View, f: *mut c_int) -> c_uint {
    // SAFETY: v is the view object and f is the caller's or null.
    unsafe {
        let w = &*v;
        if !f.is_null() {
            *f = w.format as c_int;
        }
        c_uint::from(w.set_format())
    }
}

/// `nvnTextureViewGetDepthStencilMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetDepthStencilMode(v: *const View, m: *mut c_int) -> c_uint {
    // SAFETY: v is the view object and m is the caller's or null.
    unsafe {
        let w = &*v;
        if !m.is_null() {
            *m = w.dsmode() as c_int;
        }
        c_uint::from(w.set_dsmode())
    }
}

/// `nvnTextureViewGetSwizzle`: the mapping the view was given, or the identity when it was not.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetSwizzle(v: *const View, r: *mut c_int, g: *mut c_int, b: *mut c_int, a: *mut c_int) -> c_uint {
    // SAFETY: v is the view object and the out pointers are the caller's or null.
    let w = unsafe { &*v };
    let o = [r, g, b, a];
    for (c, out) in o.iter().copied().enumerate() {
        if !out.is_null() {
            // SAFETY: the caller's out pointer.
            unsafe {
                *out = if w.set_swizzle() {
                    i32::from(w.swz[c])
                } else {
                    swizzle::R as c_int + c as c_int
                }
            };
        }
    }
    c_uint::from(w.set_swizzle())
}

/// `nvnTextureGetDepthStencilMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetDepthStencilMode(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    c_int::from(unsafe { (*t).stencil() } as c_int * ds_mode::STENCIL)
}

// ---- the color, channel mask, blend, polygon, depth stencil and multisample states ----

/// `nvnColorStateSetAlphaTest`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateSetAlphaTest(s: *mut ColorSt, f: c_int) {
    // SAFETY: s is the game's color state object.
    unsafe { (*s).set_alpha_func(f as u32) };
}

/// `nvnColorStateSetLogicOp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateSetLogicOp(s: *mut ColorSt, op: c_int) {
    // SAFETY: s is the game's color state object.
    unsafe { (*s).set_logic_op(op as u32) };
}

/// `nvnColorStateGetBlendEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateGetBlendEnable(s: *const ColorSt, i: c_int) -> c_uint {
    // SAFETY: s is the game's color state object.
    c_uint::from(unsafe { (*s).blend_en_bit(i as u32) })
}

/// `nvnColorStateGetAlphaTest`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateGetAlphaTest(s: *const ColorSt) -> c_int {
    // SAFETY: s is the game's color state object.
    unsafe { (*s).alpha_func() as c_int }
}

/// `nvnColorStateGetLogicOp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnColorStateGetLogicOp(s: *const ColorSt) -> c_int {
    // SAFETY: s is the game's color state object.
    unsafe { (*s).logic_op() as c_int }
}

/// `nvnChannelMaskStateGetChannelMask`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnChannelMaskStateGetChannelMask(s: *const ChMaskSt, i: c_int, r: *mut u8, g: *mut u8, b: *mut u8, a: *mut u8) {
    // SAFETY: s is the game's channel mask object and the out pointers are the caller's.
    let m = unsafe { (*s).channel(i as u32) };
    if !r.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *r = u8::from(m & 1 != 0) };
    }
    if !g.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *g = u8::from(m & 2 != 0) };
    }
    if !b.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *b = u8::from(m & 4 != 0) };
    }
    if !a.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *a = u8::from(m & 8 != 0) };
    }
}

/// `nvnBlendStateGetBlendTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetBlendTarget(s: *const BlendSt) -> c_int {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).target() as c_int }
}

/// `nvnBlendStateGetBlendFunc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetBlendFunc(s: *const BlendSt, sr: *mut c_int, dr: *mut c_int, sa: *mut c_int, da: *mut c_int) {
    // SAFETY: s is the game's blend state object and the out pointers are the caller's or null.
    let o = unsafe { &*s };
    if !sr.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *sr = o.src_rgb() as c_int };
    }
    if !dr.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *dr = o.dst_rgb() as c_int };
    }
    if !sa.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *sa = o.src_a() as c_int };
    }
    if !da.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *da = o.dst_a() as c_int };
    }
}

/// `nvnBlendStateGetBlendEquation`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetBlendEquation(s: *const BlendSt, er: *mut c_int, ea: *mut c_int) {
    // SAFETY: s is the game's blend state object and the out pointers are the caller's or null.
    let o = unsafe { &*s };
    if !er.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *er = o.eq_rgb() as c_int };
    }
    if !ea.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *ea = o.eq_a() as c_int };
    }
}

/// `nvnBlendStateGetAdvancedMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetAdvancedMode(s: *const BlendSt) -> c_int {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).adv() as c_int }
}

/// `nvnBlendStateGetAdvancedPremultipliedSrc`: the source is not premultiplied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetAdvancedPremultipliedSrc(s: *const BlendSt) -> c_uint {
    // SAFETY: s is the game's blend state object.
    c_uint::from(unsafe { (*s).adv_npm_bit() } == 0)
}

/// `nvnBlendStateGetAdvancedOverlap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBlendStateGetAdvancedOverlap(s: *const BlendSt) -> c_int {
    // SAFETY: s is the game's blend state object.
    unsafe { (*s).adv_ovl() as c_int }
}

/// `nvnPolygonStateGetCullFace`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateGetCullFace(s: *const PolySt) -> c_int {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).cull() as c_int }
}

/// `nvnPolygonStateGetFrontFace`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateGetFrontFace(s: *const PolySt) -> c_int {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).front() as c_int }
}

/// `nvnPolygonStateGetPolygonMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateGetPolygonMode(s: *const PolySt) -> c_int {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).mode() as c_int }
}

/// `nvnPolygonStateGetPolygonOffsetEnables`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnPolygonStateGetPolygonOffsetEnables(s: *const PolySt) -> c_int {
    // SAFETY: s is the game's polygon state object.
    unsafe { (*s).offset_en() as c_int }
}

/// `nvnDepthStencilStateGetDepthTestEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetDepthTestEnable(s: *const DsSt) -> c_uint {
    // SAFETY: s is the game's depth stencil state object.
    c_uint::from(unsafe { (*s).dt() } != 0)
}

/// `nvnDepthStencilStateGetDepthWriteEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetDepthWriteEnable(s: *const DsSt) -> c_uint {
    // SAFETY: s is the game's depth stencil state object.
    c_uint::from(unsafe { (*s).dw() } != 0)
}

/// `nvnDepthStencilStateGetDepthFunc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetDepthFunc(s: *const DsSt) -> c_int {
    // SAFETY: s is the game's depth stencil state object.
    unsafe { (*s).df() as c_int }
}

/// `nvnDepthStencilStateGetStencilTestEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetStencilTestEnable(s: *const DsSt) -> c_uint {
    // SAFETY: s is the game's depth stencil state object.
    c_uint::from(unsafe { (*s).st() } != 0)
}

/// `nvnDepthStencilStateGetStencilFunc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetStencilFunc(s: *const DsSt, f: c_int) -> c_int {
    // SAFETY: s is the game's depth stencil state object.
    let o = unsafe { &*s };
    if f == face::BACK { o.sf_b() as c_int } else { o.sf_f() as c_int }
}

/// `nvnDepthStencilStateGetStencilOp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDepthStencilStateGetStencilOp(s: *const DsSt, f: c_int, fail: *mut c_int, zfail: *mut c_int, zpass: *mut c_int) {
    // SAFETY: s is the game's depth stencil state object and the out pointers are the caller's or null.
    let o = unsafe { &*s };
    let back = f == face::BACK;
    if !fail.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *fail = if back { o.fail_b() } else { o.fail_f() } as c_int };
    }
    if !zfail.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *zfail = if back { o.zfail_b() } else { o.zfail_f() } as c_int };
    }
    if !zpass.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *zpass = if back { o.zpass_b() } else { o.zpass_f() } as c_int };
    }
}

/// `nvnMultisampleStateSetAlphaToCoverageDither`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetAlphaToCoverageDither(s: *mut MsSt, e: u32) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).a2c_dither = c_uint::from(b(e)) as u8 };
}

/// `nvnMultisampleStateSetRasterSamples`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetRasterSamples(s: *mut MsSt, n: c_int) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).raster_samples = n as u8 };
}

/// `nvnMultisampleStateSetCoverageModulationMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetCoverageModulationMode(s: *mut MsSt, m: c_int) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).cov_mod = m as u8 };
}

/// `nvnMultisampleStateSetCoverageToColorEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetCoverageToColorEnable(s: *mut MsSt, e: u32) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).cov2color_en = c_uint::from(b(e)) as u8 };
}

/// `nvnMultisampleStateSetCoverageToColorOutput`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetCoverageToColorOutput(s: *mut MsSt, i: c_int) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).cov2color_out = i as u8 };
}

/// `nvnMultisampleStateSetSampleLocationsGridEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateSetSampleLocationsGridEnable(s: *mut MsSt, e: u32) {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).sl_grid = c_uint::from(b(e)) as u8 };
}

/// `nvnMultisampleStateGetAlphaToCoverageEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetAlphaToCoverageEnable(s: *const MsSt) -> c_uint {
    // SAFETY: s is the game's multisample state object.
    c_uint::from(unsafe { (*s).a2c })
}

/// `nvnMultisampleStateGetAlphaToCoverageDither`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetAlphaToCoverageDither(s: *const MsSt) -> c_uint {
    // SAFETY: s is the game's multisample state object.
    c_uint::from(unsafe { (*s).a2c_dither })
}

/// `nvnMultisampleStateGetRasterSamples`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetRasterSamples(s: *mut MsSt) -> c_int {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).raster_samples as c_int }
}

/// `nvnMultisampleStateGetCoverageModulationMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetCoverageModulationMode(s: *const MsSt) -> c_int {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).cov_mod as c_int }
}

/// `nvnMultisampleStateGetCoverageToColorEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetCoverageToColorEnable(s: *const MsSt) -> c_uint {
    // SAFETY: s is the game's multisample state object.
    c_uint::from(unsafe { (*s).cov2color_en })
}

/// `nvnMultisampleStateGetCoverageToColorOutput`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetCoverageToColorOutput(s: *const MsSt) -> c_int {
    // SAFETY: s is the game's multisample state object.
    unsafe { (*s).cov2color_out as c_int }
}

/// `nvnMultisampleStateGetSampleLocationsEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetSampleLocationsEnable(s: *const MsSt) -> c_uint {
    // SAFETY: s is the game's multisample state object.
    c_uint::from(unsafe { (*s).sl_en })
}

/// `nvnMultisampleStateGetSampleLocationsGridEnable`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMultisampleStateGetSampleLocationsGridEnable(s: *const MsSt) -> c_uint {
    // SAFETY: s is the game's multisample state object.
    c_uint::from(unsafe { (*s).sl_grid })
}

// ---- the builders' pool and size queries ----

/// `nvnBufferBuilderGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderGetSize(b: *const BufBuilder) -> u64 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).size }
}

/// `nvnBufferBuilderGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderGetMemoryOffset(b: *const BufBuilder) -> i64 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).off }
}

/// `nvnBufferBuilderGetMemoryPool`: the pool's address, as `nvnTextureGetMemoryPool` does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnBufferBuilderGetMemoryPool(b: *const BufBuilder) -> *mut Pool {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).pool.cast_mut() }
}

/// `nvnTextureBuilderGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetMemoryPool(b: *const TexBuilder) -> *mut Pool {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).pool }
}

/// `nvnTextureBuilderGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetMemoryOffset(b: *const TexBuilder) -> i64 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).off }
}

/// `nvnEventBuilderGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventBuilderGetMemoryPool(b: *const EvBuilder) -> *mut Pool {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).pool.cast_mut() }
}

/// `nvnEventBuilderGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnEventBuilderGetMemoryOffset(b: *const EvBuilder) -> i64 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).off }
}

/// `nvnTextureBuilderGetTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetTarget(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.target as c_int }
}

/// `nvnTextureBuilderGetWidth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetWidth(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.width as c_int }
}

/// `nvnTextureBuilderGetHeight`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetHeight(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.height as c_int }
}

/// `nvnTextureBuilderGetDepth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetDepth(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.depth as c_int }
}

/// `nvnTextureBuilderGetLevels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetLevels(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.levels as c_int }
}

/// `nvnTextureBuilderGetFormat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetFormat(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.format as c_int }
}

/// `nvnTextureBuilderGetDepthStencilMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetDepthStencilMode(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    c_int::from(unsafe { (*b).stencil() } as c_int * ds_mode::STENCIL)
}

/// `nvnTextureBuilderGetSamples`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetSamples(b: *const TexBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.samples as c_int }
}

/// `nvnTextureBuilderGetStride`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetStride(b: *const TexBuilder) -> i64 {
    // SAFETY: b is the builder the game filled.
    i64::from(unsafe { (*b).d.stride })
}

// ---- the queue, the debugger and the device's handles ----

/// `nvnQueueBuilderSetQueuePriority`: the host has one queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetQueuePriority(_b: *mut QueueBuilder, _prio: c_int) {}

/// `nvnSetExternalDebuggerEnabledNVX`: the host has no debugger to attach.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSetExternalDebuggerEnabledNVX(_enable: c_uint) {}

/// `nvnDeviceGetTextureHandle`: texture id | sampler id << 20, the encoding of the separate handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetTextureHandle(_d: *const Dev, tex: c_int, samp: c_int) -> u64 {
    u64::from(tex as u32) | u64::from(samp as u32) << 20
}

/// `nvnDeviceGetTexelFetchHandle`: a fetch reads the texture descriptor and no sampler.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetTexelFetchHandle(_d: *const Dev, tex: c_int) -> u64 {
    u64::from(tex as u32)
}

/// `nvnDeviceGetTimestampInNanoseconds`: the counter's ticks on the guest's clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetTimestampInNanoseconds(_d: *const Dev, c: *const CounterData) -> u64 {
    // SAFETY: c is the counter data the game gave.
    timestamp_to_ns(unsafe { (*c).timestamp })
}

/// `nvnDeviceGetCurrentTimestampInNanoseconds`: the same clock as the counter timestamps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetCurrentTimestampInNanoseconds(_d: *const Dev) -> u64 {
    guest_ns()
}

/// `nvnDeviceRegisterFastClearColor`: a fast clear value is only a hint to the Tegra hardware.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceRegisterFastClearColor(_d: *mut Dev, _c: *const f32, _f: c_int) -> c_uint {
    1
}

/// `nvnDeviceRegisterFastClearDepth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceRegisterFastClearDepth(_d: *mut Dev, _v: f32) -> c_uint {
    1
}

/// `nvnDeviceSetIntermediateShaderCache`: the host compiles nothing at run time.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceSetIntermediateShaderCache(_d: *mut Dev, _n: c_int) {}

/// `nvnQueueSetDebugLabel`: only for NVN debugging tools, unused by the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueSetDebugLabel(_q: *mut Queue, _s: *const c_char) {}

/// `nvnProgramSetDebugLabel`: only for NVN debugging tools, unused by the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramSetDebugLabel(_p: *mut Prog, _s: *const c_char) {}

// ---- the window ----

/// `nvnWindowSetDebugLabel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowSetDebugLabel(_w: *mut Win, _s: *const c_char) {}

/// `nvnWindowBuilderSetNumActiveTextures`: the host rotates through the SetTextures count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetNumActiveTextures(_b: *mut WinBuilder, n: c_int) {
    once_log!(NUM_ACTIVE, "WindowBuilderSetNumActiveTextures {n} (the host rotates through the SetTextures count)");
}

/// `nvnWindowSetNumActiveTextures`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowSetNumActiveTextures(_w: *mut Win, n: c_int) {
    once_log!(WINDOW_NUM_ACTIVE, "WindowSetNumActiveTextures {n} (the host rotates through the SetTextures count)");
}

// ---- the command buffer's memory ----

/// `nvnCommandBufferSetDebugLabel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetDebugLabel(_c: *mut Cmd, _s: *const c_char) {}

/// `nvnCommandBufferGetCommandMemoryUsed`: the bytes written in this recording, 0 without one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetCommandMemoryUsed(c: *const Cmd) -> u64 {
    // SAFETY: c is the command buffer object the game gave.
    let m = unsafe { &*c };
    if m.begin.is_null() { 0 } else { m.used }
}

/// `nvnCommandBufferGetControlMemoryUsed`: the host records no control-memory entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetControlMemoryUsed(_c: *const Cmd) -> u64 {
    0
}

/// `nvnCommandBufferGetControlMemoryFree`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetControlMemoryFree(c: *const Cmd) -> usize {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { (*c).ctl_size }
}

/// `nvnCommandBufferGetControlMemorySize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetControlMemorySize(c: *const Cmd) -> usize {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { (*c).ctl_size }
}

/// `nvnCommandBufferGetCommandMemoryFree`: what is left in the current segment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetCommandMemoryFree(c: *const Cmd) -> usize {
    // SAFETY: c is the command buffer object the game gave.
    let m = unsafe { &*c };
    if m.cur.is_null() || m.end <= m.cur { 0 } else { (m.end as usize).wrapping_sub(m.cur as usize) }
}

/// `nvnCommandBufferGetCommandMemorySize`: as in NVN, size = used + free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferGetCommandMemorySize(c: *const Cmd) -> u64 {
    // SAFETY: c is the command buffer object the game gave.
    let m = unsafe { &*c };
    let used = if m.begin.is_null() { 0 } else { m.used };
    let free = if m.cur.is_null() || m.end <= m.cur { 0 } else { (m.end as usize).wrapping_sub(m.cur as usize) };
    used + free as u64
}

/// `nvnCommandBufferSetCommandMemoryCallbackEnabled`: the switch is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetCommandMemoryCallbackEnabled(_c: *mut Cmd, _on: u32) {}

// ---- the program's extended shaders and its builder ----

/// `nvnProgramSetShadersExt`: each stage is an `NVNshaderData` plus one 8-byte extension field the host
/// does not use; converted to plain stages and handed to SetShaders.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramSetShadersExt(p: *mut Prog, n: c_int, sd: *const ShaderDataExt) -> c_uint {
    if n < 0 || n > 6 {
        crate::log!("[RED] ProgramSetShadersExt stage count {n}");
        return 0;
    }
    let n = n as usize;
    let mut plain = [ShaderData::default(); 6];
    // SAFETY: sd is an array of n stages and plain holds 6.
    unsafe {
        // (n 0: sd may be null, which no slice may be made from)
        let sd = if n == 0 { &[][..] } else { std::slice::from_raw_parts(sd, n) };
        for (i, s) in sd.iter().enumerate() {
            plain[i].data = s.data;
            plain[i].control = s.control;
            if s.ext != 0 {
                once_log!(EXT_FIELD, "ProgramSetShadersExt extension field nonzero ({}): unused by the host", hx(s.ext));
            }
        }
    }
    program::nvnProgramSetShaders(p, n as c_int, plain.as_ptr())
}

/// `nvnProgramBuilderSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramBuilderSetDefaults(b: *mut ProgBuilder) {
    // SAFETY: b is the builder the game gave; every field is valid as zero bytes, the padding is cleared too.
    unsafe { b.write_bytes(0, 1) };
}

/// `nvnProgramBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramBuilderSetDevice(b: *mut ProgBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnProgramBuilderSetShaders`: the builder only keeps the caller's array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramBuilderSetShaders(b: *mut ProgBuilder, n: c_int, sd: *const ShaderData) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).n = n;
        (*b).sd = sd;
    }
}

/// `nvnProgramInitializeFromBuilder`: Initialize, then SetShaders when there are stages.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramInitializeFromBuilder(p: *mut Prog, b: *const ProgBuilder) -> c_uint {
    // SAFETY: b is the builder the game filled.
    let o = unsafe { &*b };
    c_uint::from(program::nvnProgramInitialize(p, o.dev) != 0 && (o.n == 0 || program::nvnProgramSetShaders(p, o.n, o.sd) != 0))
}

/// `nvnQueueBuilderSetPrimaryQueue`: every queue's submits run in order on the host's one queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueBuilderSetPrimaryQueue(_b: *mut QueueBuilder, _primary: *mut Queue) {}

/// `nvnProgramSetSampleShading`: Metal shades per sample only where the shader reads the sample index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramSetSampleShading(_p: *mut Prog, mode: c_int) -> c_uint {
    once_log!(SAMPLE_SHADING, "nvnProgramSetSampleShading mode {mode}: Metal shades per sample only where the shader reads the sample index");
    1
}

// ---- the timestamps ----

/// `nvn_timestamp_to_ns`: 614.4 MHz ticks to nanoseconds, the product in 128 bits.
pub fn timestamp_to_ns(ticks: u64) -> u64 {
    ((ticks as u128).wrapping_mul(625) / 384) as u64
}

/// `nvn_timestamp_from_ns`: nanoseconds to ticks.
pub fn timestamp_from_ns(ns: u64) -> u64 {
    ((ns as u128).wrapping_mul(384) / 625) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj;
    use crate::gfx::nvn::sampler::{
        nvnSamplerBuilderSetBorderColor, nvnSamplerBuilderSetCompare, nvnSamplerBuilderSetLodBias, nvnSamplerBuilderSetLodClamp,
        nvnSamplerBuilderSetDefaults, nvnSamplerBuilderSetMaxAnisotropy, nvnSamplerBuilderSetMinMagFilter, nvnSamplerBuilderSetWrapMode,
    };
    use crate::gfx::nvn::state::{
        nvnBlendStateSetAdvancedMode, nvnBlendStateSetAdvancedOverlap, nvnBlendStateSetAdvancedPremultipliedSrc,
        nvnBlendStateSetBlendEquation, nvnBlendStateSetBlendFunc, nvnBlendStateSetBlendTarget, nvnChannelMaskStateSetChannelMask,
        nvnColorStateSetBlendEnable, nvnDepthStencilStateSetDepthFunc, nvnDepthStencilStateSetDepthTestEnable,
        nvnDepthStencilStateSetDepthWriteEnable, nvnDepthStencilStateSetStencilFunc, nvnDepthStencilStateSetStencilOp,
        nvnDepthStencilStateSetStencilTestEnable, nvnPolygonStateSetCullFace, nvnPolygonStateSetFrontFace, nvnPolygonStateSetPolygonMode,
        nvnPolygonStateSetPolygonOffsetEnables,
    };
    use crate::gfx::nvn::texture::{
        nvnTextureBuilderSetDefaults, nvnTextureBuilderSetFormat, nvnTextureBuilderSetLevels, nvnTextureBuilderSetSamples,
        nvnTextureBuilderSetStride, nvnTextureBuilderSetTarget, nvnTextureViewSetDefaults, nvnTextureViewSetFormat,
        nvnTextureViewSetLevels, nvnTextureViewSetTarget,
    };
    use obj::{
        alpha_func, blend_eq, blend_func, depth_func, ds_mode, face, logic_op, mag_filter, min_filter, polygon_mode, stencil_func,
        stencil_op, MAGIC_SAMP, MAGIC_TEX,
    };
    use crate::gfx::nvn::sys;
    use std::ptr::null_mut;

    fn samp(p: SampPar) -> Samp {
        Samp { magic: MAGIC_SAMP, pad: 0, p }
    }

    #[test]
    fn every_sampler_getter_answers_what_its_setter_stored() {
        let mut b = SampBuilder { dev: null_mut(), p: SampPar::new() };
        // SAFETY: b is the test's.
        unsafe {
            nvnSamplerBuilderSetDefaults(&mut b);
            nvnSamplerBuilderSetMinMagFilter(&mut b, min_filter::NEAREST, mag_filter::NEAREST);
            nvnSamplerBuilderSetWrapMode(&mut b, 2, 3, 4);
            nvnSamplerBuilderSetLodClamp(&mut b, -2.5, 7.5);
            nvnSamplerBuilderSetLodBias(&mut b, 0.25);
            nvnSamplerBuilderSetCompare(&mut b, 1, stencil_func::NEVER);
            nvnSamplerBuilderSetBorderColor(&mut b, [0.5, 0.25, 0.125, 1.0].as_ptr());
            nvnSamplerBuilderSetMaxAnisotropy(&mut b, 8.0);
            nvnSamplerBuilderSetReductionFilter(&mut b, 3);
        }
        let s = samp(b.p);
        let mut mi = -1;
        let mut ma = -1;
        let mut w = [0; 3];
        let mut lo = 0.0;
        let mut hi = 0.0;
        let mut cm = -1;
        let mut cf = -1;
        let mut border = [0.0; 4];
        let mut bi = [0; 4];
        let mut bu = [0; 4];
        // SAFETY: s and the out pointers are the test's.
        unsafe {
            nvnSamplerGetMinMagFilter(&s, &mut mi, &mut ma);
            nvnSamplerGetWrapMode(&s, &mut w[0], &mut w[1], &mut w[2]);
            nvnSamplerGetLodClamp(&s, &mut lo, &mut hi);
            nvnSamplerGetCompare(&s, &mut cm, &mut cf);
            nvnSamplerGetBorderColor(&s, border.as_mut_ptr());
            nvnSamplerBuilderGetBorderColori(&b, bi.as_mut_ptr());
            nvnSamplerBuilderGetBorderColorui(&b, bu.as_mut_ptr());
            assert_eq!(nvnSamplerGetLodBias(&s), 0.25);
            assert_eq!(nvnSamplerGetMaxAnisotropy(&s), 8.0);
            assert_eq!(nvnSamplerGetReductionFilter(&s), 3);
            assert_eq!(nvnSamplerBuilderGetLodBias(&b), 0.25);
            assert_eq!(nvnSamplerBuilderGetMaxAnisotropy(&b), 8.0);
            assert_eq!(nvnSamplerBuilderGetReductionFilter(&b), 3);
            assert_eq!(nvnSamplerBuilderGetLodSnap(&b), 0.0, "SetLodSnap is ignored");
        }
        assert_eq!((mi, ma), (min_filter::NEAREST as c_int, mag_filter::NEAREST as c_int));
        assert_eq!(w, [2, 3, 4]);
        assert_eq!((lo, hi), (-2.5, 7.5));
        assert_eq!((cm, cf), (1, stencil_func::NEVER as c_int));
        assert_eq!(border, [0.5, 0.25, 0.125, 1.0]);
        assert_eq!(bi, [0, 0, 0, 1]);
        assert_eq!(bu, [0, 0, 0, 1]);
    }

    #[test]
    fn compare_needs_every_field_to_agree() {
        let a = samp(SampPar::new());
        let mut b = a;
        // SAFETY: a and b are the test's.
        assert_eq!(unsafe { nvnSamplerCompare(&a, &b) }, 1);
        for f in 0..12 {
            let mut c = b.p;
            match f {
                0 => c.minf = 1,
                1 => c.magf = 0,
                2 => c.ws = 2,
                3 => c.wt = 2,
                4 => c.wr = 2,
                5 => c.cmp_mode = 1,
                6 => c.cmp_func = obj::compare_func::EQUAL as u8,
                7 => c.reduction = 1,
                8 => c.lod_min = -999.0,
                9 => c.lod_max = 999.0,
                10 => c.lod_bias = 1.0,
                _ => c.aniso = 2.0,
            }
            b.p = c;
            // SAFETY: a and b are the test's.
            assert_eq!(unsafe { nvnSamplerCompare(&a, &b) }, 0, "field {f}");
            b.p = a.p;
        }
        b.p.border[3] = 1.0;
        // SAFETY: a and b are the test's.
        assert_eq!(unsafe { nvnSamplerCompare(&a, &b) }, 0, "the border");
    }

    #[test]
    fn a_texture_builder_answers_its_size_and_its_swizzle() {
        let mut b = TexBuilder::new();
        // SAFETY: b is the test's.
        unsafe {
            nvnTextureBuilderSetDefaults(&mut b);
            nvnTextureBuilderSetSize2D(&mut b, 64, 32);
            assert_eq!((nvnTextureBuilderGetWidth(&b), nvnTextureBuilderGetHeight(&b), nvnTextureBuilderGetDepth(&b)), (64, 32, 1));
            nvnTextureBuilderSetSize3D(&mut b, 8, 4, 2);
            assert_eq!((nvnTextureBuilderGetWidth(&b), nvnTextureBuilderGetHeight(&b), nvnTextureBuilderGetDepth(&b)), (8, 4, 2));
            nvnTextureBuilderSetLevels(&mut b, 3);
            nvnTextureBuilderSetFormat(&mut b, 0x19);
            nvnTextureBuilderSetSamples(&mut b, 4);
            nvnTextureBuilderSetStride(&mut b, 256);
            nvnTextureBuilderSetTarget(&mut b, 1);
            assert_eq!(
                (
                    nvnTextureBuilderGetLevels(&b),
                    nvnTextureBuilderGetFormat(&b),
                    nvnTextureBuilderGetSamples(&b),
                    nvnTextureBuilderGetStride(&b),
                    nvnTextureBuilderGetTarget(&b),
                ),
                (3, 0x19, 4, 256, 1)
            );
            assert_eq!(nvnTextureBuilderGetStorageClass(&b), 0);
            // The swizzle keeps three bits a channel.
            nvnTextureBuilderSetSwizzle(&mut b, swizzle::A, swizzle::ZERO, swizzle::B, swizzle::ONE);
            assert_eq!(b.swz, 5 | 0 << 3 | 4 << 6 | 1 << 9);
            assert!(b.set_swz());
            nvnTextureBuilderSetDepthStencilMode(&mut b, ds_mode::STENCIL);
            assert_eq!(nvnTextureBuilderGetDepthStencilMode(&b), ds_mode::STENCIL);
            nvnTextureBuilderSetDepthStencilMode(&mut b, ds_mode::DEPTH);
            assert_eq!(nvnTextureBuilderGetDepthStencilMode(&b), ds_mode::DEPTH);
        }
    }

    #[test]
    fn a_texture_answers_its_format_target_and_swizzle() {
        let mut t = Tex::new();
        t.magic = MAGIC_TEX;
        t.d.format = 0x19;
        t.d.target = 2;
        // SAFETY: t is the test's.
        unsafe {
            assert_eq!(nvnTextureGetFormat(&t), 0x19);
            assert_eq!(nvnTextureGetTarget(&t), 2);
            assert_eq!(nvnTextureGetStorageClass(&t), 0);
            assert_eq!(nvnTextureGetDepthStencilMode(&t), ds_mode::DEPTH);
            let mut r = -1;
            let mut g = -1;
            let mut b = -1;
            let mut a = -1;
            nvnTextureGetSwizzle(&t, &mut r, &mut g, &mut b, &mut a);
            assert_eq!((r, g, b, a), (swizzle::R, swizzle::G, swizzle::B, swizzle::A), "the identity when unset");
            t.mark_set_swz();
            // Three bits a channel: A alone leaves the other three at 0, which is ZERO, not the identity.
            t.swz = (swizzle::A as u16) << 9;
            nvnTextureGetSwizzle(&t, &mut r, &mut g, &mut b, &mut a);
            assert_eq!((r, g, b, a), (swizzle::ZERO, swizzle::ZERO, swizzle::ZERO, swizzle::A));
            t.swz = (swizzle::A as u16) << 9 | (swizzle::ZERO as u16) << 6;
            nvnTextureGetSwizzle(&t, null_mut(), null_mut(), &mut b, null_mut());
            assert_eq!(b, swizzle::ZERO);
            t.mark_stencil(true);
            assert_eq!(nvnTextureGetDepthStencilMode(&t), ds_mode::STENCIL);
        }
    }

    #[test]
    fn a_view_answers_its_levels_target_format_and_swizzle() {
        let mut v = View::new();
        let mut base = -1;
        let mut n = -1;
        let mut t = -1;
        let mut f = -1;
        let mut m = -1;
        let mut sw = [0; 4];
        // SAFETY: v and the out pointers are the test's.
        unsafe {
            nvnTextureViewSetDefaults(&mut v);
            assert_eq!(nvnTextureViewGetLevels(&v, &mut base, &mut n), 0);
            assert_eq!((base, n), (0, 0));
            assert_eq!(nvnTextureViewGetTarget(&v, &mut t), 0);
            assert_eq!(nvnTextureViewGetFormat(&v, &mut f), 0);
            assert_eq!(nvnTextureViewGetDepthStencilMode(&v, &mut m), 0);
            nvnTextureViewGetSwizzle(&v, sw[0..].as_mut_ptr().cast(), null_mut(), null_mut(), null_mut());
            assert_eq!(sw, [swizzle::R, 0, 0, 0], "the identity for the one channel asked, the rest untouched");
            nvnTextureViewSetLevels(&mut v, 2, 3);
            nvnTextureViewSetTarget(&mut v, 5);
            nvnTextureViewSetFormat(&mut v, 0x19);
            nvnTextureViewSetDepthStencilMode(&mut v, ds_mode::STENCIL);
            nvnTextureViewSetSwizzle(&mut v, swizzle::ONE, swizzle::ZERO, swizzle::R, swizzle::G);
            assert_eq!(nvnTextureViewGetLevels(&v, &mut base, &mut n), 1);
            assert_eq!((base, n), (2, 3));
            assert_eq!(nvnTextureViewGetTarget(&v, &mut t), 1);
            assert_eq!(t, 5);
            assert_eq!(nvnTextureViewGetFormat(&v, &mut f), 1);
            assert_eq!(f, 0x19);
            assert_eq!(nvnTextureViewGetDepthStencilMode(&v, &mut m), 1);
            assert_eq!(m, ds_mode::STENCIL);
            assert_eq!(nvnTextureViewGetSwizzle(&v, sw[0..].as_mut_ptr().cast(), sw[1..].as_mut_ptr().cast(), sw[2..].as_mut_ptr().cast(), sw[3..].as_mut_ptr().cast()), 1);
            assert_eq!(sw, [swizzle::ONE, swizzle::ZERO, swizzle::R, swizzle::G]);
        }
    }

    #[test]
    fn the_states_answer_what_they_were_set_to() {
        let mut c = ColorSt::new();
        let mut s = ChMaskSt::new();
        let mut b = BlendSt::new(0);
        let mut p = PolySt::new();
        let mut d = DsSt::new();
        let mut m = MsSt::default();
        // SAFETY: the objects are the test's.
        unsafe {
            nvnColorStateSetAlphaTest(&mut c, alpha_func::ALWAYS);
            nvnColorStateSetLogicOp(&mut c, logic_op::COPY);
            nvnColorStateSetBlendEnable(&mut c, 3, 1);
            assert_eq!(nvnColorStateGetAlphaTest(&c), alpha_func::ALWAYS);
            assert_eq!(nvnColorStateGetLogicOp(&c), logic_op::COPY);
            assert_eq!(nvnColorStateGetBlendEnable(&c, 3), 1);
            assert_eq!(nvnColorStateGetBlendEnable(&c, 2), 0);
            assert_eq!(nvnColorStateGetBlendEnable(&c, 8), 0, "out of range");
            nvnChannelMaskStateSetChannelMask(&mut s, 2, 1, 0, 1, 0);
            let mut r = 9;
            let mut g = 9;
            let mut bl = 9;
            let mut a = 9;
            nvnChannelMaskStateGetChannelMask(&s, 2, &mut r, &mut g, &mut bl, &mut a);
            assert_eq!((r, g, bl, a), (1, 0, 1, 0));
            nvnChannelMaskStateGetChannelMask(&s, 9, &mut r, &mut g, &mut bl, &mut a);
            assert_eq!((r, g, bl, a), (0, 0, 0, 0), "out of range");
            nvnBlendStateSetBlendTarget(&mut b, 2);
            nvnBlendStateSetBlendFunc(&mut b, blend_func::SRC_ALPHA, blend_func::ONE_MINUS_SRC_ALPHA, blend_func::ONE, blend_func::ZERO);
            nvnBlendStateSetBlendEquation(&mut b, blend_eq::MIN, blend_eq::MAX);
            nvnBlendStateSetAdvancedMode(&mut b, 8);
            nvnBlendStateSetAdvancedPremultipliedSrc(&mut b, 1);
            nvnBlendStateSetAdvancedOverlap(&mut b, 2);
            let mut f = [0; 4];
            let mut e = [0; 2];
            nvnBlendStateGetBlendFunc(&b, f[0..].as_mut_ptr().cast(), null_mut(), f[2..].as_mut_ptr().cast(), null_mut());
            nvnBlendStateGetBlendEquation(&b, e[0..].as_mut_ptr().cast(), e[1..].as_mut_ptr().cast());
            assert_eq!(nvnBlendStateGetBlendTarget(&b), 2);
            assert_eq!(f, [blend_func::SRC_ALPHA, 0, blend_func::ONE, 0]);
            assert_eq!(e, [blend_eq::MIN, blend_eq::MAX]);
            assert_eq!(nvnBlendStateGetAdvancedMode(&b), 8);
            assert_eq!(nvnBlendStateGetAdvancedPremultipliedSrc(&b), 1, "the getter answers the negation of the stored bit");
            assert_eq!(nvnBlendStateGetAdvancedOverlap(&b), 2);
            nvnPolygonStateSetCullFace(&mut p, face::BACK);
            nvnPolygonStateSetFrontFace(&mut p, 0);
            nvnPolygonStateSetPolygonMode(&mut p, polygon_mode::LINE);
            nvnPolygonStateSetPolygonOffsetEnables(&mut p, 5);
            assert_eq!(nvnPolygonStateGetCullFace(&p), face::BACK);
            assert_eq!(nvnPolygonStateGetFrontFace(&p), 0);
            assert_eq!(nvnPolygonStateGetPolygonMode(&p), polygon_mode::LINE);
            assert_eq!(nvnPolygonStateGetPolygonOffsetEnables(&p), 5);
            nvnDepthStencilStateSetDepthTestEnable(&mut d, 1);
            nvnDepthStencilStateSetDepthWriteEnable(&mut d, 0);
            nvnDepthStencilStateSetDepthFunc(&mut d, depth_func::GEQUAL);
            nvnDepthStencilStateSetStencilTestEnable(&mut d, 1);
            nvnDepthStencilStateSetStencilFunc(&mut d, face::FRONT, stencil_func::EQUAL);
            nvnDepthStencilStateSetStencilFunc(&mut d, face::BACK, stencil_func::NOTEQUAL);
            nvnDepthStencilStateSetStencilOp(&mut d, face::BACK, stencil_op::REPLACE, stencil_op::INCR, stencil_op::DECR);
            assert_eq!(nvnDepthStencilStateGetDepthTestEnable(&d), 1);
            assert_eq!(nvnDepthStencilStateGetDepthWriteEnable(&d), 0);
            assert_eq!(nvnDepthStencilStateGetDepthFunc(&d), depth_func::GEQUAL);
            assert_eq!(nvnDepthStencilStateGetStencilTestEnable(&d), 1);
            assert_eq!(nvnDepthStencilStateGetStencilFunc(&d, face::FRONT), stencil_func::EQUAL);
            assert_eq!(nvnDepthStencilStateGetStencilFunc(&d, face::BACK), stencil_func::NOTEQUAL);
            let mut o = [0; 3];
            nvnDepthStencilStateGetStencilOp(&d, face::BACK, o[0..].as_mut_ptr().cast(), o[1..].as_mut_ptr().cast(), o[2..].as_mut_ptr().cast());
            assert_eq!(o, [stencil_op::REPLACE, stencil_op::INCR, stencil_op::DECR]);
            nvnDepthStencilStateGetStencilOp(&d, face::FRONT, null_mut(), null_mut(), null_mut());
            assert_eq!(o, [stencil_op::REPLACE, stencil_op::INCR, stencil_op::DECR], "null out pointers change nothing");
            nvnMultisampleStateSetAlphaToCoverageDither(&mut m, 1);
            nvnMultisampleStateSetRasterSamples(&mut m, 4);
            nvnMultisampleStateSetCoverageModulationMode(&mut m, 2);
            nvnMultisampleStateSetCoverageToColorEnable(&mut m, 1);
            nvnMultisampleStateSetCoverageToColorOutput(&mut m, 3);
            nvnMultisampleStateSetSampleLocationsGridEnable(&mut m, 1);
            assert_eq!(nvnMultisampleStateGetAlphaToCoverageEnable(&m), 0);
            assert_eq!(nvnMultisampleStateGetAlphaToCoverageDither(&m), 1);
            assert_eq!(nvnMultisampleStateGetRasterSamples(&mut m), 4);
            assert_eq!(nvnMultisampleStateGetCoverageModulationMode(&m), 2);
            assert_eq!(nvnMultisampleStateGetCoverageToColorEnable(&m), 1);
            assert_eq!(nvnMultisampleStateGetCoverageToColorOutput(&m), 3);
            assert_eq!(nvnMultisampleStateGetSampleLocationsEnable(&m), 0);
            assert_eq!(nvnMultisampleStateGetSampleLocationsGridEnable(&m), 1);
        }
    }

    #[test]
    fn the_handles_are_the_ids_the_device_makes() {
        // SAFETY: no device is needed.
        unsafe {
            assert_eq!(nvnDeviceGetTextureHandle(null_mut(), 3, 7), 3 | 7 << 20);
            assert_eq!(nvnDeviceGetTextureHandle(null_mut(), -1, 0), u32::MAX as u64);
            assert_eq!(nvnDeviceGetTexelFetchHandle(null_mut(), 5), 5);
            assert_eq!(nvnDeviceRegisterFastClearColor(null_mut(), [0.0; 4].as_ptr(), 0), 1);
            assert_eq!(nvnDeviceRegisterFastClearDepth(null_mut(), 1.0), 1);
        }
    }

    #[test]
    fn the_command_memory_queries_answer_from_the_object() {
        let mut c = Cmd {
            magic: 0,
            recording: 0,
            cur: 0x1000 as *mut u8,
            nvn_flag10: 0,
            end: 0x2000 as *mut u8,
            begin: std::ptr::null_mut(),
            cb: None,
            cb_data: null_mut(),
            dev: null_mut(),
            used: 0x400,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0x800,
            copy_row: 0,
            copy_img: 0,
        };
        // SAFETY: c is the test's.
        unsafe {
            assert_eq!(nvnCommandBufferGetCommandMemoryUsed(&c), 0, "no recording yet");
            assert_eq!(nvnCommandBufferGetCommandMemoryFree(&c), 0x1000);
            assert_eq!(nvnCommandBufferGetCommandMemorySize(&c), 0x1000);
            assert_eq!(nvnCommandBufferGetControlMemoryUsed(&c), 0);
            assert_eq!(nvnCommandBufferGetControlMemoryFree(&c), 0x800);
            assert_eq!(nvnCommandBufferGetControlMemorySize(&c), 0x800);
            c.begin = 0x1000 as *mut u8;
            assert_eq!(nvnCommandBufferGetCommandMemoryUsed(&c), 0x400);
            assert_eq!(nvnCommandBufferGetCommandMemorySize(&c), 0x1400);
            c.cur = 0x2000 as *mut u8;
            assert_eq!(nvnCommandBufferGetCommandMemoryFree(&c), 0, "the segment is full");
            assert_eq!(nvnCommandBufferGetCommandMemorySize(&c), 0x400);
            c.cur = std::ptr::null_mut();
            assert_eq!(nvnCommandBufferGetCommandMemoryFree(&c), 0);
        }
    }

    #[test]
    fn a_timestamp_is_the_ticks_over_the_counter_s_clock() {
        // 384 ticks per 625 ns: one tick is 625 / 384 ns.
        assert_eq!(timestamp_to_ns(384), 625);
        assert_eq!(timestamp_from_ns(625), 384);
        assert_eq!(timestamp_to_ns(0), 0);
        assert_eq!(timestamp_from_ns(0), 0);
        // Near 2^63 the 128-bit product is what keeps it from overflowing.
        let half = 1u64 << 63;
        assert_eq!(timestamp_to_ns(half), ((half as u128) * 625 / 384) as u64);
        assert_eq!(timestamp_from_ns(half), ((half as u128) * 384 / 625) as u64);
        // And back again: each way rounds down, so the pair can lose up to two ticks (624 / 384 rounds up to 2).
        for t in [1u64, 383, 385, 100_000, u64::MAX / 2] {
            assert!((timestamp_to_ns(timestamp_from_ns(t)) as i128 - t as i128).abs() <= 2);
        }
    }

    #[test]
    fn the_program_builder_keeps_its_array_and_initializes_from_it() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = ProgBuilder::default();
        let mut p = Prog { magic: 0, nstage: 0, sd: [ShaderData::default(); 6], serial: 0 };
        let sd = [ShaderData::default(); 6];
        // SAFETY: b, p and sd are the test's.
        unsafe {
            nvnProgramBuilderSetDefaults(&mut b);
            assert!(b.dev.is_null() && b.sd.is_null() && b.n == 0);
            nvnProgramBuilderSetDevice(&mut b, null_mut());
            nvnProgramBuilderSetShaders(&mut b, 2, sd.as_ptr());
            assert_eq!(b.n, 2);
            assert_eq!(b.sd, sd.as_ptr());
            // No stages: Initialize alone.
            b.n = 0;
            assert_eq!(nvnProgramInitializeFromBuilder(&mut p, &b), 1);
            assert_eq!(p.magic, obj::MAGIC_PROG);
            assert_eq!(p.nstage, 0);
            // With stages: SetShaders runs on them.
            b.n = 1;
            assert_eq!(nvnProgramInitializeFromBuilder(&mut p, &b), 1);
            assert_eq!(p.nstage, 1);
        }
    }
}