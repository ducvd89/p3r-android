//! One present (`vka_present.c`'s `present_one`): the swapchain is made again when it must be, the
//! window texture is held, the picture is drawn into a swapchain image by whichever of the five passes
//! fits, and the copy and the present go to the queue under its lock.
//!
//! The order is the C's, and it matters: the frame's fence is waited for in steps so that a hang ends
//! the wait, the fence is reset only after a successful acquire, the gate loop takes the lock when it
//! ends and lets it go around each drain, and the wanted present time is worked out after the submit
//! and before the present, all under that lock.

use super::crt::Crt;
use super::fit::{self, display, rotates};
use super::fsr::Fsr;
use super::overlay::Ovl;
use super::pass::{self, Ctx, Drv as PassDrv, Passes};
use super::queue::{Item, Queue};
use super::rot::Rot;
use super::sgsr::Sgsr;
use super::swapchain::{Swap, NFRAME, DEADLINE, DRAWABLE_NS, GRID_LATE, GRID_PRESENTS, GRID_TIMED, HAS_SURFACE, PLACE_X, PLACE_Y, REFRESH_NS};
use crate::gfx::vk::*;
use crate::gfx::vka::{Fmt, Img};
use crate::{vka_env, vred, vred_once};
use std::ffi::{c_int, CStr};
use std::sync::atomic::{AtomicU32, Ordering::*};

/// `VK_DRIVER_ID_MESA_TURNIP`: a driver that holds a submission back behind a gated one.
const DRIVER_TURNIP: c_int = 6;
/// The longest the present waits for a gate to open, in ns.
const GATE_WAIT_TURNIP: u64 = 30_000_000;
/// A frame's copy: its command buffer, its fence, the acquire's semaphore and the texture it holds.
struct Frame {
    cb: VkCommandBuffer,
    fence: VkFence,
    acq: VkSemaphore,
    held: *mut Img,
}

/// The gate loop's counters, logged every 600 presents.
#[derive(Default)]
struct GateStats {
    n: u64,
    waited: u64,
    left: u64,
    sum: u64,
    max: u64,
}

/// What the present thread holds between presents.
pub struct Present {
    pub swap: Swap,
    pub passes: Passes,
    pub rot: Rot,
    pub fsr: Fsr,
    pub crt: Crt,
    pub sgsr: Sgsr,
    pub ovl: Ovl,
    frames: [Frame; NFRAME as usize],
    ppool: VkCommandPool,
    fi: u32,
    /// `g_pfmt`: the window texture's own format when the image's list has it, else 0.
    pub pfmt: VkFormat,
    /// This game frame's acquire and game-wait times, for the next frame's frame generation.
    pub fg_acq_ns: u64,
    pub fg_gpu_ns: u64,
    last_fmt: VkFormat,
    last_fp: VkFormatProperties,
    told_fsr: bool,
    told_crt: bool,
    told_sgsr: bool,
    /// Four counters of their own, as the C has four: an acquire that failed, a ticket that waited for
    /// a fence the queue was not given, a submission that failed and a present that failed.
    acq_logged: AtomicU32,
    tick_logged: AtomicU32,
    sub_logged: AtomicU32,
    pr_logged: AtomicU32,
    gate: GateStats,
}

impl Default for Present {
    fn default() -> Self {
        Present {
            swap: Swap::default(),
            passes: Passes::default(),
            rot: Rot::default(),
            fsr: Fsr::default(),
            crt: Crt::default(),
            sgsr: Sgsr::default(),
            ovl: Ovl::default(),
            frames: std::array::from_fn(|_| Frame { cb: VkCommandBuffer::NULL, fence: VkFence::NULL, acq: VkSemaphore::NULL, held: std::ptr::null_mut() }),
            ppool: VkCommandPool::NULL,
            fi: 0,
            pfmt: 0,
            fg_acq_ns: 0,
            fg_gpu_ns: 0,
            last_fmt: 0,
            last_fp: VkFormatProperties::default(),
            told_fsr: false,
            told_crt: false,
            told_sgsr: false,
            acq_logged: AtomicU32::new(0),
            tick_logged: AtomicU32::new(0),
            sub_logged: AtomicU32::new(0),
            pr_logged: AtomicU32::new(0),
            gate: GateStats::default(),
        }
    }
}

/// The Vulkan, device and library calls one present makes. [`PassDrv`] is the passes' own half and
/// [`swapchain::Drv`] the swapchain's.
pub trait Drv: PassDrv + super::swapchain::Drv {
    /// `vka_hung`.
    fn hung(&self) -> bool;
    /// `vka_hang_ns`.
    fn hang_ns(&self) -> u64;
    /// `vka_tl_wait`.
    fn tl_wait(&mut self, s: VkSemaphore, v: u64, timeout_ns: u64) -> VkResult;
    /// `vka_device_lost`.
    fn device_lost(&mut self, what: &CStr);
    /// `pthread_mutex_lock(&V.qmu)`.
    fn queue_lock(&mut self);
    /// `pthread_mutex_unlock(&V.qmu)`.
    fn queue_unlock(&mut self);
    /// `vka_gate_pending`.
    fn gate_pending(&self) -> c_int;
    /// `vka_gate_drain`.
    fn gate_drain(&mut self, timeout_ns: u64) -> c_int;
    /// `vka_qhold_add`.
    fn qhold_add(&mut self, k: c_int, ns: u64);
    /// `V.q`.
    fn queue(&self) -> VkQueue;
    /// `V.pd`.
    fn physical(&self) -> VkPhysicalDevice;
    /// `V.qf`.
    fn queue_family(&self) -> u32;
    /// `V.tl`.
    fn timeline(&self) -> VkSemaphore;
    /// `V.tl_queued`, read without the lock.
    fn tl_queued(&self) -> u64;
    /// `V.tl_host`.
    fn tl_host(&self) -> bool;
    /// `V.driver_id`.
    fn driver_id(&self) -> c_int;
    /// `nxhost_fps_limit_get`.
    fn fps_limit(&self) -> c_int;
    /// `vka_tex_ref`.
    fn tex_ref(&mut self, im: *mut Img) -> *mut Img;
    /// `vka_tex_acquire`.
    fn tex_acquire(&mut self, serial: u64) -> *mut Img;
    /// `vka_tex_drop`.
    fn tex_drop(&mut self, im: *mut Img);
    /// `vka_fmt_of`.
    fn fmt_of(&mut self, nvn: c_int, out: &mut Fmt) -> c_int;
    /// `vkCreateCommandPool`.
    fn create_command_pool(&mut self, ci: &VkCommandPoolCreateInfo, out: &mut VkCommandPool) -> VkResult;
    /// `vkAllocateCommandBuffers`, one.
    fn allocate_command_buffer(&mut self, pool: VkCommandPool, out: &mut VkCommandBuffer) -> VkResult;
    /// `vkCreateFence`, signalled or not.
    fn create_fence(&mut self, signaled: bool, out: &mut VkFence) -> VkResult;
    /// `vkWaitForFences`, one, with a timeout.
    fn wait_for_fence(&mut self, f: VkFence, timeout_ns: u64) -> VkResult;
    /// `vkResetFences`, one.
    fn reset_fence(&mut self, f: VkFence);
    /// `vkResetCommandBuffer`.
    fn reset_command_buffer(&mut self, cb: VkCommandBuffer);
    /// `vkBeginCommandBuffer`, one time submit.
    fn begin_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult;
    /// `vkEndCommandBuffer`.
    fn end_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult;
    /// `vkAcquireNextImageKHR`.
    fn acquire_next_image(&mut self, swap: VkSwapchainKHR, sem: VkSemaphore, timeout_ns: u64, out: &mut u32) -> VkResult;
    /// `vkGetPhysicalDeviceFormatProperties`.
    fn format_properties(&mut self, fmt: VkFormat, out: &mut VkFormatProperties);
    /// `vkCmdClearColorImage`.
    fn cmd_clear_color_image(&mut self, cb: VkCommandBuffer, img: VkImage, layout: VkImageLayout, color: &[f32; 4]);
    /// `vkCmdBlitImage`, one region.
    fn cmd_blit_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, blit: &VkImageBlit, filter: VkFilter);
    /// `vkQueueSubmit`, one.
    fn queue_submit(&mut self, si: &VkSubmitInfo, fence: VkFence) -> VkResult;
    /// `vkQueuePresentKHR`.
    fn queue_present(&mut self, pi: &VkPresentInfoKHR) -> VkResult;
    /// `vka_ctl_shot_record`.
    fn shot_record(&mut self, cb: VkCommandBuffer, im: *mut Img, fmt: VkFormat, cx: c_int, cy: c_int, cw: c_int, ch: c_int);
    /// `vka_ctl_shot_done`.
    fn shot_done(&mut self, fence: VkFence);
}

