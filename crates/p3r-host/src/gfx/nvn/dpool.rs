//! The descriptor pools.
//!
//! One ID space per pool: in NVN a texture or sampler ID indexes the pool the command buffer has bound,
//! and two pools may use the same IDs. The replay keeps one table for each kind, so every pool gets a
//! base in it in creation order and a registration goes to base + ID.
//!
//! The ranges: a small pool (at most [`SMALL`] entries) gets a range for its IDs past the reserved ones
//! only, so a pool of 272 entries takes 16 host entries and not 512; registrations into the reserved IDs
//! are skipped. A large pool always gets a range at the table's end. When every slot or the table is
//! taken, the least recently used small pool gives its slot up to a new one; a large pool is never given
//! up and never takes a range given up.
//!
//! [`Tab`] and its operations are the C's header, free of locks and of NVN; the tables and the NVN
//! functions below them are the part that takes the lock.

/// `NVN_NDPOOL`: the slots of one table.
pub const NDPOOL: usize = 1024;
/// `NVN_DPOOL_TEX_IDS`: the IDs the host's texture registry holds.
pub const TEX_IDS: i32 = 16 << 20;
/// `NVN_DPOOL_RESERVED`: the IDs an application never registers into.
pub const RESERVED: i32 = 256;
/// `NVN_DPOOL_SMALL`: a pool of this many entries or fewer is small.
pub const SMALL: i32 = 512;
/// `NVN_DPOOL_GRAIN`: a small pool's range is rounded up to this.
pub const GRAIN: i32 = 16;

/// `nvn_dpool_ent`. `store`: where the pool's descriptors live, 0 when not known; two pool objects
/// initialized over the same memory see the same descriptors and so share one range.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ent {
    pub pool: usize,
    pub base: i32,
    pub lo: i32,
    pub cap: i32,
    pub small: bool,
    pub store: usize,
    pub used: u32,
}

impl Ent {
    const EMPTY: Ent = Ent { pool: 0, base: 0, lo: 0, cap: 0, small: false, store: 0, used: 0 };
}

/// `nvn_dpool_tab`. `next`: where a new range starts; `hint`: the slot of the last pool touched.
#[derive(Clone, Copy)]
pub struct Tab {
    pub e: [Ent; NDPOOL],
    pub n: i32,
    pub next: i32,
    pub limit: i32,
    pub hint: i32,
    pub clock: u32,
    pub evicted: u32,
}

impl Tab {
    /// A table with a limit on the IDs a small pool may take.
    pub const fn new(limit: i32) -> Tab {
        Tab { e: [Ent::EMPTY; NDPOOL], n: 0, next: 0, limit, hint: -1, clock: 0, evicted: 0 }
    }

    /// `nvn_dpool_range_live`: another live object uses the range starting at `lo`.
    fn range_live(&self, skip: i32, lo: i32) -> bool {
        (0..self.n as usize).any(|i| (i as i32) != skip && self.e[i].pool != 0 && self.e[i].lo == lo)
    }

    /// `nvn_dpool_grow`: a new range of `size` host entries at the table's end; -1 past the limit, which
    /// holds only for a small pool.
    fn grow(&mut self, size: i32, small: bool) -> i32 {
        if small && self.limit != 0 && self.next.wrapping_add(size) > self.limit {
            return -1;
        }
        let lo = self.next;
        self.next = self.next.wrapping_add(size);
        lo
    }

    /// `nvn_dpool_lru_small`: the least recently used live small pool that can give its slot up. With
    /// `need` above 0, one whose range holds `need` entries and no other live object shares; with 0, any.
    /// A pool whose range another live object shares is passed over, a few tries.
    fn lru_small(&self, need: i32) -> i32 {
        let mut skip = [-1i32; 8];
        let mut ns = 0;
        loop {
            let mut v = -1;
            for i in 0..self.n as usize {
                let e = &self.e[i];
                if e.pool == 0
                    || !e.small
                    || (need != 0 && e.cap < need)
                    || (v >= 0 && (e.used.wrapping_sub(self.e[v as usize].used) as i32) >= 0)
                {
                    continue;
                }
                if !skip[..ns].contains(&(i as i32)) {
                    v = i as i32;
                }
            }
            if v < 0 {
                return -1;
            }
            // With need 0 a range of no entries at all is free to give up; with need above 0 it must hold one.
            if (need != 0 || self.e[v as usize].cap != 0) && self.range_live(v, self.e[v as usize].lo) {
                if ns == 8 {
                    return -1;
                }
                skip[ns] = v;
                ns += 1;
                continue;
            }
            return v;
        }
    }

