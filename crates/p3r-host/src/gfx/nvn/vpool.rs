//! The virtual pools (`struct vpool` and the sparse queries).
//!
//! A pool with `NVN_MEMORY_POOL_FLAGS_VIRTUAL` is a GPU address range with no storage of its own:
//! [`reserve`] mmaps it inaccessible at Initialize, and `MapVirtual` maps pages of physical pools into
//! it. A virtual pool above the application pool cannot be one alias of a physical pool, so it is sparse
//! from the start; a smaller one decides at its first mapping (one that maps the whole pool from offset 0
//! becomes an alias and gives its range back, anything else keeps it).
//!
//! NVN maps at 4 KB and the host aliases at its own page, so a request that is not page aligned, or one
//! beyond the reservation, is kept in the page table only. Every request is kept there: the physical
//! memory behind each virtual page and the generation of the request that set it. A texture of a sparse
//! pool is read through it by [`copy`], with unmapped pages read as zero, and read again only when a
//! mapping in its range is newer than the upload or the CPU wrote a physical page behind it.
//!
//! The runs of consecutive mapped pages are registered with the replay as pools of their own
//! (`mtl_pool_add` / `mtl_pool_del`), rebuilt when a request joins or splits them.

use super::code::{self, Kind};
use super::flush::Shared;
use super::obj::Pool;
use super::sys;
use super::pools::{self, APP_POOL, MapReq, VIRTUAL, hx};
use crate::gfx::dirty;
use std::ffi::{c_int, c_uint, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};

/// `NVRUN`: the mapped runs of one pool.
const NVRUN: usize = 1024;
/// `VPT_LEAF`: a page-table leaf covers 2 MB.
const VPT_LEAF: usize = 512;
/// One page-table leaf's bytes.
const LEAF_BYTES: u64 = 2 << 20;

/// One mapped run of a sparse pool.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub lo: u64,
    pub hi: u64,
}

/// One page of the page table. `stamp`: the generation of the mapping request that wrote it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vpte {
    pub phys: *const u8,
    pub stamp: u64,
}

/// A reserved range and its page table.
pub struct VPool {
    pool: *const Pool,
    base: *mut u8,
    /// The reserved bytes, at most 64 GB and rounded up to the host page.
    len: u64,
    /// The pool's own size: the page table covers `[base, base + size)`.
    size: u64,
    nrun: i32,
    run: [Run; NVRUN],
    pt: Vec<*mut Vpte>,
}

impl VPool {
    /// The reservation's base, for a lookup by address.
    pub fn base(&self) -> usize {
        self.base as usize
    }
    /// The mapped runs, sorted and disjoint.
    pub fn runs(&self) -> &[Run] {
        &self.run[..self.nrun as usize]
    }
    /// What the page table says behind a page of the pool, null when no leaf was ever made for it.
    pub fn page(&self, n: usize) -> *const u8 {
        let l = self.pt[n / VPT_LEAF];
        // SAFETY: a leaf holds VPT_LEAF entries and n is below the table's page count.
        if l.is_null() { null() } else { unsafe { (*l.add(n % VPT_LEAF)).phys } }
    }
    /// The generation of the page at `n`, 0 when no leaf was ever made for it.
    pub fn page_gen(&self, n: usize) -> u64 {
        let l = self.pt[n / VPT_LEAF];
        // SAFETY: a leaf holds VPT_LEAF entries and n is below the table's page count.
        if l.is_null() { 0 } else { unsafe { (*l.add(n % VPT_LEAF)).stamp } }
    }
}

/// The pools with a range of their own, sorted by base, under [`VP`].
static VP: Shared<Vec<*mut VPool>> = Shared::new(Vec::new());

/// How many there are, for the fast-path checks.
static COUNT: AtomicI32 = AtomicI32::new(0);
/// Bumped per mapping request and per sparse drop.
static GEN: AtomicU64 = AtomicU64::new(0);

fn page_size() -> u64 {
    // SAFETY: a plain libc call.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 { p as u64 } else { 4096 }
}

