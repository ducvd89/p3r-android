//! The present thread's side of frame generation, and the launcher's settings for it.

use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::bloodframe::Bloodframe;
use super::pace::{self, OutPeriod, Pace};
use crate::gfx::fps;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Fmt, Img};
use crate::{env, vlog, vred, vred_once};

/// The states of [`status`].
const OFF: c_int = 0;
const GENERATING: c_int = 1;
const NOT_GENERATING: c_int = 2;
const UNAVAILABLE: c_int = -1;

// Written by the UI / control threads, read by the present thread.
static ON: AtomicI32 = AtomicI32::new(-1); // -1 until the environment was read
static MULT: AtomicI32 = AtomicI32::new(2);
static TARGET: AtomicI32 = AtomicI32::new(0);
static FLOW: AtomicI32 = AtomicI32::new(75);
static STATE: AtomicI32 = AtomicI32::new(OFF);
/// Why the state is what it is, for the launcher's panel.
static REASON: Mutex<String> = Mutex::new(String::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn set_reason(why: &str) {
    let mut r = lock(&REASON);
    r.clear();
    r.push_str(why);
}

fn settings_init() {
    if ON.load(SeqCst) != -1 {
        return;
    }
    set_reason("off");
    if let Some(v) = env::get("DM_LSFG_MULT") {
        MULT.store(env::atoi(&v), SeqCst);
    }
    if let Some(v) = env::get("DM_LSFG_TARGET") {
        TARGET.store(env::atoi(&v), SeqCst);
    }
    if let Some(v) = env::get("DM_LSFG_FLOW") {
        FLOW.store(env::atoi(&v), SeqCst);
    }
    // a setting made meanwhile wins
    let _ = ON.compare_exchange(-1, c_int::from(env::on("DM_LSFG", false)), SeqCst, SeqCst);
}

/// The requested state, known before anything renders: the window's display policy reads it.
pub fn enabled() -> bool {
    settings_init();
    ON.load(SeqCst) > 0
}

pub fn set(on: bool, multiplier: c_int, target_rate: c_int, flow_pct: c_int) {
    settings_init(); // the reason must exist before a status is read
    let (mult, target, flow) = pace::clamp_settings(multiplier, target_rate, flow_pct);
    MULT.store(mult, SeqCst);
    TARGET.store(target, SeqCst);
    FLOW.store(flow, SeqCst);
    ON.store(c_int::from(on), SeqCst);
    vlog!("frame generation: {}, x{mult}, target {target} fps, flow {flow}%", if on { "on" } else { "off" });
}

/// The state and its reason.
pub fn status() -> (c_int, String) {
    settings_init();
    let state = STATE.load(SeqCst);
    (state, String::from_utf8_lossy(lock(&REASON).as_ref()).into_owned())
}

/// The present thread's own state.
#[derive(Default)]
struct Present {
    bf: Bloodframe,
    /// Bloodframe could not start: not tried again until the player changes its settings.
    failed: bool,
    bf_live: bool,
    pace: Pace,
    out: OutPeriod,
    told_alias: bool,
    was_throttled: bool,
    throttle_logs: u32,
    was_capped: bool,
    capped_logs: u32,
    told_first: bool,
}

/// Only the present thread calls in; the mutex is never contended.
static PRESENT: Mutex<Option<Box<Present>>> = Mutex::new(None);

fn mono_s() -> f64 {
    crate::clock::now_ns() as f64 / 1e9
}

fn raw_unorm_twin(f: VkFormat) -> VkFormat {
    match f {
        VK_FORMAT_R8G8B8A8_SRGB => VK_FORMAT_R8G8B8A8_UNORM,
        VK_FORMAT_B8G8R8A8_SRGB => VK_FORMAT_B8G8R8A8_UNORM,
        VK_FORMAT_A8B8G8R8_SRGB_PACK32 => VK_FORMAT_A8B8G8R8_UNORM_PACK32,
        _ => f,
    }
}

/// The window texture's own format when it shares an image of another format (the present shows it
/// through a view in that format), else UNDEFINED. A blit reads the image's format, so RGBA8 bits over
/// an A2B10G10R10 image would reach the chain as 10:10:10:2 and every generated frame would be noise.
///
/// # Safety
/// `im` points at a held image.
unsafe fn own_fmt(im: *const Img, format: c_int) -> VkFormat {
    // SAFETY: the caller's.
    let (image, list) = unsafe { ((*im).f.vk, (*im).fl) };
    let own = raw_unorm_twin(image);
    let mut wf = Fmt::default();
    // SAFETY: an out parameter.
    if format == 0 || unsafe { vka::vka_fmt_of(format, &mut wf) } == 0 {
        return VK_FORMAT_UNDEFINED;
    }
    let w = raw_unorm_twin(wf.vk);
    if w == own || !(list.has(image as u32, w as u32) || list.has(image as u32, wf.vk as u32)) {
        return VK_FORMAT_UNDEFINED;
    }
    w
}

/// For the game frame about to be presented (its window texture's serial, crop, period, timeline value,
/// NVN format, and the previous frame's display-acquire and game-wait times): the images to present
/// before it (`gen`, the return value their count, the present takes its own references), how long each
/// image of this frame stays (`hold`, 0 = the game's period) and the output period for the window's
/// frame rate (`out_period`, 0 = off). Present thread only.
///
/// # Safety
/// `crop` is null or 4 ints; `gen` holds `VKA_FG_MAX` (3) pointers; `hold` and `out_period` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_fg_frame(
    serial: u64,
    crop: *const c_int,
    period: f64,
    fence: u64,
    format: c_int,
    acq_s: f64,
    game_wait_s: f64,
    generated: *mut *mut Img,
    hold: *mut f64,
    out_period: *mut f64,
) -> c_int {
    settings_init();
    // SAFETY: the caller's out parameters.
    unsafe {
        *hold = 0.0;
        *out_period = 0.0;
    }
    let on = ON.load(SeqCst) > 0;
    let (mult, target, flow) = (MULT.load(SeqCst), TARGET.load(SeqCst), FLOW.load(SeqCst));
    let mut guard = lock(&PRESENT);
    let p = guard.get_or_insert_with(Default::default);
    if p.bf.follow() && p.failed {
        p.failed = false;
        set_reason("on, starting");
    }
    if !on {
        if p.bf_live {
            // SAFETY: on the present thread, which is the only user of the engine's images.
            unsafe { p.bf.teardown() };
            p.bf_live = false;
            vlog!("frame generation off");
        }
        if !p.failed {
            STATE.store(OFF, SeqCst);
            set_reason("off");
        }
        fps::fg(if p.failed { UNAVAILABLE } else { OFF }, 1);
        return 0;
    }
    if p.failed {
        fps::fg(UNAVAILABLE, 1);
        return 0;
    }
    // The game's frame period is never shorter than the host's frame limit allows: a game that asks for
    // interval 1 but is held to 30 fps has room for one generated frame at 60 Hz, not for two at 120.
    let limit = crate::frame_cap::nxhost_fps_limit_get();
    let period = if limit > 0 && period < 1.0 / f64::from(limit) { 1.0 / f64::from(limit) } else { period };
    // SAFETY: the caller's out parameter.
    unsafe { *out_period = p.out.update(period, mult, target, mono_s()) };

    // SAFETY: takes the texture lock itself; the reference is dropped or handed to the engine below.
    let im = unsafe { vka::vka_tex_acquire(serial) };
    if im.is_null() {
        return 0;
    }
    // SAFETY: held: not freed or remade while we read it.
    let (width, height) = unsafe { ((*im).w, (*im).h) };
    let whole = [0, 0, width as i32, height as i32];
    // SAFETY: null or 4 ints.
    let crop: Option<[i32; 4]> =
        (!crop.is_null()).then(|| unsafe { crop.cast::<[i32; 4]>().read() }).filter(|c| c[2] > 0 && c[3] > 0);
    let [cx, cy, cw, ch] = match crop {
        Some(c) => c,
        None => whole,
    };
    // SAFETY: the device is up (there is an image), `im` is held.
    let fp = unsafe {
        let mut fp = VkFormatProperties::default();
        vka::vkGetPhysicalDeviceFormatProperties(vka::v().pd, (*im).f.vk, &mut fp);
        fp
    };
    let cannot = |p: &mut Present| {
        // SAFETY: our reference.
        unsafe { vka::vka_tex_drop(im) };
        p.pace.warm_streak = 0;
        STATE.store(NOT_GENERATING, SeqCst);
        fps::fg(NOT_GENERATING, 1);
        0
    };
    // SAFETY: held.
    let (inited, aspect, kind, samples, usage, image_serial, image_format, nvn_format) =
        unsafe { ((*im).inited, (*im).aspect, (*im).f.kind, (*im).samples, (*im).usage, (*im).serial, (*im).f.vk, (*im).d.format) };
    if inited == 0
        || aspect != VK_IMAGE_ASPECT_COLOR_BIT
        || kind != 0
        || samples != 1
        || fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT == 0
        || cw <= 0
        || ch <= 0
    {
        vred_once!("frame generation: window texture serial {image_serial} (format {nvn_format:#x}) cannot be copied into the chain: not generating");
        return cannot(p);
    }
    // A window texture over an image of another format is copied bit for bit into the RGBA8 input, so the
    // chain reads it in its own format. No other format has such a copy.
    // SAFETY: held.
    let wv = unsafe { own_fmt(im, format) };
    if wv != 0
        && (wv != VK_FORMAT_R8G8B8A8_UNORM
            || fp.optimalTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_SRC_BIT == 0
            || usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT == 0)
    {
        vred_once!("frame generation: window texture serial {serial} (NVN format {format:#x}, VkFormat {wv}) shares an image of VkFormat {image_format} (owner serial {image_serial}) and cannot be copied into the chain in its own format: not generating");
        return cannot(p);
    }
    if wv != 0 && !p.told_alias {
        p.told_alias = true;
        vlog!("frame generation: window texture serial {serial} (NVN format {format:#x}, VkFormat {wv}) shares an image of VkFormat {image_format} (owner serial {image_serial}): copied in its own format");
    }
    let extent = VkExtent2D { width: cw as u32, height: ch as u32 };
    // SAFETY: present thread.
    if let Err(why) = unsafe { p.bf.ready(extent, mult - 1, flow) } {
        // SAFETY: our reference.
        unsafe { vka::vka_tex_drop(im) };
        p.failed = true;
        // empty: the library itself is not there, as said the first time
        set_reason(if why.is_empty() { "Bloodframe cannot be opened" } else { &why });
        STATE.store(UNAVAILABLE, SeqCst);
        vred!("frame generation unavailable: {why}");
        fps::fg(UNAVAILABLE, 1);
        return 0;
    }
    if !p.bf_live {
        vlog!("frame generation: Bloodframe, {}", p.bf.engine().name());
        p.bf_live = true;
    }
    // SAFETY: present thread.
    let rns = crate::gfx::present::live::vka_refresh_ns();
    let step = p.pace.step(pace::Frame { multiplier: mult, target, period, refresh_ns: rns, now: mono_s(), acquire_s: acq_s, game_wait_s });
    if step.throttled && (!p.was_throttled || p.throttle_logs < 4) && p.throttle_logs < 16 {
        p.throttle_logs += 1;
        vlog!(
            "frame generation: display backpressure detected (acq {:.1} ms, game wait {:.1} ms, smoothed {:.1} ms -> {:.1} ms, period {:.1} ms)",
            acq_s * 1e3,
            game_wait_s * 1e3,
            f64::from(p.pace.pacer.smoothed_interval) * 1e3,
            step.interval * 1e3,
            period * 1e3
        );
    }
    p.was_throttled = step.throttled;

    // SAFETY: present thread; the engine takes over our reference and keeps the window texture alive until
    // its copy is done; `generated` holds 3 and the count is at most 3.
    let ng = unsafe { p.bf.frame(im, wv != 0, [cx, cy, cw, ch], fence, step.ng, generated) };
    p.pace.prev_ng = ng;
    if ng != 0 {
        // SAFETY: the caller's out parameter.
        unsafe { *hold = step.hold };
    }
    let state = if ng != 0 { GENERATING } else { NOT_GENERATING };
    if STATE.swap(state, SeqCst) != state || (state == NOT_GENERATING && step.capped != p.was_capped) {
        let hz = if rns != 0 { 1e9 / rns as f64 } else { 0.0 };
        let capped = format!("on, the display runs at {hz:.0} Hz: no refresh left for a generated frame");
        let generating = p.bf.instead().map_or("generating".to_owned(), |why| format!("generating with LSFG 3.1 instead of 4.0: {why}"));
        set_reason(match (state, step.capped) {
            (GENERATING, _) => &generating,
            (_, true) => &capped,
            _ => "on, waiting for a steady frame rate",
        });
        if state == NOT_GENERATING && step.capped && p.capped_logs < 4 {
            p.capped_logs += 1;
            vlog!(
                "frame generation: not generating, {} (game frame period {:.1} ms, measured {:.1} ms)",
                &capped[4..],
                period * 1e3,
                f64::from(p.pace.pacer.smoothed_interval) * 1e3
            );
        }
        if state == GENERATING && !p.told_first {
            p.told_first = true;
            vlog!("frame generation: first {ng} generated frame(s), game frame interval {:.1} ms", step.interval * 1e3);
        }
    }
    p.was_capped = state == NOT_GENERATING && step.capped;
    fps::fg(state, ng as c_int + 1);
    ng as c_int
}
