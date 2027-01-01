//! The pools of guest memory (`vka_mem.c`, "Pools").
//!
//! A pool becomes placed memory when the GPU is first given an address in it, not when the game makes
//! it. Until then it stays anonymous guest memory, committed page by page as the CPU writes it. A pool
//! that is placed is placed whole: its other addresses follow from the one that placed it. Finalizing
//! the pool swaps anonymous memory back in, with the bytes and the protection.
//!
//! Lock order: `POOLS` is never held while `PL` is taken, and never the other way round either. No log
//! line under a lock.

use std::cell::Cell;
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::placed;
use super::swap;
use super::{maps, sys};
use crate::gfx::device::start::{vka_init, vka_ok};
use crate::gfx::vka;
use crate::{vlog, vred};

/// Whether a pool is placed yet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lazy {
    /// Placed, or never placed at all (nothing could take an address in it).
    Placed,
    /// Not placed yet.
    Waiting,
    /// Being placed by another thread.
    Placing,
}

/// One pool of guest memory.
#[derive(Clone)]
pub struct Pool {
    pub mem: u64,
    pub size: u64,
    /// The starts of the segments that hold it.
    pub segs: Vec<u64>,
    pub lazy: Lazy,
    pub id: u64,
}

/// The pools, their bytes not placed, and how many were added and placed (the first few get a line).
pub struct Pools {
    list: Vec<Pool>,
    lazy_bytes: u64,
    next_id: u64,
    nadded: u32,
    nplaced: u32,
}

pub static POOLS: Mutex<Pools> = Mutex::new(Pools { list: Vec::new(), lazy_bytes: 0, next_id: 0, nadded: 0, nplaced: 0 });
/// A placement by [`need`] ended.
pub static PLACED: Condvar = Condvar::new();
/// The pools not placed yet.
pub static NLAZY: AtomicI32 = AtomicI32::new(0);
/// Bumped when a pool not placed yet comes: the per-thread record of ranges with nothing left to place
/// holds while it stands.
pub static LZGEN: AtomicU64 = AtomicU64::new(1);
/// The time in placements, the bytes and the count of them, and the time in give-backs.
pub use super::placed::{GIVE_NS, PLACE_BYTES, PLACE_N, PLACE_NS};

/// The blocks of an address a record stands for.
const NNEG: usize = 64;

/// A range this thread asked for with nothing left to place.
#[derive(Clone, Copy)]
struct Neg {
    gen_: u64,
    a: u64,
    e: u64,
}

thread_local! {
    static NEG: [Cell<Neg>; NNEG] = const { [const { Cell::new(Neg { gen_: 0, a: 0, e: 0 }) }; NNEG] };
}

fn lock() -> MutexGuard<'static, Pools> {
    POOLS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A pool can be placed: it has bytes, the device is up and the driver can place memory.
fn can_place(size: u64) -> bool {
    if size == 0 {
        return false;
    }
    let d = unsafe { vka::v() };
    vka_ok() != 0 && (d.placed != 0 || d.fd_alias != 0)
}

/// The game makes a pool of `[mem, mem + size)`.
pub fn add(mem: u64, size: u64) {
    // idempotent, any thread
    vka_init();
    swap::hooks();
    maps::start();
    let t0 = sys::now_ns();
    let lazy = can_place(size);
    let placed = if lazy { false } else { placed::addr(mem, size).is_some() };
    let mut p = lock();
    p.next_id = p.next_id.wrapping_add(1);
    let id = p.next_id;
    if lazy {
        NLAZY.fetch_add(1, Relaxed);
        p.lazy_bytes += size;
        LZGEN.fetch_add(1, Relaxed);
    }
    let first = p.nadded < 8;
    p.nadded = p.nadded.saturating_add(1);
    p.list.push(Pool { mem, size, segs: Vec::new(), lazy: if lazy { Lazy::Waiting } else { Lazy::Placed }, id });
    drop(p);
    if lazy {
        static ONCE: AtomicUsize = AtomicUsize::new(0);
        if ONCE.swap(1, Relaxed) == 0 {
            vlog!("memory pool {mem:#x}+{size:#x}: placed when the GPU is first given an address in it");
        }
        return;
    }
    let bda = placed::addr(mem, 1).map_or(0, |x| x.2);
    if !placed {
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if size != 0 && SAID.fetch_add(1, Relaxed) < 8 {
            vred!("memory pool {mem:#x}+{size:#x} is not in placed memory: the GPU does not see it");
        }
    } else if first {
        vlog!("memory pool {mem:#x}+{size:#x} placed at device address {bda:#x} ({:.1} ms)", (sys::now_ns().wrapping_sub(t0)) as f64 / 1e6);
    }
}

/// Nothing waits to be placed, or `[addr, addr + len)` is placed already: [`need`] would return at once.
pub fn settled(addr: u64, len: u64) -> bool {
    NLAZY.load(Relaxed) == 0 || placed::addr(addr, len).is_some()
}

