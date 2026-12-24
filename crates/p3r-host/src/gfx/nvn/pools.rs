//! The game's memory pools.
//!
//! A pool is the game's own memory: GPU address = CPU address, and a pool with storage becomes placed
//! Vulkan memory as soon as the GPU is given an address in it. Three tables sit beside the objects:
//!
//! * the live pools, for the replay's threads that read a texture's pool after the game's call returned.
//!   A registered texture keeps its pool's pointer, and the game may finalize the pool and unmap the
//!   memory holding the pool object while the texture ID is still registered. So the replay never reads a
//!   pool object directly: [`nvn_pool_live`] answers from the table, and reads the object only under its
//!   lock, which Finalize takes before anything is released. A reader that goes on to read the texture's
//!   storage holds [`nvn_pool_use`] from its liveness check until it is done, and Finalize takes it for
//!   writing before the pool leaves the table;
//! * the flushed ranges, what the CPU published with FlushMappedRange, as disjoint spans sorted by
//!   start, dropped with their pool;
//! * the virtual pools' reserved address ranges and page tables ([`vpool`]).
//!
//! Finalize's order is the point: the write lock around the live entry's removal, then the shader-code
//! entry, the virtual pool, the dirty marks, the pool's unregistering, the frame list, the textures of
//! the pool's range, and the magic last.

use super::code::{self, Kind};
use super::flush;
use super::obj::{Dev, Pool, PoolBuilder, MAGIC_POOL};
use super::sys;
use super::vpool;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
pub(super) const VIRTUAL: u32 = 0x200;
/// `NVN_MEMORY_POOL_FLAGS_SHADER_CODE`.
const SHADER_CODE: u32 = 0x40;
/// `DM_GAME_APP_POOL`: a virtual pool above this is sparse. P3R's own value, 9 GB (game_profile.h).
pub(super) const APP_POOL: u64 = 0x2_4000_0000;

/// `map_req`: one request of `nvnMemoryPoolMapVirtual`. `NVNmappingRequest` is opaque in
/// nvn.h; this is the host's own view of it.
#[repr(C)]
pub struct MapReq {
    pub phys: *const Pool,
    pub poff: i64,
    pub voff: i64,
    pub size: u64,
    pub storage_class: i32,
    pub _pad: i32,
}

// ---- the live pools ----

/// One entry of the live table: the pool's address and its Initialize serial. `p == 1` is a deleted slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Slot {
    p: usize,
    serial: u64,
}

struct Live {
    t: Vec<Slot>,
    cap: usize,
    used: usize,
    serial: u64,
}

static PL: Mutex<Live> = Mutex::new(Live { t: Vec::new(), cap: 0, used: 0, serial: 0 });

/// Pools finalized, or initialized again at a live pool's address, so far.
static PLFIN: AtomicU64 = AtomicU64::new(0);

/// `g_pl_use`: held for reading by a replay thread that reads a texture's storage, for writing by
/// Finalize. A pthread lock: vka_tex.c takes it through [`nvn_pool_use`].
struct RwLock(libc::pthread_rwlock_t);
// SAFETY: the lock is taken and released by the functions below, in the C's order.
unsafe impl Sync for RwLock {}

static mut PL_USE: RwLock = RwLock(libc::PTHREAD_RWLOCK_INITIALIZER);

