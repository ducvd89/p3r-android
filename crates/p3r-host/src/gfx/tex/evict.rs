//! Which images the texture cache evicts, and what it says about it (`vka_tex.c` `img_cfg`, `img_kind`,
//! `img_keep_reason`, `img_ws_bytes`, `meminfo_kb` and the lines of `vka_tex_prune_locked` and
//! `img_limit_update`).
//!
//! The rules themselves are [`limit`]'s; this file is the loop over the live images around them and the
//! texts. The eviction loop itself stays with the caller: each eviction changes the total.

use super::limit::{self, Cfg, In, Use};

/// `VKTL_WS_FRAMES`: an image used within this many frames is the scene's working set.
const WS_FRAMES: u64 = 8;
/// `VKTL_KEEP_FRAMES`: an image used in the current or the previous frame stays.
const KEEP_FRAMES: u64 = 2;
/// `VKTL_GPU_FRAMES`: a GPU-written image goes after this many unused frames when the system stalls hard.
const GPU_FRAMES: u64 = 120;

/// The storage modes (`ST_ZERO`, `ST_FILL`, `ST_TRACK`, `ST_SPARSE`), as `img_kind` compares them.
const ST_FILL: u8 = 1;
const ST_TRACK: u8 = 2;
const ST_SPARSE: u8 = 3;

/// `img_cfg`: the cache's switches as shipped, and checked.
pub fn cfg() -> Cfg {
    Cfg::default().check()
}

/// `meminfo_kb`: a /proc/meminfo figure in KiB, or 0 when the key is not there.
pub fn meminfo(text: &str, key: &str) -> u64 {
    let Some(p) = text.find(key) else { return 0 };
    strtoull(&text[p + key.len()..])
}

/// `strtoull`: leading blanks are skipped, an optional sign, then digits; no digits is 0 and a figure
/// too large for 64 bits is `u64::MAX`.
fn strtoull(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        neg = b[i] == b'-';
        i += 1;
    }
    let mut v: u64 = 0;
    let mut over = false;
    while i < b.len() && b[i].is_ascii_digit() {
        let d = u64::from(b[i] - b'0');
        match v.checked_mul(10).and_then(|x| x.checked_add(d)) {
            Some(x) => v = x,
            None => over = true,
        }
        i += 1;
    }
    if over {
        u64::MAX
    } else if neg {
        v.wrapping_neg()
    } else {
        v
    }
}

/// One live image, as the eviction decisions and the lines see it.
#[derive(Clone, Copy)]
pub struct Cand {
    pub bytes: u64,
    pub last_frame: u64,
    pub last_fence: u64,
    /// `holds + rw_pend + cpu_dirty`: what the prune loop passes to `vktl_evictable`.
    pub holds: i32,
    pub gpu_owned: bool,
    pub video: bool,
    /// A level child's parent: its children see its image.
    pub nkids: bool,
}

/// `img_ws_bytes`: the bytes of the images used in the last WS_FRAMES frames.
pub fn working_set(it: impl Iterator<Item = (u64 /* last_frame */, u64 /* bytes */)>, cur: u64) -> u64 {
    if cur == 0 {
        return 0;
    }
    let mut ws = 0;
    for (last, bytes) in it {
        if last != 0 && cur >= last && cur - last <= WS_FRAMES {
            ws += bytes;
        }
    }
    ws
}

/// `ik_name`: what an image's content is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Gpu,
    ZeroShared,
    Bc,
    Raw,
    Sparse,
    Cleared,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Gpu => "GPU-written",
            Kind::ZeroShared => "zero-shared, not yet written",
            Kind::Bc => "from storage, block-compressed",
            Kind::Raw => "from storage, uncompressed",
            Kind::Sparse => "sparse",
            Kind::Cleared => "cleared, never written",
        }
    }
}

/// `ir_name`: why an image is still in the cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    Held,
    New,
    Fence,
    Recent,
    WorkingSet,
    GpuGrace,
    Evictable,
}

impl Why {
    pub fn name(self) -> &'static str {
        match self {
            Why::Held => "held",
            Why::New => "never used",
            Why::Fence => "GPU not done",
            Why::Recent => "used in the last 2 frames",
            Why::WorkingSet => "in the working set",
            Why::GpuGrace => "GPU-written, kept",
            Why::Evictable => "evictable",
        }
    }
}

