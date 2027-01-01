//! The upscalers' passes (`vka_dlss.c`): the work images, the eight compute pipelines and the order they
//! run in.
//!
//! NVN2's DLSS has no Vulkan counterpart, so the replay writes the evaluation's output with an upscaler
//! of its own: FSR 1 (the colour tonemapped into a render-size work image, AMD's EASU to the output
//! size, RCAS, the tonemap undone) or Snapdragon's GSR 2 in three passes with RCAS after. The colour is
//! read through the input texture's own view format, so an sRGB input arrives linear, and RCAS
//! sRGB-encodes for an sRGB output.
//!
//! Only the replay's thread comes here. A fused pass reads the game's own TAA reprojection instead of a
//! motion texture, and may write the output directly when it is RGBA16F with storage usage.

use super::params::{PcConvert, PcCopy, PcEasu, PcPrep, PcRcas, PcUpscale, TUNES, clarity, motion_scale, same_bits, say_now, sharpness, signature, HMIN, KFOV, MINLERP, SG, UN};
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Img};
use crate::{vka_env, vred, vred_once, vlog};
use std::cell::UnsafeCell;
use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};

/// `vka_barrier(cb)`: the site names the step that ends there in the GPU profile's report.
macro_rules! barrier {
    ($cb:expr, $line:expr) => {
        vka::vka_barrier_at($cb, c"upscale/live.rs".as_ptr(), $line as c_int)
    };
}

/// `VKA_ENVF(key, def)`: the switch as a float, cached at this call site.
macro_rules! vka_envf {
    ($key:literal, $def:expr) => {{
        static C: vka::EnvCache = vka::EnvCache::new();
        // the key as a C string, made at compile time
        const KEY: &::std::ffi::CStr = match ::std::ffi::CStr::from_bytes_with_nul(concat!($key, "\0").as_bytes()) {
            Ok(k) => k,
            Err(_) => panic!("key"),
        };
        C.get(KEY, f64::from($def))
    }};
}

/// A shader as data: the bytes of an `spv/*.spv` file, 4-byte aligned so the driver may read them as
/// SPIR-V words.
#[repr(C, align(4))]
pub(crate) struct Spv<const N: usize> {
    pub(crate) code: [u8; N],
}

/// One shader as a static [`Spv`]. Exported so the other upscaler modules can use it too.
#[macro_export]
macro_rules! spv {
    ($name:ident, $file:literal) => {
        static $name: $crate::gfx::upscale::live::Spv<{ include_bytes!($file).len() }> = $crate::gfx::upscale::live::Spv { code: *include_bytes!($file) };
    };
}

spv!(PREP, "spv/dlss_prep.spv");
spv!(EASU, "spv/dlss_easu.spv");
spv!(RCAS, "spv/dlss_rcas.spv");
spv!(GCONV, "spv/gsr2_convert.spv");
spv!(GACT, "spv/gsr2_activate.spv");
spv!(GUP, "spv/gsr2_upscale.spv");
spv!(COPY, "spv/dlss_copy.spv");
spv!(REPROJECT, "spv/reproject.spv");

/// The pipelines, in the order they are made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pipe {
    Prep,
    Easu,
    Rcas,
    Gconv,
    Gact,
    Gup,
    Copy,
    Reproject,
}

const NPIPE: usize = 8;

const PIPE_ORDER: [Pipe; NPIPE] = [Pipe::Prep, Pipe::Easu, Pipe::Rcas, Pipe::Gconv, Pipe::Gact, Pipe::Gup, Pipe::Copy, Pipe::Reproject];

/// A pipeline's shader.
fn code(p: Pipe) -> &'static [u8] {
    match p {
        Pipe::Prep => &PREP.code,
        Pipe::Easu => &EASU.code,
        Pipe::Rcas => &RCAS.code,
        Pipe::Gconv => &GCONV.code,
        Pipe::Gact => &GACT.code,
        Pipe::Gup => &GUP.code,
        Pipe::Copy => &COPY.code,
        Pipe::Reproject => &REPROJECT.code,
    }
}

/// One RGBA16F work image of a size, in GENERAL and cleared to zeros when it was made.
#[derive(Clone, Copy)]
struct Wimg {
    img: VkImage,
    mem: VkDeviceMemory,
    view: VkImageView,
    w: u32,
    h: u32,
}

impl Wimg {
    const EMPTY: Wimg = Wimg { img: VkImage::NULL, mem: VkDeviceMemory::NULL, view: VkImageView::NULL, w: 0, h: 0 };
}

/// What [`wimg_get`] answered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Got {
    /// Made now: its first read has weight 0, and 0 * NaN is NaN.
    Made,
    There,
    Failed,
}

