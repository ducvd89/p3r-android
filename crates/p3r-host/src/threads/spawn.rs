//! Guest threads the host starts for its own work that calls the game's code (the audio renderer,
//! the movie player): made by the SDK's `nn::os`, so ThreadType, handle and TLS are in place and the
//! game's allocator and locks work on them.

use std::ffi::{CStr, c_char, c_int, c_void};

use super::sched::*;

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
}

type Body = unsafe extern "C" fn(*mut c_void);
type Create = unsafe extern "C" fn(*mut c_void, Body, *mut c_void, *mut c_void, usize, c_int) -> c_int;
type OnThread = unsafe extern "C" fn(*mut c_void);
type Malloc = unsafe extern "C" fn(usize) -> *mut c_void;

fn need(name: &CStr) -> *mut c_void {
    // SAFETY: a NUL-terminated symbol name.
    let p = unsafe { guest_sym(name.as_ptr()) };
    if p.is_null() {
        die!("host guest thread: missing symbol {name:?}");
    }
    p
}

/// # Safety
/// `name` is an SDK function of signature `F`.
unsafe fn sdk<F: Copy>(name: &CStr) -> F {
    let p = need(name);
    std::mem::transmute_copy::<*mut c_void, F>(&p)
}

struct Start {
    f: Body,
    arg: *mut c_void,
}

#[repr(C, align(16))]
struct HostThread {
    /// `nn::os::ThreadType` (0x1c0 bytes) first: the handle callers get points at it.
    thread: [u8; 0x200],
    stack: *mut c_void,
}

unsafe extern "C" fn trampoline(p: *mut c_void) {
    // SAFETY: the box `dm_guest_thread_spawn` made for this thread.
    let Start { f, arg } = *unsafe { Box::from_raw(p.cast::<Start>()) };
    // Marked as the host's: handoffs do not wait for it and it is not one of the game's threads.
    if let Some(me) = current() {
        lock().me(me.tid).host_owned = true;
    }
    // SAFETY: the caller's function and argument.
    unsafe { f(arg) };
}

/// On a guest thread only (the SDK makes SVCs).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_guest_thread_spawn(f: Body, arg: *mut c_void, prio: c_int, stack_size: usize) -> *mut c_void {
    let size = stack_size.next_multiple_of(0x1000);
    let t = Box::into_raw(Box::new(HostThread { thread: [0; 0x200], stack: std::ptr::null_mut() }));
    // SAFETY: SDK functions of these signatures. The stack comes from the SDK's malloc: CreateThread
    // maps it, and host memory has no guest backing. It is kept until DestroyThread.
    unsafe {
        let malloc: Malloc = sdk(c"malloc");
        (*t).stack = malloc(size + 0xfff);
        if (*t).stack.is_null() {
            die!("host guest thread: stack allocation failed");
        }
        let stack = ((*t).stack as usize).next_multiple_of(0x1000) as *mut c_void;
        let create: Create = sdk(c"_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mi");
        let start: OnThread = sdk(c"_ZN2nn2os11StartThreadEPNS0_10ThreadTypeE");
        let body = Box::into_raw(Box::new(Start { f, arg }));
        let rc = create((&raw mut (*t).thread).cast(), trampoline, body.cast(), stack, size, prio);
        if rc != 0 {
            die!("host guest thread: CreateThread failed {rc:#x}");
        }
        start((&raw mut (*t).thread).cast());
    }
    t.cast()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_guest_thread_join(t: *mut c_void) {
    // SAFETY: a thread `dm_guest_thread_spawn` returned, joined once.
    unsafe {
        let wait: OnThread = sdk(c"_ZN2nn2os10WaitThreadEPNS0_10ThreadTypeE");
        let destroy: OnThread = sdk(c"_ZN2nn2os13DestroyThreadEPNS0_10ThreadTypeE");
        let free: OnThread = sdk(c"free");
        wait(t);
        destroy(t);
        let t = Box::from_raw(t.cast::<HostThread>());
        free(t.stack);
    }
}
