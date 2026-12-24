//! The thread that counts the process's memory maps (`vka_mem.c`, "The process's memory maps").
//!
//! Linux gives a process at most `vm.max_map_count` mappings; past it any mmap, mprotect or munmap that
//! needs one more fails with ENOMEM, in whatever thread asks. The dirty tracker's write protections split
//! placed memory and the GPU driver's mappings never merge again, so every five seconds the count is
//! read, the tracker is made coarser as it climbs, and past the budget the placed segments with the most
//! pieces get their CPU map made again in one piece.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::*};
use std::time::Duration;

use super::budget::{self, Seg};
use super::{placed, sys, Range};
use crate::gfx::dirty::{nvn_dirty_block_at_least, nvn_dirty_block_bytes, nvn_dirty_release_all};
use crate::{vlog, vred};

/// The process's memory maps at the last count, and `vm.max_map_count`.
pub static MAPS_N: AtomicI32 = AtomicI32::new(-1);
pub static MAPS_MAX: AtomicI32 = AtomicI32::new(0);

/// The tracker's first block size, as the C's `maps_tick` passes it.
const BASE: usize = 64 << 10;
/// At most this many segments are made one piece each in a round.
const MAXN: usize = 8;
/// A round of compactions is at least this far from the last.
const ROUND_NS: u64 = 20_000_000_000;
/// The line is made at least this often while nothing moved.
const LINE_NS: u64 = 60_000_000_000;
/// Guest anonymous maps past this many make the tracker's protections worth releasing all at once.
const MERGE: i64 = 2000;

/// What the thread keeps between two ticks. Its buffers are kept too: a round grows them to the number
/// of segments there are.
struct State {
    segs: Vec<Seg>,
    line_due: bool,
    last_round: u64,
    last_line: u64,
    last_step: i32,
    nred_read: i32,
    nred_cover: i32,
}

/// The counting thread, once. Called from every pool that is made.
pub fn start() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, SeqCst) {
        return;
    }
    // the join handle is dropped: the thread is detached, as the C's
    if std::thread::Builder::new().name("vk-maps".into()).spawn(run).is_err() {
        vred!("memory maps: the counting thread did not start");
    }
}

fn run() {
    let mut s = State { segs: Vec::new(), line_due: true, last_round: 0, last_line: 0, last_step: -1, nred_read: 0, nred_cover: 0 };
    loop {
        std::thread::sleep(Duration::from_secs(5));
        tick(&mut s);
    }
}

fn tick(s: &mut State) {
    let mut mx = 0;
    // SAFETY: the caller's int.
    unsafe { crate::plat::memory::plat_maps_count(&mut mx) };
    let mut base = std::ptr::null_mut();
    let mut size = 0;
    crate::kernel::svc_guest_range(&mut base, &mut size);
    let guest = Range { lo: base as u64, hi: (base as u64) + size as u64 };
    s.segs.clear();
    placed::SEGS.with(|all| {
        s.segs.extend(all.iter().map(|g| Seg { range: Range { lo: g.lo, hi: g.hi }, pieces: 0, alias: g.fd_alias }));
    });
    let t0 = sys::now_ns();
    let scanned = sys::maps().and_then(|mut f| budget::scan(&mut f, guest, &mut s.segs));
    let scan_ms = (sys::now_ns() - t0) as f64 / 1e6;
    let Some(m) = scanned.filter(|m| m.total != 0) else {
        s.nred_read += 1;
        if s.nred_read == 1 {
            vred!("memory maps: /proc/self/maps could not be read: the maps budget is off");
        }
        return;
    };
    MAPS_N.store(m.total as i32, SeqCst);
    MAPS_MAX.store(mx, SeqCst);
    let pct = if mx > 0 { (m.total * 100 / i64::from(mx)) as i32 } else { 0 };
    let step = pct / 10;
    let mut act = false;
    if let Some(want) = budget::block(m.total, i64::from(mx), BASE) {
        if want > nvn_dirty_block_bytes() {
            nvn_dirty_block_at_least(want);
            act = true;
        }
    }
    let shed = budget::shed(m.total, i64::from(mx));
    let mut npieced = 0;
    let mut inseg = 0i64;
    for g in &s.segs {
        if g.pieces > 1 {
            npieced += 1;
            inseg += i64::from(g.pieces) - 1;
        }
    }
    let now = sys::now_ns();
    if shed > 0 && now.wrapping_sub(s.last_round) >= ROUND_NS {
        let (idx, covered) = budget::pick(&s.segs, shed, MAXN);
        let c0 = sys::now_ns();
        let mut done = 0;
        let mut shed_done = 0i64;
        let mut bytes = 0u64;
        for &j in &idx {
            // one segment at a time: the tracker is held over it for the whole swap
            let mut g = placed::lock();
            if placed::compact(&mut g, s.segs[j].range.lo, s.segs[j].range.hi) {
                done += 1;
                shed_done += i64::from(s.segs[j].pieces) - 1;
                bytes += s.segs[j].range.hi - s.segs[j].range.lo;
            }
        }
        s.last_round = sys::now_ns();
        act = true;
        vlog!(
            "memory maps: {} of {} ({} %%), over the budget: {} placed segments ({:.0} MiB) made one piece each again, about {} maps fewer, {:.1} ms (their textures upload again)",
            m.total,
            mx,
            pct,
            done,
            bytes as f64 / 1048576.0,
            shed_done,
            (sys::now_ns() - c0) as f64 / 1e6
        );
        if covered < shed && s.nred_cover < 4 {
            s.nred_cover += 1;
            vred!(
                "memory maps: {} of {}, {} over the target: placed memory's pieces cover only {} of them ({} maps in placed memory, {} more in the guest block, {} outside it)",
                m.total,
                mx,
                shed,
                covered,
                m.placed,
                m.guest - m.placed,
                m.total - m.guest
            );
        }
        if covered < shed && m.guest - m.placed > MERGE {
            nvn_dirty_release_all();
            act = true;
            vlog!("memory maps: released dirty tracking protections across all pools to merge {} guest anonymous maps", m.guest - m.placed);
        }
    }
    let now = sys::now_ns();
    if s.line_due || act || step != s.last_step || now.wrapping_sub(s.last_line) >= LINE_NS {
        let blk = nvn_dirty_block_bytes();
        // SAFETY: no arguments.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        vlog!(
            "memory maps: {} of {} (vm.max_map_count, {} %%): placed memory {} in {} segments ({} split, {} pieces more than one each), guest block anonymous {}, outside the guest block {} ({} of them kgsl); dirty tracking by {}{} KiB; read in {:.1} ms (DM_VK_MAPS)",
            m.total,
            mx,
            pct,
            m.placed,
            s.segs.len(),
            npieced,
            inseg,
            m.guest - m.placed,
            m.total - m.guest,
            m.outside_kgsl,
            if blk != 0 { "blocks of " } else { "pages of " },
            if blk != 0 { blk >> 10 } else { page >> 10 },
            scan_ms
        );
        s.last_line = now;
        s.last_step = step;
        s.line_due = false;
    }
}
