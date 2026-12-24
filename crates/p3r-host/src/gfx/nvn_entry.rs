//! How a call to an NVN function reaches the host: one entry per name, and the two entries slots share.
//!
//! The game asks `nvnBootstrapLoader` for every function by name and gets `nvn_thunk[i]`, which jumps to
//! `nvn_slot[i].fn`. The promise to whatever a slot holds: x16 is the slot's address, so it can tell which
//! function was called; x0-x8, d0-d7 and x30 are as the caller left them; x18 is not touched. NVN
//! functions pass no argument on the stack (gen_protos.py refuses one), which `dm_bigstack_enter` relies
//! on. Only x16 and x17 are used, the call-veneer scratch registers.
//!
//! `nvn_slot` starts out holding every implemented name's own address and `nvn_unimpl_entry` for the rest,
//! which is what `nvn_init_slots` of the C built from the table at load time; [`nvn_nops_register`] then
//! puts the empty functions and the big-stack entries in, as the C's constructor did.

#[cfg(any(target_os = "android", test))]
use crate::gfx::nvn::slots::{self, TABLE};
#[cfg(all(target_os = "android", not(test)))]
use crate::hle_force;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::CStr;
use std::ffi::{c_char, c_void};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// Every NVN name, one per line, in the order of main's loader. gen_protos.py reads the same file.
const LIST: &str = include_str!("nvn_names.txt");

/// How many names there are. The C called this `NVN_NFUNC`, from a generated header.
pub const COUNT: usize = {
    let (s, mut n, mut i) = (LIST.as_bytes(), 0, 0);
    while i < s.len() {
        n += (s[i] == b'\n') as usize;
        i += 1;
    }
    n
};

/// The list with each line end turned into a NUL.
static STRINGS: [u8; LIST.len()] = {
    let mut s = [0; LIST.len()];
    let mut i = 0;
    while i < s.len() {
        let c = LIST.as_bytes()[i];
        s[i] = if c == b'\n' { 0 } else { c };
        i += 1;
    }
    s
};

/// A C array of C strings.
#[repr(transparent)]
pub struct Names(pub [*const c_char; COUNT]);
// SAFETY: the pointers go into an immutable static.
unsafe impl Sync for Names {}

/// `const char *nvn_names[NVN_NFUNC]`: the name of slot i.
#[unsafe(no_mangle)]
pub static nvn_names: Names = {
    let base = (&raw const STRINGS).cast::<c_char>();
    let mut p = [base; COUNT];
    let (mut i, mut at, mut start) = (0, 0, 0);
    while i < COUNT {
        if LIST.as_bytes()[at] == b'\n' {
            p[i] = base.wrapping_add(start);
            i += 1;
            start = at + 1;
        }
        at += 1;
    }
    Names(p)
};

/// One slot: the C's `nvn_slot_t`, 16 bytes with the function at +8, which the thunks read.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slot {
    pub spare: u64,
    pub f: *const c_void,
}

// SAFETY: the thunks read a slot's function at +8 and jump to it; nvn_slot has one 16-byte entry per name
// and the assembly below addresses it in 16-byte steps.
const _: () = assert!(std::mem::size_of::<Slot>() == 16 && std::mem::offset_of!(Slot, f) == 8);

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    /// The report of a function nobody implements, below.
    fn nvn_unimpl_entry();
    /// The big-stack entry of a function that needs one, below.
    fn nvn_big_entry();
}

/// What a slot holds for a function nobody implements.
#[cfg(all(target_os = "android", not(test)))]
const UNIMPLEMENTED: *const c_void = nvn_unimpl_entry as *const c_void;
/// What a slot holds for a function that needs a deep stack.
#[cfg(all(target_os = "android", not(test)))]
const BIG: *const c_void = nvn_big_entry as *const c_void;

/// `nvn_slot[NVN_NFUNC]`: the report of a function without one, until [`nvn_nops_register`] fills it.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static mut nvn_slot: [Slot; COUNT] = [Slot { spare: 0, f: UNIMPLEMENTED }; COUNT];

