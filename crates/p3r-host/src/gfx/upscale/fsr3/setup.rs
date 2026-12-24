//! The images and pipelines of FSR 3.1 (`vka_fsr3.c`'s `f3_tex` to `res_make`, `f3_missing`,
//! `f3_teardown`, `f3_ready` and `pass`).
//!
//! Nothing here records a frame: [`Setup::pass`] records one pass and [`clear`] one image. The state
//! that owns the setup is the caller's; [`State`] remembers the one attempt.

use super::consts::{LUT_BYTES, LUT_OFF, SLOT};
use super::{stored_levels, Kind, Pass, MAX_BINDINGS};
use crate::gfx::vk::*;
use crate::gfx::vka;
use crate::{vlog, vred};
use std::ffi::c_void;
use std::ptr::{addr_of, null, null_mut};

// The shader wrapper of the GSR 2 / FSR 1 stand-in (upscale/live.rs).
use crate::spv;

spv!(F3_PREP, "spv/prepare_inputs.spv");
spv!(F3_LUMA_NOWAVE, "spv/luma_pyramid_nowave.spv");
spv!(F3_LUMA_QUAD, "spv/luma_pyramid.spv");
spv!(F3_SCP_NOWAVE, "spv/shading_change_pyramid_nowave.spv");
spv!(F3_SCP_QUAD, "spv/shading_change_pyramid.spv");
spv!(F3_SC, "spv/shading_change.spv");
spv!(F3_REACT, "spv/prepare_reactivity.spv");
spv!(F3_INSTAB, "spv/luma_instability.spv");
spv!(F3_ACC, "spv/accumulate.spv");
spv!(F3_ACC_SHARP, "spv/accumulate_sharpen.spv");
spv!(F3_RCAS, "spv/rcas.spv");

/// The two samplers pushed after a pass's bindings.
const SAMPLERS: usize = 2;
/// The bindings the two samplers sit at.
const SAMPLER_BASE: u32 = 1000;

/// Where each internal image sits in [`Set`]'s array. The C walks the set as one array of textures, in
/// this order, so the order is part of the layout.
pub const ACC: usize = 0;
pub const LUMA: usize = 2;
pub const LUMA_HIST: usize = 4;
pub const UP: usize = 6;
pub const FARTHEST: usize = 8;
pub const SHADING: usize = 9;
pub const LOCKS: usize = 10;
pub const SPD: usize = 11;
pub const FARTHEST_MIP1: usize = 12;
pub const DMV: usize = 13;
pub const DDEPTH: usize = 14;
pub const PREV_DEPTH: usize = 15;
pub const DREACT: usize = 16;
pub const INFO: usize = 17;
pub const SPD_ATOMIC: usize = 18;
pub const LUT: usize = 19;
pub const DEF_REACT: usize = 20;
pub const OUT: usize = 21;
pub const NTEX: usize = 22;

/// The most level views one image keeps.
const MAX_LEVEL_VIEWS: usize = 16;

/// One internal image and its level views (`f3_tex`).
#[derive(Clone, Copy)]
pub struct Tex {
    pub img: VkImage,
    pub mem: VkDeviceMemory,
    pub view: VkImageView,
    /// One view per level, made only when there is more than one level.
    pub lv: [VkImageView; MAX_LEVEL_VIEWS],
    pub levels: u32,
}

impl Tex {
    const EMPTY: Tex = Tex { img: VkImage::NULL, mem: VkDeviceMemory::NULL, view: VkImageView::NULL, lv: [VkImageView::NULL; MAX_LEVEL_VIEWS], levels: 0 };
}

/// The internal images of one size pair (`f3_res`), in the order [`Set::texs`] yields them.
pub struct Set {
    pub t: [Tex; NTEX],
    /// The motion image the TAA entry's motion pass writes, made only when it asked for one. Outside the
    /// array so the array's order, which the C walks, does not change.
    pub mv: Tex,
    pub rw: u32,
    pub rh: u32,
    pub uw: u32,
    pub uh: u32,
    pub out_fmt: VkFormat,
}