/// A slot's answer: a history made now starts again, so the pass's reset is on.
fn take(g: Got, f: &mut c_int) -> bool {
    if g == Got::Made {
        *f = 1;
    }
    g != Got::Failed
}

/// The stand-in's state. Only the replay's thread comes here.
struct State {
    /// 0 not tried, -1 failed (remembered), 1 ready.
    state: c_int,
    dsl: VkDescriptorSetLayout,
    lay: VkPipelineLayout,
    p: [VkPipeline; NPIPE],
    /// Nearest and linear, for the passes that sample.
    ns: VkSampler,
    ls: VkSampler,
    blit_ok: c_int,
    blit_fmt: VkFormat,
    t: Wimg,
    e: Wimg,
    r: Wimg,
    ycc: Wimg,
    mda: [Wimg; 2],
    mdc: Wimg,
    luma: [Wimg; 2],
    h: [Wimg; 2],
    /// The motion / depth alpha buffer and the history index in use.
    m: c_int,
    hc: c_int,
    lmode: c_int,
    n: u64,
    lsig: [f32; 20],
    /// The last logged fused state, -1 none yet.
    prev_fused: c_int,
}

impl State {
    const fn new() -> State {
        State {
            state: 0,
            dsl: VkDescriptorSetLayout::NULL,
            lay: VkPipelineLayout::NULL,
            p: [VkPipeline::NULL; NPIPE],
            ns: VkSampler::NULL,
            ls: VkSampler::NULL,
            blit_ok: 0,
            blit_fmt: 0,
            t: Wimg::EMPTY,
            e: Wimg::EMPTY,
            r: Wimg::EMPTY,
            ycc: Wimg::EMPTY,
            mda: [Wimg::EMPTY; 2],
            mdc: Wimg::EMPTY,
            luma: [Wimg::EMPTY; 2],
            h: [Wimg::EMPTY; 2],
            m: 0,
            hc: 0,
            lmode: 0,
            n: 0,
            lsig: [0.0; 20],
            prev_fused: -1,
        }
    }

    /// The stand-in's pipelines and samplers, made once; a failure is remembered and what was made stays.
    unsafe fn ready(&mut self) -> bool {
        if self.state != 0 {
            return self.state > 0;
        }
        self.state = -1;
        let v = vka::v();
        if v.push_desc == 0 {
            vred!("DLSS stand-in: no push descriptors: the bilinear blit instead");
            return false;
        }
        let mut b = [VkDescriptorSetLayoutBinding::default(); 6];
        for (i, x) in b.iter_mut().enumerate() {
            *x = VkDescriptorSetLayoutBinding {
                binding: i as u32,
                descriptorType: if i < 4 { VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER } else { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE },
                descriptorCount: 1,
                stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
                pImmutableSamplers: null(),
            };
        }
        let dl = VkDescriptorSetLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
            bindingCount: 6,
            pBindings: b.as_ptr(),
            ..Default::default()
        };
        let mut r = vka::vkCreateDescriptorSetLayout(v.dev, &dl, null(), &mut self.dsl);
        let pc = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_COMPUTE_BIT, offset: 0, size: 128 };
        let li = VkPipelineLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            setLayoutCount: 1,
            pSetLayouts: &self.dsl,
            pushConstantRangeCount: 1,
            pPushConstantRanges: &pc,
            ..Default::default()
        };
        if r == VK_SUCCESS {
            r = vka::vkCreatePipelineLayout(v.dev, &li, null(), &mut self.lay);
        }
        let mut si = VkSamplerCreateInfo {
            sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            magFilter: VK_FILTER_NEAREST,
            minFilter: VK_FILTER_NEAREST,
            addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            maxLod: 0.25,
            ..Default::default()
        };
        if r == VK_SUCCESS {
            r = vka::vkCreateSampler(v.dev, &si, null(), &mut self.ns);
        }
        si.magFilter = VK_FILTER_LINEAR;
        si.minFilter = VK_FILTER_LINEAR;
        if r == VK_SUCCESS {
            r = vka::vkCreateSampler(v.dev, &si, null(), &mut self.ls);
        }
        for (k, &pipe) in PIPE_ORDER.iter().enumerate() {
            if r != VK_SUCCESS {
                break;
            }
            let bytes = code(pipe);
            let mi = VkShaderModuleCreateInfo { sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, codeSize: bytes.len(), pCode: bytes.as_ptr().cast(), ..Default::default() };
            let mut m = VkShaderModule::NULL;
            r = vka::vkCreateShaderModule(v.dev, &mi, null(), &mut m);
            let ci = VkComputePipelineCreateInfo {
                sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                stage: VkPipelineShaderStageCreateInfo {
                    sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                    stage: VK_SHADER_STAGE_COMPUTE_BIT,
                    module: m,
                    pName: c"main".as_ptr(),
                    ..Default::default()
                },
                layout: self.lay,
                ..Default::default()
            };
            if r == VK_SUCCESS {
                r = vka::vkCreateComputePipelines(v.dev, VkPipelineCache::NULL, 1, &ci, null(), &mut self.p[k]);
            }
            if !m.is_null() {
                vka::vkDestroyShaderModule(v.dev, m, null());
            }
        }
        if r != VK_SUCCESS {
            vred!("DLSS stand-in: pipelines {}: the bilinear blit instead", r);
            return false;
        }
        let mut fp = VkFormatProperties::default();
        vka::vkGetPhysicalDeviceFormatProperties(v.pd, VK_FORMAT_R16G16B16A16_SFLOAT, &mut fp);
        if fp.optimalTilingFeatures & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT == 0 || fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT == 0 {
            vred!("DLSS stand-in: RGBA16F is no storage image / blit source here: the bilinear blit instead");
            return false;
        }
        vlog!("DLSS stand-in: FSR 1 and Snapdragon GSR2 3-pass pipelines ready (GSR2: BSD-3-Clause, dm/gfx/vk_android/gsr2/LICENSE)");
        self.state = 1;
        true
    }

    /// Whether the output's format can take a 1:1 blit, asked once per format.
    unsafe fn blit_dst_ok(&mut self, d: *const Img) -> bool {
        // SAFETY: the replay's output image.
        let fmt = unsafe { (*d).f.vk };
        if self.blit_fmt != fmt {
            let mut fp = VkFormatProperties::default();
            vka::vkGetPhysicalDeviceFormatProperties(vka::v().pd, fmt, &mut fp);
            self.blit_fmt = fmt;
            self.blit_ok = (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_DST_BIT != 0) as c_int;
            if self.blit_ok == 0 {
                vred!("DLSS stand-in: the output's VkFormat {} is no blit destination: the bilinear blit instead", fmt);
            }
        }
        self.blit_ok != 0
    }
}

