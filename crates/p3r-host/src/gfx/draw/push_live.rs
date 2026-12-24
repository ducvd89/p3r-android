//! The real calls of [`super::push`], [`super::images`] and [`super::hazard`], and what `Draw` offers of
//! them.

use super::body::cntvct;
use super::guest::live::{memo_stats, Host};
use super::hazard::{self, Addr, Args};
use super::images;
use super::push::{self, Stages};
use super::segs::C0At;
use super::table::Walk;
use super::ubq::Ubq;
use super::Draw;
use crate::gfx::bind::{BindState, NSTAGE};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::rec::{Scissor, SetRt};
use crate::gfx::pso::layout::Layout;
use crate::gfx::shader::types::Shader;
use crate::gfx::tex::{capi, id, memo, registry, sync};
use crate::gfx::vk::*;
use crate::gfx::{bind, vka, vka::Img};

struct PushLive<'a> {
    cb: VkCommandBuffer,
    sets: &'a mut super::sets::Sets,
    blank: &'a mut super::blank::Blank,
    statics: &'a super::statics::Statics,
}

impl push::Api for PushLive<'_> {
    fn delta_driver(&mut self) -> bool {
        // SAFETY: the device is up.
        let id = unsafe { vka::v() }.driver_id;
        id == VK_DRIVER_ID_MESA_TURNIP || id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY
    }

    fn null_desc(&mut self) -> bool {
        // SAFETY: the device is up.
        unsafe { vka::v() }.null_desc != 0
    }

    fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView {
        self.blank.view(&mut Host { cb: self.cb }, dim, storage)
    }

    fn null_buffer(&mut self, storage: bool) -> (VkBuffer, VkDeviceSize) {
        let s = if storage { &self.statics.sink } else { &self.statics.zero };
        (s.buf, s.off)
    }

    fn push_set(&mut self, bp: VkPipelineBindPoint, layout: VkPipelineLayout, writes: &[VkWriteDescriptorSet]) {
        // SAFETY: the command buffer is being recorded; the writes and what they point at are live.
        unsafe { vka::vkCmdPushDescriptorSetKHR(self.cb, bp, layout, 0, writes.len() as u32, writes.as_ptr()) };
    }

    fn set_alloc(&mut self, layout: VkDescriptorSetLayout) -> VkDescriptorSet {
        self.sets.alloc(&mut super::live::Live, layout)
    }

    fn update_sets(&mut self, writes: &[VkWriteDescriptorSet]) {
        // SAFETY: the device is up; the writes and what they point at are live.
        unsafe { vka::vkUpdateDescriptorSets(vka::v().dev, writes.len() as u32, writes.as_ptr(), 0, std::ptr::null()) };
    }

    fn bind_sets(&mut self, bp: VkPipelineBindPoint, layout: VkPipelineLayout, first: u32, sets: &[VkDescriptorSet]) {
        // SAFETY: the command buffer is being recorded; `sets` holds its length.
        unsafe { vka::vkCmdBindDescriptorSets(self.cb, bp, layout, first, sets.len() as u32, sets.as_ptr(), 0, std::ptr::null()) };
    }

    fn pfb_draw(&mut self) {
        // SAFETY: no arguments.
        unsafe { capi::vka_tex_pfb_draw() };
    }

    fn bindless_set(&mut self) -> VkDescriptorSet {
        // SAFETY: no arguments.
        unsafe { capi::vka_bindless_set() }
    }

    fn pfb_set(&mut self) -> VkDescriptorSet {
        // SAFETY: no arguments.
        unsafe { capi::vka_pfb_set() }
    }
}

struct Writer<'a, F> {
    d: &'a mut Draw,
    stage: F,
}

impl<F: FnMut(&mut Draw, usize, &Shader, Option<&mut C0At>) -> bool> Stages for Writer<'_, F> {
    fn walk(&self) -> &Walk {
        &self.d.walk
    }

    fn writes_reset(&mut self) {
        self.d.writes.n = 0;
    }

    fn stage_writes(&mut self, st: usize, s: &Shader, c0: Option<&mut C0At>) -> bool {
        (self.stage)(self.d, st, s, c0)
    }
}

struct ImagesLive<'a> {
    cb: VkCommandBuffer,
    texel: &'a mut super::texel::Texel,
    tbs_sub: u64,
    ub: &'a Ubq,
    b: &'a BindState,
}