    /// `nvn_dpool_add2`: the pool's base. Its own if it has one; the base of a pool over the same
    /// storage; else the smallest finalized range that holds it, else a new range at the table's end,
    /// else (a small pool only) the least recently used small pool's slot. -1: no slot at all.
    pub fn add2(&mut self, pool: usize, n: i32, store: usize) -> i32 {
        // The first pool keeps base 0 and its whole range.
        let mut small = self.n > 0 && n > RESERVED && n <= SMALL;
        let mut need = if small { (n - RESERVED + GRAIN - 1) & !(GRAIN - 1) } else { (n + 255) & !255 };
        let mut fit = -1;
        let mut lo = 0;
        self.clock = self.clock.wrapping_add(1);
        for i in 0..self.n as usize {
            if self.e[i].pool == pool {
                self.e[i].used = self.clock;
                self.hint = i as i32;
                return self.e[i].base;
            }
        }
        if store != 0 {
            let mut own = -1;
            for i in 0..self.n as usize {
                let e = &self.e[i];
                if e.store == store && e.cap >= need && e.small == small && (own < 0 || e.cap > self.e[own as usize].cap) {
                    own = i as i32;
                }
            }
            if own >= 0 {
                if self.e[own as usize].pool == 0 {
                    // The storage's own range, finalized: this object takes it back.
                    self.e[own as usize].pool = pool;
                    self.e[own as usize].used = self.clock;
                    return self.e[own as usize].base;
                }
                let mut slot = -1;
                for i in 0..self.n as usize {
                    if self.e[i].pool == 0 && self.e[i].cap == 0 {
                        slot = i as i32;
                        break;
                    }
                }
                if slot < 0 && self.n < NDPOOL as i32 {
                    slot = self.n;
                    self.n += 1;
                }
                // No slot: the newest alias of this storage gives its slot.
                for i in (0..self.n).rev() {
                    if slot >= 0 {
                        break;
                    }
                    if self.e[i as usize].store == store && self.e[i as usize].cap == 0 {
                        slot = i as i32;
                    }
                }
                if slot >= 0 {
                    let o = self.e[own as usize];
                    self.e[slot as usize] = Ent { pool, base: o.base, lo: o.lo, cap: 0, small, store, used: self.clock };
                    return o.base;
                }
            }
        }
        for i in 0..self.n as usize {
            let e = &self.e[i];
            if e.pool == 0 && e.cap >= need && !self.range_live(i as i32, e.lo) && (fit < 0 || e.cap < self.e[fit as usize].cap) {
                fit = i as i32;
            }
        }
        if fit >= 0 {
            lo = self.e[fit as usize].lo;
            need = self.e[fit as usize].cap;
        } else if self.n < NDPOOL as i32 {
            let g = self.grow(need, small);
            if g >= 0 {
                lo = g;
                fit = self.n;
                self.n += 1;
            }
            if fit < 0 {
                if !small {
                    // A large pool with every slot taken: it shares the first pool's numbering.
                    return -1;
                }
                if !self.evict_small(&mut lo, &mut need, &mut fit) {
                    return -1;
                }
            }
        } else if small {
            if !self.evict_small(&mut lo, &mut need, &mut fit) {
                return -1;
            }
        } else {
            return -1;
        }
        if small && lo < RESERVED {
            // The first pool's range (from 0): a small pool there would number its IDs below 0.
            if need >= n {
                small = false;
            } else {
                match self.grow(need, small) {
                    g if g >= 0 => lo = g,
                    _ => return -1,
                }
            }
        }
        self.e[fit as usize] = Ent { pool, base: if small { lo - RESERVED } else { lo }, lo, cap: need, small, store, used: self.clock };
        self.hint = fit;
        self.e[fit as usize].base
    }