impl Present {
    /// `present_one`: true = the frame went to the queue. Every way out drops the texture it took.
    pub fn one(&mut self, d: &mut dyn Drv, it: &Item, q: &Queue) -> bool {
        if !HAS_SURFACE.load(Relaxed) || d.hung() {
            return false;
        }
        // Made the first time and again when it was asked for; a present between two of them makes none
        if self.swap.swap.is_null() || self.swap.recreate {
            if !self.swap.swap.is_null() {
                self.destroy_swap(d);
            }
            if !self.create(d) {
                return false;
            }
        }
        let mut im = if !it.src.is_null() { d.tex_ref(it.src) } else { d.tex_acquire(it.t.serial) };
        // the pin only when the serial has no image here either
        if im.is_null() && it.src.is_null() && !it.pin.is_null() {
            im = d.tex_ref(it.pin);
        }
        self.pfmt = present_fmt(it, im, d);
        let ownfmt = !im.is_null() && self.pfmt != pass::raw_unorm_twin(unsafe { (*im).f.vk });
        let k = self.fi % NFRAME;
        self.fi = self.fi.wrapping_add(1);
        if self.frames[k as usize].cb.is_null() {
            self.make_frame(d, k);
        }
        let (cb, fence, acq) = {
            let fr = &self.frames[k as usize];
            (fr.cb, fr.fence, fr.acq)
        };
        // The frame's last copy done, bounded: after a GPU hang nothing more is presented
        while !d.hung() && d.wait_for_fence(fence, 100_000_000) == VK_TIMEOUT {}
        if d.hung() {
            vred_once!("GPU hang: nothing more is presented");
            d.tex_drop(im);
            return false;
        }
        if !self.frames[k as usize].held.is_null() {
            d.tex_drop(self.frames[k as usize].held);
            self.frames[k as usize].held = std::ptr::null_mut();
        }
        // FSR switched off live: frame k's fence is signalled, so its intermediate image is no longer read
        if super::fsr::has_mid(&self.fsr, k) && !super::fsr::wanted() {
            self.fsr.free(d, k);
        }
        let mut idx = 0u32;
        let t0 = d.now_ns();
        let r = d.acquire_next_image(self.swap.swap, acq, 1_000_000_000, &mut idx);
        let dt = d.now_ns().wrapping_sub(t0);
        DRAWABLE_NS.fetch_add(dt, Relaxed);
        self.fg_acq_ns = self.fg_acq_ns.wrapping_add(dt);
        if r == VK_ERROR_OUT_OF_DATE_KHR {
            self.swap.recreate = true;
            d.tex_drop(im);
            return false;
        }
        if r == VK_SUBOPTIMAL_KHR {
            self.swap.suboptimal(d, super::rot::state_of(&self.rot) < 0);
        }
        if r != 0 && r != VK_SUBOPTIMAL_KHR {
            if self.acq_logged.fetch_add(1, Relaxed) < 8 {
                vred!("vkAcquireNextImageKHR {}", r);
            }
            d.tex_drop(im);
            return false;
        }
        // only after a successful acquire
        d.reset_fence(fence);
        d.reset_command_buffer(cb);
        // The C does not look at the result: a frame whose begin failed still goes to the queue, so its
        // fence is signalled and the next use of the frame does not wait for it for ever.
        d.begin_command_buffer(cb);
        let (mut cx, mut cy) = (0, 0);
        let (mut cw, mut ch) = if im.is_null() { (1, 1) } else { (unsafe { (*im).w } as i32, unsafe { (*im).h } as i32) };
        if it.has_crop && it.crop[2] > 0 && it.crop[3] > 0 {
            cx = it.crop[0];
            cy = it.crop[1];
            cw = it.crop[2];
            ch = it.crop[3];
        }
        let (ew, eh) = display(self.swap.pre, self.swap.ext);
        let fw = fit::aspect_width(std::env::var_os("DM_VK_PICTURE_ASPECT").and_then(|v| v.into_string().ok()).as_deref(), cw, ch);
        let rect = fit::fit_rect(ew, eh, fw, ch, fit::stretch_wanted(), fit::picture_size(), PLACE_X.load(Relaxed), PLACE_Y.load(Relaxed));
        let (dx, dy, dw, dh) = (rect[0], rect[1], rect[2], rect[3]);
        let mut fp = VkFormatProperties::default();
        if !im.is_null() {
            let f = unsafe { (*im).f.vk };
            if f != self.last_fmt {
                d.format_properties(f, &mut self.last_fp);
                self.last_fmt = f;
            }
            fp = self.last_fp;
        }
        let blit = !im.is_null()
            && unsafe { (*im).inited != 0 }
            && unsafe { (*im).aspect == VK_IMAGE_ASPECT_COLOR_BIT }
            && unsafe { (*im).f.kind == 0 }
            && unsafe { (*im).samples == 1 }
            && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT != 0);
        let upscaled = dw > cw || dh > ch;
        // The rotated copy asks for less than the scaling passes: it needs the image sampled, not that
        // the format can be filtered linearly.
        let sampled = |im: *mut Img, linear: bool| -> bool {
            !im.is_null()
                && unsafe { (*im).inited != 0 }
                && unsafe { (*im).aspect == VK_IMAGE_ASPECT_COLOR_BIT }
                && unsafe { (*im).f.kind == 0 }
                && unsafe { (*im).samples == 1 }
                && (unsafe { (*im).usage } & VK_IMAGE_USAGE_SAMPLED_BIT != 0)
                && (!linear || fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0)
        };
        let view = self.swap.views[idx as usize];
        let mut fsr = blit && super::fsr::wanted() && upscaled && sampled(im, true);
        if !fsr && super::fsr::wanted() && !im.is_null() && !self.told_fsr {
            self.told_fsr = true;
            crate::vlog!(
                "FSR wanted but not used: blit {}, picture {}x{} -> {}x{}, usage {:#x}, linear filter {}",
                blit as i32,
                cw,
                ch,
                dw,
                dh,
                unsafe { (*im).usage },
                (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0) as i32
            );
        }
        if fsr && view.is_null() {
            if !self.swap.view_fsr {
                self.swap.recreate = true;
            } else {
                vred_once!("FSR: swapchain image {} has no attachment view: blitted", idx);
            }
            fsr = false;
        }
        let crt = super::crt::mode() != 0 && sampled(im, true) && !view.is_null();
        if super::crt::mode() != 0 && !im.is_null() && !crt && !self.told_crt {
            self.told_crt = true;
            crate::vlog!(
                "CRT wanted but not used: usage {:#x}, linear filter {}, attachment view {}",
                unsafe { (*im).usage },
                (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0) as i32,
                (view != VkImageView::NULL) as i32
            );
        }
        let sgsr = !crt && super::sgsr::wanted() && sampled(im, true) && upscaled && !view.is_null();
        if !crt && super::sgsr::wanted() && !im.is_null() && !sgsr && upscaled && !super::fsr::SGSR_FAILED.load(Relaxed) && !self.told_sgsr {
            self.told_sgsr = true;
            crate::vlog!(
                "SGSR 1 wanted but not used: picture {}x{} -> {}x{}, usage {:#x}, linear filter {}, attachment view {}",
                cw,
                ch,
                dw,
                dh,
                unsafe { (*im).usage },
                (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0) as i32,
                (view != VkImageView::NULL) as i32
            );
        }
        let ctx = self.ctx();
        let mut blit = blit as i32;
        if crt && self.crt.ready(d, &mut self.passes, self.swap.fmt) && self.crt.copy(d, cb, k, idx, im, cx, cy, cw, ch, dx, dy, dw, dh, &ctx) {
            blit = -1;
        } else if sgsr && self.sgsr.ready(d, &mut self.passes, self.swap.fmt) && self.sgsr.copy(d, cb, k, idx, im, cx, cy, cw, ch, dx, dy, dw, dh, &ctx) {
            blit = -1;
        } else if fsr
            && self.fsr.ready(d, &mut self.passes, self.swap.fmt)
            && self.fsr.mid(d, k, dw as u32, dh as u32)
            && self.fsr.copy(d, cb, k, idx, im, cx, cy, cw, ch, dx, dy, dw, dh, &ctx)
        {
            blit = -1;
        } else if rotates(self.swap.pre) || (ownfmt && !view.is_null()) {
            let ok = sampled(im, false) && !view.is_null();
            if ok {
                d.barrier(cb);
            } else if !im.is_null() {
                vred_once!(
                    "window texture serial {} (format {:#x}) cannot be sampled for the rotated copy: presented black",
                    unsafe { (*im).serial },
                    unsafe { (*im).d.format }
                );
            }
            let linear = fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0;
            self.rot.copy(d, &mut self.passes, cb, k, idx, im, ok, cx, cy, cw, ch, dx, dy, dw, dh, linear, &ctx);
            blit = -1;
        } else {
            d.img_barrier(cb, ctx.img(idx), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
        }
        if blit < 0 {
        } else if blit == 0 || dw < ew || dh < eh {
            // the bars: dx or dy is 0 for a picture against an edge
            d.cmd_clear_color_image(cb, ctx.img(idx), VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &pass::BARS);
            d.barrier(cb);
        }
        if blit > 0 {
            d.barrier(cb);
            let (mut y0, mut y1) = (cy, cy + ch);
            if pass::origin_ll() {
                (y0, y1) = (cy + ch, cy);
            }
            let b = VkImageBlit {
                srcSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
                srcOffsets: [VkOffset3D { x: cx, y: y0, z: 0 }, VkOffset3D { x: cx + cw, y: y1, z: 1 }],
                dstSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
                dstOffsets: [VkOffset3D { x: dx, y: dy, z: 0 }, VkOffset3D { x: dx + dw, y: dy + dh, z: 1 }],
            };
            let linear = fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT != 0 && vka_env!("DM_VK_PRESENT_NEAREST", 0) == 0;
            d.cmd_blit_image(cb, unsafe { (*im).img }, ctx.img(idx), &b, if linear { VK_FILTER_LINEAR } else { VK_FILTER_NEAREST });
        } else if !im.is_null() && blit == 0 {
            vred_once!(
                "window texture serial {} (format {:#x}) cannot be blitted to the swapchain: presented black",
                unsafe { (*im).serial },
                unsafe { (*im).d.format }
            );
        }
        if blit >= 0 {
            d.img_barrier(cb, ctx.img(idx), VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
        }
        // the launcher's overlay over the picture (generated frames too)
        self.ovl.draw(d, &mut self.passes, &mut self.rot, cb, k, idx, &ctx);
        if it.src.is_null() {
            d.shot_record(cb, im, self.pfmt, cx, cy, cw, ch);
        }
        d.end_command_buffer(cb);
        let mut vote = it.period;
        if !self.swap.fg_on {
            let lim = d.fps_limit();
            if lim > 0 && vote < 1.0 / f64::from(lim) {
                vote = 1.0 / f64::from(lim);
            }
        }
        self.swap.frame_rate(d, vote);
        self.swap.refresh_poll(d);
        // The frame done on the GPU before the queue lock is taken: a submission that waits for a
        // timeline value still pending can block inside vkQueueSubmit until it is signalled. Only a
        // value already handed to the queue is waited for here.
        if it.fence != 0 && !d.hung() && it.fence <= d.tl_queued() {
            let gt0 = d.now_ns();
            d.tl_wait(d.timeline(), it.fence, d.hang_ns());
            self.fg_gpu_ns = self.fg_gpu_ns.wrapping_add(d.now_ns().wrapping_sub(gt0));
        }
        // No gate pending when the copy goes to the queue: on Turnip the driver would hold the copy
        // back behind the gated work while Android already shows the image.
        let gw_ns = if d.driver_id() == DRIVER_TURNIP { GATE_WAIT_TURNIP } else { 0 };
        let gw_t0 = d.now_ns();
        let mut gw_had = false;
        let mut gw_left;
        loop {
            d.queue_lock();
            gw_left = if d.hung() { 0 } else { d.gate_pending() };
            if gw_left == 0 || gw_ns == 0 || d.now_ns().wrapping_sub(gw_t0) >= gw_ns {
                break;
            }
            d.queue_unlock();
            gw_had = true;
            d.gate_drain(gw_ns.saturating_sub(d.now_ns().wrapping_sub(gw_t0)));
        }
        {
            // under the queue lock
            let w = if gw_had { d.now_ns().wrapping_sub(gw_t0) } else { 0 };
            self.gate.n += 1;
            self.gate.waited += gw_had as u64;
            self.gate.left += (gw_left > 0) as u64;
            self.gate.sum = self.gate.sum.wrapping_add(w);
            if w > self.gate.max {
                self.gate.max = w;
            }
            if self.gate.n == 600 {
                if self.gate.waited != 0 || self.gate.left != 0 {
                    crate::vlog!(
                        "present: {} of {} frames waited for a gate to open ({:.2} ms on average, {:.1} at most), {} went on with one still pending{}",
                        self.gate.waited,
                        self.gate.n,
                        if self.gate.waited != 0 { self.gate.sum as f64 / 1e6 / self.gate.waited as f64 } else { 0.0 },
                        self.gate.max as f64 / 1e6,
                        self.gate.left,
                        if gw_ns != 0 { "" } else { " (DM_VK_PRESENT_GATE_WAIT=0: not waited for)" }
                    );
                }
                self.gate = GateStats::default();
            }
        }
        // Never a wait for a value no earlier submission signals: the queue runs its batches in order.
        let mut wv = [0u64, it.fence];
        if wv[1] > d.tl_queued() {
            if self.tick_logged.fetch_add(1, Relaxed) < 4 {
                vred!("present ticket {} waited for fence {}, {} is the last handed to the queue: waits for that", it.ticket, wv[1], d.tl_queued());
            }
            wv[1] = d.tl_queued();
        }
        // The two structs are built here, after the value was cut, so that no pointer to `wv` exists
        // while it is changed, and both live to the end of the submit.
        let ws = [acq, d.timeline()];
        let stages = [VK_PIPELINE_STAGE_ALL_COMMANDS_BIT; 2];
        let done = self.swap.done[idx as usize];
        let ti = VkTimelineSemaphoreSubmitInfo {
            waitSemaphoreValueCount: if it.fence != 0 { 2 } else { 1 },
            pWaitSemaphoreValues: wv.as_ptr(),
            signalSemaphoreValueCount: 1,
            pSignalSemaphoreValues: wv.as_ptr(),
            ..Default::default()
        };
        let si = VkSubmitInfo {
            pNext: std::ptr::addr_of!(ti).cast(),
            waitSemaphoreCount: if it.fence != 0 { 2 } else { 1 },
            pWaitSemaphores: ws.as_ptr(),
            pWaitDstStageMask: stages.as_ptr(),
            commandBufferCount: 1,
            pCommandBuffers: std::ptr::addr_of!(cb),
            signalSemaphoreCount: 1,
            pSignalSemaphores: std::ptr::addr_of!(done),
            ..Default::default()
        };
        let th0 = d.now_ns();
        let r = if d.hung() { VK_ERROR_DEVICE_LOST } else { d.queue_submit(&si, fence) };
        let th1 = d.now_ns();
        let mut pr = r;
        if r == 0 {
            pr = self.present_time(d, it, idx);
        }
        d.qhold_add(0, th1.wrapping_sub(th0));
        d.qhold_add(1, d.now_ns().wrapping_sub(th1));
        d.queue_unlock();
        self.frames[k as usize].held = im;
        if r == 0 {
            d.shot_done(fence);
        }
        if r == VK_ERROR_DEVICE_LOST || pr == VK_ERROR_DEVICE_LOST {
            d.device_lost(if r != 0 { c"the present's submission" } else { c"vkQueuePresentKHR" });
        }
        if r != 0 {
            if self.sub_logged.fetch_add(1, Relaxed) < 8 {
                vred!("present submission {}", r);
            }
            return false;
        }
        if pr == VK_ERROR_OUT_OF_DATE_KHR {
            self.swap.recreate = true;
        } else if pr == VK_SUBOPTIMAL_KHR {
            self.swap.suboptimal(d, super::rot::state_of(&self.rot) < 0);
        } else if pr != 0 {
            if self.pr_logged.fetch_add(1, Relaxed) < 8 {
                vred!("vkQueuePresentKHR {}", pr);
            }
        }
        self.swap.timing_poll(d, q);
        true
    }

    /// The wanted present time and the present itself, under the queue lock.
    fn present_time(&mut self, d: &mut dyn Drv, it: &Item, idx: u32) -> VkResult {
        let period = (if it.hold > 0.0 { it.hold } else { it.period } * 1e9) as u64;
        let rns = REFRESH_NS.load(Relaxed);
        // With frame generation every image gets a time too, at least one refresh after the one before
        let period = if self.swap.fg_on && rns != 0 && period < rns { rns } else { period };
        let mut grid = 0u64;
        if !self.swap.fg_on && it.ticket != 0 && self.swap.measured.period != 0 {
            let lim = d.fps_limit();
            let mut per = period;
            if lim > 0 && per < 1_000_000_000 / lim as u64 {
                per = 1_000_000_000 / lim as u64;
            }
            let lead = DEADLINE.load(Relaxed);
            let (g, late) = self.swap.grid.next_deadline(self.swap.measured.last, self.swap.measured.period, per, d.now_ns(), lead);
            grid = g;
            if grid != 0 {
                self.swap.last_desired = 0;
                GRID_TIMED.fetch_add(1, Relaxed);
                if late {
                    GRID_LATE.fetch_add(1, Relaxed);
                }
            }
        } else {
            self.swap.grid.last = 0;
        }
        if it.ticket != 0 {
            GRID_PRESENTS.fetch_add(1, Relaxed);
        }
        let mut want = 0u64;
        if grid != 0 {
            want = grid.wrapping_sub(self.swap.measured.period / 2);
        } else if rns != 0 && (period > rns * 3 / 2 || self.swap.fg_on) {
            // hold each image for its present period: the panel refreshes faster than the game presents
            let now = d.now_ns();
            let mut w = if self.swap.last_desired != 0 { self.swap.last_desired.wrapping_add(period) } else { now };
            if w < now {
                w = now;
            }
            self.swap.last_desired = w;
            want = w.wrapping_sub(rns / 2);
        } else {
            self.swap.last_desired = 0;
        }
        let pt = VkPresentTimeGOOGLE { presentID: it.ticket as u32, desiredPresentTime: want, ..Default::default() };
        let ptv = VkPresentTimesInfoGOOGLE { swapchainCount: 1, pTimes: &pt, ..Default::default() };
        let done = self.swap.done[idx as usize];
        let pi = VkPresentInfoKHR {
            pNext: if d.display_timing() { std::ptr::addr_of!(ptv).cast() } else { std::ptr::null() },
            waitSemaphoreCount: 1,
            pWaitSemaphores: std::ptr::addr_of!(done),
            swapchainCount: 1,
            pSwapchains: std::ptr::addr_of!(self.swap.swap),
            pImageIndices: std::ptr::addr_of!(idx),
            ..Default::default()
        };
        d.queue_present(&pi)
    }

    fn create(&mut self, d: &mut dyn Drv) -> bool {
        let rot = &mut self.rot;
        let passes = &mut self.passes;
        self.swap.create(d, &mut |f: VkFormat, d: &mut dyn pass::Drv| rot.ready(d, passes, f), super::fsr::wanted())
    }

    /// `swap_destroy(0)`: the swapchain goes, the surface stays, and every frame's held texture and
    /// FSR image go with it. The swapchain is taken out while the callbacks run, so they can borrow
    /// the rest of this.
    fn destroy_swap(&mut self, d: &mut dyn Drv) {
        let frames = &mut self.frames;
        let fsr = &mut self.fsr;
        let mut swap = std::mem::replace(&mut self.swap, Swap::default());
        swap.destroy(
            d,
            false,
            |k: u32| drop_held(frames, k),
            |k: u32, d: &mut dyn pass::Drv| fsr.free(d, k),
        );
        self.swap = swap;
    }

    /// `window_take`: the launcher's window becomes this one's and the surface and swapchain are made
    /// for it.
    pub fn window_take(&mut self, d: &mut dyn Drv, w: *mut ANativeWindow) {
        let frames = &mut self.frames;
        let fsr = &mut self.fsr;
        let rot = &mut self.rot;
        let passes = &mut self.passes;
        let mut swap = std::mem::replace(&mut self.swap, Swap::default());
        swap.window_take(
            d,
            w,
            |k: u32| drop_held(frames, k),
            |k: u32, d: &mut dyn pass::Drv| fsr.free(d, k),
            &mut |f: VkFormat, d: &mut dyn pass::Drv| rot.ready(d, passes, f),
            super::fsr::wanted(),
        );
        self.swap = swap;
    }

    fn make_frame(&mut self, d: &mut dyn Drv, k: u32) {
        if self.ppool.is_null() {
            let pi = VkCommandPoolCreateInfo { flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, queueFamilyIndex: d.queue_family(), ..Default::default() };
            d.create_command_pool(&pi, &mut self.ppool);
        }
        let fr = &mut self.frames[k as usize];
        d.allocate_command_buffer(self.ppool, &mut fr.cb);
        d.create_fence(true, &mut fr.fence);
        d.create_semaphore(&mut fr.acq);
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            pre: self.swap.pre,
            ext: self.swap.ext,
            fmt: self.swap.fmt,
            pfmt: self.pfmt,
            views: self.swap.views.iter().copied().collect(),
            imgs: self.swap.imgs.iter().copied().collect(),
        }
    }