fn pl_hash(p: usize) -> u32 {
    ((p as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32
}

/// `pl_find`: the caller holds [`PL`].
fn pl_find(l: &Live, p: usize) -> Option<usize> {
    if l.cap == 0 {
        return None;
    }
    let mut i = pl_hash(p) as usize & (l.cap - 1);
    for _ in 0..l.cap {
        if l.t[i].p == 0 {
            return None;
        }
        if l.t[i].p == p {
            return Some(i);
        }
        i = (i + 1) & (l.cap - 1);
    }
    None
}

/// `pl_put`: the caller holds [`PL`].
fn pl_put(l: &mut Live, p: usize, serial: u64) {
    if let Some(i) = pl_find(l, p) {
        l.t[i].serial = serial;
        PLFIN.fetch_add(1, AcqRel);
        return;
    }
    if (l.used + 1) * 2 > l.cap {
        // Rehash, dropping the deleted slots: twice the size only when the live pools need it.
        let oc = l.cap;
        let live = l.t.iter().filter(|s| s.p != 0 && s.p != 1).count();
        let nc = if oc == 0 { 1024 } else if (live + 1) * 4 > oc { oc * 2 } else { oc };
        let old = std::mem::replace(l, Live { t: vec![Slot { p: 0, serial: 0 }; nc], cap: nc, used: 0, serial: l.serial });
        for s in old.t {
            if s.p != 0 && s.p != 1 {
                pl_put(l, s.p, s.serial);
            }
        }
    }
    let mut i = pl_hash(p) as usize & (l.cap - 1);
    while l.t[i].p != 0 && l.t[i].p != 1 {
        i = (i + 1) & (l.cap - 1);
    }
    if l.t[i].p == 0 {
        l.used += 1;
    }
    l.t[i] = Slot { p, serial };
}

/// `pl_del`: the caller takes [`PL`].
fn pl_del(p: usize) {
    let mut l = PL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = pl_find(&l, p) {
        // The slot stays counted until a grow.
        l.t[i] = Slot { p: 1, serial: 0 };
        PLFIN.fetch_add(1, AcqRel);
    }
}

/// `nvn_pool_live`: whether a pool is live, its Initialize serial, and under the table's lock its flags
/// and whether it reads through a page table.
///
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_pool_live(pool: *const c_void, flags: *mut c_uint, sparse: *mut c_int) -> u64 {
    if !flags.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *flags = 0 };
    }
    if !sparse.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *sparse = 0 };
    }
    if pool.is_null() {
        return 0;
    }
    let l = PL.lock().unwrap_or_else(|e| e.into_inner());
    let g = pl_find(&l, pool as usize).map_or(0, |i| l.t[i].serial);
    if g != 0 {
        // SAFETY: the pool is live, so its object is mapped.
        let o = unsafe { &*(pool as *const Pool) };
        if !flags.is_null() {
            // SAFETY: the caller's out pointer.
            unsafe { *flags = o.flags };
        }
        if !sparse.is_null() {
            // SAFETY: the caller's out pointer.
            unsafe { *sparse = c_int::from(!o.vp.is_null()) };
        }
    }
    g
}

/// `nvn_pool_fin`: how many pools have left the table so far.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_pool_fin() -> u64 {
    PLFIN.load(Acquire)
}

/// `nvn_pool_use`: a replay thread holds this for reading while it reads a texture's storage. Never
/// taken twice by one thread: a waiting writer would block the second.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_pool_use(on: c_int) {
    // SAFETY: a static pthread lock.
    if on != 0 {
        unsafe { libc::pthread_rwlock_rdlock(&raw mut PL_USE.0) };
    } else {
        // SAFETY: the matching unlock.
        unsafe { libc::pthread_rwlock_unlock(&raw mut PL_USE.0) };
    }
}

// ---- the builder ----

/// `nvnMemoryPoolBuilderSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderSetDefaults(b: *mut PoolBuilder) {
    // SAFETY: b is the builder the game gave.
    unsafe { *b = PoolBuilder::default() };
}

/// `nvnMemoryPoolBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderSetDevice(b: *mut PoolBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnMemoryPoolBuilderSetStorage`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderSetStorage(b: *mut PoolBuilder, m: *mut u8, n: u64) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).mem = m;
        (*b).size = n;
    }
}

/// `nvnMemoryPoolBuilderSetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderSetFlags(b: *mut PoolBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).flags = f as u32 };
}

/// `nvnMemoryPoolBuilderGetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderGetDevice(b: *const PoolBuilder) -> *mut Dev {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).dev }
}

/// `nvnMemoryPoolBuilderGetMemory`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderGetMemory(b: *const PoolBuilder) -> *mut u8 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).mem }
}

/// `nvnMemoryPoolBuilderGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderGetSize(b: *const PoolBuilder) -> u64 {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).size }
}

/// `nvnMemoryPoolBuilderGetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolBuilderGetFlags(b: *const PoolBuilder) -> c_int {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).flags as c_int }
}

// ---- Initialize and Finalize ----