    /// The small pool's last resort: the least recently used small pool gives its slot up. False when
    /// there is none.
    fn evict_small(&mut self, lo: &mut i32, need: &mut i32, fit: &mut i32) -> bool {
        let mut v = if self.n == NDPOOL as i32 { self.lru_small(0) } else { -1 };
        if v >= 0 && self.e[v as usize].cap >= *need && !self.range_live(v, self.e[v as usize].lo) {
            *lo = self.e[v as usize].lo;
            *need = self.e[v as usize].cap;
        } else {
            // Its own range is too small, or shared by its other object: a new one, or the least recently
            // used small pool whose range holds the new one.
            let g = if v < 0 { -1 } else { self.grow(*need, true) };
            if v < 0 || g < 0 {
                v = self.lru_small(*need);
                if v < 0 {
                    return false;
                }
                *lo = self.e[v as usize].lo;
                *need = self.e[v as usize].cap;
            } else {
                *lo = g;
            }
        }
        *fit = v;
        self.evicted = self.evicted.wrapping_add(1);
        true
    }

    /// `nvn_dpool_slot`: the pool's slot, -1 when it has none.
    fn slot(&self, pool: usize) -> i32 {
        if self.hint >= 0 && (self.hint as usize) < self.n as usize && self.e[self.hint as usize].pool == pool {
            return self.hint;
        }
        (0..self.n as usize).find(|&i| self.e[i].pool == pool).map_or(-1, |i| i as i32)
    }

    /// `nvn_dpool_find`: its base; 0 when it has none.
    pub fn find(&self, pool: usize) -> i32 {
        let i = self.slot(pool);
        if i < 0 {
            0
        } else {
            self.e[i as usize].base
        }
    }

    /// `nvn_dpool_touch`: `find` for a use of the pool, marking it recently used; -1 when it has no
    /// slot. `small`: whether its IDs below [`RESERVED`] have no range.
    fn touch(&mut self, pool: usize, small: &mut bool) -> i32 {
        let i = self.slot(pool);
        if i < 0 {
            return -1;
        }
        self.clock = self.clock.wrapping_add(1);
        self.e[i as usize].used = self.clock;
        self.hint = i;
        *small = self.e[i as usize].small;
        self.e[i as usize].base
    }

    /// `nvn_dpool_id`: the host ID of a pool's ID for a registration or a bind, -1 to skip it.
    /// `why`: 0 placed; 1 a reserved ID of a small pool; 2 the pool was given up for a newer one;
    /// 3 a pool never placed, numbered from 0.
    pub fn id(&mut self, pool: usize, id: i32, why: &mut i32, small: &mut bool) -> i32 {
        let mut sm = false;
        let b = self.touch(pool, &mut sm);
        *small = sm;
        if b < 0 {
            *why = if self.evicted != 0 { 2 } else { 3 };
            return if self.evicted != 0 { -1 } else { id };
        }
        if sm && id < RESERVED {
            *why = 1;
            return -1;
        }
        *why = 0;
        b.wrapping_add(id)
    }

    /// `nvn_dpool_live`: how many pools hold a slot.
    pub fn live(&self) -> i32 {
        (0..self.n as usize).filter(|&i| self.e[i].pool != 0).count() as i32
    }

    /// `nvn_dpool_release`: the pool's range is free for a later pool; the table does not shrink.
    pub fn release(&mut self, pool: usize) {
        let i = self.slot(pool);
        if i >= 0 {
            self.e[i as usize].pool = 0;
        }
    }
}

// ---- the two tables and the NVN functions over them ----

use super::obj::{DPool, Pool, Samp, SampBuilder, Tex, View};
use super::sys;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// The texture and sampler tables, under one lock as the C's one mutex is.
struct Tables {
    tex: Tab,
    samp: Tab,
}

static TABLES: Mutex<Tables> = Mutex::new(Tables { tex: Tab::new(TEX_IDS), samp: Tab::new(4096 * 4) });

fn lock() -> std::sync::MutexGuard<'static, Tables> {
    TABLES.lock().unwrap_or_else(|e| e.into_inner())
}

