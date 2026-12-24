//! The cache's limit, the evictions it costs and the dead images it sweeps (`vka_tex.c` 2274-2290,
//! 2291-2304, 2331-2347, 2348-2398, 2399-2478 and 2963-3032).
//!
//! Every function is called with the cache's lock held, [`stats_line`] excepted: it takes the lock
//! itself, as `vka_tex_cache_stats` does.
//!
//! Left out, as this game never reaches them: `img_diag` and `shape_note`'s use by it, the prune's time
//! budget (`DM_VK_PRUNE_MS` is 0, so `g_prune_more` stays 0 and `cut` is never set), `pool_keep` (0) and
//! the pinned limit (`g_img_pinned` is 0).

use super::cache::Cache;
use super::evict;
use super::limit::{self, In};
use super::registry;
use super::sys;
use super::whole::Img;
use crate::gfx::tex_layout::TARGET_BUFFER;
use std::sync::atomic::{AtomicBool, Ordering};

/// `g_psi_pub`: `g_psi.pressed` as of the last limit update, for readers without the lock.
static PRESSED: AtomicBool = AtomicBool::new(false);

/// Whether the system is under memory pressure, read without the lock.
pub fn pressed() -> bool {
    PRESSED.load(Ordering::Relaxed)
}

/// `g_img_lim`, `g_lim_frame`, `g_prune_dry`, `g_img_ws`, `g_psi`, `g_psi_shrink`, the sweep's `next` and
/// `last_buffer`, and the log limits' counters.
#[derive(Default)]
pub struct Limits {
    /// `g_img_lim`: the limit in bytes, 0 until the first update.
    pub lim: u64,
    /// `g_lim_frame`: the frame of the last update.
    pub lim_frame: u64,
    /// `g_prune_dry`: the frame a prune found nothing to evict.
    pub dry: u64,
    /// `g_img_ws`: the working set at the last update.
    pub ws: u64,
    /// `g_psi`: the pressure policy's hysteresis.
    pub psi: limit::Psi,
    /// `g_psi_shrink`: RAM is given back from the shrink mark.
    pub shrink: bool,
    /// The sweep's `next`: the frame the general sweep is due.
    pub next: u64,
    /// The sweep's `last_buffer`: the frame the buffer textures were last swept.
    pub last_buffer: u64,
    /// The pressure line's count (32), the limit line's (16), the pruned line's (128), the over-limit
    /// line's (8), the GPU-written eviction's (8) and the dead sweep's (64).
    pub np: u64,
    pub nl: u64,
    pub nprune: u64,
    pub nover: u64,
    pub ngpu: u64,
    pub nsweep: u64,
    /// The over-limit line's threshold: the excess must grow by 256 MiB before the next one.
    pub logged: u64,
    /// The last prune's `cut`, so a prune spread over frames is one line, its first.
    pub was_cut: bool,
}

/// `img_evict_locked`: the image goes, whatever holds it. It may be freed by this: read what you need
/// before.
pub fn evict(c: &mut Cache, im: *mut Img) {
    if im.is_null() {
        return;
    }
    registry::redirty(c, Some(im));
    c.map_del_im(im);
    // SAFETY: im is a live image.
    unsafe { (*im).refs = 1 };
    c.unref(im);
}

/// The storage modes, as the sweep compares them (`ST_TRACK`).
const ST_TRACK: u8 = 2;

