//! What only the newer SDKs have: native images, NVN2's DLSS, its push constants and its command buffer
//! modes.
//!
//! None of it changes what a command produces: the DLSS evaluation is drawn by the stand-in from the
//! record it writes, the pushed bytes land in the block the shaders read as c[24], the modes tune how the
//! front end runs commands the host records and replays in order anyway, and a native image has no
//! picture behind it here, so [`h_ni_texture`] says its line and answers 0.

use super::code::hx;
use super::obj::{Cmd, Dev, Tex};
use super::record::{rec, rec_snap, snap_off, tex_snap};
use super::rec::{dlss_tex, op, Dlss, PushConst};
#[cfg(all(target_os = "android", not(test)))]
use crate::hle_force;
use std::ffi::{c_int, c_uint, c_void};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// `DMSH_PUSH_SIZE` (dmsh_abi.h): the bytes of one pushed block, graphics or compute.
const PUSH_SIZE: usize = 0x100;
/// `dlss_builder_t` / `dlss_net_t`: the game gives the builder 0x108 bytes of its stack frame and the
/// network 0x800, so the record may grow but never shrink past these fields.
const _: () = {
    assert!(size_of::<DlssNet>() == 20);
    assert!(offset_of!(DlssNet, flags) == 16);
    assert!(size_of::<DlssParams>() == 128);
    assert!(offset_of!(DlssParams, tex) == 0);
    assert!(offset_of!(DlssParams, iw) == 48);
    assert!(offset_of!(DlssParams, base) == 56);
    assert!(offset_of!(DlssParams, mv) == 104);
    assert!(offset_of!(DlssParams, jitter) == 112);
    assert!(offset_of!(DlssParams, pre_exposure) == 120);
    assert!(offset_of!(DlssParams, reset) == 124);
};

/// `dlss_builder_t`, and `dlss_net_t`, which is the same record: the network keeps what it was built with.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct DlssNet {
    pub w: c_int,
    pub h: c_int,
    pub method: c_int,
    pub preset: c_int,
    pub flags: u32,
}

/// `dlss_params_t`: one evaluation's inputs.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DlssParams {
    pub tex: [*const Tex; dlss_tex::N],
    pub iw: c_int,
    pub ih: c_int,
    pub base: [[c_int; 2]; dlss_tex::N],
    pub mv: [f32; 2],
    pub jitter: [f32; 2],
    pub pre_exposure: f32,
    pub reset: u32,
}

impl Default for DlssParams {
    /// `nvnDlssParametersSetDefaults`: the exposure and the motion scale start at 1, the rest at 0.
    fn default() -> Self {
        DlssParams {
            tex: [ptr::null(); dlss_tex::N],
            iw: 0,
            ih: 0,
            base: [[0; 2]; dlss_tex::N],
            mv: [1.0; 2],
            jitter: [0.0; 2],
            pre_exposure: 1.0,
            reset: 0,
        }
    }
}

/// `dlss_factor`: the output is this many times the input, by the builder's method.
fn dlss_factor(method: c_int) -> c_int {
    if method == 1 {
        3
    } else if method == 2 {
        1
    } else {
        2
    }
}

/// `dlss_ceil_div`.
fn ceil_div(v: c_int, d: c_int) -> c_int {
    (v + d - 1) / d
}

// ---- the network's builder ----

/// `nvnDlssNetworkBuilderSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetDefaults(b: *mut DlssNet) {
    // SAFETY: b is the builder the game gave.
    unsafe { *b = DlssNet::default() };
}

/// `nvnDlssNetworkBuilderSetDevice`: the host has no per-device network.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetDevice(_b: *mut DlssNet, _d: *mut Dev) {}

/// `nvnDlssNetworkBuilderSetOutputResolution`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetOutputResolution(b: *mut DlssNet, w: c_int, h: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).w = w;
        (*b).h = h;
    }
}

/// `nvnDlssNetworkBuilderSetMethod`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetMethod(b: *mut DlssNet, m: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).method = m };
}

/// `nvnDlssNetworkBuilderSetPreset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetPreset(b: *mut DlssNet, p: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).preset = p };
}

/// `nvnDlssNetworkBuilderSetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetFlags(b: *mut DlssNet, f: u32) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).flags = f };
}

