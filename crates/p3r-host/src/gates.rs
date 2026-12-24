//! The host gates. The rewriter replaced every `svc #n`, counter read and spin-wait pass with a call
//! that lands in `entry`'s gate, which saves the registers and calls here with the gate block's return
//! address. That address says which instruction stood there.

use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

unsafe extern "C" {
    // hle_svc.c
    fn svc_dispatch(num: c_int, regs: *mut u64, orig: u64) -> u64;
    // hle_thread.c: the gate frame is a paused thread's context; a spin wait's pass may sleep
    fn thr_svc_enter(regs: *mut u64, pc: u64);
    fn thr_svc_leave();
    fn dm_spin_wait(gate: u64, site: u64);
    // hle_os.c: where a suspended app's threads stop; the guest's counter
    fn dm_guest_suspend_wait();
    fn guest_clock_read_wait();
    fn guest_ticks() -> u64;
}

const SVC: u32 = 0;
/// `mrs xN, cntpct_el0` / `cntvct_el0`; the argument is N.
const COUNTER: u32 = 1;
/// An observation gate the rewriter placed: its number in the argument's low byte, a parameter above.
const OBSERVE: u32 = 2;
/// A pass of a spin wait loop, where the thread may sleep.
const SPIN: u32 = 3;

/// One past the highest observation gate number.
const OBS_MAX: usize = 39;

/// Reads the guest's registers and may write x0..x29, which the gate loads again on return.
type Observer = unsafe extern "C" fn(regs: *mut u64, param: c_int);
static OBSERVERS: [AtomicPtr<()>; OBS_MAX] = [const { AtomicPtr::new(std::ptr::null_mut()) }; OBS_MAX];
static PRESENT: [AtomicU32; OBS_MAX] = [const { AtomicU32::new(0) }; OBS_MAX];

/// Open addressing by return address, so that one probe finds the gate among all modules' gates.
/// Written while the modules load, only read once guest code runs.
const BITS: u32 = 15; // 32768 slots for at most 8192 gates
struct Gate {
    ret: AtomicU64,
    kind: AtomicU32,
    arg: AtomicI32,
    orig: AtomicU64,
}
static GATES: [Gate; 1 << BITS] =
    [const { Gate { ret: AtomicU64::new(0), kind: AtomicU32::new(0), arg: AtomicI32::new(0), orig: AtomicU64::new(0) } }; 1 << BITS];
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn slot(ret: u64) -> usize {
    ((ret >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - BITS)) as usize
}

pub fn register(ret: u64, kind: &str, arg: i32, orig: u64) {
    let k = match kind {
        "svc" => SVC,
        "cntpct" | "cntvct" => COUNTER,
        "obs" => OBSERVE,
        "spin" => SPIN,
        _ => die!("unknown gate kind {kind}"),
    };
    if k == OBSERVE {
        let id = (arg & 0xff) as usize;
        if id == 0 || id >= OBS_MAX {
            die!("observation gate number out of range {id}");
        }
        PRESENT[id].store(1, Relaxed);
    }
    if k == COUNTER && !(0..31).contains(&arg) {
        die!("counter gate with register {arg}");
    }
    if COUNT.fetch_add(1, Relaxed) >= (1 << BITS) / 4 {
        die!("gate overflow");
    }
    let mut i = slot(ret);
    while GATES[i].ret.load(Relaxed) != 0 {
        if GATES[i].ret.load(Relaxed) == ret {
            die!("gate registered twice {ret:#x}");
        }
        i = (i + 1) & ((1 << BITS) - 1);
    }
    let g = &GATES[i];
    g.kind.store(k, Relaxed);
    g.arg.store(arg, Relaxed);
    g.orig.store(orig, Relaxed);
    g.ret.store(ret, Relaxed);
}

/// Called by `entry`'s gate with the frame it saved: `regs` is x0..x30.
pub extern "C" fn gate_dispatch(ret: u64, regs: *mut u64) {
    let mut i = slot(ret);
    let g = loop {
        let g = &GATES[i];
        let r = g.ret.load(Relaxed);
        if r == ret {
            break g;
        }
        if r == 0 {
            unknown(ret);
        }
        i = (i + 1) & ((1 << BITS) - 1);
    };
    let (arg, orig) = (g.arg.load(Relaxed), g.orig.load(Relaxed));
    // SAFETY: the C functions take the frame `regs` as entry saved it; `arg` was checked at registration.
    unsafe {
        match g.kind.load(Relaxed) {
            COUNTER => {
                guest_clock_read_wait();
                *regs.add(arg as usize) = guest_ticks();
            }
            OBSERVE => {
                let f = OBSERVERS[(arg & 0xff) as usize].load(Relaxed);
                if !f.is_null() {
                    std::mem::transmute::<*mut (), Observer>(f)(regs, arg >> 8);
                }
            }
            SPIN => {
                // inside an SVC frame, so that a thread paused here has its context
                thr_svc_enter(regs, orig);
                dm_guest_suspend_wait();
                dm_spin_wait(ret, orig);
                thr_svc_leave();
            }
            _ => {
                thr_svc_enter(regs, orig);
                dm_guest_suspend_wait();
                // ExitThread does not come back: nothing here may need dropping
                svc_dispatch(arg, regs, orig);
                thr_svc_leave();
            }
        }
    }
}

#[cold]
#[inline(never)]
fn unknown(ret: u64) -> ! {
    die!("unknown gate at {ret:#x}")
}

#[unsafe(no_mangle)]
pub extern "C" fn gate_obs_set(id: c_int, f: Option<Observer>) {
    if id <= 0 || id as usize >= OBS_MAX {
        die!("observation gate number out of range {id}");
    }
    OBSERVERS[id as usize].store(f.map_or(std::ptr::null_mut(), |f| f as *mut ()), Relaxed);
}

/// A loaded module has a gate of this number.
#[unsafe(no_mangle)]
pub extern "C" fn gate_obs_present(id: c_int) -> c_int {
    (id > 0 && (id as usize) < OBS_MAX && PRESENT[id as usize].load(Relaxed) != 0) as c_int
}
