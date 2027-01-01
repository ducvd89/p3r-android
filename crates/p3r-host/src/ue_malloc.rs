//! Unreal's allocator served from the host's heap.
//!
//! The game's FMallocBinned3 reserves 37 GB of address space for its pools. The rewriter cuts its
//! constructor call and names its vtable; at the gate the host puts its own vtable in the object, so every
//! FMemory allocation is a host `malloc`.

use crate::sys;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, Ordering::Relaxed, Ordering::SeqCst};

unsafe extern "C" {
    // hle.c
    fn gate_obs_set(id: c_int, f: extern "C" fn(*mut u64, c_int));
    fn gate_obs_present(id: c_int) -> c_int;
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // plat_android.c
    fn plat_mem_region(addr: u64, start: *mut u64, size: *mut u64, prot: *mut c_int) -> c_int;
}

const OBS_UE_MALLOC: c_int = 21;

/// FMalloc's vtable in Unreal 4.27: its slots, and the one whose name getter identifies the layout.
mod slot {
    pub const MALLOC: usize = 3;
    pub const TRY_MALLOC: usize = 4;
    pub const REALLOC: usize = 5;
    pub const TRY_REALLOC: usize = 6;
    pub const FREE: usize = 7;
    pub const QUANTIZE: usize = 8;
    pub const GET_SIZE: usize = 9;
    /// Trim, the thread-local cache setup and teardown, DumpAllocatorStats.
    pub const NOTHING: [usize; 4] = [10, 11, 12, 16];
    pub const NAME: u32 = 19;
    pub const COUNT: usize = 21;
}

/// The host's vtable: the offset to top and the RTTI pointer, then the slots.
static VTABLE: [AtomicPtr<c_void>; 2 + slot::COUNT] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 2 + slot::COUNT];
/// The vtable is filled: the host's heap serves Unreal.
static FILLED: AtomicBool = AtomicBool::new(false);
/// The object has the host's vtable.
static TAKEN: AtomicBool = AtomicBool::new(false);
static USED: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

fn vtable() -> *const AtomicPtr<c_void> {
    VTABLE[2..].as_ptr()
}

// ---- the heap ----

/// Unreal's FMemory promises 16 for every size; its pools give pages to blocks outside the small ones, and
/// SDK workspaces depend on that.
fn align_of(n: usize, a: u32) -> usize {
    let a = a as usize;
    if (a > 16 || n > 128 * 1024) && a < 4096 { 4096 } else { a.max(16) }
}

/// A thread's own part of [`USED`]. Every thread of the game allocates all the time: one number for all
/// of them had each wait for the others' cores.
#[repr(align(64))]
struct Part(AtomicI64);
static PARTS: [Part; 64] = [const { Part(AtomicI64::new(0)) }; 64];
/// A part this large goes into [`USED`].
const PART_MAX: i64 = 1 << 20;

fn part() -> &'static AtomicI64 {
    #[cfg(target_os = "android")]
    let t = {
        let t: usize;
        // SAFETY: reads the thread's own pointer register.
        unsafe { std::arch::asm!("mrs {t}, tpidr_el0", t = out(reg) t, options(nomem, nostack, preserves_flags)) };
        t
    };
    #[cfg(not(target_os = "android"))]
    let t = 0usize;
    &PARTS[(t >> 12 ^ t >> 18) % PARTS.len()].0
}

fn used(d: i64) {
    let p = part();
    if (p.fetch_add(d, Relaxed) + d).abs() < PART_MAX {
        return;
    }
    let d = p.swap(0, Relaxed);
    let after = USED.fetch_add(d, SeqCst) + d;
    // only read while it holds: every thread of the game comes here at every block
    if after <= PEAK.load(Relaxed) {
        return;
    }
    let peak = PEAK.fetch_max(after, SeqCst);
    if after > peak && after >> 28 != peak >> 28 {
        crate::log!("[mem] Unreal heap up to {:.2} GB in use", after as f64 / 1_073_741_824.0);
    }
}

fn usable(p: *mut c_void) -> usize {
    // SAFETY: a block of this heap, or NULL.
    unsafe { libc::malloc_usable_size(p) }
}

fn alloc(n: usize, a: u32) -> *mut c_void {
    let a = align_of(n, a);
    // a size below 16 may come from a class aligned to 8 only
    let p = if a == 16 {
        // SAFETY: plain malloc.
        unsafe { libc::malloc(n.max(16)) }
    } else {
        let mut p = std::ptr::null_mut();
        // SAFETY: a power-of-two alignment of at least a pointer's size is what Unreal asks for.
        if unsafe { libc::posix_memalign(&mut p, a, n.max(1)) } != 0 {
            p = std::ptr::null_mut();
        }
        p
    };
    if !p.is_null() {
        used(usable(p) as i64);
    }
    p
}

