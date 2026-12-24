//! The window and the acquire.
//!
//! A window keeps the swap chain's textures, the interval the game sets, its own crop and the origin the
//! device had when it was initialized. The acquire is where vsync is waited for, not the present: the game
//! often calls present while holding a lock, and a real device's NVN blocks the acquire when every texture
//! of the swap chain is waiting for display.
//!
//! Not ported, and why: the display link and the present snapshots (`mtl_link_active`, `mtl_snap_on` and
//! `mtl_link_rate` are 0 on Android, so `link_wait` and its two branches never run), the deterministic
//! clock (`dm_detclock_enabled` is 0) and the frame step's hold `g_fs_k` (always 0, so `present_itv` and
//! `nvn_game_fps` take their other branch).

use super::obj::{origin, Dev, Tex, Win, WinBuilder, MAGIC_WIN};
use super::{mtl, stats};
use std::ffi::{c_int, c_uint, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// `NVN_WINDOW_ACQUIRE_TEXTURE_RESULT_SUCCESS`.
pub const ACQUIRE_SUCCESS: u32 = 0;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// C's `%#x` / `%#llx`: `0x...`, and a plain `0` for zero.
fn hex(v: u64) -> String {
    if v == 0 { String::from("0") } else { format!("{v:#x}") }
}

// ---- the FPSLocker interval mode ----

/// `fpslocker_window_interval`: FPSLocker's interval mode changes the window state as well as the pacing.
/// The interval is always 1 in it.
fn fpslocker_window_interval() -> bool {
    crate::env::get("DM_FPSLOCKER_INTERVAL").as_deref() == Some("1")
}

// ---- the builder ----

/// `nvnWindowBuilderSetDefaults`: the device's defaults, kept with the device the builder was given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetDefaults(b: *mut WinBuilder) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        let dev = (*b).dev;
        *b = WinBuilder::default();
        (*b).dev = dev;
        (*b).interval = 1;
    }
}

/// `nvnWindowBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetDevice(b: *mut WinBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnWindowBuilderSetNativeWindow`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetNativeWindow(b: *mut WinBuilder, w: *mut c_void) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).native = w };
}

/// `nvnWindowBuilderSetTextures`: at most four, as `win_builder_t` holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetTextures(b: *mut WinBuilder, n: c_int, t: *const *mut Tex) {
    // SAFETY: b is the builder the game gave, and t holds n textures when n is in range.
    unsafe {
        let mut n = n;
        if n < 0 || n > 4 {
            crate::log!("[RED] WindowBuilderSetTextures count {n}");
            n = if n < 0 { 0 } else { 4 };
        }
        (*b).ntex = n;
        for i in 0..n as usize {
            (*b).tex[i] = *t.add(i as usize);
        }
    }
}

/// `nvnWindowBuilderSetPresentInterval`: 1 in the FPSLocker interval mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderSetPresentInterval(b: *mut WinBuilder, v: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).interval = if fpslocker_window_interval() { 1 } else { v };
    }
}

/// `nvnWindowBuilderGetPresentInterval`: what SetPresentInterval stored, which is already 1 when an
/// FPSLocker row owns the interval.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowBuilderGetPresentInterval(b: *const WinBuilder) -> c_int {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).interval }
}

// ---- the window ----

/// `nvnWindowInitialize`: the window keeps the origin the device had, for the orientation of its presents.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowInitialize(w: *mut Win, b: *const WinBuilder) -> c_uint {
    // SAFETY: w is the window object and b the builder the game filled.
    unsafe {
        let s = &*b;
        let o = &mut *w;
        *o = Win {
            magic: MAGIC_WIN,
            native: s.native,
            ntex: s.ntex,
            interval: if fpslocker_window_interval() { 1 } else { s.interval },
            next: 0,
            crop: [0; 4],
            tex: s.tex,
            presents: 0,
            avail: [0; 4],
            pace: 0,
            ticket: [0; 4],
            pfence: [0; 4],
            origin_ll: i32::from(s.dev.is_null() || (*s.dev).origin == origin::LOWER_LEFT),
        };
        for i in 0..o.ntex.max(0) as usize {
            if !o.tex[i].is_null() {
                mtl::xv_window_tex((*o.tex[i]).serial);
            }
        }
        let (w, h, f) = if o.ntex > 0 && !o.tex[0].is_null() {
            (i64::from((*o.tex[0]).d.width), i64::from((*o.tex[0]).d.height), (*o.tex[0]).d.format as u32)
        } else {
            (0, 0, 0)
        };
        crate::log!(
            "[nvn] WindowInitialize swap chain {} textures, interval {}, first {}x{} format {}",
            o.ntex,
            o.interval,
            w,
            h,
            hex(f as u64)
        );
    }
    1
}