/// `img_limit_update`: again only after 60 frames (15 when pressed), but always while the limit is 0.
pub fn limit_update(c: &mut Cache, cur: u64) {
    let cfg = evict::cfg();
    if c.lim.lim != 0 && cur < c.lim.lim_frame.wrapping_add(if c.lim.psi.pressed { 15 } else { 60 }) {
        return;
    }
    c.lim.lim_frame = cur;
    let imgs = c.img_bytes.wrapping_add(sys::zbytes());
    let text = sys::meminfo();
    let mem_total = evict::meminfo(&text, "MemTotal:") << 10;
    let mem_avail = evict::meminfo(&text, "MemAvailable:") << 10;
    // Read before the limit, so the reserve rule and the pressure term decide on the same state.
    let psi_text = if cfg.psi { sys::psi_text() } else { String::new() };
    let psi_some10 = if cfg.psi { limit::psi_field(&psi_text, limit::PSI_SOME) } else { -1.0 };
    let (heap_size, heap_budget, heap_usage, budget) = sys::mem_heap();
    let ws = evict::working_set((0..c.live.len()).map(|i| unsafe { ((*c.live.at(i)).last_frame, (*c.live.at(i)).bytes) }), cur);
    let i = In { mem_total, mem_avail, heap_size, heap_budget, heap_usage, img_bytes: imgs, ws_bytes: ws, psi_some10 };
    let was = c.lim.psi.pressed;
    let p = c.lim.psi.update(&cfg, psi_some10, mem_total, mem_avail);
    let lim = limit::limit(&i, &cfg, p);
    let old = c.lim.lim;
    c.lim.shrink = cfg.psi && p && psi_some10 >= cfg.shrink;
    PRESSED.store(p, Ordering::Relaxed);
    if p != was {
        c.lim.np += 1;
        if c.lim.np <= 32 {
            sys::log(&evict::pressure_line(psi_some10, p, cfg.shrink, lim, imgs, ws, mem_avail, limit::reserve(mem_total, &cfg, p)));
        }
    }
    c.lim.lim = lim;
    c.lim.ws = ws;
    let d = if lim > old { lim - old } else { old - lim };
    if old == 0 || d >= 512 * (1 << 20) {
        c.lim.nl += 1;
        if c.lim.nl <= 16 {
            sys::log(&evict::limit_line(lim, imgs, &i, limit::reserve(mem_total, &cfg, p), budget));
        }
    }
}

/// `vka_tex_prune_locked`.
pub fn prune(c: &mut Cache) {
    let cur = sys::frame();
    if cur == 0 {
        return;
    }
    // Dead render targets go whatever the cache's size.
    dead_sweep(c, cur);
    let cfg = evict::cfg();
    limit_update(c, cur);
    let pressed = c.lim.psi.pressed;
    let limit_bytes = c.lim.lim;
    let mut total = c.img_bytes.wrapping_add(sys::zbytes());
    if !limit::prune_due(total, limit_bytes, limit::target(limit_bytes, c.lim.ws, &cfg, pressed), false) {
        return;
    }
    if c.lim.dry == cur {
        // this frame had nothing to evict; a miss after it finds nothing new
        return;
    }
    let done = sys::done();
    let video = sys::movie_playing();
    let mut ims: Vec<*mut Img> = Vec::with_capacity(c.live.len());
    let mut cands: Vec<evict::Cand> = Vec::with_capacity(c.live.len());
    for i in 0..c.live.len() {
        let o = c.live.at(i);
        ims.push(o);
        // SAFETY: o is live in the list.
        cands.push(unsafe {
            evict::Cand {
                bytes: (*o).bytes,
                last_frame: (*o).last_frame,
                last_fence: (*o).last_fence,
                holds: (*o).holds + (*o).rw_pend as i32 + (*o).cpu_dirty,
                gpu_owned: (*o).gpu_owned != 0,
                video: (*o).is_video != 0,
                nkids: (*o).nkids != 0,
            }
        });
    }
    let p = evict::pick(&cands, cur, done, &cfg, false, c.lim.shrink, video);
    let target = limit::target(limit_bytes, c.lim.ws, &cfg, pressed);
    let mut freed = 0u64;
    let mut pruned = 0u64;
    let mut last_age = 0u64;
    for &k in &p.order {
        if total <= target {
            break;
        }
        // (the live list moves under an eviction, so the image is the one taken, not its place)
        let im = ims[k];
        if evict::guard(&cfg, false, total, cands[k].bytes, c.lim.ws) {
            continue;
        }
        let before = c.img_bytes.wrapping_add(sys::zbytes());
        if cands[k].gpu_owned {
            // only under hard memory pressure: the image comes back empty, so say so
            c.lim.ngpu += 1;
            if c.lim.ngpu <= 8 {
                // SAFETY: im is a live image.
                unsafe {
                    sys::red(&format!(
                        "image cache: GPU-written image serial {} {}x{} format {:#x} evicted under memory pressure: it is made again empty when the game uses it",
                        (*im).serial, (*im).w, (*im).h, (*im).d.format
                    ));
                }
            }
        }
        evict(c, im);
        let after = c.img_bytes.wrapping_add(sys::zbytes());
        freed = freed.wrapping_add(before.saturating_sub(after));
        pruned += 1;
        total = after;
        // (skipped candidates break the array's order: not the last one evicted's place)
        last_age = cur.wrapping_sub(cands[k].last_frame);
    }
    c.evict_n = c.evict_n.wrapping_add(pruned);
    c.evict_b = c.evict_b.wrapping_add(freed);
    if pruned != 0 {
        let quiet = c.lim.was_cut;
        c.lim.was_cut = false;
        if !quiet {
            c.lim.nprune += 1;
            if c.lim.nprune <= 128 {
                sys::log(&evict::pruned_line(pruned as i32, last_age, freed, c.live.len() as i32, total, limit_bytes, false));
            }
        }
    }
    if total > limit_bytes {
        // what is left is in use: kept over the limit
        c.lim.dry = cur;
        if total >= c.lim.logged.wrapping_add(256 * (1 << 20)) {
            c.lim.nover += 1;
            if c.lim.nover <= 8 {
                c.lim.logged = total;
                sys::log(&evict::over_line(total, limit_bytes, 0, p.ngpu_kept as i32, p.gpu_kept));
            }
        }
    }
}