impl Set {
    /// The images in the order the C walks them: acc 0 1, luma 0 1, luma_hist 0 1, up 0 1, farthest,
    /// shading, locks, spd, farthest_mip1, dmv, ddepth, prev_depth, dreact, info, spd_atomic, lut,
    /// def_react, out.
    pub fn texs(&self) -> &[Tex; NTEX] {
        &self.t
    }

    /// The set for a render size and an upscale size. `need_out` makes the output image as well,
    /// `need_mv` the motion image the TAA entry's motion pass writes.
    ///
    /// # Safety
    /// The replay's thread; the device is up.
    pub unsafe fn make(rw: u32, rh: u32, uw: u32, uh: u32, out_fmt: VkFormat, need_out: bool, need_mv: bool) -> Option<Box<Set>> {
        let mut s = Box::new(Set {
            t: [Tex::EMPTY; NTEX],
            mv: Tex::EMPTY,
            rw,
            rh,
            uw,
            uh,
            out_fmt,
        });
        // The two frames of each history first, then everything else; the first failure ends it
        let mut ok = true;
        for i in 0..2 {
            ok = ok
                && tex_make(&mut s.t[ACC + i], VK_FORMAT_R8_UNORM, rw, rh, 1, 0)
                && tex_make(&mut s.t[LUMA + i], VK_FORMAT_R16_SFLOAT, rw, rh, 1, 0)
                && tex_make(&mut s.t[LUMA_HIST + i], VK_FORMAT_R8G8B8A8_UNORM, rw, rh, 1, 0)
                && tex_make(&mut s.t[UP + i], VK_FORMAT_R16G16B16A16_SFLOAT, uw, uh, 1, 0);
        }
        let hw = rw / 2;
        let hh = rh / 2;
        let levels = stored_levels(hw, hh);
        ok = ok
            && tex_make(&mut s.t[FARTHEST], VK_FORMAT_R16_SFLOAT, rw, rh, 1, 0)
            && tex_make(&mut s.t[SHADING], VK_FORMAT_R8_UNORM, hw, hh, 1, 0)
            && tex_make(&mut s.t[LOCKS], VK_FORMAT_R8_UNORM, uw, uh, 1, 0)
            && tex_make(&mut s.t[SPD], VK_FORMAT_R16G16_SFLOAT, hw, hh, levels, 0)
            && tex_make(&mut s.t[FARTHEST_MIP1], VK_FORMAT_R16_SFLOAT, hw, hh, 1, 0)
            && tex_make(&mut s.t[DMV], VK_FORMAT_R16G16_SFLOAT, rw, rh, 1, 0)
            && tex_make(&mut s.t[DDEPTH], VK_FORMAT_R32_SFLOAT, rw, rh, 1, 0)
            && tex_make(&mut s.t[PREV_DEPTH], VK_FORMAT_R32_UINT, rw, rh, 1, 0)
            && tex_make(&mut s.t[DREACT], VK_FORMAT_R8G8B8A8_UNORM, rw, rh, 1, 0)
            && tex_make(&mut s.t[INFO], VK_FORMAT_R32G32B32A32_SFLOAT, 1, 1, 1, 0)
            && tex_make(&mut s.t[SPD_ATOMIC], VK_FORMAT_R32_UINT, 1, 1, 1, 0)
            && tex_make(&mut s.t[LUT], VK_FORMAT_R16_SNORM, 128, 1, 1, 0)
            && tex_make(&mut s.t[DEF_REACT], VK_FORMAT_R8_UNORM, 1, 1, 1, 0)
            && (!need_out || tex_make(&mut s.t[OUT], out_fmt, uw, uh, 1, VK_IMAGE_USAGE_TRANSFER_SRC_BIT))
            && (!need_mv || tex_make(&mut s.mv, VK_FORMAT_R16G16B16A16_SFLOAT, rw, rh, 1, 0));
        if !ok {
            vred!("FSR 3.1: internal images {}x{} -> {}x{} could not be made", rw, rh, uw, uh);
            // SAFETY: the set was boxed just above and nothing else holds it.
            set_free(Box::into_raw(s).cast());
            return None;
        }
        vlog!("FSR 3.1 upscaler: {}x{} -> {}x{} ({} output)", rw, rh, uw, uh, if need_out { "copied" } else { "direct" });
        Some(s)
    }
}