/// The GPU is given `[addr, addr + len)` (`why`: by what): every pool not placed yet that overlaps it is
/// placed now, whole. Returns once they are placed, also when another thread is placing one of them.
pub fn need<'a>(addr: u64, len: u64, why: impl Fn() -> &'a str) {
    if NLAZY.load(Relaxed) == 0 {
        return;
    }
    let a = addr;
    let e = a.wrapping_add(if len != 0 { len } else { 1 });
    let e = if e < a { u64::MAX } else { e };
    // placed already: the common case, one lookup, cached per thread
    if placed::addr(a, e - a).is_some() {
        return;
    }
    let slot = ((a >> 16) as usize) & (NNEG - 1);
    // read BEFORE the scan of the list: a pool added since bumped it
    let gen_ = LZGEN.load(Acquire);
    {
        let neg = NEG.with(|n| n[slot].get());
        if neg.gen_ == gen_ && a >= neg.a && e <= neg.e {
            return;
        }
    }
    loop {
        let mut p = lock();
        let mut k = None;
        let mut busy = false;
        for (i, pool) in p.list.iter().enumerate() {
            if pool.lazy == Lazy::Placed {
                continue;
            }
            let end = pool.mem + if pool.size != 0 { pool.size } else { 1 };
            if !(pool.mem < e && a < end) {
                continue;
            }
            if pool.lazy == Lazy::Placing {
                busy = true;
            } else {
                k = Some(i);
                break;
            }
        }
        let Some(k) = k else {
            if busy {
                // another thread is placing one of them: wait and look again
                p = PLACED.wait(p).unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            NEG.with(|n| n[slot].set(Neg { gen_, a, e }));
            return;
        };
        let pe = p.list[k].clone();
        p.list[k].lazy = Lazy::Placing;
        drop(p);
        let mut l = pe.segs.clone();
        let t0 = sys::now_ns();
        let g = placed::lock();
        let (g, res) = placed::place_pool(g, pe.mem, pe.size, &mut l);
        drop(g);
        let mut p = lock();
        // The list may have moved: find the pool by its id (it is there: `del` waits while it is
        // `Placing`). It counts as placed also when that failed: it is asked for once, as the loop
        // would otherwise find it again for ever
        if let Some(pp) = p.list.iter_mut().find(|x| x.id == pe.id) {
            pp.segs = l;
            pp.lazy = Lazy::Placed;
        }
        p.lazy_bytes -= pe.size;
        NLAZY.fetch_sub(1, Relaxed);
        PLACED.notify_all();
        let first = p.nplaced < 8;
        p.nplaced = p.nplaced.saturating_add(1);
        drop(p);
        // the lines, outside the locks
        if !res.placed {
            static SAID: AtomicUsize = AtomicUsize::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vred!("memory pool {:#x}+{:#x} is not in placed memory: the GPU does not see it", pe.mem, pe.size);
            }
        } else if first {
            vlog!(
                "memory pool {:#x}+{:#x} placed when the GPU was given {:#x}+{:#x} ({}; {:.1} ms)",
                pe.mem,
                pe.size,
                a,
                e - a,
                why(),
                (sys::now_ns().wrapping_sub(t0)) as f64 / 1e6
            );
        }
        if res.line {
            placed_line(res.total);
        }
    }
}

/// The game finalizes a pool: its segments are given back.
pub fn del(mem: u64) {
    let e = loop {
        let mut p = lock();
        let mut gone = None;
        let mut waited = false;
        for i in 0..p.list.len() {
            if p.list[i].mem != mem {
                continue;
            }
            if p.list[i].lazy == Lazy::Placing {
                // being placed: its segments are given back below once it is
                p = PLACED.wait(p).unwrap_or_else(PoisonError::into_inner);
                waited = true;
                break;
            }
            gone = Some(p.list.swap_remove(i));
            break;
        }
        if waited {
            continue;
        }
        let Some(e) = gone else { break Pool { mem, size: 0, segs: Vec::new(), lazy: Lazy::Placed, id: 0 } };
        if e.lazy == Lazy::Waiting {
            NLAZY.fetch_sub(1, Relaxed);
            p.lazy_bytes -= e.size;
        }
        break e;
    };
    if e.segs.is_empty() {
        return;
    }
    let t0 = sys::now_ns();
    let mut g = placed::lock();
    let v = placed::uncover(&mut g, &e.segs);
    drop(g);
    placed::unplace_all(v);
    GIVE_NS.fetch_add(sys::now_ns().wrapping_sub(t0), Relaxed);
}

/// The placed total's line, as the C's `placed_line` without the words about parts.
pub fn placed_line(tot: u64) {
    let p = lock();
    let n = p.list.len() as i64;
    let nl = NLAZY.load(Relaxed) as i64;
    let lb = p.lazy_bytes;
    drop(p);
    vlog!(
        "{:.2} GiB of memory pools is placed Vulkan memory ({} pools whole; {} pools, {:.2} GiB not placed: no GPU address taken in them yet)",
        tot as f64 / 1073741824.0,
        n - nl,
        nl,
        lb as f64 / 1073741824.0
    );
}

/// Pools not placed yet over the range: their storage leaves the guest too.
pub fn release_note(lo: u64, hi: u64) {
    let over: Vec<(u64, u64)> = {
        let p = lock();
        p.list
            .iter()
            .filter(|x| x.lazy != Lazy::Placed && x.mem < hi && lo < x.mem + x.size)
            .map(|x| (x.mem, x.size))
            .collect()
    };
    static SAID: AtomicUsize = AtomicUsize::new(0);
    for (mem, size) in over {
        if SAID.fetch_add(1, Relaxed) < 8 {
            vred!(
                "guest memory {lo:#x}+{:#x} is given back under live pool memory {mem:#x}+{size:#x} (not placed): its textures read zeros there",
                hi - lo
            );
        }
    }
}

/// Every pool, at most the slices filled. The count of ALL of them.
pub fn list(lo: &mut [u64], size: &mut [u64]) -> usize {
    let p = lock();
    let n = p.list.len();
    for (i, pool) in p.list.iter().enumerate().take(n.min(lo.len()).min(size.len())) {
        lo[i] = pool.mem;
        size[i] = pool.size;
    }
    n
}