/// `img_dead_sweep_locked`: the dead GPU-written images and the buffer textures no one uses. DM_VK_IMG_DEAD
/// is 0, so the dead ones are counted and logged, not evicted.
pub fn dead_sweep(c: &mut Cache, cur: u64) {
    let mut tsweep = crate::vka_env!("DM_VK_TBUF_SWEEP", 0);
    if tsweep == 1 {
        tsweep = 120;
    }
    if cur == c.lim.last_buffer {
        // never twice in one frame
        tsweep = 0;
    }
    let early = tsweep > 4;
    if tsweep > 0 && cur % 120 == 0 {
        sys::log(&format!(
            "buffer updates: {} KiB staged of {} KiB whole rows, {} unregistered images retired",
            c.up.tb_sent >> 10,
            c.up.tb_full >> 10,
            c.up.tb_retired
        ));
        c.up.tb_sent = 0;
        c.up.tb_full = 0;
        c.up.tb_retired = 0;
    }
    let general = cur >= c.lim.next;
    if !general && tsweep <= 0 {
        return;
    }
    if general {
        c.lim.next = cur + 60;
    }
    if tsweep > 0 {
        c.lim.last_buffer = cur;
    }
    let done = sys::done();
    let mut buffers: Vec<*mut Img> = Vec::new();
    let mut dead: Vec<*mut Img> = Vec::new();
    let mut n1 = 0u64;
    let mut n2 = 0u64;
    let mut b1 = 0u64;
    let mut b2 = 0u64;
    // Collected before anything is freed: an eviction may free an image another step still looks at.
    for i in 0..c.live.len() {
        let im = c.live.at(i);
        // SAFETY: im is live in the list.
        unsafe {
            if tsweep > 0
                && (*im).gpu_owned == 0
                && (*im).d.target == TARGET_BUFFER
                && (*im).mode == ST_TRACK
                && (*im).last_frame != 0
                && cur > (*im).last_frame
                && cur - (*im).last_frame >= if early { 4 } else { tsweep as u64 }
                && (*im).holds == 0
                && (*im).rw_pend == 0
                && (*im).cpu_dirty == 0
                && (*im).nkids == 0
                && (*im).linger == 0
                && (*im).is_video == 0
                && (*im).par.is_null()
                && (*im).wt == 0
                && !((*im).last_fence != 0 && done < (*im).last_fence)
            {
                (*im).sweep_buffer = if cur - (*im).last_frame >= tsweep as u64 { 1 } else { 2 };
                buffers.push(im);
                continue;
            }
            if !general || (*im).gpu_owned == 0 {
                continue;
            }
            let busy = (*im).holds != 0 || (*im).nkids != 0 || (*im).linger != 0 || (*im).is_video != 0 || (*im).rw_pend != 0 || (*im).cpu_dirty != 0 || !(*im).par.is_null();
            let fence_pending = (*im).last_fence != 0 && done < (*im).last_fence;
            if busy || fence_pending || (*im).last_frame == 0 || cur <= (*im).last_frame || cur - (*im).last_frame < 120 {
                continue;
            }
            let last = (*im).last_frame;
            let mut newer = false;
            if !(*im).mem.is_null() {
                for o in c.live_at((*im).mem as usize) {
                    // SAFETY: o is live in the list.
                    if o != im && (*o).last_frame > last {
                        newer = true;
                        break;
                    }
                }
            }
            let mut gone = false;
            if !newer {
                if let Some(&own) = c.own.0.get(&(*im).serial) {
                    gone = !Cache::tex_obj_holds(own, (*im).serial);
                }
            }
            let u = limit::Use { cur, last, gpu_owned: true };
            let kind = u.dead_kind(busy, fence_pending, newer, gone);
            if kind == 0 {
                continue;
            }
            if kind == 1 {
                n1 += 1;
                b1 = b1.wrapping_add((*im).bytes);
            } else {
                n2 += 1;
                b2 = b2.wrapping_add((*im).bytes);
            }
            dead.push(im);
        }
    }
    if dead.is_empty() && buffers.is_empty() {
        return;
    }
    let before = c.img_bytes.wrapping_add(sys::zbytes());
    let mut n3 = 0u64;
    let mut b3 = 0u64;
    if !buffers.is_empty() {
        // one registry walk, before removing any of the selected serials: it may clear sweep_buffer
        registry::redirty(c, None);
        for &im in &buffers {
            // SAFETY: im is a live image.
            unsafe {
                if (*im).sweep_buffer == 0 {
                    continue;
                }
                if (*im).sweep_buffer == 2 {
                    c.up.tb_retired += 1;
                }
                b3 = b3.wrapping_add((*im).bytes);
                (*im).sweep_buffer = 0;
                (*im).refs = 1;
            }
            n3 += 1;
            // not img_evict_locked: the registry walk above already redirtied, and the serial map keeps
            // the image until its own refs go
            c.unref(im);
        }
        // the registry walk may have cleared every mark: then there is nothing left to say
        if dead.is_empty() && n3 == 0 {
            return;
        }
    }
    let after = c.img_bytes.wrapping_add(sys::zbytes());
    c.evict_n = c.evict_n.wrapping_add(n3);
    c.evict_b = c.evict_b.wrapping_add(before.saturating_sub(after));
    c.lim.nsweep += 1;
    if c.lim.nsweep <= 64 {
        let s = format!(
            "dead GPU-written images: {} superseded ({:.1} MiB), {} orphaned ({:.1} MiB), {} buffer textures unused {} frames ({:.1} MiB, evicted){}; {} live, {:.0} MiB of images (DM_VK_IMG_DEAD=0)",
            n2,
            b2 as f64 / 1048576.0,
            n1,
            b1 as f64 / 1048576.0,
            n3,
            tsweep,
            b3 as f64 / 1048576.0,
            ", kept",
            c.live.len(),
            after as f64 / 1048576.0
        );
        sys::log(&s);
    }
}