/// `pow10_hit`: said at 1, 10, 100, ... times, so a line per call does not bury the log.
fn pow10_hit(k: u32) -> bool {
    let mut p = 1u32;
    while p < k && p < 1_000_000_000 / 10 {
        p *= 10;
    }
    k == p
}

static FULL_SAID: AtomicU32 = AtomicU32::new(0);
static EV_SAID: AtomicU32 = AtomicU32::new(0);
static LOST_SAID: AtomicU32 = AtomicU32::new(0);
static RES_SAID: AtomicU32 = AtomicU32::new(0);

/// `dpool_store`: where the pool's descriptors live.
fn store_of(p: *const Pool, off: i64) -> usize {
    if p.is_null() {
        return 0;
    }
    // SAFETY: p is the memory pool the game gave.
    let o = unsafe { &*p };
    if o.mem.is_null() {
        0
    } else {
        o.mem.wrapping_add(off as usize) as usize
    }
}

/// `dpool_add`: the pool's base, assigned at its first Initialize.
fn dpool_add(tex: bool, pool: usize, n: i32, store: usize) -> i32 {
    let kind = if tex { "texture" } else { "sampler" };
    let (b, had, slots, live, next, limit, ev0, ev) = {
        let mut t = lock();
        let tab = if tex { &mut t.tex } else { &mut t.samp };
        let ev0 = tab.evicted;
        let had = tab.n;
        let b = tab.add2(pool, n, store);
        let live = tab.live();
        let next = tab.next;
        let slots = tab.n;
        let limit = tab.limit;
        (b, had, slots, live, next, limit, ev0, tab.evicted)
    };
    if b < 0 {
        let k = FULL_SAID.fetch_add(1, Relaxed) + 1;
        if pow10_hit(k) {
            crate::log!("[RED] {kind} pools: no slot left ({live} live, table {next} of {limit}, {k} times so far): later ones share the first pool's numbering");
        }
        return 0;
    }
    if slots > had && had != 0 && slots <= 64 {
        crate::log!("[nvn] pool #{slots} ({kind}, {n} entries): numbered from {b} in the host table, separate from the earlier pools");
    }
    if slots > had && (slots == 128 || slots == 256 || slots == 512 || slots == NDPOOL as i32) {
        crate::log!("[nvn] {kind} pools: {slots} slots, {live} live, table {next} of {limit}");
    }
    if ev > ev0 && pow10_hit(EV_SAID.fetch_add(1, Relaxed) + 1) {
        crate::log!("[nvn] {kind} pools: {ev} older ones given up for newer ones ({live} live, {slots} slots, table {next} of {limit}: the game makes new pools without finalizing the old)");
    }
    b
}

/// `dpool_lookup`: the host ID of a pool's ID, -1 to skip it.
fn dpool_lookup(tex: bool, pool: usize, id: i32, small: &mut bool) -> i32 {
    let (h, why, ev) = {
        let mut t = lock();
        let tab = if tex { &mut t.tex } else { &mut t.samp };
        let mut why = 0;
        let h = tab.id(pool, id, &mut why, small);
        (h, why, tab.evicted)
    };
    let kind = if tex { "texture" } else { "sampler" };
    if why == 2 && pow10_hit(LOST_SAID.fetch_add(1, Relaxed) + 1) {
        crate::log!(
            "[RED] a {kind} pool given up for a newer one is used again ({} times so far, {ev} given up): its registrations are skipped, binds read the first pool's numbering",
            LOST_SAID.load(Relaxed)
        );
    }
    if why == 1 && pow10_hit(RES_SAID.fetch_add(1, Relaxed) + 1) {
        crate::log!(
            "[RED] the game uses reserved {kind} ID {id} of a small pool ({} times so far): skipped",
            RES_SAID.load(Relaxed)
        );
    }
    h
}

/// `dpool_base_first`: what a bound pool's IDs are added to, and its lowest ID with host entries.
fn dpool_base_first(tex: bool, pool: usize, first: *mut c_int) -> i32 {
    let mut small = false;
    let h = dpool_lookup(tex, pool, RESERVED, &mut small);
    if !first.is_null() {
        // SAFETY: the caller's out pointer.
        unsafe { *first = if h >= 0 && small { RESERVED } else { 0 } };
    }
    if h < 0 {
        0
    } else {
        h.wrapping_sub(RESERVED)
    }
}

