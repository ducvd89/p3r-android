//! The present thread and the names the rest of the host calls (`vka_present.c`).
//!
//! One thread, "vk-present", waits for a filled ticket or a new window and presents. The game's thread
//! reserves a ticket and the replay's fills it; the launcher's threads hand the window over and set the
//! overlay's blocks.

use super::one::{self, Present};
use super::pass::{self, Drv as PassDrv};
use super::queue::{Fences, Queue};
use super::swapchain;
use super::thread::{self, Prev, ThreadDrv};
use crate::gfx::nvn::obj::Tex;
use crate::gfx::vka::{self, v, Fmt, Img};
use crate::gfx::vk::*;
use crate::{vlog, vred};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{addr_of, null, null_mut};
use std::sync::LazyLock;

unsafe extern "C" {
    // <android/native_window.h>
    fn ANativeWindow_acquire(w: *mut ANativeWindow);
    fn ANativeWindow_release(w: *mut ANativeWindow);
}

unsafe extern "C" {
    // vka_worker.c: the replay worker is up, so a ticket is waited for.
    fn vka_worker_on() -> c_int;
    // vka_dev.c: the last fence reserved, its submission may still be recording.
    fn vka_fence_last() -> u64;
    // vka_tex.c: a reference to a held image, and one taken from a texture object.
    fn vka_tex_ref(im: *mut Img) -> *mut Img;
    fn vka_tex_acquire(serial: u64) -> *mut Img;
    fn vka_tex_drop(im: *mut Img);
    fn vka_fmt_of(nvn: c_int, f: *mut Fmt) -> c_int;
    // gfx/fence/live.rs, gfx/gate/live.rs, gfx/submit/live.rs, gfx/ctl/shot.rs, gfx/perf/live.rs,
    // gfx/device/hooks.rs, gfx/fps.rs, gfx/replay/capi.rs: the host's own halves.
    fn vka_hung() -> c_int;
    fn vka_hang_ns() -> u64;
    fn vka_tl_wait(s: VkSemaphore, v: u64, timeout_ns: u64) -> VkResult;
    fn vka_device_lost(what: *const c_char);
    fn vka_gate_pending() -> c_int;
    fn vka_gate_drain(timeout_ns: u64) -> c_int;
    fn vka_qhold_add(k: c_int, ns: u64);
    fn vka_fence_queued() -> u64;
    fn vka_ctl_shot_record(cb: VkCommandBuffer, im: *mut Img, fmt: VkFormat, cx: c_int, cy: c_int, cw: c_int, ch: c_int);
    fn vka_ctl_shot_done(fence: VkFence);
    fn vka_perf_thread(nice: c_int);
    fn vka_perf_frame(period_s: f64);
    fn vka_fp_host(who: *const c_char) -> u64;
    fn vka_fps_note(shown: c_int, generated: c_int);
    fn vka_b2t_snap_tick();
    // gfx/framegen/present.rs: the images to present before this frame.
    fn vka_fg_frame(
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
    ) -> c_int;
}

/// The queue: its own lock and nothing around it, so the game's, the replay's and the launcher's
/// threads never wait for the present thread.
static Q: LazyLock<Queue> = LazyLock::new(Queue::default);

/// The fences [`Queue::fill`] reads.
struct FencesLive;

impl Fences for FencesLive {
    fn queued(&self) -> u64 {
        // SAFETY: the device is up.
        unsafe { vka_fence_queued() }
    }
    fn last(&self) -> u64 {
        // SAFETY: a plain call.
        unsafe { vka_fence_last() }
    }
    fn worker_on(&self) -> bool {
        // SAFETY: a plain call.
        unsafe { vka_worker_on() != 0 }
    }
    fn drop_pin(&self, im: *mut Img) {
        // SAFETY: the caller took the reference.
        unsafe { vka_tex_drop(im) };
    }
}

// ---------- the thread ----------

