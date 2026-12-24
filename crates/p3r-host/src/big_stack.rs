//! Running a take-over on a big host stack (`hle_force_big!`, hle.h `HLE_FORCE_BIG`).
//!
//! A take-over runs on the stack of the guest thread that calls it, and a game may give a thread only
//! 8 KB: the file system's answers need more. What is registered is a stub that loads the function's
//! address into x16 and jumps to `dm_bigstack_enter`. On a guest stack, that switches to this thread's
//! own 512 KB host stack, calls the function with x0-x8 and d0-d7 as they came and the caller's first
//! two stack slots, and switches back. Elsewhere it jumps straight through.
//!
//! After a switch the host stack's top holds, downwards: the game's return address, the frame on the
//! guest stack, x19..x28 as pairs, and the two copied stack slots.

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    // hle_svc.c: whether the address is in the guest's block, where guest stacks are
    fn dm_guest_as_contains(a: usize) -> c_int;
    static dm_bigstack_ret: u8;
}

const SIZE: usize = 512 << 10;
const GUARD: usize = 16 << 10;

/// The key whose value is this thread's stack top. A pthread key, not `thread_local!`: its destructor
/// unmaps the stack when a thread ends.
static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();

unsafe extern "C" fn unmap(top: *mut c_void) {
    libc::munmap(top.byte_sub(SIZE + GUARD), SIZE + GUARD);
}

/// The top of this thread's host stack when `sp` is on a guest stack; 0 for no switch.
extern "C" fn stack_top(sp: usize) -> usize {
    // SAFETY: a question about an address; pthread calls on a key made here.
    unsafe {
        if dm_guest_as_contains(sp) == 0 {
            return 0;
        }
        let key = *KEY.get_or_init(|| {
            let mut k = 0;
            if libc::pthread_key_create(&mut k, Some(unmap)) != 0 {
                die!("big stack pthread_key_create");
            }
            k
        });
        let top = libc::pthread_getspecific(key);
        if !top.is_null() { top as usize } else { map_stack(key) }
    }
}

#[cold]
#[inline(never)]
unsafe fn map_stack(key: libc::pthread_key_t) -> usize {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
    let m = libc::mmap(std::ptr::null_mut(), SIZE + GUARD, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0);
    if m == libc::MAP_FAILED {
        log!("[RED] big stack mapping failed, staying on the guest stack this time");
        return 0;
    }
    // running off the host stack crashes on the guard instead of corrupting another mapping
    libc::mprotect(m, GUARD, libc::PROT_NONE);
    let top = m.byte_add(GUARD + SIZE);
    libc::pthread_setspecific(key, top);
    top as usize
}

/// This thread's host stack top, when a switch ever happened on it.
fn own_top() -> Option<*const u64> {
    // SAFETY: a key made by `stack_top`.
    let top = unsafe { libc::pthread_getspecific(*KEY.get()?) };
    (!top.is_null()).then_some(top.cast())
}

/// For a `HLE_FORCE_BIG` function that logs its call site: pass `__builtin_return_address(0)`, which
/// after a switch is the entry's own, and get the game's. Only a thread's outermost take-over switches
/// (a nested one already runs off the guest block), so the slot belongs to the call in progress.
#[unsafe(no_mangle)]
pub extern "C" fn dm_bigstack_caller(ra: *const c_void) -> *const c_void {
    // SAFETY: the address of a label below; the slot under the top holds the game's return address.
    unsafe {
        match own_top() {
            Some(top) if ra == (&raw const dm_bigstack_ret).cast() => *top.sub(1) as *const c_void,
            _ => ra,
        }
    }
}

/// If `cur_sp` is on this thread's host stack, gives the guest's sp, fp, lr and x19..x28 as they were
/// at the switch: a thread paused in a native wait there still shows the game's collector its roots
/// (GetThreadContext3). Returns 1 when it did.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_bigstack_guest_ctx(cur_sp: usize, sp: *mut u64, fp: *mut u64, lr: *mut u64, x19_28: *mut [u64; 10]) -> c_int {
    let Some(top) = own_top() else { return 0 };
    if cur_sp < top as usize - SIZE || cur_sp >= top as usize {
        return 0;
    }
    let below = |n: usize| *top.sub(n);
    let frame = below(2);
    *sp = frame + 0xa0;
    *fp = *((frame + 0x90) as *const u64);
    *lr = below(1);
    // each pair was pushed with the lower register at the lower address
    *x19_28 = [4, 3, 6, 5, 8, 7, 10, 9, 12, 11].map(below);
    1
}

// x16 = the function. The frame on the calling stack is 0xa0 bytes: x0-x8 and x16, d0-d7, x29 / x30.
std::arch::global_asm!(
    ".pushsection .text.dm_bigstack,\"ax\",%progbits",
    ".p2align 2",
    ".globl dm_bigstack_enter",
    ".hidden dm_bigstack_enter",
    "dm_bigstack_enter:",
    "sub sp, sp, #0xa0",
    "stp x29, x30, [sp, #0x90]",
    "add x29, sp, #0x90",
    "stp x0, x1, [sp, #0x00]",
    "stp x2, x3, [sp, #0x10]",
    "stp x4, x5, [sp, #0x20]",
    "stp x6, x7, [sp, #0x30]",
    "stp x8, x16, [sp, #0x40]",
    "stp d0, d1, [sp, #0x50]",
    "stp d2, d3, [sp, #0x60]",
    "stp d4, d5, [sp, #0x70]",
    "stp d6, d7, [sp, #0x80]",
    "mov x0, sp",
    "bl {top}",
    "mov x17, x0",
    "ldp x0, x1, [sp, #0x00]",
    "ldp x2, x3, [sp, #0x10]",
    "ldp x4, x5, [sp, #0x20]",
    "ldp x6, x7, [sp, #0x30]",
    "ldp x8, x16, [sp, #0x40]",
    "ldp d0, d1, [sp, #0x50]",
    "ldp d2, d3, [sp, #0x60]",
    "ldp d4, d5, [sp, #0x70]",
    "ldp d6, d7, [sp, #0x80]",
    "cbz x17, 4f",
    "mov x9, sp",
    "ldr x10, [x9, #0x98]",
    "mov sp, x17",
    "stp x9, x10, [sp, #-16]!",
    // the guest's callee-saved registers, for dm_bigstack_guest_ctx
    "stp x19, x20, [sp, #-16]!",
    "stp x21, x22, [sp, #-16]!",
    "stp x23, x24, [sp, #-16]!",
    "stp x25, x26, [sp, #-16]!",
    "stp x27, x28, [sp, #-16]!",
    // the caller's first two stack slots (its sp before this frame)
    "ldp x11, x12, [x9, #0xa0]",
    "stp x11, x12, [sp, #-16]!",
    "blr x16",
    ".globl dm_bigstack_ret",
    ".hidden dm_bigstack_ret",
    "dm_bigstack_ret:",
    "ldr x9, [sp, #96]", // the frame, above the 2 copied slots and x19..x28
    "mov sp, x9",
    "ldp x29, x30, [sp, #0x90]",
    "add sp, sp, #0xa0",
    "ret",
    "4:",
    "ldp x29, x30, [sp, #0x90]",
    "add sp, sp, #0xa0",
    "br x16",
    ".popsection",
    top = sym stack_top,
);
