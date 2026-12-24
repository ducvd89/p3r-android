//! What the present's passes share (`vka_present.c`): the eleven device functions the rotated copy and
//! the FSR passes load, the one pipeline builder they all use, and the descriptor kit the four
//! near-identical `*_ready` blocks make.
//!
//! A pass is 0 new, 1 ready for a format, -1 failed for good. The kit is made once; the pipeline is made
//! again for a new swapchain format, after a queue idle, because no pass may be in flight.
//!
//! Every Vulkan, window and library call goes through [`Drv`], so a test can replace the driver;
//! [`live`] is the real one.

use crate::gfx::vk::*;
use crate::gfx::vka::Img;
use crate::vred;
use std::ffi::{c_int, c_void, CStr};
use std::ptr::{addr_of, null};

/// The device functions of `ROT_FNS`, looked up by name. The two the replay's table also carries are
/// taken from it when it has them: its wrappers compile with the host's FPCR on any thread, an inline
/// present's on the game's included.
pub const ROT_NAMES: [&str; 11] = [
    "vkCreateShaderModule",
    "vkDestroyShaderModule",
    "vkCreatePipelineLayout",
    "vkCreateGraphicsPipelines",
    "vkDestroyPipeline",
    "vkCmdBindPipeline",
    "vkCmdBindDescriptorSets",
    "vkCmdPushConstants",
    "vkCmdSetViewport",
    "vkCmdSetScissor",
    "vkCmdDraw",
];

/// `rk`: loaded once for the rotated copy and the FSR passes.
#[derive(Clone, Copy)]
pub struct Fns {
    pub shader_module: Option<PFN_vkCreateShaderModule>,
    pub pipelines: Option<PFN_vkCreateGraphicsPipelines>,
}

/// The passes' shared state: [`Fns`], loaded on the first `ready` and never looked for again.
pub struct Passes {
    fns: Option<Fns>,
    tried: bool,
}

impl Default for Passes {
    fn default() -> Self {
        Passes { fns: None, tried: false }
    }
}

impl Passes {
    /// `rk_load`: the eleven functions through the device's `vkGetDeviceProcAddr`. A missing one is a red
    /// line and the passes stay off for good.
    pub fn fns(&mut self, d: &mut dyn Drv) -> Option<&Fns> {
        if self.tried {
            return self.fns.as_ref();
        }
        self.tried = true;
        for name in ROT_NAMES {
            // SAFETY: the names hold no interior nul.
            let key = std::ffi::CString::new(name).unwrap();
            if d.device_proc_addr(&key).is_none() {
                vred!("present: no {}", name);
                return None;
            }
        }
        self.fns = Some(Fns { shader_module: d.table_shader_module(), pipelines: d.table_pipelines() });
        self.fns.as_ref()
    }
}

/// Where a pass's push constants live and how many of them there are.
#[derive(Clone, Copy)]
pub struct Push {
    pub stage: VkShaderStageFlagBits,
    pub size: u32,
}

/// The rotation's: six floats in the vertex stage.
pub const ROT_PUSH: Push = Push { stage: VK_SHADER_STAGE_VERTEX_BIT, size: 6 * 4 };
/// FSR's: sixteen words in the fragment stage.
pub const FSR_PUSH: Push = Push { stage: VK_SHADER_STAGE_FRAGMENT_BIT, size: 16 * 4 };
/// The CRT look's and SGSR 1's: twenty words in the fragment stage.
pub const LOOK_PUSH: Push = Push { stage: VK_SHADER_STAGE_FRAGMENT_BIT, size: 20 * 4 };

/// One filter pair of a sampler.
pub type Filter = (VkFilter, VkFilter);

/// The layout, the set layout, the pool, the sets and the samplers a pass makes once.
pub struct Kit {
    pub dsl: VkDescriptorSetLayout,
    pub lay: VkPipelineLayout,
    pub pool: VkDescriptorPool,
    pub sets: Vec<VkDescriptorSet>,
    pub samp: Vec<VkSampler>,
}

impl Kit {
    /// The four `*_ready` blocks: one combined-image-sampler binding in the fragment stage, a push
    /// constant range of `push`, `n_sets` sets and one sampler per entry of `filters`. The error is the
    /// C's `r`, for its red line.
    pub fn make(d: &mut dyn Drv, push: Push, n_sets: u32, filters: &[Filter]) -> Result<Kit, VkResult> {
        let b = VkDescriptorSetLayoutBinding {
            binding: 0,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            descriptorCount: 1,
            stageFlags: VK_SHADER_STAGE_FRAGMENT_BIT,
            pImmutableSamplers: null(),
        };
        let dl = VkDescriptorSetLayoutCreateInfo { bindingCount: 1, pBindings: &b, ..Default::default() };
        let mut dsl = VkDescriptorSetLayout::NULL;
        let mut r = d.create_descriptor_set_layout(&dl, &mut dsl);
        let pc = VkPushConstantRange { stageFlags: push.stage, offset: 0, size: push.size };
        let li = VkPipelineLayoutCreateInfo {
            setLayoutCount: 1,
            pSetLayouts: &dsl,
            pushConstantRangeCount: 1,
            pPushConstantRanges: &pc,
            ..Default::default()
        };
        let mut lay = VkPipelineLayout::NULL;
        if r == 0 {
            r = d.create_pipeline_layout(&li, &mut lay);
        }
        let ps = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, descriptorCount: n_sets };
        let pi = VkDescriptorPoolCreateInfo { maxSets: n_sets, poolSizeCount: 1, pPoolSizes: &ps, ..Default::default() };
        let mut pool = VkDescriptorPool::NULL;
        if r == 0 {
            r = d.create_descriptor_pool(&pi, &mut pool);
        }
        let dsls = vec![dsl; n_sets as usize];
        let ai = VkDescriptorSetAllocateInfo { descriptorPool: pool, descriptorSetCount: n_sets, pSetLayouts: dsls.as_ptr(), ..Default::default() };
        let mut sets = vec![VkDescriptorSet::NULL; n_sets as usize];
        if r == 0 {
            r = d.allocate_descriptor_sets(&ai, &mut sets);
        }
        let mut samp = Vec::with_capacity(filters.len());
        for f in filters {
            let si = VkSamplerCreateInfo {
                magFilter: f.0,
                minFilter: f.1,
                addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
                addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
                addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
                maxLod: 0.25,
                ..Default::default()
            };
            let mut s = VkSampler::NULL;
            if r == 0 {
                r = d.create_sampler(&si, &mut s);
            }
            samp.push(s);
        }
        if r != 0 {
            return Err(r);
        }
        Ok(Kit { dsl, lay, pool, sets, samp })
    }

    /// One descriptor write of a combined image sampler into `set`.
    pub fn write(&self, d: &mut dyn Drv, set: VkDescriptorSet, sampler: VkSampler, view: VkImageView, layout: VkImageLayout) {
        let ii = VkDescriptorImageInfo { sampler, imageView: view, imageLayout: layout };
        let w = VkWriteDescriptorSet {
            dstSet: set,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            pImageInfo: &ii,
            ..Default::default()
        };
        d.update_descriptor_sets(&[w]);
    }
}

