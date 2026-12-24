//! Set 0 bound (`vka_draw.c`: `push_same`, `set_no_nulls`, `sets_push`, `bind_sets`). A draw whose pushed
//! writes are the same word for word as the last push of its bind point skips its push: pushed descriptors
//! stay bound across draws and pipeline binds while the layout stays.

use super::hazard::DloopSeen;
use super::segs::{C0At, PushCounts};
use super::table::{Walk, Writes, DESC_MAX};
use crate::gfx::bind::NSTAGE;
use crate::gfx::pso::layout::Layout;
use crate::gfx::shader::types::Shader;
use crate::gfx::vk::*;
use crate::{vred, vred_once};
use std::ptr::addr_of;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// `VKA_POOL_READS`: the shader reads set 1, the texture pool.
pub const POOL_READS: i32 = 1;
/// The bytes a written set's unbound buffer covers.
const NULL_RANGE: u64 = 65536;
/// The stage of `vka_bstate` whose c0 an indirect dispatch copies its counts into.
const COMPUTE_STAGE: usize = 5;

/// The shader of a stage, none for an empty one.
pub fn shader<'a>(sh: &[*mut Shader; NSTAGE], st: usize) -> Option<&'a Shader> {
    // SAFETY: a shader is made once and lives as long as the process.
    unsafe { sh[st].as_ref() }
}

/// What a push has to write.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Push {
    Skip,
    All,
    /// Only [`Set0::changed`].
    Delta,
}

/// This part's field of [`super::Draw`]: the last push of each bind point as the words that decide it
/// (layout, count, then each write's binding, type, count and info), and what the other modules of this
/// part keep.
pub struct Set0 {
    /// Graphics, compute. Empty: nothing is remembered.
    memory: [Vec<u64>; 2],
    /// The writes that differ from the last push.
    pub changed: Vec<VkWriteDescriptorSet>,
    pub counts: PushCounts,
    /// The texture IDs a draw samples, for the alias copies.
    pub ids: Vec<i32>,
    pub dloop: DloopSeen,
}

/// The words of one write but its first.
fn info_words(w: &VkWriteDescriptorSet) -> [u64; 3] {
    // SAFETY: a write's info pointers are null or point at a live entry of its `Writes`.
    unsafe {
        if let Some(b) = w.pBufferInfo.as_ref() {
            [b.buffer.0, b.offset, b.range]
        } else if let Some(i) = w.pImageInfo.as_ref() {
            [i.sampler.0, i.imageView.0, i.imageLayout as u64]
        } else if let Some(v) = w.pTexelBufferView.as_ref() {
            [v.0, 0, 0]
        } else {
            [1, 1, 1]
        }
    }
}

fn head_word(w: &VkWriteDescriptorSet) -> u64 {
    u64::from(w.dstBinding) | u64::from(w.dstArrayElement) << 16 | (w.descriptorType as u64) << 32 | u64::from(w.descriptorCount) << 48
}

impl Set0 {
    pub fn new() -> Set0 {
        Set0 { memory: [Vec::new(), Vec::new()], changed: Vec::new(), counts: PushCounts::default(), ids: Vec::new(), dloop: DloopSeen::default() }
    }

    fn slot(bp: VkPipelineBindPoint) -> usize {
        usize::from(bp == VK_PIPELINE_BIND_POINT_COMPUTE)
    }

    /// The last push of `bp` is no longer what the draws see.
    pub fn forget(&mut self, bp: VkPipelineBindPoint) {
        self.memory[Self::slot(bp)].clear();
    }

    /// A new command buffer: both.
    pub fn forget_all(&mut self) {
        self.forget(VK_PIPELINE_BIND_POINT_GRAPHICS);
        self.forget(VK_PIPELINE_BIND_POINT_COMPUTE);
    }

