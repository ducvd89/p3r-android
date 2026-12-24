//! The compute pipelines (`vka_pso.c`, "Compute pipelines": `cs_obtain`, `cs_build`, `cs_queue` and the
//! three entry points).
//!
//! A compute pipeline depends only on its shader and the layout its bindings give. DM_VK_CS_ASYNC
//! (read live, default 1, effective only with DM_VK_PSO_ASYNC threads) makes one a dispatch needs and
//! the map lack on the asynchronous threads, its dispatches skipped until it is there. With
//! pipelineCreationCacheControl the frame path first asks the pipeline cache alone, so a pipeline an
//! earlier run made costs no skip. A shader over the device's shared memory is not made and its
//! dispatches are skipped, counted apart.
//!
//! The map is the second of the two under [`super::stats::MU`], as the C's `g_cs` is under `g_mu`.

use super::key::{fnv, FNV0};
use super::later::{self, AsJob, CsJob};
use super::layout::Layout;
use super::store::{self, Entry};
use super::stats;
use crate::gfx::shader::types::Shader;
use crate::gfx::vk::*;
use crate::gfx::vka;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// `DMSH_VK_KIND_SHARED_SPILL`: shared memory in the spill buffer, dispatched in parts with a base
/// workgroup.
const KIND_SHARED_SPILL: u8 = 22;
/// `DMSH_VK_STAGE_CS`.
const STAGE_CS: c_int = 5;
/// `DMSH_VK_F_SUBGROUP`.
const F_SUBGROUP: u32 = 4;

/// The compute map's key (`ckey`): the shader, the layout and the five masks of the integer retype.
#[repr(C)]
pub struct CsKey {
    pub cs: *mut Shader,
    pub layout: VkPipelineLayout,
    pub umask: u64,
    pub smask: u64,
    pub fmask: u64,
    pub h4mask: u64,
    pub h2mask: u64,
}

/// The key's bytes, as the C hashes and compares them.
fn as_bytes(k: &CsKey) -> &[u8] {
    // SAFETY: CsKey is a whole struct of plain values.
    unsafe { std::slice::from_raw_parts(std::ptr::from_ref(k).cast::<u8>(), std::mem::size_of::<CsKey>()) }
}

/// `cs_async_on`: a compute pipeline a dispatch needs and the map lacks is made on the asynchronous
/// threads. DM_VK_CS_WAIT is read live: 1 and the frame waits.
pub fn cs_async_on() -> bool {
    later::as_threads() > 0 && crate::vka_env!("DM_VK_CS_WAIT", 0) == 0
}

/// `cs_queue`: a compute job on the lane if it is up, else on the graphics queue.
pub fn cs_queue(e: &'static Entry, cs: *mut Shader, lay: &Layout, um: u64, sm: u64, fm: u64, h4: u64, h2: u64) {
    let cost = store::as_cost_of(&[cs, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()]);
    let j = AsJob::Cs(CsJob { e, cs, lay: *lay, m: [um, sm, fm, h4, h2], t0: super::builds::now_ns(), cost });
    later::AS.count();
    if later::cq_on() {
        static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        ONCE.get_or_init(later::cq_start);
        if later::CQ.up.load(Relaxed) != 0 {
            later::CQ.push(j);
            return;
        }
    }
    later::AS.push(j);
}

/// `cs_note`: a compute pipeline the frame path made, into the prewarm list: no masks (klen 0), the
/// integer retype's {umask, smask} (16), or with float images all five (40).
fn cs_note(cs: *mut Shader, um: u64, sm: u64, fm: u64, h4: u64, h2: u64) {
    let s5 = [cs, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()];
    let m = [um, sm, fm, h4, h2];
    let klen = if fm != 0 { 40 } else if um | sm != 0 { 16 } else { 0 };
    super::list::live::note(1, &s5, std::ptr::from_ref(&m).cast(), klen);
}

/// The shader's shared memory and its bindings' spill flag, as the C reads them.
fn shared_of(cs: *mut Shader) -> (u32, bool, u32) {
    // SAFETY: the shader lives as long as the process.
    unsafe {
        let s = &*cs;
        let e = &*s.e;
        let spill = (0..e.bind_count).any(|i| (*s.b.add(i as usize)).kind == KIND_SHARED_SPILL);
        (e.shared, spill, u32::from(e.flags))
    }
}