/// `img_kind`.
pub fn kind(gpu_owned: bool, zero_shared: bool, mode: u8, rs: bool, bw: u8) -> Kind {
    if gpu_owned {
        return Kind::Gpu;
    }
    if zero_shared {
        return Kind::ZeroShared;
    }
    if mode == ST_SPARSE || rs {
        return Kind::Sparse;
    }
    if mode == ST_TRACK || mode == ST_FILL {
        return if bw > 1 { Kind::Bc } else { Kind::Raw };
    }
    Kind::Cleared
}

/// `img_keep_reason`. `ws`: `vktl_skip_ws` says this image is the working set. It looks at `holds`
/// alone, where the prune loop passes `holds + rw_pend + cpu_dirty` to `vktl_evictable`.
pub fn why(c: &Cand, cur: u64, done: u64, ws: bool, shrink: bool) -> Why {
    if c.holds != 0 {
        return Why::Held;
    }
    if c.last_frame == 0 || cur <= c.last_frame {
        return Why::New;
    }
    if c.last_fence != 0 && done < c.last_fence {
        return Why::Fence;
    }
    if cur - c.last_frame < KEEP_FRAMES {
        return Why::Recent;
    }
    if ws {
        return Why::WorkingSet;
    }
    if c.gpu_owned && !(shrink && cur - c.last_frame >= GPU_FRAMES) {
        return Why::GpuGrace;
    }
    Why::Evictable
}

/// The candidates a prune took, in the order it evicts them, and the GPU-written images it kept.
pub struct Pick {
    /// Indices into the caller's slice, first to go first.
    pub order: Vec<usize>,
    pub gpu_kept: u64,
    pub ngpu_kept: u32,
}

/// The loop over the live images and its `qsort`. `pool_keep` is 0 in the C and is left out. Ties keep
/// the order of `c`: `qsort` promises none.
pub fn pick(c: &[Cand], cur: u64, done: u64, cfg: &Cfg, pinned: bool, shrink: bool, video_playing: bool) -> Pick {
    let mut order = Vec::new();
    let mut gpu_kept = 0u64;
    let mut ngpu_kept = 0u32;
    for (i, im) in c.iter().enumerate() {
        if im.nkids {
            continue;
        }
        if limit::skip_ws(cfg, pinned, cur, im.last_frame) {
            continue;
        }
        let u = Use { cur, last: im.last_frame, gpu_owned: im.gpu_owned };
        if u.evictable(im.holds, im.video && video_playing, im.last_fence != 0 && done < im.last_fence, shrink) {
            order.push(i);
        } else if im.gpu_owned {
            gpu_kept += im.bytes;
            ngpu_kept += 1;
        }
    }
    order.sort_by(|&a, &b| limit::order(c[a].gpu_owned, c[a].last_frame, c[b].gpu_owned, c[b].last_frame));
    Pick { order, gpu_kept, ngpu_kept }
}

/// `limit::guard_ws`: whether taking `bytes` out would leave less than what the policy keeps.
pub fn guard(cfg: &Cfg, pinned: bool, total: u64, bytes: u64, ws: u64) -> bool {
    limit::guard_ws(cfg, pinned, total, bytes, ws)
}

/// `image cache pruned: ...`. `cut`: the frame's budget ran out.
pub fn pruned_line(n: i32, age: u64, freed: u64, live: i32, total: u64, limit: u64, cut: bool) -> String {
    format!(
        "image cache pruned: evicted {n} images unused for {age}+ frames ({:.1} MiB freed, {live} live remaining, {:.1} MiB, limit {:.0} MiB){}",
        freed as f64 / 1048576.0,
        total as f64 / 1048576.0,
        limit as f64 / 1048576.0,
        if cut { "; the frame's budget is spent, the rest in the next frames (DM_VK_PRUNE_MS)" } else { "" }
    )
}

/// `image cache over its limit: ...`.
pub fn over_line(total: u64, limit: u64, npool: i32, ngpu: i32, gpu_bytes: u64) -> String {
    format!(
        "image cache over its limit: {:.0} MiB of images, limit {:.0} MiB; the rest was used in the last {KEEP_FRAMES} frames, is held, is named by a texture pool slot ({npool} images) or is GPU-written ({ngpu} images, {:.0} MiB: its content cannot be uploaded again), so it stays",
        total as f64 / 1048576.0,
        limit as f64 / 1048576.0,
        gpu_bytes as f64 / 1048576.0
    )
}