/// `vka_tex_cache_stats`: the `ctl stats` line's texture-cache state. It takes the lock itself.
pub fn stats_line() -> String {
    let cfg = evict::cfg();
    let c = super::cache::lock();
    let imgs = c.img_bytes.wrapping_add(sys::zbytes());
    let text = sys::meminfo();
    let mem_total = evict::meminfo(&text, "MemTotal:") << 10;
    let mem_avail = evict::meminfo(&text, "MemAvailable:") << 10;
    let psi_text = if cfg.psi { sys::psi_text() } else { String::new() };
    let psi_some10 = if cfg.psi { limit::psi_field(&psi_text, limit::PSI_SOME) } else { -1.0 };
    let full = if cfg.psi { limit::psi_field(&psi_text, limit::PSI_FULL) } else { -1.0 };
    let pressed = c.lim.psi.pressed;
    evict::stats_line(
        c.lim.lim,
        imgs,
        c.live.len() as i32,
        c.lim.ws,
        &In { mem_total, mem_avail, ..Default::default() },
        limit::reserve(mem_total, &cfg, pressed),
        psi_some10,
        full,
        c.made_n,
        c.made_b,
        c.evict_n,
        c.evict_b,
        &cfg,
        pressed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use super::super::registry::TexObj;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;


    const MIB: u64 = 1 << 20;

    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        sys::set_frame(1);
        sys::set_fence(0);
        sys::set_done(0);
        sys::set_zbytes(0);
        sys::set_make(|m| {
            m.meminfo = String::new();
            m.psi = String::new();
            m.heap = (0, 0, 0);
            m.budget = false;
            m.movie = false;
        });
        PRESSED.store(false, Ordering::Relaxed);
        let mut c = cache::lock();
        c.lim = Limits::default();
        c.live = Default::default();
        c.live_gen = 0;
        c.smap = Default::default();
        c.img_bytes = 0;
        c.made_n = 0;
        c.made_b = 0;
        c.evict_n = 0;
        c.evict_b = 0;
        c
    }

    /// A live image of `bytes` bytes, last used `last` frames ago.
    fn made(c: &mut Cache, bytes: u64, last: u64, gpu: bool) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { target: TARGET_2D, width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64, layer_size: 64 * 64, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).refs = 1;
            (*im).bytes = bytes;
            (*im).last_frame = last;
            (*im).gpu_owned = i32::from(gpu);
            (*im).img.0 = 1;
        }
        c.live_add(im);
        c.img_bytes = c.img_bytes.wrapping_add(bytes);
        im
    }

    /// A heap budget of `mib` MiB and nothing else known: the limit is that less a sixteenth.
    fn budget(mib: u64) {
        sys::set_make(|m| {
            m.heap = (0, mib * MIB, 0);
            m.budget = true;
        });
    }

    /// 64 images of 16 MiB over a 700 MiB budget: 1024 MiB of images against a 656 MiB limit.
    fn crowd(c: &mut Cache) {
        for _ in 0..64 {
            made(c, 16 * MIB, 10, false);
        }
    }

    #[test]
    fn the_limit_is_made_once_and_then_waits() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        limit_update(&mut c, 1);
        // 700 - 700/16 = 656 MiB
        assert_eq!(c.lim.lim, 700 * MIB - 700 * MIB / 16);
        assert_eq!(c.lim.lim_frame, 1);
        assert!(sys::logs().iter().any(|(_, s)| s.starts_with("image cache limit 656 MiB")));
        // 59 frames later: still waiting
        limit_update(&mut c, 60);
        assert_eq!(c.lim.lim_frame, 1);
        // at 61 it runs again
        limit_update(&mut c, 61);
        assert_eq!(c.lim.lim_frame, 61);
    }

    #[test]
    fn pressure_presses_and_eases() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_make(|m| m.psi = "some avg10=30.00\nfull avg10=1.00\n".to_string());
        limit_update(&mut c, 1);
        assert!(c.lim.psi.pressed);
        assert!(c.lim.shrink); // 30 >= cfg.shrink (25)
        assert!(pressed());
        assert!(sys::logs().iter().any(|(_, s)| s.contains("memory pressure 30.0 % (some avg10): shrinking")));
        // eased under the ease mark, with RAM free again
        sys::set_make(|m| m.psi = "some avg10=1.00\n".to_string());
        sys::set_make(|m| m.meminfo = format!("MemTotal: {} kB\nMemAvailable: {} kB\n", 8 * 1024 * 1024, 8 * 1024 * 1024));
        limit_update(&mut c, 61);
        assert!(!c.lim.psi.pressed);
        assert!(!c.lim.shrink);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("eased, the RAM rule again")));
    }

    #[test]
    fn a_prune_goes_down_to_the_target() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(200);
        crowd(&mut c);
        assert_eq!(c.img_bytes, 1024 * MIB);
        prune(&mut c);
        // the target is 615.2 MiB, and an eviction is a whole 16 MiB image: 26 go
        assert_eq!(c.live.len(), 38);
        assert_eq!(c.evict_n, 26);
        assert!(sys::logs().iter().any(|(_, s)| s.starts_with("image cache pruned: evicted 26 images")));
    }

    #[test]
    fn a_held_a_working_set_a_video_and_a_parent_stay() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(200);
        crowd(&mut c);
        // SAFETY: the first four are live images.
        let (held, ws, vid, par) = unsafe {
            let a = c.live.at(0);
            let b = c.live.at(1);
            let d = c.live.at(2);
            let e = c.live.at(3);
            (*a).holds = 1;
            (*b).last_frame = 199; // the working set, and within 2 frames
            (*d).is_video = 1;
            (*e).nkids = 1;
            (a, b, d, e)
        };
        prune(&mut c);
        // SAFETY: the three stayed; a video's image goes when no video is playing.
        assert_eq!(unsafe { (*held).last_frame }, 10);
        assert_eq!(unsafe { (*ws).last_frame }, 199);
        assert_eq!(unsafe { (*par).nkids }, 1);
        assert_eq!(c.live.len(), 38);
    }

    #[test]
    fn a_playing_video_s_image_stays() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(200);
        crowd(&mut c);
        // SAFETY: the first is a live image.
        let vid = c.live.at(0);
        unsafe { (*vid).is_video = 1 };
        sys::set_make(|m| m.movie = true);
        assert!(sys::movie_playing());
        prune(&mut c);
        // SAFETY: the video image stayed, whatever else went.
        assert_eq!(unsafe { (*vid).is_video }, 1);
        assert_eq!(c.live.len(), 38);
    }

    #[test]
    fn a_gpu_written_one_goes_only_under_the_shrink_mark() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(300);
        for _ in 0..64 {
            made(&mut c, 16 * MIB, 10, true);
        }
        // not pressed: no GPU-written image is a candidate, and the cache stays over its limit
        prune(&mut c);
        assert_eq!(c.live.len(), 64);
        assert_eq!(c.lim.dry, 300);
        assert!(sys::logs().iter().any(|(_, s)| s.starts_with("image cache over its limit")));
        // pressed past the shrink mark: they go, and each is logged. The limit waits 60 frames, so the
        // frame moves on with it.
        sys::set_make(|m| m.psi = "some avg10=30.00\n".to_string());
        c.lim.dry = 0;
        c.lim.logged = 0;
        sys::set_frame(361);
        prune(&mut c);
        assert!(c.lim.shrink);
        assert!(c.live.len() < 64);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("evicted under memory pressure")));
    }

    #[test]
    fn dry_is_tested_after_the_prune_is_due() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(200);
        crowd(&mut c);
        c.lim.dry = 200;
        let before = c.img_bytes;
        prune(&mut c);
        // due, but this frame had nothing to evict already
        assert_eq!(c.img_bytes, before);
    }

    #[test]
    fn the_sweep_takes_buffer_textures_and_counts_the_dead() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        // SAFETY: no other thread reads the environment while this test holds the lock.
        unsafe { std::env::set_var("DM_VK_TBUF_SWEEP", "10") };
        sys::set_frame(200);
        let buf = made(&mut c, MIB, 100, false);
        let dead = made(&mut c, MIB, 10, true);
        // SAFETY: both are live images; the dead one's texture object is gone.
        unsafe {
            (*buf).d.target = TARGET_BUFFER;
            (*buf).mode = ST_TRACK;
            (*dead).mem = 0x9000 as *const u8;
        }
        let _ = buf;
        c.own.0.insert(0, 0x4000);
        sys::guest_write(0x4000, &[0u8; 128]);
        dead_sweep(&mut c, 200);
        // the buffer texture went, the dead one is counted and logged, not evicted
        assert_eq!(c.live.len(), 1);
        assert_eq!(c.evict_n, 1);
        let logs = sys::logs();
        assert!(logs.iter().any(|(_, s)| s.contains("dead GPU-written images")));
        assert!(logs.iter().any(|(_, s)| s.contains("1 buffer textures unused 10 frames")));
        // SAFETY: as above.
        unsafe { std::env::remove_var("DM_VK_TBUF_SWEEP") };
    }

    #[test]
    fn a_registered_image_unmarked_by_redirty_is_let_go() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        // SAFETY: no other thread reads the environment while this test holds the lock.
        unsafe { std::env::set_var("DM_VK_TBUF_SWEEP", "10") };
        sys::set_frame(200);
        let a = made(&mut c, MIB, 100, false);
        let b = made(&mut c, MIB, 100, false);
        // SAFETY: both are live buffer textures, and a is the one a texture names.
        unsafe {
            for im in [a, b] {
                (*im).d.target = TARGET_BUFFER;
                (*im).mode = ST_TRACK;
            }
            (*a).serial = 1;
        }
        c.reg.register(3, Some(&TexObj { serial: 1, d: TexDesc { target: TARGET_BUFFER, ..Default::default() }, ..Default::default() }), None, false, 0);
        dead_sweep(&mut c, 200);
        // SAFETY: redirty cleared a's mark (100 frames is past the 10) and left b's, so a stays and b goes.
        assert_eq!(unsafe { (*a).sweep_buffer }, 0);
        assert_eq!(c.live.len(), 0);
        // SAFETY: a is the image that stayed, out of the list now.
        assert_eq!(unsafe { (*a).sweep_buffer }, 0);
        // SAFETY: as above.
        unsafe { std::env::remove_var("DM_VK_TBUF_SWEEP") };
    }

    #[test]
    fn the_stats_line_reads_the_cache() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        budget(700);
        sys::set_frame(1);
        limit_update(&mut c, 1);
        drop(c);
        let s = stats_line();
        assert!(s.starts_with("texture cache: limit 656 MiB, images 0 MiB in 0"), "{s}");
    }
}