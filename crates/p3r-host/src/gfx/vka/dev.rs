//! The device (`vka_dev`, vka_dev.c): `V`, and what of vka_dev.c the ported files call.

use crate::gfx::vk::*;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::addr_of;
use std::sync::atomic::AtomicU64;

/// The C's `vka_dev`. vka_init writes the plain fields, before any thread that uses the device runs;
/// after it only `tl_queued` changes.
#[repr(C)]
pub struct Dev {
    pub inst: VkInstance,
    pub pd: VkPhysicalDevice,
    pub dev: VkDevice,
    pub q: VkQueue,
    pub qf: u32,
    pub props: VkPhysicalDeviceProperties,
    pub memp: VkPhysicalDeviceMemoryProperties,
    pub placed: c_int,
    pub placed_range: c_int,
    pub unmap_reserve: c_int,
    pub fd_alias: c_int,
    pub bda: c_int,
    pub uab: c_int,
    pub display_timing: c_int,
    pub has_android_surface: c_int,
    pub mem_budget: c_int,
    pub perf_hint: *mut c_void,
    pub imageless: c_int,
    pub minmax: c_int,
    pub draw_count: c_int,
    pub push_desc: c_int,
    pub vin_dyn: c_int,
    pub null_desc: c_int,
    pub idx8: c_int,
    pub divisor: c_int,
    pub logic_op: c_int,
    pub dual_src: c_int,
    pub geom: c_int,
    pub depth_clamp: c_int,
    pub fill_lines: c_int,
    pub depth_bias_clamp: c_int,
    pub multi_vp: c_int,
    pub a2c: c_int,
    pub vin_scaled_cvt: c_int,
    pub vstores: c_int,
    pub fstores: c_int,
    pub comp_ctl: c_int,
    pub fb_loop: c_int,
    pub gl_ahb: c_int,
    /// AHardwareBuffer images and sync file semaphores are on (frame generation can run).
    pub bf: c_int,
    pub cache_ctl: c_int,
    pub gpl: c_int,
    pub max_push: u32,
    pub max_vin_bindings: u32,
    pub subgroup_size: u32,
    pub subgroup_min: u32,
    pub subgroup_max: u32,
    pub subgroup_stages: u32,
    pub subgroup_req_stages: u32,
    pub subgroup_quad: c_int,
    pub driver_id: c_int,
    pub qcom_old: c_int,
    pub ub_align: VkDeviceSize,
    pub sb_align: VkDeviceSize,
    pub ub_range: VkDeviceSize,
    pub sb_range: VkDeviceSize,
    pub placed_align: VkDeviceSize,
    pub max_alloc: VkDeviceSize,
    pub guest_type: u32,
    pub local_type: u32,
    pub upload_type: u32,
    /// The timeline: value n = submission n has completed.
    pub tl: VkSemaphore,
    /// The queue is shared by the submit and present threads: lock it around every use ([`Dev::queue`]).
    pub qmu: UnsafeCell<libc::pthread_mutex_t>,
    pub sparse_buf: c_int,
    pub sparse_res: c_int,
    /// The highest timeline value a submission so far signals; written under `qmu`, read without it.
    pub tl_queued: AtomicU64,
    pub tl_host: c_int,
}

