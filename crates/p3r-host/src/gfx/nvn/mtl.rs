//! Every call the submit, the acquire and the present make outside themselves, in one place.
//!
//! On Android each is the real one: the replay's C (`gfx/worker`, `vka_present.c`), the Rust parts of
//! the replay, the texture cache and the dirty tracker, and the host's own hooks. Off Android, where
//! those are not built, the same functions record what they were given and answer from a state a test
//! sets, so the order of the calls and the values can be checked without a device; [`calls`] and
//! [`clear`] read and empty that record.
//!
//! The clock is a stand-in here too: the pacing, the thermal timer and the long-frame record all read
//! it, and a test that gives it a time of its own can tell them apart.

use crate::gfx::nvn::obj::Tex;
use std::ffi::{c_char, c_int};
use std::sync::atomic::Ordering::Relaxed;
#[cfg(not(all(target_os = "android", not(test))))]
use std::sync::atomic::{AtomicI32, AtomicU64};
#[cfg(not(all(target_os = "android", not(test))))]
use std::sync::Mutex;

/// One call a stand-in took, in the order they were made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Call {
    /// `mtl_prepare`, as host work outside the gate.
    Prepare,
    /// `mtl_queue_activate` of a queue's serial.
    QueueActivate(u64),
    /// `mtl_set_queue_origin_lower_left`.
    QueueOrigin(c_int),
    SubBegin,
    /// `mtl_sub_index` of a handle list.
    SubIndex(u64, c_int),
    /// `mtl_exec` of one handle.
    Exec(u64),
    /// `mtl_exec_rest` of the handles that follow.
    ExecRest(u64, c_int),
    SubCommit,
    /// `mtl_drain`, the suspend's wait for the in-flight GPU work.
    Drain,
    /// `mtl_present_wait` of a ticket.
    PresentWait(u64),
    /// `mtl_acquire_fence` of the last fence of an image.
    AcquireFence(u64),
    /// `mtl_xv_window_tex` of a window texture's serial.
    WindowTex(u64),
    /// `dm_thread_native_wait`, 1 entering and 0 leaving.
    NativeWait(c_int),
    /// `dm_perf_time_constraint` of a period and a computation.
    TimeConstraint(u64, u64),
    /// `mtl_present` of a texture, its period in seconds and its crop.
    Present(u64, f64, u64),
    /// `mtl_last_fence`.
    LastFence,
    /// `mtl_set_present_origin_lower_left`.
    PresentOrigin(c_int),
    /// `mtl_set_frame`.
    SetFrame(u64),
    /// `dm_vi_frame_queued`.
    ViFrame(u64),
    /// `vka_panel_tick` of a period.
    PanelTick(u64),
    /// `mtl_gpu_ms` of a frame.
    GpuMs(u64),
}

// ---- the record, off Android ----

#[cfg(not(all(target_os = "android", not(test))))]
static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

#[cfg(not(all(target_os = "android", not(test))))]
#[inline]
fn note(c: Call) {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).push(c);
}

#[cfg(all(target_os = "android", not(test)))]
#[inline]
fn note(_c: Call) {}

/// What the stand-ins took, in order. Empty on Android, where the real calls happened.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn calls() -> Vec<Call> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// One test of these paths at a time: the record, the clock and the stand-ins' answers are shared by
/// every one of them.
#[cfg(test)]
pub static SERIAL: Mutex<()> = Mutex::new(());

/// Forgets what the stand-ins took.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn clear() {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

// ---- the clocks ----

/// The host's monotonic clock in nanoseconds. A test sets it off Android.
pub fn now() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::clock::now_ns()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        CLOCK.load(Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static CLOCK: AtomicU64 = AtomicU64::new(0);

/// The stand-in's clock.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_now(v: u64) {
    CLOCK.store(v, Relaxed);
}

/// `plat_abs_time`: the same clock as [`now`], in the ticks `plat_timebase` says are nanoseconds.
pub fn abs_time() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::plat::process::plat_abs_time()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        CLOCK.load(Relaxed)
    }
}

/// `plat_wait_until`: sleep until an absolute time on the [`abs_time`] clock.
pub fn wait_until(abs: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    crate::plat::process::plat_wait_until(abs);
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = abs;
    }
}

/// This thread's CPU time in nanoseconds, as `plat_clock_ns(CLOCK_THREAD_CPUTIME_ID)` is.
pub fn thread_cpu_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        crate::plat::process::plat_clock_ns(libc::CLOCK_THREAD_CPUTIME_ID)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        THREAD_CPU.load(Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static THREAD_CPU: AtomicU64 = AtomicU64::new(0);

/// The stand-in's thread CPU time.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_thread_cpu_ns(v: u64) {
    THREAD_CPU.store(v, Relaxed);
}

