//! The C names of `vka_exec.c` that `legacy/`, `crates/` and `native/` still call, each a thin call into
//! the modules above with the C's exact signature. A name no one calls is not here: `vka_exec_counts`,
//! `vka_exec_stall_parts`, `vka_exec_phases`, `vka_exec_begin_parts`, `vka_exec_commit_parts`,
//! `vka_rec_tid`, `vka_gpu_span_ms` and `vka_frame_start_ns` are Rust-only and are called by their Rust
//! path.
//!
//! The four mode switches (`g_origin_ll`, `g_queue_origin_ll`, `g_depth_zero`, `g_present_ll`) were private
//! to `vka_exec.c` and are reachable only through these names; [`super::mode`] holds them.

use super::clear_draws::Pipelines;
use super::copy_depth::Pipelines as DepthPipelines;
use super::live::Host;
use super::mode;
use super::run::{Cont, Loop, QS_NRET};
use super::scratch_images::Cache;
use super::snap;
use super::submission::{self, Replay};
use crate::gfx::device::start::{vka_init, vka_ok};
use crate::gfx::fence::live::{vka_fence_last, vka_wait_done};
use crate::gfx::nvn::draw_state::PClear;
use crate::gfx::nvn::obj::Prog;
use crate::gfx::pso::capi::{vka_pso_pause, vka_pso_save};
use crate::gfx::submit::live::vka_queue_idle;
use crate::gfx::vk::*;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, CStr};

/// `qs_cont` (vka_qsched.h:40). `Cont` is not `#[repr(C)]` and its `nret` is a `usize`, so the two are
/// converted field by field at this boundary.
#[repr(C)]
pub struct QsCont {
    pub p: *const u8,
    pub nret: c_int,
    pub ret: [*const u8; QS_NRET],
}

// The recording thread's three pipeline caches, which `exec` needs alongside the host.
thread_local! {
    static CACHES: RefCell<(Pipelines, DepthPipelines, Cache)> = RefCell::new((Pipelines::default(), DepthPipelines::default(), Cache::new()));
}

/// Runs `f` with a [`Loop`] over [`Host`] and this thread's caches.
fn with_loop<R>(f: impl FnOnce(&mut Loop) -> R) -> R {
    CACHES.with(|c| {
        let (pipes, dcp, sconv) = &mut *c.borrow_mut();
        // Five borrows of one zero-sized host: each trait is answered by the same object, as in the C.
        let mut sys = Host;
        let mut clears = Host;
        let mut bufs = Host;
        let mut b2t = Host;
        let mut t2t = Host;
        let mut l = Loop { sys: &mut sys, clears: &mut clears, bufs: &mut bufs, b2t: &mut b2t, t2t: &mut t2t, pipes, dcp, sconv };
        f(&mut l)
    })
}

/// The replay, for the calls that are the recording thread's.
fn replay() -> &'static mut Replay {
    // SAFETY: on the thread that records, and no other borrow of it is alive.
    unsafe { submission::replay() }
}

/// `vka_rp_cb`: the command buffer being recorded, null without one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_cb() -> VkCommandBuffer {
    submission::cur_cb()
}

/// `vka_origin_ll`: the device's raster origin.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_origin_ll() -> c_int {
    mode::origin_ll()
}

/// `vka_queue_origin_ll`: the submitting queue's raster origin.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_queue_origin_ll() -> c_int {
    mode::queue_origin_ll()
}

/// `vka_depth_zero`: 1 = near is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_depth_zero() -> c_int {
    mode::depth_zero()
}

/// `mtl_set_origin_lower_left`: the device's origin, said when it changes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_set_origin_lower_left(on: c_int) {
    mode::set_origin_lower_left(on);
}

/// `vka_rp_set_queue_origin`: the submitting queue's origin, which flips its winding.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_set_queue_origin(on: c_int) {
    mode::set_queue_origin(on);
}

/// `mtl_set_present_origin_lower_left`: the presented window's origin, captured at `nvnWindowInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_set_present_origin_lower_left(on: c_int) {
    mode::set_present_origin_lower_left(on);
}

/// `vka_present_origin_ll`: the presented window's origin, the device's until a window presents.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_present_origin_ll() -> c_int {
    mode::present_origin_ll()
}

/// `mtl_set_depth_zero`: NVN's depth mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_set_depth_zero(on: c_int) {
    mode::set_depth_zero(on);
}

