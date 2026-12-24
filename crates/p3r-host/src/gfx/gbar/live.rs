use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int};
use std::ptr::{addr_of_mut, null};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::*};

use super::rule::{Barrier, Cmd, Host, Since, State, Stats, host_barrier};
use crate::gfx::vk::*;
use crate::gfx::draw::{DISP_CLEARED, DISP_PEND};
use crate::gfx::vka;

/// The replay's command buffer being recorded.
static TARGET: AtomicUsize = AtomicUsize::new(0);

struct Replay {
    state: State,
    stats: Stats,
    reported: Stats,
}

/// Touched only while recording into [`TARGET`] and by the replay's own calls here. The replay records
/// one submission at a time (the worker, or a submitting thread under the submit lock).
struct ReplayOnly(UnsafeCell<Replay>);
// SAFETY: see above.
unsafe impl Sync for ReplayOnly {}

static REPLAY: ReplayOnly = ReplayOnly(UnsafeCell::new(Replay {
    state: State::new(),
    stats: Stats { full: 0, narrow: 0, merged: 0, settled: 0, owed: 0, indirect: 0 },
    reported: Stats { full: 0, narrow: 0, merged: 0, settled: 0, owed: 0, indirect: 0 },
}));

/// # Safety
/// On the replay, and the borrow ends before another is taken.
unsafe fn replay() -> &'static mut Replay {
    unsafe { &mut *REPLAY.0.get() }
}

fn is_target(cb: VkCommandBuffer) -> bool {
    !cb.is_null() && cb.0 == TARGET.load(Relaxed)
}

/// The next layer: the encoder's entries, or the driver's.
#[derive(Clone, Copy)]
struct Next {
    barrier: Option<PFN_vkCmdPipelineBarrier>,
    copy_buffer: Option<PFN_vkCmdCopyBuffer>,
    update_buffer: Option<PFN_vkCmdUpdateBuffer>,
    fill_buffer: Option<PFN_vkCmdFillBuffer>,
    copy_buffer_to_image: Option<PFN_vkCmdCopyBufferToImage>,
    copy_image_to_buffer: Option<PFN_vkCmdCopyImageToBuffer>,
    copy_image: Option<PFN_vkCmdCopyImage>,
    blit_image: Option<PFN_vkCmdBlitImage>,
    resolve_image: Option<PFN_vkCmdResolveImage>,
    clear_color: Option<PFN_vkCmdClearColorImage>,
    clear_depth: Option<PFN_vkCmdClearDepthStencilImage>,
    begin_rendering: Option<PFN_vkCmdBeginRendering>,
    begin_render_pass: Option<PFN_vkCmdBeginRenderPass>,
    dispatch: Option<PFN_vkCmdDispatch>,
    dispatch_indirect: Option<PFN_vkCmdDispatchIndirect>,
    dispatch_base: Option<PFN_vkCmdDispatchBase>,
}

/// Written once by the install, before anything is recorded.
static NEXT: OnceLock<Next> = OnceLock::new();

/// # Safety
/// Only from a hook, which exists in the table only when its next entry does.
unsafe fn next<T>(f: impl FnOnce(&Next) -> Option<T>) -> T {
    // SAFETY: the caller's.
    unsafe { NEXT.get().and_then(f).unwrap_unchecked() }
}

unsafe fn record(cb: VkCommandBuffer, b: Barrier) {
    let (dst, dst_access) = match b {
        Barrier::Narrow { indirect } => {
            let (stage, access) =
                if indirect { (VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT, VK_ACCESS_INDIRECT_COMMAND_READ_BIT) } else { (0, 0) };
            (
                VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT | stage,
                VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT | VK_ACCESS_UNIFORM_READ_BIT | access,
            )
        }
        Barrier::Indirect => (VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT, VK_ACCESS_INDIRECT_COMMAND_READ_BIT),
        Barrier::Settle => (VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT),
    };
    let mb = VkMemoryBarrier { srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT, dstAccessMask: dst_access, ..Default::default() };
    // SAFETY: the next layer's entry, with one memory barrier that outlives the call.
    unsafe {
        next(|n| n.barrier)(cb, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, dst, 0, 1, &mb, 0, null(), 0, null());
    }
}

/// Before a command of kind `cmd` goes into `cb`.
unsafe fn before(cb: VkCommandBuffer, cmd: Cmd) {
    if !is_target(cb) {
        return;
    }
    // SAFETY: recording into the replay's command buffer; the borrow ends here.
    let b = unsafe {
        let r = replay();
        r.state.command(cmd, &mut r.stats)
    };
    if let Some(b) = b {
        unsafe { record(cb, b) };
    }
}