/// `nvnDlssNetworkBuilderSetMaxEvaluationEntries`: the replay runs the evaluations in order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetMaxEvaluationEntries(_b: *mut DlssNet, _n: c_int) {}

/// `nvnDlssNetworkBuilderSetTextureIDs`: the network's texture IDs and storage are the driver's own
/// needs, which the scaler does not have.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetTextureIDs(_b: *mut DlssNet, _pool: *const c_void, _ids: *const c_int, _n: c_int) {}

/// `nvnDlssNetworkBuilderSetStorage`: the stand-in keeps its memory on the host's side.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderSetStorage(_b: *mut DlssNet, _mem: *mut c_void, _n: usize) {}

/// `nvnDlssNetworkBuilderGetStorageSize`: a page, for a game that allocates what it is told.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderGetStorageSize(_b: *const DlssNet) -> usize {
    0x1000
}

/// `nvnDlssNetworkBuilderGetOptimalSettings`: NGX's NGX_DLSS_GET_OPTIMAL_SETTINGS argument order, one
/// input size per method.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkBuilderGetOptimalSettings(
    b: *const DlssNet,
    ow: *mut c_int,
    oh: *mut c_int,
    maxw: *mut c_int,
    maxh: *mut c_int,
    minw: *mut c_int,
    minh: *mut c_int,
    sharp: *mut f32,
) -> c_uint {
    // SAFETY: b is the builder the game filled and the out pointers are the caller's or null.
    let b = unsafe { &*b };
    let f = dlss_factor(b.method);
    let w = ceil_div(b.w, f);
    let h = ceil_div(b.h, f);
    // SAFETY: the caller's out pointers.
    unsafe {
        if !ow.is_null() {
            *ow = w;
        }
        if !oh.is_null() {
            *oh = h;
        }
        if !maxw.is_null() {
            *maxw = w;
        }
        if !maxh.is_null() {
            *maxh = h;
        }
        if !minw.is_null() {
            *minw = w;
        }
        if !minh.is_null() {
            *minh = h;
        }
        if !sharp.is_null() {
            *sharp = 0.0;
        }
    }
    1
}

/// `nvnDlssNetworkInitialize`: the stand-in draws the network from the record each evaluation writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkInitialize(n: *mut DlssNet, b: *const DlssNet) -> c_uint {
    // SAFETY: b is the builder the game filled and n holds a whole network.
    let b = unsafe { &*b };
    // SAFETY: n is the network object the game gave.
    unsafe { *n = *b };
    // The C says this one every time, not once.
    crate::log!(
        "[nvn] DLSS network {}x{}, method {} (input 1/{}), preset {}, flags {}: the Vulkan stand-in draws it (vka_exec.c dlss_eval)",
        b.w,
        b.h,
        b.method,
        dlss_factor(b.method),
        b.preset,
        hx(u64::from(b.flags as u32))
    );
    1
}

/// `nvnDlssNetworkFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkFinalize(_n: *mut DlssNet) {}

static DLSS_RESIZE: AtomicU64 = AtomicU64::new(0);

/// `nvnDlssNetworkResize`: each evaluation's own sizes are used, so the network keeps nothing of it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssNetworkResize(_n: *mut DlssNet, w: c_int, h: c_int) -> c_uint {
    if DLSS_RESIZE.swap(1, Relaxed) == 0 {
        crate::log!("[nvn] DLSS network resized to {w}x{h} (each evaluation's own sizes are used)");
    }
    1
}

// ---- the parameters ----

/// `dlss_set_tex`: a texture view is not kept, the whole texture is used.
fn set_tex(p: *mut DlssParams, k: usize, t: *const Tex, v: *const Tex) {
    // SAFETY: p is the parameters object the game gave and k is within its array.
    unsafe { (*p).tex[k] = t };
    if !v.is_null() && DLSS_VIEW.swap(1, Relaxed) == 0 {
        crate::log!("[nvn] [RED] DLSS parameter {k} given a texture view: the whole texture is used");
    }
}

static DLSS_VIEW: AtomicU64 = AtomicU64::new(0);

/// `nvnDlssParametersSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetDefaults(p: *mut DlssParams) {
    // SAFETY: p is the parameters object the game gave.
    unsafe { *p = DlssParams::default() };
}

/// `nvnDlssParametersSetInputColor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetInputColor(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::COLOR, t, v);
}