/// `nvnWindowGetPresentInterval`: 1 in the FPSLocker interval mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowGetPresentInterval(w: *const Win) -> c_int {
    // SAFETY: w is the window object the game gave.
    let itv = unsafe { (*w).interval };
    if fpslocker_window_interval() { 1 } else { itv }
}

/// `nvnWindowSetPresentInterval`: 1 in the FPSLocker interval mode, and one line when it changes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowSetPresentInterval(w: *mut Win, v: c_int) {
    // SAFETY: w is the window object the game gave.
    unsafe {
        let mut v = v;
        if fpslocker_window_interval() {
            v = 1;
        }
        if (*w).interval != v {
            // (The C named the caller too, but the thunk's stack switch hid it: always "?+0".)
            crate::log!("[nvn] the game sets present interval {} → {}", (*w).interval, v);
        }
        (*w).interval = v;
    }
}

/// `nvnWindowSetCrop`: one line when it changes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowSetCrop(w: *mut Win, x: c_int, y: c_int, ww: c_int, hh: c_int) {
    // SAFETY: w is the window object the game gave.
    unsafe {
        let o = &mut *w;
        let v = [x, y, ww, hh];
        if o.crop != v {
            crate::log!("[nvn] WindowCrop {x},{y} {ww}x{hh}");
        }
        o.crop = v;
    }
}

/// `NVNrectangle`.
#[repr(C)]
pub struct Rect {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

/// `nvnWindowGetCrop`: before any SetCrop it is the whole first texture, as NVN starts it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowGetCrop(w: *const Win, r: *mut Rect) {
    // SAFETY: w is the window object and r the caller's rectangle.
    unsafe {
        let o = &*w;
        if o.crop[2] > 0 && o.crop[3] > 0 {
            (*r).x = o.crop[0];
            (*r).y = o.crop[1];
            (*r).width = o.crop[2];
            (*r).height = o.crop[3];
            return;
        }
        let (w, h) = if o.ntex > 0 && !o.tex[0].is_null() {
            (i64::from((*o.tex[0]).d.width), i64::from((*o.tex[0]).d.height))
        } else {
            (0, 0)
        };
        (*r).x = 0;
        (*r).y = 0;
        (*r).width = w as c_int;
        (*r).height = h as c_int;
    }
}

// ---- the presentation cap and the interval ----

/// `g_present_cap` / `g_present_gen`: the cap presentation follows, and the generation it was read for.
#[derive(Clone, Copy)]
pub struct Cap {
    v: c_int,
    generation: c_int,
}

impl Cap {
    /// The C's `g_present_cap = -1, g_present_gen`: no cap read yet.
    pub const NONE: Cap = Cap { v: -1, generation: 0 };

    /// `fps_present_cap`: the cap of the target, 0 when the game's own interval stays.
    ///
    /// The frame step is not here (`dm_fps_state` is NULL). A cap this main has neither a frame step nor an
    /// engine frame limit the host writes that fixes the rate is not applied: the game's own interval
    /// stays, or a fixed-step game presented at a cap it does not step by runs fast or slow.
    ///
    /// `target` and `engine` are asked only when the generation moved.
    pub fn update(&mut self, generation: c_int, target: impl FnOnce() -> c_int, engine: impl FnOnce() -> bool) -> c_int {
        if self.v < 0 || generation != self.generation {
            let first = self.v < 0;
            self.generation = generation;
            let target = target();
            self.v = if target > 0 && target <= 60 && 60 % target == 0 { target } else { 0 };
            if self.v != 0 && !engine() {
                crate::log!(
                    "[nvn] present cap {} fps not applied: this main has neither a frame step nor an engine frame limit the host writes that fixes the rate, so the game's own present interval stays",
                    self.v
                );
                self.v = 0;
            } else if !first {
                crate::log!(
                    "[nvn] present cap now {}{}",
                    self.v,
                    if self.v != 0 { " fps" } else { " (the game's own interval)" }
                );
            }
        }
        self.v
    }
}