fn present_main() {
    // SAFETY: this thread's own name and priority.
    unsafe {
        libc::pthread_setname_np(libc::pthread_self(), c"vk-present".as_ptr());
    }
    // SAFETY: a NUL-terminated name that outlives the call.
    let _f = unsafe { vka_fp_host(c"vk-present".as_ptr()) };
    unsafe { vka_perf_thread(-8) };
    // The present belongs to this thread alone: no static, no lock.
    let mut p = Present::default();
    let mut prev = Prev::default();
    let mut d = live::Android::default();
    loop {
        thread::step(&Q, &mut p, &mut prev, &mut d);
    }
}

/// `vka_present_init`: starts the present thread.
#[unsafe(no_mangle)]
pub extern "C" fn vka_present_init() {
    // The thread is up before a ticket is waited for: with `thread_up` set first and no thread, the
    // game would wait for a take that never comes.
    match std::thread::Builder::new().name("vk-present".to_owned()).spawn(present_main) {
        Ok(th) => {
            drop(th); // dropping the handle detaches it, as the C's pthread_detach does
            Q.thread_up();
        }
        Err(_) => vred!("cannot start the present thread"),
    }
}

// ---------- the queue's public names ----------

/// `vka_present_reserve`: the game's thread.
#[unsafe(no_mangle)]
pub extern "C" fn vka_present_reserve() -> u64 {
    Q.reserve()
}

/// `vka_present_fill`: the replay's thread, once every submission before this one has gone to the queue.
///
/// # Safety
/// `t` is a `tex_t`, `crop` null or 4 ints, `pin` a reference or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_present_fill(tk: u64, t: *const Tex, period_s: f64, crop: *const c_int, pin: *mut Img) {
    // SAFETY: the caller's.
    let t = unsafe { &*t };
    // SAFETY: null or 4 ints.
    let crop = if crop.is_null() { None } else { Some(unsafe { &*crop.cast::<[i32; 4]>() }) };
    unsafe { vka_perf_frame(period_s) };
    unsafe { vka_b2t_snap_tick() };
    Q.fill(tk, t, period_s, crop, pin, &FencesLive);
}

/// `vka_present_inline`: reserve and fill at once, the window texture pinned.
///
/// # Safety
/// `t` is a `tex_t` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_present_inline(t: *const Tex, period_s: f64, crop: *const c_int) -> u64 {
    // SAFETY: a tex_t or null.
    let pin = unsafe { crate::gfx::tex::capi::vka_tex_acquire_tex(t.cast()) };
    let tk = Q.reserve();
    // SAFETY: the caller's.
    unsafe { vka_present_fill(tk, t, period_s, crop, pin) };
    tk
}

/// `mtl_present_wait`: until that present has been handed to the queue.
///
/// # Safety
/// `ticket` is one this run reserved.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_present_wait(ticket: u64) {
    Q.wait(ticket);
}

/// `mtl_present_flush`: every ticket reserved so far.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_present_flush() {
    Q.flush();
}

/// `mtl_present_progress`: the tickets reserved and shown.
///
/// # Safety
/// both pointers are valid, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mtl_present_progress(queued: *mut u64, done: *mut u64) {
    let (q, d) = Q.progress();
    if !queued.is_null() {
        // SAFETY: the caller's.
        unsafe { *queued = q };
    }
    if !done.is_null() {
        // SAFETY: the caller's.
        unsafe { *done = d };
    }
}

/// `mtl_acquire_fence`: the fence of the commits that drew the image when it was last presented.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_acquire_fence(presented: u64) -> u64 {
    Queue::acquire_fence(presented)
}

/// `mtl_presented_time`: a present's time on the `now` clock in seconds; 0 not yet, negative dropped.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_presented_time(ticket: u64) -> f64 {
    Q.presented_time(ticket)
}

/// `mtl_has_window`: whether a surface is up.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_has_window() -> c_int {
    swapchain::HAS_SURFACE.load(std::sync::atomic::Ordering::Relaxed) as c_int
}

