//! The window's swapchain (`vka_present.c`): a FIFO chain of images of the launcher's window, made
//! again when the window changes size or the surface turns, and the panel's measured refresh read from
//! the presents that went through it.
//!
//! [`Swap`] belongs to the present thread and holds what the C kept in its file statics. Every Vulkan
//! and window call goes through [`Drv`], so a test can replace the driver; [`live`] is the real one.

use super::fit::{display, quarter, rotates};
use super::panel::{self, Grid, Panel};
use super::pass::Drv as PassDrv;
use super::queue::Queue;
use crate::gfx::vk::*;
use crate::{vlog, vred};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
#[cfg(test)]
use std::sync::{Mutex, MutexGuard};

/// Images in flight.
pub const NFRAME: u32 = 3;
/// The most images a swapchain is asked for.
pub const MAX_IMG: u32 = 8;
/// The highest window frame rate the game used in this long is the one the window gets.
const RATE_HOLD_NS: u64 = 5_000 * 1_000_000;
/// `ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_FIXED_SOURCE`.
const FRAME_RATE_FIXED_SOURCE: i8 = 1;
/// The picture's place, in 1/10000 of the free space: half of it by default.
pub const PLACE_DEFAULT: i32 = 5000;

/// The panel's measured period and its seed, for the game's thread, the frame limiter and the vsync
/// event to read without a lock. Stored after the grid that produced them.
pub static PANEL_NS: AtomicU64 = AtomicU64::new(0);
pub static PANEL_SEED: AtomicU64 = AtomicU64::new(0);

// What the other threads read or write while the present thread is away from them. The present thread
// alone owns the swapchain itself, so everything it shares with the launcher's and the game's threads is
// here, and it works before the present thread exists: the launcher sets the place and the window first.
/// The picture's place in 1/10000 of the free space; written by the app's UI thread.
pub static PLACE_X: AtomicI32 = AtomicI32::new(PLACE_DEFAULT);
pub static PLACE_Y: AtomicI32 = AtomicI32::new(PLACE_DEFAULT);
/// The lead the compositor asks for (`Display.getPresentationDeadlineNanos`), 0 = none.
pub static DEADLINE: AtomicU64 = AtomicU64::new(0);
/// The statistics line's counters: desired times on the grid, presents, and the late ones.
pub static GRID_TIMED: AtomicU32 = AtomicU32::new(0);
pub static GRID_LATE: AtomicU32 = AtomicU32::new(0);
pub static GRID_PRESENTS: AtomicU32 = AtomicU32::new(0);
/// The panel's refresh period in ns from display timing; 0 = not known.
pub static REFRESH_NS: AtomicU64 = AtomicU64::new(0);
/// The frame rate the window was last set to.
pub static FPS_SET: AtomicI32 = AtomicI32::new(0);
/// A surface is up, so a present has somewhere to go.
pub static HAS_SURFACE: AtomicBool = AtomicBool::new(false);
/// Cumulative ns spent in the swapchain acquire, taken by `mtl_drawable_ns_take`.
pub static DRAWABLE_NS: AtomicU64 = AtomicU64::new(0);

/// What the present thread's swapchain holds.
pub struct Swap {
    /// The launcher's window, acquired; null when there is none.
    pub win: *mut ANativeWindow,
    pub surf: VkSurfaceKHR,
    pub swap: VkSwapchainKHR,
    pub fmt: VkFormat,
    pub ext: VkExtent2D,
    pub imgs: [VkImage; MAX_IMG as usize],
    /// One per image, signalled when it has been shown.
    pub done: [VkSemaphore; MAX_IMG as usize],
    /// The images as colour attachments, for the rotated copy, FSR and the overlay.
    pub views: [VkImageView; MAX_IMG as usize],
    pub nimg: u32,
    /// The swapchain's preTransform.
    pub pre: VkSurfaceTransformFlagBitsKHR,
    /// The last desired present time handed out outside the grid.
    pub last_desired: u64,
    /// The next present makes a new swapchain.
    pub recreate: bool,
    /// Presents since the last refresh reading; raised before every reading while it is not 0.
    pub refresh_n: u32,
    /// This swapchain made its views for FSR: a missing view then failed and a new one would not have
    /// it either.
    pub view_fsr: bool,
    /// Frame generation is on: its generated frames follow the panel's refresh, so the refresh is read
    /// on while it runs.
    pub fg_on: bool,
    /// The highest frame rate within the hold, and when the game last ran at it.
    top: i32,
    top_t: u64,
    /// Readings taken while frame generation is on and no frame rate change is pending.
    slow: u32,
    /// The panel's measured grid.
    pub grid: Grid,
    pub measured: Panel,
}

impl Default for Swap {
    fn default() -> Self {
        Swap {
            win: std::ptr::null_mut(),
            surf: VkSurfaceKHR::NULL,
            swap: VkSwapchainKHR::NULL,
            fmt: 0,
            ext: VkExtent2D::default(),
            imgs: [VkImage::NULL; MAX_IMG as usize],
            done: [VkSemaphore::NULL; MAX_IMG as usize],
            views: [VkImageView::NULL; MAX_IMG as usize],
            nimg: 0,
            pre: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
            last_desired: 0,
            recreate: false,
            refresh_n: 0,
            view_fsr: false,
            fg_on: false,
            top: 0,
            top_t: 0,
            slow: 0,
            grid: Grid::default(),
            measured: Panel::default(),
        }
    }
}

/// The pace line's two figures: the frame rate the window was set to, and the panel's refresh. Read
/// without the present thread, from the statics it writes.
pub fn rates() -> (i32, f64) {
    let ns = REFRESH_NS.load(Relaxed);
    (FPS_SET.load(Relaxed), if ns != 0 { 1e9 / ns as f64 } else { 0.0 })
}