/// `nvn_big_real[NVN_NFUNC]`: the real implementation of a function that runs on the big host stack.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static mut nvn_big_real: [*const c_void; COUNT] = [std::ptr::null(); COUNT];

// Thunk i is the 16 bytes at nvn_thunk_code + 16 * i, and nvn_thunk[i] is its address.
#[cfg(all(target_os = "android", not(test)))]
std::arch::global_asm!(
    ".pushsection .text.nvn_thunks,\"ax\",%progbits",
    ".p2align 4",
    ".hidden nvn_thunk_code",
    ".globl nvn_thunk_code",
    ".type nvn_thunk_code,%function",
    "nvn_thunk_code:",
    ".set NVN_I, 0",
    ".rept {count}",
    "adrp x16, {slot} + 16 * NVN_I",
    "add x16, x16, :lo12:{slot} + 16 * NVN_I",
    "ldr x17, [x16, #8]",
    "br x17",
    ".set NVN_I, NVN_I + 1",
    ".endr",
    ".size nvn_thunk_code, . - nvn_thunk_code",
    ".popsection",
    // void *nvn_thunk[NVN_NFUNC]
    ".pushsection .data.rel.ro.nvn_thunk,\"aw\",%progbits",
    ".p2align 3",
    ".hidden nvn_thunk",
    ".globl nvn_thunk",
    ".type nvn_thunk,%object",
    "nvn_thunk:",
    ".set NVN_I, 0",
    ".rept {count}",
    ".quad nvn_thunk_code + 16 * NVN_I",
    ".set NVN_I, NVN_I + 1",
    ".endr",
    ".size nvn_thunk, . - nvn_thunk",
    ".popsection",
    count = const COUNT,
    slot = sym nvn_slot,
);

// What a slot holds for a function nobody implements: nvn_unimpl_c(slot, x0, x1, x2), whose 0 is
// the caller's answer.
#[cfg(all(target_os = "android", not(test)))]
std::arch::global_asm!(
    ".pushsection .text.nvn_unimpl_entry,\"ax\",%progbits",
    ".p2align 2",
    ".hidden nvn_unimpl_entry",
    ".globl nvn_unimpl_entry",
    ".type nvn_unimpl_entry,%function",
    "nvn_unimpl_entry:",
    "mov x3, x2",
    "mov x2, x1",
    "mov x1, x0",
    "mov x0, x16",
    "b {report}",
    ".size nvn_unimpl_entry, . - nvn_unimpl_entry",
    ".popsection",
    report = sym nvn_unimpl_c,
);

// What a slot holds for a function that needs a deep stack (the driver compiles programs on it):
// x16 becomes nvn_big_real[i], and dm_bigstack_enter (big_stack.rs) calls it on this thread's host
// stack. A slot is 16 bytes and a pointer 8.
#[cfg(all(target_os = "android", not(test)))]
std::arch::global_asm!(
    ".pushsection .text.nvn_big_entry,\"ax\",%progbits",
    ".p2align 2",
    ".hidden nvn_big_entry",
    ".globl nvn_big_entry",
    ".type nvn_big_entry,%function",
    "nvn_big_entry:",
    "adrp x17, {slot}",
    "add x17, x17, :lo12:{slot}",
    "sub x16, x16, x17",
    "adrp x17, {real}",
    "add x17, x17, :lo12:{real}",
    "add x17, x17, x16, lsr #1",
    "ldr x16, [x17]",
    "b dm_bigstack_enter",
    ".size nvn_big_entry, . - nvn_big_entry",
    ".popsection",
    slot = sym nvn_slot,
    real = sym nvn_big_real,
);

/// `g_unimpl_seen`: the names already reported.
#[cfg(all(target_os = "android", not(test)))]
static UNIMPL_SEEN: [AtomicU8; COUNT] = [const { AtomicU8::new(0) }; COUNT];