/// `mtl_display_hz`: the screen's maximum refresh rate, 0 without a window.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_display_hz() -> c_int {
    if !swapchain::HAS_SURFACE.load(std::sync::atomic::Ordering::Relaxed) {
        0
    } else {
        let ns = swapchain::REFRESH_NS.load(std::sync::atomic::Ordering::Relaxed);
        if ns != 0 {
            (1e9 / ns as f64 + 0.5) as c_int
        } else {
            60
        }
    }
}

/// `vka_refresh_ns`: the panel's refresh period, 0 when it is not known.
#[unsafe(no_mangle)]
pub extern "C" fn vka_refresh_ns() -> u64 {
    swapchain::REFRESH_NS.load(std::sync::atomic::Ordering::Relaxed)
}

/// `mtl_fps_target`: the target frame rate.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_fps_target() -> c_int {
    60
}

/// `mtl_drawable_ns_take`: the ns spent in the swapchain acquire, taken and zeroed.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_drawable_ns_take() -> u64 {
    swapchain::DRAWABLE_NS.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// `vka_present_rates`: the pace line's two figures.
///
/// # Safety
/// both pointers are valid, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_present_rates(fps: *mut c_int, hz: *mut f64) {
    let (f, h) = swapchain::rates();
    if !fps.is_null() {
        // SAFETY: the caller's.
        unsafe { *fps = f };
    }
    if !hz.is_null() {
        // SAFETY: the caller's.
        unsafe { *hz = h };
    }
}

// ---------- the launcher's ----------

/// the launcher's threads, before or after the host starts.
pub fn set_window(w: *mut ANativeWindow) {
    // SAFETY: the window is the launcher's, alive until it is released.
    Q.set_window(w, |w| unsafe { ANativeWindow_acquire(w) }, |w| unsafe { ANativeWindow_release(w) });
}

/// where the letterboxed picture sits in the window's free space.
pub fn set_picture_place(x: f32, y: f32) {
    let x = x.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    swapchain::PLACE_X.store((x * 10000.0 + 0.5) as c_int, std::sync::atomic::Ordering::Relaxed);
    swapchain::PLACE_Y.store((y * 10000.0 + 0.5) as c_int, std::sync::atomic::Ordering::Relaxed);
}

/// the compositor's queue lead, 0 = unavailable.
pub fn set_presentation_deadline(ns: u64) {
    swapchain::DEADLINE.store(ns, std::sync::atomic::Ordering::Relaxed);
}

/// `vka_swap_rb`: the readback of a presented image. Nothing is read back for this game.
#[unsafe(no_mangle)]
pub extern "C" fn vka_swap_rb() -> c_int {
    0
}

// `mtl_xv_window_tex` is what the submit asks of the window texture.
#[unsafe(no_mangle)]
pub extern "C" fn mtl_xv_window_tex(_serial: u64) {}

// ---------- the panel's line ----------

/// `vka_panel_tick`: a pacing period in whole refreshes of the panel.
#[unsafe(no_mangle)]
pub extern "C" fn vka_panel_tick(period_ns: u64) -> u64 {
    super::panel::tick(period_ns, swapchain::PANEL_NS.load(std::sync::atomic::Ordering::Relaxed), true, false)
}