/// `res_free`: the set goes, every image with it.
///
/// # Safety
/// `p` is a [`Set`] boxed by [`Set::make`], and nothing else owns it.
pub unsafe extern "C" fn set_free(p: *mut c_void) {
    // SAFETY: Set::make boxed it and handed the pointer here.
    let s = unsafe { Box::from_raw(p.cast::<Set>()) };
    for t in s.t.iter() {
        tex_free(t);
    }
    tex_free(&s.mv);
}

/// A view of `img` over `n` levels from `base`.
///
/// # Safety
/// `img` is a live image of `fmt`.
unsafe fn mkview(img: VkImage, fmt: VkFormat, base: u32, n: u32) -> VkImageView {
    let vi = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        image: img,
        viewType: VK_IMAGE_VIEW_TYPE_2D,
        format: fmt,
        subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: base, levelCount: n, baseArrayLayer: 0, layerCount: 1 },
        ..Default::default()
    };
    let mut v = VkImageView::NULL;
    if vka::vkCreateImageView(vka::v().dev, &vi, null(), &mut v) != VK_SUCCESS {
        return VkImageView::NULL;
    }
    v
}

/// One internal image: sampled, transferable, and a storage image unless it is the Lanczos table, which
/// is only ever sampled. A size of 0 becomes 1 in the image.
///
/// # Safety
/// The replay's thread; `t` is one that was not made yet.
unsafe fn tex_make(t: &mut Tex, fmt: VkFormat, w: u32, h: u32, levels: u32, extra: VkImageUsageFlags) -> bool {
    let usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | extra | if fmt == VK_FORMAT_R16_SNORM { 0 } else { VK_IMAGE_USAGE_STORAGE_BIT };
    let ci = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        imageType: VK_IMAGE_TYPE_2D,
        format: fmt,
        extent: VkExtent3D { width: if w != 0 { w } else { 1 }, height: if h != 0 { h } else { 1 }, depth: 1 },
        mipLevels: levels,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage,
        ..Default::default()
    };
    let v = vka::v();
    if vka::vkCreateImage(v.dev, &ci, null(), &mut t.img) != VK_SUCCESS {
        return false;
    }
    let mut mr = VkMemoryRequirements::default();
    vka::vkGetImageMemoryRequirements(v.dev, t.img, &mut mr);
    let ai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        allocationSize: mr.size,
        memoryTypeIndex: vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0),
        ..Default::default()
    };
    if ai.memoryTypeIndex == u32::MAX || vka::vkAllocateMemory(v.dev, &ai, null(), &mut t.mem) != VK_SUCCESS || vka::vkBindImageMemory(v.dev, t.img, t.mem, 0) != VK_SUCCESS {
        return false;
    }
    t.levels = levels;
    t.view = mkview(t.img, fmt, 0, levels);
    if t.view.is_null() {
        return false;
    }
    if levels > 1 {
        for i in 0..levels.min(MAX_LEVEL_VIEWS as u32) {
            t.lv[i as usize] = mkview(t.img, fmt, i, 1);
            if t.lv[i as usize].is_null() {
                return false;
            }
        }
    }
    true
}

/// One image goes: its level views first, then the view, the image and the memory.
///
/// # Safety
/// `t` is a [`Tex`] of a live set.
unsafe fn tex_free(t: &Tex) {
    let v = vka::v();
    if t.levels > 1 {
        for &lv in t.lv.iter().take(t.levels as usize) {
            if !lv.is_null() {
                vka::vkDestroyImageView(v.dev, lv, null());
            }
        }
    }
    if !t.view.is_null() {
        vka::vkDestroyImageView(v.dev, t.view, null());
    }
    if !t.img.is_null() {
        vka::vkDestroyImage(v.dev, t.img, null());
    }
    if !t.mem.is_null() {
        vka::vkFreeMemory(v.dev, t.mem, null());
    }
}