struct DCell(UnsafeCell<State>);
// SAFETY: only the replay's thread is inside, and never twice at once.
unsafe impl Sync for DCell {}

static D: DCell = DCell(UnsafeCell::new(State::new()));

/// # Safety
/// The replay's thread, and the borrow ends before another is taken.
unsafe fn st() -> &'static mut State {
    // SAFETY: above.
    unsafe { &mut *D.0.get() }
}

/// The old image goes once the GPU is past it, never at once.
unsafe extern "C" fn wimg_free(p: *mut c_void) {
    // SAFETY: wimg_get boxed a copy of the slot and handed the pointer here.
    let w = unsafe { Box::from_raw(p.cast::<Wimg>()) };
    let v = vka::v();
    vka::vkDestroyImageView(v.dev, w.view, null());
    vka::vkDestroyImage(v.dev, w.img, null());
    vka::vkFreeMemory(v.dev, w.mem, null());
}

/// An RGBA16F work image of `width` x `height` in GENERAL; a new one is cleared to zeros.
///
/// # Safety
/// The replay's thread, recording into `cb`.
unsafe fn wimg_get(cb: VkCommandBuffer, w: &mut Wimg, width: u32, height: u32) -> Got {
    if !w.img.is_null() && w.w == width && w.h == height {
        return Got::There;
    }
    if !w.img.is_null() {
        let o = Box::into_raw(Box::new(*w));
        vka::vka_after(vka::vka_fence_last(), Some(wimg_free), o.cast());
    }
    *w = Wimg::EMPTY;
    let v = vka::v();
    let ci = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        imageType: VK_IMAGE_TYPE_2D,
        format: VK_FORMAT_R16G16B16A16_SFLOAT,
        extent: VkExtent3D { width, height, depth: 1 },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        ..Default::default()
    };
    let mut r = vka::vkCreateImage(v.dev, &ci, null(), &mut w.img);
    let mut mr = VkMemoryRequirements::default();
    if r == VK_SUCCESS {
        vka::vkGetImageMemoryRequirements(v.dev, w.img, &mut mr);
    }
    let ai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        allocationSize: mr.size,
        memoryTypeIndex: vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0),
        ..Default::default()
    };
    if r == VK_SUCCESS && ai.memoryTypeIndex == u32::MAX {
        r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    }
    if r == VK_SUCCESS {
        r = vka::vkAllocateMemory(v.dev, &ai, null(), &mut w.mem);
    }
    if r == VK_SUCCESS {
        r = vka::vkBindImageMemory(v.dev, w.img, w.mem, 0);
    }
    let vi = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        image: w.img,
        viewType: VK_IMAGE_VIEW_TYPE_2D,
        format: VK_FORMAT_R16G16B16A16_SFLOAT,
        subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
        ..Default::default()
    };
    if r == VK_SUCCESS {
        r = vka::vkCreateImageView(v.dev, &vi, null(), &mut w.view);
    }
    if r != VK_SUCCESS {
        vred_once!("DLSS stand-in: work image {}x{}: {}", width, height, r);
        if !w.view.is_null() {
            vka::vkDestroyImageView(v.dev, w.view, null());
        }
        if !w.img.is_null() {
            vka::vkDestroyImage(v.dev, w.img, null());
        }
        if !w.mem.is_null() {
            vka::vkFreeMemory(v.dev, w.mem, null());
        }
        *w = Wimg::EMPTY;
        return Got::Failed;
    }
    vka::vka_img_barrier(cb, w.img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    let z = VkClearColorValue { float32: [0.0; 4] };
    let rg = VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 };
    vka::vkCmdClearColorImage(cb, w.img, VK_IMAGE_LAYOUT_GENERAL, &z, 1, &rg);
    w.w = width;
    w.h = height;
    Got::Made
}

