//! The front end (`front.h`) and the host's entry. The guest runs on the calling thread.
//! The window does not pass through here: the launcher hands its Surface to the Vulkan replay. The
//! keyboard, the user picker and the controller screen are the app's (`input::launcher`).

use std::ffi::{c_char, c_int, c_void};

unsafe extern "C" {
    // vka_pso.c
    fn vka_pso_prepare_launch();
    // input/launcher.rs
    fn android_text_input(
        title: *const c_char,
        sub: *const c_char,
        guide: *const c_char,
        initial: *const c_char,
        max_chars: c_int,
        min_chars: c_int,
        out: *mut c_char,
        out_cap: c_int,
    ) -> c_int;
    fn android_user_select(names: *const *const c_char, offered: *const c_int, n: c_int, def: c_int) -> c_int;
    fn android_controller_support(arg: *const c_void, count: *mut c_int) -> c_int;
    // hle_swkbd.c: this input's shortest length; OK stays disabled until the text is that long.
    static g_swkbd_min_chars: c_int;
    // Bionic
    fn mallopt(param: c_int, value: c_int) -> c_int;
    // main.c
    #[link_name = "main"]
    fn host_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

/// Runs the guest, after the cold pipelines of a shipped seed are built.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn front_run(guest: unsafe extern "C" fn()) {
    vka_pso_prepare_launch();
    log!("front end: the guest runs on this thread; presents go to the app's window");
    guest();
}

#[unsafe(no_mangle)]
pub extern "C" fn front_metal_layer() -> *mut c_void {
    std::ptr::null_mut()
}

/// Not known.
#[unsafe(no_mangle)]
pub extern "C" fn front_screen_max_fps() -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn front_text_input(
    title: *const c_char,
    sub: *const c_char,
    guide: *const c_char,
    initial: *const c_char,
    max_chars: c_int,
    out: *mut c_char,
    out_cap: c_int,
) -> c_int {
    android_text_input(title, sub, guide, initial, max_chars, g_swkbd_min_chars.max(0), out, out_cap)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn front_user_select(names: *const *const c_char, offered: *const c_int, n: c_int, def: c_int) -> c_int {
    android_user_select(names, offered, n, def)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn front_controller_support(arg: *const c_void, count: *mut c_int) -> c_int {
    android_controller_support(arg, count)
}

/// Bionic's `M_BIONIC_SET_HEAP_TAGGING_LEVEL` and `M_HEAP_TAGGING_LEVEL_NONE`.
const SET_HEAP_TAGGING: c_int = -204;

/// The host, on the app's own thread for it (`java::start`), which is not attached to the VM. Heap
/// pointer tagging goes off first: the host gives malloc'd blocks to the guest, which compares and masks
/// pointers as untagged ones.
///
/// # Safety
/// `argc` strings and a null after them.
pub unsafe fn run_host(argc: c_int, argv: *mut *mut c_char) -> c_int {
    if mallopt(SET_HEAP_TAGGING, 0) == 0 {
        log!("[RED] heap pointer tagging could not be turned off: guest code sees tagged pointers");
    }
    host_main(argc, argv)
}

/// `libnxhost.map` exports the name, so it has to exist. Nothing to set up: only asks for JNI 1.6.
#[unsafe(no_mangle)]
pub extern "C" fn JNI_OnLoad(_vm: *mut c_void, _reserved: *mut c_void) -> c_int {
    0x0001_0006
}