/// "<percent> <causes>" once the skipped-work warning fired, "" before.
pub fn skip_status() -> String {
    String::from_utf8_lossy(submission::shared().skip_status().as_bytes()).into_owned()
}

/// The pipelines still waiting while draws are skipped for them.
pub fn warm_status() -> c_int {
    submission::shared().warm_status()
}

/// `vka_exec_sub_frame` (vka_exec.c:104): the frame of the submission the worker replays.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_exec_sub_frame(f: u64) {
    replay().set_job_frame(f);
}

/// `mtl_set_frame` (vka_exec.c:132): the frame's counters, the two notices and, every 300 frames, the
/// statistics.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_set_frame(f: u64) {
    let mut drv = Host;
    submission::shared().set_frame(&mut drv, f);
}

/// `vka_frame` (vka_exec.c:159): the frame being recorded.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_frame() -> u64 {
    submission::shared().frame()
}

/// `mtl_stats` (vka_exec.c:161): the replay's own counts of the whole run. Either out may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_stats(passes: *mut u64, draws: *mut u64) {
    let (ops, d) = super::live::stat_counts();
    if !passes.is_null() {
        // SAFETY: the caller's out.
        unsafe { passes.write(ops) };
    }
    if !draws.is_null() {
        // SAFETY: the caller's out.
        unsafe { draws.write(d) };
    }
}

/// `mtl_prepare` (vka_exec.c:162): the first submission's prepare step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_prepare() {
    vka_init();
}

/// `mtl_sub_index` (vka_exec.c:163): nothing to index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_sub_index(_h: *const u64, _n: c_int) {}

/// `mtl_exec_rest` (vka_exec.c:164): nothing follows a handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_exec_rest(_handles: *const u64, _n: c_int) {}

/// `vka_rp_queue_activate` (vka_exec.c:166): the queue with this serial is the one being replayed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_queue_activate(serial: u64) {
    replay().queues().activate(serial);
}

/// `vka_rp_queue_forget` (vka_exec.c:173): the queue is gone; its state goes with it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_queue_forget(serial: u64) {
    replay().queues().forget(serial);
}

/// `vka_rp_prog_forget` (vka_exec.c:187): a finalized program leaves every queue's bindings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_prog_forget(p: *const Prog) {
    replay().queues().prog_forget(p);
}

/// `vka_oq_pass_end` (vka_exec.c:248): the open pass ends, or a clear is recorded inside it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_oq_pass_end() {
    let mut drv = Host;
    submission::shared().oq.pass_end(&mut drv);
}

/// `vka_oq_draw` (vka_exec.c:249): a draw about to be recorded in the open pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_oq_draw() {
    let mut drv = Host;
    let has_cb = !submission::cur_cb().is_null();
    submission::shared().oq.draw(&mut drv, has_cb);
}

/// `vka_rp_sub_cont` (vka_exec.c:546): the next submission goes on with one cut at a GPU wait.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_sub_cont(on: c_int) {
    replay().set_sub_cont(on != 0);
}

/// `vka_rp_sub_begin` (vka_exec.c:547): a submission begins. `reserved` is the worker's fence, or 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_sub_begin(reserved: u64) {
    let mut drv = Host;
    replay().begin(&mut drv, reserved);
}

/// `vka_rp_sub_commit` (vka_exec.c:720): an inline submission's commit, with no timeline signal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_sub_commit(reserved: u64) -> u64 {
    let mut drv = Host;
    replay().commit(&mut drv, reserved)
}

/// `vka_rp_sub_commit_sig` (vka_exec.c:722): the worker's commit with `qs_commit`'s timeline value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_sub_commit_sig(reserved: u64, signal: u64) -> u64 {
    let mut drv = Host;
    replay().commit_sig(&mut drv, reserved, signal)
}

/// `mtl_last_fence` (vka_exec.c:780): the fence of the most recent submit, 0 when there was none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_last_fence() -> u64 {
    vka_fence_last()
}

/// `mtl_wait` (vka_exec.c:781): 1 when the GPU has completed up to `fence`, 0 on timeout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_wait(fence: u64, timeout_ns: u64) -> c_int {
    vka_wait_done(fence, timeout_ns)
}

/// `mtl_wait_acq` (vka_exec.c:784): the same for a sync `WindowAcquireTexture` handed out.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_wait_acq(fence: u64, timeout_ns: u64) -> c_int {
    vka_wait_done(fence, timeout_ns)
}