/// `cs_build`: a new compute entry made and published. `async_`: a frame-path miss made on an
/// asynchronous thread, its time not the frame's.
pub fn cs_build(e: &'static Entry, cs: *mut Shader, lay: &Layout, csm: VkShaderModule, um: u64, sm: u64, fm: u64, h4: u64, h2: u64, prewarm: bool, async_: bool) {
    super::cache::live::open();
    let t0 = super::builds::now_ns();
    // SAFETY: the shader lives as long as the process.
    let key = unsafe { (*cs).key };
    let (shared, spill, flags) = shared_of(cs);
    let pin = if flags & F_SUBGROUP != 0 { crate::gfx::shader::modules::sg_pin(STAGE_CS) } else { 0 };
    let rsg = VkPipelineShaderStageRequiredSubgroupSizeCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO, requiredSubgroupSize: pin, ..Default::default() };
    let ci = VkComputePipelineCreateInfo {
        flags: if spill { VK_PIPELINE_CREATE_DISPATCH_BASE_BIT } else { 0 },
        layout: lay.layout,
        stage: VkPipelineShaderStageCreateInfo {
            pNext: if pin != 0 { &raw const rsg as *const _ } else { std::ptr::null() },
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module: csm,
            pName: c"main".as_ptr(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut p = VkPipeline::NULL;
    let r;
    let mut over = false;
    // Shared memory past the device's limit is invalid usage: not made, and its dispatches are skipped.
    let smax = unsafe { vka::v() }.props.limits.maxComputeSharedMemorySize;
    if smax != 0 && shared > smax {
        r = VK_ERROR_FEATURE_NOT_PRESENT;
        over = true;
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            pvred!("compute program {key:016x} takes {shared} bytes of shared memory, the device at most {smax}: not made, its dispatches are skipped (the first 16 are logged; the count is in the pipeline line)");
        }
    } else if csm.is_null() {
        r = VK_ERROR_INITIALIZATION_FAILED;
    } else {
        let _bs = super::builds::begin(c"compute pipeline", key, 0);
        // SAFETY: the device is up and the create info outlives the call.
        r = unsafe { vka::vkCreateComputePipelines(vka::v().dev, super::cache::live::handle(), 1, &ci, std::ptr::null(), &mut p) };
    }
    {
        let mut g = stats::lock();
        if over {
            p = VkPipeline::NULL;
            g.counters.ncs_over += 1;
        } else if r != VK_SUCCESS {
            p = VkPipeline::NULL;
            g.counters.nfail += 1;
        } else {
            g.counters.ncs += 1;
            stats::MADE.fetch_add(1, Relaxed);
            if !prewarm && !async_ {
                g.counters.frame_made += 1;
            }
        }
        let dns = super::builds::now_ns().wrapping_sub(t0);
        g.counters.create_ms += dns as f64 / 1e6;
        if !prewarm && !async_ {
            g.counters.create_ns += dns;
        }
        e.publish(p, false);
    }
    if r != VK_SUCCESS && !over {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            pvred!("compute pipeline {key:016x}: {r}; its dispatches are skipped");
        }
    }
    let ms_ = super::builds::now_ns().wrapping_sub(t0) as f64 / 1e6;
    if r == VK_SUCCESS && ms_ > 50.0 {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 200 {
            pvlog!("compute pipeline {key:016x} took {:.0} ms{}", ms_, if prewarm { " (prewarm)" } else if async_ { " in the background (asynchronous)" } else { "" });
        }
    }
    // The notes and the save stand outside the long-build log: only the log line is inside it.
    if !prewarm && !over && um | sm | fm == 0 {
        // One not made stays out of the prewarm list.
        cs_note(cs, 0, 0, 0, 0, 0);
    }
    if !prewarm && !over && um | sm | fm != 0 && r == VK_SUCCESS {
        cs_note(cs, um, sm, fm, h4, h2);
    }
    if !prewarm && r == VK_SUCCESS && ms_ > 1000.0 {
        super::cache::live::save(2);
    }
}

