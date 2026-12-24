//! The pipeline side's one lock and what it covers (`vka_pso.c`, `g_mu`).
//!
//! Every map and every counter of the pipelines lives under [`MU`], as the C's `g_mu` does: the layout
//! maps ([`Shared::short`], [`Shared::rows`]) and the counts the statistics lines read. No driver call
//! is made under it except where the C makes one there.

use super::layout::{Fnv, Layout, Row};
use super::store::Table;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// `g_mu`: the maps and the counters.
pub static MU: OnceLock<Mutex<Shared>> = OnceLock::new();

/// What [`MU`] covers.
pub struct Shared {
    pub counters: Counters,
    /// The layouts by the shaders themselves: looked up once a draw, so hashed with [`Fnv`].
    pub short: HashMap<[u64; 8], Layout, BuildHasherDefault<Fnv>>,
    /// The layouts by their rows.
    pub rows: HashMap<Vec<Row>, Layout, BuildHasherDefault<Fnv>>,
    /// The graphics pipelines (`g_gfx`).
    pub gfx: Table,
    /// The compute pipelines (`g_cs`).
    pub cs: Table,
    /// The optimized pipelines waiting to be made (`g_opt_waiting`).
    pub opt_waiting: i64,
    /// The optimized pipelines made (`g_nopt`).
    pub nopt: u64,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            counters: Counters::default(),
            short: HashMap::default(),
            rows: HashMap::default(),
            gfx: Table::new(),
            cs: Table::new(),
            opt_waiting: 0,
            nopt: 0,
        }
    }
}

/// The counts under [`MU`], as the C's globals beside it.
#[derive(Default)]
pub struct Counters {
    /// Graphics pipelines made, on every path.
    pub ngfx: u64,
    /// Compute pipelines made.
    pub ncs: u64,
    /// Pipelines the driver refused.
    pub nfail: u64,
    /// Compute (program, layout) pairs not made for shared memory.
    pub ncs_over: u64,
    /// Pipelines made on the frame path only.
    pub frame_made: u64,
    /// Time creating pipelines on the frame path only, ns.
    pub create_ns: u64,
    /// Time creating every pipeline, ms.
    pub create_ms: f64,
    /// Set layouts made.
    pub nlayouts: u64,
    /// GPL: the cache-only try before a link that found the pipeline.
    pub probe_hit: u64,
    /// ... that did not.
    pub probe_miss: u64,
    /// ... and the time its misses took, ns.
    pub probe_miss_ns: u64,
}

/// [`MU`], made on first use and held for the life of the process.
pub fn lock() -> MutexGuard<'static, Shared> {
    MU.get_or_init(|| Mutex::new(Shared::new())).lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pipelines made this run: frame path, background and prewarm together (`g_made`). Counted with
/// [`MU`] held, as the counters are, but read without it: the replay thread asks at every submission.
pub static MADE: AtomicU64 = AtomicU64::new(0);

pub fn made() -> u64 {
    MADE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The time saving the pipeline cache, ns (`g_save_ns_total`).
pub static SAVE_NS: AtomicU64 = AtomicU64::new(0);
/// The draws recorded with a hybrid pipeline (`g_hy_draws`).
pub static HY_DRAWS: AtomicU64 = AtomicU64::new(0);
/// The frame path's waits for a prewarm thread making the same pipeline, ns (`g_pw_wait_ns`).
pub static PW_WAIT_NS: AtomicU64 = AtomicU64::new(0);
/// Pipelines linked without optimization, published for the lines that read it without the lock
/// (`g_nlinked_pub`).
pub static LINKED_PUB: AtomicU64 = AtomicU64::new(0);