/// `vpool_reserve`: the reserved range, or null.
pub fn reserve(o: *mut Pool) -> *mut u8 {
    // SAFETY: o is the pool object the game initialized.
    let (flags, size) = unsafe { ((*o).flags, (*o).size) };
    if flags & VIRTUAL == 0 {
        return null_mut();
    }
    let mut len = if size < 64 << 30 { size } else { 64 << 30 };
    let pg = page_size();
    len = (len.wrapping_add(pg - 1)) & !(pg - 1);
    // SAFETY: a fresh anonymous mapping of len bytes.
    let a = unsafe { libc::mmap(null_mut(), len as usize, libc::PROT_NONE, libc::MAP_ANON | libc::MAP_PRIVATE, -1, 0) };
    if a == libc::MAP_FAILED {
        crate::log!(
            "[RED] virtual pool {p:p}: cannot reserve {l} bytes of address space (errno {e})",
            l = hx(len),
            e = pools::errno(),
            p = o,
        );
        return null_mut();
    }
    let v = Box::new(VPool {
        pool: o,
        base: a as *mut u8,
        len,
        size,
        nrun: 0,
        run: [Run { lo: 0, hi: 0 }; NVRUN],
        pt: vec![null_mut(); ((size + LEAF_BYTES - 1) >> 21) as usize],
    });
    let mut g = VP.lock();
    // Kept sorted by base, for the binary search of a lookup by address.
    let mut at = g.len();
    while at > 0 && unsafe { (*g[at - 1]).base } > v.base {
        at -= 1;
    }
    g.insert(at, Box::into_raw(v));
    COUNT.store(g.len() as i32, Release);
    let v = g[at];
    // SAFETY: o is the pool object the game initialized; its range is in the table now.
    unsafe {
        (*o).vp = v.cast();
        (*o).vmode = if size > APP_POOL { 2 } else { 0 };
    }
    if unsafe { (*o).vmode } == 2 {
        crate::log!(
            "[nvn] virtual pool {p:p} ({s} bytes, flags {f:#x}): sparse, own address range {b:p}+{l}, physical pages are remapped into it",
            s = hx(size),
            f = flags,
            l = hx(unsafe { (*v).len }),
            b = unsafe { (*v).base },
            p = o,
        );
    }
    a as *mut u8
}

/// `vpool_release`.
pub fn release(o: *mut Pool) {
    let mut g = VP.lock();
    drop_(o, &mut g);
}

/// `vpool_drop`: the caller holds [`VP`].
fn drop_(o: *mut Pool, g: &mut Vec<*mut VPool>) {
    // SAFETY: o is the pool object the game initialized.
    let v = unsafe { (*o).vp.cast::<VPool>() };
    if v.is_null() {
        return;
    }
    // SAFETY: v is a live reservation.
    let v = unsafe { &mut *v };
    for k in 0..v.nrun as usize {
        sys::pool_del((v.base as u64).wrapping_add(v.run[k].lo) as *const c_void);
    }
    // SAFETY: the range v reserved.
    unsafe { libc::munmap(v.base.cast(), v.len as usize) };
    for l in v.pt.iter_mut() {
        if !l.is_null() {
            // SAFETY: each leaf was calloc'ed.
            unsafe { libc::free(l.cast()) };
            *l = null_mut();
        }
    }
    if let Some(at) = g.iter().position(|p| *p == v) {
        g.remove(at);
    }
    COUNT.store(g.len() as i32, Release);
    // Only a sparse pool's drop moves the generation: a pool still in mode 0 never got page-table
    // leaves, so no table or cache built from them changes.
    // SAFETY: o is the pool object the game initialized.
    if unsafe { (*o).vmode } == 2 {
        GEN.fetch_add(1, Relaxed);
    }
    // SAFETY: v was boxed by reserve.
    unsafe { drop(Box::from_raw(v)) };
    // SAFETY: o is the pool object the game initialized.
    unsafe { (*o).vp = null_mut() };
}

/// `vrun_set`: the mapped runs of a sparse pool after a mapping or an unmapping. The caller holds
/// [`VP`]. Every run it removes is unregistered and every run it leaves is registered.
pub fn vrun_set(v: &mut VPool, lo: u64, hi: u64, mapped: bool) {
    let mut nl = [Run { lo: 0, hi: 0 }; NVRUN];
    let mut nn = 0;
    let mut mlo = lo;
    let mut mhi = hi;
    for k in 0..v.nrun as usize {
        let (a, b) = (v.run[k].lo, v.run[k].hi);
        if b < lo || a > hi || (!mapped && (b == lo || a == hi)) {
            // Untouched: an unmap leaves adjacent runs alone.
            if nn < NVRUN {
                nl[nn] = Run { lo: a, hi: b };
                nn += 1;
            }
            continue;
        }
        sys::pool_del((v.base as u64).wrapping_add(a) as *const c_void);
        if mapped {
            if a < mlo {
                mlo = a;
            }
            if b > mhi {
                mhi = b;
            }
            continue; // joins the new run
        }
        if a < lo && nn < NVRUN {
            // What the unmap leaves on either side.
            nl[nn] = Run { lo: a, hi: lo };
            nn += 1;
            sys::pool_add((v.base as u64).wrapping_add(a) as *const c_void, lo - a);
        }
        if b > hi && nn < NVRUN {
            nl[nn] = Run { lo: hi, hi: b };
            nn += 1;
            sys::pool_add((v.base as u64).wrapping_add(hi) as *const c_void, b - hi);
        }
    }
    if mapped && nn < NVRUN {
        nl[nn] = Run { lo: mlo, hi: mhi };
        nn += 1;
        sys::pool_add((v.base as u64).wrapping_add(mlo) as *const c_void, mhi - mlo);
    }
    if nn == NVRUN {
        crate::log!("[RED] virtual pool {p:p}: more than {NVRUN} separate mapped runs", p = v.pool);
    }
    // Sorted by start.
    for a in 1..nn {
        for b in (1..=a).rev() {
            if nl[b].lo < nl[b - 1].lo {
                nl.swap(b, b - 1);
            }
        }
    }
    v.nrun = nn as i32;
    v.run[..nn].copy_from_slice(&nl[..nn]);
}