/// A sampled view of `im` in `fmt` (the texture's view format: an sRGB texture's view decodes), else in
/// the image's own view format.
///
/// # Safety
/// `im` points at an image the replay owns.
unsafe fn src_view(im: *mut Img, lv: u32, asp: VkImageAspectFlags, fmt: VkFormat) -> VkImageView {
    // SAFETY: the caller's.
    unsafe {
        if (*im).samples > 1 || (*im).usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
            return VkImageView::NULL;
        }
        let f = if fmt != 0 { fmt } else if (*im).f.view != 0 { (*im).f.view } else { (*im).f.vk };
        vka::vka_view(im, f, VK_IMAGE_VIEW_TYPE_2D, asp, lv, 1, 0, 1, null())
    }
}

/// C's `%#x`: a zero has no prefix.
fn hex(v: u32) -> String {
    if v == 0 { "0".into() } else { format!("{v:#x}") }
}

/// `vka_img_lv` (vka.h): the image's own level for a texture level, false when it has none.
fn img_lv(im: *const Img, lv: &mut u32) -> bool {
    // SAFETY: the caller's image.
    unsafe {
        if *lv < (*im).base {
            return false;
        }
        *lv -= (*im).base;
        if *lv >= (*im).levels - (*im).lvk {
            return false;
        }
        // a child's levels start further down its parent's
        *lv += (*im).lvk;
        true
    }
}

/// One compute pass: inputs `in` (sampled, GENERAL; a missing one repeats `in[0]`) with samplers `sm`,
/// outputs `o0` and `o1` (storage; a missing second repeats the first).
///
/// # Safety
/// The replay's thread, recording into `cb`; `pc` is a 128-byte push constant block.
unsafe fn dpass(cb: VkCommandBuffer, st: &State, pipe: Pipe, in_: &[VkImageView; 4], sm: &[VkSampler; 4], o0: VkImageView, o1: VkImageView, pc: *const c_void, w: u32, h: u32) {
    let mut ii = [VkDescriptorImageInfo::default(); 6];
    let mut wr = [VkWriteDescriptorSet::default(); 6];
    for i in 0..6 {
        ii[i] = if i < 4 {
            VkDescriptorImageInfo { sampler: sm[i], imageView: if in_[i].is_null() { in_[0] } else { in_[i] }, imageLayout: VK_IMAGE_LAYOUT_GENERAL }
        } else {
            VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: if i == 4 || o1.is_null() { o0 } else { o1 }, imageLayout: VK_IMAGE_LAYOUT_GENERAL }
        };
        wr[i] = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstBinding: i as u32,
            dstArrayElement: 0,
            descriptorCount: 1,
            descriptorType: if i < 4 { VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER } else { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE },
            pImageInfo: &ii[i],
            ..Default::default()
        };
    }
    vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, st.p[pipe as usize]);
    vka::vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, st.lay, 0, 6, wr.as_ptr());
    vka::vkCmdPushConstants(cb, st.lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, 128, pc);
    vka::vkCmdDispatch(cb, (w + 7) / 8, (h + 7) / 8, 1);
    // recorded between the game's dispatches: the next dispatch pushes again
    crate::gfx::draw::invalidate();
    barrier!(cb, line!());
}