macro_rules! hook {
    ($hook:ident, $field:ident, $cmd:expr, ($($a:ident: $t:ty),*)) => {
        unsafe extern "C" fn $hook(cb: VkCommandBuffer, $($a: $t),*) {
            unsafe {
                before(cb, $cmd);
                next(|n| n.$field)(cb, $($a),*);
            }
        }
    };
}

hook!(copy_buffer, copy_buffer, Cmd::Work, (s: VkBuffer, d: VkBuffer, n: u32, r: *const VkBufferCopy));
hook!(update_buffer, update_buffer, Cmd::Work, (d: VkBuffer, o: u64, n: u64, p: *const std::ffi::c_void));
hook!(fill_buffer, fill_buffer, Cmd::Work, (d: VkBuffer, o: u64, n: u64, v: u32));
hook!(copy_buffer_to_image, copy_buffer_to_image, Cmd::Work, (b: VkBuffer, im: VkImage, l: VkImageLayout, n: u32, r: *const VkBufferImageCopy));
hook!(copy_image_to_buffer, copy_image_to_buffer, Cmd::Work, (im: VkImage, l: VkImageLayout, b: VkBuffer, n: u32, r: *const VkBufferImageCopy));
hook!(copy_image, copy_image, Cmd::Work, (s: VkImage, sl: VkImageLayout, d: VkImage, dl: VkImageLayout, n: u32, r: *const VkImageCopy));
hook!(blit_image, blit_image, Cmd::Work, (s: VkImage, sl: VkImageLayout, d: VkImage, dl: VkImageLayout, n: u32, r: *const VkImageBlit, f: VkFilter));
hook!(resolve_image, resolve_image, Cmd::Work, (s: VkImage, sl: VkImageLayout, d: VkImage, dl: VkImageLayout, n: u32, r: *const VkImageResolve));
hook!(clear_color, clear_color, Cmd::Work, (im: VkImage, l: VkImageLayout, v: *const VkClearColorValue, n: u32, r: *const VkImageSubresourceRange));
hook!(clear_depth, clear_depth, Cmd::Work, (im: VkImage, l: VkImageLayout, v: *const VkClearDepthStencilValue, n: u32, r: *const VkImageSubresourceRange));
hook!(begin_rendering, begin_rendering, Cmd::Work, (ri: *const VkRenderingInfo));
hook!(begin_render_pass, begin_render_pass, Cmd::Work, (rb: *const VkRenderPassBeginInfo, sc: VkSubpassContents));
hook!(dispatch, dispatch, Cmd::Dispatch, (x: u32, y: u32, z: u32));
hook!(dispatch_indirect, dispatch_indirect, Cmd::DispatchIndirect, (b: VkBuffer, o: u64));
hook!(dispatch_base, dispatch_base, Cmd::Dispatch, (bx: u32, by: u32, bz: u32, x: u32, y: u32, z: u32));

/// A full barrier covers anything pending; any other (a layout change, the end toward the host) is work of
/// its own, before which what is pending is recorded.
unsafe extern "C" fn pipeline_barrier(
    cb: VkCommandBuffer,
    s: VkPipelineStageFlags,
    d: VkPipelineStageFlags,
    f: VkDependencyFlags,
    nm: u32,
    m: *const VkMemoryBarrier,
    nb: u32,
    b: *const VkBufferMemoryBarrier,
    ni: u32,
    i: *const VkImageMemoryBarrier,
) {
    let (mut full, mut since_none) = (false, false);
    for k in 0..nm as usize {
        // SAFETY: the caller passes nm barriers.
        let mb = unsafe { &*m.add(k) };
        match host_barrier(s, d, mb.srcAccessMask, mb.dstAccessMask, nb != 0 || ni != 0) {
            Host::Full => {
                full = true;
                break;
            }
            Host::SinceNone => since_none = true,
            Host::Work => {}
        }
    }
    unsafe {
        before(cb, if full { Cmd::Full } else { Cmd::Work });
        next(|n| n.barrier)(cb, s, d, f, nm, m, nb, b, ni, i);
        if since_none && is_target(cb) {
            replay().state.since = Since::None;
        }
    }
}