/// `image cache limit ...`. `budget_known`: VK_EXT_memory_budget is there.
pub fn limit_line(lim: u64, imgs: u64, i: &In, reserve: u64, budget_known: bool) -> String {
    format!(
        "image cache limit {} MiB: images {:.0} MiB, MemTotal {:.0} MiB, MemAvailable {:.0} MiB (reserve {:.0}), image heap {:.0} MiB, budget {:.0} MiB, usage {:.0} MiB{}",
        lim >> 20,
        imgs as f64 / 1048576.0,
        i.mem_total as f64 / 1048576.0,
        i.mem_avail as f64 / 1048576.0,
        reserve as f64 / 1048576.0,
        i.heap_size as f64 / 1048576.0,
        i.heap_budget as f64 / 1048576.0,
        i.heap_usage as f64 / 1048576.0,
        if budget_known { "" } else { " (no VK_EXT_memory_budget)" }
    )
}

/// `image cache: memory pressure ...`, when the pressed state changed. `psi`: "some avg10" (< 0 reads as
/// 0); `shrink`: `Cfg::shrink`, the mark from which RAM is given back.
pub fn pressure_line(psi: f64, pressed: bool, shrink: f64, lim: u64, imgs: u64, ws: u64, avail: u64, reserve: u64) -> String {
    format!(
        "image cache: memory pressure {:.1} % (some avg10): {}, limit {} MiB, images {:.0} MiB (working set {:.0} MiB, MemAvailable {:.0} MiB, reserve {:.0} MiB)",
        if psi < 0.0 { 0.0 } else { psi },
        match (pressed, psi >= shrink) {
            (true, true) => "shrinking",
            (true, false) => "holding",
            (false, _) => "eased, the RAM rule again",
        },
        lim >> 20,
        imgs as f64 / 1048576.0,
        ws as f64 / 1048576.0,
        avail as f64 / 1048576.0,
        reserve as f64 / 1048576.0
    )
}