/// The internal formats a pass stores into, and the one it only samples. R32_UINT also needs atomics:
/// the pyramids' counter and the previous depth.
const STORAGE_FMTS: [VkFormat; 8] = [
    VK_FORMAT_R8_UNORM,
    VK_FORMAT_R16_SFLOAT,
    VK_FORMAT_R8G8B8A8_UNORM,
    VK_FORMAT_R16G16B16A16_SFLOAT,
    VK_FORMAT_R16G16_SFLOAT,
    VK_FORMAT_R32_SFLOAT,
    VK_FORMAT_R32_UINT,
    VK_FORMAT_R32G32B32A32_SFLOAT,
];

/// What the device lacks, in the order the C asks. `None` when it has everything.
unsafe fn missing() -> Option<String> {
    let v = vka::v();
    if v.push_desc == 0 || (*addr_of!(vka::vk)).vkCmdPushDescriptorSetKHR.is_none() {
        return Some("push descriptors (VK_KHR_push_descriptor)".into());
    }
    // the largest pass: 13 bindings and the 2 samplers
    if v.max_push < 15 {
        return Some("15 push descriptors per set".into());
    }
    let mut pf = VkPhysicalDeviceFeatures::default();
    vka::vkGetPhysicalDeviceFeatures(v.pd, &mut pf);
    if pf.shaderStorageImageExtendedFormats == 0 {
        return Some("shaderStorageImageExtendedFormats".into());
    }
    if pf.shaderStorageImageWriteWithoutFormat == 0 {
        return Some("shaderStorageImageWriteWithoutFormat".into());
    }
    for f in STORAGE_FMTS {
        let mut fp = VkFormatProperties::default();
        vka::vkGetPhysicalDeviceFormatProperties(v.pd, f, &mut fp);
        let mut need = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT;
        if f == VK_FORMAT_R32_UINT {
            need |= VK_FORMAT_FEATURE_STORAGE_IMAGE_ATOMIC_BIT;
        }
        if fp.optimalTilingFeatures & need != need {
            return Some(format!("storage format {f}"));
        }
    }
    let mut fp = VkFormatProperties::default();
    vka::vkGetPhysicalDeviceFormatProperties(v.pd, VK_FORMAT_R16_SNORM, &mut fp);
    if fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT == 0 {
        return Some("sampled R16_SNORM".into());
    }
    None
}

/// The pipelines, samplers and uniform buffer of FSR 3.1.
pub struct Setup {
    point: VkSampler,
    linear: VkSampler,
    dsl: [VkDescriptorSetLayout; Pass::ALL.len()],
    lay: [VkPipelineLayout; Pass::ALL.len()],
    pipe: [VkPipeline; Pass::ALL.len()],
    ubo: VkBuffer,
    ubo_mem: VkDeviceMemory,
    ubo_map: *mut u8,
    /// The pyramids reduce with quad shuffles instead of the wave-free build.
    quads: bool,
}

