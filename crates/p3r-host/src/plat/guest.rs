//! What a thread needs before it runs guest code: its slots filled, and a gate stack.

use super::slots::plat_slots_own;
use std::ffi::{c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::AcqRel, Ordering::Acquire, Ordering::Release};

const TLS_SIZE: usize = 8192;
const TLR_SIZE: usize = 0x200;
const THREAD_OBJ_SIZE: usize = 0x400;
/// The `.rept` count of `entry.S` and the size of `dm_gate_top`.
const GATE_SLOTS: usize = 1024;
/// As `entry.S`'s nesting check has it.
const GATE_STACK_SIZE: usize = 1 << 20;
const GUARD: usize = 16384;

unsafe extern "C" {
    // entry.S: the gate stacks' tops, and one 16-byte stub per gate slot that loads its entry.
    static dm_gate_top: [AtomicU64; GATE_SLOTS];
    static dm_gate_stubs: u8;
}

/// What this thread allocated. The guest sets its own thread pointer, so the slots cannot be trusted
/// to still name the block at exit.
struct Own {
    tls: *mut c_void,
    tlr: *mut c_void,
}

unsafe extern "C" fn free_own(p: *mut c_void) {
    let own = Box::from_raw(p.cast::<Own>());
    libc::free(own.tls);
    libc::free(own.tlr);
}

fn key(cell: &OnceLock<libc::pthread_key_t>, free: unsafe extern "C" fn(*mut c_void)) -> libc::pthread_key_t {
    *cell.get_or_init(|| {
        let mut k = 0;
        // SAFETY: a destructor of the key's shape.
        if unsafe { libc::pthread_key_create(&mut k, Some(free)) } != 0 {
            die!("cannot create a thread key");
        }
        k
    })
}

/// Fills this thread's slots: x18 cleared, tpidr_el0 a fresh TLS block, tpidrro_el0 a ThreadLocalRegion
/// whose current-thread object (TLR[0x1f8]) is a zeroed object of its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn guest_thread_init() {
    static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();
    let slots = plat_slots_own();
    (*slots).k18 = std::ptr::null_mut();
    let tls = libc::calloc(1, TLS_SIZE);
    // The region and the thread object are one block: the game may write over the TLR[0x1f8] word.
    let tlr = libc::calloc(1, TLR_SIZE + THREAD_OBJ_SIZE);
    if tls.is_null() || tlr.is_null() {
        die!("guest thread-local block allocation failed");
    }
    tlr.byte_add(0x1f8).cast::<*mut c_void>().write(tlr.byte_add(TLR_SIZE));
    (*slots).tls = tls;
    (*slots).tlr = tlr;
    let key = key(&KEY, free_own);
    let prev = libc::pthread_getspecific(key);
    if !prev.is_null() {
        free_own(prev);
    }
    libc::pthread_setspecific(key, Box::into_raw(Box::new(Own { tls, tlr })).cast());
}

/// The thread's ID at TLR[0x110], the one `svcGetThreadId` answers. The SDK's locks compare it with
/// their owner word, where 0 means unlocked: without it the first heap lock aborts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn guest_thread_set_id(id: u64) {
    (*plat_slots_own()).tlr.byte_add(0x110).cast::<u32>().write(id as u32);
}

/// One bit per gate slot in use. Atomics, not a lock: a slot is returned while its thread exits, where
/// std's thread-locals are already gone.
static GATES: [AtomicU64; GATE_SLOTS / 64] = [const { AtomicU64::new(0) }; GATE_SLOTS / 64];

fn take_gate() -> Option<usize> {
    for (i, word) in GATES.iter().enumerate() {
        let take = |w: u64| (w != u64::MAX).then(|| w | 1 << w.trailing_ones());
        if let Ok(before) = word.try_update(AcqRel, Acquire, take) {
            return Some(i * 64 + before.trailing_ones() as usize);
        }
    }
    None
}

/// The key holds slot + 1.
unsafe extern "C" fn release_gate(p: *mut c_void) {
    let k = p as usize - 1;
    GATES[k / 64].fetch_and(!(1 << (k % 64)), Release);
}