    /// The gate loop's counters, for a test.
    #[cfg(test)]
    pub fn gate_stats(&self) -> (u64, u64, u64) {
        (self.gate.n, self.gate.waited, self.gate.left)
    }

    /// What frame `k` still holds of the window texture. The hand back is [`tex_drop`], which only
    /// the Android build fills in, so a test reads this instead of watching the driver.
    #[cfg(test)]
    pub fn held_of(&self, k: u32) -> *mut Img {
        self.frames[k as usize].held
    }
}

/// `vka_tex_drop`, which only the Android build links.
#[cfg(all(target_os = "android", not(test)))]
fn tex_drop(im: *mut Img) {
    // SAFETY: the present thread took the reference.
    unsafe { crate::gfx::vka::vka_tex_drop(im) };
}

/// Off Android and in a test there is no texture cache to hand it back to.
#[cfg(not(all(target_os = "android", not(test))))]
fn tex_drop(im: *mut Img) {
    let _ = im;
}

/// `swap_destroy`'s half for one frame: what it still holds of the window texture goes.
fn drop_held(frames: &mut [Frame; NFRAME as usize], k: u32) {
    let fr = &mut frames[k as usize];
    if !fr.held.is_null() {
        tex_drop(fr.held);
        fr.held = std::ptr::null_mut();
    }
}

