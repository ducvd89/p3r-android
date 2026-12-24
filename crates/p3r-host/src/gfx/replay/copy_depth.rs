//! The scaled or mirrored depth copy into a format the driver has no blit destination for
//! (`vka_exec.c`'s `dcp_pipeline`, `t2t_depth_draw`).
//!
//! Per layer, a full-viewport triangle over the destination rectangle whose texture coordinates are an
//! affine map onto the source rectangle, so a mirror is a negative scale, and whose fragment shader
//! samples the source level (nearest, as the blit) and writes `gl_FragDepth` with the depth test ALWAYS.
//! One pipeline per depth format and sample count; a multisample source resolves through a
//! `sampler2DMS` shader.
//!
//! When the cache is full, or the layout, shaders and sampler could not be made, the copy is left out
//! and said once.

use super::clears::level_size;
use super::spv::{DEPTHCOPY_FRAG, DEPTHRESOLVE_FRAG};
use crate::gfx::present::rot_spv::ROT_VERT;
use crate::gfx::vka::Img;
use crate::gfx::vk::*;
use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// The push constant size of the rotation vertex shader: m, then t.
const ROT_PC: u32 = 6 * std::mem::size_of::<f32>() as u32;

/// One kept depth-copy pipeline: a depth format and a sample count.
#[derive(Clone, Copy, Default)]
struct Dcp {
    f: VkFormat,
    ms: bool,
    p: VkPipeline,
}

/// The pipelines the depth copy keeps, and its layout, shaders and sampler.
#[derive(Default)]
pub struct Pipelines {
    dcp: [Dcp; 16],
    ndcp: usize,
    lay: VkPipelineLayout,
    dsl: VkDescriptorSetLayout,
    vs: VkShaderModule,
    fs: VkShaderModule,
    ms_fs: VkShaderModule,
    smp: VkSampler,
}

impl Pipelines {
    fn find(&self, f: VkFormat, ms: bool) -> Option<VkPipeline> {
        self.dcp[..self.ndcp].iter().find(|e| e.f == f && e.ms == ms).map(|e| e.p)
    }
}

/// What the depth copy's pipeline asks of the host.
pub trait DepthCopy {
    /// `V.push_desc`: the driver takes push descriptors.
    fn push_desc(&self) -> c_int;
    /// `vkCreateDescriptorSetLayout`.
    fn create_descriptor_set_layout(&mut self, ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult;
    /// `vkCreatePipelineLayout`.
    fn create_pipeline_layout(&mut self, li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult;
    /// `vkCreateShaderModule`.
    fn create_shader_module(&mut self, mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult;
    /// `vkCreateSampler`.
    fn create_sampler(&mut self, si: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult;
    /// `vkCreateGraphicsPipelines`, one pipeline, no cache.
    fn create_graphics_pipelines(&mut self, gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult;
    /// `vka_view`: `None` is the failure.
    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32) -> Option<VkImageView>;
    /// `vka_barrier`.
    fn barrier(&mut self, cb: VkCommandBuffer);
    /// `vka_dyn_invalidate`: the draws' dynamic state is set again in full at the next draw.
    fn dyn_invalidate(&mut self);
    /// `vkCmdBeginRendering`.
    fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo);
    /// `vkCmdBindPipeline`.
    fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline);
    /// `vkCmdPushDescriptorSetKHR`, one set at binding 0.
    fn cmd_push_descriptor_set(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, w: &VkWriteDescriptorSet);
    /// `vkCmdPushConstants`.
    fn cmd_push_constants(&mut self, cb: VkCommandBuffer, layout: VkPipelineLayout, stages: VkShaderStageFlags, data: *const u8, size: u32);
    /// `vkCmdSetViewport`.
    fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport);
    /// `vkCmdSetScissor`.
    fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, rc: &VkRect2D);
    /// `vkCmdDraw`: three vertices, one instance.
    fn cmd_draw(&mut self, cb: VkCommandBuffer);
    /// `vkCmdEndRendering`.
    fn cmd_end_rendering(&mut self, cb: VkCommandBuffer);
}

