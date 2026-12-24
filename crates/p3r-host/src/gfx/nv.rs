//! `nv::`, the GPU driver glue layer beneath NVN: it creates transfer memory and connects to the nvdrv
//! service. NVN has been replaced wholesale with a host null device, so this layer has nothing to do: the
//! game's allocator callbacks are not kept and the graphics pool is only recorded as initialised, which is
//! what the two boot checks answer with.

use crate::hle_force;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// Set by `nv::InitializeGraphics`, which the host takes over from the driver's own.
static GRAPHICS: AtomicBool = AtomicBool::new(false);

hle_force!(c"_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_", c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do", fn set_allocator(_alloc: *mut c_void, _free: *mut c_void, _realloc: *mut c_void, _user: *mut c_void) {});
hle_force!(c"_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_", c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do", fn set_devtools_allocator(_alloc: *mut c_void, _free: *mut c_void, _realloc: *mut c_void, _user: *mut c_void) {});
hle_force!(c"_ZN2nv18InitializeGraphicsEPvm", c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do", fn initialize_graphics(_mem: *mut c_void, size: u64) {
    GRAPHICS.store(true, SeqCst);
    log!("nv::InitializeGraphics: pool {:.2} MB, recorded (the host's graphics layer allocates its own)", size as f64 / 1048576.0);
});
// The SDK's check tests a flag only its own InitializeGraphics sets. The host takes that function over, so
// the flag is never set and the SDK's check would always stop the game.
hle_force!(c"_ZN2nv9InitCheckEv", c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; nv::InitializeGraphics recorded on the host", fn init_check() {
    if !GRAPHICS.load(SeqCst) {
        die!("nv::InitCheck: graphics not initialised (nv::InitializeGraphics was not called)");
    }
});
// The Switch 2's form of the same check: BootGraphicsSystem runs only inside the driver's
// nv::InitializeGraphics, which the host takes over.
hle_force!(c"_ZN2nn2gs3sdk30CheckGraphicsSystemInitializedEPKcm", c"the graphics system's boot is nv::InitializeGraphics, recorded on the host", fn check_graphics_initialized(who: *const c_char, n: u64) {
    if GRAPHICS.load(SeqCst) {
        return;
    }
    let name = if who.is_null() {
        String::from("?")
    } else {
        // As `%.*s`: at most n bytes, and none after a 0.
        // SAFETY: the caller's name of n bytes, or shorter and ended with a 0.
        let bytes: Vec<u8> = (0..n.min(64) as usize).map(|i| unsafe { *who.add(i) } as u8).take_while(|&b| b != 0).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    die!("{name}: the graphics system is not booted (nv::InitializeGraphics was not called)");
});