/// `vka_panel_line`: the panel's period and the on-screen intervals in refreshes, one line per
/// statistics window of the game's thread.
///
/// # Safety
/// `iv_ms` holds `n` intervals.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_panel_line(frame: u64, iv_ms: *const f64, n: c_int, nominal_ns: u64, tick_ns: u64) {
    let p = swapchain::PANEL_NS.load(std::sync::atomic::Ordering::Relaxed);
    let seed = swapchain::PANEL_SEED.load(std::sync::atomic::Ordering::Relaxed);
    let reference = if p != 0 { p as f64 / 1e6 } else if seed != 0 { seed as f64 / 1e6 } else { 1000.0 / 60.0 };
    let mut h = [0u32; 5];
    let (mut none, mut gone) = (0u32, 0u32);
    // SAFETY: n intervals.
    for &v in unsafe { std::slice::from_raw_parts(iv_ms, n.max(0) as usize) } {
        if v < 0.0 {
            gone += 1;
            continue;
        }
        if !(v > 0.0) {
            none += 1;
            continue;
        }
        let k = (v / reference + 0.5).floor() as usize;
        h[if k < 2 { 1 } else if k > 3 { 4 } else { k }] += 1;
    }
    let src = if nominal_ns == 0 {
        "no pacing"
    } else if p == 0 {
        "fallback: no measured refresh"
    } else if super::panel::fit(nominal_ns, p) == nominal_ns && tick_ns == nominal_ns && nominal_ns % p != 0 {
        "fallback: no whole number of refreshes"
    } else {
        "panel"
    };
    // The companion is not in this build, so its state is "not in this build" and it asked no polls.
    let comp = "not in this build";
    let (timed, presents, late) = (
        swapchain::GRID_TIMED.swap(0, std::sync::atomic::Ordering::Relaxed),
        swapchain::GRID_PRESENTS.swap(0, std::sync::atomic::Ordering::Relaxed),
        swapchain::GRID_LATE.swap(0, std::sync::atomic::Ordering::Relaxed),
    );
    vlog!(
        "panel up to frame {}: refresh {:.3} ms ({:.2} Hz, {}); acquire pacer {:.3} ms a frame ({}); on-screen for 1 / 2 / 3 / 4+ refreshes: {} / {} / {} / {} frames, no timing {}, discarded {}; desired present times on the grid: {} of {} presents, {} started over late; companion {}",
        frame,
        reference,
        1000.0 / reference,
        if p != 0 { "measured" } else if seed != 0 { "the driver's figure, not measured yet" } else { "not known, 60 Hz assumed" },
        tick_ns as f64 / 1e6,
        src,
        h[1],
        h[2],
        h[3],
        h[4],
        none,
        gone,
        timed,
        presents,
        late,
        comp
    );
}

