//! The driver's and the rest of the host's part of the draws' pure modules.

use super::{sets, state, statics, ubdefer, Draw};
use super::unplaced::{Kind, COUNTS};
use crate::gfx::nvn::obj::Prog;
use crate::gfx::shader::types::{ProgSh, Span};
use crate::gfx::vka;
use crate::gfx::vk::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

unsafe extern "C" {
    // plat/memory.rs
    fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> std::ffi::c_int;
}

/// The real calls.
pub struct Live;

impl state::Source for Live {
    fn pool_base(&mut self, tex: bool, pool: *const c_void) -> (i32, i32) {
        let mut first = 0;
        // SAFETY: the record's pool and a local out pointer.
        let base = unsafe { crate::gfx::nvn::dpool::nvn_dpool_base_first(pool, i32::from(tex), &mut first) };
        (base, first)
    }

    fn prog_ps(&mut self, prog: *const Prog) -> Option<ProgSh> {
        // SAFETY: a state record is replayed with no borrow of the replay's state held.
        let d = unsafe { super::draw() };
        // SAFETY: the record's program is alive while its record is replayed.
        unsafe { super::prog::lookup(&mut d.progs, prog) }
    }

    fn cpu_read_gpu(&mut self, src: u64, out: &mut [u32]) -> bool {
        // SAFETY: out holds the bytes asked for.
        unsafe { crate::gfx::mem::capi::vka_cpu_read_gpu(src, 4 * out.len() as u64, out.as_mut_ptr().cast()) != 0 }
    }

    fn mem_read(&mut self, src: u64, out: &mut [u32]) -> bool {
        // SAFETY: as above; a page that cannot be read gives an error, not a fault.
        unsafe { plat_mem_read(src, out.as_mut_ptr().cast(), 4 * out.len()) == 0 }
    }
}

impl statics::Api for Live {
    fn alloc(&mut self, n: u64, align: u64) -> Option<Span> {
        let mut s = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        // SAFETY: the caller's out parameter.
        (unsafe { crate::gfx::shader::capi::vka_static(n, align, &mut s) } != 0).then_some(s)
    }
}

impl sets::Api for Live {
    fn create_pool(&mut self) -> Option<VkDescriptorPool> {
        let ps = sets::POOL_SIZES.map(|(t, n)| VkDescriptorPoolSize { r#type: t, descriptorCount: n });
        let pi = VkDescriptorPoolCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            maxSets: sets::MAX_SETS,
            poolSizeCount: ps.len() as u32,
            pPoolSizes: ps.as_ptr(),
            ..Default::default()
        };
        let mut p = VkDescriptorPool::NULL;
        // SAFETY: the device is up; the structs outlive the call.
        let r = unsafe { vka::vkCreateDescriptorPool(vka::v().dev, &pi, std::ptr::null(), &mut p) };
        (r == VK_SUCCESS).then_some(p)
    }

    fn allocate(&mut self, pool: VkDescriptorPool, layout: VkDescriptorSetLayout) -> Result<VkDescriptorSet, VkResult> {
        let ai = VkDescriptorSetAllocateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            descriptorPool: pool,
            descriptorSetCount: 1,
            pSetLayouts: &layout,
            ..Default::default()
        };
        let mut s = VkDescriptorSet::NULL;
        // SAFETY: the device is up, one set and one layout.
        match unsafe { vka::vkAllocateDescriptorSets(vka::v().dev, &ai, &mut s) } {
            VK_SUCCESS => Ok(s),
            r => Err(r),
        }
    }

    fn reset_pool(&mut self, pool: VkDescriptorPool) {
        // SAFETY: the slot's last submission is done.
        unsafe { vka::vkResetDescriptorPool(vka::v().dev, pool, 0) };
    }
}

impl ubdefer::Api for Live {
    fn barrier(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32) {
        crate::gfx::tex::barrier::stages(cb, src, src_access, dst, dst_access);
    }

    fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
        crate::gfx::tex::sys::scratch(n, align)
    }

    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize) {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, n, &mut b, &mut o) };
        (k, b, o)
    }

    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, region: VkBufferCopy) {
        // SAFETY: the command buffer is being recorded, outside a pass.
        unsafe { vka::vkCmdCopyBuffer(cb, src, dst, 1, &region) };
    }

    fn gw_update(&mut self, dst: u64, data: &[u8]) {
        // SAFETY: data holds its length.
        unsafe { crate::gfx::tex::capi::vka_tex_gw_update(dst, data.len() as u64, data.as_ptr().cast()) };
    }

    fn unplaced_update(&mut self, addr: u64) {
        COUNTS.unplaced(Kind::Update, addr);
    }
}

/// `draws_on`: whether draws and dispatches run; the first refusal is said.
pub fn on() -> bool {
    // SAFETY: the device is up.
    let v = unsafe { vka::v() };
    let on = super::runs_with(v.placed != 0, v.fd_alias != 0);
    if !on {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            crate::vred!("draws and dispatches are off (no placed guest memory, so the GPU would see no pool; DM_VK_DRAW=1 turns them on): their records are skipped; events, counters and fences still signal");
        }
    }
    on
}

impl Draw {
    /// The buffers made once; false when they could not be made.
    pub fn statics_ok(&mut self) -> bool {
        // SAFETY: the device is up.
        let v = unsafe { vka::v() };
        self.statics.make(&mut Live, v.ub_align, v.sb_align)
    }

    /// A descriptor set of this submission; null when none can be had.
    pub fn set_alloc(&mut self, layout: VkDescriptorSetLayout) -> VkDescriptorSet {
        self.sets.alloc(&mut Live, layout)
    }

    /// `vka_rp_ub_defer`.
    ///
    /// # Safety
    /// `data` holds `n` bytes.
    pub unsafe fn ub_defer(&mut self, dst: u64, n: u64, data: *const u8) -> bool {
        if self.cb.is_null() || n == 0 || n > 65536 {
            return false;
        }
        // SAFETY: the caller's n bytes.
        let data = unsafe { std::slice::from_raw_parts(data, n as usize) };
        self.ub.defer(&mut Live, self.cb, dst, data)
    }

    /// `ub_flush`: the caller has no pass open.
    pub fn ub_flush(&mut self) {
        self.ub.flush(&mut Live, self.cb);
    }

    /// `vka_ub_flush`: the deferred updates, when no pass is open.
    pub fn ub_flush_outside(&mut self, pass_open: bool) {
        if !pass_open && !self.ub.q.is_empty() {
            let cb = self.cb;
            super::dispatch::live::settle(self, cb);
            self.ub_flush();
        }
    }
}

impl Draw {
    /// `vka_draw_pace`: the pace line's words about the draw path and the mean whole time of a draw in µs.
    /// On the replay thread.
    pub fn pace(&mut self) -> (String, f64) {
        let (v, m) = (&self.bound.vin, &self.guest.segs);
        let now = super::stats::Shares { vin: [v.kept, v.built, v.vb_kept, v.vb_bound], drv: [m.hit, m.miss, m.stamp] };
        self.disp.stats.pace_line(false, now, super::dispatch::live::tick_us())
    }
}