/// `rot_pipeline` and `fsr_pipe_lay`: a covering-triangle pipeline with one vertex shader and one
/// fragment shader, drawing into a single colour attachment of `fmt` under `lay`. `blend` draws a
/// premultiplied source over the image (the overlay); false writes the picture as it is.
///
/// The shader modules are destroyed on every path, and the result is the C's: the vertex module first,
/// then the fragment one, then the pipeline.
pub fn pipeline(
    d: &mut dyn Drv,
    fns: &Fns,
    vert: &[u32],
    frag: &[u32],
    fmt: VkFormat,
    lay: VkPipelineLayout,
    blend: bool,
    out: &mut VkPipeline,
) -> VkResult {
    let mut sm = [VkShaderModule::NULL; 2];
    let mv = VkShaderModuleCreateInfo { codeSize: vert.len() * 4, pCode: vert.as_ptr(), ..Default::default() };
    let mf = VkShaderModuleCreateInfo { codeSize: frag.len() * 4, pCode: frag.as_ptr(), ..Default::default() };
    let mut r = match fns.shader_module {
        Some(f) => unsafe { f(d.dev(), &mv, null(), &mut sm[0]) },
        None => d.create_shader_module(&mv, &mut sm[0]),
    };
    if r == 0 {
        r = match fns.shader_module {
            Some(f) => unsafe { f(d.dev(), &mf, null(), &mut sm[1]) },
            None => d.create_shader_module(&mf, &mut sm[1]),
        };
    }
    let main = c"main".as_ptr();
    let st = [
        VkPipelineShaderStageCreateInfo { stage: VK_SHADER_STAGE_VERTEX_BIT, module: sm[0], pName: main, ..Default::default() },
        VkPipelineShaderStageCreateInfo { stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: sm[1], pName: main, ..Default::default() },
    ];
    let vi = VkPipelineVertexInputStateCreateInfo::default();
    let ia = VkPipelineInputAssemblyStateCreateInfo { topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, ..Default::default() };
    let vp = VkPipelineViewportStateCreateInfo { viewportCount: 1, scissorCount: 1, ..Default::default() };
    let rs = VkPipelineRasterizationStateCreateInfo {
        polygonMode: VK_POLYGON_MODE_FILL,
        cullMode: VK_CULL_MODE_NONE,
        lineWidth: 1.0,
        ..Default::default()
    };
    let ms = VkPipelineMultisampleStateCreateInfo { rasterizationSamples: VK_SAMPLE_COUNT_1_BIT, ..Default::default() };
    let cba = if blend {
        VkPipelineColorBlendAttachmentState {
            blendEnable: 1,
            srcColorBlendFactor: VK_BLEND_FACTOR_ONE,
            dstColorBlendFactor: VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            colorBlendOp: VK_BLEND_OP_ADD,
            srcAlphaBlendFactor: VK_BLEND_FACTOR_ONE,
            dstAlphaBlendFactor: VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            alphaBlendOp: VK_BLEND_OP_ADD,
            colorWriteMask: 0xf,
        }
    } else {
        VkPipelineColorBlendAttachmentState { colorWriteMask: 0xf, ..Default::default() }
    };
    let cb = VkPipelineColorBlendStateCreateInfo { attachmentCount: 1, pAttachments: &cba, ..Default::default() };
    let dyn_st = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR];
    let ds = VkPipelineDynamicStateCreateInfo { dynamicStateCount: 2, pDynamicStates: dyn_st.as_ptr(), ..Default::default() };
    let rci = VkPipelineRenderingCreateInfo { colorAttachmentCount: 1, pColorAttachmentFormats: &fmt, ..Default::default() };
    let gi = VkGraphicsPipelineCreateInfo {
        pNext: addr_of!(rci).cast(),
        stageCount: 2,
        pStages: st.as_ptr(),
        pVertexInputState: &vi,
        pInputAssemblyState: &ia,
        pViewportState: &vp,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pColorBlendState: &cb,
        pDynamicState: &ds,
        layout: lay,
        ..Default::default()
    };
    if r == 0 {
        r = match fns.pipelines {
            Some(f) => unsafe { f(d.dev(), VkPipelineCache::NULL, 1, &gi, null(), out) },
            None => d.create_graphics_pipelines(&gi, out),
        };
    }
    for s in sm {
        if !s.is_null() {
            d.destroy_shader_module(s);
        }
    }
    r
}

/// `fsr_pipe_lay`'s shape: the pipeline, or none, with the C's red line naming the pass.
pub fn pipeline_named(d: &mut dyn Drv, fns: &Fns, vert: &[u32], frag: &[u32], fmt: VkFormat, lay: VkPipelineLayout, what: &str) -> VkPipeline {
    let mut p = VkPipeline::NULL;
    let r = pipeline(d, fns, vert, frag, fmt, lay, false, &mut p);
    if r != 0 {
        vred!("{}: pipeline for format {}: {}", what, fmt, r);
        return VkPipeline::NULL;
    }
    p
}