static CAP: Mutex<Cap> = Mutex::new(Cap::NONE);

/// `fps_present_cap`, on the shared cap.
pub fn fps_present_cap() -> c_int {
    let generation = mtl::fps_target_gen();
    lock(&CAP).update(generation, mtl::fps_target_of, mtl::fps_lock_engine)
}

/// `g_game_itv` and `g_itv2_since`: the interval the game sets now, and when its run of intervals of 2 or
/// more started (0: it is 1 now). Written by the acquire and the present, read by `nvn_game_fps`.
static GAME_ITV: Mutex<c_int> = Mutex::new(1);
static ITV2_SINCE: AtomicU64 = AtomicU64::new(0);

/// `g_hz` and `g_display_mode`: the present tick and the interval mode, read once.
static CFG: OnceLock<(c_int, bool)> = OnceLock::new();

/// `present_cfg`: the interval mode comes from the game profile; the environment overrides it, and can
/// override the fixed 60 Hz.
fn present_cfg(interval: c_int) -> (c_int, bool) {
    if let Some(c) = CFG.get() {
        return *c;
    }
    let scr = mtl::display_hz();
    let e = crate::env::get("DM_PRESENT_HZ");
    let hz = e.as_ref().map_or(60, |v| crate::env::atoi(v));
    if hz == 0 {
        crate::log!("[nvn] [WARNING] DM_PRESENT_HZ=0: frame rate uncapped, frame pacing unlike the device, UI logic may drift (for profiling only, not for verdicts / cross-checks)");
    }
    let m = crate::env::get("DM_PRESENT_INTERVAL");
    let display = m.as_deref() == Some("display");
    let c = *CFG.get_or_init(|| (hz, display));
    crate::log!(
        "[nvn] present tick {} Hz, interval mode {} ({}; present interval set by the game {}; {})",
        c.0,
        if c.1 { "display (one frame per tick, a cut)" } else { "game (original semantics)" },
        if m.is_some() { "DM_PRESENT_INTERVAL" } else { "game profile present_interval" },
        interval,
        if scr > 0 { "window, fixed 60 Hz" } else { "no window, fixed 60 Hz" }
    );
    c
}

/// `present_itv`: the vsyncs per frame that presentation follows.
pub fn present_itv(interval: c_int, display_mode: bool, cap: c_int) -> c_int {
    if cap != 0 {
        // The frame step's hold is never set here, so the cap's own vsyncs decide.
        60 / cap
    } else if display_mode {
        1
    } else if interval > 0 {
        interval
    } else {
        1
    }
}

/// `present_itv` with the cap and the interval mode as they are.
pub fn present_itv_pub(interval: c_int) -> c_int {
    let (_, display) = present_cfg(interval);
    present_itv(interval, display, fps_present_cap())
}

/// `present_period`, for the present.
pub fn present_period_pub(interval: c_int, now: u64) -> u64 {
    present_period(interval, now)
}

/// `present_cfg`, for the present.
pub fn present_cfg_pub(interval: c_int) {
    present_cfg(interval);
}

/// `present_period`'s arithmetic: the interval's ns at a tick of `hz`, 0 when there is no tick.
pub fn period_ns(itv: c_int, hz: c_int) -> u64 {
    if hz > 0 { (itv as u64).wrapping_mul(1_000_000_000) / hz as u64 } else { 0 }
}

/// `present_period`: the ns between two presents, and the start of the game's run of intervals of 2 or
/// more.
fn present_period(interval: c_int, now: u64) -> u64 {
    let (hz, display) = present_cfg(interval);
    let want = if interval > 0 { interval } else { 1 };
    {
        let mut g = lock(&GAME_ITV);
        let was = *g;
        if want != was {
            *g = want;
            if want < 2 {
                ITV2_SINCE.store(0, Relaxed);
            } else if was < 2 {
                // | 1: the start is never 0.
                ITV2_SINCE.store(now | 1, Relaxed);
            }
        }
    }
    period_ns(present_itv(interval, display, fps_present_cap()), hz)
}

