//! The shader-code pools.
//!
//! A pool with `NVN_MEMORY_POOL_FLAGS_SHADER_CODE` holds the game's shader programs. The replay never
//! reads them on the GPU: the host hashes the code on the CPU and draws with its own SPIR-V. Such a pool
//! still became placed memory as soon as a command named an address in it, so the table of live ones
//! says which ranges to place, and whether a program's code can be read as guest memory.
//!
//! The table is sorted by its low address and read without a lock: a sequence count is read before and
//! after, and a table that changed meanwhile is read again. Writers are Initialize and Finalize, under
//! their own mutex, which bumps the count twice around the change.

use super::obj::Pool;
use super::sys;
use std::ffi::c_int;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};

/// `SHP_MAX`: past it a pool is placed as before and said once.
const MAX: usize = 1024;

/// The low ends of the live pools, sorted.
static LO: [AtomicU64; MAX] = [const { AtomicU64::new(0) }; MAX];
/// The high ends, `lo + size`.
static HI: [AtomicU64; MAX] = [const { AtomicU64::new(0) }; MAX];
/// The pools in the table, by address; only under [`MU`].
static mut POOL: [usize; MAX] = [0; MAX];
/// How many are live.
static N: AtomicI32 = AtomicI32::new(0);
/// The sequence count: odd while a writer is between its two bumps.
static SEQ: AtomicU32 = AtomicU32::new(0);
static MU: Mutex<()> = Mutex::new(());

/// The first entry whose low end is at or above `a`.
fn lower(a: u64, n: usize) -> usize {
    let (mut l, mut h) = (0, n);
    while l < h {
        let m = (l + h) / 2;
        if LO[m].load(Relaxed) < a {
            l = m + 1;
        } else {
            h = m;
        }
    }
    l
}

/// A writer starts: the count goes odd, then a release fence, so a reader that sees the odd count sees
/// nothing half written.
fn wbegin() {
    let s = SEQ.load(Relaxed);
    SEQ.store(s.wrapping_add(1), Relaxed);
    std::sync::atomic::fence(Release);
}

/// A writer ends: the count goes even again with a release, so the new table is visible with it.
fn wend() {
    let s = SEQ.load(Relaxed);
    SEQ.store(s.wrapping_add(1), Release);
}

/// Drops entry `i`, moving everything after it down. The caller holds [`MU`], inside [`wbegin`] / [`wend`].
fn remove(i: usize) {
    let n = N.load(Relaxed) as usize;
    for k in i..n - 1 {
        LO[k].store(LO[k + 1].load(Relaxed), Relaxed);
        HI[k].store(HI[k + 1].load(Relaxed), Relaxed);
        // SAFETY: i and k are indices into POOL, which has MAX entries and n <= MAX of them live.
        unsafe { POOL[k] = POOL[k + 1] };
    }
    N.store(n as i32 - 1, Relaxed);
}

/// `nvnMemoryPoolInitialize`: a pool with storage and the shader-code flag.
pub fn add(o: *const Pool) {
    let g = MU.lock().unwrap_or_else(|e| e.into_inner());
    wbegin();
    let mut n = N.load(Relaxed) as usize;
    let p = o as usize;
    for i in 0..n {
        // SAFETY: POOL holds n live entries.
        if unsafe { POOL[i] } == p {
            remove(i);
            n -= 1;
            break;
        }
    }
    if n == MAX {
        wend();
        drop(g);
        once(&OVER, || {
            // SAFETY: o is a pool the game initialized.
            let o = unsafe { &*o };
            crate::log!(
                "[RED] [nvn] shader-code pools: more than {MAX} live: pool {p:p}+{} and later ones are placed as before (not in the table)",
                hx(o.size),
                p = o.mem,
            );
        });
        return;
    }
    // SAFETY: o is a pool the game initialized.
    let (mem, size) = unsafe { ((&*o).mem, (&*o).size) };
    let lo = mem as u64;
    let i = lower(lo, n);
    // The pools in the table do not overlap: one over a pool in it stays out and is placed as before.
    if (i > 0 && HI[i - 1].load(Relaxed) > lo) || (i < n && LO[i].load(Relaxed) < lo.wrapping_add(size)) {
        wend();
        drop(g);
        once(&TOLD, || {
            // SAFETY: o is a pool the game initialized.
            let o = unsafe { &*o };
            crate::log!(
                "[nvn] shader-code pools: pool {p:p}+{} overlaps one in the table: it and later such pools are placed as before (not in the table)",
                hx(o.size),
                p = o.mem,
            );
        });
        return;
    }
    // C's `for (int k = n; k > i; k--)`: every entry from i on moves up one.
    for k in (i + 1..=n).rev() {
        LO[k].store(LO[k - 1].load(Relaxed), Relaxed);
        HI[k].store(HI[k - 1].load(Relaxed), Relaxed);
        // SAFETY: k and k - 1 are indices into POOL, which has MAX entries and n < MAX of them live.
        unsafe { POOL[k] = POOL[k - 1] };
    }
    LO[i].store(lo, Relaxed);
    HI[i].store(lo.wrapping_add(size), Relaxed);
    // SAFETY: i < n <= MAX.
    unsafe { POOL[i] = p };
    N.store(n as i32 + 1, Relaxed);
    wend();
}