/// Puts the hooks into the `vk` table. gfx/device/start.rs, after `vka_enc_install`, before anything records.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gbar_install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: device creation: one thread, nothing records yet.
        let t = unsafe { &mut *addr_of_mut!(vka::vk) };
        NEXT.get_or_init(|| Next {
            barrier: t.vkCmdPipelineBarrier,
            copy_buffer: t.vkCmdCopyBuffer,
            update_buffer: t.vkCmdUpdateBuffer,
            fill_buffer: t.vkCmdFillBuffer,
            copy_buffer_to_image: t.vkCmdCopyBufferToImage,
            copy_image_to_buffer: t.vkCmdCopyImageToBuffer,
            copy_image: t.vkCmdCopyImage,
            blit_image: t.vkCmdBlitImage,
            resolve_image: t.vkCmdResolveImage,
            clear_color: t.vkCmdClearColorImage,
            clear_depth: t.vkCmdClearDepthStencilImage,
            begin_rendering: t.vkCmdBeginRendering,
            begin_render_pass: t.vkCmdBeginRenderPass,
            dispatch: t.vkCmdDispatch,
            dispatch_indirect: t.vkCmdDispatchIndirect,
            dispatch_base: t.vkCmdDispatchBase,
        });
        macro_rules! put {
            ($($entry:ident = $hook:ident),*) => {$(
                if t.$entry.is_some() {
                    t.$entry = Some($hook);
                }
            )*};
        }
        put!(
            vkCmdPipelineBarrier = pipeline_barrier,
            vkCmdCopyBuffer = copy_buffer,
            vkCmdUpdateBuffer = update_buffer,
            vkCmdFillBuffer = fill_buffer,
            vkCmdCopyBufferToImage = copy_buffer_to_image,
            vkCmdCopyImageToBuffer = copy_image_to_buffer,
            vkCmdCopyImage = copy_image,
            vkCmdBlitImage = blit_image,
            vkCmdResolveImage = resolve_image,
            vkCmdClearColorImage = clear_color,
            vkCmdClearDepthStencilImage = clear_depth,
            vkCmdBeginRendering = begin_rendering,
            vkCmdBeginRenderPass = begin_render_pass,
            vkCmdDispatch = dispatch,
            vkCmdDispatchIndirect = dispatch_indirect,
            vkCmdDispatchBase = dispatch_base
        );
    });
}

/// The replay's command buffer: a submission's first, or its next part's.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gbar_cb(cb: VkCommandBuffer) {
    // SAFETY: the replay.
    unsafe { replay().state = State::new() };
    TARGET.store(cb.0, Relaxed);
}

/// Before the command buffer ends: what is pending or owed is recorded (a barrier in one part covers the
/// parts after it).
#[unsafe(no_mangle)]
pub extern "C" fn vka_gbar_settle(cb: VkCommandBuffer) {
    // SAFETY: the replay's command buffer, recording.
    unsafe { before(cb, Cmd::Work) };
}

/// A game barrier outside a draw pass: 1 = taken, 0 = the caller records the full barrier.
#[unsafe(no_mangle)]
pub extern "C" fn vka_gbar_game(cb: VkCommandBuffer, bits: u32) -> c_int {
    // SAFETY: the replay (vka_exec.c OP_BARRIER).
    unsafe {
        if !is_target(cb) || crate::gfx::draw::pass::is_open_now() {
            replay().stats.full += 1;
            return 0;
        }
        let r = replay();
        if !r.state.game(bits, &mut r.stats) {
            return 0;
        }
        // The dispatches before it need no barrier of the host's after them: this one is recorded before
        // any other work.
        if DISP_PEND.compare_exchange(cb.0, 0, SeqCst, SeqCst).is_ok() {
            DISP_CLEARED.fetch_add(1, Relaxed);
        }
    }
    1
}

/// The replay's statistics line (every 300 frames): empty when there was nothing.
///
/// # Safety
/// `b` holds `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_gbar_stats(b: *mut c_char, n: usize, frames: f64) {
    // SAFETY: the replay.
    let d = unsafe {
        let r = replay();
        let d = r.stats - r.reported;
        r.reported = r.stats;
        d
    };
    let line = if frames <= 0.0 || d.full + d.narrow + d.merged == 0 {
        String::new()
    } else {
        let per = |v: u64| v as f64 / frames;
        format!(
            "game barriers outside a draw pass per frame: {:.1} full, {:.1} compute-to-compute, {:.1} merged; barriers before other work after them {:.1} pending, {:.1} owed, {:.1} for indirect reads",
            per(d.full),
            per(d.narrow),
            per(d.merged),
            per(d.settled),
            per(d.owed),
            per(d.indirect)
        )
    };
    if n != 0 {
        let len = line.len().min(n - 1);
        // SAFETY: len + 1 <= n.
        unsafe {
            std::ptr::copy_nonoverlapping(line.as_ptr(), b.cast::<u8>(), len);
            *b.add(len) = 0;
        }
    }
}
