//! Less memory for the same game: its unused pages go back to Android, and its texture budget follows the
//! memory that is free. The rules are in [`crate::ue_budget`].
//!
//! Unreal's Switch platform layer keeps the pages its pools freed (the page cache) and unmaps them only when
//! the application pool is full. The host says that pool is 9 GB, so nothing ever went back.

use crate::gfx::mem::maps;
use crate::gfx::tex::{evict, prune, sys as texsys};
use crate::sys::{self, mem_read};
use crate::ue_budget::{MIB, Textures, Unused, covered, maps_room};
use crate::{env, profile};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

unsafe extern "C" {
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
}

/// The page cache's object: its mutex, then bytes it may still map and bytes it holds unused; one
/// sub-pool for each of its two kinds of memory.
const LEFT: u64 = 0x20;
const HELD: u64 = 0x28;
const POOLS: [u64; 2] = [0x38, 0xd8];
/// Its static guard: bit 0 is set once it is made.
const MADE: u64 = 0x188;

type Lock = unsafe extern "C" fn(u64) -> u32;
/// (sub-pool, bytes, the memory's kind) → bytes unmapped. The cache's mutex is held.
type Evict = unsafe extern "C" fn(u64, u64, *const u32) -> u64;

struct State {
    unused: Unused,
    textures: Textures,
    /// The game's own texture budget, 0 until it is read.
    own: i64,
    /// What the host wrote last, 0: nothing.
    wrote: i64,
    given: u64,
    turns: u64,
    busy: Duration,
    looked: Option<Instant>,
    told: Option<Instant>,
    odd: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    unused: Unused::new(),
    textures: Textures::new(),
    own: 0,
    wrote: 0,
    given: 0,
    turns: 0,
    busy: Duration::ZERO,
    looked: None,
    told: None,
    odd: false,
});

fn word64(at: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    (at >= 0x1000 && mem_read(at, &mut b)).then(|| u64::from_le_bytes(b))
}

fn word32(at: u64) -> Option<u32> {
    let mut b = [0u8; 4];
    (at >= 0x1000 && mem_read(at, &mut b)).then(|| u32::from_le_bytes(b))
}

/// Gives `want` unused bytes back with the game's own function. On a guest thread, no lock of the host held.
/// The game's mutex is only tried: who has it may be waiting for this thread's frame.
fn give(base: u64, want: u64) -> u64 {
    let cache = base + profile::PAGE_CACHE;
    // SAFETY: the offsets are of the one build this runs on (checked by the caller); the calls are those
    // the game makes itself when its pool is full, under the same mutex.
    unsafe {
        let call = |off: u64| std::mem::transmute::<u64, Lock>(base + off);
        if call(profile::MUTEX_TRY_LOCK)(cache) & 1 == 0 {
            return 0;
        }
        let evict = std::mem::transmute::<u64, Evict>(base + profile::PAGE_CACHE_EVICT);
        let mut got = 0;
        for (kind, pool) in POOLS.iter().enumerate() {
            if got < want {
                got += evict(cache + pool, want - got, &(kind as u32));
            }
        }
        let count = |off: u64| &mut *((cache + off) as *mut u64);
        *count(LEFT) = count(LEFT).wrapping_add(got);
        *count(HELD) = count(HELD).wrapping_sub(got);
        call(profile::MUTEX_UNLOCK)(cache);
        got
    }
}

/// Sets both copies (the game thread's, the render thread's) of an integer console variable.
fn set(value: u64, mb: i64) {
    for at in [value, value + 4] {
        // SAFETY: aligned words of guest memory that were just read; the graphics layer is told first.
        unsafe {
            dm_guest_write_prepare(at as *mut c_void, 4);
            AtomicU32::from_ptr(at as *mut u32).store(mb as u32, Relaxed);
        }
    }
}

/// Every eighth present, on the thread that presents. `pool_size`: main's offset of `r.Streaming.PoolSize`.
pub fn tick(pool_size: Option<u64>) {
    let Some(m) = sys::module("main").filter(|m| m.build_id() == profile::MAIN_BUILD) else { return };
    let base = m.base_addr();
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let st = &mut *st;
    let cache = base + profile::PAGE_CACHE;
    if st.odd || word32(cache + MADE).is_none_or(|g| g & 1 == 0) {
        return;
    }
    let (Some(left), Some(held)) = (word64(cache + LEFT), word64(cache + HELD)) else { return };
    if left > profile::APP_POOL || held > profile::APP_POOL {
        st.odd = true;
        crate::log!("[RED] game memory: the page cache does not hold what it should ({left:#x}, {held:#x}): left alone");
        return;
    }
    if env::int("DM_UE_PAGE_GIVE", 1) != 0 && maps_room(maps::MAPS_N.load(Relaxed), maps::MAPS_MAX.load(Relaxed)) {
        let want = st.unused.turn(held, prune::pressed());
        if want != 0 {
            let t = Instant::now();
            let got = give(base, want);
            st.busy += t.elapsed();
            st.unused.gave(got);
            st.given += got;
            st.turns += u64::from(got != 0);
        }
    }
    let now = Instant::now();
    if st.looked.is_some_and(|t| now - t < Duration::from_secs(1)) {
        return;
    }
    st.looked = Some(now);
    st.unused.look(held);

    let text = texsys::meminfo();
    let free = (evict::meminfo(&text, "MemAvailable:") >> 10) as i64;
    let used = word64(base + profile::TEXTURE_KB_PTR).and_then(word32).map_or(-1, |kb| i64::from(kb as i32) >> 10);
    let value = pool_size.and_then(|off| word64(base + off + 0x10)).filter(|&v| v != 0);
    let have = value.and_then(word32).map_or(0, |v| i64::from(v as i32));
    if let Some(value) = value.filter(|_| (16..=16384).contains(&have) && used >= 0 && free > 0) {
        // the game's scalability settings may write it again: that is its own value then
        if have != st.wrote {
            st.own = have;
        }
        let want = if env::int("DM_UE_TEX_BUDGET", 1) != 0 { st.textures.look(have, st.own, used, free) } else { st.own };
        if want != have {
            set(value, want);
            st.wrote = want;
            crate::log!("game memory: texture budget {have} → {want} MB (the game's own {} MB; textures {used} MB, {free} MB free)", st.own);
        }
    }

    if st.told.is_none_or(|t| now - t >= Duration::from_secs(60)) {
        st.told = Some(now);
        let (n, sum) = backing();
        crate::log!(
            "game memory: {} MiB of pages held unused, {} MiB given back in {} turns ({:.1} ms); texture budget {have} MB (own {}), textures {used} MB; {free} MB free; {n} textures with an image of their own keep {} MiB in the game's memory",
            held / MIB,
            st.given / MIB,
            st.turns,
            st.busy.as_secs_f64() * 1e3,
            st.own,
            sum / MIB
        );
    }
}

/// The images that only the CPU writes, and the guest memory behind them: a second copy of each.
fn backing() -> (usize, u64) {
    let c = crate::gfx::tex::cache::lock();
    let mut ranges = Vec::with_capacity(c.live.len());
    for i in 0..c.live.len() {
        // SAFETY: a live image, under the cache's lock.
        let im = unsafe { &*c.live.at(i) };
        if im.gpu_owned == 0 && im.is_video == 0 && im.par.is_null() && im.sweep_buffer == 0 && !im.mem.is_null() && im.L.size < 1 << 30 {
            ranges.push((im.mem as u64, im.L.size));
        }
    }
    drop(c);
    (ranges.len(), covered(ranges))
}