/// The `ctl stats` texture-cache line. `full`: /proc/pressure/memory's full avg10 (< 0 reads as 0).
pub fn stats_line(
    lim: u64,
    imgs: u64,
    live: i32,
    ws: u64,
    i: &In,
    reserve: u64,
    psi: f64,
    full: f64,
    made_n: u64,
    made_b: u64,
    evict_n: u64,
    evict_b: u64,
    cfg: &Cfg,
    pressed: bool,
) -> String {
    let why = if cfg.mb > 0 {
        "DM_VK_IMG_RESERVE_MB"
    } else if !cfg.psi {
        "an eighth: no pressure term"
    } else if pressed {
        "an eighth: under pressure"
    } else {
        "a 32nd: no pressure"
    };
    let state = if !cfg.psi { "pressure term off" } else if pressed { "pressed" } else { "the RAM rule" };
    format!(
        "texture cache: limit {:.0} MiB, images {:.0} MiB in {live} (working set {:.0} MiB), MemAvailable {:.0} of {:.0} MiB (reserve {:.0}, {why}), PSI some avg10 {:.1} % / full {:.1} % ({state}); made {made_n} images ({:.0} MiB), evicted {evict_n} ({:.0} MiB)",
        lim as f64 / 1048576.0,
        imgs as f64 / 1048576.0,
        ws as f64 / 1048576.0,
        i.mem_avail as f64 / 1048576.0,
        i.mem_total as f64 / 1048576.0,
        reserve as f64 / 1048576.0,
        if psi < 0.0 { 0.0 } else { psi },
        if full < 0.0 { 0.0 } else { full },
        made_b as f64 / 1048576.0,
        evict_b as f64 / 1048576.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn cand(bytes: u64, last: u64, fence: u64, holds: i32, gpu: bool) -> Cand {
        Cand { bytes, last_frame: last, last_fence: fence, holds, gpu_owned: gpu, video: false, nkids: false }
    }

    fn kids(bytes: u64, last: u64) -> Cand {
        Cand { nkids: true, ..cand(bytes, last, 0, 0, false) }
    }

    #[test]
    fn cfg_is_the_default_checked() {
        let c = cfg();
        assert_eq!(c.mb, 0);
        assert!(c.psi);
        assert_eq!((c.hold, c.ease, c.shrink), (10.0, 3.0, 25.0));
    }

    #[test]
    fn meminfo_reads_a_figure() {
        let t = "MemTotal:       16384000 kB\nMemAvailable:    8192000 kB\n";
        assert_eq!(meminfo(t, "MemTotal:"), 16384000);
        assert_eq!(meminfo(t, "MemAvailable:"), 8192000);
        assert_eq!(meminfo(t, "SwapTotal:"), 0);
        assert_eq!(meminfo("MemTotal:   0 kB\n", "MemTotal:"), 0);
        assert_eq!(meminfo("MemTotal: x\n", "MemTotal:"), 0); // no digits
        assert_eq!(meminfo("MemTotal: 18446744073709551615\n", "MemTotal:"), u64::MAX);
        assert_eq!(meminfo("MemTotal: 99999999999999999999999\n", "MemTotal:"), u64::MAX);
    }

    #[test]
    fn working_set_counts_the_last_frames() {
        let it = vec![(100u64, 10u64), (93, 20), (92, 40), (50, 80), (0, 160)];
        assert_eq!(working_set(it.into_iter(), 100), 70); // 100, 93 and 92 are within 8 frames
        assert_eq!(working_set(vec![(1, 5)].into_iter(), 0), 0); // no frame yet
        assert_eq!(working_set(vec![(1, 5)].into_iter(), 9), 5); // 9 - 1 == 8, still in
        assert_eq!(working_set(vec![(1, 5)].into_iter(), 10), 0);
    }

    #[test]
    fn kind_names() {
        assert_eq!(kind(true, false, 0, false, 1), Kind::Gpu);
        assert_eq!(kind(false, true, 0, false, 1), Kind::ZeroShared);
        assert_eq!(kind(false, false, ST_SPARSE, false, 1), Kind::Sparse);
        assert_eq!(kind(false, false, 0, true, 1), Kind::Sparse);
        assert_eq!(kind(false, false, ST_TRACK, false, 4), Kind::Bc);
        assert_eq!(kind(false, false, ST_FILL, false, 1), Kind::Raw);
        assert_eq!(kind(false, false, 0, false, 1), Kind::Cleared);
        assert_eq!(Kind::Gpu.name(), "GPU-written");
        assert_eq!(Kind::Cleared.name(), "cleared, never written");
    }

    #[test]
    fn why_every_branch() {
        assert_eq!(why(&cand(0, 10, 0, 1, false), 100, 0, false, false), Why::Held);
        assert_eq!(why(&cand(0, 0, 0, 0, false), 100, 0, false, false), Why::New);
        assert_eq!(why(&cand(0, 100, 0, 0, false), 100, 0, false, false), Why::New); // used this frame
        assert_eq!(why(&cand(0, 10, 50, 0, false), 100, 40, false, false), Why::Fence);
        assert_eq!(why(&cand(0, 99, 50, 0, false), 100, 50, false, false), Why::Recent); // done now, 1 frame
        assert_eq!(why(&cand(0, 99, 0, 0, false), 100, 0, false, false), Why::Recent);
        assert_eq!(why(&cand(0, 98, 0, 0, false), 100, 0, true, false), Why::WorkingSet); // ws, age 2
        assert_eq!(why(&cand(0, 10, 0, 0, true), 100, 0, false, false), Why::GpuGrace);
        assert_eq!(why(&cand(0, 10, 0, 0, true), 100, 0, false, true), Why::GpuGrace); // under 120
        assert_eq!(why(&cand(0, 10, 0, 0, true), 200, 0, false, true), Why::Evictable);
        assert_eq!(why(&cand(0, 10, 0, 0, false), 100, 0, false, false), Why::Evictable);
        assert_eq!(Why::Recent.name(), "used in the last 2 frames");
    }

    #[test]
    fn pick_orders_and_counts() {
        let c = cfg();
        let v = vec![
            cand(10, 1, 0, 0, false), // oldest, uploadable: first
            cand(20, 50, 0, 0, false),
            cand(30, 90, 0, 0, true), // GPU-written, kept (not shrinking)
            cand(40, 5, 0, 1, false), // held
            kids(50, 5), // a level child's parent
            cand(60, 95, 0, 0, false), // the working set (5 frames old)
        ];
        let p = pick(&v, 100, 0, &c, false, false, false);
        assert_eq!(p.order, vec![0, 1]);
        assert_eq!(p.gpu_kept, 30);
        assert_eq!(p.ngpu_kept, 1);
        // pinned: the working set is not protected, so 5 is a candidate too
        let p2 = pick(&v, 100, 0, &c, true, false, false);
        assert_eq!(p2.order, vec![0, 1, 5]);
        // a playing video's image is not evicted
        let mut w = v.clone();
        w[0].video = true;
        assert_eq!(pick(&w, 100, 0, &c, false, false, true).order, vec![1]);
        // ties keep the order of the slice
        let t = vec![cand(1, 7, 0, 0, false), cand(2, 7, 0, 0, false), cand(3, 7, 0, 0, false)];
        assert_eq!(pick(&t, 100, 0, &c, false, false, false).order, vec![0, 1, 2]);
    }

    #[test]
    fn guard_is_the_policy_s() {
        let c = cfg();
        // 1 GiB of images, a 256 MiB working set: taking 900 MiB out leaves 128 MiB, under it
        assert!(guard(&c, false, 1024 * MIB, 900 * MIB, 256 * MIB));
        assert!(!guard(&c, false, 1024 * MIB, 100 * MIB, 256 * MIB));
        assert!(!guard(&c, true, 1024 * MIB, 900 * MIB, 256 * MIB)); // pinned: no guard
    }

    #[test]
    fn the_lines() {
        assert_eq!(
            pruned_line(3, 12, 10 * MIB + 512 * 1024, 40, 900 * MIB, 2300 * MIB, false),
            "image cache pruned: evicted 3 images unused for 12+ frames (10.5 MiB freed, 40 live remaining, 900.0 MiB, limit 2300 MiB)"
        );
        assert!(pruned_line(1, 0, 0, 0, 0, 0, true).ends_with("(DM_VK_PRUNE_MS)"));
        assert_eq!(
            over_line(3000 * MIB, 2300 * MIB, 2, 5, 700 * MIB),
            "image cache over its limit: 3000 MiB of images, limit 2300 MiB; the rest was used in the last 2 frames, is held, is named by a texture pool slot (2 images) or is GPU-written (5 images, 700 MiB: its content cannot be uploaded again), so it stays"
        );
        let i = In { mem_total: 16 * 1024 * MIB, mem_avail: 8 * 1024 * MIB, heap_size: 0, heap_budget: 0, heap_usage: 0, ..Default::default() };
        assert_eq!(
            limit_line(2300 * MIB, 900 * MIB, &i, 512 * MIB, false),
            "image cache limit 2300 MiB: images 900 MiB, MemTotal 16384 MiB, MemAvailable 8192 MiB (reserve 512), image heap 0 MiB, budget 0 MiB, usage 0 MiB (no VK_EXT_memory_budget)"
        );
        assert_eq!(
            pressure_line(30.0, true, 25.0, 2300 * MIB, 900 * MIB, 200 * MIB, 8 * 1024 * MIB, 512 * MIB),
            "image cache: memory pressure 30.0 % (some avg10): shrinking, limit 2300 MiB, images 900 MiB (working set 200 MiB, MemAvailable 8192 MiB, reserve 512 MiB)"
        );
        let said = |psi, pressed| pressure_line(psi, pressed, 25.0, 0, 0, 0, 0, 0);
        assert!(said(12.0, true).contains("12.0 % (some avg10): holding,"));
        assert!(said(-1.0, false).contains("0.0 % (some avg10): eased, the RAM rule again,"));
        assert_eq!(
            stats_line(
                2300 * MIB, 900 * MIB, 40, 200 * MIB, &i, 512 * MIB, 12.5, -1.0, 100, 500 * MIB, 7, 30 * MIB, &cfg(), false
            ),
            "texture cache: limit 2300 MiB, images 900 MiB in 40 (working set 200 MiB), MemAvailable 8192 of 16384 MiB (reserve 512, a 32nd: no pressure), PSI some avg10 12.5 % / full 0.0 % (the RAM rule); made 100 images (500 MiB), evicted 7 (30 MiB)"
        );
    }
}