impl images::Api for ImagesLive<'_> {
    fn tbuf_pending(&mut self) -> bool {
        // SAFETY: no pointers.
        unsafe { capi::vka_tex_gw_tbuf_pending(0, u64::MAX) != 0 }
    }

    fn is_buffer(&mut self, tid: i32) -> bool {
        registry::is_buffer(tid)
    }

    fn img_gpu(&mut self, tid: i32, dim: u8) -> bool {
        self.texel.img_gpu(&mut super::live::Live, tid, dim)
    }

    fn img_make(&mut self, tid: i32, dim: u8, dry: bool) -> bool {
        self.texel.img_make(&mut super::live::Live, self.cb, tid, dim, dry)
    }

    fn pending(&mut self, tid: i32, dim: u8) -> bool {
        memo::pending_rec(tid, dim)
    }

    fn storage_pending(&mut self, tid: i32) -> bool {
        id::storage_pending(tid)
    }

    fn view(&mut self, tid: i32, dim: u8, storage: i32) {
        id::view(tid, self.cb, dim, storage);
    }

    fn table_ids(&mut self, st: usize, s: &Shader, ids: &mut [i32; 512], dim: &mut u8) -> usize {
        let q = std::ptr::from_ref(self.ub).cast_mut().cast();
        // SAFETY: the shader's entry and records, the queue's bindings, an array of 512 and a byte; the
        // reader only reads the update queue.
        let n = unsafe { bind::vka_tabpool_ids(self.b, st as i32, s.e, s.b, Some(super::guest::live::rd_cb), q, ids.as_mut_ptr(), 512, dim) };
        usize::try_from(n).unwrap_or(0)
    }

    fn premake(&mut self, tid: i32, dim: u8, dry: bool) -> bool {
        memo::premake_rec(tid, self.cb, dim, dry, self.tbs_sub)
    }
}

struct BcLive<'a> {
    d: &'a mut Draw,
    sh: &'a [*mut Shader; NSTAGE],
}

impl images::BcApi for BcLive<'_> {
    fn any_pending(&mut self) -> bool {
        sync::any_pending()
    }

    fn sampled_ids(&mut self) -> Vec<i32> {
        let mut ids = std::mem::take(&mut self.d.set0.ids);
        images::sampled_ids(&self.d.walk, self.sh, &mut ids);
        ids
    }

    fn done(&mut self, ids: Vec<i32>) {
        self.d.set0.ids = ids;
    }

    fn pass_colors(&mut self) -> (bool, [*mut Img; 8], usize) {
        let r = &self.d.pass.r;
        (r.on, r.cim, r.nci)
    }

    fn reads_pending(&mut self, ids: &[i32], keep: &[*mut Img]) -> bool {
        sync::reads_pending(ids, keep)
    }

    fn rp_end(&mut self) {
        self.d.rp_end();
    }

    fn flush_reads(&mut self, ids: &[i32], at: &str) {
        sync::flush_reads(self.d.cb, ids, &[], Some(at));
    }
}

struct AddrLive;

impl Addr for AddrLive {
    fn sb_range(&mut self) -> u64 {
        // SAFETY: the device is up.
        unsafe { vka::v() }.sb_range
    }

    fn ub_range(&mut self) -> u64 {
        // SAFETY: the device is up.
        unsafe { vka::v() }.ub_range
    }

    fn gw_known(&mut self, addr: u64, n: u64) -> bool {
        // SAFETY: a null out pointer asks only whether the range is known.
        unsafe { capi::vka_tex_gw_read(addr, n, std::ptr::null_mut()) != 0 }
    }

    fn addr_run(&mut self, addr: u64, n: u64) -> u64 {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        unsafe { crate::gfx::mem::capi::vka_addr_run(addr, n, &mut b, &mut o) }
    }
}

impl Draw {
    /// `sets_push`: the collected writes bound.
    pub fn push_sets(&mut self, lay: &Layout, bp: VkPipelineBindPoint, any_pool: bool) -> bool {
        self.take_invalidate();
        let mut api = PushLive { cb: self.cb, sets: &mut self.sets, blank: &mut self.guest.blank, statics: &self.statics };
        push::push(&mut self.set0, &mut api, &mut self.writes, lay, bp, any_pool)
    }