/// `mtl_finish` (vka_exec.c:785): wait for all submitted commands to complete.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_finish() {
    vka_wait_done(vka_fence_last(), u64::MAX);
}

/// `mtl_drain` (vka_exec.c:788): wait for all commands on the queue, including presents.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_drain() {
    vka_pso_pause(1);
    vka_pso_save(1);
    // SAFETY: vka_present.c is still C.
    unsafe { mtl_present_flush() };
    mtl_finish();
    if vka_ok() != 0 {
        // SAFETY: the queue is idle-able.
        unsafe { vka_queue_idle() };
    }
}

/// `vka_clear_outside` (vka.h:670): the clear on the image, outside any pass, then a barrier; the draw path
/// calls it for the clears that waited for a pass of their targets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_clear_outside(c: *const PClear) {
    // SAFETY: a whole vka_pclear the draw path wrote.
    let c = unsafe { &*c };
    let mut drv = Host;
    super::clears::vka_clear_outside(&mut drv, submission::cur_cb(), c);
}

/// `vka_snap_range` (vka_exec.c:1168): a guest range now and 30 presents later, to `$HOME`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_snap_range(name: *const c_char, src: u64, n: u64) {
    // SAFETY: a NUL-terminated string that outlives the call.
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let mut drv = Host;
    snap::snap_range(&mut drv, &name, src, n);
}

/// `vka_b2t_snap_tick` (vka_exec.c:1181): each present, the second snapshot of each copy taken.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_b2t_snap_tick() {
    let mut drv = Host;
    snap::snap_tick(&mut drv);
}

/// `vka_exec_hang_report` (vka_exec.c:471): what the stuck submission held, for the `[RED]` lines.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_exec_hang_report(fence: u64) {
    let mut drv = Host;
    submission::shared().hang_report(&mut drv, fence);
}

/// `mtl_gpu_ms` (vka_exec.c:452): the frame's GPU busy time in ms, -1 when it is not in yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_gpu_ms(f: u64) -> f64 {
    submission::shared().times.gpu_ms(f)
}

/// `mtl_gpu_span` (vka_exec.c:463): GPU ticks are not on the host clock, so this always answers 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_gpu_span(f: u64, t0: *mut u64, t1: *mut u64) -> c_int {
    let _ = f;
    if !t0.is_null() {
        // SAFETY: the caller's out.
        unsafe { t0.write(0) };
    }
    if !t1.is_null() {
        // SAFETY: the caller's out.
        unsafe { t1.write(0) };
    }
    0
}

/// `vka_rp_gate` (vka_exec.c:1839): the replay's next submission to the queue waits for `g`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_gate(g: u64, ev: VkEvent) {
    let mut drv = Host;
    replay().rp_gate(&mut drv, g, ev);
}

/// `vka_rp_exec` (vka_exec.c:1848): a whole submission's handle, outside the worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_exec(handle: *const u8, fence: u64) {
    with_loop(|l| replay().exec_handle(l, handle, fence));
}

/// `vka_rp_exec_pk` (vka_exec.c:1850): the worker's replay of one handle. 1 = it stopped at a wait that
/// does not hold yet, and `out` says where it goes on.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_exec_pk(handle: *const u8, fence: u64, out: *mut QsCont) -> c_int {
    with_loop(|l| {
        let mut c = Cont::new();
        let r = replay().exec_pk(l, handle, fence, &mut c);
        // SAFETY: the caller's out.
        unsafe { out.write(from_cont(&c)) };
        r as c_int
    })
}

/// `vka_rp_resume` (vka_exec.c:1857): goes on where a park stopped. 1 = it parked again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rp_resume(c: *const QsCont, fence: u64, out: *mut QsCont) -> c_int {
    // SAFETY: a whole qs_cont the worker wrote.
    let k = unsafe { &*c };
    let c = Cont { p: k.p, nret: k.nret.max(0) as usize, ret: k.ret };
    with_loop(|l| {
        let mut o = Cont::new();
        let r = replay().resume(l, &c, fence, &mut o);
        // SAFETY: the caller's out.
        unsafe { out.write(from_cont(&o)) };
        r as c_int
    })
}

/// A park's record as the C's `qs_cont`.
fn from_cont(c: &Cont) -> QsCont {
    QsCont { p: c.p, nret: c.nret as c_int, ret: c.ret }
}

unsafe extern "C" {
    /// vka_present.c: the presents' queue is drained.
    fn mtl_present_flush();
}