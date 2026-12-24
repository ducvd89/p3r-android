//! The present (`nvnQueuePresentTexture`).
//!
//! A present only enqueues and returns at once: this frame's display time is scheduled by the pacer, and
//! the texture can be acquired again only at "display time + one period", which blocks the acquire. Many
//! lines of the C read values taken before `dump_frame` raises the frame count, so the frame is read once
//! here and used throughout.
//!
//! Not ported, and why: the frame step (`dm_fps_state` is NULL), DM_TEST_PRESENT_LAG (not set in the
//! product), DM_MARK_DRAWS (a test timing switch), `pc_log` and `shp_report` (pool and shader-pool
//! censuses), `cs_dump` (the command-memory dump), the memory watchdog (DM_MEM_CAP_DEFAULT_GB is 0),
//! `trow` / `srow` / `slow_emit` (DM_NVN_TSV and DM_SLOWFRAME), the display-link tick rows (no display
//! link on Android) and the per-frame CPU and file rows, which the C itself takes only when DM_NVN_TSV is
//! on.

use super::obj::{Queue, Win};
use super::window;
use super::{mtl, stats, sync};
use crate::gfx::nvn::pace::Pacer;
use std::ffi::{c_char, c_int};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// C's `snprintf` into a buffer of `max` bytes: at most `max - 1` bytes of text.
fn cut(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max.saturating_sub(1));
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// The bytes up to the first NUL of a buffer C filled.
fn nul(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

/// What one present carries over to the next: the frame's boundaries, the rings the summary reads and the
/// counters the deltas are taken from. Only the thread that presents touches it, as the C's statics are.
#[derive(Default)]
struct Present {
    prev_in: u64,
    prev_out: u64,
    lib: u64,
    pso: u64,
    lib_ns: u64,
    pso_ns: u64,
    up: u64,
    rup: u64,
    up_bytes: u64,
    hy: u64,
    /// The long-frame ring.
    lf: Vec<stats::LfRec>,
    /// `lf_attr`'s previous readings, and whether the first frame has been taken.
    ath: libc::pthread_t,
    acpu: u64,
    aproc: u64,
    amaj: u64,
    amin: u64,
    afo: u64,
    afr: u64,
    afb: u64,
    afa: u64,
    ainit: bool,
}

static PRESENT: OnceLock<Mutex<Present>> = OnceLock::new();

fn present_ref() -> &'static Mutex<Present> {
    PRESENT.get_or_init(|| Mutex::new(Present { lf: vec![stats::LfRec::default(); stats::LFN], ..Default::default() }))
}