/// `nvnMemoryPoolFinalize`.
pub fn del(o: *const Pool) {
    if N.load(Relaxed) == 0 {
        return;
    }
    let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
    let n = N.load(Relaxed) as usize;
    let p = o as usize;
    for i in 0..n {
        // SAFETY: POOL holds n live entries.
        if unsafe { POOL[i] } == p {
            wbegin();
            remove(i);
            wend();
            break;
        }
    }
}

/// The shader-code pool over `[a, a + n)` (n 0: one byte), its range: one when there is one. Without a
/// lock: the sequence count says whether a writer changed the table meanwhile.
pub fn find(a: u64, n: u64) -> Option<(u64, u64)> {
    let e = a.wrapping_add(if n == 0 { 1 } else { n });
    let e = if e < a { u64::MAX } else { e };
    loop {
        let s = SEQ.load(Acquire);
        if s & 1 != 0 {
            // SAFETY: a plain yield.
            unsafe { libc::sched_yield() };
            continue;
        }
        let c = N.load(Relaxed) as usize;
        // The last pool starting before e; the pools do not overlap.
        let hit = match lower(e, c).checked_sub(1) {
            Some(i) => {
                let (l, h) = (LO[i].load(Relaxed), HI[i].load(Relaxed));
                (h > a).then_some((l, h))
            }
            None => None,
        };
        std::sync::atomic::fence(Acquire);
        if SEQ.load(Relaxed) == s {
            return hit;
        }
    }
}

/// `nvn_shader_code_readable`: whether `[a, a + n)` lies in one live shader-code pool. The host reads
/// program code there on the CPU. Only Rust calls it, so it is not exported by name.
pub unsafe extern "C" fn nvn_shader_code_readable(a: u64, n: u64) -> c_int {
    if n == 0 || N.load(Relaxed) == 0 {
        return 0;
    }
    let Some((lo, hi)) = find(a, n) else { return 0 };
    if a < lo || a.wrapping_add(n) > hi {
        return 0;
    }
    c_int::from(sys::guest_unmapped(a, n) == 0)
}

/// The kinds of use, as the C numbers them. Only the two program-address kinds differ from the rest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Addr,
    BufObj,
    Tex,
    Map,
    VBuf,
    IBuf,
    Ubo,
    Ssbo,
    Ind,
    Copy,
    Update,
    Clear,
    Report,
    Xfb,
    Cond,
}

impl Kind {
    /// Whether the use hands the GPU data in the pool, and so places its range.
    fn data(self) -> bool {
        !matches!(self, Kind::Addr | Kind::BufObj)
    }
}

/// A use of a shader-code pool at `[a, a + n)` (n 0: the size is not known here, to the pool's end):
/// the range to place and whether it is a data use. None when `a` is in no pool of the table.
fn use_of(k: Kind, a: u64, n: u64) -> Option<(u64, u64, bool)> {
    if a == 0 || N.load(Relaxed) == 0 {
        return None;
    }
    let (lo, hi) = find(a, n)?;
    // A range from before the pool: its part in the pool.
    let (a, n) = if a < lo { (lo, if n == 0 { 0 } else { n - (lo - a) }) } else { (a, n) };
    let len = if n != 0 && a.wrapping_add(n) <= hi { n } else { hi - a };
    Some((a, len, k.data()))
}

/// A program-address use of a shader-code pool: not placed for it.
pub fn skip(k: Kind, a: u64, n: u64) -> bool {
    use_of(k, a, n).is_some_and(|(_, _, data)| !data)
}

/// A command recorded with an address: a data use in a shader-code pool places that range.
pub fn bind(k: Kind, a: u64, n: u64) {
    if a == 0 || N.load(Relaxed) == 0 {
        return;
    }
    // what follows only places the memory: nearly every bind is of memory placed long ago
    if n != 0 && sys::pool_settled(a, n) {
        return;
    }
    if let Some((pa, pn, true)) = use_of(k, a, n) {
        sys::pool_need(pa as *const _, pn, c"a command naming an address in a shader-code pool");
    }
}

/// `shp_use` answering 2: `[a, a + n)` is in a shader-code pool and the use hands the GPU data there.
pub fn data_use(k: Kind, a: u64, n: u64) -> bool {
    use_of(k, a, n).is_some_and(|(_, _, data)| data)
}

static OVER: AtomicU32 = AtomicU32::new(0);
static TOLD: AtomicU32 = AtomicU32::new(0);

/// Runs `f` the first time only.
fn once(at: &AtomicU32, f: impl FnOnce()) {
    if at.fetch_add(1, Relaxed) == 0 {
        f();
    }
}