/// `dcp_pipeline`: the depth copy's pipeline for a depth format and a sample count.
fn pipeline(s: &mut dyn DepthCopy, pl: &mut Pipelines, f: VkFormat, ms: bool) -> VkPipeline {
    if let Some(p) = pl.find(f, ms) {
        return p;
    }
    if pl.ndcp == pl.dcp.len() || s.push_desc() == 0 {
        return VkPipeline::NULL;
    }
    if pl.lay.is_null() {
        let b = VkDescriptorSetLayoutBinding { descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, descriptorCount: 1, stageFlags: VK_SHADER_STAGE_FRAGMENT_BIT, ..Default::default() };
        let dl = VkDescriptorSetLayoutCreateInfo {
            flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
            bindingCount: 1,
            pBindings: &b,
            ..Default::default()
        };
        let pc = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_VERTEX_BIT, offset: 0, size: ROT_PC };
        let mv = VkShaderModuleCreateInfo { codeSize: ROT_VERT.len() * 4, pCode: ROT_VERT.as_ptr(), ..Default::default() };
        let mf = VkShaderModuleCreateInfo { codeSize: DEPTHCOPY_FRAG.len() * 4, pCode: DEPTHCOPY_FRAG.as_ptr(), ..Default::default() };
        let mm = VkShaderModuleCreateInfo { codeSize: DEPTHRESOLVE_FRAG.len() * 4, pCode: DEPTHRESOLVE_FRAG.as_ptr(), ..Default::default() };
        let si = VkSamplerCreateInfo {
            magFilter: VK_FILTER_NEAREST,
            minFilter: VK_FILTER_NEAREST,
            addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            ..Default::default()
        };
        let mut r = s.create_descriptor_set_layout(&dl, &mut pl.dsl);
        if r == VK_SUCCESS {
            // Made here: it names the set layout the call above wrote.
            let li = VkPipelineLayoutCreateInfo { setLayoutCount: 1, pSetLayouts: &pl.dsl, pushConstantRangeCount: 1, pPushConstantRanges: &pc, ..Default::default() };
            r = s.create_pipeline_layout(&li, &mut pl.lay);
        }
        if r == VK_SUCCESS {
            r = s.create_shader_module(&mv, &mut pl.vs);
        }
        if r == VK_SUCCESS {
            r = s.create_shader_module(&mf, &mut pl.fs);
        }
        if r == VK_SUCCESS {
            r = s.create_shader_module(&mm, &mut pl.ms_fs);
        }
        if r == VK_SUCCESS {
            r = s.create_sampler(&si, &mut pl.smp);
        }
        if r != VK_SUCCESS {
            crate::vred!("scaled depth copy: layout / shaders / sampler {}", r);
            // The cache is closed for good: the layout, the shaders and the sampler are not made again.
            pl.ndcp = pl.dcp.len();
            return VkPipeline::NULL;
        }
    }
    let st = [
        VkPipelineShaderStageCreateInfo { stage: VK_SHADER_STAGE_VERTEX_BIT, module: pl.vs, pName: c"main".as_ptr(), ..Default::default() },
        VkPipelineShaderStageCreateInfo {
            stage: VK_SHADER_STAGE_FRAGMENT_BIT,
            module: if ms { pl.ms_fs } else { pl.fs },
            pName: c"main".as_ptr(),
            ..Default::default()
        },
    ];
    let vi = VkPipelineVertexInputStateCreateInfo::default();
    let ia = VkPipelineInputAssemblyStateCreateInfo { topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, ..Default::default() };
    let vp = VkPipelineViewportStateCreateInfo { viewportCount: 1, scissorCount: 1, ..Default::default() };
    let rs = VkPipelineRasterizationStateCreateInfo { polygonMode: VK_POLYGON_MODE_FILL, cullMode: VK_CULL_MODE_NONE, lineWidth: 1.0, ..Default::default() };
    let ms_st = VkPipelineMultisampleStateCreateInfo { rasterizationSamples: VK_SAMPLE_COUNT_1_BIT, ..Default::default() };
    let dss = VkPipelineDepthStencilStateCreateInfo { depthTestEnable: VK_TRUE, depthWriteEnable: VK_TRUE, depthCompareOp: VK_COMPARE_OP_ALWAYS, ..Default::default() };
    let cb = VkPipelineColorBlendStateCreateInfo::default();
    let dyn_st = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR];
    let ds = VkPipelineDynamicStateCreateInfo { dynamicStateCount: 2, pDynamicStates: dyn_st.as_ptr(), ..Default::default() };
    let rci = VkPipelineRenderingCreateInfo { depthAttachmentFormat: f, ..Default::default() };
    let gi = VkGraphicsPipelineCreateInfo {
        pNext: (&rci as *const VkPipelineRenderingCreateInfo).cast(),
        stageCount: 2,
        pStages: st.as_ptr(),
        pVertexInputState: &vi,
        pInputAssemblyState: &ia,
        pViewportState: &vp,
        pRasterizationState: &rs,
        pMultisampleState: &ms_st,
        pDepthStencilState: &dss,
        pColorBlendState: &cb,
        pDynamicState: &ds,
        layout: pl.lay,
        ..Default::default()
    };
    let mut p = VkPipeline::NULL;
    let r = s.create_graphics_pipelines(&gi, &mut p);
    if r != VK_SUCCESS {
        crate::vred_once!("scaled depth copy pipeline (format {}): {}", f, r);
        return VkPipeline::NULL;
    }
    pl.dcp[pl.ndcp] = Dcp { f, ms, p };
    pl.ndcp += 1;
    p
}