/// Gives this thread a gate stack: the SVC gate's register frame and the host's handlers run there,
/// never below the guest's sp, since Horizon leaves a thread's stack untouched during an SVC.
///
/// With `own_stack` (a thread that goes on to run its guest code on the guest's stack) the gate stack is
/// the rest of this pthread stack, below the caller's frame. The main guest thread runs its guest code
/// on this very stack, so it gets a mapped one, which lives as long as the process.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn guest_gate_stack(own_stack: c_int) {
    static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();
    let top = if own_stack != 0 {
        // Below this function's own sp: nothing of the caller's is there.
        let sp: usize;
        std::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack));
        sp
    } else {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let m = libc::mmap(std::ptr::null_mut(), GATE_STACK_SIZE + GUARD, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0);
        if m == libc::MAP_FAILED || libc::mprotect(m, GUARD, libc::PROT_NONE) != 0 {
            die!("cannot map a gate stack ({})", std::io::Error::last_os_error());
        }
        m as usize + GUARD + GATE_STACK_SIZE
    };
    let key = key(&KEY, release_gate);
    let held = libc::pthread_getspecific(key) as usize;
    let k = if held != 0 {
        held - 1
    } else {
        let Some(k) = take_gate() else {
            die!("more than {GATE_SLOTS} threads with a gate stack");
        };
        libc::pthread_setspecific(key, (k + 1) as *const c_void);
        k
    };
    // The stubs reach the table with adrp and an offset alone.
    if (&raw const dm_gate_top) as usize & 0xfff != 0 {
        die!("gate stack table is not page-aligned");
    }
    (&*&raw const dm_gate_top)[k].store(top as u64 & !15, Release);
    (*plat_slots_own()).gate = (&raw const dm_gate_stubs).add(16 * k).cast_mut().cast();
}

/// Called by `entry.S`.
#[unsafe(no_mangle)]
pub extern "C" fn dm_gate_nested(sp: u64) -> ! {
    die!("SVC gate entered on its own gate stack (sp {sp:#x}): a gate handler ran guest code")
}

/// The tests link no assembly: a table and stubs of their own.
#[cfg(test)]
mod stand_in {
    use super::*;

    #[repr(C, align(4096))]
    pub struct Table(pub [AtomicU64; GATE_SLOTS]);
    #[unsafe(export_name = "dm_gate_top")]
    static TOP: Table = Table([const { AtomicU64::new(0) }; GATE_SLOTS]);
    #[unsafe(export_name = "dm_gate_stubs")]
    static STUBS: [u8; 16 * GATE_SLOTS] = [0; 16 * GATE_SLOTS];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate_of_this_thread() -> (usize, u64) {
        // SAFETY: this thread's slots; the table is the stand-in's.
        unsafe {
            let k = ((*plat_slots_own()).gate as usize - (&raw const dm_gate_stubs) as usize) / 16;
            (k, (&*&raw const dm_gate_top)[k].load(Acquire))
        }
    }

    #[test]
    fn slots_and_gate_of_a_guest_thread() {
        let run = || {
            std::thread::spawn(|| {
                let local = 0u64;
                // SAFETY: sets up this thread.
                unsafe {
                    guest_thread_init();
                    guest_thread_init();
                    guest_thread_set_id(0x51);
                    let s = plat_slots_own();
                    let tlr = (*s).tlr;
                    assert!((*s).k18.is_null() && !(*s).tls.is_null());
                    assert_eq!(tlr.byte_add(0x1f8).cast::<usize>().read(), tlr as usize + TLR_SIZE);
                    assert_eq!(tlr.byte_add(0x110).cast::<u32>().read(), 0x51);
                    guest_gate_stack(1);
                }
                let (k, top) = gate_of_this_thread();
                assert!(top % 16 == 0 && top < &raw const local as u64);
                // SAFETY: as above; the second time keeps the slot.
                unsafe { guest_gate_stack(0) };
                assert_eq!(gate_of_this_thread().0, k);
                k
            })
            .join()
            .unwrap()
        };
        // The slot of a thread that exited is the next one handed out.
        assert_eq!(run(), run());
    }
}