// ---- the replay's C: the submit and the present ----

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    /// gfx/worker/live.rs: restore this queue's persistent GPU state, under the submit lock.
    fn mtl_queue_activate(serial: u64);
    /// gfx/worker/live.rs: the submitting queue's raster flip.
    fn mtl_set_queue_origin_lower_left(on: c_int);
    /// gfx/worker/live.rs: a submission begins.
    fn mtl_sub_begin();
    /// gfx/worker/live.rs: one handle of the submission in progress.
    fn mtl_exec(handle: *const u8);
    /// gfx/worker/live.rs: an inline submission's commit, its fence value.
    fn mtl_sub_commit() -> u64;
    /// gfx/worker/live.rs: enqueue a present and return its ticket at once.
    fn mtl_present(t: *const Tex, period_s: f64, crop: *const c_int) -> u64;
    /// vka_present.c: wait until that present has been handed to the GPU.
    fn mtl_present_wait(ticket: u64);
    /// vka_present.c: the fence a window acquire sync waits for.
    fn mtl_acquire_fence(presented: u64) -> u64;
    /// vka_present.c: register a window (swapchain) texture.
    fn mtl_xv_window_tex(serial: u64);
    /// vka_present.c: a present's time on the `now` clock in seconds; 0 not yet, negative dropped.
    fn mtl_presented_time(ticket: u64) -> f64;
    /// vka_present.c: a period in the panel's measured refreshes.
    fn vka_panel_tick(period_ns: u64) -> u64;
    /// vka_present.c: the panel's line after the on-screen line.
    fn vka_panel_line(frame: u64, iv_ms: *const f64, n: u32, nominal_ns: u64, tick_ns: u64);
    /// vka_present.c: the screen's maximum refresh rate, 0 without a window.
    fn mtl_display_hz() -> c_int;
    /// vka_present.c: the target frame rate.
    fn mtl_fps_target() -> c_int;
}

/// `mtl_queue_activate`: the queue with this serial is the one being replayed.
pub fn queue_activate(serial: u64) {
    note(Call::QueueActivate(serial));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { mtl_queue_activate(serial) };
}

/// `mtl_set_queue_origin_lower_left`: the submitting queue's raster flip.
pub fn set_queue_origin_lower_left(on: c_int) {
    note(Call::QueueOrigin(on));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain int.
    unsafe { mtl_set_queue_origin_lower_left(on) };
}

/// `mtl_sub_begin`: a submission begins.
pub fn sub_begin() {
    note(Call::SubBegin);
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { mtl_sub_begin() };
}