/// `t2t_depth_draw`: per layer of `ds`, one full-viewport triangle over `dr` sampling the source level
/// at an affine map of the source rectangle `x0..x1`, `y0..y1`. `0` = not done.
pub fn depth_draw(s: &mut dyn DepthCopy, cb: VkCommandBuffer, pl: &mut Pipelines, si: *mut Img, di: *mut Img, ss: VkImageSubresourceLayers, ds: VkImageSubresourceLayers, x0: c_int, y0: c_int, x1: c_int, y1: c_int, dr: VkRect2D) -> bool {
    // SAFETY: the caller holds both images.
    let (s_usage, s_depth, s_samples, s_img) = unsafe { ((*si).usage, (*si).depth, (*si).samples, (*si).img) };
    let (d_usage, d_depth, d_fmt, d_aspect, d_img) = unsafe { ((*di).usage, (*di).depth, (*di).f.vk, (*di).aspect, (*di).img) };
    if s_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 || d_usage & VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT == 0 || s_depth > 1 || d_depth > 1 {
        // SAFETY: the caller holds both images.
        crate::vred_once!(
            "scaled depth copy (serial {} → {}): the source cannot be sampled or the destination cannot be a depth attachment: not done",
            unsafe { (*si).serial },
            unsafe { (*di).serial }
        );
        return false;
    }
    if s_img == d_img && ss.mipLevel == ds.mipLevel {
        crate::vred_once!("scaled depth copy within one level of one image: not done");
        return false;
    }
    let ms = s_samples > 1;
    let p = pipeline(s, pl, d_fmt, ms);
    if p.is_null() {
        crate::vred_once!("scaled depth copy (format {}): no pipeline (push descriptors: {}): not done", d_fmt, s.push_desc());
        return false;
    }
    let (sw, sh) = level_size(unsafe { &*si }, ss.mipLevel);
    let pc = [
        (x1.wrapping_sub(x0)) as f32 / sw as f32,
        0.0,
        0.0,
        (y1.wrapping_sub(y0)) as f32 / sh as f32,
        x0 as f32 / sw as f32,
        y0 as f32 / sh as f32,
    ];
    let v = VkViewport { x: dr.offset.x as f32, y: dr.offset.y as f32, width: dr.extent.width as f32, height: dr.extent.height as f32, minDepth: 0.0, maxDepth: 1.0 };
    s.barrier(cb);
    for i in 0..ds.layerCount {
        // SAFETY: the caller holds the source image.
        let sv = s.view(si, unsafe { if (*si).f.view != 0 { (*si).f.view } else { (*si).f.vk } }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_DEPTH_BIT, ss.mipLevel, 1, ss.baseArrayLayer.wrapping_add(i), 1);
        // SAFETY: the caller holds the destination image.
        let dv = s.view(di, d_fmt, VK_IMAGE_VIEW_TYPE_2D, d_aspect, ds.mipLevel, 1, ds.baseArrayLayer.wrapping_add(i), 1);
        let (Some(sv), Some(dv)) = (sv, dv) else {
            return false;
        };
        let a = VkRenderingAttachmentInfo {
            imageView: dv,
            imageLayout: VK_IMAGE_LAYOUT_GENERAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            ..Default::default()
        };
        let ri = VkRenderingInfo { renderArea: dr, layerCount: 1, pDepthAttachment: &a, ..Default::default() };
        let ii = VkDescriptorImageInfo { sampler: pl.smp, imageView: sv, imageLayout: VK_IMAGE_LAYOUT_GENERAL };
        let w = VkWriteDescriptorSet {
            dstBinding: 0,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            pImageInfo: &ii,
            ..Default::default()
        };
        s.cmd_begin_rendering(cb, &ri);
        s.cmd_bind_pipeline(cb, p);
        s.cmd_push_descriptor_set(cb, pl.lay, &w);
        s.cmd_push_constants(cb, pl.lay, VK_SHADER_STAGE_VERTEX_BIT, pc.as_ptr().cast(), std::mem::size_of_val(&pc) as u32);
        s.cmd_set_viewport(cb, &v);
        s.cmd_set_scissor(cb, &dr);
        s.cmd_draw(cb);
        s.cmd_end_rendering(cb);
    }
    // Its pipeline replaced the draws' state.
    s.dyn_invalidate();
    static N: AtomicI32 = AtomicI32::new(0);
    if N.swap(1, Relaxed) == 0 {
        crate::vlog!(
            "{} (format {}): serial {} level {} → serial {} level {}, {}x{}",
            if ms { "depth resolve drawn" } else { "scaled depth copy drawn (format has no BLIT_DST)" },
            d_fmt,
            unsafe { (*si).serial },
            ss.mipLevel,
            unsafe { (*di).serial },
            ds.mipLevel,
            dr.extent.width,
            dr.extent.height
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vka::Img;

    const CB: VkCommandBuffer = VkCommandBuffer(1);

    fn image(serial: u64, usage: VkImageUsageFlags, depth: u32, samples: u32) -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        unsafe {
            (*im).serial = serial;
            (*im).usage = usage;
            (*im).depth = depth;
            (*im).samples = samples;
            (*im).w = 64;
            (*im).h = 64;
            (*im).f.vk = VK_FORMAT_D32_SFLOAT;
            (*im).f.view = VK_FORMAT_D32_SFLOAT_S8_UINT;
            (*im).aspect = VK_IMAGE_ASPECT_DEPTH_BIT;
            (*im).img = VkImage(serial);
        }
        im
    }

    struct Rec {
        calls: Vec<String>,
        next: u64,
        push_desc: c_int,
        create: VkResult,
        views: bool,
    }

    impl Rec {
        fn new() -> Rec {
            Rec { calls: Vec::new(), next: 60, push_desc: 1, create: VK_SUCCESS, views: true }
        }
    }

    impl DepthCopy for Rec {
        fn push_desc(&self) -> c_int {
            self.push_desc
        }
        fn create_descriptor_set_layout(&mut self, _ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            self.calls.push("create_dsl".into());
            *out = VkDescriptorSetLayout(1);
            VK_SUCCESS
        }
        fn create_pipeline_layout(&mut self, _li: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            self.calls.push("create_layout".into());
            *out = VkPipelineLayout(2);
            VK_SUCCESS
        }
        fn create_shader_module(&mut self, _mv: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            self.next += 1;
            *out = VkShaderModule(self.next);
            VK_SUCCESS
        }
        fn create_sampler(&mut self, _si: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            *out = VkSampler(3);
            VK_SUCCESS
        }
        fn create_graphics_pipelines(&mut self, _gi: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            if self.create != VK_SUCCESS {
                return self.create;
            }
            self.next += 1;
            *out = VkPipeline(self.next);
            self.calls.push(format!("pipeline {}", self.next));
            VK_SUCCESS
        }
        fn view(&mut self, _im: *mut Img, _f: VkFormat, _t: VkImageViewType, _a: VkImageAspectFlags, level: u32, _n: u32, layer: u32, _nl: u32) -> Option<VkImageView> {
            self.calls.push(format!("view {} {}", level, layer));
            self.views.then(|| VkImageView(4))
        }
        fn barrier(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("barrier".into());
        }
        fn dyn_invalidate(&mut self) {
            self.calls.push("dyn_invalidate".into());
        }
        fn cmd_begin_rendering(&mut self, _cb: VkCommandBuffer, _ri: &VkRenderingInfo) {
            self.calls.push("begin".into());
        }
        fn cmd_bind_pipeline(&mut self, _cb: VkCommandBuffer, _p: VkPipeline) {
            self.calls.push("bind".into());
        }
        fn cmd_push_descriptor_set(&mut self, _cb: VkCommandBuffer, _l: VkPipelineLayout, _w: &VkWriteDescriptorSet) {
            self.calls.push("push_desc".into());
        }
        fn cmd_push_constants(&mut self, _cb: VkCommandBuffer, _l: VkPipelineLayout, _s: VkShaderStageFlags, _d: *const u8, _n: u32) {
            self.calls.push("push_const".into());
        }
        fn cmd_set_viewport(&mut self, _cb: VkCommandBuffer, _v: &VkViewport) {
            self.calls.push("viewport".into());
        }
        fn cmd_set_scissor(&mut self, _cb: VkCommandBuffer, _r: &VkRect2D) {
            self.calls.push("scissor".into());
        }
        fn cmd_draw(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("draw".into());
        }
        fn cmd_end_rendering(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("end".into());
        }
    }

    fn sub(level: u32, layer: u32, n: u32) -> VkImageSubresourceLayers {
        VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_DEPTH_BIT, mipLevel: level, baseArrayLayer: layer, layerCount: n }
    }

    fn rect() -> VkRect2D {
        VkRect2D { offset: VkOffset2D { x: 8, y: 4 }, extent: VkExtent2D { width: 32, height: 16 } }
    }

    #[test]
    fn one_pipeline_per_format_and_sample_count() {
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        // the same format and sample count again takes the pipeline it made
        let n = s.calls.len();
        assert!(depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        assert!(!s.calls[n..].iter().any(|c| c.starts_with("pipeline")));
        // a multisample source resolves through its own
        unsafe {
            (*si).samples = 4;
        }
        assert!(depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        assert!(s.calls.iter().filter(|c| c.starts_with("pipeline")).count() == 2);
        unsafe {
            drop(Box::from_raw(si));
            drop(Box::from_raw(di));
        }
    }

    #[test]
    fn a_draw_is_one_pass_per_layer_after_a_barrier() {
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 2, 3), sub(1, 5, 3), 16, 8, 48, 40, rect()));
        // the layout, the shaders and the pipeline are made first, then the barrier
        assert_eq!(s.calls[0], "create_dsl");
        assert_eq!(s.calls[1], "create_layout");
        assert!(s.calls[2].starts_with("pipeline "));
        assert_eq!(s.calls[3], "barrier");
        assert_eq!(s.calls[4], "view 0 2");
        assert_eq!(s.calls[5], "view 1 5");
        assert_eq!(s.calls[6], "begin");
        assert_eq!(s.calls[13], "end");
        assert_eq!(s.calls[14], "view 0 3");
        assert_eq!(s.calls[23], "end");
        assert_eq!(s.calls[24], "view 0 4");
        assert_eq!(s.calls[33], "end");
        assert_eq!(s.calls[34], "dyn_invalidate");
        assert_eq!(s.calls.len(), 35);
        unsafe {
            drop(Box::from_raw(si));
            drop(Box::from_raw(di));
        }
    }

    #[test]
    fn the_shaders_are_the_c_s_words() {
        // vka_depthcopy_frag[141] and vka_depthresolve_frag[], 195 words
        assert_eq!(DEPTHCOPY_FRAG.len(), 141);
        assert_eq!(DEPTHRESOLVE_FRAG.len(), 195);
        assert_eq!(DEPTHCOPY_FRAG[0], 0x07230203);
        assert_eq!(DEPTHRESOLVE_FRAG[DEPTHRESOLVE_FRAG.len() - 1], 0x00010038);
    }

    #[test]
    fn a_copy_that_cannot_be_drawn_is_said_and_left() {
        // the source cannot be sampled
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, 0, 1, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        assert!(s.calls.is_empty());
        // the destination cannot be a depth attachment
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        let di = image(2, 0, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        // a 3D source or destination
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 4, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        // one level of one image
        let mut s = Rec::new();
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        unsafe {
            (*si).img = VkImage(1);
        }
        let di = image(1, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(2, 0, 1), sub(2, 0, 1), 0, 0, 64, 64, rect()));
        // no push descriptors
        let mut s = Rec::new();
        s.push_desc = 0;
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 1), sub(1, 0, 1), 0, 0, 64, 64, rect()));
        // a view that cannot be made stops the draw at once
        let mut s = Rec::new();
        s.views = false;
        let mut pl = Pipelines::default();
        let si = image(1, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 1);
        let di = image(2, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 1, 1);
        assert!(!depth_draw(&mut s, CB, &mut pl, si, di, sub(0, 0, 2), sub(1, 0, 2), 0, 0, 64, 64, rect()));
        // the pipeline, then the barrier, then the first layer's two views, of which neither could be made
        assert_eq!(s.calls.len(), 6);
        assert_eq!(s.calls[4], "view 0 0");
        assert!(s.calls[5].starts_with("view "));
        unsafe {
            drop(Box::from_raw(si));
            drop(Box::from_raw(di));
        }
    }
}