/// `vpt_get`: the page-table entry of a page of the pool, null when its leaf was never made. The caller
/// holds [`VP`].
pub fn vpt_get(v: &VPool, o: u64) -> Option<&Vpte> {
    let l = v.pt[(o >> 21) as usize];
    // SAFETY: a leaf holds VPT_LEAF entries and o is below the table's page count.
    if l.is_null() { None } else { Some(unsafe { &*l.add(((o >> 12) & (VPT_LEAF as u64 - 1)) as usize) }) }
}

/// `vpt_set`: the page table behind `[voff, voff + size)`. The caller holds [`VP`]. A null `phys`
/// unmapped: a page whose leaf was never made stays unmapped.
pub fn vpt_set(v: &mut VPool, voff: u64, size: u64, phys: *const u8) {
    let stamp = GEN.fetch_add(1, Relaxed) + 1;
    for o in (0..size).step_by(0x1000) {
        let at = ((voff + o) >> 21) as usize;
        if v.pt[at].is_null() && phys.is_null() {
            continue; // never mapped: stays unmapped
        }
        if v.pt[at].is_null() {
            // SAFETY: a fresh leaf of VPT_LEAF entries.
            v.pt[at] = unsafe { libc::calloc(VPT_LEAF, std::mem::size_of::<Vpte>()) as *mut Vpte };
            if v.pt[at].is_null() {
                crate::die!("sparse pool page table allocation failed");
            }
        }
        let page = (((voff + o) >> 12) & (VPT_LEAF as u64 - 1)) as usize;
        // SAFETY: the leaf holds VPT_LEAF entries.
        unsafe { *v.pt[at].add(page) = Vpte { phys: if phys.is_null() { null() } else { phys.wrapping_add(o as usize) }, stamp } };
    }
}

/// `vpool_map`: one request. The caller holds [`VP`]; false on failure.
fn vpool_map(v: &mut VPool, r: &MapReq) -> bool {
    let pg = page_size();
    if r.voff < 0 || (r.voff as u64).wrapping_add(r.size) > v.size {
        crate::log!(
            "[RED] virtual pool {p:p}: request at {a}+{s} is beyond the pool's {z}",
            a = hx(r.voff as u64),
            s = hx(r.size),
            z = hx(v.size),
            p = v.pool
        );
        return false;
    }
    if (r.voff as u64 | r.size | r.poff as u64) & 0xFFF != 0 {
        crate::log!(
            "[RED] virtual pool {p:p}: request {a}+{s} (physical offset {o}) is not 4 KB aligned",
            a = hx(r.voff as u64),
            s = hx(r.size),
            o = hx(r.poff as u64),
            p = v.pool
        );
        return false;
    }
    // SAFETY: r.phys names a pool the game gave.
    let ph = if r.phys.is_null() { None } else { Some(unsafe { &*r.phys }) };
    if let Some(ph) = ph {
        if ph.mem.is_null() || r.poff < 0 || (r.poff as u64).wrapping_add(r.size) > ph.size {
            crate::log!(
                "[RED] virtual pool {p:p}: physical pool {q:p} ({z} bytes, storage {m:p}) cannot supply {a}+{s}",
                a = hx(r.poff as u64),
                s = hx(r.size),
                z = hx(ph.size),
                q = r.phys,
                m = ph.mem,
                p = v.pool
            );
            return false;
        }
    }
    vpt_set(v, r.voff as u64, r.size, ph.map_or(null(), |ph| ph.mem.wrapping_add(r.poff as usize)));
    let to = (v.base as u64).wrapping_add(r.voff as u64);
    // Not aliased: only textures read through the page table see it; the GPU cannot address it.
    if (r.voff as u64).wrapping_add(r.size) > v.len
        || (to | r.size | r.voff as u64) & (pg - 1) != 0
        || ph.is_some_and(|ph| (ph.mem as u64).wrapping_add(r.poff as u64) & (pg - 1) != 0)
    {
        static N: AtomicU64 = AtomicU64::new(0);
        if N.fetch_add(1, Relaxed) == 0 {
            crate::log!(
                "[nvn] virtual pool {p:p}: a request {k} ({w} {a}+{s}) is kept in the page table only: textures read it, the GPU cannot address it (later cases are not logged)",
                k = if (r.voff as u64).wrapping_add(r.size) > v.len { "beyond the reservation" } else { "not aligned to the host page" },
                w = if ph.is_some() { "map" } else { "unmap" },
                a = hx(r.voff as u64),
                s = hx(r.size),
                p = v.pool
            );
        }
        return true;
    }
    if ph.is_none() {
        // Unmap: inaccessible pages again.
        // SAFETY: the range is inside the reservation.
        if unsafe { libc::mmap(to as *mut c_void, r.size as usize, libc::PROT_NONE, libc::MAP_ANON | libc::MAP_PRIVATE | libc::MAP_FIXED, -1, 0) }
            == libc::MAP_FAILED
        {
            crate::log!(
                "[RED] virtual pool unmap {a}+{s} failed (errno {e})",
                a = hx(to),
                s = hx(r.size),
                e = pools::errno()
            );
            return false;
        }
        vrun_set(v, r.voff as u64, (r.voff as u64).wrapping_add(r.size), false);
        return true;
    }
    // Aliasing physical pool pages is not yet on Android.
    static ONCE: AtomicU64 = AtomicU64::new(0);
    if ONCE.swap(1, Relaxed) == 0 {
        crate::log!(
            "[RED] virtual pool {p:p}: aliasing physical pool pages is not yet on Android (memfd / placed Vulkan memory)",
            p = v.pool
        );
    }
    true
}