/// `nvnDlssParametersSetDepth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetDepth(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::DEPTH, t, v);
}

/// `nvnDlssParametersSetMotionVectors`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetMotionVectors(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::MOTION, t, v);
}

/// `nvnDlssParametersSetOutputColor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetOutputColor(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::OUTPUT, t, v);
}

/// `nvnDlssParametersSetBiasCurrentColorMask`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetBiasCurrentColorMask(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::BIAS, t, v);
}

/// `nvnDlssParametersSetExposureTexture`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetExposureTexture(p: *mut DlssParams, t: *const Tex, v: *const Tex) {
    set_tex(p, dlss_tex::EXPOSURE, t, v);
}

/// `nvnDlssParametersSetInputSubrectangleSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetInputSubrectangleSize(p: *mut DlssParams, w: c_int, h: c_int) {
    // SAFETY: p is the parameters object the game gave.
    unsafe {
        (*p).iw = w;
        (*p).ih = h;
    }
}

/// One `Set…SubrectangleBase`: the C writes `p->base[k][0]` and `p->base[k][1]`.
fn set_base(p: *mut DlssParams, k: usize, x: c_int, y: c_int) {
    // SAFETY: p is the parameters object the game gave and k is within its array.
    unsafe {
        (*p).base[k][0] = x;
        (*p).base[k][1] = y;
    }
}

/// `nvnDlssParametersSetInputColorSubrectangleBase`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetInputColorSubrectangleBase(p: *mut DlssParams, x: c_int, y: c_int) {
    set_base(p, dlss_tex::COLOR, x, y);
}

/// `nvnDlssParametersSetDepthSubrectangleBase`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetDepthSubrectangleBase(p: *mut DlssParams, x: c_int, y: c_int) {
    set_base(p, dlss_tex::DEPTH, x, y);
}

/// `nvnDlssParametersSetMotionVectorSubrectangleBase`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetMotionVectorSubrectangleBase(p: *mut DlssParams, x: c_int, y: c_int) {
    set_base(p, dlss_tex::MOTION, x, y);
}

/// `nvnDlssParametersSetOutputSubrectangleBase`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetOutputSubrectangleBase(p: *mut DlssParams, x: c_int, y: c_int) {
    set_base(p, dlss_tex::OUTPUT, x, y);
}

/// `nvnDlssParametersSetBiasCurrentColorSubrectangleBase`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetBiasCurrentColorSubrectangleBase(p: *mut DlssParams, x: c_int, y: c_int) {
    set_base(p, dlss_tex::BIAS, x, y);
}

/// `nvnDlssParametersSetMotionVectorScale`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetMotionVectorScale(p: *mut DlssParams, x: f32, y: f32) {
    // SAFETY: p is the parameters object the game gave.
    unsafe { (*p).mv = [x, y] };
}

/// `nvnDlssParametersSetJitterOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetJitterOffset(p: *mut DlssParams, x: f32, y: f32) {
    // SAFETY: p is the parameters object the game gave.
    unsafe { (*p).jitter = [x, y] };
}

/// `nvnDlssParametersSetPreExposure`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetPreExposure(p: *mut DlssParams, e: f32) {
    // SAFETY: p is the parameters object the game gave.
    unsafe { (*p).pre_exposure = e };
}

/// `nvnDlssParametersSetHistoryReset`: an NVNboolean, so only its low 8 bits are the guest's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetHistoryReset(p: *mut DlssParams, on: u32) {
    // SAFETY: p is the parameters object the game gave.
    unsafe { (*p).reset = on & 0xff };
}

/// `nvnDlssParametersSetEvaluationIndex`: which of the network's frames in flight; the replay runs them
/// in order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDlssParametersSetEvaluationIndex(_p: *mut DlssParams, _i: c_int) {}