    /// `push_same`: what of `writes` has to be pushed. `delta_driver`: the driver takes a partial push
    /// (Turnip and Qualcomm's).
    pub fn same(&mut self, bp: VkPipelineBindPoint, layout: VkPipelineLayout, writes: &[VkWriteDescriptorSet], delta_driver: bool) -> Push {
        let n = writes.len();
        let need = 2 + n * 4;
        let mem = &mut self.memory[Self::slot(bp)];
        self.changed.clear();
        if mem.len() == need && mem[0] == layout.0 && mem[1] == n as u64 {
            let mut same_meta = true;
            for (w, a) in writes.iter().zip(mem[2..].chunks_exact_mut(4)) {
                if w.descriptorCount != 1 {
                    mem.clear();
                    return Push::All;
                }
                let head = head_word(w);
                let [w1, w2, w3] = info_words(w);
                if a[0] != head {
                    same_meta = false;
                    a.copy_from_slice(&[head, w1, w2, w3]);
                } else if a[1..] != [w1, w2, w3] {
                    a[1..].copy_from_slice(&[w1, w2, w3]);
                    if same_meta {
                        self.changed.push(*w);
                    }
                }
            }
            if same_meta && self.changed.is_empty() {
                self.counts.skip_all = self.counts.skip_all.wrapping_add(1);
                return Push::Skip;
            }
            self.counts.push_all = self.counts.push_all.wrapping_add(1);
            if same_meta && delta_driver && !self.changed.is_empty() {
                self.counts.delta_w = self.counts.delta_w.wrapping_add(self.changed.len() as u64);
                self.counts.delta_all = self.counts.delta_all.wrapping_add(n as u64);
                return Push::Delta;
            }
            self.changed.clear();
            return Push::All;
        }
        if need > mem.capacity() && mem.try_reserve_exact(need * 2 - mem.len()).is_err() {
            mem.clear();
            return Push::All;
        }
        mem.clear();
        mem.push(layout.0);
        mem.push(n as u64);
        for w in writes {
            if w.descriptorCount != 1 {
                mem.clear();
                return Push::All;
            }
            mem.push(head_word(w));
            mem.extend_from_slice(&info_words(w));
        }
        self.counts.push_all = self.counts.push_all.wrapping_add(1);
        Push::All
    }
}

impl Default for Set0 {
    fn default() -> Set0 {
        Set0::new()
    }
}

/// What a push asks of the driver and the host.
pub trait Api {
    /// The driver takes a partial push.
    fn delta_driver(&mut self) -> bool;
    /// Null descriptors are on.
    fn null_desc(&mut self) -> bool;
    /// The view an unbound image of shape `dim` takes; null for a shape without one.
    fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView;
    /// The zero span, or the sink for storage.
    fn null_buffer(&mut self, storage: bool) -> (VkBuffer, VkDeviceSize);
    fn push_set(&mut self, bp: VkPipelineBindPoint, layout: VkPipelineLayout, writes: &[VkWriteDescriptorSet]);
    fn set_alloc(&mut self, layout: VkDescriptorSetLayout) -> VkDescriptorSet;
    fn update_sets(&mut self, writes: &[VkWriteDescriptorSet]);
    fn bind_sets(&mut self, bp: VkPipelineBindPoint, layout: VkPipelineLayout, first: u32, sets: &[VkDescriptorSet]);
    /// The draw or dispatch reads the pool: its reads are reported.
    fn pfb_draw(&mut self);
    fn bindless_set(&mut self) -> VkDescriptorSet;
    fn pfb_set(&mut self) -> VkDescriptorSet;
}

/// `set_no_nulls`: a set written with `vkUpdateDescriptorSets` gets no null image or buffer, which
/// Qualcomm's driver dereferences. Samplers, texel buffers and shapes without a placeholder stay.
pub fn no_nulls(x: &mut Writes, api: &mut impl Api) {
    if !api.null_desc() {
        return;
    }
    for k in 0..x.n {
        let w = x.w[k];
        // SAFETY: a write's info pointers are null or point at a live entry of `x`.
        let (image, buffer) = unsafe { (w.pImageInfo.as_ref().map(|i| i.imageView), w.pBufferInfo.as_ref().map(|b| b.buffer)) };
        if w.descriptorType != VK_DESCRIPTOR_TYPE_SAMPLER && image.is_some_and(|v| v.is_null()) {
            let v = api.placeholder(x.dim[k], w.descriptorType == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE);
            if !v.is_null() {
                x.ii[k].imageView = v;
                x.ii[k].imageLayout = VK_IMAGE_LAYOUT_GENERAL;
                x.w[k].pImageInfo = addr_of!(x.ii[k]);
            }
        } else if buffer.is_some_and(|b| b.is_null()) {
            let (buf, off) = api.null_buffer(w.descriptorType == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER);
            x.bi[k] = VkDescriptorBufferInfo { buffer: buf, offset: off, range: NULL_RANGE };
            x.w[k].pBufferInfo = addr_of!(x.bi[k]);
        }
    }
}