/// `nvnMemoryPoolMapVirtual`.
pub fn map(o: *mut Pool, reqs: &[MapReq]) -> c_uint {
    let mut g = VP.lock();
    // SAFETY: o is the pool object the game gave.
    let mut vmode = unsafe { (*o).vmode };
    let size = unsafe { (*o).size };
    if !unsafe { (*o).vp }.is_null() && vmode == 0 && !reqs.is_empty() {
        // The first mapping decides.
        if !reqs[0].phys.is_null() && reqs[0].voff == 0 && reqs[0].size == size {
            drop_(o, &mut g);
            // SAFETY: o is the pool object the game gave.
            unsafe { (*o).mem = null_mut() };
            vmode = 1;
        } else {
            vmode = 2;
        }
        // SAFETY: o is the pool object the game gave.
        unsafe { (*o).vmode = vmode };
    }
    // SAFETY: o is the pool object the game gave.
    let v = if vmode == 2 { unsafe { (*o).vp.cast::<VPool>() } } else { null_mut() };
    let mut ok = true;
    if !v.is_null() {
        // SAFETY: v is the pool's reservation.
        let v = unsafe { &mut *v };
        for r in reqs.iter() {
            if !ok {
                break;
            }
            ok = vpool_map(v, r);
        }
    }
    drop(g);
    for r in reqs {
        if r.phys.is_null() {
            continue;
        }
        // SAFETY: r.phys names a pool the game gave.
        let ph = unsafe { &*r.phys };
        if !ph.mem.is_null() {
            code::bind(Kind::Map, (ph.mem as u64).wrapping_add(r.poff as u64), r.size);
        }
    }
    if !v.is_null() {
        return c_uint::from(ok);
    }
    for r in reqs {
        if r.phys.is_null() {
            continue; // Unmapping: the host keeps the storage as is
        }
        // SAFETY: r.phys names a pool the game gave.
        let ph = unsafe { &*r.phys };
        if ph.mem.is_null() {
            crate::log!("[RED] MapVirtual: physical pool {p:p} has no storage", p = r.phys);
            return 0;
        }
        let base = ph.mem.wrapping_add(r.poff as usize).wrapping_sub(r.voff as usize);
        if r.voff < 0 || (r.voff as u64).wrapping_add(r.size) > size || (r.poff as u64).wrapping_add(r.size) > ph.size {
            crate::log!(
                "[RED] MapVirtual: request out of range (virtual {a}+{s} / pool {z}, physical {o} / pool {y})",
                a = hx(r.voff as u64),
                s = hx(r.size),
                z = hx(size),
                o = hx(r.poff as u64),
                y = hx(ph.size)
            );
            return 0;
        }
        // SAFETY: o is the pool object the game gave.
        if !unsafe { (*o).mem }.is_null() && unsafe { (*o).mem } != base {
            crate::log!(
                "[RED] MapVirtual: non-contiguous mapping (true sparse) not implemented: virtual pool {p:p} already maps to {m:p}, this request wants {b:p}",
                m = unsafe { (*o).mem },
                b = base,
                p = o
            );
            return 0;
        }
        if unsafe { (*o).mem }.is_null() {
            crate::log!(
                "[nvn] MapVirtual: the storage of virtual pool {p:p} ({z} bytes) points at physical pool {q:p} + {o}",
                z = hx(size),
                o = hx((r.poff as u64).wrapping_sub(r.voff as u64)),
                q = r.phys,
                p = o
            );
        }
        // SAFETY: o is the pool object the game gave.
        unsafe { (*o).mem = base };
    }
    1
}

// ---- the sparse queries ----

/// `vpool_at`: the pool of `pool` that reserves `a`, or the one based at or below it when `pool` is a
/// stale pointer. The caller holds [`VP`].
fn pool_at(g: &[*mut VPool], pool: *const c_void, a: u64) -> Option<*mut VPool> {
    let mut lo = 0;
    let mut hi = g.len();
    while lo < hi {
        let m = (lo + hi) / 2;
        // SAFETY: g holds live reservations.
        if unsafe { (*g[m]).base as u64 } <= a {
            lo = m + 1;
        } else {
            hi = m;
        }
    }
    let below = lo.checked_sub(1).map(|i| g[i]);
    // SAFETY: below is a live reservation.
    let hit = below.filter(|v| {
        // SAFETY: v is a live reservation.
        let v = unsafe { &**v };
        a < (v.base as u64).wrapping_add(v.len) && a < (v.base as u64).wrapping_add(v.size)
    });
    if let Some(v) = hit {
        // SAFETY: v is a live reservation.
        if unsafe { (*v).pool as *const c_void } == pool {
            return Some(v);
        }
    }
    for &raw in g {
        // SAFETY: raw is a live reservation.
        let v = unsafe { &*raw };
        if v.pool as *const c_void == pool && a >= v.base as u64 && a < (v.base as u64).wrapping_add(v.size) {
            return Some(raw);
        }
    }
    // A stale pool pointer: the live pool reserved at a, if any.
    hit
}