/// `nvn_game_fps`: the frame rate the game itself asks for, which the graphics layer sets the display link
/// from. 30 when the interval has been 2 or more for a full second, otherwise 60.
#[unsafe(no_mangle)]
pub extern "C" fn nvn_game_fps() -> c_int {
    let c = fps_present_cap();
    if c != 0 {
        return c;
    }
    // A present tick of 0 and the display mode do not follow the game's interval.
    let follows = CFG.get().is_some_and(|&(hz, display)| hz > 0 && !display);
    let s = ITV2_SINCE.load(Relaxed);
    if follows && s != 0 && mtl::now().wrapping_sub(s) >= 1_000_000_000 { 30 } else { 60 }
}

// ---- the declared real-time computation ----

/// The declared period, so a change is declared once.
static RT_PERIOD: AtomicU64 = AtomicU64::new(0);
/// The CPU time asked for each period. The C's re-declaration from the thread's measured time never ran:
/// it waits for a first declaration that nothing makes.
const RT_COMP_NS: u64 = 2_000_000;

/// `set_time_constraint`: the thread joins the replay's ADPF performance hint session at display priority.
fn set_time_constraint(period_ns: u64) {
    static ONCE: AtomicBool = AtomicBool::new(false);
    mtl::perf_time_constraint(period_ns, RT_COMP_NS);
    if !ONCE.swap(true, Relaxed) {
        crate::log!(
            "[nvn] present thread: ADPF performance hint session and display priority in place of the time-constraint policy (period {:.3} ms, computation {:.3} ms asked)",
            period_ns as f64 / 1e6,
            RT_COMP_NS as f64 / 1e6
        );
    }
}

// ---- the pacing sleep ----

/// `sleep_until_ns`: an absolute time on the monotonic clock. A pacing sleep is a native wait of the
/// game's thread, as an HLE's condition wait is, so a stop of all threads need not wait it out.
fn sleep_until_ns(dl: u64) {
    let now = mtl::now();
    if dl <= now {
        return;
    }
    mtl::thread_native_wait(1);
    // The timebase is nanoseconds, so the difference is added as it is.
    mtl::wait_until(mtl::abs_time().wrapping_add(dl - now));
    mtl::thread_native_wait(0);
}

// ---- the acquire ----

/// `nvnWindowAcquireTexture`: vsync is waited for here, not in the present.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnWindowAcquireTexture(w: *mut Win, s: *mut super::obj::Sync, idx: *mut c_int) -> u32 {
    // SAFETY: w is the window object, s and idx the caller's, idx never null.
    unsafe {
        let o = &mut *w;
        // The slot is the count of acquires so far, modulo the swap chain.
        let i = if o.ntex != 0 { o.next % o.ntex } else { 0 };
        o.next = o.next.wrapping_add(1);
        *idx = i;
        let at = if i < 4 { o.avail[i as usize] } else { 0 };
        let now = mtl::now();
        let wait = if at > now { at - now } else { 0 };
        // The thread declares itself a time-constraint thread whether it arrived early or is behind.
        let rtp = present_period(o.interval, now);
        if rtp != 0 && RT_PERIOD.swap(rtp, Relaxed) != rtp {
            set_time_constraint(rtp);
        }
        if wait != 0 {
            sleep_until_ns(at);
        }
        mtl::thread_native_wait(1);
        stats::ACQ_WAIT_NS.fetch_add(wait, Relaxed);
        // The previous present of this texture has not yet been processed by the present thread.
        let tk = if i < 4 { o.ticket[i as usize] } else { 0 };
        if tk != 0 {
            let w0 = mtl::now();
            mtl::present_wait(tk);
            stats::PQ_WAIT_NS.fetch_add(mtl::now().wrapping_sub(w0), Relaxed);
        }
        mtl::thread_native_wait(0);
        if !s.is_null() {
            let sy = &mut *s;
            sy.fenced = 2;
            sy.fence = mtl::acquire_fence(if i < 4 { o.pfence[i as usize] } else { 0 });
        }
        ACQUIRE_SUCCESS
    }
}