/// `cs_obtain`: the compute pipeline of this shader and layout, made on the frame path or queued.
#[allow(clippy::too_many_arguments)]
pub fn cs_obtain(cs: *mut Shader, lay: &Layout, prewarm: bool, made: &mut bool, um: u64, sm: u64, fm: u64, h4: u64, h2: u64, frame: bool) -> VkPipeline {
    *made = false;
    let csm = if um | sm | fm != 0 {
        crate::gfx::shader::modules::img_module(cs, um, sm, fm, h4, h2)
    } else {
        crate::gfx::shader::modules::cs_module(cs)
    };
    if csm.is_null() {
        // A retyped module that cannot be made: the caller takes the base pipeline.
        return VkPipeline::NULL;
    }
    let k = CsKey { cs, layout: lay.layout, umask: um, smask: sm, fmask: fm, h4mask: h4, h2mask: h2 };
    let h = fnv(as_bytes(&k), FNV0);
    let async_ = frame && !prewarm && cs_async_on();
    let mut g = stats::lock();
    if let Some(e) = g.cs.get(as_bytes(&k), h) {
        if !prewarm && e.swh.load(Relaxed) != 0 {
            // Smoother next start: a pipeline made ahead from the list, used.
            let hh = e.swh.swap(0, Relaxed);
            super::list::live::sw_run_add(hh);
        }
        if e.is_busy() && (prewarm || async_) {
            // A frame dispatch: skipped while another thread makes it.
            drop(g);
            if async_ {
                later::AS.skips.fetch_add(1, Relaxed);
            }
            return VkPipeline::NULL;
        }
        if e.is_busy() {
            g = store::busy_wait(g, e);
        }
        let p = e.pipeline();
        drop(g);
        return p;
    }
    let e: &'static Entry = Box::leak(Box::new(Entry::new(prewarm)));
    g.cs.put(as_bytes(&k), h, e);
    drop(g);
    *made = true;
    if async_ {
        super::cache::live::open();
        let (shared, _, _) = shared_of(cs);
        let smax = unsafe { vka::v() }.props.limits.maxComputeSharedMemorySize;
        if unsafe { vka::v() }.cache_ctl != 0 && !(smax != 0 && shared > smax) {
            // The cache-only try: one over the shared memory limit is left to cs_build, which says why.
            let pin = if shared_of(cs).2 & F_SUBGROUP != 0 { crate::gfx::shader::modules::sg_pin(STAGE_CS) } else { 0 };
            let rsg = VkPipelineShaderStageRequiredSubgroupSizeCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO, requiredSubgroupSize: pin, ..Default::default() };
            let (_, spill, _) = shared_of(cs);
            let ci = VkComputePipelineCreateInfo {
                flags: (if spill { VK_PIPELINE_CREATE_DISPATCH_BASE_BIT } else { 0 }) | VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT,
                layout: lay.layout,
                stage: VkPipelineShaderStageCreateInfo {
                    pNext: if pin != 0 { &raw const rsg as *const _ } else { std::ptr::null() },
                    stage: VK_SHADER_STAGE_COMPUTE_BIT,
                    module: csm,
                    pName: c"main".as_ptr(),
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut p = VkPipeline::NULL;
            let t1 = super::builds::now_ns();
            // SAFETY: the device is up and the create info outlives the call.
            let r = unsafe { vka::vkCreateComputePipelines(vka::v().dev, super::cache::live::handle(), 1, &ci, std::ptr::null(), &mut p) };
            let dns = super::builds::now_ns().wrapping_sub(t1);
            if r != VK_SUCCESS {
                p = VkPipeline::NULL;
            }
            {
                let mut s = stats::lock();
                s.counters.create_ns += dns;
                if !p.is_null() {
                    s.counters.ncs += 1;
                    stats::MADE.fetch_add(1, Relaxed);
                    s.counters.frame_made += 1;
                    s.counters.probe_hit += 1;
                    s.counters.create_ms += dns as f64 / 1e6;
                    e.publish(p, false);
                } else {
                    s.counters.probe_miss += 1;
                    s.counters.probe_miss_ns += dns;
                }
            }
            if !p.is_null() {
                // A retyped one's masks.
                cs_note(cs, um, sm, fm, h4, h2);
                return p;
            }
        }
        cs_queue(e, cs, lay, um, sm, fm, h4, h2);
        later::AS.skips.fetch_add(1, Relaxed);
        return VkPipeline::NULL;
    }
    cs_build(e, cs, lay, csm, um, sm, fm, h4, h2, prewarm, false);
    e.pipeline()
}

/// `vka_cs_pipeline`.
pub fn cs_pipeline(cs: *mut Shader, lay: &Layout) -> VkPipeline {
    let mut made = false;
    cs_obtain(cs, lay, false, &mut made, 0, 0, 0, 0, 0, false)
}

/// `vka_cs_pipeline_frame`: `last_pending` from the skips counted for this dispatch.
pub fn cs_pipeline_frame(cs: *mut Shader, lay: &Layout) -> VkPipeline {
    let mut made = false;
    let s0 = later::AS.skips.load(Relaxed);
    let p = cs_obtain(cs, lay, false, &mut made, 0, 0, 0, 0, 0, true);
    store::set_last_pending(p.is_null() && later::AS.skips.load(Relaxed) != s0);
    p
}

/// `vka_cs_pipeline_img`: a dispatch's, with the integer retype's masks.
pub fn cs_pipeline_img(cs: *mut Shader, lay: &Layout, um: u64, sm: u64, fm: u64, h4: u64, h2: u64) -> VkPipeline {
    let mut made = false;
    let s0 = later::AS.skips.load(Relaxed);
    let p = cs_obtain(cs, lay, false, &mut made, um, sm, fm, h4, h2, true);
    store::set_last_pending(p.is_null() && later::AS.skips.load(Relaxed) != s0);
    p
}