fn release(p: *mut c_void) {
    if !p.is_null() {
        used(-(usable(p) as i64));
        // SAFETY: a live block of this heap that the game frees.
        unsafe { libc::free(p) };
    }
}

fn realloc(p: *mut c_void, n: usize, a: u32) -> *mut c_void {
    if p.is_null() {
        return alloc(n, a);
    }
    if n == 0 {
        release(p);
        return std::ptr::null_mut();
    }
    let old = usable(p);
    let al = align_of(n, a);
    if al == 16 {
        // SAFETY: a live block of this heap.
        let q = unsafe { libc::realloc(p, n.max(16)) };
        if !q.is_null() {
            used(usable(q) as i64 - old as i64);
        }
        return q;
    }
    if p as usize & (al - 1) == 0 && old >= n {
        return p;
    }
    let q = alloc(n, a);
    if !q.is_null() {
        // SAFETY: two distinct blocks of at least the copied size.
        unsafe { std::ptr::copy_nonoverlapping(p.cast::<u8>(), q.cast::<u8>(), old.min(n)) };
        release(p);
    }
    q
}

// ---- the vtable's functions ----

fn out_of_memory(what: &str, n: usize, a: u32) -> ! {
    crate::die!("Unreal heap: out of memory in {what} ({n} bytes, alignment {a}, {:.2} GB in use)", USED.load(SeqCst) as f64 / 1_073_741_824.0)
}

extern "C" fn m_malloc(_: *mut c_void, n: usize, a: u32) -> *mut c_void {
    let p = alloc(n, a);
    if p.is_null() {
        out_of_memory("Malloc", n, a);
    }
    p
}

extern "C" fn m_try_malloc(_: *mut c_void, n: usize, a: u32) -> *mut c_void {
    alloc(n, a)
}

extern "C" fn m_realloc(_: *mut c_void, p: *mut c_void, n: usize, a: u32) -> *mut c_void {
    let q = realloc(p, n, a);
    if q.is_null() && n != 0 {
        out_of_memory("Realloc", n, a);
    }
    q
}

extern "C" fn m_try_realloc(_: *mut c_void, p: *mut c_void, n: usize, a: u32) -> *mut c_void {
    realloc(p, n, a)
}

extern "C" fn m_free(_: *mut c_void, p: *mut c_void) {
    release(p);
}

/// The host's malloc has no size-class query: asking for exactly n is always right.
extern "C" fn m_quantize(_: *mut c_void, n: usize, _: u32) -> usize {
    n
}

extern "C" fn m_get_size(_: *mut c_void, p: *mut c_void, out: *mut usize) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: the game's out parameter.
    unsafe { *out = usable(p) };
    true
}

extern "C" fn m_nothing(_: *mut c_void) {}

// ---- install ----

/// The gate on the cut constructor call: the object in register `reg`, before anything calls it.
extern "C" fn object_made(regs: *mut u64, reg: c_int) {
    // SAFETY: the gate's frame; the register holds the allocator object, whose first word is its vtable.
    unsafe {
        let obj = *regs.add(reg as usize);
        *(obj as *mut *const AtomicPtr<c_void>) = vtable();
        TAKEN.store(true, SeqCst);
        static ONCE: AtomicU32 = AtomicU32::new(0);
        if ONCE.fetch_add(1, Relaxed) == 0 {
            crate::log!("Unreal's allocator (FMallocBinned3 at {obj:#x}) runs on the host heap");
        }
    }
}

/// Called once the modules are loaded and relocated, before any guest code runs.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_malloc_install() {
    let Some(m) = sys::module("main").filter(|m| m.ue_malloc_vt != 0) else { return };
    if m.ue_malloc_slot != slot::NAME {
        crate::log!("[RED] main: Unreal's FMallocBinned3 has its name getter at slot {}, a layout the host does not know: Unreal's own allocator runs on cut code", m.ue_malloc_slot);
        return;
    }
    // SAFETY: a query of hle.c's table.
    if unsafe { gate_obs_present(OBS_UE_MALLOC) } == 0 {
        crate::log!("[RED] main: the fixups name Unreal's FMallocBinned3 but main has no allocator gate: the allocator would have no vtable");
        return;
    }
    // SAFETY: the rewriter verified this vtable in main: two header words before the slots, all mapped.
    let theirs = unsafe { std::slice::from_raw_parts(m.base.add(m.ue_malloc_vt as usize).cast::<*mut c_void>().sub(2), 2 + slot::COUNT) };
    for (ours, &v) in VTABLE.iter().zip(theirs) {
        ours.store(v, SeqCst);
    }
    let set = |s: usize, f: *const c_void| VTABLE[2 + s].store(f.cast_mut(), SeqCst);
    set(slot::MALLOC, m_malloc as *const c_void);
    set(slot::TRY_MALLOC, m_try_malloc as *const c_void);
    set(slot::REALLOC, m_realloc as *const c_void);
    set(slot::TRY_REALLOC, m_try_realloc as *const c_void);
    set(slot::FREE, m_free as *const c_void);
    set(slot::QUANTIZE, m_quantize as *const c_void);
    set(slot::GET_SIZE, m_get_size as *const c_void);
    for s in slot::NOTHING {
        set(s, m_nothing as *const c_void);
    }
    FILLED.store(true, SeqCst);
    // SAFETY: registers a callback before guest code can reach the gate.
    unsafe { gate_obs_set(OBS_UE_MALLOC, object_made) };
}