/// `nvnQueueAcquireTexture`: the older API. The queue waits for the texture on the GPU and no sync object
/// is handed out; the host replays in submission order, so this is the acquire without a sync.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnQueueAcquireTexture(_q: *mut super::obj::Queue, w: *mut Win, idx: *mut c_int) -> u32 {
    // SAFETY: w is the window object and idx the caller's.
    if unsafe { nvnWindowAcquireTexture(w, std::ptr::null_mut(), idx) } == ACQUIRE_SUCCESS { 0 } else { 1 }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::{mtl, obj};

    /// Forgets the declared period, so a test sees the first declaration of its own.
    fn reset_rt() {
        RT_PERIOD.store(0, Relaxed);
    }

    fn win() -> Win {
        Win {
            magic: MAGIC_WIN,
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
    fn the_cap_is_the_target_while_an_engine_limit_holds_it() {
        let mut c = Cap::NONE;
        // No target: the game's own interval, and the generation is taken.
        assert_eq!(c.update(0, || 0, || true), 0);
        // A target that is not a whole divisor of 60 is not a cap, and the same generation does not
        // re-read it.
        assert_eq!(c.update(0, || 40, || true), 0);
        // 30 with an engine limit the host writes: the cap.
        assert_eq!(c.update(1, || 30, || true), 30);
        // The same generation does not re-read it.
        assert_eq!(c.update(1, || 60, || true), 30);
        // A new generation does.
        assert_eq!(c.update(2, || 60, || true), 60);
    }

    #[test]
    fn a_cap_no_engine_limit_holds_is_not_applied() {
        let mut c = Cap::NONE;
        // The first read logs nothing and drops the cap.
        assert_eq!(c.update(0, || 30, || false), 0);
        // Nor after a change.
        assert_eq!(c.update(1, || 30, || false), 0);
        // And a later change to 0 is announced as the game's own interval.
        assert_eq!(c.update(2, || 0, || false), 0);
    }

    #[test]
    fn the_cap_goes_from_no_cap_to_thirty_while_the_game_runs() {
        let mut c = Cap::NONE;
        assert_eq!(c.update(0, || 0, || true), 0);
        // The launcher sets 30 from the in-game panel: the generation moves and the cap follows.
        assert_eq!(c.update(1, || 30, || true), 30);
        assert_eq!(c.update(1, || 30, || true), 30);
        // Back to the game's own.
        assert_eq!(c.update(2, || 0, || true), 0);
    }

    #[test]
    fn the_period_is_the_interval_over_the_tick() {
        // 60 Hz, interval 1: one sixtieth of a second.
        assert_eq!(period_ns(present_itv(1, false, 0), 60), 16_666_666);
        // Interval 2 at 60 Hz: two.
        assert_eq!(period_ns(present_itv(2, false, 0), 60), 33_333_333);
        // An interval of 0 or less is 1.
        assert_eq!(period_ns(present_itv(0, false, 0), 60), 16_666_666);
        assert_eq!(period_ns(present_itv(-3, false, 0), 60), 16_666_666);
        // Interval 3 at 60 Hz.
        assert_eq!(period_ns(present_itv(3, false, 0), 60), 50_000_000);
        // A cap of 30 makes the interval 2 vsyncs whatever the game sets.
        assert_eq!(period_ns(present_itv(1, false, 30), 60), 33_333_333);
        // A cap of 60 is one vsync.
        assert_eq!(period_ns(present_itv(3, false, 60), 60), 16_666_666);
        // Display mode presents one frame per tick.
        assert_eq!(period_ns(present_itv(3, true, 0), 60), 16_666_666);
        // No tick at all: no period.
        assert_eq!(period_ns(present_itv(1, false, 0), 0), 0);
    }

    #[test]
    fn the_acquire_walks_the_slots_and_waits_for_the_slot_time() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        mtl::set_now(1_000);
        stats::ACQ_WAIT_NS.store(0, Relaxed);
        reset_rt();
        let mut w = win();
        w.ntex = 2;
        w.avail[0] = 5_000;
        w.avail[1] = 0;
        let mut i = -1;
        // SAFETY: the test's window and index.
        unsafe {
            assert_eq!(nvnWindowAcquireTexture(&raw mut w, std::ptr::null_mut(), &raw mut i), ACQUIRE_SUCCESS);
            assert_eq!(i, 0);
            // Early: the thread declares its period once, then the pacing sleep is a native wait of its
            // own, then the two of the acquire.
            assert_eq!(
                mtl::calls(),
                vec![
                    mtl::Call::TimeConstraint(16_666_666, 2_000_000),
                    mtl::Call::NativeWait(1),
                    mtl::Call::NativeWait(0),
                    mtl::Call::NativeWait(1),
                    mtl::Call::NativeWait(0),
                ]
            );
            assert_eq!(stats::ACQ_WAIT_NS.load(Relaxed), 4_000);
            assert_eq!(nvnWindowAcquireTexture(&raw mut w, std::ptr::null_mut(), &raw mut i), ACQUIRE_SUCCESS);
            assert_eq!(i, 1);
            // Late: no pacing sleep at all, and the declaration is not made again.
            assert_eq!(
                mtl::calls(),
                vec![
                    mtl::Call::TimeConstraint(16_666_666, 2_000_000),
                    mtl::Call::NativeWait(1),
                    mtl::Call::NativeWait(0),
                    mtl::Call::NativeWait(1),
                    mtl::Call::NativeWait(0),
                    mtl::Call::NativeWait(1),
                    mtl::Call::NativeWait(0),
                ]
            );
            assert_eq!(w.next, 2);
        }
    }

    #[test]
    fn the_acquire_waits_for_the_previous_present_of_its_slot() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        mtl::set_now(1_000);
        stats::ACQ_WAIT_NS.store(0, Relaxed);
        stats::PQ_WAIT_NS.store(0, Relaxed);
        reset_rt();
        let mut w = win();
        w.ntex = 1;
        w.ticket[0] = 7;
        let mut i = 0;
        // SAFETY: the test's window and index.
        unsafe { nvnWindowAcquireTexture(&raw mut w, std::ptr::null_mut(), &raw mut i) };
        assert_eq!(
            mtl::calls(),
            vec![
                mtl::Call::TimeConstraint(16_666_666, 2_000_000),
                mtl::Call::NativeWait(1),
                mtl::Call::PresentWait(7),
                mtl::Call::NativeWait(0),
            ]
        );
        // A slot with no ticket is not waited for. The C leaves the ticket in place, so it is cleared here.
        mtl::clear();
        w.ticket[0] = 0;
        // SAFETY: the test's window and index.
        unsafe { nvnWindowAcquireTexture(&raw mut w, std::ptr::null_mut(), &raw mut i) };
        assert_eq!(mtl::calls(), vec![mtl::Call::NativeWait(1), mtl::Call::NativeWait(0)]);
    }

    #[test]
    fn the_acquire_hands_out_a_sync_fenced_by_its_image_fence() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        mtl::set_now(1_000);
        stats::ACQ_WAIT_NS.store(0, Relaxed);
        let mut w = win();
        w.ntex = 1;
        w.pfence[0] = 12;
        let mut s = obj::Sync { magic: 0, fenced: 0, fence: 0 };
        let mut i = 0;
        // SAFETY: the test's window, sync and index.
        unsafe { nvnWindowAcquireTexture(&raw mut w, &raw mut s, &raw mut i) };
        assert_eq!(s.fenced, 2);
        assert_eq!(s.fence, 12);
        assert!(mtl::calls().contains(&mtl::Call::AcquireFence(12)));
        // Without a sync object nothing is written.
        mtl::clear();
        // SAFETY: a null sync is allowed.
        unsafe { nvnWindowAcquireTexture(&raw mut w, std::ptr::null_mut(), &raw mut i) };
        assert!(!mtl::calls().iter().any(|c| matches!(c, mtl::Call::AcquireFence(_))));
    }

    #[test]
    fn the_queue_acquire_is_the_window_acquire_without_a_sync() {
        let _g = mtl::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        mtl::clear();
        mtl::set_now(1_000);
        stats::ACQ_WAIT_NS.store(0, Relaxed);
        let mut w = win();
        w.ntex = 1;
        let mut i = -1;
        // SAFETY: the test's window and index.
        unsafe {
            assert_eq!(nvnQueueAcquireTexture(std::ptr::null_mut(), &raw mut w, &raw mut i), 0);
            assert_eq!(i, 0);
        }
        assert!(!mtl::calls().iter().any(|c| matches!(c, mtl::Call::AcquireFence(_))));
    }

    #[test]
    fn the_builder_keeps_its_device_and_starts_at_interval_one() {
        let mut b = WinBuilder::default();
        // SAFETY: the test's builder.
        unsafe {
            nvnWindowBuilderSetDevice(&raw mut b, 0x9 as *mut obj::Dev);
            nvnWindowBuilderSetDefaults(&raw mut b);
            assert_eq!(b.dev, 0x9 as *mut obj::Dev);
            assert_eq!(b.interval, 1);
            assert_eq!(b.ntex, 0);
            nvnWindowBuilderSetPresentInterval(&raw mut b, 3);
            assert_eq!(nvnWindowBuilderGetPresentInterval(&raw mut b), 3);
        }
    }

    #[test]
    fn the_textures_are_limited_to_four_and_a_bad_count_is_reported() {
        let mut tex = [obj::Tex::new(); 4];
        let list: [*mut obj::Tex; 4] = [&raw mut tex[0], &raw mut tex[1], &raw mut tex[2], &raw mut tex[3]];
        let mut b = WinBuilder::default();
        // SAFETY: the test's builder and texture list.
        unsafe {
            nvnWindowBuilderSetTextures(&raw mut b, 6, list.as_ptr());
            assert_eq!(b.ntex, 4);
            nvnWindowBuilderSetTextures(&raw mut b, -1, list.as_ptr());
            assert_eq!(b.ntex, 0);
            nvnWindowBuilderSetTextures(&raw mut b, 2, list.as_ptr());
            assert_eq!(b.ntex, 2);
            assert_eq!(b.tex[0], &raw mut tex[0]);
            assert_eq!(b.tex[1], &raw mut tex[1]);
            // A shorter list leaves the rest as it was: the C does not clear them.
            assert_eq!(b.tex[3], &raw mut tex[3]);
            let mut c = WinBuilder::default();
            nvnWindowBuilderSetTextures(&raw mut c, 2, list.as_ptr());
            assert!(c.tex[3].is_null());
        }
    }

    #[test]
    fn the_crop_falls_back_to_the_whole_first_texture() {
        let mut t = obj::Tex::new();
        t.d.width = 640;
        t.d.height = 360;
        let mut w = win();
        w.ntex = 1;
        w.tex[0] = &raw mut t;
        let mut r = Rect { x: 1, y: 2, width: 3, height: 4 };
        // SAFETY: the test's window and rectangle.
        unsafe {
            nvnWindowGetCrop(&raw const w, &raw mut r);
            assert_eq!((r.x, r.y, r.width, r.height), (0, 0, 640, 360));
            nvnWindowSetCrop(&raw mut w, 1, 2, 638, 358);
            nvnWindowGetCrop(&raw const w, &raw mut r);
            assert_eq!((r.x, r.y, r.width, r.height), (1, 2, 638, 358));
            // A zero width or height is no crop.
            nvnWindowSetCrop(&raw mut w, 1, 2, 0, 358);
            nvnWindowGetCrop(&raw const w, &raw mut r);
            assert_eq!((r.width, r.height), (640, 360));
        }
    }

    #[test]
    fn the_window_keeps_the_devices_origin_and_the_pacer_starts_empty() {
        let mut d = obj::Dev { magic: 0, flags: 0, origin: origin::UPPER_LEFT, depth_mode: 0, dbg_cb: std::ptr::null_mut(), dbg_data: std::ptr::null_mut() };
        let b = WinBuilder { dev: &raw mut d, native: std::ptr::null_mut(), ntex: 0, interval: 2, tex: [std::ptr::null_mut(); 4] };
        let mut w = win();
        // SAFETY: the test's window and builder.
        unsafe {
            assert_eq!(nvnWindowInitialize(&raw mut w, &raw const b), 1);
            assert_eq!(w.magic, MAGIC_WIN);
            assert_eq!(w.interval, 2);
            assert_eq!(w.origin_ll, 0);
            assert_eq!(w.presents, 0);
            assert_eq!(w.pace, 0);
            d.origin = origin::LOWER_LEFT;
            nvnWindowInitialize(&raw mut w, &raw const b);
            assert_eq!(w.origin_ll, 1);
            // And so does no device at all.
            let b2 = WinBuilder { dev: std::ptr::null_mut(), ..b };
            nvnWindowInitialize(&raw mut w, &raw const b2);
            assert_eq!(w.origin_ll, 1);
        }
    }
}