/// `sets_push`: the writes bound, pushed (only what changed) or as a set, and the texture pool's sets.
/// False: no set could be had.
pub fn push(s: &mut Set0, api: &mut impl Api, x: &mut Writes, lay: &Layout, bp: VkPipelineBindPoint, any_pool: bool) -> bool {
    let n = x.n.min(DESC_MAX);
    if lay.push != 0 {
        let what = if n != 0 {
            let delta = api.delta_driver();
            s.same(bp, lay.layout, &x.w[..n], delta)
        } else {
            Push::Skip
        };
        match what {
            Push::All => api.push_set(bp, lay.layout, &x.w[..n]),
            Push::Delta => api.push_set(bp, lay.layout, &s.changed),
            Push::Skip => {}
        }
    } else {
        s.forget(bp);
        let set = api.set_alloc(lay.set0);
        if set.is_null() {
            return false;
        }
        for w in &mut x.w[..n] {
            w.dstSet = set;
        }
        no_nulls(x, api);
        if n != 0 {
            api.update_sets(&x.w[..n]);
        }
        api.bind_sets(bp, lay.layout, 0, &[set]);
    }
    if any_pool {
        api.pfb_draw();
        // set 1 the pool, and in the same call set 2 the pool reads' bitmap when they are reported
        let sets = [api.bindless_set(), api.pfb_set()];
        if !sets[0].is_null() {
            api.bind_sets(bp, lay.layout, 1, &sets[..if sets[1].is_null() { 1 } else { 2 }]);
        } else {
            vred_once!("a shader reads the texture pool and there is no pool set");
        }
    }
    true
}

/// What collecting the writes of a draw asks of the draw.
pub trait Stages {
    fn walk(&self) -> &Walk;
    /// The writes start again.
    fn writes_reset(&mut self);
    // target 5: `stage_writes` over the walked results of stage `st`
    fn stage_writes(&mut self, st: usize, s: &Shader, c0: Option<&mut C0At>) -> bool;
}

/// `bind_sets` up to the push: every stage's writes. None: the draw is skipped; else whether a stage
/// reads the texture pool.
pub fn collect(x: &mut impl Stages, sh: &[*mut Shader; NSTAGE], rast_discard: bool, bp: VkPipelineBindPoint, mut c0: Option<&mut C0At>) -> Option<bool> {
    x.writes_reset();
    let mut any_pool = 0;
    for st in 0..NSTAGE {
        let Some(s) = shader(sh, st) else { continue };
        // no fragments: the stage's records are not read
        if st == 1 && rast_discard {
            continue;
        }
        let walk = x.walk();
        if walk.n[st] < 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            if SAID.fetch_add(1, Relaxed) < 16 {
                let why = &walk.why[st];
                let end = why.iter().position(|&b| b == 0).unwrap_or(why.len());
                vred!("shader {:016x}: {}; skipped", s.key, String::from_utf8_lossy(&why[..end]));
            }
            return None;
        }
        any_pool |= walk.pool[st] & POOL_READS;
        let at = if st == COMPUTE_STAGE { c0.as_deref_mut() } else { None };
        if !x.stage_writes(st, s, at) {
            return None;
        }
    }
    if shader(sh, 2).is_some_and(|s| s.gs_fx > 0) && bp == VK_PIPELINE_BIND_POINT_GRAPHICS {
        vred_once!("a geometry shader that writes memory: its claim words are not made; skipped");
        return None;
    }
    Some(any_pool != 0)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) mod kit;