// ---------- the driver ----------

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    use super::*;

    /// The real driver: every call goes to the device or to the host's own halves.
    pub struct Android {
        p: pass::live::Android,
    }

    impl Default for Android {
        fn default() -> Self {
            Android { p: pass::live::Android }
        }
    }

    // SAFETY throughout: the device is up before any thread that presents runs, and every struct outlives
    // the call it is passed to.
    impl PassDrv for Android {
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
            self.p.img_barrier(cb, img, from, to)
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            self.p.barrier(cb)
        }
    }

    // SAFETY throughout: as above.
    impl swapchain::Drv for Android {
        fn device_up(&self) -> bool {
            // SAFETY: the device is up before any thread that presents runs.
            unsafe { !v().dev.is_null() }
        }
        fn display_timing(&self) -> bool {
            unsafe { v().display_timing != 0 }
        }
        fn has_android_surface(&self) -> bool {
            unsafe { v().has_android_surface != 0 }
        }
        fn now_ns(&self) -> u64 {
            crate::clock::now_ns()
        }
        fn surface_capabilities(&mut self, surf: VkSurfaceKHR, caps: &mut VkSurfaceCapabilitiesKHR) -> VkResult {
            unsafe { vka::vkGetPhysicalDeviceSurfaceCapabilitiesKHR(v().pd, surf, caps) }
        }
        fn surface_format_count(&mut self, surf: VkSurfaceKHR) -> u32 {
            let mut n = 0;
            // SAFETY: a null array asks for the count only.
            unsafe { vka::vkGetPhysicalDeviceSurfaceFormatsKHR(v().pd, surf, &mut n, null_mut()) };
            n
        }
        fn surface_formats(&mut self, surf: VkSurfaceKHR, count: u32, out: &mut [VkSurfaceFormatKHR]) -> u32 {
            let mut n = count;
            // SAFETY: out holds `count` structs.
            unsafe { vka::vkGetPhysicalDeviceSurfaceFormatsKHR(v().pd, surf, &mut n, out.as_mut_ptr()) };
            n
        }
        fn window_size(&mut self, win: *mut ANativeWindow) -> (c_int, c_int) {
            // SAFETY: the window is the launcher's.
            unsafe { (ANativeWindow_getWidth(win), ANativeWindow_getHeight(win)) }
        }
        fn release_window(&mut self, w: *mut ANativeWindow) {
            // SAFETY: the caller holds a reference to it.
            unsafe { ANativeWindow_release(w) };
        }
        fn queue_idle(&mut self) {
            unsafe { vka::vka_queue_idle() };
        }
        fn create_swapchain(&mut self, ci: &VkSwapchainCreateInfoKHR, out: &mut VkSwapchainKHR) -> VkResult {
            unsafe { vka::vkCreateSwapchainKHR(v().dev, ci, null(), out) }
        }
        fn swapchain_images(&mut self, swap: VkSwapchainKHR, out: &mut [VkImage]) -> u32 {
            let mut n = out.len() as u32;
            // SAFETY: out holds out.len() images.
            unsafe { vka::vkGetSwapchainImagesKHR(v().dev, swap, &mut n, out.as_mut_ptr()) };
            n
        }
        fn create_semaphore(&mut self, out: &mut VkSemaphore) -> VkResult {
            let ci = VkSemaphoreCreateInfo::default();
            unsafe { vka::vkCreateSemaphore(v().dev, &ci, null(), out) }
        }
        fn destroy_semaphore(&mut self, s: VkSemaphore) {
            unsafe { vka::vkDestroySemaphore(v().dev, s, null()) }
        }
        fn create_image_view(&mut self, img: VkImage, fmt: VkFormat, out: &mut VkImageView) -> VkResult {
            let vi = VkImageViewCreateInfo {
                image: img,
                viewType: VK_IMAGE_VIEW_TYPE_2D,
                format: fmt,
                subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
                ..Default::default()
            };
            unsafe { vka::vkCreateImageView(v().dev, &vi, null(), out) }
        }
        fn destroy_image_view(&mut self, view: VkImageView) {
            unsafe { vka::vkDestroyImageView(v().dev, view, null()) }
        }
        fn destroy_swapchain(&mut self, s: VkSwapchainKHR) {
            unsafe { vka::vkDestroySwapchainKHR(v().dev, s, null()) }
        }
        fn destroy_surface(&mut self, s: VkSurfaceKHR) {
            unsafe { vka::vkDestroySurfaceKHR(v().inst, s, null()) }
        }
        fn create_surface(&mut self, win: *mut ANativeWindow, out: &mut VkSurfaceKHR) -> VkResult {
            let si = VkAndroidSurfaceCreateInfoKHR { window: win, ..Default::default() };
            unsafe { vka::vkCreateAndroidSurfaceKHR(v().inst, &si, null(), out) }
        }
        fn surface_support(&mut self, s: VkSurfaceKHR) -> bool {
            let mut ok = 0;
            unsafe { vka::vkGetPhysicalDeviceSurfaceSupportKHR(v().pd, v().qf, s, &mut ok) };
            ok != 0
        }
        fn refresh_cycle(&mut self, swap: VkSwapchainKHR) -> Option<u64> {
            if unsafe { (*addr_of!(vka::vk)).vkGetRefreshCycleDurationGOOGLE }.is_none() {
                return None;
            }
            let mut rc = VkRefreshCycleDurationGOOGLE::default();
            if unsafe { vka::vkGetRefreshCycleDurationGOOGLE(v().dev, swap, &mut rc) } == 0 {
                Some(rc.refreshDuration)
            } else {
                None
            }
        }
        fn past_presentation_timing(&mut self, swap: VkSwapchainKHR, out: &mut [VkPastPresentationTimingGOOGLE]) -> Option<u32> {
            if unsafe { (*addr_of!(vka::vk)).vkGetPastPresentationTimingGOOGLE }.is_none() {
                return None;
            }
            let mut n = out.len() as u32;
            // SAFETY: out holds out.len() structs.
            if unsafe { vka::vkGetPastPresentationTimingGOOGLE(v().dev, swap, &mut n, out.as_mut_ptr()) } < 0 {
                None
            } else {
                Some(n)
            }
        }
        fn set_frame_rate(&mut self, win: *mut ANativeWindow, fps: c_int) -> c_int {
            swapchain::live::set_frame_rate(win, fps)
        }
        fn as_pass(&mut self) -> &mut dyn PassDrv {
            &mut self.p
        }
    }

    // SAFETY throughout: as above.
    impl one::Drv for Android {
        fn hung(&self) -> bool {
            unsafe { vka_hung() != 0 }
        }
        fn hang_ns(&self) -> u64 {
            unsafe { vka_hang_ns() }
        }
        fn tl_wait(&mut self, s: VkSemaphore, v: u64, timeout_ns: u64) -> VkResult {
            unsafe { vka_tl_wait(s, v, timeout_ns) }
        }
        fn device_lost(&mut self, what: &CStr) {
            // SAFETY: a NUL-terminated string that outlives the call.
            unsafe { vka_device_lost(what.as_ptr()) };
        }
        fn queue_lock(&mut self) {
            // SAFETY: the C initialized the mutex.
            unsafe { libc::pthread_mutex_lock(v().qmu.get()) };
        }
        fn queue_unlock(&mut self) {
            // SAFETY: locked above.
            unsafe { libc::pthread_mutex_unlock(v().qmu.get()) };
        }
        fn gate_pending(&self) -> c_int {
            unsafe { vka_gate_pending() }
        }
        fn gate_drain(&mut self, timeout_ns: u64) -> c_int {
            unsafe { vka_gate_drain(timeout_ns) }
        }
        fn qhold_add(&mut self, k: c_int, ns: u64) {
            unsafe { vka_qhold_add(k, ns) };
        }
        fn queue(&self) -> VkQueue {
            unsafe { v().q }
        }
        fn physical(&self) -> VkPhysicalDevice {
            unsafe { v().pd }
        }
        fn queue_family(&self) -> u32 {
            unsafe { v().qf }
        }
        fn timeline(&self) -> VkSemaphore {
            unsafe { v().tl }
        }
        fn tl_queued(&self) -> u64 {
            unsafe { v().tl_queued.load(std::sync::atomic::Ordering::Acquire) }
        }
        fn tl_host(&self) -> bool {
            unsafe { v().tl_host != 0 }
        }
        fn driver_id(&self) -> c_int {
            unsafe { v().driver_id }
        }
        fn fps_limit(&self) -> c_int {
            crate::frame_cap::nxhost_fps_limit_get()
        }
        fn tex_ref(&mut self, im: *mut Img) -> *mut Img {
            unsafe { vka_tex_ref(im) }
        }
        fn tex_acquire(&mut self, serial: u64) -> *mut Img {
            unsafe { vka_tex_acquire(serial) }
        }
        fn tex_drop(&mut self, im: *mut Img) {
            unsafe { vka_tex_drop(im) };
        }
        fn fmt_of(&mut self, nvn: c_int, out: &mut Fmt) -> c_int {
            unsafe { vka_fmt_of(nvn, out) }
        }
        fn create_command_pool(&mut self, ci: &VkCommandPoolCreateInfo, out: &mut VkCommandPool) -> VkResult {
            unsafe { vka::vkCreateCommandPool(v().dev, ci, null(), out) }
        }
        fn allocate_command_buffer(&mut self, pool: VkCommandPool, out: &mut VkCommandBuffer) -> VkResult {
            let ai = VkCommandBufferAllocateInfo { commandPool: pool, level: VK_COMMAND_BUFFER_LEVEL_PRIMARY, commandBufferCount: 1, ..Default::default() };
            unsafe { vka::vkAllocateCommandBuffers(v().dev, &ai, out) }
        }
        fn create_fence(&mut self, signaled: bool, out: &mut VkFence) -> VkResult {
            let fi = VkFenceCreateInfo { flags: if signaled { VK_FENCE_CREATE_SIGNALED_BIT } else { 0 }, ..Default::default() };
            unsafe { vka::vkCreateFence(v().dev, &fi, null(), out) }
        }
        fn wait_for_fence(&mut self, f: VkFence, timeout_ns: u64) -> VkResult {
            unsafe { vka::vkWaitForFences(v().dev, 1, addr_of!(f), VK_TRUE, timeout_ns) }
        }
        fn reset_fence(&mut self, f: VkFence) {
            unsafe { vka::vkResetFences(v().dev, 1, addr_of!(f)) };
        }
        fn reset_command_buffer(&mut self, cb: VkCommandBuffer) {
            unsafe { vka::vkResetCommandBuffer(cb, 0) };
        }
        fn begin_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult {
            let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
            unsafe { vka::vkBeginCommandBuffer(cb, &bi) }
        }
        fn end_command_buffer(&mut self, cb: VkCommandBuffer) -> VkResult {
            unsafe { vka::vkEndCommandBuffer(cb) }
        }
        fn acquire_next_image(&mut self, swap: VkSwapchainKHR, sem: VkSemaphore, timeout_ns: u64, out: &mut u32) -> VkResult {
            unsafe { vka::vkAcquireNextImageKHR(v().dev, swap, timeout_ns, sem, VkFence::NULL, out) }
        }
        fn format_properties(&mut self, fmt: VkFormat, out: &mut VkFormatProperties) {
            unsafe { vka::vkGetPhysicalDeviceFormatProperties(v().pd, fmt, out) };
        }
        fn cmd_clear_color_image(&mut self, cb: VkCommandBuffer, img: VkImage, layout: VkImageLayout, color: &[f32; 4]) {
            let c = VkClearColorValue { float32: *color };
            let rg = VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 };
            unsafe { vka::vkCmdClearColorImage(cb, img, layout, addr_of!(c), 1, addr_of!(rg)) };
        }
        fn cmd_blit_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, blit: &VkImageBlit, filter: VkFilter) {
            unsafe { vka::vkCmdBlitImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, blit, filter) };
        }
        fn queue_submit(&mut self, si: &VkSubmitInfo, fence: VkFence) -> VkResult {
            unsafe { vka::vkQueueSubmit(v().q, 1, si, fence) }
        }
        fn queue_present(&mut self, pi: &VkPresentInfoKHR) -> VkResult {
            unsafe { vka::vkQueuePresentKHR(v().q, pi) }
        }
        fn shot_record(&mut self, cb: VkCommandBuffer, im: *mut Img, fmt: VkFormat, cx: c_int, cy: c_int, cw: c_int, ch: c_int) {
            unsafe { vka_ctl_shot_record(cb, im, fmt, cx, cy, cw, ch) };
        }
        fn shot_done(&mut self, fence: VkFence) {
            unsafe { vka_ctl_shot_done(fence) };
        }
    }

    // SAFETY throughout: as above.
    impl ThreadDrv for Android {
        fn fg_frame(
            &mut self,
            serial: u64,
            crop: Option<&[i32; 4]>,
            period: f64,
            fence: u64,
            format: c_int,
            acq_s: f64,
            game_wait_s: f64,
            generated: &mut [*mut Img; thread::FG_MAX],
            hold: &mut f64,
            out_period: &mut f64,
        ) -> c_int {
            // SAFETY: `generated` holds FG_MAX pointers and the out parameters are this frame's.
            unsafe {
                vka_fg_frame(
                    serial,
                    crop.map_or(null(), |c| c.as_ptr()),
                    period,
                    fence,
                    format,
                    acq_s,
                    game_wait_s,
                    generated.as_mut_ptr(),
                    hold,
                    out_period,
                )
            }
        }
        fn fps_note(&mut self, shown: bool, generated: bool) {
            unsafe { vka_fps_note(shown as c_int, generated as c_int) };
        }
        fn game_frame_shown(&mut self) {
            crate::frame::shown();
        }
    }

    unsafe extern "C" {
        // <android/native_window.h>
        fn ANativeWindow_getWidth(w: *mut ANativeWindow) -> c_int;
        fn ANativeWindow_getHeight(w: *mut ANativeWindow) -> c_int;
    }
}