impl Setup {
    /// Everything the passes need, made once. `None` when the device lacks something or a step failed:
    /// what was made goes first.
    ///
    /// # Safety
    /// The replay's thread; the device is up.
    pub unsafe fn try_new() -> Option<Setup> {
        if let Some(m) = missing() {
            vred!("FSR 3.1: the device lacks {}; the scene is scaled with FSR 1", m);
            return None;
        }
        let v = vka::v();
        let mut s = Setup {
            point: VkSampler::NULL,
            linear: VkSampler::NULL,
            dsl: [VkDescriptorSetLayout::NULL; Pass::ALL.len()],
            lay: [VkPipelineLayout::NULL; Pass::ALL.len()],
            pipe: [VkPipeline::NULL; Pass::ALL.len()],
            ubo: VkBuffer::NULL,
            ubo_mem: VkDeviceMemory::NULL,
            ubo_map: null_mut(),
            quads: false,
        };
        let mut si = VkSamplerCreateInfo {
            sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            magFilter: VK_FILTER_NEAREST,
            minFilter: VK_FILTER_NEAREST,
            mipmapMode: VK_SAMPLER_MIPMAP_MODE_NEAREST,
            addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            maxAnisotropy: 1.0,
            maxLod: VK_LOD_CLAMP_NONE,
            ..Default::default()
        };
        let mut r = vka::vkCreateSampler(v.dev, &si, null(), &mut s.point);
        si.magFilter = VK_FILTER_LINEAR;
        si.minFilter = VK_FILTER_LINEAR;
        si.mipmapMode = VK_SAMPLER_MIPMAP_MODE_LINEAR;
        if r == VK_SUCCESS {
            r = vka::vkCreateSampler(v.dev, &si, null(), &mut s.linear);
        }
        let samplers = [s.point, s.linear];
        // The SPD pyramids reduce with quad shuffles on Turnip when compute reports them; the wave-free
        // build everywhere else, as the SDK does without wave support.
        let mut sg = VkPhysicalDeviceSubgroupProperties::default();
        let mut pp = VkPhysicalDeviceProperties2 { sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, pNext: core::ptr::addr_of_mut!(sg).cast(), ..Default::default() };
        if (*addr_of!(vka::vk)).vkGetPhysicalDeviceProperties2.is_some() {
            vka::vkGetPhysicalDeviceProperties2(v.pd, &mut pp);
        }
        s.quads = sg.supportedOperations & VK_SUBGROUP_FEATURE_QUAD_BIT != 0
            && sg.supportedStages & VK_SHADER_STAGE_COMPUTE_BIT != 0
            && v.driver_id == VK_DRIVER_ID_MESA_TURNIP;
        for (p, &pass) in Pass::ALL.iter().enumerate() {
            if r != VK_SUCCESS {
                break;
            }
            let kinds = pass.kinds();
            let mut b = [VkDescriptorSetLayoutBinding::default(); MAX_BINDINGS + SAMPLERS];
            let mut n = 0;
            for &k in kinds {
                b[n] = VkDescriptorSetLayoutBinding {
                    binding: n as u32,
                    descriptorType: match k {
                        Kind::Texture => VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                        Kind::Image => VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                        Kind::Uniform => VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
                    },
                    descriptorCount: 1,
                    stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
                    pImmutableSamplers: null(),
                };
                n += 1;
            }
            for (i, sm) in samplers.iter().enumerate() {
                b[n + i] = VkDescriptorSetLayoutBinding {
                    binding: SAMPLER_BASE + i as u32,
                    descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER,
                    descriptorCount: 1,
                    stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
                    pImmutableSamplers: sm,
                };
            }
            n += SAMPLERS;
            let dci = VkDescriptorSetLayoutCreateInfo {
                sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
                bindingCount: n as u32,
                pBindings: b.as_ptr(),
                ..Default::default()
            };
            r = vka::vkCreateDescriptorSetLayout(v.dev, &dci, null(), &mut s.dsl[p]);
            let li = VkPipelineLayoutCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                setLayoutCount: 1,
                pSetLayouts: &s.dsl[p],
                ..Default::default()
            };
            if r == VK_SUCCESS {
                r = vka::vkCreatePipelineLayout(v.dev, &li, null(), &mut s.lay[p]);
            }
            let bytes = code(pass, s.quads);
            let mi = VkShaderModuleCreateInfo { sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, codeSize: bytes.len(), pCode: bytes.as_ptr().cast(), ..Default::default() };
            let mut m = VkShaderModule::NULL;
            if r == VK_SUCCESS {
                r = vka::vkCreateShaderModule(v.dev, &mi, null(), &mut m);
            }
            let ci = VkComputePipelineCreateInfo {
                sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                stage: VkPipelineShaderStageCreateInfo {
                    sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                    stage: VK_SHADER_STAGE_COMPUTE_BIT,
                    module: m,
                    pName: c"main".as_ptr(),
                    ..Default::default()
                },
                layout: s.lay[p],
                ..Default::default()
            };
            if r == VK_SUCCESS {
                r = vka::vkCreateComputePipelines(v.dev, VkPipelineCache::NULL, 1, &ci, null(), &mut s.pipe[p]);
            }
            if !m.is_null() {
                vka::vkDestroyShaderModule(v.dev, m, null());
            }
            if r != VK_SUCCESS {
                vred!("FSR 3.1: pass {}: {}", p, r);
            }
        }
        // The constant blocks of the ring, then the Lanczos table
        let bi = VkBufferCreateInfo {
            sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            size: LUT_OFF as VkDeviceSize + LUT_BYTES as VkDeviceSize,
            usage: VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
            ..Default::default()
        };
        if r == VK_SUCCESS {
            r = vka::vkCreateBuffer(v.dev, &bi, null(), &mut s.ubo);
        }
        let mut mr = VkMemoryRequirements::default();
        if r == VK_SUCCESS {
            vka::vkGetBufferMemoryRequirements(v.dev, s.ubo, &mut mr);
        }
        let ai = VkMemoryAllocateInfo {
            sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            allocationSize: mr.size,
            memoryTypeIndex: vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0),
            ..Default::default()
        };
        if r == VK_SUCCESS && ai.memoryTypeIndex == u32::MAX {
            r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
        }
        if r == VK_SUCCESS {
            r = vka::vkAllocateMemory(v.dev, &ai, null(), &mut s.ubo_mem);
        }
        if r == VK_SUCCESS {
            r = vka::vkBindBufferMemory(v.dev, s.ubo, s.ubo_mem, 0);
        }
        let mut map: *mut c_void = null_mut();
        if r == VK_SUCCESS {
            r = vka::vkMapMemory(v.dev, s.ubo_mem, 0, VK_WHOLE_SIZE, 0, &mut map);
            s.ubo_map = map.cast();
        }
        if r != VK_SUCCESS {
            vred!("FSR 3.1: setup {}; the scene is scaled with FSR 1", r);
            s.teardown();
            return None;
        }
        vlog!(
            "FSR 3.1 upscaler ready (DLSS replacement; pyramids {}; DM_VK_DLSS=4, DM_VK_FSR3_SHARP sharpness 0-1)",
            if s.quads { "with quad shuffles" } else { "wave-free" }
        );
        Some(s)
    }

    /// A setup that failed part way: what was made goes, in the C's order.
    unsafe fn teardown(&mut self) {
        let v = vka::v();
        for p in 0..Pass::ALL.len() {
            if !self.pipe[p].is_null() {
                vka::vkDestroyPipeline(v.dev, self.pipe[p], null());
            }
            if !self.lay[p].is_null() {
                vka::vkDestroyPipelineLayout(v.dev, self.lay[p], null());
            }
            if !self.dsl[p].is_null() {
                vka::vkDestroyDescriptorSetLayout(v.dev, self.dsl[p], null());
            }
            self.pipe[p] = VkPipeline::NULL;
            self.lay[p] = VkPipelineLayout::NULL;
            self.dsl[p] = VkDescriptorSetLayout::NULL;
        }
        if !self.ubo_map.is_null() {
            vka::vkUnmapMemory(v.dev, self.ubo_mem);
        }
        if !self.ubo.is_null() {
            vka::vkDestroyBuffer(v.dev, self.ubo, null());
        }
        if !self.ubo_mem.is_null() {
            vka::vkFreeMemory(v.dev, self.ubo_mem, null());
        }
        if !self.point.is_null() {
            vka::vkDestroySampler(v.dev, self.point, null());
        }
        if !self.linear.is_null() {
            vka::vkDestroySampler(v.dev, self.linear, null());
        }
        self.ubo_map = null_mut();
        self.ubo = VkBuffer::NULL;
        self.ubo_mem = VkDeviceMemory::NULL;
        self.point = VkSampler::NULL;
        self.linear = VkSampler::NULL;
    }

    /// The mapped constant blocks. Written with raw copies: no reference outlives a write.
    ///
    /// # Safety
    /// The replay's thread, and nothing else writes it at the same time.
    pub unsafe fn mapped(&self) -> *mut u8 {
        self.ubo_map
    }

    /// The uniform buffer the constant blocks live in.
    pub fn ubo(&self) -> VkBuffer {
        self.ubo
    }

    /// One pass: its bindings in order, then the dispatch and the barrier that orders it with the next.
    ///
    /// `views` are the pass's image bindings in order; the uniform blocks come from `ubo_off`, the first
    /// one always at slot 0 and the second at slot 1 (slot 2 for RCAS, whose second block is its own).
    ///
    /// # Safety
    /// The replay's thread, recording into `cb`; `views` has one view per image binding of `pass`.
    pub unsafe fn pass(&self, cb: VkCommandBuffer, pass: Pass, views: &[VkImageView], gx: u32, gy: u32, ubo_off: u32) {
        let kinds = pass.kinds();
        let mut w = [VkWriteDescriptorSet::default(); MAX_BINDINGS];
        let mut ii = [VkDescriptorImageInfo::default(); MAX_BINDINGS];
        let mut bi = [VkDescriptorBufferInfo::default(); 2];
        let mut n = 0;
        let mut nb = 0;
        let mut ni = 0;
        for &k in kinds {
            w[n] = VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: n as u32, descriptorCount: 1, ..Default::default() };
            if k == Kind::Uniform {
                let which = if nb == 0 { 0 } else if pass == Pass::Rcas { 2 } else { 1 };
                bi[nb] = VkDescriptorBufferInfo { buffer: self.ubo, offset: (ubo_off + which * SLOT) as VkDeviceSize, range: SLOT as VkDeviceSize };
                w[n].descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
                w[n].pBufferInfo = &bi[nb];
                nb += 1;
            } else {
                ii[ni] = VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: views[ni], imageLayout: VK_IMAGE_LAYOUT_GENERAL };
                w[n].descriptorType = if k == Kind::Texture { VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE } else { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE };
                w[n].pImageInfo = &ii[ni];
                ni += 1;
            }
            n += 1;
        }
        let p = pass as usize;
        vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, self.pipe[p]);
        vka::vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, self.lay[p], 0, n as u32, w.as_ptr());
        vka::vkCmdDispatch(cb, gx, gy, 1);
        settle(cb);
    }

    /// The nearest, edge-clamping sampler: the motion pass samples the depth with it.
    pub fn point(&self) -> VkSampler {
        self.point
    }
}