/// `present_fmt`: the window texture's own format when the image's format list has it, else the
/// image's own. A generated frame (`src`) is copied bit for bit, so it keeps the image's format.
pub fn present_fmt(it: &Item, im: *mut Img, d: &mut dyn Drv) -> VkFormat {
    if im.is_null() {
        return VK_FORMAT_UNDEFINED;
    }
    // SAFETY: the present thread holds the image.
    let (image, list, nvn) = unsafe { ((*im).f.vk, (*im).fl, it.t.d.format) };
    let own = pass::raw_unorm_twin(image);
    let mut wf = Fmt::default();
    if !it.src.is_null() || d.fmt_of(nvn, &mut wf) == 0 {
        return own;
    }
    let w = pass::raw_unorm_twin(wf.vk);
    if w == own || !(list.has(image as u32, w as u32) || list.has(image as u32, wf.vk as u32)) {
        return own;
    }
    static TOLD: AtomicU32 = AtomicU32::new(0);
    if TOLD.fetch_add(1, Relaxed) == 0 {
        crate::vlog!(
            "present: window texture serial {} (NVN format {:#x}, VkFormat {}) shares an image of VkFormat {}: presented through a view in its own format",
            it.t.serial,
            nvn,
            wf.vk,
            image
        );
    }
    w
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::gfx::present::pass::tests as pt;
    use crate::gfx::present::swapchain;
    use crate::gfx::present::swapchain::tests as st;
    use std::ffi::c_void;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, MutexGuard};

    /// The scaling switches are read from the environment and the swapchain's shared state is statics,
    /// both process-wide, so the tests that touch either run one at a time. The lock is the swapchain's,
    /// the one those statics live in.
    fn env() -> MutexGuard<'static, ()> {
        swapchain::tests::lock()
    }

    /// The shared statics back to what a fresh run has, so a test that reads one counts only its own.
    fn reset_shared() {
        REFRESH_NS.store(0, Relaxed);
        swapchain::FPS_SET.store(0, Relaxed);
        DEADLINE.store(0, Relaxed);
        GRID_TIMED.store(0, Relaxed);
        GRID_PRESENTS.store(0, Relaxed);
        GRID_LATE.store(0, Relaxed);
        DRAWABLE_NS.store(0, Relaxed);
        PLACE_X.store(swapchain::PLACE_DEFAULT, Relaxed);
        PLACE_Y.store(swapchain::PLACE_DEFAULT, Relaxed);
        HAS_SURFACE.store(false, Relaxed);
    }

    /// A driver that answers as it is told and keeps every call of this module's half in order.
    pub struct Fake {
        p: pt::Fake,
        s: st::Fake,
        /// Every call of [`Drv`], in order.
        pub log: Vec<String>,
        /// The game's frames counted as shown.
        pub game_frames: u32,
        pub hung: bool,
        pub hang_ns_v: u64,
        pub tl_wait_r: VkResult,
        pub acq_r: VkResult,
        pub sub_r: VkResult,
        pub pr_r: VkResult,
        pub lost: bool,
        pub tl_queued_v: u64,
        pub driver: c_int,
        pub fps: c_int,
        pub gate_p: c_int,
        pub gate_d: c_int,
        pub now: u64,
        pub locked: bool,
        /// The surface's current transform, handed back by `surface_capabilities`.
        pub turn: VkSurfaceTransformFlagBitsKHR,
        /// The panel's refresh period, handed back by `refresh_cycle`.
        pub refresh_v: Option<u64>,
        /// The textures handed out and not dropped yet.
        pub refs: Vec<*mut Img>,
        pub drops: Vec<*mut Img>,
        /// The wanted present time of every present, in order.
        pub wants: Vec<u64>,
        /// The ticket of every present, in order.
        pub tickets: Vec<u64>,
        pub submits: u32,
        pub fence_waits: u32,
        pub timeout_r: VkResult,
        pub img: *mut Img,
        /// Swapchains made and destroyed, for the swapchain's own lifecycle.
        pub swaps_made: u32,
        pub swaps_gone: u32,
        pub create_r: VkResult,
        /// Where every blit landed, as (dx, dy, dw, dh).
        pub blits: Vec<(i32, i32, i32, i32)>,
        /// Surfaces destroyed, shared with the thread that runs the loop.
        pub surf_gone: std::sync::Arc<AtomicU32>,
        /// The acquire stands here until `release` is set, for a test that reads from another thread.
        /// `in_acquire` says it has come in, to the thread that reads.
        pub hold: bool,
        pub in_acquire: Arc<AtomicBool>,
        pub release: Arc<AtomicBool>,
        /// The format cannot be filtered linearly: the scaling passes stay off, the rotated copy does not.
        pub no_linear: bool,
    }

    impl Fake {
        pub fn new() -> Fake {
            Fake {
                p: pt::Fake::new(),
                s: st::Fake::new(),
                log: Vec::new(),
                game_frames: 0,
                hung: false,
                hang_ns_v: 0,
                tl_wait_r: 0,
                acq_r: 0,
                sub_r: 0,
                pr_r: 0,
                lost: false,
                tl_queued_v: 0,
                driver: 0,
                fps: 0,
                gate_p: 0,
                gate_d: 0,
                now: 1_000_000_000,
                locked: false,
                turn: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
                refresh_v: None,
                refs: Vec::new(),
                drops: Vec::new(),
                wants: Vec::new(),
                tickets: Vec::new(),
                submits: 0,
                fence_waits: 0,
                timeout_r: 0,
                img: std::ptr::null_mut(),
                swaps_made: 0,
                swaps_gone: 0,
                create_r: 0,
                blits: Vec::new(),
                surf_gone: std::sync::Arc::new(AtomicU32::new(0)),
                hold: false,
                in_acquire: Arc::new(AtomicBool::new(false)),
                release: Arc::new(AtomicBool::new(false)),
                no_linear: false,
            }
        }

        fn step(&mut self, name: &str) {
            self.log.push(name.into());
        }

        /// A window texture of `w` x `h` that can be blitted and sampled.
        pub fn give(&mut self, w: u32, h: u32) -> *mut Img {
            let mut im: Img = unsafe { std::mem::zeroed() };
            im.serial = 9;
            im.w = w;
            im.h = h;
            im.f.vk = VK_FORMAT_R8G8B8A8_UNORM;
            im.usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
            im.aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            im.samples = 1;
            im.inited = 1;
            let im = Box::into_raw(Box::new(im));
            self.img = im;
            im
        }
    }

    impl Drv for Fake {
        fn hung(&self) -> bool {
            self.hung
        }
        fn hang_ns(&self) -> u64 {
            self.hang_ns_v
        }
        fn tl_wait(&mut self, _s: VkSemaphore, _v: u64, _timeout_ns: u64) -> VkResult {
            self.step("tl_wait");
            self.tl_wait_r
        }
        fn device_lost(&mut self, _what: &CStr) {
            self.step("lost");
            self.lost = true;
        }
        fn queue_lock(&mut self) {
            self.step("lock");
            self.locked = true;
        }
        fn queue_unlock(&mut self) {
            self.step("unlock");
            self.locked = false;
        }
        fn gate_pending(&self) -> c_int {
            self.gate_p
        }
        fn gate_drain(&mut self, _timeout_ns: u64) -> c_int {
            self.step("drain");
            // a drain that takes the whole wait, so the loop ends
            self.now = self.now.wrapping_add(GATE_WAIT_TURNIP);
            self.gate_d
        }
        fn qhold_add(&mut self, k: c_int, _ns: u64) {
            self.step(if k == 0 { "hold0" } else { "hold1" });
        }
        fn queue(&self) -> VkQueue {
            VkQueue(1)
        }
        fn physical(&self) -> VkPhysicalDevice {
            VkPhysicalDevice(1)
        }
        fn queue_family(&self) -> u32 {
            0
        }
        fn timeline(&self) -> VkSemaphore {
            VkSemaphore(2)
        }
        fn tl_queued(&self) -> u64 {
            self.tl_queued_v
        }
        fn tl_host(&self) -> bool {
            true
        }
        fn driver_id(&self) -> c_int {
            self.driver
        }
        fn fps_limit(&self) -> c_int {
            self.fps
        }
        fn tex_ref(&mut self, im: *mut Img) -> *mut Img {
            self.step("tex_ref");
            self.refs.push(im);
            im
        }
        fn tex_acquire(&mut self, _serial: u64) -> *mut Img {
            self.step("tex_acquire");
            if self.img.is_null() {
                return std::ptr::null_mut();
            }
            self.refs.push(self.img);
            self.img
        }
        fn tex_drop(&mut self, im: *mut Img) {
            self.step("tex_drop");
            self.drops.push(im);
        }
        fn fmt_of(&mut self, _nvn: c_int, _out: &mut Fmt) -> c_int {
            -1
        }
        fn create_command_pool(&mut self, _ci: &VkCommandPoolCreateInfo, out: &mut VkCommandPool) -> VkResult {
            self.step("pool");
            *out = VkCommandPool(3);
            0
        }
        fn allocate_command_buffer(&mut self, _pool: VkCommandPool, out: &mut VkCommandBuffer) -> VkResult {
            self.step("cb");
            *out = VkCommandBuffer(4);
            0
        }
        fn create_fence(&mut self, _signaled: bool, out: &mut VkFence) -> VkResult {
            self.step("fence");
            *out = VkFence(5);
            0
        }
        fn wait_for_fence(&mut self, _f: VkFence, _timeout_ns: u64) -> VkResult {
            self.step("wait");
            self.fence_waits += 1;
            // a fence that never comes ends in a hang
            if self.timeout_r == VK_TIMEOUT {
                self.hung = true;
            }
            self.timeout_r
        }
        fn reset_fence(&mut self, _f: VkFence) {
            self.step("reset_fence");
        }
        fn reset_command_buffer(&mut self, _cb: VkCommandBuffer) {
            self.step("reset_cb");
        }
        fn begin_command_buffer(&mut self, _cb: VkCommandBuffer) -> VkResult {
            self.step("begin");
            0
        }
        fn end_command_buffer(&mut self, _cb: VkCommandBuffer) -> VkResult {
            self.step("end");
            0
        }
        fn acquire_next_image(&mut self, _swap: VkSwapchainKHR, _sem: VkSemaphore, _timeout_ns: u64, out: &mut u32) -> VkResult {
            self.step("acquire");
            // A test that reads from another thread while the present stands here
            if self.hold {
                self.in_acquire.store(true, Relaxed);
                for _ in 0..2_000_000 {
                    if self.release.load(Relaxed) {
                        break;
                    }
                    std::hint::spin_loop();
                }
                self.in_acquire.store(false, Relaxed);
            }
            *out = 0;
            self.acq_r
        }
        fn format_properties(&mut self, _fmt: VkFormat, out: &mut VkFormatProperties) {
            self.step("fmtprops");
            out.optimalTilingFeatures = VK_FORMAT_FEATURE_BLIT_SRC_BIT;
            if !self.no_linear {
                out.optimalTilingFeatures |= VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
            }
        }
        fn cmd_clear_color_image(&mut self, _cb: VkCommandBuffer, _img: VkImage, _layout: VkImageLayout, _color: &[f32; 4]) {
            self.step("clear");
        }
        fn cmd_blit_image(&mut self, _cb: VkCommandBuffer, _src: VkImage, _dst: VkImage, blit: &VkImageBlit, _filter: VkFilter) {
            self.step("blit");
            let (x0, y0) = (blit.dstOffsets[0].x, blit.dstOffsets[0].y);
            self.blits.push((x0, y0, blit.dstOffsets[1].x - x0, blit.dstOffsets[1].y - y0));
        }
        fn queue_submit(&mut self, _si: &VkSubmitInfo, _fence: VkFence) -> VkResult {
            self.step("submit");
            self.submits += 1;
            self.sub_r
        }
        fn queue_present(&mut self, pi: &VkPresentInfoKHR) -> VkResult {
            self.step("present");
            if !pi.pNext.is_null() {
                // SAFETY: the present's own pNext points at its VkPresentTimesInfoGOOGLE.
                let t = unsafe { &*(pi.pNext.cast::<VkPresentTimesInfoGOOGLE>()) };
                // SAFETY: swapchainCount is 1.
                let pt = unsafe { *t.pTimes };
                self.tickets.push(pt.presentID as u64);
                self.wants.push(pt.desiredPresentTime);
            } else {
                self.tickets.push(0);
                self.wants.push(0);
            }
            self.pr_r
        }
        fn shot_record(&mut self, _cb: VkCommandBuffer, _im: *mut Img, _fmt: VkFormat, _cx: c_int, _cy: c_int, _cw: c_int, _ch: c_int) {
            self.step("shot");
        }
        fn shot_done(&mut self, _fence: VkFence) {
            self.step("shot_done");
        }
    }

    // SAFETY: the fake answers every call itself.
    impl PassDrv for Fake {
        fn dev(&self) -> VkDevice {
            self.p.dev()
        }
        fn device_proc_addr(&mut self, name: &CStr) -> Option<PFN_vkVoidFunction> {
            self.p.device_proc_addr(name)
        }
        fn table_shader_module(&self) -> Option<PFN_vkCreateShaderModule> {
            self.p.table_shader_module()
        }
        fn table_pipelines(&self) -> Option<PFN_vkCreateGraphicsPipelines> {
            self.p.table_pipelines()
        }
        fn create_shader_module(&mut self, ci: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            self.p.create_shader_module(ci, out)
        }
        fn destroy_shader_module(&mut self, m: VkShaderModule) {
            self.p.destroy_shader_module(m)
        }
        fn create_pipeline_layout(&mut self, ci: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            self.p.create_pipeline_layout(ci, out)
        }
        fn create_graphics_pipelines(&mut self, ci: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            self.p.create_graphics_pipelines(ci, out)
        }
        fn destroy_pipeline(&mut self, p: VkPipeline) {
            self.p.destroy_pipeline(p)
        }
        fn create_descriptor_set_layout(&mut self, ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            self.p.create_descriptor_set_layout(ci, out)
        }
        fn create_descriptor_pool(&mut self, ci: &VkDescriptorPoolCreateInfo, out: &mut VkDescriptorPool) -> VkResult {
            self.p.create_descriptor_pool(ci, out)
        }
        fn allocate_descriptor_sets(&mut self, ai: &VkDescriptorSetAllocateInfo, sets: &mut [VkDescriptorSet]) -> VkResult {
            self.p.allocate_descriptor_sets(ai, sets)
        }
        fn create_sampler(&mut self, ci: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            self.p.create_sampler(ci, out)
        }
        fn update_descriptor_sets(&mut self, writes: &[VkWriteDescriptorSet]) {
            self.p.update_descriptor_sets(writes)
        }
        fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
            self.p.cmd_bind_pipeline(cb, p)
        }
        fn cmd_bind_descriptor_sets(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, first_set: u32, sets: &[VkDescriptorSet]) {
            self.p.cmd_bind_descriptor_sets(cb, lay, first_set, sets)
        }
        fn cmd_push_constants(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, stage: VkShaderStageFlags, vals: &[u32]) {
            self.p.cmd_push_constants(cb, lay, stage, vals)
        }
        fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport) {
            self.p.cmd_set_viewport(cb, v)
        }
        fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, r: &VkRect2D) {
            self.p.cmd_set_scissor(cb, r)
        }
        fn cmd_draw(&mut self, cb: VkCommandBuffer) {
            self.p.cmd_draw(cb)
        }
        fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
            self.p.cmd_begin_rendering(cb, ri)
        }
        fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
            self.p.cmd_end_rendering(cb)
        }
        fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkImage, regions: &[VkBufferImageCopy]) {
            self.p.cmd_copy_buffer_to_image(cb, src, dst, regions)
        }
        fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            self.p.create_image(ci, out)
        }
        fn image_memory_requirements(&mut self, img: VkImage, out: &mut VkMemoryRequirements) {
            self.p.image_memory_requirements(img, out)
        }
        fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            self.p.allocate_memory(ai, out)
        }
        fn free_memory(&mut self, m: VkDeviceMemory) {
            self.p.free_memory(m)
        }
        fn bind_image_memory(&mut self, img: VkImage, mem: VkDeviceMemory) -> VkResult {
            self.p.bind_image_memory(img, mem)
        }
        fn create_image_view(&mut self, ci: &VkImageViewCreateInfo, out: &mut VkImageView) -> VkResult {
            self.p.create_image_view(ci, out)
        }
        fn destroy_image_view(&mut self, v: VkImageView) {
            self.p.destroy_image_view(v)
        }
        fn destroy_image(&mut self, img: VkImage) {
            self.p.destroy_image(img)
        }
        fn create_buffer(&mut self, ci: &VkBufferCreateInfo, out: &mut VkBuffer) -> VkResult {
            self.p.create_buffer(ci, out)
        }
        fn buffer_memory_requirements(&mut self, b: VkBuffer, out: &mut VkMemoryRequirements) {
            self.p.buffer_memory_requirements(b, out)
        }
        fn bind_buffer_memory(&mut self, b: VkBuffer, mem: VkDeviceMemory) -> VkResult {
            self.p.bind_buffer_memory(b, mem)
        }
        fn map_memory(&mut self, mem: VkDeviceMemory, out: &mut *mut c_void) -> VkResult {
            self.p.map_memory(mem, out)
        }
        fn destroy_buffer(&mut self, b: VkBuffer) {
            self.p.destroy_buffer(b)
        }
        fn mem_type(&self, bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
            self.p.mem_type(bits, want, avoid)
        }
        fn queue_idle(&mut self) {
            self.p.queue_idle()
        }
        fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, from: VkImageLayout, to: VkImageLayout) {
            self.step("img_barrier");
            self.p.img_barrier(cb, img, from, to)
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            self.step("barrier");
            self.p.barrier(cb)
        }
    }

    // SAFETY: the fake answers every call itself.
    impl swapchain::Drv for Fake {
        fn device_up(&self) -> bool {
            self.s.device_up()
        }
        fn display_timing(&self) -> bool {
            true
        }
        fn has_android_surface(&self) -> bool {
            self.s.has_android_surface()
        }
        fn now_ns(&self) -> u64 {
            self.now
        }
        fn surface_capabilities(&mut self, surf: VkSurfaceKHR, caps: &mut VkSurfaceCapabilitiesKHR) -> VkResult {
            let r = self.s.surface_capabilities(surf, caps);
            caps.currentTransform = self.turn;
            caps.supportedTransforms |= self.turn;
            r
        }
        fn surface_format_count(&mut self, surf: VkSurfaceKHR) -> u32 {
            self.s.surface_format_count(surf)
        }
        fn surface_formats(&mut self, surf: VkSurfaceKHR, count: u32, out: &mut [VkSurfaceFormatKHR]) -> u32 {
            self.s.surface_formats(surf, count, out)
        }
        fn window_size(&mut self, win: *mut ANativeWindow) -> (i32, i32) {
            self.s.window_size(win)
        }
        fn release_window(&mut self, w: *mut ANativeWindow) {
            self.s.release_window(w)
        }
        fn queue_idle(&mut self) {
            swapchain::Drv::queue_idle(&mut self.s)
        }
        fn create_swapchain(&mut self, ci: &VkSwapchainCreateInfoKHR, out: &mut VkSwapchainKHR) -> VkResult {
            self.swaps_made += 1;
            let r = self.s.create_swapchain(ci, out);
            if self.create_r != 0 {
                self.create_r
            } else {
                r
            }
        }
        fn swapchain_images(&mut self, swap: VkSwapchainKHR, out: &mut [VkImage]) -> u32 {
            self.s.swapchain_images(swap, out)
        }
        fn create_semaphore(&mut self, out: &mut VkSemaphore) -> VkResult {
            self.s.create_semaphore(out)
        }
        fn destroy_semaphore(&mut self, s: VkSemaphore) {
            self.s.destroy_semaphore(s)
        }
        fn create_image_view(&mut self, img: VkImage, fmt: VkFormat, out: &mut VkImageView) -> VkResult {
            swapchain::Drv::create_image_view(&mut self.s, img, fmt, out)
        }
        fn destroy_image_view(&mut self, v: VkImageView) {
            swapchain::Drv::destroy_image_view(&mut self.s, v)
        }
        fn destroy_swapchain(&mut self, s: VkSwapchainKHR) {
            self.swaps_gone += 1;
            self.s.destroy_swapchain(s)
        }
        fn destroy_surface(&mut self, s: VkSurfaceKHR) {
            self.surf_gone.fetch_add(1, Relaxed);
            self.s.destroy_surface(s)
        }
        fn create_surface(&mut self, win: *mut ANativeWindow, out: &mut VkSurfaceKHR) -> VkResult {
            self.s.create_surface(win, out)
        }
        fn surface_support(&mut self, s: VkSurfaceKHR) -> bool {
            self.s.surface_support(s)
        }
        fn refresh_cycle(&mut self, swap: VkSwapchainKHR) -> Option<u64> {
            self.refresh_v
        }
        fn past_presentation_timing(&mut self, swap: VkSwapchainKHR, out: &mut [VkPastPresentationTimingGOOGLE]) -> Option<u32> {
            self.s.past_presentation_timing(swap, out)
        }
        fn set_frame_rate(&mut self, win: *mut ANativeWindow, fps: i32) -> i32 {
            self.s.set_frame_rate(win, fps)
        }
        fn as_pass(&mut self) -> &mut dyn PassDrv {
            self
        }
    }

    /// A [`Present`] with a made swapchain of 1920x1080 and three images, and the driver to run it on.
    fn made() -> (Present, Fake) {
        let mut p = Present::default();
        HAS_SURFACE.store(true, Relaxed);
        p.swap.surf = VkSurfaceKHR(3);
        p.swap.swap = VkSwapchainKHR(7);
        p.swap.fmt = VK_FORMAT_B8G8R8A8_UNORM;
        p.swap.ext = VkExtent2D { width: 1920, height: 1080 };
        p.swap.nimg = 3;
        for i in 0..3 {
            p.swap.imgs[i] = VkImage(100 + i as u64);
            p.swap.done[i] = VkSemaphore(300 + i as u64);
            p.swap.views[i] = VkImageView(100 + i as u64);
        }
        (p, Fake::new())
    }

    fn item(period: f64, ticket: u64) -> Item {
        Item {
            t: unsafe { std::mem::zeroed() },
            period,
            crop: [0; 4],
            has_crop: false,
            ticket,
            fence: 0,
            src: std::ptr::null_mut(),
            hold: 0.0,
            pin: std::ptr::null_mut(),
        }
    }

    fn queue() -> Queue {
        Queue::default()
    }

    /// A blit: the picture fills the swapchain image, so no bars and no scaling pass.
    #[test]
    fn a_blit_present_records_the_calls_in_the_c_order() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        let log = &d.log;
        let at = |n: &str| log.iter().position(|s| s == n).unwrap_or_else(|| panic!("{n} not in {log:?}"));
        assert!(at("acquire") < at("reset_fence"));
        assert!(at("reset_fence") < at("reset_cb"));
        assert!(at("reset_cb") < at("begin"));
        assert!(at("begin") < at("blit"));
        assert!(at("blit") < at("end"));
        assert!(at("end") < at("lock"));
        assert!(at("lock") < at("submit"));
        assert!(at("submit") < at("present"));
        assert!(at("present") < at("unlock"));
        // the fence is waited for before the acquire, and reset only after it
        assert!(at("wait") < at("acquire"));
        assert!(at("acquire") < at("reset_fence"));
        // the queue lock is free afterwards and the texture is still held by the frame
        assert!(!d.locked, "the queue lock is left held");
        assert_eq!(d.drops.len(), 0, "the texture went too early");
        assert_eq!(d.refs.len(), 1);
        // a shot is recorded for a game frame
        assert!(log.contains(&"shot".to_string()));
        assert!(log.contains(&"shot_done".to_string()));
    }

    /// The held texture of frame k goes when frame k comes round again: its fence was waited for at the
    /// start of that present, so the texture it held is no longer read. Three presents come back to
    /// frame 0, as [`NFRAME`] frames are in flight.
    #[test]
    fn the_texture_of_the_frame_before_is_returned() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        let first = d.img;
        assert_eq!(p.held_of(0), first, "the frame did not keep the texture");
        // the next two come back to frames 1 and 2: frame 0 keeps what it holds
        assert!(p.one(&mut d, &it, &q));
        assert!(p.one(&mut d, &it, &q));
        assert!(d.drops.is_empty(), "a frame let go before its turn came round");
        assert_eq!(p.held_of(0), first);
        // and the fourth comes back to frame 0, whose fence was waited for
        assert!(p.one(&mut d, &it, &q));
        assert_eq!(d.drops, vec![first], "the frame let go of what it held");
        assert_eq!(p.held_of(0), d.img, "and took the new one");
    }

    /// The swapchain is made the first time and never again on its own: a present between two of them
    /// makes none.
    #[test]
    fn the_swapchain_is_made_once_and_then_left_alone() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        p.swap.swap = VkSwapchainKHR::NULL; // no swapchain yet
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q), "the first present makes one");
        assert!(!p.swap.swap.is_null(), "no swapchain was made");
        assert_eq!(d.swaps_made, 1);
        assert_eq!(d.swaps_gone, 0, "there was none to destroy");
        // the next present makes none: the swapchain is there and nothing asked for a new one
        assert!(p.one(&mut d, &it, &q));
        assert_eq!(d.swaps_made, 1, "the swapchain was made again");
        assert_eq!(d.swaps_gone, 0);
        // with recreate: exactly one is destroyed and one is made
        p.swap.recreate = true;
        assert!(p.one(&mut d, &it, &q));
        assert_eq!(d.swaps_made, 2);
        assert_eq!(d.swaps_gone, 1);
        assert!(!p.swap.recreate, "the new swapchain is not asked for again");
    }

    /// A present that cannot make the swapchain ends there, and drops the texture it took.
    #[test]
    fn a_present_without_a_swapchain_ends_when_the_making_fails() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        p.swap.swap = VkSwapchainKHR::NULL;
        d.create_r = -1;
        let q = queue();
        assert!(!p.one(&mut d, &item(1.0 / 60.0, 1), &q));
        assert!(p.swap.swap.is_null());
        // the texture is taken after the swapchain is made, so there is none to return
        assert!(d.drops.is_empty(), "{:?}", d.drops);
        assert!(!d.log.contains(&"acquire".to_string()), "{:?}", d.log);
    }

    /// A turned swapchain: the rotated copy replaces the blit. The swapchain is made by hand here, so
    /// its preTransform and extent are the ones [`Swap::create`] would have taken for a 90° surface.
    #[test]
    fn a_rotated_surface_copies_through_the_rotated_pass() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.turn = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        d.give(1080, 1920);
        p.swap.pre = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        p.swap.ext = VkExtent2D { width: 1080, height: 1920 };
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"blit".to_string()), "the blit went as well: {:?}", d.log);
        assert!(d.p.draws >= 1, "the rotated copy drew nothing");
    }

    /// A format that cannot be filtered linearly: the rotated copy still goes, the scaling passes do
    /// not start, and no red line is written for the rotated copy.
    #[test]
    fn the_rotated_copy_does_not_ask_for_a_linear_filter() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.turn = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        d.give(1080, 1920);
        d.no_linear = true;
        p.swap.pre = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        p.swap.ext = VkExtent2D { width: 1080, height: 1920 };
        let q = queue();
        assert!(p.one(&mut d, &item(1.0 / 60.0, 1), &q));
        assert!(!d.log.contains(&"blit".to_string()), "the blit went as well: {:?}", d.log);
        assert!(d.p.draws >= 1, "the rotated copy drew nothing");
        // and the same picture unturned is blitted, the filter making no difference to it
        let (mut p2, mut d2) = made();
        d2.give(1920, 1080);
        d2.no_linear = true;
        assert!(p2.one(&mut d2, &item(1.0 / 60.0, 1), &q));
        assert!(d2.log.contains(&"blit".to_string()), "{:?}", d2.log);
    }

    /// FSR 1: the picture is scaled up, so EASU and RCAS run instead of the blit.
    #[test]
    fn an_fsr_present_uses_the_fsr_pass() {
        let _g = env();
        reset_shared();
        // SAFETY: no other test reads the environment while this guard is held.
        unsafe { std::env::set_var("DM_VK_FSR", "1") };
        let (mut p, mut d) = made();
        d.give(960, 540);
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"blit".to_string()), "{:?}", d.log);
        assert_eq!(d.p.draws, 2, "EASU and RCAS");
        // SAFETY: as above.
        unsafe { std::env::set_var("DM_VK_FSR", "") };
    }

    /// The CRT look replaces the scaling step.
    #[test]
    fn a_crt_present_uses_the_crt_pass() {
        let _g = env();
        reset_shared();
        // SAFETY: no other test reads the environment while this guard is held.
        unsafe { std::env::set_var("DM_VK_CRT", "1") };
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"blit".to_string()), "{:?}", d.log);
        assert_eq!(d.p.draws, 1);
        // SAFETY: as above.
        unsafe { std::env::set_var("DM_VK_CRT", "") };
    }

    /// SGSR 1 replaces the blit when the picture is scaled up.
    #[test]
    fn an_sgsr_present_uses_the_sgsr_pass() {
        let _g = env();
        reset_shared();
        // SAFETY: no other test reads the environment while this guard is held.
        unsafe { std::env::set_var("DM_VK_PRESENT_SGSR", "1") };
        let (mut p, mut d) = made();
        d.give(960, 540);
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"blit".to_string()), "{:?}", d.log);
        assert_eq!(d.p.draws, 1);
        // SAFETY: as above.
        unsafe { std::env::set_var("DM_VK_PRESENT_SGSR", "") };
    }

    /// No window texture: the picture is 1x1, nothing is blitted and a shot is still recorded.
    #[test]
    fn a_present_without_a_texture_presents_black() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"blit".to_string()), "{:?}", d.log);
        assert!(d.log.contains(&"clear".to_string()), "the bars were not cleared");
        assert!(d.log.contains(&"shot".to_string()));
        assert_eq!(d.refs.len(), 0, "a texture was taken where there was none");
    }

    /// An acquire that is out of date asks for a new swapchain and drops the texture.
    #[test]
    fn an_acquire_out_of_date_asks_for_a_new_swapchain() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.acq_r = VK_ERROR_OUT_OF_DATE_KHR;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(!p.one(&mut d, &it, &q));
        assert!(p.swap.recreate, "the swapchain was not asked for again");
        assert_eq!(d.drops.len(), 1, "the texture was not returned");
        assert!(!d.log.contains(&"submit".to_string()));
        assert!(!d.locked);
    }

    /// A suboptimal acquire is noted and the present goes on.
    #[test]
    fn a_suboptimal_acquire_goes_on() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.acq_r = VK_SUBOPTIMAL_KHR;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        assert!(d.log.contains(&"submit".to_string()));
        assert_eq!(d.drops.len(), 0);
    }

    /// An acquire that fails for any other reason ends the present and returns the texture.
    #[test]
    fn a_failed_acquire_drops_the_texture() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.acq_r = VK_ERROR_INITIALIZATION_FAILED;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(!p.one(&mut d, &it, &q));
        assert_eq!(d.drops.len(), 1);
        assert!(!d.log.contains(&"submit".to_string()));
        assert!(!p.swap.recreate, "a failed acquire is not an out-of-date one");
    }

    /// A submission that fails ends the present, is logged, and leaves the queue lock free.
    #[test]
    fn a_failed_submit_reports_false() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.sub_r = VK_ERROR_INITIALIZATION_FAILED;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(!p.one(&mut d, &it, &q));
        assert!(!d.log.contains(&"present".to_string()), "a failed submit is not presented");
        assert!(!d.lost, "an ordinary failure is not a lost device");
        assert!(!d.locked, "the queue lock is left held");
        // the texture is still the frame's: it was handed to the queue
        assert_eq!(d.drops.len(), 0);
    }

    /// A lost device is reported, by the submission and by the present.
    #[test]
    fn a_lost_device_is_reported() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.sub_r = VK_ERROR_DEVICE_LOST;
        let q = queue();
        assert!(!p.one(&mut d, &item(1.0 / 60.0, 1), &q));
        assert!(d.lost, "the submission's loss was not reported");
        // a present that answers it loses the device too
        let (mut p2, mut d2) = made();
        d2.give(1920, 1080);
        d2.pr_r = VK_ERROR_DEVICE_LOST;
        assert!(p2.one(&mut d2, &item(1.0 / 60.0, 1), &q));
        assert!(d2.lost);
        // hung before the present: nothing is done at all
        let (mut p3, mut d3) = made();
        d3.give(1920, 1080);
        d3.hung = true;
        assert!(!p3.one(&mut d3, &item(1.0 / 60.0, 1), &q));
        assert!(d3.log.is_empty(), "{:?}", d3.log);
    }

    /// On Turnip the gate loop drains and goes on with one still pending, and counts it.
    #[test]
    fn the_gate_is_drained_on_turnip() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.driver = DRIVER_TURNIP;
        d.gate_p = 1;
        let q = queue();
        assert!(p.one(&mut d, &item(1.0 / 60.0, 1), &q));
        assert!(d.log.contains(&"drain".to_string()), "{:?}", d.log);
        let (n, waited, left) = p.gate_stats();
        assert_eq!(n, 1);
        assert_eq!(waited, 1);
        assert_eq!(left, 1);
        assert!(!d.locked);
    }

    /// A hang during the fence wait ends the present and returns the texture.
    #[test]
    fn a_hang_during_the_fence_wait_ends_the_present() {
        let _g = env();
        reset_shared();
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        d.timeout_r = VK_TIMEOUT;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(!p.one(&mut d, &it, &q));
        assert_eq!(d.drops.len(), 1, "the texture was not returned");
        assert!(!d.log.contains(&"acquire".to_string()), "{:?}", d.log);
        assert!(!d.locked);
    }

    /// 60 frames a second on a 60 Hz panel: one refresh apart, half a refresh before the grid point.
    #[test]
    fn sixty_frames_a_second_on_a_sixty_hertz_panel() {
        let _g = env();
        reset_shared();
        let r = 16_666_666u64;
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        REFRESH_NS.store(r, Relaxed);
        d.refresh_v = Some(r);
        p.swap.measured.period = r;
        p.swap.measured.last = d.now;
        let q = queue();
        let it = item(1.0 / 60.0, 1);
        assert!(p.one(&mut d, &it, &q));
        eprintln!("DBG period={} last={} now={} wants={:?}", p.swap.measured.period, p.swap.measured.last, d.now, d.wants);
        assert_eq!(d.wants.len(), 1);
        let want = d.wants[0];
        assert_eq!(want.wrapping_add(r / 2), d.now.wrapping_add(r), "the target is one refresh out");
        assert_eq!(GRID_TIMED.load(Relaxed), 1);
        assert_eq!(GRID_PRESENTS.load(Relaxed), 1);
        assert_eq!(GRID_LATE.load(Relaxed), 0);
    }

    /// 30 on 60 is two refreshes apart, and 45 on 60 has no grid point at all.
    #[test]
    fn thirty_and_forty_five_on_a_sixty_hertz_panel() {
        let _g = env();
        reset_shared();
        let r = 16_666_666u64;
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        REFRESH_NS.store(r, Relaxed);
        d.refresh_v = Some(r);
        p.swap.measured.period = r;
        p.swap.measured.last = d.now;
        let q = queue();
        assert!(p.one(&mut d, &item(1.0 / 30.0, 1), &q));
        let first = d.wants[0];
        assert_eq!(first.wrapping_add(r / 2), d.now.wrapping_add(r), "the first frame is one refresh out");
        // the next is two refreshes after it
        assert!(p.one(&mut d, &item(1.0 / 30.0, 2), &q));
        assert_eq!(d.wants[1].wrapping_sub(first), 2 * r, "30 fps holds two refreshes");
        // 45 fps is no whole number of refreshes: the chain ends and no time is wanted
        let (mut p2, mut d2) = made();
        d2.give(1920, 1080);
        REFRESH_NS.store(r, Relaxed);
        GRID_TIMED.store(0, Relaxed);
        d2.refresh_v = Some(r);
        p2.swap.measured.period = r;
        p2.swap.measured.last = d2.now;
        assert!(p2.one(&mut d2, &item(1.0 / 45.0, 1), &q));
        assert_eq!(d2.wants[0], 0, "45 fps on 60 Hz has no grid point");
        assert_eq!(GRID_TIMED.load(Relaxed), 0);
    }

    /// With frame generation every image gets a time, at least one refresh after the one before.
    #[test]
    fn generation_paces_every_image() {
        let _g = env();
        reset_shared();
        let r = 16_666_666u64;
        for (n, hz) in [(2u32, 120.0f64), (4, 240.0)] {
            let (mut p, mut d) = made();
            d.give(1920, 1080);
            REFRESH_NS.store(r, Relaxed);
            d.refresh_v = Some(r);
            p.swap.fg_on = true;
            let q = queue();
            let it = item(1.0 / hz, 1);
            assert!(p.one(&mut d, &it, &q), "x{}", n);
            // the period is under one refresh, so it is held for one refresh
            assert_eq!(d.wants[0].wrapping_add(r / 2), d.now, "the first generated image is now");
            assert_eq!(GRID_TIMED.load(Relaxed), 0, "x{}: the grid is not used", n);
        }
    }

    /// A frame that comes too late for its target takes the first grid point it can have, and is late
    /// once; the chain goes on from there.
    #[test]
    fn a_late_frame_takes_the_first_grid_point() {
        let _g = env();
        reset_shared();
        let r = 16_666_666u64;
        let (mut p, mut d) = made();
        d.give(1920, 1080);
        REFRESH_NS.store(r, Relaxed);
        d.refresh_v = Some(r);
        p.swap.measured.period = r;
        p.swap.measured.last = d.now;
        let q = queue();
        assert!(p.one(&mut d, &item(1.0 / 60.0, 1), &q));
        let first = d.wants[0];
        // a hundred refreshes late
        d.now = d.now.wrapping_add(100 * r);
        assert!(p.one(&mut d, &item(1.0 / 60.0, 2), &q));
        assert_eq!(GRID_LATE.load(Relaxed), 1, "the lateness was not counted");
        let late = d.wants[0];
        assert_ne!(late, first.wrapping_add(r), "the chain was carried through the lateness");
        // and the next frame is on time again
        assert!(p.one(&mut d, &item(1.0 / 60.0, 3), &q));
        assert_eq!(GRID_LATE.load(Relaxed), 1, "the lateness was counted twice");
    }
}