/// C's `%#llx`: a plain 0 for zero.
pub(super) fn hx(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

#[cfg(test)]
mod tests {
    use crate::gfx::nvn::obj::Pool;
    use super::*;
    use super::sys::SERIAL;

    fn pool(mem: u64, size: u64) -> Pool {
        Pool { magic: 0, flags: 0x40, mem: mem as *mut u8, size, vp: std::ptr::null_mut(), vmode: 0 }
    }

    #[test]
    fn a_pool_is_found_by_an_address_in_its_middle_at_its_end_and_one_past_it() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0x1000_0000, 0x1000);
        add(&p);
        assert_eq!(find(0x1000_0000, 0), Some((0x1000_0000, 0x1000_1000)));
        assert_eq!(find(0x1000_0800, 0x100), Some((0x1000_0000, 0x1000_1000)));
        // The last byte of the pool is inside; one past it is not.
        assert!(find(0x1000_0FFF, 1).is_some());
        assert!(find(0x1000_1000, 1).is_none());
        del(&p);
        assert!(find(0x1000_0800, 0x100).is_none());
    }

    #[test]
    fn a_range_starting_before_the_pool_takes_its_part() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0x2000_0000, 0x1000);
        add(&p);
        let (a, len, data) = use_of(Kind::Tex, 0x2000_0000 - 0x100, 0x200).unwrap();
        assert_eq!(a, 0x2000_0000);
        assert_eq!(len, 0x100);
        assert!(data);
        del(&p);
    }

    #[test]
    fn a_program_address_is_not_placed_and_a_data_use_is() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0x3000_0000, 0x1000);
        add(&p);
        assert!(skip(Kind::Addr, 0x3000_0000, 0x1000));
        assert!(skip(Kind::BufObj, 0x3000_0000, 0x100));
        assert!(!skip(Kind::VBuf, 0x3000_0000, 0x100));
        sys::clear();
        bind(Kind::VBuf, 0x3000_0040, 0x40);
        assert_eq!(
            sys::calls(),
            vec![sys::Call::PoolNeed(0x3000_0040, 0x40, "a command naming an address in a shader-code pool")]
        );
        del(&p);
    }

    #[test]
    fn an_address_outside_every_pool_is_no_use() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(use_of(Kind::Tex, 0x9000_0000, 0x10).is_none());
        assert!(!skip(Kind::Addr, 0x9000_0000, 0x10));
        sys::clear();
        bind(Kind::VBuf, 0x9000_0000, 0x10);
        assert!(sys::calls().is_empty());
    }

    #[test]
    fn readable_needs_the_range_inside_and_the_memory_mapped() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0x4000_0000, 0x1000);
        add(&p);
        sys::set_guest_unmapped(0);
        // SAFETY: the addresses are the test's.
        unsafe {
            assert_eq!(nvn_shader_code_readable(0x4000_0000, 0x100), 1);
            assert_eq!(nvn_shader_code_readable(0x4000_0000, 0), 0);
            // The pool's last byte is inside it; the byte past it is not.
            assert_eq!(nvn_shader_code_readable(0x4000_0FFF, 1), 1);
            assert_eq!(nvn_shader_code_readable(0x4000_1000, 1), 0);
        }
        sys::set_guest_unmapped(1);
        // SAFETY: the addresses are the test's.
        assert_eq!(unsafe { nvn_shader_code_readable(0x4000_0000, 0x100) }, 0);
        sys::set_guest_unmapped(0);
        del(&p);
        // SAFETY: the addresses are the test's.
        assert_eq!(unsafe { nvn_shader_code_readable(0x4000_0000, 0x100) }, 0);
    }

    #[test]
    fn a_pool_initialized_twice_is_one_entry() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let n0 = N.load(Relaxed);
        let p = pool(0x5000_0000, 0x1000);
        add(&p);
        add(&p);
        assert_eq!(N.load(Relaxed), n0 + 1);
        assert_eq!(find(0x5000_0000, 1), Some((0x5000_0000, 0x5000_1000)));
        del(&p);
        assert_eq!(N.load(Relaxed), n0);
    }

    #[test]
    fn an_overlapping_pool_stays_out() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let n0 = N.load(Relaxed);
        let a = pool(0x6000_0000, 0x2000);
        let b = pool(0x6000_1000, 0x1000);
        add(&a);
        add(&b);
        assert_eq!(N.load(Relaxed), n0 + 1);
        del(&a);
    }

    #[test]
    fn the_seqlock_sees_a_writer() {
        // A writer thread changes the table while a reader looks; the reader never sees a half written one.
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = pool(0x7000_0000, 0x1000);
        add(&p);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let q = pool(0x8000_0000, 0x1000);
                while !done.load(Relaxed) {
                    add(&q);
                    std::thread::yield_now(); // visible for a while, also on a busy machine
                    del(&q);
                }
            });
            let mut seen = 0;
            let start = std::time::Instant::now();
            while (seen == 0 || start.elapsed().as_millis() < 100) && start.elapsed().as_secs() < 10 {
                if let Some(r) = find(0x8000_0000, 1) {
                    assert_eq!(r, (0x8000_0000, 0x8000_1000));
                    seen += 1;
                }
                assert_eq!(find(0x7000_0000, 1), Some((0x7000_0000, 0x7000_1000)));
            }
            done.store(true, Relaxed);
            assert!(seen > 0, "the writer's pool was never seen");
        });
        del(&p);
    }
}