/// The upscalers, one evaluation. Returns the mode done (3, or 2 when GSR 2 lacks depth or motion), 0
/// when it was not done and the caller blits.
///
/// # Safety
/// The replay's thread, recording into `cb`; `o`, `s` and `d` are the replay's.
unsafe fn dl_run(
    cb: VkCommandBuffer,
    o: &Dlss,
    mut mode: c_int,
    s: *mut Img,
    sl: u32,
    sfmt: VkFormat,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    d: *mut Img,
    dl: u32,
    enc: c_int,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
    tx: Option<&Taa>,
) -> c_int {
    if mode < 2 || mode > 3 || !st().ready() {
        return 0;
    }
    // SAFETY: the replay's images.
    if unsafe { (*d).f.kind != 0 } {
        vred_once!("DLSS stand-in: an integer or depth output (VkFormat {}): the bilinear path instead", unsafe { (*d).f.vk });
        return 0;
    }
    if !st().blit_dst_ok(d) {
        return 0;
    }
    let cv = src_view(s, sl, VK_IMAGE_ASPECT_COLOR_BIT, sfmt);
    if cv.is_null() {
        vred_once!("DLSS stand-in: no sampled view of the input colour (VkFormat {}): the bilinear blit instead", unsafe { (*s).f.vk });
        return 0;
    }
    let sharp = sharpness(vka_envf!("DM_VK_DLSS_SHARP", 15));
    // the game's TAA: the jitter taken from its projection is the other way round
    let jdef = if tx.is_some() { -1.0 } else { 1.0 };
    let (jsx, jsy) = (jdef, jdef);
    let jx = o.jitter[0] * jsx;
    let jy = o.jitter[1] * jsy;
    let mut how = "";
    let fused = tx.is_some() && mode == 3;
    // TAA always covers the full output; only the exact RCAS storage format can bypass the conversion blit
    let mut direct = VkImageView::NULL;
    if fused && enc == 0 && dl == 0 && unsafe { (*d).f.vk } == VK_FORMAT_R16G16B16A16_SFLOAT && unsafe { (*d).usage } & VK_IMAGE_USAGE_STORAGE_BIT != 0 {
        direct = vka::vka_view(d, unsafe { (*d).f.vk }, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, null());
    }
    if mode == 3 {
        let di = match tx {
            Some(tx) => tx.depth,
            None if o.tex[DLSS_DEPTH].is_null() => null_mut(),
            None => vka::vka_tex_get(o.tex[DLSS_DEPTH], cb),
        };
        let mi = if tx.is_none() && !o.tex[DLSS_MOTION].is_null() { vka::vka_tex_get(o.tex[DLSS_MOTION], cb) } else { null_mut() };
        let mut dlv = 0;
        let mut mlv = 0;
        let dv = if !di.is_null() && unsafe { (*di).aspect } & VK_IMAGE_ASPECT_DEPTH_BIT != 0 && img_lv(di, &mut dlv) {
            src_view(di, dlv, VK_IMAGE_ASPECT_DEPTH_BIT, 0)
        } else {
            VkImageView::NULL
        };
        let mv = if !mi.is_null() && unsafe { (*mi).aspect } & VK_IMAGE_ASPECT_COLOR_BIT != 0 && img_lv(mi, &mut mlv) {
            src_view(mi, mlv, VK_IMAGE_ASPECT_COLOR_BIT, 0)
        } else {
            VkImageView::NULL
        };
        if dv.is_null() || (mv.is_null() && !fused) {
            vred_once!(
                "DLSS stand-in: GSR2 without a sampled depth ({}) or motion ({}) image: FSR 1 instead",
                if dv.is_null() { "none" } else { "ok" },
                if mv.is_null() { "none" } else { "ok" }
            );
            mode = 2;
        } else {
            let st = st();
            if o.base[DLSS_DEPTH][0] != 0 || o.base[DLSS_DEPTH][1] != 0 || o.base[DLSS_MOTION][0] != 0 || o.base[DLSS_MOTION][1] != 0 {
                vred_once!("DLSS stand-in: depth / motion rectangles away from the origin: read from the origin");
            }
            let mut f = 0;
            if wimg_get(cb, &mut st.ycc, iw as u32, ih as u32) == Got::Failed || wimg_get(cb, &mut st.mdc, iw as u32, ih as u32) == Got::Failed {
                return 0;
            }
            for k in 0..2 {
                if !take(wimg_get(cb, &mut st.mda[k], iw as u32, ih as u32), &mut f) {
                    return 0;
                }
                if !take(wimg_get(cb, &mut st.luma[k], iw as u32, ih as u32), &mut f) {
                    return 0;
                }
                if !take(wimg_get(cb, &mut st.h[k], ow as u32, oh as u32), &mut f) {
                    return 0;
                }
            }
            if wimg_get(cb, &mut st.e, ow as u32, oh as u32) == Got::Failed || (direct.is_null() && wimg_get(cb, &mut st.r, ow as u32, oh as u32) == Got::Failed) {
                return 0;
            }
            if st.lmode != 3 {
                f = 1; // a switch back into GSR2 starts the history again
            }
            barrier!(cb, line!());
            if st.lmode != 3 {
                let (dmv, dmw, dmh) = if mi.is_null() { (0, iw, ih) } else { (unsafe { (*mi).f.vk }, unsafe { (*mi).w as c_int }, unsafe { (*mi).h as c_int }) };
                vlog!(
                    "DLSS stand-in: GSR2 depth VkFormat {} {}x{}, motion VkFormat {} {}x{}, colour VkFormat {} {}x{}, mv scale {:.1} {:.1}, flags {}",
                    unsafe { (*di).f.vk },
                    unsafe { (*di).w },
                    unsafe { (*di).h },
                    dmv,
                    dmw,
                    dmh,
                    unsafe { (*s).f.vk },
                    unsafe { (*s).w },
                    unsafe { (*s).h },
                    o.mv[0],
                    o.mv[1],
                    hex(o.flags)
                );
            }
            let cl = clarity(vka_env!("DM_VK_GSR2_CLARITY", 2));
            let t = &TUNES[cl as usize];
            let sig = signature(t, cl as usize, cl, sharp, jsx, jsy);
            if !same_bits(&sig, &st.lsig) || st.lmode != 3 {
                st.lsig = sig;
                vlog!(
                    "DLSS stand-in: GSR2 3-pass, tune {} (clarity {}; motw {:.2} boxmotw {:.2} bsmov {:.2} hscale {:.2} boxtol {:.2} ramp {:.0}..{:.0} hcr {:.0} sfcap {:.0} vrej {:.2}/{:.2}/{:.2} mvnear {:.0}), RCAS {:.0}, \
                     signs: motion {:+.0}, jitter x {:+.0} y {:+.0}; Kfov {:.2}, min lerp {:.2}, hmin {:.2}",
                    t.name,
                    cl,
                    t.motw,
                    t.boxmotw,
                    t.bsmov,
                    t.hscale,
                    t.boxtol3,
                    t.mlo,
                    t.mhi,
                    t.hcr,
                    t.sfcap,
                    t.vrej,
                    t.vlo,
                    t.vk,
                    t.mvnear,
                    sharp * 100.0,
                    SG,
                    jsx,
                    jsy,
                    KFOV,
                    MINLERP,
                    HMIN
                );
            }
            let mvs = [motion_scale(o.mv[0], iw), motion_scale(o.mv[1], ih)];
            let rst = if o.reset != 0 || f != 0 { 1.0 } else { 0.0 };
            // tx is only there when the pass is fused
            let pc3 = PcConvert::new(iw, ih, sx, sy, mvs, rst, t, tx.map(|tx| (tx.jc, tx.m)));
            if tx.is_some() && st.prev_fused != fused as c_int {
                st.prev_fused = fused as c_int;
                vlog!("TAA GSR2: fused motion {}, direct RCAS {}, output format {} usage {}", fused as c_int, !direct.is_null() as c_int, unsafe { (*d).f.vk }, hex(unsafe { (*d).usage }));
            }
            let m = st.m ^ 1;
            let cin = [dv, cv, mv, dv];
            let ns = [st.ns; 4];
            dpass(cb, st, if fused { Pipe::Reproject } else { Pipe::Gconv }, &cin, &ns, st.ycc.view, st.mda[m as usize].view, (&pc3 as *const PcConvert).cast(), iw as u32, ih as u32);
            let ain = [st.luma[m as usize ^ 1].view, st.mda[m as usize].view, st.ycc.view, st.mda[m as usize ^ 1].view];
            dpass(cb, st, Pipe::Gact, &ain, &ns, st.mdc.view, st.luma[m as usize].view, (&pc3 as *const PcConvert).cast(), iw as u32, ih as u32);
            st.m = m;
            let cur = st.hc ^ 1;
            let pc1 = PcUpscale::new(iw, ih, ow, oh, jx, jy, rst, t);
            let uin = [st.h[st.hc as usize].view, st.mdc.view, st.ycc.view, st.ycc.view];
            let usm = [st.ls, st.ls, st.ns, st.ns];
            dpass(cb, st, Pipe::Gup, &uin, &usm, st.h[cur as usize].view, st.e.view, (&pc1 as *const PcUpscale).cast(), ow as u32, oh as u32);
            st.hc = cur;
            how = "GSR2 3-pass + RCAS";
        }
    }
    if mode == 2 {
        let st = st();
        if wimg_get(cb, &mut st.t, iw as u32, ih as u32) == Got::Failed
            || wimg_get(cb, &mut st.e, ow as u32, oh as u32) == Got::Failed
            || (direct.is_null() && wimg_get(cb, &mut st.r, ow as u32, oh as u32) == Got::Failed)
        {
            return 0;
        }
        barrier!(cb, line!());
        if st.lmode != 2 || st.lsig[8] != UN || st.lsig[7] != sharp || st.lsig[1] != jsx || st.lsig[2] != jsy {
            st.lsig[8] = UN;
            st.lsig[7] = sharp;
            st.lsig[1] = jsx;
            st.lsig[2] = jsy;
            vlog!("DLSS stand-in: FSR 1 (EASU + RCAS {:.0}), un-jitter x{:.2} (jitter signs x {:+.0} y {:+.0})", sharp * 100.0, UN, jsx, jsy);
        }
        let pp = PcPrep::new(iw, ih, sx, sy);
        let pin = [cv, VkImageView::NULL, VkImageView::NULL, VkImageView::NULL];
        let psm = [st.ns; 4];
        dpass(cb, st, Pipe::Prep, &pin, &psm, st.t.view, VkImageView::NULL, (&pp as *const PcPrep).cast(), iw as u32, ih as u32);
        // AMD's FsrEasuCon for the whole work image, its sampling position moved by the frame's jitter
        let pe = PcEasu::new(iw, ih, ow, oh, jx, jy);
        let ein = [st.t.view, VkImageView::NULL, VkImageView::NULL, VkImageView::NULL];
        let esm = [st.ls, st.ns, st.ns, st.ns];
        dpass(cb, st, Pipe::Easu, &ein, &esm, st.e.view, VkImageView::NULL, (&pe as *const PcEasu).cast(), ow as u32, oh as u32);
        how = "FSR 1 EASU + RCAS";
    }
    {
        // RCAS on the scene colour (tonemapped), the tonemap undone, sRGB-encoded for an sRGB output
        let st = st();
        let pr = PcRcas::new(sharp, ow, oh, enc);
        let rin = [st.e.view, VkImageView::NULL, VkImageView::NULL, VkImageView::NULL];
        let rsm = [st.ns; 4];
        dpass(cb, st, Pipe::Rcas, &rin, &rsm, if direct.is_null() { st.r.view } else { direct }, VkImageView::NULL, (&pr as *const PcRcas).cast(), ow as u32, oh as u32);
    }
    if direct.is_null() {
        let bl = VkImageBlit {
            srcSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            srcOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: ow, y: oh, z: 1 }],
            dstSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: dl as u32, baseArrayLayer: 0, layerCount: 1 },
            dstOffsets: [VkOffset3D { x: dx, y: dy, z: 0 }, VkOffset3D { x: dx + ow, y: dy + oh, z: 1 }],
        };
        vka::vkCmdBlitImage(cb, st().r.img, VK_IMAGE_LAYOUT_GENERAL, unsafe { (*d).img }, VK_IMAGE_LAYOUT_GENERAL, 1, &bl, VK_FILTER_NEAREST);
        barrier!(cb, line!());
    }
    let st = st();
    st.lmode = mode;
    st.n += 1;
    if say_now(st.n) {
        vlog!(
            "DLSS stand-in ({}): {}x{} → {}x{}, reset {}, jitter {:.3} {:.3} ({} evaluations)",
            how,
            iw,
            ih,
            ow,
            oh,
            o.reset,
            o.jitter[0],
            o.jitter[1],
            st.n
        );
    }
    mode
}