/// `mtl_exec`: one handle of the submission in progress.
pub fn exec(handle: *const u8) {
    note(Call::Exec(handle as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the handle is one the game's submission holds.
    unsafe { mtl_exec(handle) };
}

/// `mtl_sub_commit`: an inline submission's commit; its fence value.
pub fn sub_commit() -> u64 {
    note(Call::SubCommit);
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { mtl_sub_commit() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        FENCE.fetch_add(1, Relaxed)
    }
}

/// `mtl_present`: enqueue a present and return its ticket at once.
pub fn present(t: *const Tex, period_s: f64, crop: *const c_int) -> u64 {
    note(Call::Present(t as u64, period_s, crop as u64));
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the texture and the crop come from the window.
        unsafe { mtl_present(t, period_s, crop) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (t, period_s, crop);
        // The C's tickets count from 1 and never repeat within a run.
        TICKET.fetch_add(1, Relaxed) + 1
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static TICKET: AtomicU64 = AtomicU64::new(0);

/// `mtl_present_wait`: wait until that present has been handed to the GPU.
pub fn present_wait(ticket: u64) {
    note(Call::PresentWait(ticket));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a ticket this run reserved.
    unsafe { mtl_present_wait(ticket) };
}

/// `mtl_acquire_fence`: the fence a window acquire sync waits for.
pub fn acquire_fence(presented: u64) -> u64 {
    note(Call::AcquireFence(presented));
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { mtl_acquire_fence(presented) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // vka_present.c's: the last fence reserved when that image was last presented.
        presented
    }
}

/// `mtl_xv_window_tex`: the cross-submit validity ledger never collects a window texture.
pub fn xv_window_tex(serial: u64) {
    note(Call::WindowTex(serial));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a serial of a live texture.
    unsafe { mtl_xv_window_tex(serial) };
}

/// `mtl_presented_time`: a present's time on the [`now`] clock in seconds; 0 not yet, negative dropped.
pub fn presented_time(ticket: u64) -> f64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a ticket this run reserved.
        unsafe { mtl_presented_time(ticket) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        PRESENTED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|slot| slot.0 == ticket).map_or(0.0, |slot| slot.1)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static PRESENTED: Mutex<Vec<(u64, f64)>> = Mutex::new(Vec::new());

/// The stand-in's presented time of a ticket.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_presented(ticket: u64, t: f64) {
    let mut g = PRESENTED.lock().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().position(|slot| slot.0 == ticket) {
        Some(i) => g[i].1 = t,
        None => g.push((ticket, t)),
    }
}

/// `vka_panel_tick`: a period in the panel's measured refreshes.
pub fn panel_tick(period_ns: u64) -> u64 {
    note(Call::PanelTick(period_ns));
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { vka_panel_tick(period_ns) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        period_ns
    }
}

/// `vka_panel_line`: the panel's period and the on-screen intervals in refreshes.
pub fn panel_line(frame: u64, iv_ms: &[f64], nominal_ns: u64, tick_ns: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the slice and its length.
    unsafe { vka_panel_line(frame, iv_ms.as_ptr(), iv_ms.len() as u32, nominal_ns, tick_ns) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (frame, iv_ms, nominal_ns, tick_ns);
    }
}

/// `mtl_display_hz`: the screen's maximum refresh rate, 0 without a window.
pub fn display_hz() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { mtl_display_hz() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        DISPLAY_HZ.load(Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static DISPLAY_HZ: AtomicI32 = AtomicI32::new(0);

/// The stand-in's screen rate.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_display_hz(hz: c_int) {
    DISPLAY_HZ.store(hz, Relaxed);
}

/// `mtl_fps_target`: the target frame rate.
pub fn fps_target() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { mtl_fps_target() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        FPS_TARGET.load(Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static FPS_TARGET: AtomicI32 = AtomicI32::new(60);

/// The stand-in's target frame rate.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_fps_target(fps: c_int) {
    FPS_TARGET.store(fps, Relaxed);
}

/// The long-frame line, in the log.
pub fn longframe_note(what: &str) {
    crate::log!("[longframe] {what}");
}

/// The stand-in's thermal state.
// ---- the replay's and the cache's Rust halves ----

/// `mtl_prepare`: the first submission's prepare step, as host work outside the gate.
pub fn prepare() {
    note(Call::Prepare);
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the replay's side is up.
    unsafe { crate::gfx::replay::capi::mtl_prepare() };
}

/// `mtl_sub_index`: the store lookahead index of a submission's handles.
pub fn sub_index(h: *const u64, n: c_int) {
    note(Call::SubIndex(h as u64, n));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the handles are one the game's submission holds.
    unsafe { crate::gfx::replay::capi::mtl_sub_index(h, n) };
}

/// `mtl_exec_rest`: which handles of this submission still follow the current one.
pub fn exec_rest(handles: *const u64, n: c_int) {
    note(Call::ExecRest(handles as u64, n));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the handles are one the game's submission holds.
    unsafe { crate::gfx::replay::capi::mtl_exec_rest(handles, n) };
}

/// `mtl_drain`: wait for all commands on the queue, including presents.
pub fn drain() {
    note(Call::Drain);
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the queue is idle-able.
    unsafe { crate::gfx::replay::capi::mtl_drain() };
}

/// `mtl_set_present_origin_lower_left`: the presented window's origin.
pub fn set_present_origin_lower_left(on: c_int) {
    note(Call::PresentOrigin(on));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain int.
    unsafe { crate::gfx::replay::capi::mtl_set_present_origin_lower_left(on) };
}

/// `mtl_last_fence`: the fence of the most recent submit, 0 when there was none.
pub fn last_fence() -> u64 {
    note(Call::LastFence);
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the fence side is up.
        unsafe { crate::gfx::replay::capi::mtl_last_fence() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        FENCE.load(Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static FENCE: AtomicU64 = AtomicU64::new(0);

/// The stand-in's fence of the most recent submit.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_last_fence(v: u64) {
    FENCE.store(v, Relaxed);
}

/// `mtl_stats`: the draws the replay made in the whole run.
pub fn draws() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut p, mut d) = (0u64, 0u64);
        // SAFETY: two out parameters.
        unsafe { crate::gfx::replay::capi::mtl_stats(&raw mut p, &raw mut d) };
        d
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `mtl_gpu_ms`: the frame's GPU busy time in ms, -1 when it is not in yet.
pub fn gpu_ms(f: u64) -> f64 {
    note(Call::GpuMs(f));
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a frame this run presented.
        unsafe { crate::gfx::replay::capi::mtl_gpu_ms(f) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        f64::from_bits(GPU_MS.load(Relaxed))
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static GPU_MS: AtomicU64 = AtomicU64::new(f64::to_bits(-1.0));

/// The stand-in's GPU time of a frame.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_gpu_ms(ms: f64) {
    GPU_MS.store(ms.to_bits(), Relaxed);
}

/// `mtl_set_frame`: the frame's counters, the two notices and, every 300 frames, the statistics.
pub fn set_frame(f: u64) {
    note(Call::SetFrame(f));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { crate::gfx::replay::capi::mtl_set_frame(f) };
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // gfx/vi/live.rs and threads/host.rs: both are private modules of this crate, and both are C names.
    fn dm_vi_frame_queued(frame: u64);
    fn dm_thread_native_wait(entering: c_int);
}

/// `dm_vi_frame_queued`: the layer's frame history, numbered as GetLatestFrameNumber answers.
pub fn vi_frame_queued(frame: u64) {
    note(Call::ViFrame(frame));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { dm_vi_frame_queued(frame) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = frame;
    }
}

/// `mtl_pso_line`: the pipelines line.
pub fn pso_line() -> String {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut b = [0u8; 1024];
        // SAFETY: 1024 bytes of this frame's.
        unsafe { crate::gfx::pso::capi::mtl_pso_line(b.as_mut_ptr().cast::<c_char>(), b.len()) };
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        String::new()
    }
}

/// `mtl_create_stats`: pipelines made on the frame path, cumulative.
pub fn create_stats() -> (u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut l, mut p) = (0u64, 0u64);
        // SAFETY: two out parameters.
        unsafe { crate::gfx::pso::capi::mtl_create_stats(&raw mut l, &raw mut p) };
        (l, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        (0, 0)
    }
}

/// `mtl_create_ns`: the time creating pipelines on the frame path, cumulative.
pub fn create_ns() -> (u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut l, mut p) = (0u64, 0u64);
        // SAFETY: two out parameters.
        unsafe { crate::gfx::pso::capi::mtl_create_ns(&raw mut l, &raw mut p) };
        (l, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        (0, 0)
    }
}

/// `mtl_hybrid_stats`: the draws recorded with a fast-linked pipeline.
pub fn hybrid_stats() -> (u64, u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut d, mut m, mut n) = (0u64, 0u64, 0u64);
        // SAFETY: three out parameters.
        unsafe { crate::gfx::pso::capi::mtl_hybrid_stats(&raw mut d, &raw mut m, &raw mut n) };
        (d, m, n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        (0, 0, 0)
    }
}

/// `mtl_pkg_stats`: the uploads of a texture's first use, and the re-uploads.
pub fn pkg_stats() -> (u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut u, mut r) = (0u64, 0u64);
        // SAFETY: two out parameters.
        unsafe { crate::gfx::tex::capi::mtl_pkg_stats(&raw mut u, &raw mut r) };
        (u, r)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        (0, 0)
    }
}

/// `mtl_upload_bytes`: the bytes uploaded to textures, cumulative.
pub fn upload_bytes() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { crate::gfx::tex::capi::mtl_upload_bytes() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `mtl_upload_ns_take`: the ns spent uploading, taken and zeroed.
pub fn upload_ns_take() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { crate::gfx::tex::capi::mtl_upload_ns_take() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `mtl_cpu_tex_count`: the live images whose content follows their storage.
pub fn cpu_tex_count() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { crate::gfx::tex::capi::mtl_cpu_tex_count() as c_int }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `vka_tex_follow_line`: texture follow's per-window line.
pub fn tex_follow_line(frame: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { crate::gfx::tex::capi::vka_tex_follow_line(frame) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = frame;
    }
}

/// `nvn_dirty_stats`: the dirty tracker's write faults and the pages it unprotected before a host write.
pub fn dirty_stats() -> (u64, u64) {
    let (mut f, mut p) = (0u64, 0u64);
    // SAFETY: two out parameters.
    unsafe { crate::gfx::dirty::nvn_dirty_stats(&raw mut f, &raw mut p) };
    (f, p)
}

/// `nvn_dirty_mp_fail`: the last mprotect failure and its errno.
pub fn dirty_mp_fail() -> (u64, c_int) {
    let (mut f, mut e) = (0u64, 0);
    // SAFETY: two out parameters.
    unsafe { crate::gfx::dirty::nvn_dirty_mp_fail(&raw mut f, &raw mut e) };
    (f, e)
}

/// `mtl_frame_extra`: the long-frame line's attribution of the replay side.
pub fn frame_extra(f: u64, out: *mut c_char, n: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: n bytes of the caller's buffer.
    unsafe { crate::gfx::perf::live::mtl_frame_extra(f, out, n) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (f, out, n);
        if n != 0 {
            // SAFETY: the caller's buffer has n bytes.
            unsafe { out.write(0) };
        }
    }
}

/// `mtl_gpu_extra`: the long-frame line's tail, the GPU's span against its busy time.
pub fn gpu_extra(f: u64, out: *mut c_char, n: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: n bytes of the caller's buffer.
    unsafe { crate::gfx::perf::live::mtl_gpu_extra(f, out, n) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (f, out, n);
        if n != 0 {
            // SAFETY: the caller's buffer has n bytes.
            unsafe { out.write(0) };
        }
    }
}

/// `dm_perf_time_constraint`: the acquire thread joins the replay's performance hint session.
pub fn perf_time_constraint(period_ns: u64, comp_ns: u64) {
    note(Call::TimeConstraint(period_ns, comp_ns));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: plain numbers.
    crate::gfx::perf::live::dm_perf_time_constraint(period_ns, comp_ns);
}

/// `dm_thread_native_wait`: the two waits of an acquire are native waits of the game's thread.
pub fn thread_native_wait(entering: c_int) {
    note(Call::NativeWait(entering));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { dm_thread_native_wait(entering) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = entering;
    }
}

/// `plat_footprint_bytes`: the process's resident memory, -1 when it is not read.
pub fn footprint_bytes() -> i64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::plat::memory::plat_footprint_bytes()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        -1
    }
}

/// `nxhost_fps_limit_get`: the host's frame limit, 0 without one.
pub fn fps_limit_get() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::frame_cap::nxhost_fps_limit_get()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `dm_fps_target`: the frame rate cap, 0 the game's own.
pub fn fps_target_of() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::frame_cap::dm_fps_target()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `dm_fps_target_gen`: counts the caps set while the game runs.
pub fn fps_target_gen() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::frame_cap::dm_fps_target_gen()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `dm_fps_lock_engine`: whether the host writes the cap into the game's own limit.
pub fn fps_lock_engine() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::frame_cap::dm_fps_lock_engine() != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        false
    }
}

