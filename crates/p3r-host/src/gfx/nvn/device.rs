//! The device's NVN functions: the builder, Initialize and Finalize, the integer queries, the handle
//! makers and the two mode switches.
//!
//! This game's SDK is built for the Switch 2, so `dm_sdk_ounce()` is 1 and only that path of
//! `nvnDeviceGetInteger` runs: the NVN2 table, the game's own driver's constants over it, and the API
//! version read once. The X1 table is still there for the items NVN2 reads from the GPU at run time.

use super::obj::{origin, Dev, DevBuilder, MAGIC_DEV};
use super::{slots, sys};
use crate::gfx::deswizzle::nvn_gob_switch2;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::Mutex;

/// `DEVINFO_RT`: an item NVN2 reads from the device's own GPU description at run time.
const RT: i32 = -1;

/// `g_devinfo`: the values measured on Tegra X1, items 0x00 to 0x5F.
static DEVINFO: [i32; 0x60] = [
    55, 15, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, 32, 256, 256, 4, 8, 512, 256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536, 65535, 65535, 65535, 8, 1048576,
    4096, 16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1, 14, 5, 1, 8, 8, 4, 32, 128, 32, 128, 65536, 1, 4, 16384, 134217728, 2048, 16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16,
    1024, 32, 4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128, 4096,
];

/// `g_devinfo2`: the Switch 2's values, items 0x00 to 0xA9.
static DEVINFO2: [i32; 0xAA] = [
    231, 39, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, 32, 256, 256, 4, 8, 512, 256, RT, RT, 4096, 16384, 16, 1024, 1024, 64, 1024, 2147483647, 65535, 65535, 8,
    1048576, 4096, 16, 4096, 1, 1, 1, RT, 16, RT, 201, 201, 20, 0, 1, 8, 8, 4, 32, RT, RT, 128, RT, 1, 4, RT, RT, RT, RT, RT, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16, 2048, 32, 4096,
    65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128, 32, 65535, 1, RT, 256, 16, 65535, 65535, 256, 1, 16, 16, 16, 1, 1, 1, 256, 0, 16, 8, 16, 32, 31,
    536870912, 16777216, 16777216, 1073741824, 32, 1, 64, RT, 1, 2147483647, 32, 32, 4194303, 512, 256, 32, 16383, RT, 8, 0, 0, 4, 256, 16, 0, 1, 31, 0, 64, 1, 58368, 24576, 0,
    256, 262144, RT, RT, 0, 201, 14, 201, 20, 163840, 8, 4, 256, 256, 4, 65536, 201, 5, 1,
];

/// C's `%#x`: a plain 0 for zero, `0x` and the digits otherwise.
fn hx(v: u32) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

/// `nvn_api`, read once: the API version the game's own NVN2 driver would report. A second thread reading
/// it half written answered minor -1 and the game made no graphics system.
static API: Mutex<Option<[c_int; 2]>> = Mutex::new(None);

fn api() -> [c_int; 2] {
    let mut g = API.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = *g {
        return a;
    }
    let m = sys::sdk_major();
    let mut a = [231, DEVINFO2[1]];
    if sys::sdk_nvn2_item(1, &mut a[1]) == 0 {
        a[1] = DEVINFO2[1];
    }
    crate::log!("[nvn] device API {}.{} (SDK {}{})", a[0], a[1], m, if sys::sdk_ounce() != 0 { ", Switch 2" } else { "" });
    *g = Some(a);
    a
}

// ---- the builder ----

/// `nvnDeviceBuilderSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceBuilderSetDefaults(b: *mut DevBuilder) {
    // SAFETY: b is the builder the game gave.
    unsafe { *b = DevBuilder::default() };
}

/// `nvnDeviceBuilderSetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceBuilderSetFlags(b: *mut DevBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).flags = f as u32 };
}

// ---- Initialize and Finalize ----

/// `nvnDeviceInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceInitialize(d: *mut Dev, b: *const DevBuilder) -> c_uint {
    // SAFETY: d is the device object and b the builder the game filled.
    unsafe {
        let o = &mut *d;
        *o = Dev { magic: 0, flags: 0, origin: 0, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        o.magic = MAGIC_DEV;
        o.flags = (*b).flags;
        // The Switch 2's order inside a GOB, for the textures the game tiled itself.
        nvn_gob_switch2.store(sys::sdk_ounce(), std::sync::atomic::Ordering::Relaxed);
        o.origin = origin::LOWER_LEFT;
        sys::set_origin_lower_left(1);
        sys::set_depth_zero(0);
    }
    1
}

/// `nvnDeviceFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceFinalize(d: *mut Dev) {
    // SAFETY: d is the device object the game gave.
    unsafe { (*d).magic = 0 };
}

// ---- the queries ----

/// `nvnDeviceGetProcAddress`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetProcAddress(_d: *const Dev, name: *const c_char) -> *mut c_void {
    slots::lookup(name) as *mut c_void
}