/// `nvnQueuePresentTexture`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueuePresentTexture(_q: *mut Queue, w: *mut Win, idx: c_int) {
    // SAFETY: w is the window object the game gave.
    let mut p = lock(present_ref());
    unsafe {
        let o = &mut *w;
        o.presents = o.presents.wrapping_add(1);
        mtl::fps_lock_tick();
        mtl::ue_cvar_tick();
        window::present_cfg_pub(o.interval);
        super::lifecycle::gfx_enter();
        let t0 = mtl::now();
        let ok = idx >= 0 && (idx as usize) < o.ntex.max(0) as usize && idx < 4;
        if ok {
            let t = o.tex[idx as usize];
            let crop = o.crop;
            mtl::set_present_origin_lower_left(o.origin_ll);
            let period = window::present_period_pub(o.interval, mtl::now());
            let tk = mtl::present(t, period as f64 / 1e9, crop.as_ptr());
            o.ticket[idx as usize] = tk;
            o.pfence[idx as usize] = mtl::last_fence();
            stats::state().pres_tk[(o.presents % 16) as usize] = tk;
        } else {
            stats::state().pres_tk[(o.presents % 16) as usize] = 0;
        }
        super::lifecycle::gfx_leave();
        stats::NVN_NS.fetch_add(mtl::now().wrapping_sub(t0), Relaxed);
        let f = stats::dm_nvn_frame_count();
        if p.prev_in != 0 {
            let fr = (t0.wrapping_sub(p.prev_in)) as f64 / 1e6;
            let wk = (t0.wrapping_sub(p.prev_out)) as f64 / 1e6;
            let nv = (stats::NVN_NS.swap(0, Relaxed) as f64) / 1e6;
            stats::tw_push(0, fr);
            stats::tw_push(1, wk);
            stats::tw_push(2, nv);
            let sync_ms = (sync::SYNC_NS.swap(0, Relaxed) as f64) / 1e6;
            let (lib, pso) = mtl::create_stats();
            let up_ms = (mtl::upload_ns_take() as f64) / 1e6;
            // The long-frame record: this frame's items are stored now and judged 8 frames later, once
            // the GPU time has arrived.
            let (lns, pns) = mtl::create_ns();
            let (up, rup) = mtl::pkg_stats();
            let ub = mtl::upload_bytes();
            let (hy, _, _) = mtl::hybrid_stats();
            // The deltas are taken from the previous frame's readings before the record is written.
            let (plib, ppso, plns, ppns, pup, prup, pub_, phy) = (p.lib, p.pso, p.lib_ns, p.pso_ns, p.up, p.rup, p.up_bytes, p.hy);
            let ex = lf_attr(&mut p, f, sync_ms);
            let r = &mut p.lf[f as usize % stats::LFN];
            r.f = f;
            r.fr = fr;
            r.nv = nv;
            r.t_s = (mtl::now().wrapping_sub(mtl::t0_ns())) as f64 / 1e9;
            r.pso = pso.wrapping_sub(ppso) as u32;
            r.lib = lib.wrapping_sub(plib) as u32;
            r.make_ms = (lns.wrapping_sub(plns) + pns.wrapping_sub(ppns)) as f64 / 1e6;
            r.up = up.wrapping_sub(pup) as u32;
            r.rup = rup.wrapping_sub(prup) as u32;
            r.up_mb = (ub.wrapping_sub(pub_)) as f64 / 1_048_576.0;
            r.up_ms = up_ms;
            r.hy = hy.wrapping_sub(phy) as u32;
            r.ex = ex;
            p.lib_ns = lns;
            p.pso_ns = pns;
            p.up = up;
            p.rup = rup;
            p.up_bytes = ub;
            p.hy = hy;
            p.lib = lib;
            p.pso = pso;
        } else {
            stats::NVN_NS.store(0, Relaxed);
        }
        stats::ACQ_WAIT_NS.store(0, Relaxed);
        stats::PQ_WAIT_NS.store(0, Relaxed);
        if f >= 8 {
            let g = mtl::gpu_ms(f - 8);
            if g >= 0.0 {
                stats::tw_push(3, g);
            }
            let r = &p.lf[(f - 8) as usize % stats::LFN];
            if let Some(line) = stats::long_frame_line(r, &mut stats::state(), g, f - 8) {
                mtl::longframe_note(cut(&line, 1600));
            }
        }
        p.prev_in = t0;
    }
    // dump_frame: the frame count and the crash watchdog's note of progress.
    stats::frame_tick();
    let frame = stats::dm_nvn_frame_count();
    mtl::vi_frame_queued(frame);
    if frame % stats::TWIN as u64 == 0 {
        stats::tsummary(frame);
    }
    mtl::set_frame(frame);
    // SAFETY: w is the window object the game gave, and no guard of this module is alive across it.
    unsafe {
        let o = &mut *w;
        let mut period = window::present_period_pub(o.interval, mtl::now());
        let now = mtl::now();
        let hold = window::present_itv_pub(o.interval) as u8;
        // The slots are whole refreshes of the panel as measured, not sixtieths of a second on the host's
        // clock. Only when the game may go on changes: the period it is told stays.
        let nominal = period;
        period = mtl::panel_tick(period);
        {
            let mut s = stats::state();
            s.hold_ring[(o.presents % 16) as usize] = hold;
            s.pace_nominal = nominal;
            s.pace_tick = period;
        }
        let mut pc = Pacer { target: o.pace };
        let slot = now.wrapping_add(pc.step(now, period));
        o.pace = pc.target;
        if idx >= 0 && idx < 4 {
            o.avail[idx as usize] = if period != 0 { slot.wrapping_add(period) } else { 0 };
        }
        if o.presents > 9 {
            let n = o.presents - 8;
            let (a, b) = {
                let s = stats::state();
                (mtl::presented_time(s.pres_tk[(n % 16) as usize]), mtl::presented_time(s.pres_tk[((n - 1) % 16) as usize]))
            };
            let iv = if a < 0.0 { -1.0 } else if a > 0.0 && b > 0.0 { (a - b) * 1e3 } else { 0.0 };
            stats::state().record_present(n, iv);
        }
    }
    p.prev_out = mtl::now();
}