/// `p_dlss` (nvn_obj.h): the parameters at the time of the call. Only the addresses of the textures are
/// kept here; they go to `vka_tex_get`.
#[repr(C)]
pub struct Dlss {
    pub tex: [*const c_void; 6],
    pub net: u64,
    pub iw: c_int,
    pub ih: c_int,
    pub ow: c_int,
    pub oh: c_int,
    pub base: [[c_int; 2]; 6],
    pub mv: [f32; 2],
    pub jitter: [f32; 2],
    pub pre_exposure: f32,
    pub flags: u32,
    pub reset: u32,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Dlss>() == 152);
    assert!(offset_of!(Dlss, tex) == 0);
    assert!(offset_of!(Dlss, net) == 48);
    assert!(offset_of!(Dlss, iw) == 56);
    assert!(offset_of!(Dlss, oh) == 68);
    assert!(offset_of!(Dlss, base) == 72);
    assert!(offset_of!(Dlss, mv) == 120);
    assert!(offset_of!(Dlss, jitter) == 128);
    assert!(offset_of!(Dlss, pre_exposure) == 136);
    assert!(offset_of!(Dlss, flags) == 140);
    assert!(offset_of!(Dlss, reset) == 144);
};

/// `vka_dl_taa` (vka.h): the game's own TAA compute — the reversed depth, the clip-to-previous-clip
/// matrix in rows and this frame's jitter in NDC.
#[repr(C)]
pub(crate) struct Taa {
    pub(crate) depth: *mut Img,
    pub(crate) m: [f32; 16],
    pub(crate) jc: [f32; 2],
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Taa>() == 80);
    assert!(offset_of!(Taa, depth) == 0);
    assert!(offset_of!(Taa, m) == 8);
    assert!(offset_of!(Taa, jc) == 72);
};