/// C's `%#llx`: `0` for zero, `0x` and the digits otherwise.
#[cfg(all(target_os = "android", not(test)))]
fn hx(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

/// `nvn_unimpl_c`: the report of a call to a function nobody implements, once per name, answering 0.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_unimpl_c(slot: usize, x0: u64, x1: u64, x2: u64) -> u64 {
    // SAFETY: the assembly passes the address of one of the slots, and they are 16 bytes apart.
    let i = (slot.wrapping_sub((&raw const nvn_slot).cast::<u8>() as usize)) / std::mem::size_of::<Slot>();
    if UNIMPL_SEEN[i].swap(1, Relaxed) == 0 {
        // SAFETY: i is a slot index, and nvn_names holds COUNT NUL terminated strings.
        let name = unsafe { CStr::from_ptr(nvn_names.0[i]) }.to_string_lossy();
        crate::log!("[RED] NVN unimplemented function called: {name} (x0={} x1={} x2={})", hx(x0), hx(x1), hx(x2));
    }
    0
}

/// A command that only affects GPU state or only executes on the GPU: the null device ignores it.
#[cfg(all(target_os = "android", not(test)))]
extern "C" fn nvn_nop() {}

/// The empty functions, as the C's `g_nops`.
const NOP_NAMES: [&str; 17] = [
    "nvnCommandBufferSetDepthBounds",
    "nvnCommandBufferSetPatchSize",
    "nvnCommandBufferSetShaderScratchMemory",
    "nvnCommandBufferPushDebugGroupDynamic",
    "nvnCommandBufferPopDebugGroup",
    "nvnCommandBufferInsertDebugMarkerDynamic",
    "nvnCommandBufferInsertDebugMarker",
    "nvnCommandBufferPushDebugGroup",
    "nvnCommandBufferPushDebugGroupStatic",
    "nvnCommandBufferPopDebugGroupId",
    "nvnCommandBufferInsertDebugMarkerStatic",
    "nvnCommandBufferSetComputeWorkloadPriority",
    "nvnCommandBufferSetGraphicsWorkloadPriority",
    "nvnCommandBufferBindShadingRateImage",
    "nvnCommandBufferSetShadingRatePaletteMode",
    "nvnCommandBufferShadingRateImagePalette",
    "nvnWindowFinalize",
];

/// The C's constructor: the table's implementations into the slots, the empty functions over the report,
/// the big-stack entries over everything but the command recording, and the line that counts them. It runs
/// when the library is loaded, before any module is, so before the first `nvnBootstrapLoader`.
#[cfg(all(target_os = "android", not(test)))]
extern "C" fn nvn_nops_register() {
    // nvn_init_slots: every slot starts at the report, then each implementation takes its name's slot. A
    // name of the table that is not in main's name table is a fault of the table, which the tests check.
    for &(name, f) in TABLE.0 {
        let i = slots::index(name).unwrap_or_else(|| crate::die!("NVN implementation {name} is not in main's name table"));
        // SAFETY: i is a slot index, and the slots are written here alone, before any thread calls one.
        unsafe { nvn_slot[i].f = f };
    }
    let mut nnop = 0;
    for name in NOP_NAMES {
        let i = slots::index(name).unwrap_or_else(|| crate::die!("NVN empty implementation {name} is not in main's name table"));
        // SAFETY: i is a slot index, as above.
        if unsafe { (&raw const nvn_slot).cast::<Slot>().add(i).read() }.f != UNIMPLEMENTED {
            crate::die!("NVN {name} has an implementation and is also listed as an empty implementation");
        }
        unsafe { nvn_slot[i].f = nvn_nop as *const c_void };
        nnop += 1;
    }
    // Implemented functions other than command recording (nvnCommandBuffer*, tens of thousands per frame,
    // where the host only appends records) run on the big host stack: submit / present / object creation
    // do Metal work, and a game thread's stack may be too small (see the nvn_big_entry above).
    let mut nbig = 0;
    for i in 0..COUNT {
        // SAFETY: i is a slot index, and the slot and its real address are written here alone.
        let f = unsafe { (&raw const nvn_slot).cast::<Slot>().add(i).read() }.f;
        // SAFETY: nvn_names holds COUNT NUL terminated strings.
        let name = unsafe { CStr::from_ptr(nvn_names.0[i]) }.to_string_lossy();
        if f != UNIMPLEMENTED && f != nvn_nop as *const c_void && !name.starts_with("nvnCommandBuffer") {
            unsafe {
                nvn_big_real[i] = f;
                nvn_slot[i].f = BIG;
            }
            nbig += 1;
        }
    }
    let nsem = TABLE.0.len();
    crate::log!(
        "[nvn] null device: {COUNT} names, {} implemented ({} semantic + {} empty, {} of them on the large host stack), the other {} go to the red-reporting stub",
        nsem + nnop,
        nsem,
        nnop,
        nbig,
        COUNT - nsem - nnop
    );
}