/// `nvnCommandBufferEvaluateDlss`: the record the stand-in draws from.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferEvaluateDlss(c: *mut Cmd, n: *const DlssNet, p: *const DlssParams) {
    // SAFETY: c is the command buffer being recorded and n and p are the game's objects.
    let (n, p) = unsafe { (&*n, &*p) };
    let o = rec_snap::<Dlss>(c, op::DLSS, dlss_tex::N);
    let base = o.cast::<u8>();
    // SAFETY: o is a p_dlss with room for DLSS_TEXTURES texture snapshots.
    unsafe {
        for k in 0..dlss_tex::N {
            (*o).tex[k] = tex_snap(base, snap_off::<Dlss>(), k, p.tex[k]);
            (*o).base[k] = p.base[k];
        }
        (*o).net = n as *const DlssNet as u64;
        (*o).iw = p.iw;
        (*o).ih = p.ih;
        (*o).ow = n.w;
        (*o).oh = n.h;
        (*o).flags = n.flags;
        (*o).mv = p.mv;
        (*o).jitter = p.jitter;
        (*o).pre_exposure = p.pre_exposure;
        (*o).reset = u32::from(p.reset != 0);
    }
}

// ---- push constants ----

/// The first eight of [`push_const`]'s "beyond the block" lines.
static PUSH_RED: AtomicU32 = AtomicU32::new(0);
/// The one line for a pushed word whose meaning is not known.
static PUSH_WORD: AtomicU64 = AtomicU64::new(0);

/// `push_const`: the bytes form a constant block of the graphics stages or of compute, which their
/// shaders read as c[24].
fn push_const(c: *mut Cmd, compute: c_int, w: u64, off: u64, n: u64, data: *const u8) {
    if w != 0 && PUSH_WORD.swap(1, Relaxed) == 0 {
        // The C names this value "the offset" and prints the word itself.
        crate::log!("[RED] push constants with the word before the offset {w:#x}: its meaning is not known");
    }
    if off.wrapping_add(n) > PUSH_SIZE as u64 || data.is_null() {
        if PUSH_RED.fetch_add(1, Relaxed) < 8 {
            crate::log!("[RED] push constants at {} + {}: beyond the host's {PUSH_SIZE:#x}-byte block, dropped", hx(off), hx(n));
        }
        return;
    }
    let n = n as usize;
    let r = rec(c, op::PUSH_CONST, size_of::<PushConst>() + n).cast::<PushConst>();
    // SAFETY: r is a p_push_const followed by n bytes of data.
    unsafe {
        (*r).compute = compute as u16;
        (*r).offset = off as u16;
        (*r).size = n as u32;
        ptr::copy_nonoverlapping(data, (&raw mut (*r).data).cast::<u8>(), n);
    }
}

/// `nvnCommandBufferPushGraphicsConstants`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferPushGraphicsConstants(c: *mut Cmd, w: u64, off: u64, n: u64, data: *const c_void) {
    push_const(c, 0, w, off, n, data.cast());
}

/// `nvnCommandBufferPushComputeConstants`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferPushComputeConstants(c: *mut Cmd, w: u64, off: u64, n: u64, data: *const c_void) {
    push_const(c, 1, w, off, n, data.cast());
}

// ---- the modes ----

static MODE_REC: AtomicU64 = AtomicU64::new(0);
static MODE_GEO: AtomicU64 = AtomicU64::new(0);
static MODE_OVL: AtomicU64 = AtomicU64::new(0);

/// `nvnCommandBufferSetRecordingMode`: the host records every command buffer alike.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetRecordingMode(_c: *mut Cmd, mode: c_int) {
    if MODE_REC.swap(1, Relaxed) == 0 {
        crate::log!("[nvn] nvnCommandBufferSetRecordingMode {mode}: the host records every command buffer alike");
    }
}

/// `nvnCommandBufferSetGeometryProcessingMode`: no effect on Metal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetGeometryProcessingMode(_c: *mut Cmd, mode: c_int) {
    if MODE_GEO.swap(1, Relaxed) == 0 {
        crate::log!("[nvn] nvnCommandBufferSetGeometryProcessingMode {mode}: no effect on Metal");
    }
}

/// `nvnCommandBufferSetComputeOverlapMode`: the host runs compute in submission order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetComputeOverlapMode(_c: *mut Cmd, mode: c_int) {
    if MODE_OVL.swap(1, Relaxed) == 0 {
        crate::log!("[nvn] nvnCommandBufferSetComputeOverlapMode {mode}: the host runs compute in submission order");
    }
}

/// `nvnCommandBufferSetZCullZF32CompressionEnable`: the host's depth buffers keep their own compression.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetZCullZF32CompressionEnable(_c: *mut Cmd, _on: u32) {}

// ---- the native images ----

/// `native_builder_t`: the game gives the builder 0x100 bytes.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NiBuilder {
    pub dev: *mut Dev,
    pub handle: u32,
    pub format: c_int,
}