    /// `bind_sets`, after the walk: set 0 written and bound. `stage` is target 5's `stage_writes` over
    /// `walk`'s results of the stage.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_sets(
        &mut self,
        d: &DState,
        sh: &[*mut Shader; NSTAGE],
        lay: &Layout,
        bp: VkPipelineBindPoint,
        c0: Option<&mut C0At>,
        stage: impl FnMut(&mut Draw, usize, &Shader, Option<&mut C0At>) -> bool,
    ) -> bool {
        let t = self.prof.then(cntvct);
        let collected = push::collect(&mut Writer { d: self, stage }, sh, d.rast_discard != 0, bp, c0);
        let Some(any_pool) = collected else { return false };
        let t = t.map(|t| {
            let now = cntvct();
            self.disp.stats.times.ps[1] = self.disp.stats.times.ps[1].wrapping_add(now.wrapping_sub(t));
            now
        });
        let ok = self.push_sets(lay, bp, any_pool);
        if let Some(t) = t {
            self.disp.stats.times.ps[2] = self.disp.stats.times.ps[2].wrapping_add(cntvct().wrapping_sub(t));
        }
        ok
    }

    /// `make_images`: true when there is an image to make; `dry` only asks.
    pub fn make_images(&mut self, d: &DState, sh: &[*mut Shader; NSTAGE], dry: bool) -> bool {
        let mut api = ImagesLive { cb: self.cb, texel: &mut self.texel, tbs_sub: self.tbs_sub, ub: &self.ub.q, b: &d.b };
        images::make(&mut api, &self.walk, sh, dry)
    }

    /// `make_sampled_images`.
    pub fn make_sampled_images(&mut self, d: &DState, sh: &[*mut Shader; NSTAGE], dry: bool) -> bool {
        let mut api = ImagesLive { cb: self.cb, texel: &mut self.texel, tbs_sub: self.tbs_sub, ub: &self.ub.q, b: &d.b };
        images::make_sampled(&mut api, &self.walk, sh, dry)
    }

    /// `bc_sync_reads`.
    pub fn bc_reads(&mut self, sh: &[*mut Shader; NSTAGE], keep_pass: bool, at: &str) {
        images::bc_reads(&mut BcLive { d: self, sh }, keep_pass, at);
    }

    /// `rp_keeps`: the open pass goes on for this draw.
    pub fn rp_keeps(&mut self, rt: &SetRt, has_rt: bool, sc: &Scissor, has_sc: bool, d: &DState) -> bool {
        self.pass.open_for(rt, has_rt) && self.pass.area_fits(sc, has_sc, d, None)
    }

    /// `bar_hazard`; `draw_writes` is target 5's.
    pub fn bar_hazard(&mut self, d: &DState, sh: &[*mut Shader; NSTAGE], draw_writes: impl FnOnce() -> bool) -> bool {
        hazard::bar_hazard(&self.walk, sh, d.rast_discard != 0, draw_writes, memo::in_pass_rec)
    }

    /// `depth_sampled`.
    pub fn depth_sampled(&self, d: &DState, sh: &[*mut Shader; NSTAGE]) -> bool {
        hazard::depth_sampled(&self.walk, sh, d.rast_discard != 0, memo::in_pass_rec)
    }

    /// `depth_writes_d`.
    pub fn depth_writes_d(&self, d: &DState) -> bool {
        hazard::depth_writes_d(d, self.pass.r.df)
    }

    /// `depth_writes`.
    pub fn depth_writes(&self, d: &DState) -> bool {
        hazard::depth_writes(d, self.pass.r.df, self.pass.r.sf)
    }

    /// `dloop_keep_note`.
    pub fn dloop_note(&mut self, fs: *const Shader) {
        let e = self.pass.r.area.extent;
        // SAFETY: the device is up.
        let fb_loop = unsafe { vka::v() }.fb_loop != 0;
        hazard::dloop_note(&mut self.set0.dloop, fs, e.width, e.height, fb_loop);
    }

    /// `ub_hazard`.
    pub fn ub_hazard(&self, d: &DState, sh: &[*mut Shader; NSTAGE], args: Args, mdi_n: u32, mdi_stride: u32) -> bool {
        hazard::ub_hazard(&mut AddrLive, &self.ub.q, d, &self.walk, sh, args, mdi_n, mdi_stride)
    }

    /// `vka_drv_memo_stats`: the whole line.
    pub fn drv_memo_stats(&mut self) -> String {
        memo_stats(&mut self.guest.segs, &mut self.set0.counts)
    }
}