/// `nvnMemoryPoolInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolInitialize(p: *mut Pool, b: *const PoolBuilder) -> c_uint {
    // SAFETY: p is the pool object and b the builder the game filled.
    let (flags, mem, size) = unsafe { ((*b).flags, (*b).mem, (*b).size) };
    {
        // A pool initialized again without a Finalize: readers see its new fields only with its new serial.
        let mut l = PL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: p is the pool object the game gave.
        let o = unsafe { &mut *p };
        o.magic = MAGIC_POOL;
        o.flags = flags;
        o.mem = mem;
        o.size = size;
        o.vp = std::ptr::null_mut();
        o.vmode = 0;
        l.serial = l.serial.wrapping_add(1);
        let serial = l.serial;
        pl_put(&mut l, p as usize, serial);
    };
    // SAFETY: p is the pool object the game initialized.
    let o = unsafe { &*p };
    if !o.mem.is_null() && o.flags & VIRTUAL == 0 && o.flags & SHADER_CODE != 0 {
        code::add(o);
    }
    if o.mem.is_null() && o.flags & VIRTUAL != 0 {
        // A virtual pool's own address range until its first mapping decides.
        let vr = vpool::reserve(p);
        if !vr.is_null() {
            // SAFETY: p is the pool object the game initialized.
            unsafe { (*p).mem = vr };
        }
    } else if !o.mem.is_null() {
        sys::pool_add(o.mem.cast(), o.size);
        pool_check_big_align(o);
        sys::dirty_add(o.mem.cast(), o.size as usize);
    }
    if o.mem.is_null() && o.flags & VIRTUAL == 0 {
        crate::log!(
            "[RED] MemoryPoolInitialize: non-virtual pool has no storage flags={:#x} size={}",
            o.flags,
            hx(o.size)
        );
    }
    1
}

/// Pools whose GPU address is not on a 64 KB boundary: on hardware NVN maps every pool at a GPU address
/// aligned to the GPU's big page. An engine that cuts a pool at 64 KB relative to its GPU address loses
/// the front. Counted, the first 8 logged.
static UNALIGNED: AtomicU64 = AtomicU64::new(0);

/// Whether a pool is big enough to be cut at 64 KB and starts off such a boundary.
fn off_big_page(mem: usize, size: u64) -> bool {
    size >= 0x10000 && mem & 0xffff != 0
}

fn pool_check_big_align(o: &Pool) {
    if !off_big_page(o.mem as usize, o.size) {
        return;
    }
    let k = UNALIGNED.fetch_add(1, Relaxed) + 1;
    if k <= 8 || k & (k - 1) == 0 {
        crate::log!(
            "[nvn] memory pool {p:p} size {s} flags {f:#x}: GPU address {m:p} is {o} past a 64 KB boundary (hardware: big-page aligned); {k} such pools so far",
            s = hx(o.size),
            f = o.flags,
            m = o.mem,
            o = hx((o.mem as usize & 0xffff) as u64),
            k = k,
            p = o as *const Pool,
        );
    }
}

/// `nvnMemoryPoolFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolFinalize(p: *mut Pool) {
    // SAFETY: p is the pool object the game gave. A copy: the release below writes to the object.
    let o = unsafe { p.read() };
    // The write lock around the live entry's removal: no reader is inside the pool's storage.
    // SAFETY: a static pthread lock.
    unsafe { libc::pthread_rwlock_wrlock(&raw mut PL_USE.0) };
    pl_del(p as usize);
    // SAFETY: the matching unlock.
    unsafe { libc::pthread_rwlock_unlock(&raw mut PL_USE.0) };
    code::del(p);
    if o.flags & VIRTUAL != 0 && !o.vp.is_null() {
        vpool::release(p);
    }
    if !o.mem.is_null() && o.flags & VIRTUAL == 0 {
        // A virtual pool's storage is borrowed from a physical pool; do not unregister it.
        sys::dirty_del(o.mem.cast());
        sys::pool_del(o.mem.cast());
        flush::drop_span(o.mem as u64, o.size);
    }
    sys::alias_drop_pool(p.cast());
    // SAFETY: p is the pool object the game gave.
    unsafe { (*p).magic = 0 };
}

// ---- the queries ----

/// `nvnMemoryPoolFlushMappedRange`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolFlushMappedRange(p: *const Pool, off: i64, n: u64) {
    // SAFETY: p is the pool object the game gave.
    let o = unsafe { &*p };
    if o.mem.is_null() {
        return;
    }
    let a = o.mem.wrapping_add(off as usize) as u64;
    if o.flags & VIRTUAL == 0 {
        flush::add(a, n);
    }
    flush::flush(a, n);
}