/// `nvnDeviceGetInteger`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetInteger(_d: *const Dev, what: c_int, out: *mut c_int) {
    let w = what as u32;
    let i = w as usize;
    if sys::sdk_ounce() != 0 && i < DEVINFO2.len() && (DEVINFO2[i] != RT || i >= DEVINFO.len()) {
        if DEVINFO2[i] == RT {
            crate::log!(
                "[RED] nvnDeviceGetInteger item {}: NVN2 reads it from the GPU at run time, not known here; returning 0",
                hx(w)
            );
            // SAFETY: the game's out pointer.
            unsafe { *out = 0 };
            return;
        }
        if w > 1 {
            // SAFETY: the game's out pointer.
            unsafe { *out = DEVINFO2[i] };
            // The SDK's own constant where its switch has one: the GPU code versions move with the SDK.
            sys::sdk_nvn2_item(w, out);
            return;
        }
    }
    if i >= DEVINFO.len() {
        crate::log!("[RED] nvnDeviceGetInteger unknown item {}, returning 0", hx(w));
        // SAFETY: the game's out pointer.
        unsafe { *out = 0 };
        return;
    }
    // SAFETY: the game's out pointer.
    unsafe { *out = DEVINFO[i] };
    if w <= 1 {
        // SAFETY: the game's out pointer.
        unsafe { *out = api()[w as usize] };
    }
}

/// `nvnDeviceGetImageHandle`: an image handle is its ID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetImageHandle(_d: *const Dev, id: c_int) -> u64 {
    id as u64
}

/// `nvnDeviceGetSeparateTextureHandle`: a texture handle is its descriptor index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetSeparateTextureHandle(_d: *const Dev, id: c_int) -> u64 {
    id as u64
}

/// `nvnDeviceGetSeparateSamplerHandle`: the sampler index goes in bit 20 and above, as in a combined handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetSeparateSamplerHandle(_d: *const Dev, id: c_int) -> u64 {
    (id as u64) << 20
}

/// `nvnDeviceInstallDebugCallback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceInstallDebugCallback(d: *mut Dev, cb: *mut c_void, data: *mut c_void, enable: c_uint) {
    // SAFETY: d is the device object the game gave.
    unsafe {
        let o = &mut *d;
        o.dbg_cb = if enable & 0xff != 0 { cb } else { std::ptr::null_mut() };
        o.dbg_data = data;
    }
}

/// `nvnDeviceSetWindowOriginMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceSetWindowOriginMode(d: *mut Dev, m: c_int) {
    // SAFETY: d is the device object the game gave.
    unsafe { (*d).origin = m };
    sys::set_origin_lower_left(i32::from(m == origin::LOWER_LEFT));
    crate::log!(
        "[nvn] window origin {}",
        if m != 0 { "upper left (as D3D / Metal)" } else { "lower left (GL)" }
    );
}

/// `nvnDeviceSetDepthMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceSetDepthMode(d: *mut Dev, m: c_int) {
    // SAFETY: d is the device object the game gave.
    unsafe { (*d).depth_mode = m };
    sys::set_depth_zero(i32::from(m != 0));
    crate::log!(
        "[nvn] depth mode {}",
        if m != 0 { "near=0 (as D3D / Metal)" } else { "near=-w (GL)" }
    );
}

/// `nvnDeviceGetWindowOriginMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetWindowOriginMode(d: *const Dev) -> c_int {
    // SAFETY: d is the device object the game gave.
    unsafe { (*d).origin }
}

/// `nvnDeviceGetDepthMode`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceGetDepthMode(d: *const Dev) -> c_int {
    // SAFETY: d is the device object the game gave.
    unsafe { (*d).depth_mode }
}

