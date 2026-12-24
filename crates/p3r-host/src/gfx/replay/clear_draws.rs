//! The two cleared-by-drawing pipelines (`vka_exec.c`'s `smc_*` and `cmc_*`).
//!
//! A stencil clear with a write mask, and a colour clear whose channel mask does not cover every channel
//! of the format, are draws: Vulkan's clears write every bit and every channel. Both are a full-viewport
//! triangle of the present's rotation vertex shader with no fragment shader (`smc`) or one that writes the
//! clear value from push constants (`cmc`), over the clear's rectangle, one layer at a time because the
//! vertex shader writes no layer.
//!
//! A pipeline is kept per format and sample count (`smc`, eight) or per format, sample count, mask and
//! numeric class (`cmc`, sixteen). When the cache is full, or the layouts and shaders could not be made,
//! the clear is left out and said once.
//!
//! [`Clears::dyn_invalidate`] runs at the end only when every layer was drawn: an early `return` out of
//! the layer loop leaves it out, as in the C.

use super::clears::{level_size, Clears};
use super::spv::{MCLR_FLOAT_FRAG, MCLR_SINT_FRAG, MCLR_UINT_FRAG};
use crate::gfx::present::rot_spv::ROT_VERT;
use crate::gfx::vka::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// The push constant size of the rotation vertex shader: m and t.
const ROT_PC: u32 = 6 * std::mem::size_of::<f32>() as u32;
/// The channel-masked clear's push constants: the vertex shader's m and t, then the clear value.
const MCLR_PC: u32 = 12 * std::mem::size_of::<f32>() as u32;
/// The byte offset of the clear value inside them.
const MCLR_VALUE_OFF: usize = 8 * std::mem::size_of::<f32>();

/// One masked stencil clear pipeline: a depth-stencil format and a sample count.
#[derive(Clone, Copy, Default)]
struct Smc {
    f: VkFormat,
    samples: u32,
    p: VkPipeline,
}

/// One channel-masked colour clear pipeline: a format, a sample count, a mask and a numeric class.
#[derive(Clone, Copy, Default)]
struct Cmc {
    f: VkFormat,
    samples: u32,
    mask: u32,
    kind: u8,
    p: VkPipeline,
}

/// The pipelines the two cleared-by-drawing clears keep, and their layout and shader modules.
#[derive(Default)]
pub struct Pipelines {
    smc: [Smc; 8],
    nsmc: usize,
    smc_lay: VkPipelineLayout,
    smc_vs: VkShaderModule,
    cmc: [Cmc; 16],
    ncmc: usize,
    cmc_lay: VkPipelineLayout,
    cmc_vs: VkShaderModule,
    cmc_fs: [VkShaderModule; 3],
}

impl Pipelines {
    fn smc_find(&self, f: VkFormat, samples: u32) -> Option<VkPipeline> {
        self.smc[..self.nsmc].iter().find(|e| e.f == f && e.samples == samples).map(|e| e.p)
    }
    fn cmc_find(&self, f: VkFormat, samples: u32, mask: u32, kind: u8) -> Option<VkPipeline> {
        self.cmc[..self.ncmc]
            .iter()
            .find(|e| e.f == f && e.samples == samples && e.mask == mask && e.kind == kind)
            .map(|e| e.p)
    }
}