/// `dm_fps_lock_tick`: the frame limiter's schedule and the cap written into the game's limits.
pub fn fps_lock_tick() {
    #[cfg(all(target_os = "android", not(test)))]
    crate::frame_cap::dm_fps_lock_tick();
}

/// `dm_ue_cvar_tick`: Unreal's texture streaming pool.
pub fn ue_cvar_tick() {
    #[cfg(all(target_os = "android", not(test)))]
    crate::ue_cvar::dm_ue_cvar_tick();
}

/// `dm_guest_frame_tick`: the crash watchdog's note of progress and the presented-frame count.
pub fn guest_frame_tick() {
    #[cfg(all(target_os = "android", not(test)))]
    crate::clock::dm_guest_frame_tick();
}

/// The process's start point on the [`now`] clock, as `g_t0_ns` is.
pub fn t0_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::host_main::g_t0_ns.load(Relaxed)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `getrusage(RUSAGE_SELF)`: the process's CPU time in nanoseconds and its page faults.
pub fn proc_cpu_and_faults() -> (u64, u64, u64) {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: an out parameter.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut ru) };
    let cpu = ru.ru_utime.tv_sec as u64 * 1_000_000_000 + ru.ru_stime.tv_sec as u64 * 1_000_000_000
        + ru.ru_utime.tv_usec as u64 * 1_000
        + ru.ru_stime.tv_usec as u64 * 1_000;
    (cpu, ru.ru_majflt as u64, ru.ru_minflt as u64)
}

/// `dm_fs_time`: the host's file reads, in ns and bytes.
pub fn fs_time() -> (u64, u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut o, mut r, mut b) = (0u64, 0u64, 0u64);
        // SAFETY: three out parameters.
        unsafe { crate::fs::hle::dm_fs_time(&raw mut o, &raw mut r, &raw mut b) };
        (o, r, b)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        (0, 0, 0)
    }
}

/// This thread's pthread handle, for the "the thread changed" readings.
pub fn self_thread() -> libc::pthread_t {
    // SAFETY: a plain call.
    unsafe { libc::pthread_self() }
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // native/tls.c: set while the thread is inside a submit or a present.
    fn dm_host_work_ptr() -> *const std::sync::atomic::AtomicI32;
}

/// `dm_host_work`, by `d`: this thread is in host GPU work, or on a contended host lock.
pub fn host_work(d: i32) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the address of this thread's own flag.
        unsafe { (*dm_host_work_ptr()).fetch_add(d, Relaxed) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = d;
    }
}