//! The `nn::vi` take-overs and the frame history's share of the present.

use super::history::{FRAME_WORDS, VFH, History};
use crate::clock::{guest_ns, now_ns};
use crate::hle::{NnResult, RES_OK};
use crate::hle_force;
use std::ffi::{c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{MutexGuard, PoisonError};

/// `nn::vi::Display`, `nn::vi::Layer` and `nn::vi::NativeWindow` are opaque to the game, which only hands
/// them back: static memory, the SDK's magic first so a dump of one reads as its type.
#[repr(C)]
struct Display {
    magic: u32,
}
#[repr(C)]
struct Layer {
    magic: u32,
}
#[repr(C)]
struct NativeWindow {
    magic: u32,
    layer: *mut Layer,
}

/// Writable static memory: the game's SDK holds these pointers and may write through them, as it does in
/// the C. An ordinary `static` would land in read-only memory and fault.
struct Obj<T>(std::cell::UnsafeCell<T>);
// SAFETY: the host never reads or writes it after start; only its address is handed out.
unsafe impl<T> Sync for Obj<T> {}

static DISPLAY: Obj<Display> = Obj(std::cell::UnsafeCell::new(Display { magic: 0x5053_4944 }));
static LAYER: Obj<Layer> = Obj(std::cell::UnsafeCell::new(Layer { magic: 0x5259_414c }));
static NATIVE: Obj<NativeWindow> = Obj(std::cell::UnsafeCell::new(NativeWindow { magic: 0x4e49_574e, layer: std::ptr::null_mut() }));

hle_force!(c"_ZN2nn2vi10InitializeEv", c"display service init; the host has no vi service", fn init() {});
hle_force!(c"_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE", c"open default display; the host returns a static object", fn open_display(out: *mut *const Display) -> NnResult {
    // SAFETY: the SDK's out parameter, and the object's memory.
    unsafe { out.write(&*DISPLAY.0.get()) };
    RES_OK
});
hle_force!(c"_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE", c"create layer; the host returns a static object", fn create_layer(out: *mut *const Layer, _disp: *mut Display) -> NnResult {
    // SAFETY: the SDK's out parameter, and the object's memory.
    unsafe { out.write(&*LAYER.0.get()) };
    RES_OK
});
hle_force!(c"_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE", c"native window handle, passed to the NVN window builder; the host returns a static object", fn get_native_window(out: *mut *const NativeWindow, _layer: *mut Layer) -> NnResult {
    // SAFETY: the SDK's out parameter, and the object's memory.
    unsafe { out.write(&*NATIVE.0.get()) };
    RES_OK
});
hle_force!(c"_ZN2nn2vi20GetLatestFrameNumberEPmPKNS0_5LayerE", c"the layer's latest frame number: the frames presented so far", fn frame_number(out: *mut u64, _layer: *const c_void) -> NnResult {
    let latest = crate::gfx::nvn::stats::dm_nvn_frame_count();
    // SAFETY: the SDK's out parameter.
    unsafe { out.write(latest) };
    RES_OK
});
hle_force!(c"_ZN2nn2vi8FinalizeEv", c"display service shutdown; the host has no vi service", fn finalize() {});

static HISTORY: Mutex<History> = Mutex::new(History::new());
/// The history's first answer is logged once: it tells whether any flip ever came.
static LOGGED: AtomicBool = AtomicBool::new(false);
/// The extended swap interval is asked for once and logged once.
static LOGGED_EXT: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, History> {
    HISTORY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn presented_time(ticket: u64) -> f64 {
    // SAFETY: the present's record of that ticket.
    crate::gfx::present::live::mtl_presented_time(ticket)
}

/// Called at every present, with the frame number GetLatestFrameNumber will answer with.
#[unsafe(no_mangle)]
pub extern "C" fn dm_vi_frame_queued(frame: u64) {
    let mut queued = 0;
    let mut done = 0;
    // SAFETY: two out parameters. The present's own lock, taken and released here, before ours.
    unsafe { crate::gfx::present::live::mtl_present_progress(&raw mut queued, &raw mut done) };
    lock().queue(frame, queued, guest_ns());
}

hle_force!(c"_ZN2nn2vi16ListFrameHistoryEPNS0_9FrameInfoEiPKNS0_5LayerE", c"the layer's frame history: the last 8 presents, newest first, shown once the present handed them on", fn frame_history(out: *mut c_void, n: c_int, _layer: *const c_void) -> c_int {
    if out.is_null() || n <= 0 {
        return VFH as c_int;
    }
    let mut queued = 0;
    let mut done = 0;
    // SAFETY: two out parameters. Taken before the history's lock, as in the C.
    unsafe { crate::gfx::present::live::mtl_present_progress(&raw mut queued, &raw mut done) };
    let (gnow, hnow, latest) = (guest_ns(), now_ns(), crate::gfx::nvn::stats::dm_nvn_frame_count());
    // SAFETY: the SDK's buffer holds n FrameInfos of 40 bytes and the loop writes no more than min(n, VFH)
    // of them, so the slice never reaches past the buffer.
    let words = unsafe { std::slice::from_raw_parts_mut(out.cast::<u64>(), (n as usize).min(VFH) * FRAME_WORDS) };
    let k = lock().list(words, n as usize, latest, done, gnow, hnow, presented_time);
    if k != 0 && !LOGGED.swap(true, SeqCst) {
        log!("vi::ListFrameHistory: {k} of the last {VFH} presents returned (up to frame {latest}, the present at {done})");
    }
    k as c_int
});

// ---------- Switch 2 SDKs: HDR and VRR ----------
// The SDK's versions check the display against its own default display object and forward the layer to
// vi2, whose layer object the host never made. The host's output is SDR at a fixed refresh rate: no HDR
// output, no VRR, and the layer's metadata has nothing to apply to.

hle_force!(c"_ZN2nn2vi21QueryDisplayHdrStatusEPbPNS0_15HdrOutputFormatEPtPKNS0_7DisplayE", c"display HDR status: SDR output (the host presents SDR)", fn hdr_status(on: *mut u8, fmt: *mut u32, peak: *mut u16, _disp: *const c_void) -> NnResult {
    // SAFETY: three out parameters, each of them the SDK's.
    unsafe {
        if !on.is_null() {
            on.write(0);
        }
        if !fmt.is_null() {
            fmt.write(0);
        }
        if !peak.is_null() {
            peak.write(0);
        }
    }
    RES_OK
});
hle_force!(c"_ZN2nn2vi25QueryDisplayHdrPaperWhiteEPtPKNS0_7DisplayE", c"display HDR paper white: 203 nits (BT.2408); HDR is off", fn hdr_paper_white(nits: *mut u16, _disp: *const c_void) -> NnResult {
    // SAFETY: the SDK's out parameter.
    unsafe {
        if !nits.is_null() {
            nits.write(203);
        }
    }
    RES_OK
});
hle_force!(c"_ZN2nn2vi23SetDisplayVrrCapabilityEPNS0_7DisplayEb", c"display VRR capability: the host has no VRR", fn set_vrr(_disp: *mut Display, _on: u32) -> NnResult { RES_OK });
hle_force!(c"_ZN2nn2vi28SetLayerExtendedSwapIntervalEPNS0_5LayerEii", c"layer extended swap interval: needs VRR, which the host has not; NVN's swap interval stays", fn extended_swap_interval(_layer: *mut Layer, a: c_int, b: c_int) -> NnResult {
    if !LOGGED_EXT.swap(true, SeqCst) {
        log!("vi::SetLayerExtendedSwapInterval {a} {b}: no VRR on the host, the NVN swap interval stays");
    }
    RES_OK
});
hle_force!(c"_ZN2nn2vi52SetLayerNextHdrExtendedContentLuminanceRangeMetadataEPNS0_5LayerEtt", c"layer HDR metadata: SDR output, nothing to apply", fn hdr_extended_luminance(_layer: *mut Layer, _lo: u32, _hi: u32) -> NnResult { RES_OK });
hle_force!(c"_ZN2nn2vi52SetLayerNextHdrStandardContentLuminanceRangeMetadataEPNS0_5LayerEtt", c"layer HDR metadata: SDR output, nothing to apply", fn hdr_standard_luminance(_layer: *mut Layer, _lo: u32, _hi: u32) -> NnResult { RES_OK });