/// `nvn_sparse_gen`: the mapping generation, bumped per request and per sparse drop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_gen() -> u64 {
    GEN.load(Relaxed)
}

/// `nvn_sparse_has`: whether any pool has a range of its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_has() -> c_int {
    c_int::from(COUNT.load(Acquire) > 0)
}

/// What [`walk`] does with one run of consecutive physical pages.
type RunFn = unsafe fn(*const u8, u64, u64) -> c_int;

/// `vpt_walk`: the runs of consecutive physical pages behind `[a, a + n)`, `fn` on each. A nonzero
/// answer stops the walk and is returned; 1 at the first page mapped after `gen` (`u64::MAX`: do not
/// look). 1 when the address is in no pool at all.
fn walk(pool: *const c_void, a: u64, n: u64, sgen: u64, f: RunFn, arg: u64) -> c_int {
    let g = VP.lock();
    let Some(v) = pool_at(&g, pool, a) else {
        return 1;
    };
    // SAFETY: v is a live reservation.
    let v = unsafe { &*v };
    let o = a.wrapping_sub(v.base as u64);
    let mut r = 0;
    let mut rs: *const u8 = null();
    let mut re: *const u8 = null();
    let mut at = o & !0xFFF;
    while at < o.wrapping_add(n) && at < v.size && r == 0 {
        let Some(e) = vpt_get(v, at) else {
            // A leaf never mapped: skip its 2 MB.
            at = (at | (LEAF_BYTES - 1)).wrapping_sub(0xFFF);
            at = at.wrapping_add(0x1000);
            continue;
        };
        if sgen != u64::MAX && e.stamp > sgen {
            r = 1;
            break;
        }
        if e.phys.is_null() {
            at = at.wrapping_add(0x1000);
            continue;
        }
        if !rs.is_null() && e.phys == re {
            re = re.wrapping_add(0x1000);
            at = at.wrapping_add(0x1000);
            continue;
        }
        if !rs.is_null() {
            r = unsafe { f(rs, (re as usize).wrapping_sub(rs as usize) as u64, arg) };
        }
        rs = e.phys;
        re = rs.wrapping_add(0x1000);
        at = at.wrapping_add(0x1000);
    }
    if r == 0 && !rs.is_null() {
        r = unsafe { f(rs, (re as usize).wrapping_sub(rs as usize) as u64, arg) };
    }
    r
}

/// `run_written`: whether a physical page was written after the dirty-page stamp.
unsafe fn run_written(p: *const u8, n: u64, stamp: u64) -> c_int {
    dirty::nvn_dirty_since(p.cast(), n as usize, stamp)
}

/// `run_protect`: write-protect the physical pages, taken before an upload.
unsafe fn run_protect(p: *const u8, n: u64, _unused: u64) -> c_int {
    dirty::nvn_dirty_protect(p.cast(), n as usize);
    0
}

/// `run_any`: the walk stops at the first run.
unsafe fn run_any(_p: *const u8, _n: u64, _unused: u64) -> c_int {
    1
}

/// `nvn_sparse_since`: whether a mapping in `[a, a + n)` is newer than `gen`, or a physical page behind
/// it was written after `stamp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_since(pool: *const c_void, a: u64, n: u64, sgen: u64, stamp: u64) -> c_int {
    walk(pool, a, n, sgen, run_written, stamp)
}

/// `nvn_sparse_protect`: the physical pages behind `[a, a + n)` are write-protected.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_protect(pool: *const c_void, a: u64, n: u64) {
    walk(pool, a, n, u64::MAX, run_protect, 0);
}

/// `nvn_sparse_any`: some page of `[a, a + n)` has memory behind it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_any(pool: *const c_void, a: u64, n: u64) -> c_int {
    let in_pool = {
        let g = VP.lock();
        pool_at(&g, pool, a).is_some()
    };
    c_int::from(in_pool && walk(pool, a, n, u64::MAX, run_any, 0) != 0)
}

/// `nvn_sparse_mapped`: every page of `[a, a + n)` has memory behind it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_mapped(pool: *const c_void, a: u64, n: u64) -> c_int {
    let g = VP.lock();
    let Some(v) = pool_at(&g, pool, a) else {
        return 0;
    };
    // SAFETY: v is a live reservation.
    let v = unsafe { &*v };
    let mut o = a.wrapping_sub(v.base as u64) & !0xFFF;
    let end = a.wrapping_sub(v.base as u64).wrapping_add(n);
    let mut ok = true;
    while ok && o < end {
        ok = o < v.size && vpt_get(v, o).is_some_and(|e| !e.phys.is_null());
        o = o.wrapping_add(0x1000);
    }
    c_int::from(ok)
}