/// What the passes read of the swapchain and of the window texture, from the present thread.
pub struct Ctx {
    /// The swapchain's preTransform.
    pub pre: VkSurfaceTransformFlagBitsKHR,
    /// The swapchain image's size.
    pub ext: VkExtent2D,
    /// `g_swap_fmt`.
    pub fmt: VkFormat,
    /// `g_pfmt`: the window texture's own format when the image's format list has it, else 0.
    pub pfmt: VkFormat,
    /// `g_sview`, one per swapchain image.
    pub views: Vec<VkImageView>,
    /// `g_simg`, one per swapchain image.
    pub imgs: Vec<VkImage>,
}

impl Ctx {
    /// `g_sview[idx]`.
    pub fn view(&self, idx: u32) -> VkImageView {
        self.views.get(idx as usize).copied().unwrap_or(VkImageView::NULL)
    }
    /// `g_simg[idx]`.
    pub fn img(&self, idx: u32) -> VkImage {
        self.imgs.get(idx as usize).copied().unwrap_or(VkImage::NULL)
    }
}

/// The Vulkan, device and library calls the present's passes make.
pub trait Drv {
    /// `V.dev`.
    fn dev(&self) -> VkDevice;
    /// `vk.vkGetDeviceProcAddr(V.dev, name)`.
    fn device_proc_addr(&mut self, name: &CStr) -> Option<PFN_vkVoidFunction>;
    /// The replay's table's `vkCreateShaderModule`, when it has one.
    fn table_shader_module(&self) -> Option<PFN_vkCreateShaderModule>;
    /// The replay's table's `vkCreateGraphicsPipelines`, when it has one.
    fn table_pipelines(&self) -> Option<PFN_vkCreateGraphicsPipelines>;
    /// `vkCreateShaderModule`.
    fn create_shader_module(&mut self, ci: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult;
    /// `vkDestroyShaderModule`.
    fn destroy_shader_module(&mut self, m: VkShaderModule);
    /// `vkCreatePipelineLayout`.
    fn create_pipeline_layout(&mut self, ci: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult;
    /// `vkCreateGraphicsPipelines`.
    fn create_graphics_pipelines(&mut self, ci: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult;
    /// `vkDestroyPipeline`.
    fn destroy_pipeline(&mut self, p: VkPipeline);
    /// `vkCreateDescriptorSetLayout`.
    fn create_descriptor_set_layout(&mut self, ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult;
    /// `vkCreateDescriptorPool`.
    fn create_descriptor_pool(&mut self, ci: &VkDescriptorPoolCreateInfo, out: &mut VkDescriptorPool) -> VkResult;
    /// `vkAllocateDescriptorSets`.
    fn allocate_descriptor_sets(&mut self, ai: &VkDescriptorSetAllocateInfo, sets: &mut [VkDescriptorSet]) -> VkResult;
    /// `vkCreateSampler`.
    fn create_sampler(&mut self, ci: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult;
    /// `vkUpdateDescriptorSets`, writes only.
    fn update_descriptor_sets(&mut self, writes: &[VkWriteDescriptorSet]);
    /// `vkCmdBindPipeline`, graphics.
    fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline);
    /// `vkCmdBindDescriptorSets`, graphics, from `first_set`.
    fn cmd_bind_descriptor_sets(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, first_set: u32, sets: &[VkDescriptorSet]);
    /// `vkCmdPushConstants`.
    fn cmd_push_constants(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, stage: VkShaderStageFlags, vals: &[u32]);
    /// `vkCmdSetViewport`, one.
    fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport);
    /// `vkCmdSetScissor`, one.
    fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, r: &VkRect2D);
    /// `vkCmdDraw`, three vertices one instance.
    fn cmd_draw(&mut self, cb: VkCommandBuffer);
    /// `vkCmdBeginRendering`.
    fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo);
    /// `vkCmdEndRendering`.
    fn cmd_end_rendering(&mut self, cb: VkCommandBuffer);
    /// `vkCmdCopyBufferToImage`.
    fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkImage, regions: &[VkBufferImageCopy]);
    /// `vkCreateImage`.
    fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult;
    /// `vkGetImageMemoryRequirements`.
    fn image_memory_requirements(&mut self, img: VkImage, out: &mut VkMemoryRequirements);
    /// `vkAllocateMemory`.
    fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult;
    /// `vkFreeMemory`.
    fn free_memory(&mut self, m: VkDeviceMemory);
    /// `vkBindImageMemory`.
    fn bind_image_memory(&mut self, img: VkImage, mem: VkDeviceMemory) -> VkResult;
    /// `vkCreateImageView`.
    fn create_image_view(&mut self, ci: &VkImageViewCreateInfo, out: &mut VkImageView) -> VkResult;
    /// `vkDestroyImageView`.
    fn destroy_image_view(&mut self, v: VkImageView);
    /// `vkDestroyImage`.
    fn destroy_image(&mut self, img: VkImage);
    /// `vkCreateBuffer`.
    fn create_buffer(&mut self, ci: &VkBufferCreateInfo, out: &mut VkBuffer) -> VkResult;
    /// `vkGetBufferMemoryRequirements`.
    fn buffer_memory_requirements(&mut self, b: VkBuffer, out: &mut VkMemoryRequirements);
    /// `vkBindBufferMemory`.
    fn bind_buffer_memory(&mut self, b: VkBuffer, mem: VkDeviceMemory) -> VkResult;
    /// `vkMapMemory` of the whole buffer.
    fn map_memory(&mut self, mem: VkDeviceMemory, out: &mut *mut c_void) -> VkResult;
    /// `vkDestroyBuffer`.
    fn destroy_buffer(&mut self, b: VkBuffer);
    /// `vka_mem_type`.
    fn mem_type(&self, bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32;
    /// `vka_queue_idle`.
    fn queue_idle(&mut self);
    /// `vka_img_barrier`.
    fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, from: VkImageLayout, to: VkImageLayout);
    /// `vka_barrier`: the replay's writes are ordered after the previous ones.
    fn barrier(&mut self, cb: VkCommandBuffer);
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // vka_tex.c: the window texture's view and the barrier that orders the replay's writes.
    fn vka_view(im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32, swz: *const VkComponentMapping) -> VkImageView;
    fn vka_barrier_at(cb: VkCommandBuffer, file: *const std::ffi::c_char, line: c_int);
    // vka_tex.c: the presented window's origin.
    fn vka_present_origin_ll() -> c_int;
}

