//! SDK functions that would connect to a Horizon service the host does not have: nothing is connected,
//! and the service's later functions are answered one by one where they are used.

use crate::hle::{NnResult, RES_OK};
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

unsafe extern "C" {
    // hle_thread.c: stands for connecting to a service; threads started so far get to run
    fn dm_thread_service_connect();
}

macro_rules! no_op {
    ($($sym:literal, $why:literal, $name:ident, $what:literal;)*) => {
        $( hle_force!($sym, $why, fn $name() {
            log!("init takeover: {} (no-op)", $what);
        }); )*
    };
}
no_op! {
    c"nndiagStartup", c"connect to the lm log service; the host prints diagnostic logs itself", diag_startup, "nndiagStartup";
    c"_ZN2nn2oe10InitializeEv", c"connect to the am/oe environment services; environment queries answer with host defaults", oe_initialize, "oe::Initialize";
    c"_ZN2nn3aoc10InitializeEv", c"add-on content service: no session; the owned list comes from the host's aoc functions", aoc_initialize, "aoc::Initialize";
    c"_ZN2nn3err26InitializeContextWriterApiEv", c"connect to the error context service; the host does not report", err_context, "err::InitializeContextWriterApi";
    c"_ZN2nn2fs24InitializeForApplicationEv", c"connect to the file service; the host serves files from its own file system and the RomFS", fs_initialize, "fs::InitializeForApplication";
    c"_ZN2nn4pctl10InitializeEv", c"connect to parental controls; there are none", pctl_initialize, "pctl::Initialize";
    c"_ZN2nn4diag34InitializeApplicationAbortObserverEv", c"register with the system's abort observer; the host's signal handler reports crashes", abort_observer, "diag::InitializeApplicationAbortObserver";
}

// nn::ro. The host has no ldr:ro service, and this game has no modules to load at run time.

/// A failure under the ro module (22).
const RO_FAIL: NnResult = 22 | (1 << 9);

hle_force!(c"_ZN2nn2ro10InitializeEv", c"connect to the ldr:ro service; the host has none, lookups search the loaded modules", fn ro_initialize() -> NnResult {
    log!("init takeover: ro::Initialize (no-op)");
    dm_thread_service_connect();
    RES_OK
});

hle_force!(c"_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE", c"unload a run-time module: there are none", fn ro_unload(module: *const c_void) {
    log!("[RED] ro::UnloadModule: not a loaded module ({module:p})");
});

hle_force!(c"_ZN2nn2ro18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv", c"register an NRR: nothing to check, no module is loaded at run time",
fn ro_register(_info: *mut c_void, nrr: *const u8) -> NnResult {
    if nrr.is_null() || std::slice::from_raw_parts(nrr, 4) != b"NRR0" {
        return RO_FAIL;
    }
    // Version 1 (the byte at +5, the Switch 2's) has a header 0x180 bytes longer before the same fields
    let header = if *nrr.add(5) == 1 { 0x4c0 } else { 0x340 };
    let count = nrr.add(header + 4).cast::<u32>().read_unaligned();
    static TOLD: AtomicU32 = AtomicU32::new(0);
    if TOLD.fetch_add(1, Relaxed) < 20 {
        log!("ro::RegisterModuleInfo: NRR with {count} hashes");
    }
    RES_OK
});

// nvdrv, the NVIDIA driver service. The host takes over NVN entirely; only the SDK movie library's
// hardware decoder opens /dev/nvhost-* itself, and the SDK aborts without the service. Every open
// fails, so the decoder takes its own failure path.

/// NvError "not initialized".
const NV_ERR: i32 = 3;

hle_force!(c"NvOsDrvOpen", c"nvdrv open device: the host has no nvdrv, returns -1", fn nv_open(path: *const c_char) -> i32 {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.swap(true, Relaxed) {
        let path = if path.is_null() { "(null)".into() } else { CStr::from_ptr(path).to_string_lossy() };
        log!("[RED] nvdrv: cannot open {path} (the host has no nvdrv; only hardware movie decoding uses it)");
    }
    -1
});
hle_force!(c"NvOsDrvClose", c"nvdrv close device; nothing to do", fn nv_close(_fd: i32) {});
hle_force!(c"NvOsDrvIoctl", c"nvdrv ioctl: returns an error", fn nv_ioctl(_fd: i32) -> i32 { NV_ERR });
hle_force!(c"NvOsDrvIoctl2", c"nvdrv ioctl2: returns an error", fn nv_ioctl2(_fd: i32) -> i32 { NV_ERR });
hle_force!(c"NvOsDrvIoctl3", c"nvdrv ioctl3: returns an error", fn nv_ioctl3(_fd: i32) -> i32 { NV_ERR });
hle_force!(c"_Z17NvOsDrvQueryEventijPN2nn2os15SystemEventTypeE", c"nvdrv query event: returns an error", fn nv_query_event(_fd: i32) -> i32 { NV_ERR });