/// After a compute dispatch: the draws' dynamic state is set again in full at the next draw, and the
/// compute-to-compute memory barrier that orders this dispatch with the next one.
///
/// # Safety
/// The replay's thread, recording into `cb`.
pub unsafe fn settle(cb: VkCommandBuffer) {
    crate::gfx::draw::invalidate();
    let mb = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, pNext: null(), srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT, dstAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT };
    vka::vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0, 1, &mb, 0, null(), 0, null());
}

/// A pass's shader: the pyramids' wave-free build, or the quad-shuffle one on Turnip.
fn code(pass: Pass, quads: bool) -> &'static [u8] {
    match pass {
        Pass::Prep => &F3_PREP.code,
        Pass::Luma => if quads { &F3_LUMA_QUAD.code } else { &F3_LUMA_NOWAVE.code },
        Pass::ShadingPyramid => if quads { &F3_SCP_QUAD.code } else { &F3_SCP_NOWAVE.code },
        Pass::Shading => &F3_SC.code,
        Pass::React => &F3_REACT.code,
        Pass::Instability => &F3_INSTAB.code,
        Pass::Accumulate => &F3_ACC.code,
        Pass::AccumulateSharpen => &F3_ACC_SHARP.code,
        Pass::Rcas => &F3_RCAS.code,
    }
}