/// `nvnDeviceFinalizeCommandHandle`: nothing to do, the command memory is the game's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnDeviceFinalizeCommandHandle(_d: *mut Dev, _h: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    use super::sys::SERIAL;

    /// hle_nvn.c is gone. Its `g_devinfo` ran from `[0x00]` to `[0x5F]` and its `g_devinfo2` from
    /// `[0x00]` to `[0xA9]`, every item written, so both arrays are dense and of that length; these are
    /// the values read off its designated initialisers.
    #[test]
    fn the_tables_are_the_c_s_and_have_no_gap() {
        assert_eq!(DEVINFO.len(), 0x60);
        assert_eq!(DEVINFO2.len(), 0xAA);
        assert_eq!((DEVINFO[0x00], DEVINFO[0x01], DEVINFO[0x2B], DEVINFO[0x5F]), (55, 15, 262144, 4096));
        assert_eq!((DEVINFO2[0x00], DEVINFO2[0x01], DEVINFO2[0x2E], DEVINFO2[0xA9]), (231, 39, 201, 1));
        // The items NVN2 reads from the GPU at run time, and the two the X1 table does not reach.
        assert_eq!((DEVINFO2[0x17], DEVINFO2[0x62], DEVINFO2[0x99]), (RT, RT, RT));
        assert_ne!(DEVINFO[0x60.min(DEVINFO.len() - 1)], 0);
    }

    /// `nvnDeviceGetInteger` for one item.
    fn item(what: c_int) -> c_int {
        let mut out = -1;
        // SAFETY: the device pointer is not read, and out is the caller's.
        unsafe { nvnDeviceGetInteger(std::ptr::null(), what, &mut out) };
        out
    }

    #[test]
    fn a_switch2_item_comes_from_the_nvn2_table() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        // 0x82 is above the X1 table and has no run-time value: the Switch 2 table answers it.
        assert_eq!(item(0x82), DEVINFO2[0x82]);
    }

    #[test]
    fn the_sdk_s_constant_overrides_one() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        sys::set_nvn2_item(0x2E, 7);
        assert_eq!(item(0x2E), 7);
    }

    #[test]
    fn an_item_nvn2_reads_at_run_time_is_zero() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        // 0x62 is DEVINFO_RT and above the X1 table's end.
        assert_eq!(item(0x62), 0);
    }

    #[test]
    fn a_runtime_item_below_the_x1_table_keeps_the_x1_value() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        // 0x2B is DEVINFO_RT and below 0x60: the X1 table answers it.
        assert_eq!(item(0x2B), DEVINFO[0x2B]);
    }

    #[test]
    fn an_item_past_both_tables_is_zero() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        assert_eq!(item(0xAB), 0);
    }

    #[test]
    fn the_api_version_is_the_switch2_s() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_ounce(true);
        // The version is read once, so the test starts from no reading at all, and the SDK has no constant
        // of its own for item 1: the Switch 2 table's minor answers.
        *API.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert_eq!((item(0), item(1)), (231, DEVINFO2[1]));
    }

    #[test]
    fn the_handles_are_the_id() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the device pointer is not read.
        unsafe {
            assert_eq!(nvnDeviceGetImageHandle(std::ptr::null(), 5), 5);
            assert_eq!(nvnDeviceGetSeparateTextureHandle(std::ptr::null(), 5), 5);
            assert_eq!(nvnDeviceGetSeparateSamplerHandle(std::ptr::null(), 5), 5 << 20);
            // A negative ID sign extends, as C's (uint64_t)id does.
            assert_eq!(nvnDeviceGetImageHandle(std::ptr::null(), -1), u64::MAX);
        }
    }

    #[test]
    fn the_modes_are_stored_and_announced() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut d = Dev { magic: MAGIC_DEV, flags: 0, origin: origin::UPPER_LEFT, depth_mode: 1, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        // SAFETY: d is the device object the test owns.
        unsafe {
            nvnDeviceSetWindowOriginMode(&mut d, origin::LOWER_LEFT);
            assert_eq!(nvnDeviceGetWindowOriginMode(&d), origin::LOWER_LEFT);
            nvnDeviceSetDepthMode(&mut d, 0);
            assert_eq!(nvnDeviceGetDepthMode(&d), 0);
        }
        let calls = sys::calls();
        assert!(calls.contains(&sys::Call::OriginLowerLeft(1)), "{calls:?}");
        assert!(calls.contains(&sys::Call::DepthZero(0)), "{calls:?}");
    }

    #[test]
    fn the_debug_callback_is_taken_only_when_enabled() {
        let mut d = Dev { magic: MAGIC_DEV, flags: 0, origin: 0, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        let cb = 0x1234 as *mut c_void;
        // SAFETY: d is the device object the test owns.
        unsafe {
            nvnDeviceInstallDebugCallback(&mut d, cb, std::ptr::null_mut(), 0x101);
            assert_eq!(d.dbg_cb, cb);
            nvnDeviceInstallDebugCallback(&mut d, cb, std::ptr::null_mut(), 0);
            assert!(d.dbg_cb.is_null());
        }
    }

    #[test]
    fn initialize_sets_the_defaults_and_the_gob_order() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        sys::set_ounce(true);
        let mut d = Dev { magic: 0, flags: 7, origin: 0, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        let b = DevBuilder { flags: 3 };
        // SAFETY: d and b are the test's.
        assert_eq!(unsafe { nvnDeviceInitialize(&mut d, &b) }, 1);
        assert_eq!(d.magic, MAGIC_DEV);
        assert_eq!(d.flags, 3);
        assert_eq!(d.origin, origin::LOWER_LEFT);
        assert_eq!(nvn_gob_switch2.load(std::sync::atomic::Ordering::Relaxed), 1);
        let calls = sys::calls();
        assert!(calls.contains(&sys::Call::OriginLowerLeft(1)));
        assert!(calls.contains(&sys::Call::DepthZero(0)));
    }

    #[test]
    fn finalize_clears_the_magic() {
        let mut d = Dev { magic: MAGIC_DEV, flags: 0, origin: 0, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        // SAFETY: d is the test's.
        unsafe { nvnDeviceFinalize(&mut d) };
        assert_eq!(d.magic, 0);
    }

    #[test]
    fn the_proc_address_answers_a_thunk_or_nothing() {
        // SAFETY: the device pointer is not read, and the names live for the calls.
        unsafe {
            assert!(!nvnDeviceGetProcAddress(std::ptr::null(), c"nvnDeviceInitialize".as_ptr()).is_null());
            assert!(nvnDeviceGetProcAddress(std::ptr::null(), c"nvnNoSuchFunction".as_ptr()).is_null());
        }
    }
}