/// `nvn_sparse_copy`: gathers `[a, a + n)` of a sparse pool into `dst` from what the page table points
/// at, unmapped pages as zero. Returns the bytes it could not map.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_sparse_copy(pool: *const c_void, dst: *mut c_void, a: u64, n: u64) -> u64 {
    let g = VP.lock();
    let Some(v) = pool_at(&g, pool, a) else {
        // SAFETY: dst holds n bytes.
        unsafe { std::ptr::write_bytes(dst.cast::<u8>(), 0, n as usize) };
        return n;
    };
    // SAFETY: v is a live reservation.
    let v = unsafe { &*v };
    let o = a.wrapping_sub(v.base as u64);
    let mut miss = 0u64;
    let mut p = 0u64;
    while p < n {
        let at = o.wrapping_add(p);
        let mut k = 0x1000 - (at & 0xFFF);
        if k > n - p {
            k = n - p;
        }
        // SAFETY: dst holds n bytes and k of them follow p.
        let d = unsafe { dst.cast::<u8>().add(p as usize) };
        match if at < v.size { vpt_get(v, at) } else { None }.filter(|e| !e.phys.is_null()) {
            Some(e) => {
                // SAFETY: e.phys points at k bytes of the physical pool's storage.
                unsafe { std::ptr::copy_nonoverlapping(e.phys.wrapping_add((at & 0xFFF) as usize), d, k as usize) };
            }
            None => {
                // SAFETY: d holds k bytes.
                unsafe { std::ptr::write_bytes(d, 0, k as usize) };
                miss += k;
            }
        }
        p += k;
    }
    miss
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{Pool, MAGIC_POOL};
    use crate::gfx::nvn::sys;
    use std::ptr::null_mut;

    /// A virtual pool of `size` bytes, initialized without storage.
    fn virtual_pool(size: u64) -> Box<Pool> {
        let mut p = Box::new(Pool { magic: MAGIC_POOL, flags: VIRTUAL, mem: null_mut(), size, vp: null_mut(), vmode: 0 });
        let b = crate::gfx::nvn::obj::PoolBuilder { dev: null_mut(), mem: null_mut(), size, flags: VIRTUAL };
        // SAFETY: p and b are the test's.
        assert_eq!(unsafe { pools::nvnMemoryPoolInitialize(&mut *p, &b) }, 1);
        p
    }

    /// A pool of `[mem, mem + size)`, as the game's physical pools are.
    fn phys(mem: *mut u8, size: u64) -> Pool {
        Pool { magic: MAGIC_POOL, flags: 0, mem, size, vp: null_mut(), vmode: 0 }
    }

    /// `pages` pages of physical storage on a host page boundary, so a request of them can be aliased.
    fn store(pages: usize) -> (*mut u8, usize) {
        let n = pages << 12;
        // SAFETY: a fresh anonymous mapping of n bytes.
        let p = unsafe { libc::mmap(null_mut(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_ANON | libc::MAP_PRIVATE, -1, 0) };
        assert_ne!(p, libc::MAP_FAILED);
        (p as *mut u8, n)
    }

    /// The runs of a plain array of pages, in bytes: what `vrun_set` must end with.
    fn runs_of(pages: &[bool]) -> Vec<Run> {
        let mut out = Vec::new();
        let mut k = 0;
        while k < pages.len() {
            if !pages[k] {
                k += 1;
                continue;
            }
            let l = k;
            while k < pages.len() && pages[k] {
                k += 1;
            }
            out.push(Run { lo: (l as u64) << 12, hi: (k as u64) << 12 });
        }
        out
    }

    #[test]
    fn the_runs_follow_a_plain_array_of_pages_over_fifty_thousand_steps() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let pages = 4096;
        let mut p = virtual_pool((pages as u64) << 12);
        let (mem, _) = store(pages);
        // SAFETY: p is the test's reservation.
        let v = unsafe { &mut *p.vp.cast::<VPool>() };
        let base = v.base as u64;
        let mut bits = vec![false; pages];
        let mut r = 0x243F_6A88_85A3_08D3u64;
        for step in 0..50_000u32 {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let x = (r >> 33) as usize % pages;
            let n = (1 + (r >> 45) as usize % 64).min(pages - x);
            let mapped = step % 2 == 0;
            for k in x..x + n {
                bits[k] = mapped;
            }
            let before = (&*v).runs().to_vec();
            sys::clear();
            vrun_set(v, (x as u64) << 12, ((x + n) as u64) << 12, mapped);
            let after = (&*v).runs().to_vec();
            assert_eq!(after, runs_of(&bits), "step {step}");
            // Every run the step touches is unregistered, and the runs it leaves are registered again:
            // the merged one on a map, the two sides on an unmap. A run it does not touch is neither.
            let lo = (x as u64) << 12;
            let hi = ((x + n) as u64) << 12;
            let touched = |r: &Run| r.hi >= lo && r.lo <= hi && (mapped || (r.hi > lo && r.lo < hi));
            let mut made: Vec<Run> = Vec::new();
            if mapped {
                let mlo = before.iter().filter(|r| touched(r)).map(|r| r.lo).min().unwrap_or(lo).min(lo);
                let mhi = before.iter().filter(|r| touched(r)).map(|r| r.hi).max().unwrap_or(hi).max(hi);
                made.push(Run { lo: mlo, hi: mhi });
            } else {
                for r in before.iter().filter(|r| touched(r)) {
                    if r.lo < lo {
                        made.push(Run { lo: r.lo, hi: lo });
                    }
                    if r.hi > hi {
                        made.push(Run { lo: hi, hi: r.hi });
                    }
                }
            }
            let calls = sys::calls();
            let dels: Vec<u64> = calls.iter().filter_map(|c| match c {
                sys::Call::PoolDel(a) => Some(*a),
                _ => None,
            }).collect();
            let adds: Vec<(u64, u64)> = calls
                .iter()
                .filter_map(|c| match c {
                    sys::Call::PoolAdd(a, n) => Some((*a, *n)),
                    _ => None,
                })
                .collect();
            assert_eq!(dels, before.iter().filter(|r| touched(r)).map(|r| base + r.lo).collect::<Vec<_>>(), "step {step}: {calls:?}");
            assert_eq!(adds, made.iter().map(|r| (base + r.lo, r.hi - r.lo)).collect::<Vec<_>>(), "step {step}: {calls:?}");
        }
        // SAFETY: p is the test's.
        unsafe { pools::nvnMemoryPoolFinalize(&mut *p) };
        // SAFETY: the mapping was made by this test.
        unsafe { libc::munmap(mem.cast(), pages << 12) };
    }

    #[test]
    fn the_page_table_holds_what_each_request_set() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (mem, _) = store(4);
        let ph = phys(mem, 0x4000);
        let mut p = virtual_pool(0x20_0000);
        let r = MapReq { phys: &ph, poff: 0x1000, voff: 0x1_0000, size: 0x3000, storage_class: 0, _pad: 0 };
        // SAFETY: p and r are the test's.
        assert_eq!(map(&mut *p, &[r]), 1);
        // SAFETY: p is the test's reservation.
        let v = unsafe { &*p.vp.cast::<VPool>() };
        for page in 0..512usize {
            let want = match page {
                16..=18 => mem.wrapping_add(0x1000 + ((page - 16) << 12)).cast_const(),
                _ => null(),
            };
            assert_eq!(v.page(page), want, "page {page}");
        }
        // The generation moved by one per page of the request.
        assert_eq!(v.page_gen(16), v.page_gen(18));
        assert_ne!(v.page_gen(16), 0);
        // An unmap of a page whose leaf exists clears it; one whose leaf never existed stays null.
        let u = MapReq { phys: null(), poff: 0, voff: 0x1_0000, size: 0x1000, storage_class: 0, _pad: 0 };
        // SAFETY: p and u are the test's.
        assert_eq!(map(&mut *p, &[u]), 1);
        assert!(v.page(16).is_null());
        assert!(v.page(19).is_null());
        // SAFETY: p is the test's.
        unsafe { pools::nvnMemoryPoolFinalize(&mut *p) };
        // SAFETY: the mapping was made by this test.
        unsafe { libc::munmap(mem.cast(), 4 << 12) };
    }

    #[test]
    fn a_request_past_the_reservation_is_refused_and_one_before_it_is_not() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (mem, _) = store(16);
        let ph = phys(mem, 0x1_0000);
        let mut p = virtual_pool(0x20_0000);
        let over = MapReq { phys: &ph, poff: 0, voff: 0x1f_0000, size: 0x2_0000, storage_class: 0, _pad: 0 };
        let under = MapReq { phys: &ph, poff: 0, voff: 0x1f_0000, size: 0x1_0000, storage_class: 0, _pad: 0 };
        // SAFETY: p, ph and the requests are the test's.
        assert_eq!(map(&mut *p, &[over]), 0);
        assert_eq!(map(&mut *p, &[under]), 1);
        // SAFETY: p is the test's.
        unsafe { pools::nvnMemoryPoolFinalize(&mut *p) };
        // SAFETY: the mapping was made by this test.
        unsafe { libc::munmap(mem.cast(), 16 << 12) };
    }

    #[test]
    fn a_copy_gathers_mapped_pages_and_reads_unmapped_ones_as_zero() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (mem, _) = store(4);
        // SAFETY: mem holds 4 pages this test owns.
        let bytes = unsafe { std::slice::from_raw_parts_mut(mem, 4 << 12) };
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let ph = phys(mem, 0x4000);
        let mut p = virtual_pool(0x20_0000);
        let r = MapReq { phys: &ph, poff: 0, voff: 0, size: 0x2000, storage_class: 0, _pad: 0 };
        // SAFETY: p and r are the test's.
        assert_eq!(map(&mut *p, &[r]), 1);
        // SAFETY: p is the test's reservation.
        let base = unsafe { (*p.vp.cast::<VPool>()).base as u64 };
        let mut dst = [0xA5u8; 0x3000];
        // SAFETY: the pool, dst and the addresses are the test's.
        let miss = unsafe { nvn_sparse_copy((&raw const *p).cast(), dst.as_mut_ptr().cast(), base + 0x800, 0x3000) };
        // Two pages are mapped from 0x800 on: 0x1800 bytes of them, the rest is not.
        assert_eq!(miss, 0x1800);
        // SAFETY: mem holds 4 pages this test owns.
        let src = unsafe { std::slice::from_raw_parts(mem, 4 << 12) };
        assert_eq!(&dst[..0x1800], &src[0x800..0x2000]);
        assert!(dst[0x1800..].iter().all(|b| *b == 0));
        // Starting in the middle of a page takes only that page's part of it.
        let mut dst2 = [0u8; 0x100];
        // SAFETY: as above.
        let miss2 = unsafe { nvn_sparse_copy((&raw const *p).cast(), dst2.as_mut_ptr().cast(), base + 0xF00, 0x100) };
        assert_eq!(miss2, 0);
        assert_eq!(&dst2[..], &src[0xF00..0x1000]);
        // An address in no pool: all zeros and the whole length missed.
        let mut dst3 = [0x5Au8; 16];
        // SAFETY: as above.
        assert_eq!(unsafe { nvn_sparse_copy(0x1 as *const c_void, dst3.as_mut_ptr().cast(), u64::MAX - 16, 16) }, 16);
        assert!(dst3.iter().all(|b| *b == 0));
        // SAFETY: p is the test's.
        unsafe { pools::nvnMemoryPoolFinalize(&mut *p) };
        // SAFETY: the mapping was made by this test.
        unsafe { libc::munmap(mem.cast(), 4 << 12) };
    }

    #[test]
    fn the_walk_answers_what_is_mapped_and_what_changed() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (mem, _) = store(4);
        let ph = phys(mem, 0x4000);
        let mut p = virtual_pool(0x20_0000);
        let r = MapReq { phys: &ph, poff: 0, voff: 0, size: 0x2000, storage_class: 0, _pad: 0 };
        // SAFETY: p and r are the test's.
        assert_eq!(map(&mut *p, &[r]), 1);
        // SAFETY: p is the test's reservation.
        let base = unsafe { (*p.vp.cast::<VPool>()).base as u64 };
        let sgen = unsafe { nvn_sparse_gen() };
        // SAFETY: the pool and the addresses are the test's.
        unsafe {
            assert_eq!(nvn_sparse_mapped((&raw const *p).cast(), base, 0x2000), 1);
            assert_eq!(nvn_sparse_mapped((&raw const *p).cast(), base, 0x3000), 0, "one page past the mapping");
            assert_eq!(nvn_sparse_any((&raw const *p).cast(), base + 0x1000, 0x1000), 1);
            assert_eq!(nvn_sparse_any((&raw const *p).cast(), base + 0x2000, 0x1000), 0, "nothing mapped there");
            // A generation older than the mapping: changed.
            assert_eq!(nvn_sparse_since((&raw const *p).cast(), base, 0x2000, sgen - 1, 0), 1);
            assert_eq!(nvn_sparse_since((&raw const *p).cast(), u64::MAX - 0x1000, 0x1000, 0, 0), 1, "an address in no pool");
        }
        // SAFETY: p is the test's.
        unsafe { pools::nvnMemoryPoolFinalize(&mut *p) };
        // SAFETY: the mapping was made by this test.
        unsafe { libc::munmap(mem.cast(), 4 << 12) };
    }

    #[test]
    fn a_lookup_finds_a_pool_by_its_reservation_and_a_stale_pointer_by_its_address() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = virtual_pool(0x20_0000);
        let mut q = virtual_pool(0x40_0000);
        let g = VP.lock();
        // SAFETY: both are live reservations of this test.
        let (bp, bq) = unsafe { ((*p.vp.cast::<VPool>()).base as u64, (*q.vp.cast::<VPool>()).base as u64) };
        assert!(bp < bq, "the table is sorted by base");
        let pp = &raw const *p as usize;
        let owner = |v: *mut VPool| unsafe { (*v).pool as usize };
        // SAFETY: g holds the reservations.
        assert_eq!(pool_at(&g, (&raw const *p).cast(), bp).map(owner), Some(pp));
        // A stale pointer to a pool that is gone: the pool reserved at that address is answered.
        assert_eq!(pool_at(&g, 0x7 as *const c_void, bp).map(owner), Some(pp));
        // An address above every reservation is in none.
        assert!(pool_at(&g, (&raw const *p).cast(), u64::MAX - 1).is_none());
        assert!(pool_at(&g, 0x7 as *const c_void, u64::MAX - 1).is_none());
        // The flag other threads read without the lock: no thread can change the table while this lock
        // is held, so it answers exactly whether there is one.
        assert_eq!(unsafe { nvn_sparse_has() }, c_int::from(!g.is_empty()));
        drop(g);
        // SAFETY: p and q are the test's.
        unsafe {
            pools::nvnMemoryPoolFinalize(&mut *p);
            pools::nvnMemoryPoolFinalize(&mut *q);
        }
    }
}