#[cfg(all(target_os = "android", not(test)))]
#[used]
#[unsafe(link_section = ".init_array")]
static REGISTER: extern "C" fn() = nvn_nops_register;

// The section the C's `PLAT_TABLE(swnvn)` filled with its implementations. Nothing reads it now — the
// table is [`TABLE`] — but `plat/process.rs` names the linker's bounds of it, so it stays, empty.
#[cfg(all(target_os = "android", not(test)))]
#[used]
#[unsafe(link_section = "swnvn")]
static SWNVN: u8 = 0;

// `nvnBootstrapLoader` is imported by main (defined in sdk); after it is forcibly taken over, the SDK's
// NVN driver is no longer referenced.
#[cfg(all(target_os = "android", not(test)))]
hle_force!(
    c"nvnBootstrapLoader",
    c"the NVN graphics API is replaced wholesale with a host null device (Metal behind it); the SDK's NVN driver does not run",
    fn nvn_bootstrap_loader(name: *const c_char) -> *mut c_void {
        slots::lookup(name) as *mut c_void
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn name_table() {
        let lines: Vec<&str> = LIST.lines().collect();
        assert_eq!(lines.len(), COUNT);
        assert!(LIST.ends_with('\n') && !LIST.contains('\r'));
        for (i, line) in lines.iter().enumerate() {
            assert!(line.starts_with("nvn"), "{line}");
            // SAFETY: each entry points at a NUL-terminated string in STRINGS.
            assert_eq!(unsafe { CStr::from_ptr(nvn_names.0[i]) }.to_bytes(), line.as_bytes());
        }
        let mut unique = lines.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), COUNT);
    }

    #[test]
    fn count_is_what_gen_protos_wrote() {
        // nvn_count.h went with the C; 739 is the number it held and the number of lines of this list.
        assert_eq!(COUNT, 739);
    }

    #[test]
    fn every_table_and_empty_name_is_a_name_of_the_list() {
        for (name, _) in TABLE.0 {
            assert!(LIST.contains(&format!("{name}\n")), "{name} is not in nvn_names.txt");
        }
        for name in NOP_NAMES {
            assert!(LIST.contains(&format!("{name}\n")), "{name} is not in nvn_names.txt");
        }
    }

    #[test]
    fn no_name_is_both_implemented_and_empty() {
        for name in NOP_NAMES {
            assert!(!TABLE.0.iter().any(|&(n, _)| n == name), "{name} is both");
        }
    }

    #[test]
    fn the_empty_functions_are_the_c_s_seventeen() {
        assert_eq!(NOP_NAMES.len(), 17);
        assert_eq!(NOP_NAMES[0], "nvnCommandBufferSetDepthBounds");
        assert_eq!(NOP_NAMES[16], "nvnWindowFinalize");
    }

    #[test]
    fn the_register_finds_every_name_it_puts_in_a_slot() {
        // nvn_nops_register looks each name up by its text; a name it cannot find aborts the run.
        for &(name, _) in TABLE.0 {
            assert!(slots::index(name).is_some(), "{name}");
        }
        for name in NOP_NAMES {
            assert!(slots::index(name).is_some(), "{name}");
        }
        assert!(slots::index("nvnNoSuchFunction").is_none());
    }
}