/// `nvnMemoryPoolGetBufferAddress`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolGetBufferAddress(p: *const Pool) -> u64 {
    // SAFETY: p is the pool object the game gave.
    let o = unsafe { &*p };
    if !o.mem.is_null() && !code::skip(Kind::Addr, o.mem as u64, o.size) {
        sys::pool_need(o.mem.cast(), o.size, c"the pool's address");
    }
    o.mem as u64
}

/// `nvnMemoryPoolGetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolGetFlags(p: *const Pool) -> c_uint {
    // SAFETY: p is the pool object the game gave.
    unsafe { (*p).flags }
}

/// `nvnMemoryPoolMap`: null without CPU access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolMap(p: *const Pool) -> *mut u8 {
    // SAFETY: p is the pool object the game gave.
    let o = unsafe { &*p };
    if o.flags & super::obj::pool_flags::CPU_NO_ACCESS as u32 != 0 {
        std::ptr::null_mut()
    } else {
        o.mem
    }
}

/// `nvnMemoryPoolGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolGetSize(p: *const Pool) -> u64 {
    // SAFETY: p is the pool object the game gave.
    unsafe { (*p).size }
}

/// `nvnMemoryPoolInvalidateMappedRange`: unified memory, nothing to invalidate.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolInvalidateMappedRange(_p: *const Pool, _off: i64, _n: u64) {}

/// `nvnMemoryPoolSetDebugLabel`: only for NVN debugging tools.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolSetDebugLabel(_p: *mut Pool, _s: *const c_char) {}

/// `nvnMemoryPoolMapVirtual`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnMemoryPoolMapVirtual(p: *mut Pool, n: c_int, rq: *const MapReq) -> c_uint {
    let reqs = if n <= 0 || rq.is_null() {
        &[]
    } else {
        // SAFETY: rq is the game's array of n requests.
        unsafe { std::slice::from_raw_parts(rq, n as usize) }
    };
    vpool::map(p, reqs)
}