/// `nvn_dpool_base_first`: the base and the first ID with host entries of a bound pool, read together.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_dpool_base_first(pool: *const c_void, tex: c_int, first: *mut c_int) -> c_int {
    dpool_base_first(tex != 0, pool as usize, first)
}

/// `dpool_release`.
fn dpool_release(tex: bool, pool: usize) {
    let mut t = lock();
    if tex {
        t.tex.release(pool);
    } else {
        t.samp.release(pool);
    }
}

// ---- the texture and sampler pools ----

/// `nvnTexturePoolInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolInitialize(tp: *mut DPool, p: *const Pool, off: i64, n: c_int) -> c_uint {
    // SAFETY: tp is the pool object the game gave, p the memory pool it is made over.
    unsafe { *tp = DPool { pool: p, off, n } };
    dpool_add(true, tp as usize, n, store_of(p, off));
    let next = lock().tex.next; // (the lock is not held over the call)
    sys::set_tex_pool_n(next);
    1
}

/// `nvnTexturePoolFinalize`: its range is free for a later pool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolFinalize(tp: *mut DPool) {
    dpool_release(true, tp as usize);
}

/// `nvnTexturePoolRegisterTexture`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolRegisterTexture(tp: *const DPool, id: c_int, t: *const Tex, v: *const View) {
    let mut small = false;
    let h = dpool_lookup(true, tp as usize, id, &mut small);
    if h >= 0 {
        sys::reg_tex(h, t, v);
    }
}

/// `nvnTexturePoolRegisterImage`: image descriptors live in the same pool index space as texture ones.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolRegisterImage(tp: *const DPool, id: c_int, t: *const Tex, v: *const View) {
    let mut small = false;
    let h = dpool_lookup(true, tp as usize, id, &mut small);
    if h >= 0 {
        sys::reg_image(h, t, v);
    }
}

/// `nvnSamplerPoolInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolInitialize(sp: *mut DPool, p: *const Pool, off: i64, n: c_int) -> c_uint {
    // SAFETY: sp is the pool object the game gave, p the memory pool it is made over.
    unsafe { *sp = DPool { pool: p, off, n } };
    dpool_add(false, sp as usize, n, store_of(p, off));
    1
}

/// `nvnSamplerPoolFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolFinalize(sp: *mut DPool) {
    dpool_release(false, sp as usize);
}

/// `nvnSamplerPoolRegisterSampler`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolRegisterSampler(sp: *const DPool, id: c_int, s: *const Samp) {
    let mut small = false;
    let h = dpool_lookup(false, sp as usize, id, &mut small);
    if h >= 0 {
        // SAFETY: s is the sampler object the game gave.
        sys::reg_samp(h, unsafe { &(*s).p });
    }
}

/// `nvnSamplerPoolRegisterSamplerBuilder`: a sampler straight from a builder, without an object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolRegisterSamplerBuilder(sp: *const DPool, id: c_int, b: *const SampBuilder) {
    let mut small = false;
    let h = dpool_lookup(false, sp as usize, id, &mut small);
    if h >= 0 {
        // SAFETY: b is the builder the game filled.
        sys::reg_samp(h, unsafe { &(*b).p });
    }
}

/// `nvnTexturePoolGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolGetMemoryPool(tp: *const DPool) -> *const Pool {
    // SAFETY: tp is the pool object the game gave.
    unsafe { (*tp).pool }
}

/// `nvnTexturePoolGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolGetMemoryOffset(tp: *const DPool) -> i64 {
    // SAFETY: tp is the pool object the game gave.
    unsafe { (*tp).off }
}

/// `nvnTexturePoolGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolGetSize(tp: *const DPool) -> c_int {
    // SAFETY: tp is the pool object the game gave.
    unsafe { (*tp).n }
}

/// `nvnTexturePoolSetDebugLabel`: only for NVN debugging tools.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTexturePoolSetDebugLabel(_tp: *mut DPool, _s: *const c_char) {}

