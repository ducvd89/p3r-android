//! A signal handler's `ucontext_t`: the registers beyond the general ones. Async-signal-safe.

use std::ffi::c_void;

/// The kernel's records, after the general registers of the mcontext. They are 16-byte aligned in its C
/// struct, which `libc`'s declaration does not say: 8 + 31 * 8 + 3 * 8 = 280, rounded up.
const RESERVED_AT: usize = 288;
const RESERVED_LEN: usize = 4096;
pub const FPSIMD_MAGIC: u32 = 0x4650_8001;
const ESR_MAGIC: u32 = 0x4553_5201;

#[repr(C, align(16))]
pub struct Fpsimd {
    pub magic: u32,
    pub size: u32,
    pub fpsr: u32,
    pub fpcr: u32,
    pub vregs: [u128; 32],
}

/// The record with this magic, if the kernel wrote one.
///
/// # Safety
/// `uc` must be the context a signal handler was given.
unsafe fn record(uc: *const libc::ucontext_t, magic: u32) -> Option<*const u8> {
    let base = (&raw const (*uc).uc_mcontext).cast::<u8>().add(RESERVED_AT);
    let mut at = 0;
    while at + 8 <= RESERVED_LEN {
        let head = base.add(at).cast::<[u32; 2]>().read();
        if head[0] == 0 || head[1] == 0 {
            break;
        }
        if head[0] == magic {
            return Some(base.add(at));
        }
        at += head[1] as usize;
    }
    None
}

/// The exception syndrome of a fault; 0 when the kernel gave none.
pub unsafe fn esr(uc: *const libc::ucontext_t) -> u64 {
    record(uc, ESR_MAGIC).map_or(0, |p| p.add(8).cast::<u64>().read_unaligned())
}

/// Whether the access that faulted was a write (the syndrome's WnR bit).
pub unsafe fn was_write(uc: *const libc::ucontext_t) -> bool {
    esr(uc) & (1 << 6) != 0
}

/// The SIMD registers. The kernel always writes them; the fallback only keeps a reader from faulting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_uc_fpsimd(uc: *mut c_void) -> *mut Fpsimd {
    static mut NONE: Fpsimd = Fpsimd { magic: 0, size: 0, fpsr: 0, fpcr: 0, vregs: [0; 32] };
    match record(uc.cast(), FPSIMD_MAGIC) {
        Some(p) => p.cast_mut().cast(),
        None => &raw mut NONE,
    }
}