const DLSS_DEPTH: usize = 1;
const DLSS_MOTION: usize = 2;

/// NVN2's DLSS evaluation: mode 2 = FSR 1 with the jitter taken out, 3 = Snapdragon GSR2 3-pass.
///
/// # Safety
/// The replay's thread, recording into `cb` outside a render pass; the pointers are the replay's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_dlss_run(
    cb: VkCommandBuffer,
    o: *const Dlss,
    mode: c_int,
    s: *mut Img,
    sl: u32,
    sfmt: VkFormat,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    d: *mut Img,
    dl: u32,
    enc: c_int,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
) -> c_int {
    // SAFETY: the caller's parameters, on the replay's thread.
    unsafe { dl_run(cb, &*o, mode, s, sl, sfmt, sx, sy, iw, ih, d, dl, enc, dx, dy, ow, oh, None) }
}

/// GSR 2 for a game's own TAA compute (no DLSS evaluation, no motion texture): the colour `s` at the
/// render size, the depth and the reprojection in `tx`, the whole of `d` as output.
///
/// # Safety
/// The replay's thread, recording into `cb` outside a render pass; the pointers are the replay's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_dlss_taa(cb: VkCommandBuffer, o: *const Dlss, s: *mut Img, sl: u32, sfmt: VkFormat, iw: c_int, ih: c_int, d: *mut Img, dl: u32, enc: c_int, tx: *const Taa) -> c_int {
    // the Upscaler row's FSR 1 (the colour alone: no temporal part) or GSR2
    let m = if vka_env!("DM_VK_DLSS", 3) == 2 { 2 } else { 3 };
    // SAFETY: the caller's parameters, on the replay's thread.
    let done = unsafe {
        dl_run(
            cb,
            &*o,
            m,
            s,
            sl,
            sfmt,
            0,
            0,
            iw,
            ih,
            d,
            dl,
            enc,
            0,
            0,
            (*d).w as c_int,
            (*d).h as c_int,
            if tx.is_null() { None } else { Some(&*tx) },
        )
    };
    (done == m) as c_int
}