/// `native_image_t`: and the image 0x200. No pool is ever made for one: there is no picture behind it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NiImage {
    pub dev: *mut Dev,
    pub handle: u32,
    pub format: c_int,
}

const _: () = {
    assert!(size_of::<NiBuilder>() == 16);
    assert!(size_of::<NiImage>() == 16);
};

// The eight entries of the C's HLE_FORCE block. They are not NVN names, so they are not in [`super::slots`]'
// table: the game imports them by name from the sdk, and the loader takes each over from there. `hle` is
// built only for the Android release, so the entries are registered there and the functions themselves are
// plain ones here, which the tests below call.
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z32nvnNativeImageBuilderSetDefaultsP21NVNnativeImageBuilder", c"native images are the host's", fn ni_defaults(b: *mut NiBuilder) { h_ni_defaults(b) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z30nvnNativeImageBuilderSetDeviceP21NVNnativeImageBuilderP9NVNdevice", c"native images are the host's", fn ni_device(b: *mut NiBuilder, d: *mut Dev) { h_ni_device(b, d) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z41nvnNativeImageBuilderSetNativeImageHandleP21NVNnativeImageBuilderN2nn2gs17NativeImageHandleE", c"native images are the host's", fn ni_handle(b: *mut NiBuilder, h: u32) { h_ni_handle(b, h) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z40nvnNativeImageBuilderSetMemoryPermissionP21NVNnativeImageBuilder30NVNnativeImageMemoryPermission", c"native images are the host's: the permission has no meaning there", fn ni_perm(b: *mut NiBuilder, p: c_int) { h_ni_perm(b, p) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z30nvnNativeImageBuilderSetFormatP21NVNnativeImageBuilder9NVNformat", c"native images are the host's", fn ni_format(b: *mut NiBuilder, f: c_int) { h_ni_format(b, f) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z24nvnNativeImageInitializeP14NVNnativeImagePK21NVNnativeImageBuilder", c"native images are the host's", fn ni_init(i: *mut NiImage, b: *const NiBuilder) -> c_uint { h_ni_init(i, b) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z22nvnNativeImageFinalizeP14NVNnativeImage", c"native images are the host's", fn ni_fini(i: *mut NiImage) { h_ni_fini(i) });
#[cfg(all(target_os = "android", not(test)))]
hle_force!(c"_Z35nvnTextureInitializeFromNativeImageP10NVNtextureP14NVNnativeImage", c"a linear texture over the picture's memory", fn ni_texture_from(t: *mut Tex, i: *mut NiImage) -> c_uint { h_ni_texture(t, i) });

/// `h_ni_defaults`: the game sets the device first, so it survives the clear.
pub unsafe extern "C" fn h_ni_defaults(b: *mut NiBuilder) {
    // SAFETY: b is the builder the game gave.
    let dev = unsafe { (*b).dev };
    // SAFETY: b is the builder the game gave; the whole record is cleared.
    unsafe {
        *b = NiBuilder::default();
        (*b).dev = dev;
    }
}

/// `h_ni_device`.
pub unsafe extern "C" fn h_ni_device(b: *mut NiBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `h_ni_handle`.
pub unsafe extern "C" fn h_ni_handle(b: *mut NiBuilder, h: u32) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).handle = h };
}

/// `h_ni_perm`: the permission has no meaning there.
pub unsafe extern "C" fn h_ni_perm(_b: *mut NiBuilder, _p: c_int) {}

/// `h_ni_format`.
pub unsafe extern "C" fn h_ni_format(b: *mut NiBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).format = f };
}

/// `h_ni_init`.
pub unsafe extern "C" fn h_ni_init(i: *mut NiImage, b: *const NiBuilder) -> c_uint {
    // SAFETY: b is the builder the game filled and i holds a whole image.
    let b = unsafe { &*b };
    // SAFETY: i is the image object the game gave.
    unsafe {
        *i = NiImage { dev: b.dev, handle: b.handle, format: b.format };
    }
    1
}

/// `h_ni_fini`: nothing was made for the image.
pub unsafe extern "C" fn h_ni_fini(_i: *mut NiImage) {}