/// `nvnSamplerPoolGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolGetMemoryPool(sp: *const DPool) -> *const Pool {
    // SAFETY: sp is the pool object the game gave.
    unsafe { (*sp).pool }
}

/// `nvnSamplerPoolGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolGetMemoryOffset(sp: *const DPool) -> i64 {
    // SAFETY: sp is the pool object the game gave.
    unsafe { (*sp).off }
}

/// `nvnSamplerPoolGetSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolGetSize(sp: *const DPool) -> c_int {
    // SAFETY: sp is the pool object the game gave.
    unsafe { (*sp).n }
}

/// `nvnSamplerPoolSetDebugLabel`: only for NVN debugging tools.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnSamplerPoolSetDebugLabel(_sp: *mut DPool, _s: *const c_char) {}

#[cfg(test)]
mod tests {
    use super::*;
    use super::sys::SERIAL;

    #[test]
    fn the_first_pool_keeps_base_zero() {
        let mut t = Tab::new(TEX_IDS);
        assert_eq!(t.add2(1, 512, 0), 0);
        assert_eq!(t.e[0].lo, 0);
        assert_eq!(t.e[0].cap, 512);
        assert!(!t.e[0].small, "the first pool is never small");
    }

    #[test]
    fn a_small_pool_takes_only_its_own_ids() {
        let mut t = Tab::new(TEX_IDS);
        t.add2(1, 512, 0);
        let b = t.add2(2, 272, 0);
        assert_eq!(b, 512 - RESERVED, "a 272-entry pool numbers from 256");
        assert_eq!(t.e[1].cap, 16, "16 host entries, not 512");
        assert!(t.e[1].small);
        let mut why = 0;
        let mut small = false;
        assert_eq!(t.id(2, 100, &mut why, &mut small), -1);
        assert_eq!(why, 1);
        assert!(small);
        assert_eq!(t.id(2, 300, &mut why, &mut small), b + 300);
        assert_eq!(why, 0);
    }

    #[test]
    fn a_large_pool_takes_a_range_at_the_tables_end() {
        let mut t = Tab::new(TEX_IDS);
        assert_eq!(t.add2(1, 4096, 0), 0);
        // A large pool's range is rounded up to 256, so the first ended at 4096.
        assert_eq!(t.add2(2, 1048576, 0), 4096, "the second large pool starts where the first ended");
        assert!(!t.e[1].small);
        assert_eq!(t.next, 4096 + 1048576);
    }

    #[test]
    fn a_full_table_gives_a_slot_up_to_a_new_small_pool() {
        // A table limited to 1024 IDs: the first pool of 512, then 32 small pools of 16 entries each fill
        // it to the limit, and the 33rd must take the least recently used small pool's slot.
        let mut t = Tab::new(1024);
        t.add2(1, 512, 0);
        for i in 2..=34 {
            assert!(t.add2(i, 272, 0) >= 0, "pool {i} got no slot");
        }
        assert!(t.evicted > 0, "some pool gave its slot up");
        // A pool given up its slot registers nothing more: its IDs would be the first pool's.
        let mut why = 0;
        let mut small = false;
        assert_eq!(t.id(2, 300, &mut why, &mut small), -1);
        assert_eq!(why, 2);
    }

    #[test]
    fn a_pool_initialized_twice_keeps_its_base() {
        let mut t = Tab::new(TEX_IDS);
        let b = t.add2(7, 272, 0);
        assert_eq!(t.add2(7, 272, 0), b, "the same object over the same memory keeps its numbering");
        assert_eq!(t.n, 1, "one pool, not two");
    }

    #[test]
    fn two_pools_over_one_storage_share_a_range() {
        let mut t = Tab::new(TEX_IDS);
        let store = 0xdead_beef;
        // Both over the same memory and both not small: the alias takes the first pool's numbering.
        let b = t.add2(1, 256, store);
        assert_eq!(t.add2(2, 256, store), b, "an alias of the same memory sees the same descriptors");
        assert_eq!(t.e[1].cap, 0, "the alias has no range of its own");
    }