/// The masked stencil clear's pipeline: the stencil test always passes, REPLACE with the reference = the
/// clear value, and the clear's write mask as the dynamic write mask. Depth untouched.
fn smc_pipeline(s: &mut dyn Clears, pl: &mut Pipelines, im: *mut Img) -> VkPipeline {
    // SAFETY: the caller holds the image.
    let (vk_format, samples, aspect) = unsafe { ((*im).f.vk, (*im).samples, (*im).aspect) };
    if let Some(p) = pl.smc_find(vk_format, samples) {
        return p;
    }
    if pl.nsmc == pl.smc.len() {
        return VkPipeline::NULL;
    }
    if pl.smc_lay.is_null() {
        let pc = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_VERTEX_BIT, offset: 0, size: ROT_PC };
        let li = VkPipelineLayoutCreateInfo { pushConstantRangeCount: 1, pPushConstantRanges: &pc, ..Default::default() };
        let mv = VkShaderModuleCreateInfo { codeSize: ROT_VERT.len() * 4, pCode: ROT_VERT.as_ptr(), ..Default::default() };
        let mut r = s.create_pipeline_layout(&li, &mut pl.smc_lay);
        if r == VK_SUCCESS {
            r = s.create_shader_module(&mv, &mut pl.smc_vs);
        }
        if r != VK_SUCCESS {
            crate::vred!("masked stencil clear: layout / shader {}", r);
            return VkPipeline::NULL;
        }
    }
    let st = VkPipelineShaderStageCreateInfo { stage: VK_SHADER_STAGE_VERTEX_BIT, module: pl.smc_vs, pName: c"main".as_ptr(), ..Default::default() };
    let vi = VkPipelineVertexInputStateCreateInfo::default();
    let ia = VkPipelineInputAssemblyStateCreateInfo { topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, ..Default::default() };
    let vp = VkPipelineViewportStateCreateInfo { viewportCount: 1, scissorCount: 1, ..Default::default() };
    let rs = VkPipelineRasterizationStateCreateInfo {
        polygonMode: VK_POLYGON_MODE_FILL,
        cullMode: VK_CULL_MODE_NONE,
        lineWidth: 1.0,
        ..Default::default()
    };
    let ms = VkPipelineMultisampleStateCreateInfo { rasterizationSamples: samples, ..Default::default() };
    let so = VkStencilOpState {
        failOp: VK_STENCIL_OP_REPLACE,
        passOp: VK_STENCIL_OP_REPLACE,
        depthFailOp: VK_STENCIL_OP_REPLACE,
        compareOp: VK_COMPARE_OP_ALWAYS,
        compareMask: 0xff,
        writeMask: 0,
        reference: 0,
    };
    let dss = VkPipelineDepthStencilStateCreateInfo { stencilTestEnable: VK_TRUE, front: so, back: so, ..Default::default() };
    let cb = VkPipelineColorBlendStateCreateInfo::default();
    let dyn_st = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR, VK_DYNAMIC_STATE_STENCIL_WRITE_MASK, VK_DYNAMIC_STATE_STENCIL_REFERENCE];
    let ds = VkPipelineDynamicStateCreateInfo { dynamicStateCount: 4, pDynamicStates: dyn_st.as_ptr(), ..Default::default() };
    let rci = VkPipelineRenderingCreateInfo {
        depthAttachmentFormat: if aspect & VK_IMAGE_ASPECT_DEPTH_BIT != 0 { vk_format } else { VK_FORMAT_UNDEFINED },
        stencilAttachmentFormat: vk_format,
        ..Default::default()
    };
    let gi = VkGraphicsPipelineCreateInfo {
        pNext: (&rci as *const VkPipelineRenderingCreateInfo).cast(),
        stageCount: 1,
        pStages: &st,
        pVertexInputState: &vi,
        pInputAssemblyState: &ia,
        pViewportState: &vp,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pDepthStencilState: &dss,
        pColorBlendState: &cb,
        pDynamicState: &ds,
        layout: pl.smc_lay,
        ..Default::default()
    };
    let mut p = VkPipeline::NULL;
    let r = s.create_graphics_pipelines(&gi, &mut p);
    if r != VK_SUCCESS {
        crate::vred_once!("masked stencil clear pipeline (format {}): {}", vk_format, r);
        return VkPipeline::NULL;
    }
    pl.smc[pl.nsmc] = Smc { f: vk_format, samples, p };
    pl.nsmc += 1;
    p
}