/// The scaling copy: the rectangle `sx, sy, iw x ih` of the colour view `in` (an image of `tw x th`)
/// scaled bilinearly to `ow x oh`, sRGB-encoded when `enc`, into `d`'s rectangle. 0 = not done.
///
/// # Safety
/// The replay's thread, recording into `cb` outside a render pass; the pointers are the replay's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_dlss_scale(
    cb: VkCommandBuffer,
    in_: VkImageView,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    tw: u32,
    th: u32,
    d: *mut Img,
    dl: u32,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
    enc: c_int,
) -> c_int {
    // SAFETY: the replay's thread, recording into cb; d is the replay's.
    unsafe {
        let st = st();
        if in_.is_null() || !st.ready() || (*d).f.kind != 0 || !st.blit_dst_ok(d) || wimg_get(cb, &mut st.r, ow as u32, oh as u32) == Got::Failed {
            return 0;
        }
        barrier!(cb, line!());
        let pc = PcCopy::new(sx, sy, iw, ih, tw, th, ow, oh, enc);
        let sin = [in_, VkImageView::NULL, VkImageView::NULL, VkImageView::NULL];
        let ssm = [st.ls, st.ns, st.ns, st.ns];
        dpass(cb, st, Pipe::Copy, &sin, &ssm, st.r.view, VkImageView::NULL, (&pc as *const PcCopy).cast(), ow as u32, oh as u32);
        let bl = VkImageBlit {
            srcSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            srcOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: ow, y: oh, z: 1 }],
            dstSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: dl as u32, baseArrayLayer: 0, layerCount: 1 },
            dstOffsets: [VkOffset3D { x: dx, y: dy, z: 0 }, VkOffset3D { x: dx + ow, y: dy + oh, z: 1 }],
        };
        vka::vkCmdBlitImage(cb, st.r.img, VK_IMAGE_LAYOUT_GENERAL, (*d).img, VK_IMAGE_LAYOUT_GENERAL, 1, &bl, VK_FILTER_NEAREST);
        barrier!(cb, line!());
        1
    }
}

/// The stand-in's pipelines are made (`vka_dlss_scale` can run).
#[unsafe(no_mangle)]
pub extern "C" fn vka_dlss_ready() -> c_int {
    // SAFETY: the replay's thread.
    unsafe { st().ready() as c_int }
}