/// The Vulkan, window and library calls the swapchain makes.
pub trait Drv {
    /// Whether the device is up.
    fn device_up(&self) -> bool;
    /// `V.display_timing`: VK_GOOGLE_display_timing is on.
    fn display_timing(&self) -> bool;
    /// `V.has_android_surface`: the device was made with VK_KHR_android_surface.
    fn has_android_surface(&self) -> bool;
    /// `now_ns`.
    fn now_ns(&self) -> u64;
    /// `vkGetPhysicalDeviceSurfaceCapabilitiesKHR`.
    fn surface_capabilities(&mut self, surf: VkSurfaceKHR, caps: &mut VkSurfaceCapabilitiesKHR) -> VkResult;
    /// `vkGetPhysicalDeviceSurfaceFormatsKHR` with no array: how many the surface has.
    fn surface_format_count(&mut self, surf: VkSurfaceKHR) -> u32;
    /// `vkGetPhysicalDeviceSurfaceFormatsKHR` into `out`, at most `count` of them: how many it wrote.
    fn surface_formats(&mut self, surf: VkSurfaceKHR, count: u32, out: &mut [VkSurfaceFormatKHR]) -> u32;
    /// `ANativeWindow_getWidth` and `ANativeWindow_getHeight`.
    fn window_size(&mut self, win: *mut ANativeWindow) -> (i32, i32);
    /// `ANativeWindow_release`.
    fn release_window(&mut self, w: *mut ANativeWindow);
    /// `vka_queue_idle`.
    fn queue_idle(&mut self);
    /// `vkCreateSwapchainKHR`.
    fn create_swapchain(&mut self, ci: &VkSwapchainCreateInfoKHR, out: &mut VkSwapchainKHR) -> VkResult;
    /// `vkGetSwapchainImagesKHR`, at most `out` of them: how many it wrote.
    fn swapchain_images(&mut self, swap: VkSwapchainKHR, out: &mut [VkImage]) -> u32;
    /// `vkCreateSemaphore`.
    fn create_semaphore(&mut self, out: &mut VkSemaphore) -> VkResult;
    /// `vkDestroySemaphore`.
    fn destroy_semaphore(&mut self, s: VkSemaphore);
    /// `vkCreateImageView` of a swapchain image as a colour attachment in `fmt`.
    fn create_image_view(&mut self, img: VkImage, fmt: VkFormat, out: &mut VkImageView) -> VkResult;
    /// `vkDestroyImageView`.
    fn destroy_image_view(&mut self, v: VkImageView);
    /// `vkDestroySwapchainKHR`.
    fn destroy_swapchain(&mut self, s: VkSwapchainKHR);
    /// `vkDestroySurfaceKHR`.
    fn destroy_surface(&mut self, s: VkSurfaceKHR);
    /// `vkCreateAndroidSurfaceKHR`.
    fn create_surface(&mut self, win: *mut ANativeWindow, out: &mut VkSurfaceKHR) -> VkResult;
    /// `vkGetPhysicalDeviceSurfaceSupportKHR`.
    fn surface_support(&mut self, s: VkSurfaceKHR) -> bool;
    /// `vkGetRefreshCycleDurationGOOGLE`: the refresh period, or none when the call fails.
    fn refresh_cycle(&mut self, swap: VkSwapchainKHR) -> Option<u64>;
    /// `vkGetPastPresentationTimingGOOGLE`, at most `out` of them: how many it wrote, or none when it
    /// failed.
    fn past_presentation_timing(&mut self, swap: VkSwapchainKHR, out: &mut [VkPastPresentationTimingGOOGLE]) -> Option<u32>;
    /// `ANativeWindow_setFrameRate`, looked up once in libnativewindow.so; -1 when it is not there.
    fn set_frame_rate(&mut self, win: *mut ANativeWindow, fps: i32) -> i32;
    /// The same driver as the passes' own, for the callbacks [`Swap::create`] and [`Swap::window_take`]
    /// hand to the rotated copy.
    fn as_pass(&mut self) -> &mut dyn PassDrv;
}

