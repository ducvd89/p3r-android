//! The four per-thread slots of guest code.
//!
//! The rewriter turns the game's x18, tpidr_el0 and tpidrro_el0 into slots, which its code reaches as
//! `[[tpidr_el0 + 0x10] + <key page entry>]`: Bionic's thread pointer names its TCB, whose slot 2
//! (TLS_SLOT_APP) Bionic leaves to applications. That slot holds this thread's [`Block`]. The layout is
//! read by rewritten code and by `plat.h`'s inline functions, and every thread that runs guest code
//! gets a block before it does.

use std::ffi::c_void;
use std::sync::OnceLock;

const TLS_SLOT_APP: usize = 2;
const MAGIC: u64 = 0x4e58_534c_4f54_5321; // "NXSLOTS!"

/// `plat_slots_t`: a key page entry is an offset into it, in `PLAT_SLOT_*` order.
#[repr(C)]
pub struct Slots {
    /// The guest's x18.
    pub k18: *mut c_void,
    /// The guest's tpidr_el0: its ELF TLS block.
    pub tls: *mut c_void,
    /// The guest's tpidrro_el0: its ThreadLocalRegion.
    pub tlr: *mut c_void,
    /// The host's gate entry for this thread.
    pub gate: *mut c_void,
}

#[repr(C)]
struct Block {
    slots: Slots,
    magic: u64,
}

fn tcb() -> *mut *mut c_void {
    let p;
    // SAFETY: reads the thread pointer.
    unsafe { std::arch::asm!("mrs {}, tpidr_el0", out(reg) p, options(nomem, nostack)) };
    p
}

unsafe extern "C" fn free_block(p: *mut c_void) {
    let slot = tcb().add(TLS_SLOT_APP);
    if *slot == p {
        *slot = std::ptr::null_mut();
    }
    libc::free(p);
}

/// This thread's block, made on first use and freed when the thread exits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_slots_own() -> *mut Slots {
    static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();
    let slot = tcb().add(TLS_SLOT_APP);
    let b = (*slot).cast::<Block>();
    if !b.is_null() {
        if (*b).magic != MAGIC {
            die!("[RED] TLS_SLOT_APP (tpidr_el0 + 0x10) holds {b:p}, not this host's thread slots: another library uses the slot");
        }
        return &raw mut (*b).slots;
    }
    let key = *KEY.get_or_init(|| {
        let mut k = 0;
        if libc::pthread_key_create(&mut k, Some(free_block)) != 0 {
            die!("cannot create the thread slot key");
        }
        k
    });
    let b = libc::calloc(1, size_of::<Block>()).cast::<Block>();
    if b.is_null() {
        die!("thread slot allocation failed");
    }
    (*b).magic = MAGIC;
    *slot = b.cast();
    libc::pthread_setspecific(key, b.cast());
    &raw mut (*b).slots
}

/// Once, before the first module is mapped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_slots_init() {
    plat_slots_own();
    log!("thread slots: tpidr_el0 + {:#x} → K18 +0 KTLS +8 KTLR +0x10 KGATE +0x18", TLS_SLOT_APP * 8);
}

/// What the loader writes into a module's key page for slot `slot`.
#[unsafe(no_mangle)]
pub extern "C" fn plat_slot_key_entry(slot: u32) -> u64 {
    u64::from(slot) * 8
}

/// Makes the load the rewritten code makes for K18 through `entry`, and ends the process if it does not
/// arrive at the slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_slot_check(entry: u64) {
    let s = plat_slots_own();
    (*s).k18 = 0x1234 as *mut c_void;
    let base = *tcb().add(TLS_SLOT_APP);
    if base.is_null() || base.byte_add(entry as usize).cast::<u64>().read_volatile() != 0x1234 {
        die!("thread slot layout mismatch (key page entry {entry:#x})");
    }
    (*s).k18 = std::ptr::null_mut();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewritten_code_reaches_the_slots() {
        std::thread::spawn(|| {
            // SAFETY: this thread's own block.
            unsafe {
                let s = plat_slots_own();
                assert_eq!(plat_slots_own(), s);
                for i in 0..4 {
                    plat_slot_check(plat_slot_key_entry(0));
                    s.cast::<u64>().add(i).write(100 + i as u64);
                    let tp = *tcb().add(2);
                    assert_eq!(tp.byte_add(plat_slot_key_entry(i as u32) as usize).cast::<u64>().read(), 100 + i as u64);
                }
                assert_eq!((*s).gate as u64, 103);
            }
        })
        .join()
        .unwrap();
    }
}