/// `h_ni_texture`: a texture over a decoded picture or a camera's. This host has neither, so no handle
/// names a picture: its red line and 0.
pub unsafe extern "C" fn h_ni_texture(_t: *mut Tex, i: *mut NiImage) -> c_uint {
    // SAFETY: i is the image object the game gave.
    crate::log!("[RED] nvnTextureInitializeFromNativeImage: handle {} names no picture", hx(u64::from(unsafe { (*i).handle })));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::obj::Pool;
    use crate::gfx::nvn::cmdbuf;
    use crate::gfx::nvn::obj::{MAGIC_CMD, MAGIC_TEX};
    use crate::gfx::nvn::query;
    use crate::gfx::tex_layout::TARGET_2D;
    use std::ptr::null_mut;

    /// A command buffer as Initialize leaves it.
    fn fresh() -> Cmd {
        let mut c = Cmd {
            magic: MAGIC_CMD,
            recording: 0,
            cur: null_mut(),
            nvn_flag10: 0,
            end: null_mut(),
            begin: null_mut(),
            cb: None,
            cb_data: null_mut(),
            dev: null_mut(),
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
        };
        // SAFETY: c is the test's command buffer.
        unsafe { cmdbuf::nvnCommandBufferInitialize(&mut c, null_mut()) };
        c
    }

    /// A command buffer recording into `mem`, as the game does after AddCommandMemory and BeginRecording.
    fn start(c: &mut Cmd, mem: &mut Vec<u8>) {
        let p = Pool { magic: 0, flags: 0, mem: mem.as_mut_ptr(), size: mem.len() as u64, vp: null_mut(), vmode: 0 };
        // SAFETY: c is the test's command buffer and p is a pool of mem.
        unsafe {
            cmdbuf::nvnCommandBufferAddCommandMemory(c, &p, 0, mem.len());
            cmdbuf::nvnCommandBufferBeginRecording(c);
        }
    }

    #[test]
    fn the_dlss_builder_and_the_parameters_keep_what_they_were_given() {
        let mut b = DlssNet::default();
        // SAFETY: b is the test's.
        unsafe {
            nvnDlssNetworkBuilderSetDefaults(&mut b);
            assert_eq!(b, DlssNet::default());
            nvnDlssNetworkBuilderSetDevice(&mut b, 0x1 as *mut Dev);
            nvnDlssNetworkBuilderSetOutputResolution(&mut b, 1920, 1080);
            nvnDlssNetworkBuilderSetMethod(&mut b, 1);
            nvnDlssNetworkBuilderSetPreset(&mut b, 7);
            nvnDlssNetworkBuilderSetFlags(&mut b, 0xa5);
            nvnDlssNetworkBuilderSetMaxEvaluationEntries(&mut b, 3);
            nvnDlssNetworkBuilderSetTextureIDs(&mut b, null_mut(), null_mut(), 0);
            nvnDlssNetworkBuilderSetStorage(&mut b, null_mut(), 0x1000);
            assert_eq!((b.w, b.h, b.method, b.preset, b.flags), (1920, 1080, 1, 7, 0xa5));
            assert_eq!(nvnDlssNetworkBuilderGetStorageSize(&b), 0x1000);
            // Method 1 is the 3x one: 1920x1080 out, 640x360 in.
            let mut o = [0; 6];
            let mut sharp = -1.0;
            assert_eq!(
                nvnDlssNetworkBuilderGetOptimalSettings(&b, &mut o[0], &mut o[1], &mut o[2], &mut o[3], &mut o[4], &mut o[5], &mut sharp),
                1
            );
            assert_eq!(o, [640, 360, 640, 360, 640, 360]);
            assert_eq!(sharp, 0.0);
            // A null out pointer is not written.
            assert_eq!(
                nvnDlssNetworkBuilderGetOptimalSettings(&b, null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                1
            );
            // Method 2 is the 1x one, any other method the 2x one.
            nvnDlssNetworkBuilderSetMethod(&mut b, 2);
            assert_eq!(nvnDlssNetworkBuilderGetOptimalSettings(&b, &mut o[0], null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()), 1);
            assert_eq!(o[0], 1920);
            nvnDlssNetworkBuilderSetMethod(&mut b, 0);
            assert_eq!(nvnDlssNetworkBuilderGetOptimalSettings(&b, &mut o[0], null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()), 1);
            assert_eq!(o[0], 960);
        }
        let mut n = DlssNet::default();
        let mut p = DlssParams::default();
        // SAFETY: n and p are the test's.
        unsafe {
            nvnDlssNetworkBuilderSetOutputResolution(&mut n, 3840, 2160);
            nvnDlssNetworkBuilderSetMethod(&mut n, 2);
            nvnDlssNetworkBuilderSetFlags(&mut n, 3);
            assert_eq!(nvnDlssNetworkInitialize(&mut n, &b), 1);
            assert_eq!((n.w, n.h, n.method, n.preset, n.flags), (1920, 1080, 0, 7, 0xa5), "the network keeps the builder");
            nvnDlssNetworkFinalize(&mut n);
            assert_eq!(nvnDlssNetworkResize(&mut n, 768, 432), 1, "the sizes are each evaluation's own");
            nvnDlssParametersSetDefaults(&mut p);
            assert_eq!(p.mv, [1.0, 1.0], "the motion scale starts at 1");
            assert_eq!(p.pre_exposure, 1.0);
            assert!(p.tex.iter().all(|t| t.is_null()) && p.iw == 0 && p.ih == 0 && p.reset == 0);
            nvnDlssParametersSetInputSubrectangleSize(&mut p, 640, 360);
            nvnDlssParametersSetInputColorSubrectangleBase(&mut p, 1, 2);
            nvnDlssParametersSetDepthSubrectangleBase(&mut p, 3, 4);
            nvnDlssParametersSetMotionVectorSubrectangleBase(&mut p, 5, 6);
            nvnDlssParametersSetOutputSubrectangleBase(&mut p, 7, 8);
            nvnDlssParametersSetBiasCurrentColorSubrectangleBase(&mut p, 9, 10);
            nvnDlssParametersSetMotionVectorScale(&mut p, 0.5, 0.25);
            nvnDlssParametersSetJitterOffset(&mut p, -0.125, 0.375);
            nvnDlssParametersSetPreExposure(&mut p, 2.5);
            nvnDlssParametersSetHistoryReset(&mut p, 0x101);
            nvnDlssParametersSetEvaluationIndex(&mut p, 4);
            assert_eq!((p.iw, p.ih), (640, 360));
            assert_eq!(p.base, [[1, 2], [3, 4], [5, 6], [7, 8], [9, 10], [0, 0]]);
            assert_eq!(p.mv, [0.5, 0.25]);
            assert_eq!(p.jitter, [-0.125, 0.375]);
            assert_eq!(p.pre_exposure, 2.5);
            assert_eq!(p.reset, 1, "only the low 8 bits are the guest's");
        }
    }

    #[test]
    fn an_evaluation_records_the_network_s_size_and_every_parameter_byte_by_byte() {
        let mut c = fresh();
        let mut mem = vec![0u8; 0x400];
        start(&mut c, &mut mem);
        let n = DlssNet { w: 3840, h: 2160, method: 1, preset: 2, flags: 0xf0 };
        let mut p = DlssParams::default();
        let tex = Tex { magic: MAGIC_TEX, ..Default::default() };
        // SAFETY: c, n, p and tex are the test's.
        unsafe {
            nvnDlssParametersSetDefaults(&mut p);
            p.tex[dlss_tex::COLOR] = &raw const tex;
            p.tex[dlss_tex::DEPTH] = &raw const tex;
            p.iw = 1280;
            p.ih = 720;
            p.base[dlss_tex::MOTION] = [-3, -4];
            p.mv = [2.0, 3.0];
            p.jitter = [0.125, -0.125];
            p.pre_exposure = 4.0;
            p.reset = 9;
            nvnCommandBufferEvaluateDlss(&mut c, &raw const n, &raw const p);
        }
        // SAFETY: c.begin and c.cur lie in the same segment.
        let r = unsafe { c.cur.offset_from(c.begin) } as usize;
        // The record's header is eight bytes and the payload follows it.
        // SAFETY: the record holds at least eight bytes of header.
        let base = unsafe { c.begin.add(8) };
        let d = base.cast::<Dlss>();
        // SAFETY: c holds one record of snap_off::<Dlss>() + 6 texture snapshots.
        unsafe {
            assert_eq!(r, snap_off::<Dlss>() + 8 + dlss_tex::N * size_of::<Tex>());
            assert_eq!((*d).tex[dlss_tex::COLOR].cast::<u8>(), base.add(snap_off::<Dlss>()), "the snapshot lies in the record");
            assert_eq!(
                std::slice::from_raw_parts((*d).tex[dlss_tex::COLOR].cast::<u8>(), size_of::<Tex>()),
                std::slice::from_raw_parts((&raw const tex).cast::<u8>(), size_of::<Tex>()),
                "and holds the texture's own bytes"
            );
            assert_eq!(
                std::slice::from_raw_parts((*d).tex[dlss_tex::DEPTH].cast::<u8>(), size_of::<Tex>()),
                std::slice::from_raw_parts((&raw const tex).cast::<u8>(), size_of::<Tex>())
            );
            assert!((*d).tex[dlss_tex::MOTION].is_null());
            assert_eq!((*d).net, &raw const n as u64);
            assert_eq!(((*d).iw, (*d).ih, (*d).ow, (*d).oh), (1280, 720, 3840, 2160));
            assert_eq!((*d).flags, 0xf0);
            assert_eq!((*d).base[dlss_tex::MOTION], [-3, -4]);
            assert_eq!((*d).mv, [2.0, 3.0]);
            assert_eq!((*d).jitter, [0.125, -0.125]);
            assert_eq!((*d).pre_exposure, 4.0);
            assert_eq!((*d).reset, 1);
        }
    }

    #[test]
    fn pushed_bytes_land_at_their_offset_and_one_past_the_block_is_dropped() {
        let mut c = fresh();
        let mut mem = vec![0u8; 0x100];
        start(&mut c, &mut mem);
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let at = c.cur;
        // SAFETY: c and data are the test's.
        unsafe {
            nvnCommandBufferPushGraphicsConstants(&mut c, 0, 16, 8, data.as_ptr().cast());
            nvnCommandBufferPushComputeConstants(&mut c, 0, 0, 4, data.as_ptr().cast());
            // Beyond the block, and with no data: both dropped, so nothing is written for them.
            let before = c.cur;
            nvnCommandBufferPushGraphicsConstants(&mut c, 0, 0xf8, 16, data.as_ptr().cast());
            nvnCommandBufferPushComputeConstants(&mut c, 0, 0, 8, null_mut());
            assert_eq!(c.cur, before);
        }
        // Each record is its eight-byte header and then its payload.
        // SAFETY: the record holds at least eight bytes of header.
        let g = unsafe { at.add(8) }.cast::<PushConst>();
        // SAFETY: c holds two p_push_const records, 8 + 8 and 8 + 4 bytes.
        unsafe {
            assert_eq!((*g).compute, 0);
            assert_eq!((*g).offset, 16);
            assert_eq!((*g).size, 8);
            assert_eq!(std::slice::from_raw_parts((*g).data.as_ptr().cast::<u8>(), 8), data);
            // The first record is its header and 8 + 8 bytes of payload, rounded up to 8: 24 bytes.
            let k = at.add(24 + 8).cast::<PushConst>();
            assert_eq!((*k).compute, 1);
            assert_eq!((*k).offset, 0);
            assert_eq!((*k).size, 4);
            assert_eq!(std::slice::from_raw_parts((*k).data.as_ptr().cast::<u8>(), 4), &data[0..4]);
        }
    }

    #[test]
    fn a_native_image_has_no_picture_and_answers_zero() {
        let mut b = NiBuilder::default();
        let mut i = NiImage::default();
        // SAFETY: b and i are the test's.
        unsafe {
            h_ni_defaults(&mut b);
            assert!(b.dev.is_null() && b.handle == 0 && b.format == 0);
            h_ni_device(&mut b, 0x1 as *mut Dev);
            h_ni_handle(&mut b, 0x1234);
            h_ni_perm(&mut b, 3);
            h_ni_format(&mut b, 0x19);
            assert_eq!((b.dev, b.handle, b.format), (0x1 as *mut Dev, 0x1234, 0x19));
            assert_eq!(h_ni_init(&mut i, &b), 1);
            assert_eq!((i.dev, i.handle, i.format), (0x1 as *mut Dev, 0x1234, 0x19));
            // No picture source: the texture is its red line and 0, and Finalize clears nothing.
            assert_eq!(h_ni_texture(0x1 as *mut Tex, &raw mut i), 0);
            h_ni_fini(&mut i);
        }
    }

}