/// C's `%#llx`: a plain 0 for zero.
pub(super) fn hx(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

/// `errno`, as the C's log lines read it.
pub(super) fn errno() -> c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use super::sys::SERIAL;

    fn fresh() -> Pool {
        Pool { magic: 0, flags: 0, mem: std::ptr::null_mut(), size: 0, vp: std::ptr::null_mut(), vmode: 0 }
    }

    #[test]
    fn a_pool_is_live_until_it_is_finalized() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = fresh();
        p.mem = 0x9000 as *mut u8;
        p.size = 0x1000;
        let b = PoolBuilder { dev: std::ptr::null_mut(), mem: p.mem, size: p.size, flags: 0 };
        // SAFETY: p and b are the test's.
        assert_eq!(unsafe { nvnMemoryPoolInitialize(&mut p, &b) }, 1);
        assert_eq!(p.magic, MAGIC_POOL);
        let mut flags = 0;
        let mut sparse = -1;
        let g = unsafe { nvn_pool_live(std::ptr::addr_of!(p).cast::<c_void>(), &mut flags, &mut sparse) };
        assert_ne!(g, 0);
        assert_eq!(flags, 0);
        assert_eq!(sparse, 0);
        let before = unsafe { nvn_pool_fin() };
        // SAFETY: p is the test's.
        unsafe { nvnMemoryPoolFinalize(&mut p) };
        assert_eq!(p.magic, 0);
        // SAFETY: the out pointers are the test's.
        assert_eq!(unsafe { nvn_pool_live(std::ptr::addr_of!(p).cast::<c_void>(), null_mut(), null_mut()) }, 0);
        assert_eq!(unsafe { nvn_pool_fin() }, before + 1);
    }

    #[test]
    fn finalize_unregisters_in_the_c_s_order() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = fresh();
        p.mem = 0xA000 as *mut u8;
        p.size = 0x1000;
        let b = PoolBuilder { dev: std::ptr::null_mut(), mem: p.mem, size: p.size, flags: 0 };
        let at = std::ptr::addr_of!(p) as u64;
        // SAFETY: p and b are the test's.
        unsafe {
            nvnMemoryPoolInitialize(&mut p, &b);
            nvnMemoryPoolFinalize(&mut p);
        }
        assert_eq!(
            sys::calls(),
            vec![
                sys::Call::PoolAdd(0xA000, 0x1000),
                sys::Call::DirtyAdd(0xA000, 0x1000),
                sys::Call::DirtyDel(0xA000),
                sys::Call::PoolDel(0xA000),
                // The textures of the pool's range go with the pool object, not with its storage.
                sys::Call::AliasDrop(at)
            ],
            "the dirty marks, the pool, then the textures of its range"
        );
    }

    #[test]
    fn a_virtual_pool_is_not_unregistered() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = fresh();
        p.flags = VIRTUAL;
        p.mem = 0xB000 as *mut u8;
        p.size = 0x1000;
        let b = PoolBuilder { dev: std::ptr::null_mut(), mem: p.mem, size: p.size, flags: VIRTUAL };
        let at = std::ptr::addr_of!(p) as u64;
        // SAFETY: p and b are the test's.
        unsafe {
            nvnMemoryPoolInitialize(&mut p, &b);
            nvnMemoryPoolFinalize(&mut p);
        }
        // A virtual pool with storage of its own is registered like any other; only Finalize skips the
        // dirty marks and the pool removal, its storage being borrowed from a physical pool.
        assert_eq!(
            sys::calls(),
            vec![
                sys::Call::PoolAdd(0xB000, 0x1000),
                sys::Call::DirtyAdd(0xB000, 0x1000),
                sys::Call::AliasDrop(at)
            ],
            "no dirty mark and no pool removal at Finalize"
        );
    }

    #[test]
    fn initialize_registers_the_pool() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = fresh();
        let b = PoolBuilder { dev: std::ptr::null_mut(), mem: 0xC000 as *mut u8, size: 0x1000, flags: 0 };
        // SAFETY: p and b are the test's.
        unsafe { nvnMemoryPoolInitialize(&mut p, &b) };
        assert_eq!(p.mem, 0xC000 as *mut u8);
        let calls = sys::calls();
        assert!(calls.contains(&sys::Call::PoolAdd(0xC000, 0x1000)), "{calls:?}");
        assert!(calls.contains(&sys::Call::DirtyAdd(0xC000, 0x1000)), "{calls:?}");
    }

    #[test]
    fn a_pool_with_no_storage_is_said() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let b = PoolBuilder::default();
        // SAFETY: p and b are the test's.
        unsafe { nvnMemoryPoolInitialize(&mut p, &b) };
        assert!(p.mem.is_null());
    }

    #[test]
    fn the_address_of_a_pool_places_it() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let p = Pool { magic: MAGIC_POOL, flags: 0, mem: 0xD000 as *mut u8, size: 0x1000, vp: null_mut(), vmode: 0 };
        // SAFETY: p is the test's.
        assert_eq!(unsafe { nvnMemoryPoolGetBufferAddress(&p) }, 0xD000);
        assert_eq!(sys::calls(), vec![sys::Call::PoolNeed(0xD000, 0x1000, "the pool's address")]);
    }

    #[test]
    fn a_pool_without_cpu_access_maps_to_nothing() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = Pool { magic: MAGIC_POOL, flags: 1, mem: 0xE000 as *mut u8, size: 0x1000, vp: null_mut(), vmode: 0 };
        let q = Pool { flags: 0, ..p };
        // SAFETY: p and q are the test's.
        unsafe {
            assert!(nvnMemoryPoolMap(&p).is_null());
            assert_eq!(nvnMemoryPoolMap(&q), 0xE000 as *mut u8);
            assert_eq!(nvnMemoryPoolGetSize(&q), 0x1000);
            assert_eq!(nvnMemoryPoolGetFlags(&q), 0);
        }
    }

    #[test]
    fn a_flush_of_a_virtual_pool_is_not_a_flushed_range() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = Pool { magic: MAGIC_POOL, flags: VIRTUAL, mem: 0x1_1000 as *mut u8, size: 0x1000, vp: null_mut(), vmode: 0 };
        // SAFETY: p is the test's.
        unsafe { nvnMemoryPoolFlushMappedRange(&p, 0, 0x100) };
        assert!(!flush::any(0x1_1000, 0x100));
    }

    #[test]
    fn the_builder_answers_what_it_was_given() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = PoolBuilder::default();
        let d = 0x1 as *mut Dev;
        // SAFETY: b is the test's.
        unsafe {
            nvnMemoryPoolBuilderSetDefaults(&mut b);
            assert!(b.mem.is_null() && b.size == 0 && b.flags == 0);
            nvnMemoryPoolBuilderSetDevice(&mut b, d);
            nvnMemoryPoolBuilderSetStorage(&mut b, 0x2000 as *mut u8, 0x4000);
            nvnMemoryPoolBuilderSetFlags(&mut b, 7);
            assert_eq!(nvnMemoryPoolBuilderGetDevice(&b), d);
            assert_eq!(nvnMemoryPoolBuilderGetMemory(&b), 0x2000 as *mut u8);
            assert_eq!(nvnMemoryPoolBuilderGetSize(&b), 0x4000);
            assert_eq!(nvnMemoryPoolBuilderGetFlags(&b), 7);
        }
    }

    #[test]
    fn only_a_big_pool_off_a_64k_boundary_is_counted() {
        assert!(off_big_page(0x1_1000, 0x10000));
        assert!(!off_big_page(0x2_0000, 0x10000));
        assert!(!off_big_page(0x1_1000, 0xffff));
    }

    /// A virtual pool of `size` bytes, initialized without storage.
    fn virtual_pool(size: u64) -> Box<Pool> {
        let mut p = Box::new(fresh());
        let b = PoolBuilder { dev: null_mut(), mem: null_mut(), size, flags: VIRTUAL };
        // SAFETY: p and b are the test's.
        assert_eq!(unsafe { nvnMemoryPoolInitialize(&mut *p, &b) }, 1);
        p
    }

    #[test]
    fn a_virtual_pool_keeps_its_range_until_finalize() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = virtual_pool(0x40_0000);
        assert!(!p.vp.is_null() && !p.mem.is_null() && p.vmode == 0);
        let mut sparse = 0;
        // SAFETY: the pool and the out pointer are the test's.
        assert_ne!(unsafe { nvn_pool_live((&raw const *p).cast(), null_mut(), &mut sparse) }, 0);
        assert_eq!(sparse, 1);
        // SAFETY: p is the test's; no request.
        assert_eq!(unsafe { nvnMemoryPoolMapVirtual(&mut *p, 0, std::ptr::null()) }, 1);
        // SAFETY: p is the test's.
        unsafe { nvnMemoryPoolFinalize(&mut *p) };
        assert!(p.vp.is_null());
    }

    #[test]
    fn the_first_mapping_decides_between_an_alias_and_a_sparse_pool() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = vec![0u8; 0x40_0000];
        let mut ph = fresh();
        ph.mem = store.as_mut_ptr();
        ph.size = store.len() as u64;
        // The whole pool from 0: an alias of the physical storage, its own range given back.
        let mut p = virtual_pool(0x20_0000);
        let r = MapReq { phys: &ph, poff: 0x1000, voff: 0, size: 0x20_0000, storage_class: 0, _pad: 0 };
        // SAFETY: the pools and the request are the test's.
        assert_eq!(unsafe { nvnMemoryPoolMapVirtual(&mut *p, 1, &r) }, 1);
        assert!(p.vp.is_null() && p.vmode == 1 && p.mem == ph.mem.wrapping_add(0x1000));
        // SAFETY: p is the test's.
        unsafe { nvnMemoryPoolFinalize(&mut *p) };
        // Anything else: sparse, and it keeps its own range.
        let mut p = virtual_pool(0x20_0000);
        let own = p.mem;
        let r = MapReq { phys: &ph, poff: 0, voff: 0x1_0000, size: 0x1_0000, storage_class: 0, _pad: 0 };
        // SAFETY: as above.
        assert_eq!(unsafe { nvnMemoryPoolMapVirtual(&mut *p, 1, &r) }, 1);
        assert!(!p.vp.is_null() && p.vmode == 2 && p.mem == own);
        // SAFETY: the pool's own reservation; its first leaf was made by the mapping.
        unsafe {
            let v = &*p.vp.cast::<vpool::VPool>();
            for page in 0..512usize {
                let want = if (16..32).contains(&page) { ph.mem.wrapping_add((page - 16) << 12).cast_const() } else { std::ptr::null() };
                assert_eq!(v.page(page), want, "page {page}");
            }
        }
        let r = MapReq { phys: &ph, poff: 0, voff: 0x1f_0000, size: 0x2_0000, storage_class: 0, _pad: 0 };
        // SAFETY: as above; past the pool's end.
        assert_eq!(unsafe { nvnMemoryPoolMapVirtual(&mut *p, 1, &r) }, 0);
        // SAFETY: p is the test's.
        unsafe { nvnMemoryPoolFinalize(&mut *p) };
        assert!(p.vp.is_null());
    }
}