impl Swap {
    /// A new swapchain for the surface, or false and nothing of the old one kept. `rot_ready` is the
    /// rotated copy's readiness for a format (target 2 gives the real one), `fsr` the C's
    /// `fsr_wanted()`.
    pub fn create(&mut self, d: &mut dyn Drv, rot_ready: &mut dyn FnMut(VkFormat, &mut dyn PassDrv) -> bool, fsr: bool) -> bool {
        let mut caps = VkSurfaceCapabilitiesKHR::default();
        let r = d.surface_capabilities(self.surf, &mut caps);
        if r != 0 {
            vred!("surface capabilities {}", r);
            return false;
        }
        // the surface's own list, at most 64 of it
        let mut nf = d.surface_format_count(self.surf);
        if nf > 64 {
            nf = 64;
        }
        let mut fs = [VkSurfaceFormatKHR::default(); 64];
        nf = d.surface_formats(self.surf, nf, &mut fs[..nf as usize]);
        // R8G8B8A8 first, then B8G8R8A8, both sRGB; else the surface's first
        let mut pick = if nf != 0 {
            fs[0]
        } else {
            VkSurfaceFormatKHR { format: VK_FORMAT_R8G8B8A8_UNORM, colorSpace: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR }
        };
        'passes: for want in [VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_B8G8R8A8_UNORM] {
            for i in 0..nf as usize {
                if fs[i].format == want && fs[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR {
                    pick = fs[i];
                    break 'passes;
                }
            }
        }
        // The surface's own rotation, when the swapchain can take it and the rotated copy is ready
        let rot = caps.currentTransform & (VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR | VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
        let mut pre = if caps.supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR != 0 {
            VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR
        } else {
            caps.currentTransform
        };
        let usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
        if rotates(caps.currentTransform) && caps.supportedTransforms & caps.currentTransform != 0
            && caps.supportedUsageFlags & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT != 0
            && rot_ready(pick.format, d.as_pass())
        {
            pre = caps.currentTransform;
        }
        // The extent: the window's own size, turned for a quarter turn's preTransform. currentExtent is
        // in the panel's orientation on phones but already in the window's on the emulator, so the
        // window's size decides and currentExtent is only the fallback
        let mut ext = caps.currentExtent;
        if ext.width == u32::MAX {
            let (w, h) = d.window_size(self.win);
            ext = VkExtent2D { width: w as u32, height: h as u32 };
        }
        let (ww, wh) = d.window_size(self.win);
        if ww > 0 && wh > 0 {
            ext = if quarter(pre) { VkExtent2D { width: wh as u32, height: ww as u32 } } else { VkExtent2D { width: ww as u32, height: wh as u32 } };
        } else if rot != 0 && !quarter(pre) {
            ext = VkExtent2D { width: ext.height, height: ext.width };
        }
        if ext.width == 0 || ext.height == 0 {
            return false;
        }
        let mut n = if caps.minImageCount < 3 { 3 } else { caps.minImageCount };
        if caps.maxImageCount != 0 && n > caps.maxImageCount {
            n = caps.maxImageCount;
        }
        if n > MAX_IMG {
            n = MAX_IMG;
        }
        let ca = if caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR != 0 {
            VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
        } else if caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR != 0 {
            VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR
        } else {
            caps.supportedCompositeAlpha & caps.supportedCompositeAlpha.wrapping_neg()
        };
        let old = self.swap;
        let ci = VkSwapchainCreateInfoKHR {
            surface: self.surf,
            minImageCount: n,
            imageFormat: pick.format,
            imageColorSpace: pick.colorSpace,
            imageExtent: ext,
            imageArrayLayers: 1,
            imageUsage: usage,
            imageSharingMode: VK_SHARING_MODE_EXCLUSIVE,
            preTransform: pre,
            compositeAlpha: ca,
            presentMode: VK_PRESENT_MODE_FIFO_KHR,
            clipped: 1,
            oldSwapchain: old,
            ..Default::default()
        };
        if !old.is_null() {
            d.queue_idle();
        }
        let mut sw = VkSwapchainKHR::NULL;
        let r = d.create_swapchain(&ci, &mut sw);
        // The old one goes whether the new one was made or not: its images are no longer its own
        if !old.is_null() {
            for i in 0..self.nimg {
                d.destroy_semaphore(self.done[i as usize]);
                if !self.views[i as usize].is_null() {
                    d.destroy_image_view(self.views[i as usize]);
                }
                self.views[i as usize] = VkImageView::NULL;
            }
            self.nimg = 0;
            d.destroy_swapchain(old);
            self.swap = VkSwapchainKHR::NULL;
        }
        if r != 0 {
            vred!("vkCreateSwapchainKHR {}x{} format {}: {}", ext.width, ext.height, pick.format, r);
            return false;
        }
        self.swap = sw;
        self.fmt = pick.format;
        self.ext = ext;
        self.pre = pre;
        self.view_fsr = fsr;
        self.nimg = MAX_IMG;
        self.nimg = d.swapchain_images(sw, &mut self.imgs);
        if rotates(pre) {
            rot_ready(pick.format, d.as_pass());
        }
        for i in 0..self.nimg {
            d.create_semaphore(&mut self.done[i as usize]);
            // the rotated copy, the FSR passes and the overlay draw into the swapchain image
            let vr = d.create_image_view(self.imgs[i as usize], pick.format, &mut self.views[i as usize]);
            if vr != 0 {
                vred!("swapchain image view {}: {}", i, vr);
                self.views[i as usize] = VkImageView::NULL;
            }
        }
        REFRESH_NS.store(0, Relaxed);
        if d.display_timing() {
            if let Some(dur) = d.refresh_cycle(sw) {
                REFRESH_NS.store(dur, Relaxed);
            }
        }
        self.last_desired = 0;
        self.recreate = false;
        self.refresh_n = 0;
        let rns = REFRESH_NS.load(Relaxed);
        vlog!(
            "swapchain {}x{}, {} images, format {}, FIFO, transform {:#x} (surface {:#x}{}), refresh {:.2} Hz{}",
            ext.width,
            ext.height,
            self.nimg,
            pick.format,
            pre,
            caps.currentTransform,
            if rotates(pre) {
                ": pre-rotated"
            } else if rotates(caps.currentTransform) {
                ": the compositor rotates"
            } else {
                ""
            },
            if rns != 0 { 1e9 / rns as f64 } else { 0.0 },
            if d.display_timing() { ", display timing" } else { "" }
        );
        true
    }

    /// The swapchain is gone. `held(k)` drops what frame k still holds of the window texture,
    /// `fsr(k)` frees frame k's intermediate image, which only goes with the surface.
    pub fn destroy<H, F>(&mut self, d: &mut dyn Drv, surface_too: bool, mut held: H, mut fsr: F)
    where
        H: FnMut(u32),
        F: FnMut(u32, &mut dyn PassDrv),
    {
        if !d.device_up() {
            return;
        }
        d.queue_idle();
        if surface_too {
            for k in 0..NFRAME {
                fsr(k, d.as_pass());
            }
        }
        for k in 0..NFRAME {
            held(k);
        }
        for i in 0..self.nimg {
            d.destroy_semaphore(self.done[i as usize]);
            self.done[i as usize] = VkSemaphore::NULL;
            if !self.views[i as usize].is_null() {
                d.destroy_image_view(self.views[i as usize]);
                self.views[i as usize] = VkImageView::NULL;
            }
        }
        self.nimg = 0;
        if !self.swap.is_null() {
            d.destroy_swapchain(self.swap);
            self.swap = VkSwapchainKHR::NULL;
        }
        if surface_too && !self.surf.is_null() {
            d.destroy_surface(self.surf);
            self.surf = VkSurfaceKHR::NULL;
            HAS_SURFACE.store(false, Relaxed);
        }
    }

    /// `window_take`, with the present thread's window lock let go by the caller: the window the
    /// launcher set (already acquired) becomes this one's and the old one is released, then the surface
    /// and the swapchain are made for it. `held` and `fsr` are [`Swap::destroy`]'s, `rot_ready` and
    /// `fsr_wanted` [`Swap::create`]'s. The caller acknowledges the generation after it.
    pub fn window_take<H, F>(&mut self, d: &mut dyn Drv, win: *mut ANativeWindow, mut held: H, mut fsr: F, rot_ready: &mut dyn FnMut(VkFormat, &mut dyn PassDrv) -> bool, fsr_wanted: bool)
    where
        H: FnMut(u32),
        F: FnMut(u32, &mut dyn PassDrv),
    {
        self.destroy(d, true, &mut held, &mut fsr);
        if !self.win.is_null() {
            d.release_window(self.win);
        }
        self.win = win;
        FPS_SET.store(0, Relaxed);
        if win.is_null() || !d.has_android_surface() {
            return;
        }
        let mut surf = VkSurfaceKHR::NULL;
        let r = d.create_surface(win, &mut surf);
        let ok = if r == 0 { d.surface_support(surf) } else { false };
        if !ok {
            vred!("surface on window {:?}: {}, present support {}", win, r, ok as i32);
            if r == 0 {
                d.destroy_surface(surf);
            }
            self.surf = VkSurfaceKHR::NULL;
            HAS_SURFACE.store(false, Relaxed);
            return;
        }
        self.surf = surf;
        HAS_SURFACE.store(true, Relaxed);
        self.create(d, rot_ready, fsr_wanted);
    }

    /// VK_SUBOPTIMAL_KHR: recreate when the window has a new size, or the surface a new rotation the
    /// pre-rotation can follow (the phone turned over). Without pre-rotation a rotation alone stays:
    /// Android reports every frame suboptimal then, and the compositor rotates.
    ///
    /// `rot_broken` is the rotated copy's state being a failure: it will never work, so a rotation is
    /// not followed.
    pub fn suboptimal(&mut self, d: &mut dyn Drv, rot_broken: bool) {
        if self.win.is_null() || self.recreate {
            return;
        }
        let (ww, wh) = d.window_size(self.win);
        let (ww, wh) = (ww as u32, wh as u32);
        let (ew, eh) = display(self.pre, self.ext);
        let (ew, eh) = (ew as u32, eh as u32);
        if (ww != ew || wh != eh) && (ww != eh || wh != ew) {
            self.recreate = true;
            return;
        }
        if rot_broken {
            return;
        }
        let mut caps = VkSurfaceCapabilitiesKHR::default();
        if d.surface_capabilities(self.surf, &mut caps) == 0 && caps.currentTransform != self.pre && (rotates(caps.currentTransform) || rotates(self.pre)) {
            vlog!("surface rotation {:#x} → {:#x}: new swapchain", self.pre, caps.currentTransform);
            self.recreate = true;
        }
    }

    /// The game's frame rate as the window's: a 60 fps game on a 120 Hz panel lets the system pick
    /// 60 Hz, or keep 120 Hz and show each frame twice. The window's rate is the highest the game used
    /// in the last five seconds: up at once, down only when the lower rate has held that long. The
    /// refresh period is read again after a change, as the panel's rate may follow.
    pub fn frame_rate(&mut self, d: &mut dyn Drv, period: f64) {
        let mut fps = if period > 0.0 { (1.0 / period + 0.5) as i32 } else { 0 };
        if fps < 10 || fps > 240 || self.win.is_null() {
            return;
        }
        let now = d.now_ns();
        if fps >= self.top || now.wrapping_sub(self.top_t) > RATE_HOLD_NS {
            self.top = fps;
            self.top_t = now;
        }
        fps = self.top;
        if fps == FPS_SET.load(Relaxed) {
            return;
        }
        let r = d.set_frame_rate(self.win, fps);
        vlog!("window frame rate {} fps{}", fps, if r != 0 { " (not taken)" } else { "" });
        FPS_SET.store(fps, Relaxed);
        self.refresh_n = 1; // the panel may switch within a few frames
    }

    /// The pace line's two figures: the frame rate the window was set to, and the panel's refresh.
    pub fn rates(&self) -> (i32, f64) {
        rates()
    }

    /// After a window frame rate change every 30 presents until 300; with frame generation on also
    /// every 240 after that, as the panel may change on its own.
    pub fn refresh_poll(&mut self, d: &mut dyn Drv) {
        if !d.display_timing() {
            return;
        }
        let skip = if self.refresh_n != 0 {
            self.refresh_n = self.refresh_n.wrapping_add(1);
            self.refresh_n % 30 != 0
        } else if !self.fg_on {
            true
        } else {
            self.slow = self.slow.wrapping_add(1);
            self.slow % 240 != 0
        };
        if skip {
            return;
        }
        // A reading of the same panel mode as the last is the same refresh: taken without a line, and
        // the chain of desired present times goes on
        let now_ns = REFRESH_NS.load(Relaxed);
        if let Some(dur) = d.refresh_cycle(self.swap) {
            if dur != 0 && dur != now_ns {
                if panel::same_mode(now_ns, dur) {
                    REFRESH_NS.store(dur, Relaxed);
                } else {
                    vlog!("display refresh {:.2} Hz", 1e9 / dur as f64);
                    REFRESH_NS.store(dur, Relaxed);
                    self.last_desired = 0;
                }
            }
        }
        if self.refresh_n > 300 {
            self.refresh_n = 0; // settled
        }
    }

    /// Every actual present time also feeds the estimate of the panel's refresh period and phase. When
    /// the estimate is dropped the driver's refresh period is read again, as after a frame rate change.
    pub fn timing_poll(&mut self, d: &mut dyn Drv, q: &Queue) {
        if !d.display_timing() || self.swap.is_null() {
            return;
        }
        let mut pt = [VkPastPresentationTimingGOOGLE::default(); 16];
        let Some(n) = d.past_presentation_timing(self.swap, &mut pt) else { return };
        for i in 0..n as usize {
            q.note(pt[i].presentID as u64, pt[i].actualPresentTime as f64 / 1e9);
        }
        self.measured.seed(REFRESH_NS.load(Relaxed));
        for i in 0..n as usize {
            if self.measured.sample(pt[i].actualPresentTime) && self.refresh_n == 0 {
                self.refresh_n = 1;
            }
        }
        // stored last: the period and the seed only after the grid that produced them
        PANEL_NS.store(self.measured.period, Relaxed);
        PANEL_SEED.store(self.measured.seed, Relaxed);
    }

    /// The slow readings taken while frame generation is on.
    #[cfg(test)]
    pub fn slow_of(&self) -> u32 {
        self.slow
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    use super::*;
    use std::ffi::c_int;

    /// `ANativeWindow_setFrameRate`, for the present's own driver.
    pub fn set_frame_rate(win: *mut ANativeWindow, fps: c_int) -> c_int {
        match set_rate_fn() {
            // SAFETY: the window is the launcher's, alive until it is released.
            Some(f) => unsafe { f(win, fps as f32, FRAME_RATE_FIXED_SOURCE) },
            None => -1,
        }
    }

    /// `ANativeWindow_setFrameRate`, looked up once: libnativewindow is not linked, -landroid does not
    /// carry it. A function of a library is an `unsafe extern "C" fn`, never a Rust one.
    static mut SET_RATE: Option<unsafe extern "C" fn(*mut ANativeWindow, f32, i8) -> c_int> = None;
    static mut LOOKED: bool = false;

    fn set_rate_fn() -> Option<unsafe extern "C" fn(*mut ANativeWindow, f32, i8) -> c_int> {
        // SAFETY: the present thread is the only one that calls this, and it does so before reading.
        unsafe {
            if !LOOKED {
                LOOKED = true;
                let h = libc::dlopen(c"libnativewindow.so".as_ptr(), libc::RTLD_NOW);
                if !h.is_null() {
                    let p = libc::dlsym(h, c"ANativeWindow_setFrameRate".as_ptr());
                    SET_RATE = if p.is_null() { None } else { Some(std::mem::transmute(p)) };
                }
            }
            SET_RATE
        }
    }

}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The swapchain's shared state is statics, so every test that reads or writes one holds this for
    /// the whole of it. [`crate::gfx::present::one`] takes the same one.
    pub static LOCK: Mutex<()> = Mutex::new(());

    pub fn lock() -> MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A driver that answers as it is told and keeps what it was asked for.
    pub struct Fake {
        caps: VkSurfaceCapabilitiesKHR,
        caps_r: VkResult,
        formats: Vec<VkSurfaceFormatKHR>,
        win: (i32, i32),
        ci: Option<VkSwapchainCreateInfoKHR>,
        create_r: VkResult,
        images: u32,
        view_r: VkResult,
        refresh: Option<u64>,
        timing: Option<Vec<VkPastPresentationTimingGOOGLE>>,
        rate_r: i32,
        /// Every call, in order.
        log: Vec<String>,
        semaphores: u32,
        views: u32,
        swaps: u32,
        surfaces: u32,
        idles: u32,
        released: u32,
    }

    impl Fake {
        /// A new fake, with a window of 1920x1080.
        pub fn new() -> Fake {
            let mut caps = VkSurfaceCapabilitiesKHR::default();
            caps.currentExtent = VkExtent2D { width: u32::MAX, height: u32::MAX };
            caps.supportedTransforms = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
            caps.supportedCompositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
            caps.supportedUsageFlags = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
            caps.minImageCount = 3;
            Fake {
                caps,
                caps_r: 0,
                formats: Vec::new(),
                win: (1920, 1080),
                ci: None,
                create_r: 0,
                images: 3,
                view_r: 0,
                refresh: None,
                timing: None,
                rate_r: 0,
                log: Vec::new(),
                semaphores: 0,
                views: 0,
                swaps: 0,
                surfaces: 0,
                idles: 0,
                released: 0,
            }
        }

        fn turn(&mut self, t: VkSurfaceTransformFlagBitsKHR) {
            self.caps.currentTransform = t;
            self.caps.supportedTransforms |= t;
        }
    }

    impl Drv for Fake {
        fn device_up(&self) -> bool {
            true
        }
        fn display_timing(&self) -> bool {
            self.refresh.is_some()
        }
        fn has_android_surface(&self) -> bool {
            true
        }
        fn now_ns(&self) -> u64 {
            1_000_000_000
        }
        fn surface_capabilities(&mut self, _surf: VkSurfaceKHR, caps: &mut VkSurfaceCapabilitiesKHR) -> VkResult {
            self.log.push("caps".into());
            *caps = self.caps;
            self.caps_r
        }
        fn surface_format_count(&mut self, _surf: VkSurfaceKHR) -> u32 {
            self.formats.len() as u32
        }
        fn surface_formats(&mut self, _surf: VkSurfaceKHR, count: u32, out: &mut [VkSurfaceFormatKHR]) -> u32 {
            let n = count.min(self.formats.len() as u32);
            out[..n as usize].copy_from_slice(&self.formats[..n as usize]);
            n
        }
        fn window_size(&mut self, _win: *mut ANativeWindow) -> (i32, i32) {
            self.win
        }
        fn release_window(&mut self, _w: *mut ANativeWindow) {
            self.released += 1;
        }
        fn queue_idle(&mut self) {
            self.idles += 1;
            self.log.push("idle".into());
        }
        fn create_swapchain(&mut self, ci: &VkSwapchainCreateInfoKHR, out: &mut VkSwapchainKHR) -> VkResult {
            self.ci = Some(*ci);
            self.log.push("create".into());
            *out = VkSwapchainKHR(7);
            self.create_r
        }
        fn swapchain_images(&mut self, _swap: VkSwapchainKHR, out: &mut [VkImage]) -> u32 {
            let n = self.images.min(out.len() as u32);
            for i in 0..n as usize {
                out[i] = VkImage(100 + i as u64);
            }
            n
        }
        fn create_semaphore(&mut self, out: &mut VkSemaphore) -> VkResult {
            self.semaphores += 1;
            *out = VkSemaphore(200 + self.semaphores as u64);
            0
        }
        fn destroy_semaphore(&mut self, _s: VkSemaphore) {
            self.log.push("sem".into());
        }
        fn create_image_view(&mut self, img: VkImage, _fmt: VkFormat, out: &mut VkImageView) -> VkResult {
            *out = VkImageView(img.0);
            if self.view_r != 0 {
                return self.view_r;
            }
            self.views += 1;
            0
        }
        fn destroy_image_view(&mut self, _v: VkImageView) {
            self.log.push("view".into());
        }
        fn destroy_swapchain(&mut self, _s: VkSwapchainKHR) {
            self.swaps += 1;
            self.log.push("swap".into());
        }
        fn destroy_surface(&mut self, _s: VkSurfaceKHR) {
            self.surfaces += 1;
        }
        fn create_surface(&mut self, _win: *mut ANativeWindow, out: &mut VkSurfaceKHR) -> VkResult {
            *out = VkSurfaceKHR(3);
            0
        }
        fn surface_support(&mut self, _s: VkSurfaceKHR) -> bool {
            true
        }
        fn refresh_cycle(&mut self, _swap: VkSwapchainKHR) -> Option<u64> {
            self.refresh
        }
        fn past_presentation_timing(&mut self, _swap: VkSwapchainKHR, out: &mut [VkPastPresentationTimingGOOGLE]) -> Option<u32> {
            let t = self.timing.take()?;
            let n = t.len().min(out.len());
            out[..n].copy_from_slice(&t[..n]);
            Some(n as u32)
        }
        fn set_frame_rate(&mut self, _win: *mut ANativeWindow, _fps: i32) -> i32 {
            self.log.push("rate".into());
            self.rate_r
        }
        fn as_pass(&mut self) -> &mut dyn PassDrv {
            self
        }
    }

    // SAFETY: the fake answers every call itself.
    impl PassDrv for Fake {
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn device_proc_addr(&mut self, _name: &std::ffi::CStr) -> Option<PFN_vkVoidFunction> {
            None
        }
        fn table_shader_module(&self) -> Option<PFN_vkCreateShaderModule> {
            None
        }
        fn table_pipelines(&self) -> Option<PFN_vkCreateGraphicsPipelines> {
            None
        }
        fn create_shader_module(&mut self, _ci: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            *out = VkShaderModule(1);
            0
        }
        fn destroy_shader_module(&mut self, _m: VkShaderModule) {}
        fn create_pipeline_layout(&mut self, _ci: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            *out = VkPipelineLayout(1);
            0
        }
        fn create_graphics_pipelines(&mut self, _ci: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            *out = VkPipeline(1);
            0
        }
        fn destroy_pipeline(&mut self, _p: VkPipeline) {}
        fn create_descriptor_set_layout(&mut self, _ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            *out = VkDescriptorSetLayout(1);
            0
        }
        fn create_descriptor_pool(&mut self, _ci: &VkDescriptorPoolCreateInfo, out: &mut VkDescriptorPool) -> VkResult {
            *out = VkDescriptorPool(1);
            0
        }
        fn allocate_descriptor_sets(&mut self, _ai: &VkDescriptorSetAllocateInfo, sets: &mut [VkDescriptorSet]) -> VkResult {
            for s in sets.iter_mut() {
                *s = VkDescriptorSet(1);
            }
            0
        }
        fn create_sampler(&mut self, _ci: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            *out = VkSampler(1);
            0
        }
        fn update_descriptor_sets(&mut self, _writes: &[VkWriteDescriptorSet]) {}
        fn cmd_bind_pipeline(&mut self, _cb: VkCommandBuffer, _p: VkPipeline) {}
        fn cmd_bind_descriptor_sets(&mut self, _cb: VkCommandBuffer, _lay: VkPipelineLayout, _first: u32, _sets: &[VkDescriptorSet]) {}
        fn cmd_push_constants(&mut self, _cb: VkCommandBuffer, _lay: VkPipelineLayout, _stage: VkShaderStageFlags, _vals: &[u32]) {}
        fn cmd_set_viewport(&mut self, _cb: VkCommandBuffer, _v: &VkViewport) {}
        fn cmd_set_scissor(&mut self, _cb: VkCommandBuffer, _r: &VkRect2D) {}
        fn cmd_draw(&mut self, _cb: VkCommandBuffer) {}
        fn cmd_begin_rendering(&mut self, _cb: VkCommandBuffer, _ri: &VkRenderingInfo) {}
        fn cmd_end_rendering(&mut self, _cb: VkCommandBuffer) {}
        fn cmd_copy_buffer_to_image(&mut self, _cb: VkCommandBuffer, _src: VkBuffer, _dst: VkImage, _regions: &[VkBufferImageCopy]) {}
        fn create_image(&mut self, _ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            *out = VkImage(1);
            0
        }
        fn image_memory_requirements(&mut self, _img: VkImage, out: &mut VkMemoryRequirements) {
            out.size = 4096;
            out.alignment = 16;
            out.memoryTypeBits = 1;
        }
        fn allocate_memory(&mut self, _ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            *out = VkDeviceMemory(1);
            0
        }
        fn free_memory(&mut self, _m: VkDeviceMemory) {}
        fn bind_image_memory(&mut self, _img: VkImage, _mem: VkDeviceMemory) -> VkResult {
            0
        }
        fn create_image_view(&mut self, _ci: &VkImageViewCreateInfo, out: &mut VkImageView) -> VkResult {
            *out = VkImageView(1);
            0
        }
        fn destroy_image_view(&mut self, _v: VkImageView) {}
        fn destroy_image(&mut self, _img: VkImage) {}
        fn create_buffer(&mut self, _ci: &VkBufferCreateInfo, out: &mut VkBuffer) -> VkResult {
            *out = VkBuffer(1);
            0
        }
        fn buffer_memory_requirements(&mut self, _b: VkBuffer, out: &mut VkMemoryRequirements) {
            out.size = 4096;
            out.alignment = 16;
            out.memoryTypeBits = 2;
        }
        fn bind_buffer_memory(&mut self, _b: VkBuffer, _mem: VkDeviceMemory) -> VkResult {
            0
        }
        fn map_memory(&mut self, _mem: VkDeviceMemory, out: &mut *mut std::ffi::c_void) -> VkResult {
            *out = std::ptr::null_mut();
            0
        }
        fn destroy_buffer(&mut self, _b: VkBuffer) {}
        fn mem_type(&self, _bits: u32, _want: VkMemoryPropertyFlags, _avoid: VkMemoryPropertyFlags) -> u32 {
            0
        }
        fn queue_idle(&mut self) {}
        fn img_barrier(&mut self, _cb: VkCommandBuffer, _img: VkImage, _from: VkImageLayout, _to: VkImageLayout) {}
        fn barrier(&mut self, _cb: VkCommandBuffer) {}
    }

    fn srgb(f: VkFormat) -> VkSurfaceFormatKHR {
        VkSurfaceFormatKHR { format: f, colorSpace: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR }
    }

    #[test]
    fn create_picks_the_format() {
        // R8G8B8A8 before B8G8R8A8, whichever order the surface lists them in
        let mut d = Fake::new();
        d.formats = vec![srgb(VK_FORMAT_B8G8R8A8_UNORM), srgb(VK_FORMAT_R8G8B8A8_UNORM)];
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.fmt, VK_FORMAT_R8G8B8A8_UNORM);
        // neither: the surface's first
        let mut d = Fake::new();
        d.formats = vec![srgb(VK_FORMAT_B8G8R8A8_SRGB), srgb(VK_FORMAT_A2B10G10R10_UNORM_PACK32)];
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.fmt, VK_FORMAT_B8G8R8A8_SRGB);
        // an sRGB space is not the one asked for
        let mut d = Fake::new();
        d.formats = vec![VkSurfaceFormatKHR { format: VK_FORMAT_R8G8B8A8_UNORM, colorSpace: 1 }];
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.fmt, VK_FORMAT_R8G8B8A8_UNORM, "the surface's first, not the asked-for one");
        // none at all: the default
        let mut d = Fake::new();
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.fmt, VK_FORMAT_R8G8B8A8_UNORM);
        // more than 64: only the first 64 are looked at
        let mut d = Fake::new();
        d.formats = (0..70).map(|i| srgb(VK_FORMAT_R8G8B8A8_UNORM + i)).collect();
        d.formats[65] = srgb(VK_FORMAT_B8G8R8A8_UNORM);
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.fmt, VK_FORMAT_R8G8B8A8_UNORM, "the 65th is never looked at");
    }

    #[test]
    fn create_takes_the_turn_and_turns_the_extent() {
        // a quarter turn: the preTransform takes it and the extent is the window's turned
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        assert_eq!((s.ext.width, s.ext.height), (1080, 1920));
        // a half turn: taken, but the extent is not turned
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR);
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR);
        assert_eq!((s.ext.width, s.ext.height), (1920, 1080));
        // the rotated copy not ready: the compositor rotates, and the extent stays the window's
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| false, false));
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR);
        assert_eq!((s.ext.width, s.ext.height), (1920, 1080));
        // the images cannot be colour attachments: no pre-rotation either
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        d.caps.supportedUsageFlags = 0;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR);
        // identity: no turn at all
        let mut d = Fake::new();
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR);
        assert_eq!((s.ext.width, s.ext.height), (1920, 1080));
    }

    #[test]
    fn create_counts_the_images() {
        // minImageCount below 3 is raised to 3, maxImageCount caps it, 8 is the most
        let mut d = Fake::new();
        d.caps.minImageCount = 1;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(d.ci.as_ref().unwrap().minImageCount, 3);
        let mut d = Fake::new();
        d.caps.minImageCount = 5;
        d.caps.maxImageCount = 4;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(d.ci.as_ref().unwrap().minImageCount, 4);
        let mut d = Fake::new();
        d.caps.minImageCount = 20;
        d.caps.maxImageCount = 0;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(d.ci.as_ref().unwrap().minImageCount, MAX_IMG);
        // the images the swapchain has are the ones asked for
        let mut d = Fake::new();
        d.images = 2;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(s.nimg, 2);
        assert_eq!(d.semaphores, 2);
        assert_eq!(d.views, 2);
    }

    #[test]
    fn create_fails_without_a_window_or_an_extent() {
        // a zero window and a currentExtent of none: nothing is made
        let mut d = Fake::new();
        d.win = (0, 0);
        d.caps.currentExtent = VkExtent2D { width: 0, height: 0 };
        let mut s = Swap::default();
        assert!(!s.create(&mut d, &mut |_, _| true, false));
        assert!(d.ci.is_none());
        // the surface's capabilities fail: nothing is made and no call goes past them
        let mut d = Fake::new();
        d.caps_r = -1;
        let mut s = Swap::default();
        assert!(!s.create(&mut d, &mut |_, _| true, false));
        assert_eq!(d.log, ["caps"]);
    }

    #[test]
    fn create_drops_the_old_swapchain_even_when_it_fails() {
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.swap = VkSwapchainKHR(1);
        s.nimg = 2;
        s.done[0] = VkSemaphore(11);
        s.done[1] = VkSemaphore(12);
        s.views[0] = VkImageView(21);
        s.views[1] = VkImageView(22);
        d.create_r = -1;
        assert!(!s.create(&mut d, &mut |_, _| true, false));
        // the queue went idle first, then the create, then the old one's semaphores, views and itself
        assert_eq!(d.log, ["caps", "idle", "create", "sem", "view", "sem", "view", "swap"]);
        assert_eq!(d.swaps, 1);
        assert_eq!(s.swap, VkSwapchainKHR::NULL, "forgotten");
        assert_eq!(s.nimg, 0);
        assert_eq!(s.views[0], VkImageView::NULL);
        assert_eq!(s.views[1], VkImageView::NULL);
        // and the create info named it as the old swapchain
        assert_eq!(d.ci.as_ref().unwrap().oldSwapchain, VkSwapchainKHR(1));
    }

    #[test]
    fn create_keeps_going_when_a_view_fails() {
        let mut d = Fake::new();
        d.view_r = -2;
        let mut s = Swap::default();
        assert!(s.create(&mut d, &mut |_, _| true, false), "the swapchain goes on");
        assert_eq!(s.nimg, 3);
        assert_eq!(s.views[0], VkImageView::NULL, "a null view");
        assert_eq!(s.views[2], VkImageView::NULL);
        assert_eq!(d.semaphores, 3, "the semaphores are still made");
    }

    #[test]
    fn destroy_idles_first_and_takes_the_surface_only_when_asked() {
        let _g = lock();
        HAS_SURFACE.store(true, Relaxed);
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.swap = VkSwapchainKHR(1);
        s.surf = VkSurfaceKHR(2);
        s.nimg = 2;
        s.views[0] = VkImageView(21);
        let mut held = Vec::new();
        let mut fsr = Vec::new();
        s.destroy(&mut d, true, |k| held.push(k), |k, _| fsr.push(k));
        assert_eq!(d.log[0], "idle", "the queue is idle before anything goes");
        assert_eq!(held, [0, 1, 2], "every frame's held texture");
        assert_eq!(fsr, [0, 1, 2], "the FSR images go with the surface");
        assert_eq!(d.swaps, 1);
        assert_eq!(d.surfaces, 1);
        assert_eq!(s.swap, VkSwapchainKHR::NULL);
        assert_eq!(s.surf, VkSurfaceKHR::NULL);
        assert!(!HAS_SURFACE.load(Relaxed), "the surface is gone as far as the other threads know");
        assert_eq!(s.nimg, 0);
        // without the surface: no FSR images, no surface
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.swap = VkSwapchainKHR(1);
        s.surf = VkSurfaceKHR(2);
        let mut fsr = Vec::new();
        s.destroy(&mut d, false, |_| {}, |k, _| fsr.push(k));
        assert!(fsr.is_empty());
        assert_eq!(d.surfaces, 0);
        assert_eq!(s.surf, VkSurfaceKHR(2));
        HAS_SURFACE.store(true, Relaxed);
    }

    #[test]
    fn suboptimal_recreates_on_a_new_size_or_a_new_turn() {
        let win = std::ptr::NonNull::dangling().as_ptr();
        // the window has a new size
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.win = win;
        s.ext = VkExtent2D { width: 1920, height: 1080 };
        d.win = (1280, 720);
        s.suboptimal(&mut d, false);
        assert!(s.recreate);
        // the same size seen the other way round is not a change, and the surface has not turned
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        let mut s = Swap::default();
        s.win = win;
        s.ext = VkExtent2D { width: 1080, height: 1920 };
        s.pre = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        d.win = (1920, 1080);
        s.suboptimal(&mut d, false);
        assert!(!s.recreate, "the turned display is the same size");
        // the surface turned over: a new swapchain
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.win = win;
        s.ext = VkExtent2D { width: 1080, height: 1920 };
        s.pre = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
        s.suboptimal(&mut d, false);
        assert!(s.recreate);
        // the rotated copy is broken: a rotation alone is left to the compositor
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.win = win;
        s.ext = VkExtent2D { width: 1080, height: 1920 };
        s.pre = VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR;
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
        s.suboptimal(&mut d, true);
        assert!(!s.recreate);
        // no window, or already asked for: nothing is done
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.recreate = true;
        s.suboptimal(&mut d, false);
        assert!(d.log.is_empty());
        let mut s = Swap::default();
        s.suboptimal(&mut d, false);
        assert!(d.log.is_empty(), "no window");
    }

    #[test]
    fn frame_rate_holds_the_highest_and_then_follows() {
        let _g = lock();
        FPS_SET.store(0, Relaxed);
        let mut d = Fake::new();
        let mut s = Swap::default();
        let win = std::ptr::NonNull::dangling().as_ptr();
        s.win = win;
        // 60 fps up at once
        s.frame_rate(&mut d, 1.0 / 60.0);
        assert_eq!(FPS_SET.load(Relaxed), 60);
        assert_eq!(d.log, ["rate"]);
        // 30 fps: held, the window stays at 60
        s.frame_rate(&mut d, 1.0 / 30.0);
        assert_eq!(FPS_SET.load(Relaxed), 60);
        assert_eq!(d.log.len(), 1);
        // and back up to 120: up at once
        s.frame_rate(&mut d, 1.0 / 120.0);
        assert_eq!(FPS_SET.load(Relaxed), 120);
        // out of range, or no window: nothing
        let mut s = Swap::default();
        s.frame_rate(&mut d, 1.0 / 300.0);
        assert_eq!(FPS_SET.load(Relaxed), 120, "out of range changes nothing");
        s.frame_rate(&mut d, 0.0);
        assert_eq!(FPS_SET.load(Relaxed), 120);
        assert_eq!(s.refresh_n, 0);
        // the panel may switch within a few frames
        let mut s = Swap::default();
        s.win = win;
        s.frame_rate(&mut d, 1.0 / 60.0);
        assert_eq!(s.refresh_n, 1);
        FPS_SET.store(0, Relaxed);
    }

    #[test]
    fn refresh_poll_raises_the_counter_before_the_test() {
        let _g = lock();
        let mut d = Fake::new();
        d.refresh = Some(8_333_333);
        let mut s = Swap::default();
        s.swap = VkSwapchainKHR(1);
        REFRESH_NS.store(8_333_333, Relaxed);
        // no frame rate change and no frame generation: never read
        s.refresh_poll(&mut d);
        assert_eq!(s.refresh_n, 0, "not raised at all while it is 0");
        // a frame rate change: read every 30th present, the counter raised before the test
        s.refresh_n = 1;
        for _ in 0..28 {
            s.refresh_poll(&mut d);
        }
        assert_eq!(s.refresh_n, 29);
        s.refresh_poll(&mut d);
        assert_eq!(s.refresh_n, 30, "raised before the test");
        // a reading of the same panel mode is taken without a line and the chain goes on
        d.refresh = Some(8_333_333 + 8_333_333 / 40);
        s.last_desired = 5;
        s.refresh_n = 29;
        s.refresh_poll(&mut d);
        assert_eq!(REFRESH_NS.load(Relaxed), 8_333_333 + 8_333_333 / 40);
        assert_eq!(s.last_desired, 5, "the chain of desired times goes on");
        // another mode: a line, and the chain starts again
        d.refresh = Some(16_666_666);
        s.refresh_n = 29;
        s.refresh_poll(&mut d);
        assert_eq!(REFRESH_NS.load(Relaxed), 16_666_666);
        assert_eq!(s.last_desired, 0);
        // settled once it has run past 300
        s.refresh_n = 329;
        s.refresh_poll(&mut d);
        assert_eq!(s.refresh_n, 0);
        // with frame generation on, also every 240 while nothing is pending
        let mut d = Fake::new();
        d.refresh = Some(8_333_333);
        let mut s = Swap::default();
        s.fg_on = true;
        for _ in 0..239 {
            s.refresh_poll(&mut d);
        }
        assert_eq!(s.slow_of(), 239);
        s.refresh_poll(&mut d);
        assert_eq!(s.slow_of(), 240);
        REFRESH_NS.store(0, Relaxed);
    }

    #[test]
    fn timing_poll_feeds_the_grid_and_stores_it_last() {
        let _g = lock();
        let mut d = Fake::new();
        d.refresh = Some(8_333_333);
        let mut s = Swap::default();
        let q = Queue::default();
        s.swap = VkSwapchainKHR(1);
        REFRESH_NS.store(8_333_333, Relaxed);
        let mut t = Vec::new();
        let mut now = 1_000_000_000u64;
        // at most 16 at a time, as the C's array is; three refreshes a frame so 32 are reached
        for i in 1..=16u64 {
            now += 3 * 8_333_333;
            t.push(VkPastPresentationTimingGOOGLE { presentID: i as u32, actualPresentTime: now, ..Default::default() });
        }
        d.timing = Some(t);
        s.timing_poll(&mut d, &q);
        assert_eq!(q.presented_time(16), now as f64 / 1e9);
        assert_eq!(q.presented_time(17), 0.0, "not kept");
        assert_eq!(s.measured.n, 45, "the first reading only starts the grid");
        assert_eq!(s.measured.period, 8_333_333);
        assert_eq!(PANEL_NS.load(Relaxed), s.measured.period);
        assert_eq!(PANEL_SEED.load(Relaxed), s.measured.seed);
        // no swapchain, or no display timing: nothing
        let mut d = Fake::new();
        d.refresh = Some(8_333_333);
        let mut s = Swap::default();
        s.timing_poll(&mut d, &Queue::default());
        assert_eq!(s.measured.n, 0);
        REFRESH_NS.store(0, Relaxed);
    }

    #[test]
    fn window_take_releases_the_old_window_and_makes_a_surface() {
        let _g = lock();
        let old = std::ptr::NonNull::dangling().as_ptr();
        // a second, different address: the two windows must not be the same one
        let new = unsafe { std::ptr::NonNull::dangling().add(1) }.as_ptr();
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.win = old;
        s.swap = VkSwapchainKHR(1);
        s.surf = VkSurfaceKHR(2);
        s.nimg = 2;
        FPS_SET.store(60, Relaxed);
        let mut held = Vec::new();
        let mut fsr = Vec::new();
        s.window_take(&mut d, new, |k| held.push(k), |k, _| fsr.push(k), &mut |_, _| true, false);
        // the old swapchain goes with the surface, then the old window is released; the queue goes idle
        // once, by swap_destroy, and not again for the window handover itself
        assert_eq!(d.log.iter().filter(|s| s.as_str() == "idle").count(), 1);
        assert_eq!(d.released, 1);
        assert_eq!(d.surfaces, 1);
        assert_eq!(held, [0, 1, 2]);
        assert_eq!(fsr, [0, 1, 2]);
        assert_eq!(s.win, new);
        assert_eq!(FPS_SET.load(Relaxed), 0, "the new window has no frame rate yet");
        assert_eq!(s.surf, VkSurfaceKHR(3));
        assert!(HAS_SURFACE.load(Relaxed), "a surface is up for the other threads");
        assert!(!s.swap.is_null(), "a new swapchain was made for it");
        // no window: nothing is made and the old one is still released
        let mut d = Fake::new();
        let mut s = Swap::default();
        s.win = old;
        s.window_take(&mut d, std::ptr::null_mut(), |_| {}, |_, _| {}, &mut |_, _| true, false);
        assert_eq!(d.released, 1);
        assert!(s.win.is_null());
        assert!(s.surf.is_null());
        HAS_SURFACE.store(false, Relaxed);
    }

    #[test]
    fn window_take_of_a_turned_surface_makes_a_turned_swapchain() {
        let _g = lock();
        // a phone held in landscape: the swapchain takes the turn, through window_take as through create
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        let mut s = Swap::default();
        s.window_take(&mut d, std::ptr::NonNull::dangling().as_ptr(), |_| {}, |_, _| {}, &mut |_, _| true, false);
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR);
        assert_eq!((s.ext.width, s.ext.height), (1080, 1920));
        // the rotated copy not ready: the compositor rotates instead
        let mut d = Fake::new();
        d.turn(VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
        let mut s = Swap::default();
        s.window_take(&mut d, std::ptr::NonNull::dangling().as_ptr(), |_| {}, |_, _| {}, &mut |_, _| false, false);
        assert_eq!(s.pre, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR);
    }

    #[test]
    fn rates_answer_the_pace_line() {
        let _g = lock();
        FPS_SET.store(0, Relaxed);
        REFRESH_NS.store(0, Relaxed);
        let s = Swap::default();
        assert_eq!(s.rates(), (0, 0.0));
        FPS_SET.store(60, Relaxed);
        REFRESH_NS.store(16_666_667, Relaxed);
        let (fps, hz) = s.rates();
        assert_eq!(fps, 60);
        assert!((hz - 59.999998).abs() < 1e-3, "{}", hz);
        FPS_SET.store(0, Relaxed);
        REFRESH_NS.store(0, Relaxed);
    }
}