/// `lf_attr`: what the frame's thread waited for and what else ran, so a long frame with no new pipeline,
/// no upload and no GPU time names its cause.
fn lf_attr(p: &mut Present, f: u64, sync_ms: f64) -> String {
    let c = mtl::thread_cpu_ns();
    let th = mtl::self_thread();
    let (pc, maj, min) = mtl::proc_cpu_and_faults();
    let (fo, frd, fb) = mtl::fs_time();
    let (fa, _) = mtl::dirty_stats();
    let mut be = [0u8; 640];
    mtl::frame_extra(f, be.as_mut_ptr().cast::<c_char>(), be.len());
    let be = nul(&be);
    let out = if p.ainit {
        format!(
            "; waits: GPU fences {sync_ms:.1}, acquire {:.1}; this thread's CPU {:.1}, process CPU {:.1}; page faults {} major / {} minor; files: read {:.1} MB {:.1} ms, opens {:.1} ms; write faults {}{sep}{be}",
            (stats::ACQ_WAIT_NS.load(Relaxed) + stats::PQ_WAIT_NS.load(Relaxed)) as f64 / 1e6,
            if th == p.ath { (c.wrapping_sub(p.acpu)) as f64 / 1e6 } else { -1.0 },
            (pc.wrapping_sub(p.aproc)) as f64 / 1e6,
            maj.wrapping_sub(p.amaj),
            min.wrapping_sub(p.amin),
            (fb.wrapping_sub(p.afb)) as f64 / 1_048_576.0,
            (frd.wrapping_sub(p.afr)) as f64 / 1e6,
            (fo.wrapping_sub(p.afo)) as f64 / 1e6,
            fa.wrapping_sub(p.afa),
            sep = if be.is_empty() { "" } else { "; " },
        )
    } else {
        String::new()
    };
    p.ath = th;
    p.acpu = c;
    p.aproc = pc;
    p.amaj = maj;
    p.amin = min;
    p.afo = fo;
    p.afr = frd;
    p.afb = fb;
    p.afa = fa;
    p.ainit = true;
    cut(&out, 1100).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj;

    fn win() -> Win {
        Win {
            magic: obj::MAGIC_WIN,
            native: std::ptr::null_mut(),
            ntex: 0,
            interval: 1,
            next: 0,
            crop: [0; 4],
            tex: [std::ptr::null_mut(); 4],
            presents: 0,
            avail: [0; 4],
            pace: 0,
            ticket: [0; 4],
            pfence: [0; 4],
            origin_ll: 0,
        }
    }

    #[test]
    fn a_present_enqueues_the_texture_and_sets_its_slot_time() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        mtl::set_now(1_000_000);
        stats::reset();
        let mut w = win();
        w.ntex = 2;
        // SAFETY: the test's window.
        unsafe { nvnQueuePresentTexture(std::ptr::null_mut(), &raw mut w, 0) };
        assert_eq!(w.presents, 1);
        assert!(w.ticket[0] != 0);
        // The slot is now + the period, and the period is one sixtieth of a second at 60 Hz.
        assert_eq!(w.avail[0], 1_000_000 + 16_666_666);
        assert!(mtl::calls().contains(&mtl::Call::PresentOrigin(0)));
        // An index outside the swap chain presents nothing and leaves the slot alone.
        mtl::clear();
        // SAFETY: the test's window.
        unsafe { nvnQueuePresentTexture(std::ptr::null_mut(), &raw mut w, 5) };
        assert_eq!(w.avail[0], 1_000_000 + 16_666_666);
        assert!(!mtl::calls().iter().any(|c| matches!(c, mtl::Call::Present(_, _, _))));
    }

    #[test]
    fn the_pacer_keeps_the_phase_and_the_slot_moves_by_the_period() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        stats::reset();
        let mut w = win();
        w.ntex = 1;
        // SAFETY: the test's window.
        unsafe {
            mtl::set_now(1_000_000);
            nvnQueuePresentTexture(std::ptr::null_mut(), &raw mut w, 0);
            let first = w.avail[0];
            // The next present is on time: its slot is one period after the first.
            mtl::set_now(2_000_000);
            nvnQueuePresentTexture(std::ptr::null_mut(), &raw mut w, 0);
            assert_eq!(w.avail[0], first + 16_666_666);
        }
    }

    #[test]
    fn the_on_screen_interval_is_read_eight_presents_back_by_its_ticket() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        stats::reset();
        let mut w = win();
        w.ntex = 1;
        // SAFETY: the test's window.
        unsafe {
            for i in 0..10 {
                mtl::set_now(i as u64 * 1_000_000);
                nvnQueuePresentTexture(std::ptr::null_mut(), &raw mut w, 0);
            }
        }
        // Ten presents: the tenth reads the tickets of presents 2 and 1, both 0 so far, so no interval.
        let s = stats::state();
        assert_eq!(s.presn, 1);
        assert_eq!(s.pres_iv[0], 0.0);
    }
}