/// Clear `img` to `v0, v1, 0, 0` over every level.
///
/// # Safety
/// The replay's thread, recording into `cb`.
pub unsafe fn clear(cb: VkCommandBuffer, img: VkImage, v0: f32, v1: f32) {
    let c = VkClearColorValue { float32: [v0, v1, 0.0, 0.0] };
    let all = VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: VK_REMAINING_MIP_LEVELS, baseArrayLayer: 0, layerCount: 1 };
    vka::vkCmdClearColorImage(cb, img, VK_IMAGE_LAYOUT_GENERAL, &c, 1, &all);
}

/// Whether the setup was tried, and with what answer. One attempt only.
pub enum State {
    Untried,
    Failed,
    Ready(Setup),
}

impl State {
    /// The setup, made on the first call and remembered after it.
    ///
    /// # Safety
    /// The replay's thread; the device is up.
    pub unsafe fn ready(&mut self) -> bool {
        if let State::Untried = self {
            *self = match Setup::try_new() {
                Some(s) => State::Ready(s),
                None => State::Failed,
            };
        }
        matches!(self, State::Ready(_))
    }

    /// The setup, after [`State::ready`] said yes.
    pub fn setup(&self) -> &Setup {
        match self {
            State::Ready(s) => s,
            State::Untried | State::Failed => panic!("FSR 3.1 is not ready"),
        }
    }
}