// ---- memory of this heap as the source of a mapped stack ----

/// Walks the host mappings from `a` while they are read-write and have no gap, up to `a + n`. On failure:
/// where it stopped and the mapping found there, if any. (Scudo's heap is many mappings.)
fn walk(a: u64, n: u64) -> Result<(), (u64, Option<(u64, u64, c_int)>)> {
    let rw = libc::PROT_READ | libc::PROT_WRITE;
    let (mut cur, end) = (a, a + n);
    while cur < end {
        let (mut at, mut size, mut prot) = (0, 0, 0);
        // SAFETY: three out parameters.
        if unsafe { plat_mem_region(cur, &mut at, &mut size, &mut prot) } != 0 {
            return Err((cur, None));
        }
        if at > cur || size == 0 || prot & rw != rw {
            return Err((cur, Some((at, size, prot))));
        }
        cur = at + size;
    }
    Ok(())
}

fn in_guest_block(a: u64, n: u64) -> bool {
    crate::kernel::dm_guest_as_contains(a as usize) != 0 || crate::kernel::dm_guest_as_contains(a.wrapping_add(n - 1) as usize) != 0
}

/// Whether `[a, a + n)` may be Unreal heap memory: outside the guest block and mapped read-write. Unreal
/// allocates its thread stacks with FMemory, and not always at a block's start.
pub fn heap_owns(a: u64, n: u64) -> bool {
    FILLED.load(SeqCst) && a != 0 && n != 0 && n <= u64::MAX - a && !in_guest_block(a, n) && walk(a, n).is_ok()
}

/// Why `heap_owns` refuses a range, for MapMemory's refusal line.
pub fn heap_why(a: u64, n: u64) -> String {
    if !FILLED.load(SeqCst) {
        return "no host Unreal heap".into();
    }
    if in_guest_block(a, n) {
        return "inside the guest block".into();
    }
    match walk(a, n) {
        Ok(()) => "host mappings cover it read-write".into(),
        Err((cur, None)) => format!("no host mapping at or after {cur:#x}"),
        Err((cur, Some((at, size, prot)))) => {
            let what = if at > cur { "starts after it: unmapped" } else { "not read-write" };
            format!("at {cur:#x}: host mapping {at:#x}+{size:#x} prot {prot} ({what})")
        }
    }
}

// ---- nn::os::SetMemoryAllocatorForThreadLocal ----

type TlsAlloc = *const c_void;

extern "C" fn tls_alloc(n: usize, a: usize) -> *mut c_void {
    alloc(n, if a > 16 && a <= 4096 { a as u32 } else { 16 })
}

extern "C" fn tls_free(p: *mut c_void, _: usize) {
    release(p);
}

// The pair the SDK takes thread-local storage from. When it is the pair the rewriter names as calling the
// cut allocator's functions directly (not through the vtable), it would run on pools never built: the host
// heap's pair goes in instead. Any other pair passes through.
crate::hle_force!(
    c"_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE",
    c"the thread-local allocator pair over the cut FMallocBinned3 is the host heap's",
    fn set_memory_allocator_for_thread_local(alloc_fn: TlsAlloc, free_fn: TlsAlloc) {
        const NAME: &std::ffi::CStr = c"_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE";
        let (mut a, mut f) = (alloc_fn, free_fn);
        let named = sys::module("main").is_some_and(|m| {
            m.ue_tls_alloc != 0 && a as u64 == m.base_addr() + m.ue_tls_alloc && f as u64 == m.base_addr() + m.ue_tls_free
        });
        if named && TAKEN.load(SeqCst) {
            crate::log!("thread-local storage memory from the host heap, not the game's allocator pair ({a:p} / {f:p})");
            (a, f) = (tls_alloc as *const c_void, tls_free as *const c_void);
        } else {
            crate::log!("nn::os::SetMemoryAllocatorForThreadLocal: the game's own allocator pair ({a:p} / {f:p}) passes through");
        }
        // SAFETY: the SDK's own definition, of this signature.
        unsafe {
            let real = guest_sym(NAME.as_ptr());
            if real.is_null() {
                crate::die!("nn::os::SetMemoryAllocatorForThreadLocal: no module defines it");
            }
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(TlsAlloc, TlsAlloc)>(real)(a, f)
        }
    }
);