    #[test]
    fn a_released_range_is_taken_back_by_a_later_pool() {
        let mut t = Tab::new(TEX_IDS);
        let b = t.add2(1, 512, 0);
        t.release(1);
        assert_eq!(t.live(), 0);
        assert_eq!(t.add2(2, 512, 0), b, "the finalized range holds the new pool's registrations");
    }

    #[test]
    fn a_pool_with_no_slot_is_numbered_from_zero() {
        let mut t = Tab::new(TEX_IDS);
        let mut why = 0;
        let mut small = false;
        assert_eq!(t.id(99, 5, &mut why, &mut small), 5);
        assert_eq!(why, 3, "never placed: the first pool's numbering");
    }

    /// A memory pool the test owns, so that `dpool_store` may read it.
    fn mem_pool() -> *const Pool {
        Box::into_raw(Box::new(Pool { magic: 0, flags: 0, mem: std::ptr::null_mut(), size: 0, vp: std::ptr::null_mut(), vmode: 0 }))
    }

    /// One run over both tables, in a fixed order: the bases are absolute, so the tables must start empty.
    #[test]
    fn the_bases_and_the_registrations_of_the_two_tables() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let p = mem_pool();
        // SAFETY: a texture object the test owns.
        let t = unsafe { std::mem::zeroed::<Tex>() };
        let mut tp = DPool { pool: p, off: 0, n: 512 };
        let mut sp = DPool { pool: p, off: 0, n: 512 };
        let mut first = -1;
        // SAFETY: tp, sp and p are the test's.
        unsafe {
            assert_eq!(nvnTexturePoolInitialize(&mut tp, p, 0, 512), 1);
            assert_eq!(nvnSamplerPoolInitialize(&mut sp, p, 0, 512), 1);
            // The first pool of each kind keeps base 0, as before the small pools.
            // The key is the descriptor pool object, as in dpool_add.
            assert_eq!(nvn_dpool_base_first(std::ptr::addr_of!(tp).cast(), 1, &mut first), 0);
            assert_eq!(first, 0);
            assert_eq!(nvn_dpool_base_first(std::ptr::addr_of!(sp).cast(), 0, &mut first), 0);
            assert_eq!(first, 0);
            assert_eq!(nvnTexturePoolGetSize(&tp), 512);
            assert_eq!(nvnSamplerPoolGetSize(&sp), 512);
            assert_eq!(nvnTexturePoolGetMemoryOffset(&tp), 0);
            assert_eq!(nvnTexturePoolGetMemoryPool(&tp), p);
            // A registration goes to the pool's base plus its ID.
            nvnTexturePoolRegisterTexture(&tp, 300, &t, std::ptr::null());
            assert!(sys::calls().contains(&sys::Call::RegTex(300)), "{:?}", sys::calls());
            // The first pool is never small, so its reserved IDs are registered like any other.
            sys::clear();
            nvnTexturePoolRegisterTexture(&tp, 10, &t, std::ptr::null());
            assert!(sys::calls().contains(&sys::Call::RegTex(10)), "{:?}", sys::calls());
        }
        // A second texture pool of 272 entries is small: it numbers from 256 and skips its reserved IDs.
        let mut sp2 = DPool { pool: p, off: 0x1000, n: 272 };
        sys::clear();
        // SAFETY: sp2 and t are the test's.
        unsafe {
            nvnTexturePoolInitialize(&mut sp2, p, 0x1000, 272);
            assert_eq!(nvn_dpool_base_first(std::ptr::addr_of!(sp2).cast(), 1, &mut first), 512 - RESERVED);
            assert_eq!(first, RESERVED, "a small pool's lowest ID with host entries is 256");
            nvnTexturePoolRegisterTexture(&sp2, 300, &t, std::ptr::null());
            assert!(sys::calls().contains(&sys::Call::RegTex(512 - RESERVED + 300)), "{:?}", sys::calls());
            sys::clear();
            nvnTexturePoolRegisterTexture(&sp2, 10, &t, std::ptr::null());
            assert!(sys::calls().is_empty(), "a reserved ID of a small pool is skipped");
        }
        // SAFETY: p was boxed by mem_pool.
        unsafe { drop(Box::from_raw(p as *mut Pool)) };
    }
}