/// `vka_view(im, fmt, 2D, COLOR, 0, 1, 0, 1, NULL)`: the whole texture as one 2D colour view, in the
/// window texture's own format when the image's list has it.
#[cfg(all(target_os = "android", not(test)))]
pub fn view(im: *mut Img, ctx: &Ctx) -> VkImageView {
    let fmt = if ctx.pfmt != 0 { ctx.pfmt } else { raw_unorm_twin(unsafe { (*im).f.vk }) };
    // SAFETY: the image is the present thread's reference, alive across the call.
    unsafe { vka_view(im, fmt, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, null()) }
}

/// Off Android and in a test there is no texture module to ask. A view is answered as if the texture
/// had one, so a test can run the copies.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn view(_im: *mut Img, _ctx: &Ctx) -> VkImageView {
    VkImageView(1)
}

/// `raw_unorm_twin`: the format an sRGB window texture is stored as.
pub fn raw_unorm_twin(f: VkFormat) -> VkFormat {
    match f {
        VK_FORMAT_R8G8B8A8_SRGB => VK_FORMAT_R8G8B8A8_UNORM,
        VK_FORMAT_B8G8R8A8_SRGB => VK_FORMAT_B8G8R8A8_UNORM,
        VK_FORMAT_A8B8G8R8_SRGB_PACK32 => VK_FORMAT_A8B8G8R8_UNORM_PACK32,
        _ => f,
    }
}

/// `vka_present_origin_ll() != 0`: the window's origin is lower left, the texture is stored bottom-up.
#[cfg(all(target_os = "android", not(test)))]
pub fn origin_ll() -> bool {
    // SAFETY: the mode is a plain flag the replay's thread writes before the present reads it.
    unsafe { vka_present_origin_ll() != 0 }
}

/// Off Android and in a test the window's origin is the default, upper left.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn origin_ll() -> bool {
    false
}

/// `vka_barrier(cb)`: the site names the step that ends there in the GPU profile's report.
#[cfg(all(target_os = "android", not(test)))]
pub fn barrier(cb: VkCommandBuffer) {
    // SAFETY: the command buffer is the present thread's, alive across the call.
    unsafe { vka_barrier_at(cb, c"pass.rs".as_ptr(), line!() as c_int) };
}

/// Off Android and in a test there is no replay to order.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn barrier(_cb: VkCommandBuffer) {}