/// A stencil clear with a write mask: one full-viewport triangle per layer, the clear's write mask as the
/// dynamic write mask and the reference as the clear value.
pub fn stencil_masked(s: &mut dyn Clears, cb: VkCommandBuffer, pl: &mut Pipelines, im: *mut Img, lv: u32, l0: u32, nl: u32, rc: VkRect2D, mask: u32, value: u32) {
    let p = smc_pipeline(s, pl, im);
    // SAFETY: the caller holds the image.
    if p.is_null() || unsafe { (*im).usage } & VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT == 0 {
        crate::vred_once!("stencil clear with write mask {:#x}: no pipeline, stencil left", mask);
        return;
    }
    let (w, h) = level_size(unsafe { &*im }, lv);
    let end = l0.wrapping_add(nl);
    let mut l = l0;
    while l < end {
        let view = match s.view(im, unsafe { (*im).f.vk }, VK_IMAGE_VIEW_TYPE_2D, unsafe { (*im).aspect }, lv, 1, l, 1) {
            Some(v) => v,
            None => return,
        };
        let a = VkRenderingAttachmentInfo {
            imageView: view,
            imageLayout: VK_IMAGE_LAYOUT_GENERAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            ..Default::default()
        };
        let ri = VkRenderingInfo {
            renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: w, height: h } },
            layerCount: 1,
            pDepthAttachment: if unsafe { (*im).aspect } & VK_IMAGE_ASPECT_DEPTH_BIT != 0 { &a } else { std::ptr::null() },
            pStencilAttachment: &a,
            ..Default::default()
        };
        s.cmd_begin_rendering(cb, &ri);
        let pc = [0.0f32; 6];
        let v = VkViewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32, minDepth: 0.0, maxDepth: 1.0 };
        s.cmd_bind_pipeline(cb, p);
        s.cmd_push_constants(cb, pl.smc_lay, VK_SHADER_STAGE_VERTEX_BIT, pc.as_ptr().cast(), std::mem::size_of_val(&pc) as u32);
        s.cmd_set_viewport(cb, &v);
        s.cmd_set_scissor(cb, &rc);
        s.cmd_set_stencil_write_mask(cb, mask);
        s.cmd_set_stencil_reference(cb, value);
        s.cmd_draw(cb);
        s.cmd_end_rendering(cb);
        l = l.wrapping_add(1);
    }
    // Its pipeline's static state replaced the draws' dynamic state.
    s.dyn_invalidate();
}

/// The channel-masked colour clear's pipeline: one per format, sample count, mask and numeric class.
fn cmc_pipeline(s: &mut dyn Clears, pl: &mut Pipelines, im: *mut Img, fmt: VkFormat, kind: u8, mask: u32) -> VkPipeline {
    let samples = unsafe { (*im).samples };
    if let Some(p) = pl.cmc_find(fmt, samples, mask, kind) {
        return p;
    }
    if pl.ncmc == pl.cmc.len() || kind > 2 {
        return VkPipeline::NULL;
    }
    if pl.cmc_lay.is_null() {
        let pc = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT, offset: 0, size: MCLR_PC };
        let li = VkPipelineLayoutCreateInfo { pushConstantRangeCount: 1, pPushConstantRanges: &pc, ..Default::default() };
        let mv = VkShaderModuleCreateInfo { codeSize: ROT_VERT.len() * 4, pCode: ROT_VERT.as_ptr(), ..Default::default() };
        let mf = [
            VkShaderModuleCreateInfo { codeSize: MCLR_FLOAT_FRAG.len() * 4, pCode: MCLR_FLOAT_FRAG.as_ptr(), ..Default::default() },
            VkShaderModuleCreateInfo { codeSize: MCLR_UINT_FRAG.len() * 4, pCode: MCLR_UINT_FRAG.as_ptr(), ..Default::default() },
            VkShaderModuleCreateInfo { codeSize: MCLR_SINT_FRAG.len() * 4, pCode: MCLR_SINT_FRAG.as_ptr(), ..Default::default() },
        ];
        let mut r = s.create_pipeline_layout(&li, &mut pl.cmc_lay);
        if r == VK_SUCCESS {
            r = s.create_shader_module(&mv, &mut pl.cmc_vs);
        }
        for i in 0..3 {
            if r != VK_SUCCESS {
                break;
            }
            r = s.create_shader_module(&mf[i], &mut pl.cmc_fs[i]);
        }
        if r != VK_SUCCESS {
            crate::vred!("masked colour clear: layout / shaders {}", r);
            // The cache is closed for good: the layouts and shaders are not made again.
            pl.ncmc = pl.cmc.len();
            return VkPipeline::NULL;
        }
    }
    let st = [
        VkPipelineShaderStageCreateInfo { stage: VK_SHADER_STAGE_VERTEX_BIT, module: pl.cmc_vs, pName: c"main".as_ptr(), ..Default::default() },
        VkPipelineShaderStageCreateInfo {
            stage: VK_SHADER_STAGE_FRAGMENT_BIT,
            module: pl.cmc_fs[kind as usize],
            pName: c"main".as_ptr(),
            ..Default::default()
        },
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
    let ms = VkPipelineMultisampleStateCreateInfo { rasterizationSamples: samples, ..Default::default() };
    let dss = VkPipelineDepthStencilStateCreateInfo::default();
    let ba = VkPipelineColorBlendAttachmentState { colorWriteMask: mask, ..Default::default() };
    let cb = VkPipelineColorBlendStateCreateInfo { attachmentCount: 1, pAttachments: &ba, ..Default::default() };
    let dyn_st = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR];
    let ds = VkPipelineDynamicStateCreateInfo { dynamicStateCount: 2, pDynamicStates: dyn_st.as_ptr(), ..Default::default() };
    let rci = VkPipelineRenderingCreateInfo { colorAttachmentCount: 1, pColorAttachmentFormats: &fmt, ..Default::default() };
    let gi = VkGraphicsPipelineCreateInfo {
        pNext: (&rci as *const VkPipelineRenderingCreateInfo).cast(),
        stageCount: 2,
        pStages: st.as_ptr(),
        pVertexInputState: &vi,
        pInputAssemblyState: &ia,
        pViewportState: &vp,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pDepthStencilState: &dss,
        pColorBlendState: &cb,
        pDynamicState: &ds,
        layout: pl.cmc_lay,
        ..Default::default()
    };
    let mut p = VkPipeline::NULL;
    let r = s.create_graphics_pipelines(&gi, &mut p);
    if r != VK_SUCCESS {
        crate::vred_once!("masked colour clear pipeline (format {} mask {:#x}): {}", fmt, mask, r);
        return VkPipeline::NULL;
    }
    pl.cmc[pl.ncmc] = Cmc { f: fmt, samples, mask, kind, p };
    pl.ncmc += 1;
    p
}

