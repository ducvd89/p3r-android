//! Texture follow's counters and its one line per summary window (`vka_tex.c` 3325-3352): the decisions per
//! frame, with the costs they bring (the dirty tracker's write faults and mprotect work, upload bytes), so
//! the A/B arms compare line by line.
//!
//! The previous values live in a mutex of this module's own, taken after the cache's lock is let go. The
//! other modules' numbers are asked before the cache's lock, as in the C.

use super::cache;
use super::rules;
use super::sys;
use super::whole;
use super::writes::Step;
use crate::gfx::dirty;
use std::sync::Mutex;

/// The previous values (`vka_tex_follow_line`'s statics), under this module's lock alone.
struct Prev {
    c: [u64; Step::N],
    fa: u64,
    mc: u64,
    mp: u64,
    mn: u64,
    ub: u64,
    fm: u64,
    open: [u64; 4],
    frame: u64,
}

static PREV: Mutex<Prev> = Mutex::new(Prev { c: [0; Step::N], fa: 0, mc: 0, mp: 0, mn: 0, ub: 0, fm: 0, open: [0; 4], frame: 0 });

/// `nvn_tex_follow_counts`: the rule's counters, cumulative.
pub fn counts() -> [u64; Step::N] {
    cache::lock().tf_n
}

/// `vka_tex_follow_line`: one line per summary window while the rule is on. The line is written only from
/// the second call on, and only when the frame grew; the profile keys print as 0 (they are not ported).
pub fn line(frame: u64) {
    let m = rules::follow_mode(i32::from(sys::tex_follow()));
    let kf = false;
    let kd = false;
    if m == 0 && !kf && !kd {
        return;
    }
    // the other modules' numbers, asked BEFORE the cache's lock
    let mut fa = 0u64;
    let mut pr = 0u64;
    // SAFETY: the caller's out parameters.
    unsafe { dirty::nvn_dirty_stats(&mut fa, &mut pr) };
    let mut mc = 0u64;
    let mut mp = 0u64;
    let mut mn = 0u64;
    // SAFETY: the caller's out parameters.
    unsafe { dirty::nvn_dirty_mp_stats(&mut mc, &mut mp, &mut mn) };
    let (fl, fm) = sys::ft_stats();
    let ub = whole::bytes();
    let mut c = cache::lock();
    let mut sorts: Vec<_> = c.up.sorts.drain().collect();
    let cnt = c.tf_n;
    let ngw = c.tfgw.len();
    let open = [c.up.open_checks, c.up.open_bytes, c.up.open_ticks, c.up.open_changed];
    let mut nopen = 0i32;
    let mut ntrk = 0i32;
    let mut ntf = 0i32;
    for i in 0..c.live.len() {
        // SAFETY: the image is live in the list.
        let im = unsafe { &*c.live.at(i) };
        if im.track != 0 && im.gpu_owned == 0 {
            ntrk += 1;
            ntf += im.tf as i32;
            nopen += im.open as i32;
        }
    }
    drop(c);
    if !sorts.is_empty() {
        sorts.sort_by_key(|s| std::cmp::Reverse(s.1.1));
        let s: Vec<String> = sorts.iter().take(12).map(|((t, f, n, first), (k, b))| format!("target {t} format {f:#x} {n} bytes{}: {k} times, {:.1} MB", if *first { " first" } else { " again" }, *b as f64 / 1048576.0)).collect();
        sys::log(&format!("uploads since the last line, most first: {}", s.join("; ")));
    }
    let mut p = PREV.lock().unwrap_or_else(|e| e.into_inner());
    if p.frame != 0 && frame > p.frame {
        let nf = (frame - p.frame) as f64;
        let d = |i: usize| (cnt[i].wrapping_sub(p.c[i])) as f64 / nf;
        sys::log(&format!(
            "texture follow up to frame {frame}: mode {m} (profile keys flush {} dirty {}, in force {} / {}); per frame: first uses tracked {:.2} by a key, {:.2} by the rule ({:.2} empty), declined over GPU content {:.2}; flushes marked {:.2} (registered {fl}; rule: before first use {:.2}, after {:.2}, declined {:.2}); rule re-uploads {:.2}, declined after a GPU write {:.2}; write faults {:.1}, mprotect calls {:.1} pages {:.1} ms {:.3}; uploads {:.2} MB; tracked images {ntrk} ({ntf} by the rule), GPU-written ranges {ngw}; open images {nopen}: {:.1} checks, {:.2} MB hashed in {:.3} ms, {:.2} changed",
            kf as i32,
            kd as i32,
            rules::follow_key(m, kf) as i32,
            rules::follow_key(m, kd) as i32,
            d(Step::FirstKey as usize),
            d(Step::First as usize),
            d(Step::FirstEmpty as usize),
            d(Step::FirstGpu as usize),
            (fm.wrapping_sub(p.fm)) as f64 / nf,
            d(Step::FlushNew as usize),
            d(Step::FlushRedo as usize),
            d(Step::FlushGpu as usize),
            d(Step::Reup as usize),
            d(Step::SkipGpu as usize),
            (fa.wrapping_sub(p.fa)) as f64 / nf,
            (mc.wrapping_sub(p.mc)) as f64 / nf,
            (mp.wrapping_sub(p.mp)) as f64 / nf,
            (mn.wrapping_sub(p.mn)) as f64 / 1e6 / nf,
            (ub.wrapping_sub(p.ub)) as f64 / 1048576.0 / nf,
            (open[0].wrapping_sub(p.open[0])) as f64 / nf,
            (open[1].wrapping_sub(p.open[1])) as f64 / 1048576.0 / nf,
            (open[2].wrapping_sub(p.open[2])) as f64 * super::tracked::tick_ms() / nf,
            (open[3].wrapping_sub(p.open[3])) as f64 / nf,
        ));
    }
    p.c = cnt;
    p.fa = fa;
    p.mc = mc;
    p.mp = mp;
    p.mn = mn;
    p.ub = ub;
    p.fm = fm;
    p.open = open;
    p.frame = frame;
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::sys;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// The line is written only from the second call on, and only when the frame grew; the keys print 0.
    #[test]
    fn the_line_comes_only_from_the_second_call_when_the_frame_grew() {
        let _g = guard();
        *PREV.lock().unwrap_or_else(|e| e.into_inner()) = Prev { c: [0; Step::N], fa: 0, mc: 0, mp: 0, mn: 0, ub: 0, fm: 0, open: [0; 4], frame: 0 };
        sys::take_logs();
        line(5);
        assert!(sys::logs().is_empty(), "the first call writes no line");
        line(5);
        assert!(sys::logs().is_empty(), "a frame that did not grow writes no line");
        line(9);
        let logs = sys::logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].1.contains("texture follow up to frame 9"), "{}", logs[0].1);
        assert!(logs[0].1.contains("profile keys flush 0 dirty 0, in force 0 / 0"), "{}", logs[0].1);
    }
}