/// The bars' clear colour: black, opaque.
pub const BARS: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    use super::*;
    use crate::gfx::vka;
    use std::ptr::null_mut;

    pub struct Android;

    // SAFETY throughout: the device is up before any thread that uses the passes runs, and every struct
    // outlives the call it is passed to.
    impl Drv for Android {
        fn dev(&self) -> VkDevice {
            unsafe { vka::v().dev }
        }
        fn device_proc_addr(&mut self, name: &CStr) -> Option<PFN_vkVoidFunction> {
            unsafe { vka::vkGetDeviceProcAddr(self.dev(), name.as_ptr()) }
        }
        fn table_shader_module(&self) -> Option<PFN_vkCreateShaderModule> {
            unsafe { (*addr_of!(vka::vk)).vkCreateShaderModule }
        }
        fn table_pipelines(&self) -> Option<PFN_vkCreateGraphicsPipelines> {
            unsafe { (*addr_of!(vka::vk)).vkCreateGraphicsPipelines }
        }
        fn create_shader_module(&mut self, ci: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            unsafe { vka::vkCreateShaderModule(self.dev(), ci, null(), out) }
        }
        fn destroy_shader_module(&mut self, m: VkShaderModule) {
            unsafe { vka::vkDestroyShaderModule(self.dev(), m, null()) }
        }
        fn create_pipeline_layout(&mut self, ci: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            unsafe { vka::vkCreatePipelineLayout(self.dev(), ci, null(), out) }
        }
        fn create_graphics_pipelines(&mut self, ci: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            unsafe { vka::vkCreateGraphicsPipelines(self.dev(), VkPipelineCache::NULL, 1, ci, null(), out) }
        }
        fn destroy_pipeline(&mut self, p: VkPipeline) {
            unsafe { vka::vkDestroyPipeline(self.dev(), p, null()) }
        }
        fn create_descriptor_set_layout(&mut self, ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            unsafe { vka::vkCreateDescriptorSetLayout(self.dev(), ci, null(), out) }
        }
        fn create_descriptor_pool(&mut self, ci: &VkDescriptorPoolCreateInfo, out: &mut VkDescriptorPool) -> VkResult {
            unsafe { vka::vkCreateDescriptorPool(self.dev(), ci, null(), out) }
        }
        fn allocate_descriptor_sets(&mut self, ai: &VkDescriptorSetAllocateInfo, sets: &mut [VkDescriptorSet]) -> VkResult {
            unsafe { vka::vkAllocateDescriptorSets(self.dev(), ai, sets.as_mut_ptr()) }
        }
        fn create_sampler(&mut self, ci: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            unsafe { vka::vkCreateSampler(self.dev(), ci, null(), out) }
        }
        fn update_descriptor_sets(&mut self, writes: &[VkWriteDescriptorSet]) {
            unsafe { vka::vkUpdateDescriptorSets(self.dev(), writes.len() as u32, writes.as_ptr(), 0, null_mut()) }
        }
        fn cmd_bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
            unsafe { vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_GRAPHICS, p) }
        }
        fn cmd_bind_descriptor_sets(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, first_set: u32, sets: &[VkDescriptorSet]) {
            unsafe { vka::vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_GRAPHICS, lay, first_set, sets.len() as u32, sets.as_ptr(), 0, null()) }
        }
        fn cmd_push_constants(&mut self, cb: VkCommandBuffer, lay: VkPipelineLayout, stage: VkShaderStageFlags, vals: &[u32]) {
            unsafe { vka::vkCmdPushConstants(cb, lay, stage, 0, (vals.len() * 4) as u32, vals.as_ptr().cast()) }
        }
        fn cmd_set_viewport(&mut self, cb: VkCommandBuffer, v: &VkViewport) {
            unsafe { vka::vkCmdSetViewport(cb, 0, 1, v) }
        }
        fn cmd_set_scissor(&mut self, cb: VkCommandBuffer, r: &VkRect2D) {
            unsafe { vka::vkCmdSetScissor(cb, 0, 1, r) }
        }
        fn cmd_draw(&mut self, cb: VkCommandBuffer) {
            unsafe { vka::vkCmdDraw(cb, 3, 1, 0, 0) }
        }
        fn cmd_begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
            unsafe { vka::vkCmdBeginRendering(cb, ri) }
        }
        fn cmd_end_rendering(&mut self, cb: VkCommandBuffer) {
            unsafe { vka::vkCmdEndRendering(cb) }
        }
        fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkImage, regions: &[VkBufferImageCopy]) {
            unsafe { vka::vkCmdCopyBufferToImage(cb, src, dst, VK_IMAGE_LAYOUT_GENERAL, regions.len() as u32, regions.as_ptr()) }
        }
        fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            unsafe { vka::vkCreateImage(self.dev(), ci, null(), out) }
        }
        fn image_memory_requirements(&mut self, img: VkImage, out: &mut VkMemoryRequirements) {
            unsafe { vka::vkGetImageMemoryRequirements(self.dev(), img, out) }
        }
        fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            unsafe { vka::vkAllocateMemory(self.dev(), ai, null(), out) }
        }
        fn free_memory(&mut self, m: VkDeviceMemory) {
            unsafe { vka::vkFreeMemory(self.dev(), m, null()) }
        }
        fn bind_image_memory(&mut self, img: VkImage, mem: VkDeviceMemory) -> VkResult {
            unsafe { vka::vkBindImageMemory(self.dev(), img, mem, 0) }
        }
        fn create_image_view(&mut self, ci: &VkImageViewCreateInfo, out: &mut VkImageView) -> VkResult {
            unsafe { vka::vkCreateImageView(self.dev(), ci, null(), out) }
        }
        fn destroy_image_view(&mut self, v: VkImageView) {
            unsafe { vka::vkDestroyImageView(self.dev(), v, null()) }
        }
        fn destroy_image(&mut self, img: VkImage) {
            unsafe { vka::vkDestroyImage(self.dev(), img, null()) }
        }
        fn create_buffer(&mut self, ci: &VkBufferCreateInfo, out: &mut VkBuffer) -> VkResult {
            unsafe { vka::vkCreateBuffer(self.dev(), ci, null(), out) }
        }
        fn buffer_memory_requirements(&mut self, b: VkBuffer, out: &mut VkMemoryRequirements) {
            unsafe { vka::vkGetBufferMemoryRequirements(self.dev(), b, out) }
        }
        fn bind_buffer_memory(&mut self, b: VkBuffer, mem: VkDeviceMemory) -> VkResult {
            unsafe { vka::vkBindBufferMemory(self.dev(), b, mem, 0) }
        }
        fn map_memory(&mut self, mem: VkDeviceMemory, out: &mut *mut c_void) -> VkResult {
            unsafe { vka::vkMapMemory(self.dev(), mem, 0, VK_WHOLE_SIZE, 0, out) }
        }
        fn destroy_buffer(&mut self, b: VkBuffer) {
            unsafe { vka::vkDestroyBuffer(self.dev(), b, null()) }
        }
        fn mem_type(&self, bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
            // SAFETY: the device's memory properties are filled before any call, and nothing writes them after.
            unsafe { vka::vka_mem_type(bits, want, avoid) }
        }
        fn queue_idle(&mut self) {
            unsafe { vka::vka_queue_idle() };
        }
        fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, from: VkImageLayout, to: VkImageLayout) {
            unsafe { vka::vka_img_barrier(cb, img, VK_IMAGE_ASPECT_COLOR_BIT, from, to) }
        }
        fn barrier(&mut self, cb: VkCommandBuffer) {
            super::barrier(cb);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::gfx::present::crt::Crt;
    use crate::gfx::present::fsr::Fsr;
    use crate::gfx::present::rot::Rot;
    use crate::gfx::present::sgsr::Sgsr;
    use std::sync::atomic::Ordering::Relaxed;

    /// A driver that answers as it is told and keeps what it was asked for. Every call goes through
    /// [`Fake::step`], so a test can make the n-th one fail.
    pub struct Fake {
        /// The call that fails: from 1, the n-th call of the run.
        pub fail_at: Option<usize>,
        /// How many calls have been made.
        pub n: usize,
        /// Every call, in order.
        pub log: Vec<String>,
        /// The `dstSet` of every descriptor write, in order.
        pub writes: Vec<u64>,
        /// The handles handed out and not destroyed yet.
        live: Vec<u64>,
        next: u64,
        pub idles: u32,
        pub draws: u32,
        pub copies: u32,
        /// What each `map_memory` handed out, by frame.
        maps: [*mut u8; 3],
    }

    impl Fake {
        pub fn new() -> Fake {
            Fake { fail_at: None, n: 0, log: Vec::new(), writes: Vec::new(), live: Vec::new(), next: 1, idles: 0, draws: 0, copies: 0, maps: [std::ptr::null_mut(); 3] }
        }

        /// Counts one call and answers it: `-1` when it is the one that fails.
        fn step(&mut self, name: &str) -> VkResult {
            self.n += 1;
            self.log.push(name.into());
            if self.fail_at == Some(self.n) {
                return -1;
            }
            0
        }

        /// A countable call that hands out a handle.
        fn make(&mut self, name: &str) -> u64 {
            if self.step(name) != 0 {
                return 0;
            }
            let h = self.next;
            self.next += 1;
            self.live.push(h);
            h
        }

        /// A countable call that takes a handle back. A second one for the same handle is a double
        /// destroy and is recorded as such.
        fn kill(&mut self, name: &str, h: u64) {
            self.log.push(name.into());
            match self.live.iter().position(|&x| x == h) {
                Some(i) => {
                    self.live.remove(i);
                }
                None => self.log.push(format!("double {}", name)),
            }
        }

        /// Nothing left of what was made.
        pub fn leaked(&self) -> Vec<u64> {
            self.live.clone()
        }

        /// What frame k's upload buffer is mapped to, as bytes.
        pub fn map_of(&self, k: usize) -> &'static mut [u8] {
            // SAFETY: map_memory allocated it and nothing frees it.
            unsafe { std::slice::from_raw_parts_mut(self.maps[k].cast(), 1 << 20) }
        }

        pub fn double_destroys(&self) -> usize {
            self.log.iter().filter(|s| s.starts_with("double ")).count()
        }
    }

    impl Drv for Fake {
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn device_proc_addr(&mut self, _name: &CStr) -> Option<PFN_vkVoidFunction> {
            if self.step("gpa") != 0 {
                None
            } else {
                Some(unsafe { std::mem::transmute::<unsafe extern "C" fn(), PFN_vkVoidFunction>(dummy) })
            }
        }
        fn table_shader_module(&self) -> Option<PFN_vkCreateShaderModule> {
            None
        }
        fn table_pipelines(&self) -> Option<PFN_vkCreateGraphicsPipelines> {
            None
        }
        fn create_shader_module(&mut self, _ci: &VkShaderModuleCreateInfo, out: &mut VkShaderModule) -> VkResult {
            let h = self.make("module");
            *out = VkShaderModule(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn destroy_shader_module(&mut self, m: VkShaderModule) {
            self.kill("module", m.0);
        }
        fn create_pipeline_layout(&mut self, _ci: &VkPipelineLayoutCreateInfo, out: &mut VkPipelineLayout) -> VkResult {
            let h = self.make("layout");
            *out = VkPipelineLayout(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn create_graphics_pipelines(&mut self, _ci: &VkGraphicsPipelineCreateInfo, out: &mut VkPipeline) -> VkResult {
            let h = self.make("pipeline");
            *out = VkPipeline(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn destroy_pipeline(&mut self, p: VkPipeline) {
            self.kill("pipeline", p.0);
        }
        fn create_descriptor_set_layout(&mut self, _ci: &VkDescriptorSetLayoutCreateInfo, out: &mut VkDescriptorSetLayout) -> VkResult {
            let h = self.make("dsl");
            *out = VkDescriptorSetLayout(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn create_descriptor_pool(&mut self, _ci: &VkDescriptorPoolCreateInfo, out: &mut VkDescriptorPool) -> VkResult {
            let h = self.make("pool");
            *out = VkDescriptorPool(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn allocate_descriptor_sets(&mut self, _ai: &VkDescriptorSetAllocateInfo, sets: &mut [VkDescriptorSet]) -> VkResult {
            if self.step("sets") != 0 {
                return -1;
            }
            for s in sets.iter_mut() {
                let h = self.next;
                self.next += 1;
                self.live.push(h);
                *s = VkDescriptorSet(h);
            }
            0
        }
        fn create_sampler(&mut self, _ci: &VkSamplerCreateInfo, out: &mut VkSampler) -> VkResult {
            let h = self.make("sampler");
            *out = VkSampler(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn update_descriptor_sets(&mut self, writes: &[VkWriteDescriptorSet]) {
            self.log.push("write".into());
            for w in writes {
                assert!(!w.dstSet.is_null(), "a write into no descriptor set: the driver crashes on it");
                self.writes.push(w.dstSet.0);
            }
        }
        fn cmd_bind_pipeline(&mut self, _cb: VkCommandBuffer, _p: VkPipeline) {
            self.log.push("bind".into());
        }
        fn cmd_bind_descriptor_sets(&mut self, _cb: VkCommandBuffer, _lay: VkPipelineLayout, _first: u32, sets: &[VkDescriptorSet]) {
            assert!(sets.iter().all(|s| !s.is_null()), "no descriptor set to bind");
            self.log.push("bindsets".into());
        }
        fn cmd_push_constants(&mut self, _cb: VkCommandBuffer, _lay: VkPipelineLayout, _stage: VkShaderStageFlags, _vals: &[u32]) {
            self.log.push("push".into());
        }
        fn cmd_set_viewport(&mut self, _cb: VkCommandBuffer, _v: &VkViewport) {
            self.log.push("viewport".into());
        }
        fn cmd_set_scissor(&mut self, _cb: VkCommandBuffer, _r: &VkRect2D) {
            self.log.push("scissor".into());
        }
        fn cmd_draw(&mut self, _cb: VkCommandBuffer) {
            self.draws += 1;
            self.log.push("draw".into());
        }
        fn cmd_begin_rendering(&mut self, _cb: VkCommandBuffer, _ri: &VkRenderingInfo) {
            self.log.push("begin".into());
        }
        fn cmd_end_rendering(&mut self, _cb: VkCommandBuffer) {
            self.log.push("end".into());
        }
        fn cmd_copy_buffer_to_image(&mut self, _cb: VkCommandBuffer, _src: VkBuffer, _dst: VkImage, _regions: &[VkBufferImageCopy]) {
            self.copies += 1;
            self.log.push("copy".into());
        }
        fn create_image(&mut self, _ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            let h = self.make("image");
            *out = VkImage(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn image_memory_requirements(&mut self, _img: VkImage, out: &mut VkMemoryRequirements) {
            self.log.push("imgmem".into());
            out.size = 4096;
            out.alignment = 16;
            out.memoryTypeBits = 1;
        }
        fn allocate_memory(&mut self, _ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            let h = self.make("mem");
            *out = VkDeviceMemory(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn free_memory(&mut self, m: VkDeviceMemory) {
            self.kill("mem", m.0);
        }
        fn bind_image_memory(&mut self, _img: VkImage, _mem: VkDeviceMemory) -> VkResult {
            self.step("bindimg")
        }
        fn create_image_view(&mut self, _ci: &VkImageViewCreateInfo, out: &mut VkImageView) -> VkResult {
            let h = self.make("view");
            *out = VkImageView(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn destroy_image_view(&mut self, v: VkImageView) {
            self.kill("view", v.0);
        }
        fn destroy_image(&mut self, img: VkImage) {
            self.kill("image", img.0);
        }
        fn create_buffer(&mut self, _ci: &VkBufferCreateInfo, out: &mut VkBuffer) -> VkResult {
            let h = self.make("buffer");
            *out = VkBuffer(h);
            if h == 0 {
                -1
            } else {
                0
            }
        }
        fn buffer_memory_requirements(&mut self, _b: VkBuffer, out: &mut VkMemoryRequirements) {
            self.log.push("bufmem".into());
            out.size = 4096;
            out.alignment = 16;
            out.memoryTypeBits = 2;
        }
        fn bind_buffer_memory(&mut self, _b: VkBuffer, _mem: VkDeviceMemory) -> VkResult {
            self.step("bindbuf")
        }
        fn map_memory(&mut self, _mem: VkDeviceMemory, out: &mut *mut c_void) -> VkResult {
            if self.step("map") != 0 {
                return -1;
            }
            // SAFETY: the test writes what it is given and never frees it; the layout fits every upload.
            let p = unsafe { std::alloc::alloc(std::alloc::Layout::from_size_align_unchecked(1 << 20, 16)) };
            *out = p.cast();
            // one per frame in flight, in the order the overlay makes them
            if let Some(slot) = self.maps.iter_mut().find(|m| m.is_null()) {
                *slot = p;
            }
            0
        }
        fn destroy_buffer(&mut self, b: VkBuffer) {
            self.kill("buffer", b.0);
        }
        fn mem_type(&self, _bits: u32, _want: VkMemoryPropertyFlags, _avoid: VkMemoryPropertyFlags) -> u32 {
            0
        }
        fn queue_idle(&mut self) {
            self.idles += 1;
            self.log.push("idle".into());
        }
        fn img_barrier(&mut self, _cb: VkCommandBuffer, _img: VkImage, _from: VkImageLayout, _to: VkImageLayout) {
            self.log.push("barrier".into());
        }
        fn barrier(&mut self, _cb: VkCommandBuffer) {
            self.log.push("fence".into());
        }
    }

    unsafe extern "C" fn dummy() {}

    /// A context of a 1920x1080 swapchain in R8G8B8A8_UNORM, with one image and one attachment view.
    pub fn ctx() -> Ctx {
        Ctx {
            pre: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
            ext: VkExtent2D { width: 1920, height: 1080 },
            fmt: VK_FORMAT_R8G8B8A8_UNORM,
            pfmt: 0,
            views: vec![VkImageView(11)],
            imgs: vec![VkImage(12)],
        }
    }

    /// How many calls a `ready` makes when nothing fails.
    fn count(mut f: impl FnMut(&mut Fake, &mut Passes) -> bool) -> usize {
        let mut d = Fake::new();
        let mut p = Passes::default();
        assert!(f(&mut d, &mut p), "the run itself failed");
        d.n
    }

    /// Every `ready` fails at the n-th call for every n, and nothing is destroyed twice.
    #[test]
    fn every_ready_fails_at_every_call() {
        // the rotation: two samplers, so one more call than the others
        let total = count(|d, p| Rot::default().ready(d, p, VK_FORMAT_R8G8B8A8_UNORM));
        for n in 1..=total {
            let mut d = Fake::new();
            d.fail_at = Some(n);
            let mut p = Passes::default();
            let mut r = Rot::default();
            assert!(!r.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM), "rot at {}", n);
            assert_eq!(crate::gfx::present::rot::state_of(&r), -1, "rot at {}", n);
            assert_eq!(d.double_destroys(), 0, "rot at {}: a second destroy", n);
            // a second call does nothing at all: the state is -1 for good
            let before = d.log.len();
            assert!(!r.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM));
            assert_eq!(d.log.len(), before);
        }
        // FSR: two sets a frame, an EASU pipeline of its own and then RCAS and EASU-into-the-swapchain.
        // The last three calls are that EASU-into-the-swapchain pipeline, whose failure the C leaves to
        // RCAS: it stays null and the pass goes through RCAS as before.
        let total = count(|d, p| Fsr::default().ready(d, p, VK_FORMAT_R8G8B8A8_UNORM));
        for n in 1..=total - 3 {
            let mut d = Fake::new();
            d.fail_at = Some(n);
            let mut p = Passes::default();
            let mut f = Fsr::default();
            assert!(!f.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM), "fsr at {}", n);
            assert_eq!(crate::gfx::present::fsr::state_of(&f), -1, "fsr at {}", n);
            assert_eq!(d.double_destroys(), 0, "fsr at {}: a second destroy", n);
        }
        for n in total - 2..=total {
            let mut d = Fake::new();
            d.fail_at = Some(n);
            let mut p = Passes::default();
            let mut f = Fsr::default();
            assert!(f.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM), "fsr at {}", n);
            assert_eq!(crate::gfx::present::fsr::state_of(&f), 1, "fsr at {}", n);
            assert_eq!(d.double_destroys(), 0, "fsr at {}: a second destroy", n);
        }
        let total = count(|d, p| Crt::default().ready(d, p, VK_FORMAT_R8G8B8A8_UNORM));
        for n in 1..=total {
            let mut d = Fake::new();
            d.fail_at = Some(n);
            let mut p = Passes::default();
            let mut c = Crt::default();
            assert!(!c.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM), "crt at {}", n);
            assert_eq!(crate::gfx::present::crt::state_of(&c), -1, "crt at {}", n);
            assert_eq!(d.double_destroys(), 0, "crt at {}: a second destroy", n);
        }
        let total = count(|d, p| Sgsr::default().ready(d, p, VK_FORMAT_R8G8B8A8_UNORM));
        for n in 1..=total {
            let mut d = Fake::new();
            d.fail_at = Some(n);
            let mut p = Passes::default();
            let mut s = Sgsr::default();
            assert!(!s.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM), "sgsr at {}", n);
            assert_eq!(crate::gfx::present::sgsr::state_of(&s), -1, "sgsr at {}", n);
            assert_eq!(d.double_destroys(), 0, "sgsr at {}: a second destroy", n);
        }
        // SGSR's failure is the one FSR's fallback reads; a missing device function is not one
        assert!(crate::gfx::present::fsr::SGSR_FAILED.load(Relaxed));
    }

    /// A window texture of 1920x1080 to hand to the copies. Its fields are read for the view's format
    /// and its size.
    fn img() -> *mut Img {
        let mut im: Img = unsafe { std::mem::zeroed() };
        im.w = 1920;
        im.h = 1080;
        im.f.vk = VK_FORMAT_R8G8B8A8_UNORM;
        Box::into_raw(Box::new(im))
    }

    /// Each copy writes its descriptor into the frame's own set and records one pass: the barrier for
    /// the replay's writes, the write, then the pass's own barrier, begin, bind, push, viewport,
    /// scissor, draw, end and barrier.
    #[test]
    fn the_copies_write_the_frame_s_own_set() {
        let im = img();
        let c = ctx();
        // the rotation: one set per frame, and the caller makes the barrier
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut r = Rot::default();
        assert!(r.ready(&mut d, &mut p, c.fmt));
        d.log.clear();
        d.writes.clear();
        r.copy(&mut d, &mut p, VkCommandBuffer(1), 2, 0, im, true, 0, 0, 1920, 1080, 0, 0, 1920, 1080, true, &c);
        assert_eq!(d.writes, [6], "frame 2's set: the kit's sets are 4, 5, 6");
        assert_eq!(
            d.log,
            ["barrier", "begin", "write", "bind", "bindsets", "push", "viewport", "scissor", "draw", "end", "barrier"],
            "{:?}",
            d.log
        );
        // FSR: two sets a frame, so frame k's are 2k and 2k + 1, and the barrier is made here
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut f = Fsr::default();
        assert!(f.ready(&mut d, &mut p, c.fmt));
        assert!(f.mid(&mut d, 1, 1920, 1080));
        d.log.clear();
        d.writes.clear();
        assert!(f.copy(&mut d, VkCommandBuffer(1), 1, 0, im, 0, 0, 1920, 1080, 0, 0, 1920, 1080, &c));
        assert_eq!(d.writes, [6, 7], "frame 1's two sets: the kit's are 4..9, two a frame");
        assert_eq!(d.log[0], "fence", "the barrier for the replay's writes comes first");
        assert_eq!(d.log[1], "write");
        // EASU into the intermediate image, then RCAS into the swapchain image
        assert_eq!(d.draws, 2);
        // the CRT look and SGSR 1: one set per frame, and the barrier is made here
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut ct = Crt::default();
        assert!(ct.ready(&mut d, &mut p, c.fmt));
        d.log.clear();
        d.writes.clear();
        assert!(ct.copy(&mut d, VkCommandBuffer(1), 0, 0, im, 0, 0, 1920, 1080, 0, 0, 1920, 1080, &c));
        assert_eq!(d.writes, [4], "frame 0's set");
        assert_eq!(d.log[0], "fence");
        assert_eq!(d.draws, 1);
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut s = Sgsr::default();
        assert!(s.ready(&mut d, &mut p, c.fmt));
        d.log.clear();
        d.writes.clear();
        assert!(s.copy(&mut d, VkCommandBuffer(1), 1, 0, im, 0, 0, 1920, 1080, 0, 0, 1920, 1080, &c));
        assert_eq!(d.writes, [5], "frame 1's set");
        assert_eq!(d.log[0], "fence");
        assert_eq!(d.draws, 1);
        // a texture with no view to sample records nothing and answers false
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut r = Rot::default();
        assert!(r.ready(&mut d, &mut p, c.fmt));
        d.log.clear();
        // ok = false: the image is still cleared and left ready to present
        r.copy(&mut d, &mut p, VkCommandBuffer(1), 0, 0, im, false, 0, 0, 1920, 1080, 0, 0, 1920, 1080, true, &c);
        assert_eq!(d.log, ["barrier", "begin", "end", "barrier"], "{:?}", d.log);
        assert_eq!(d.draws, 0);
        drop(Box::new(unsafe { *Box::from_raw(im) }));
    }

    /// The eleven functions are looked for once, and a missing one is a red line and never tried again.
    #[test]
    fn fns_are_loaded_once() {
        let mut d = Fake::new();
        let mut p = Passes::default();
        assert!(p.fns(&mut d).is_some());
        let first = d.log.len();
        assert!(p.fns(&mut d).is_some());
        assert_eq!(d.log.len(), first, "looked for again");
        // a missing one: nothing is loaded and it is not looked for again
        let mut d = Fake::new();
        d.fail_at = Some(3);
        let mut p = Passes::default();
        assert!(p.fns(&mut d).is_none());
        let before = d.log.len();
        assert!(p.fns(&mut d).is_none());
        assert_eq!(d.log.len(), before);
    }
}