const _: () = {
    assert!(size_of::<Dev>() == 1712);
    assert!(offset_of!(Dev, inst) == 0);
    assert!(offset_of!(Dev, pd) == 8);
    assert!(offset_of!(Dev, dev) == 16);
    assert!(offset_of!(Dev, q) == 24);
    assert!(offset_of!(Dev, qf) == 32);
    assert!(offset_of!(Dev, props) == 40);
    assert!(offset_of!(Dev, memp) == 864);
    assert!(offset_of!(Dev, placed) == 1384);
    assert!(offset_of!(Dev, placed_range) == 1388);
    assert!(offset_of!(Dev, unmap_reserve) == 1392);
    assert!(offset_of!(Dev, fd_alias) == 1396);
    assert!(offset_of!(Dev, bda) == 1400);
    assert!(offset_of!(Dev, uab) == 1404);
    assert!(offset_of!(Dev, display_timing) == 1408);
    assert!(offset_of!(Dev, has_android_surface) == 1412);
    assert!(offset_of!(Dev, mem_budget) == 1416);
    assert!(offset_of!(Dev, perf_hint) == 1424);
    assert!(offset_of!(Dev, imageless) == 1432);
    assert!(offset_of!(Dev, minmax) == 1436);
    assert!(offset_of!(Dev, draw_count) == 1440);
    assert!(offset_of!(Dev, push_desc) == 1444);
    assert!(offset_of!(Dev, vin_dyn) == 1448);
    assert!(offset_of!(Dev, null_desc) == 1452);
    assert!(offset_of!(Dev, idx8) == 1456);
    assert!(offset_of!(Dev, divisor) == 1460);
    assert!(offset_of!(Dev, logic_op) == 1464);
    assert!(offset_of!(Dev, dual_src) == 1468);
    assert!(offset_of!(Dev, geom) == 1472);
    assert!(offset_of!(Dev, depth_clamp) == 1476);
    assert!(offset_of!(Dev, fill_lines) == 1480);
    assert!(offset_of!(Dev, depth_bias_clamp) == 1484);
    assert!(offset_of!(Dev, multi_vp) == 1488);
    assert!(offset_of!(Dev, a2c) == 1492);
    assert!(offset_of!(Dev, vin_scaled_cvt) == 1496);
    assert!(offset_of!(Dev, vstores) == 1500);
    assert!(offset_of!(Dev, fstores) == 1504);
    assert!(offset_of!(Dev, comp_ctl) == 1508);
    assert!(offset_of!(Dev, fb_loop) == 1512);
    assert!(offset_of!(Dev, gl_ahb) == 1516);
    assert!(offset_of!(Dev, bf) == 1520);
    assert!(offset_of!(Dev, cache_ctl) == 1524);
    assert!(offset_of!(Dev, gpl) == 1528);
    assert!(offset_of!(Dev, max_push) == 1532);
    assert!(offset_of!(Dev, max_vin_bindings) == 1536);
    assert!(offset_of!(Dev, subgroup_size) == 1540);
    assert!(offset_of!(Dev, subgroup_min) == 1544);
    assert!(offset_of!(Dev, subgroup_max) == 1548);
    assert!(offset_of!(Dev, subgroup_stages) == 1552);
    assert!(offset_of!(Dev, subgroup_req_stages) == 1556);
    assert!(offset_of!(Dev, subgroup_quad) == 1560);
    assert!(offset_of!(Dev, driver_id) == 1564);
    assert!(offset_of!(Dev, qcom_old) == 1568);
    assert!(offset_of!(Dev, ub_align) == 1576);
    assert!(offset_of!(Dev, sb_align) == 1584);
    assert!(offset_of!(Dev, ub_range) == 1592);
    assert!(offset_of!(Dev, sb_range) == 1600);
    assert!(offset_of!(Dev, placed_align) == 1608);
    assert!(offset_of!(Dev, max_alloc) == 1616);
    assert!(offset_of!(Dev, guest_type) == 1624);
    assert!(offset_of!(Dev, local_type) == 1628);
    assert!(offset_of!(Dev, upload_type) == 1632);
    assert!(offset_of!(Dev, tl) == 1640);
    assert!(offset_of!(Dev, qmu) == 1648);
    assert!(offset_of!(Dev, sparse_buf) == 1688);
    assert!(offset_of!(Dev, sparse_res) == 1692);
    assert!(offset_of!(Dev, tl_queued) == 1696);
    assert!(offset_of!(Dev, tl_host) == 1704);
};

/// `vka_span`, as [`crate::gfx::shader::types::Span`].
pub use crate::gfx::shader::types::Span;

/// `vka_queue_idle` is Rust now (`gfx::submit::live`), and the C that calls it links to it.
pub use crate::gfx::submit::live::vka_queue_idle;
/// `vka_mem_type` is Rust now (`gfx::device::hooks`), and the C that calls it links to it.
pub use crate::gfx::device::hooks::vka_mem_type;

/// `V`, made by [`crate::gfx::device::start`].
pub use crate::gfx::device::start::V;

unsafe extern "C" {
    pub fn vka_barrier_at(cb: VkCommandBuffer, file: *const c_char, line: c_int); // vka_tex.c
    pub fn vka_fence_last() -> u64; // the last fence reserved, its submission may still be recording
    pub fn vka_after(fence: u64, f: Option<unsafe extern "C" fn(*mut c_void)>, arg: *mut c_void); // vka_dev.c: deferred destruction
}

/// `V`.
///
/// # Safety
/// The device is up (`vka_init` returned 1), so nothing writes the plain fields any more.
pub unsafe fn v() -> &'static Dev {
    unsafe { &*addr_of!(V) }
}

impl Dev {
    /// Runs `f` with the queue, under its lock.
    pub fn queue<R>(&self, f: impl FnOnce(VkQueue) -> R) -> R {
        // SAFETY: the C initialized the mutex; it is only used through pthread.
        unsafe { libc::pthread_mutex_lock(self.qmu.get()) };
        let r = f(self.q);
        // SAFETY: locked above.
        unsafe { libc::pthread_mutex_unlock(self.qmu.get()) };
        r
    }
}