/// A colour clear with a channel mask: one full-viewport triangle per layer whose fragment shader writes
/// the clear value, the colour write mask = the clear's mask, no blending, over the clear's rectangle.
/// `fmt` is the view format the value was made for. `false` = not done (logged once).
pub fn color_masked(
    s: &mut dyn Clears,
    cb: VkCommandBuffer,
    pl: &mut Pipelines,
    im: *mut Img,
    fmt: VkFormat,
    kind: u8,
    lv: u32,
    l0: u32,
    nl: u32,
    rc: VkRect2D,
    mask: u32,
    val: &VkClearColorValue,
) -> bool {
    let mask = mask & 0xf;
    if mask == 0 {
        return true;
    }
    let p = if unsafe { (*im).usage } & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT != 0 {
        cmc_pipeline(s, pl, im, fmt, kind, mask)
    } else {
        VkPipeline::NULL
    };
    if p.is_null() {
        crate::vred_once!(
            "colour clear with channel mask {:#x} (serial {} format {}): no pipeline or not an attachment: skipped",
            mask,
            unsafe { (*im).serial },
            fmt
        );
        return false;
    }
    let (w, h) = level_size(unsafe { &*im }, lv);
    let mut pc = [0.0f32; 12];
    // SAFETY: the clear value is 16 bytes and pc has room for it at the fragment shader's offset.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (val as *const VkClearColorValue).cast::<u8>(),
            pc.as_mut_ptr().cast::<u8>().add(MCLR_VALUE_OFF),
            16,
        )
    };
    let v = VkViewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32, minDepth: 0.0, maxDepth: 1.0 };
    let end = l0.wrapping_add(nl);
    let mut l = l0;
    while l < end {
        let view = match s.view(im, fmt, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, lv, 1, l, 1) {
            Some(v) => v,
            None => return false,
        };
        let a = VkRenderingAttachmentInfo {
            imageView: view,
            imageLayout: VK_IMAGE_LAYOUT_GENERAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            ..Default::default()
        };
        let ri = VkRenderingInfo {
            renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: w, height: h } },
            layerCount: 1,
            colorAttachmentCount: 1,
            pColorAttachments: &a,
            ..Default::default()
        };
        s.cmd_begin_rendering(cb, &ri);
        s.cmd_bind_pipeline(cb, p);
        s.cmd_push_constants(
            cb,
            pl.cmc_lay,
            VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT,
            pc.as_ptr().cast(),
            std::mem::size_of_val(&pc) as u32,
        );
        s.cmd_set_viewport(cb, &v);
        s.cmd_set_scissor(cb, &rc);
        s.cmd_draw(cb);
        s.cmd_end_rendering(cb);
        l = l.wrapping_add(1);
    }
    // Its pipeline replaced the draws' state.
    s.dyn_invalidate();
    static N: AtomicI32 = AtomicI32::new(0);
    if N.swap(1, Relaxed) == 0 {
        crate::vlog!(
            "colour clear with channel mask {:#x} drawn: serial {} {}x{} format {}, rect {},{} {}x{}",
            mask,
            unsafe { (*im).serial },
            w,
            h,
            fmt,
            rc.offset.x,
            rc.offset.y,
            rc.extent.width,
            rc.extent.height
        );
    }
    true
}
