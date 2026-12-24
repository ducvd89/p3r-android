//! A pipeline's whole description (`vka_pso.c`, `pstate` and `pstate_fill`).
//!
//! [`State`] is a large structure whose members point at one another: the specialization infos point at
//! the map entries and the values beside them, and the create infos point at the state arrays. It is
//! filled in place and never moves afterwards, so [`State::fill`] hands out a [`Pin`].
//!
//! The rules that do not need the driver are here as plain functions and tested: the format's class,
//! the retyped outputs' masks, the stage order and the last pre-rasterization stage, the static vertex
//! input's three lists and the dynamic states' order.

use super::key::GKey;
use crate::gfx::shader::types::{Shader, NSTAGE};
use crate::gfx::vk::*;
#[cfg(all(target_os = "android", not(test)))]
use super::layout::Layout;
#[cfg(all(target_os = "android", not(test)))]
use super::zonly;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vka;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::shader::types::TexKey;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::c_void;
#[cfg(all(target_os = "android", not(test)))]
use std::pin::Pin;

/// `VKA_FS_RETYPE`: `fs_variant` beyond the library's pixel `DMSH_VK_MOD_*`.
pub const FS_RETYPE: u8 = 4;
/// `DMSH_VK_MOD_BASE`.
pub const MOD_BASE: i32 = 0;
/// `DMSH_VK_MOD_UINT`: every colour output as the unsigned integer vector of its bits.
pub const MOD_UINT: u8 = 1;
/// `DMSH_VK_MOD_UINT_MIXED`: only `uint_mask`'s targets as unsigned integers.
pub const MOD_UINT_MIXED: u8 = 2;
/// `DMSH_VK_F_GL_DEPTH`: the entry has the `DMSH_VK_SPEC_GL_DEPTH` constant.
#[cfg(all(target_os = "android", not(test)))]
const F_GL_DEPTH: u16 = 1024;
/// `DMSH_VK_F_ALPHA_TEST`: the entry has the `DMSH_VK_SPEC_ALPHA_FUNC` constant.
#[cfg(all(target_os = "android", not(test)))]
const F_ALPHA_TEST: u16 = 2048;
/// `DMSH_VK_F_SUBGROUP`.
#[cfg(all(target_os = "android", not(test)))]
const F_SUBGROUP: u16 = 4;
/// `DMSH_VK_SPEC_GL_DEPTH`.
#[cfg(all(target_os = "android", not(test)))]
const SPEC_GL_DEPTH: u32 = 0;
/// `DMSH_VK_SPEC_ALPHA_FUNC`.
#[cfg(all(target_os = "android", not(test)))]
const SPEC_ALPHA_FUNC: u32 = 1;
/// `DMSH_VK_TYPE_FLOAT`.
const TYPE_FLOAT: u16 = 0;

/// The stages a graphics pipeline is made from, in the C's order: vertex, tess control, tess
/// evaluation, geometry, fragment. An index into `sh`, which is by NVN stage.
pub const ORDER: [usize; 5] = [0, 3, 4, 2, 1];

/// The last pre-rasterization stage present, as an index into [`ORDER`]'s first four; -1 when there is
/// none. The GL depth constant goes on this stage only. `present` is one bit per stage of `ORDER`.
pub fn last_pre(present: &[bool; 4]) -> i8 {
    let mut last = usize::MAX;
    for (i, &p) in present.iter().enumerate() {
        if p {
            last = i;
        }
    }
    if last == usize::MAX {
        -1
    } else {
        ORDER[last] as i8
    }
}

/// The colour formats' class for the colour outputs: 1 UINT, 2 SINT, 0 the rest (float, normalized,
/// scaled). `vkf_int_class`'s table is the UINT formats of the core 1.0 set and each one's SINT twin.
const INT_FORMATS: [u16; 21] = [13, 20, 27, 34, 41, 48, 55, 62, 68, 74, 81, 88, 95, 98, 101, 104, 107, 110, 113, 116, 119];

/// `vkf_int_class`: 1 UINT, 2 SINT, 0 the rest.
pub fn int_class(f: u32) -> u32 {
    for &u in &INT_FORMATS {
        if f == u as u32 {
            return 1;
        }
        if f == u as u32 + 1 {
            return 2;
        }
    }
    0
}

/// `fout_masks`: the pixel shader's float outputs (of `fout_types`) that it writes (`fout_mask`) into
/// UINT / SINT attachments of the key, as a mask of the unsigned and of the signed ones.
pub fn retyped_outs(fout_mask: u8, fout_types: u16, k: &GKey) -> (u32, u32) {
    let mut um = 0;
    let mut sm = 0;
    for i in 0..k.ncolor.min(8) {
        let c = int_class(k.cfmt[i as usize]);
        if c != 0 && fout_mask >> i & 1 != 0 && fout_types >> (2 * i) & 3 == TYPE_FLOAT {
            if c == 1 {
                um |= 1 << i;
            } else {
                sm |= 1 << i;
            }
        }
    }
    (um, sm)
}

/// The static vertex input's three lists: the attributes, the bindings and the divisors of the
/// bindings whose divisor is above 1. Empty unless `k.vin_static`.
pub fn vertex_input(k: &GKey) -> (Vec<VkVertexInputAttributeDescription>, Vec<VkVertexInputBindingDescription>, Vec<VkVertexInputBindingDivisorDescription>) {
    let mut va = Vec::new();
    let mut vb = Vec::new();
    let mut vd = Vec::new();
    if k.vin_static != 0 {
        for (i, a) in k.va.iter().enumerate() {
            if a.used != 0 {
                va.push(VkVertexInputAttributeDescription { location: i as u32, binding: a.binding.into(), format: a.fmt as i32, offset: a.offset });
            }
        }
        for (i, b) in k.vb.iter().enumerate() {
            if b.used != 0 {
                vb.push(VkVertexInputBindingDescription {
                    binding: i as u32,
                    stride: b.stride,
                    inputRate: if b.divisor != 0 { VK_VERTEX_INPUT_RATE_INSTANCE } else { VK_VERTEX_INPUT_RATE_VERTEX },
                });
                if b.divisor > 1 {
                    vd.push(VkVertexInputBindingDivisorDescription { binding: i as u32, divisor: b.divisor });
                }
            }
        }
    }
    (va, vb, vd)
}

/// The dynamic states a pipeline lists, in the C's order: the twenty it always lists, then the vertex
/// input when it is not static, then the attachment feedback loop when the device has it.
pub fn dynamic_states(vin_static: bool, fb_loop: bool) -> Vec<VkDynamicState> {
    let mut d = vec![
        VK_DYNAMIC_STATE_VIEWPORT,
        VK_DYNAMIC_STATE_SCISSOR,
        VK_DYNAMIC_STATE_CULL_MODE,
        VK_DYNAMIC_STATE_FRONT_FACE,
        VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY,
        VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE,
        VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE,
        VK_DYNAMIC_STATE_DEPTH_COMPARE_OP,
        VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE,
        VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE,
        VK_DYNAMIC_STATE_STENCIL_OP,
        VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK,
        VK_DYNAMIC_STATE_STENCIL_WRITE_MASK,
        VK_DYNAMIC_STATE_STENCIL_REFERENCE,
        VK_DYNAMIC_STATE_DEPTH_BIAS,
        VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE,
        VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE,
        VK_DYNAMIC_STATE_PRIMITIVE_RESTART_ENABLE,
        VK_DYNAMIC_STATE_BLEND_CONSTANTS,
        VK_DYNAMIC_STATE_LINE_WIDTH,
    ];
    if !vin_static {
        d.push(VK_DYNAMIC_STATE_VERTEX_INPUT_EXT);
    }
    if fb_loop {
        d.push(VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT);
    }
    d
}

/// `stage_bit`: the Vulkan stage of an NVN one, 0 for the ones Vulkan has no bit for.
#[cfg(all(target_os = "android", not(test)))]
fn stage_bit(vks: u8) -> VkShaderStageFlagBits {
    match vks {
        0 => VK_SHADER_STAGE_VERTEX_BIT,
        1 => VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
        2 => VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
        3 => VK_SHADER_STAGE_GEOMETRY_BIT,
        4 => VK_SHADER_STAGE_FRAGMENT_BIT,
        5 => VK_SHADER_STAGE_COMPUTE_BIT,
        _ => 0,
    }
}

/// A graphics pipeline's whole create info, built in place: its members point at one another.
#[repr(C)]
pub struct State {
    pub ss: [VkPipelineShaderStageCreateInfo; 5],
    pub ns: u32,
    pub rsg: [VkPipelineShaderStageRequiredSubgroupSizeCreateInfo; 5],
    pub gl_true: VkBool32,
    pub afunc: u32,
    pub me: VkSpecializationMapEntry,
    pub ae: VkSpecializationMapEntry,
    pub spec: VkSpecializationInfo,
    pub aspec: VkSpecializationInfo,
    pub vb: [VkVertexInputBindingDescription; 33],
    pub va: [VkVertexInputAttributeDescription; 32],
    pub vd: [VkVertexInputBindingDivisorDescription; 33],
    pub vds: VkPipelineVertexInputDivisorStateCreateInfo,
    pub vi: VkPipelineVertexInputStateCreateInfo,
    pub ia: VkPipelineInputAssemblyStateCreateInfo,
    pub vp: VkPipelineViewportStateCreateInfo,
    pub rs: VkPipelineRasterizationStateCreateInfo,
    pub ms: VkPipelineMultisampleStateCreateInfo,
    pub ds: VkPipelineDepthStencilStateCreateInfo,
    pub cb: [VkPipelineColorBlendAttachmentState; 8],
    pub bs: VkPipelineColorBlendStateCreateInfo,
    pub dyn_states: [VkDynamicState; 24],
    pub dy: VkPipelineDynamicStateCreateInfo,
    pub cf: [VkFormat; 8],
    pub ri: VkPipelineRenderingCreateInfo,
    pub ci: VkGraphicsPipelineCreateInfo,
    /// The layout's set 0 (the library probe's independent-sets layout).
    pub set0: VkDescriptorSetLayout,
    pub sh: [*mut Shader; NSTAGE],
}

impl State {
    /// As `memset` leaves it: every `sType` from its `Default`, the rest zero.
    #[cfg(all(target_os = "android", not(test)))]
    fn zero() -> State {
        State {
            ss: [VkPipelineShaderStageCreateInfo::default(); 5],
            ns: 0,
            rsg: [VkPipelineShaderStageRequiredSubgroupSizeCreateInfo::default(); 5],
            gl_true: 0,
            afunc: 0,
            me: VkSpecializationMapEntry::default(),
            ae: VkSpecializationMapEntry::default(),
            spec: VkSpecializationInfo::default(),
            aspec: VkSpecializationInfo::default(),
            vb: [VkVertexInputBindingDescription::default(); 33],
            va: [VkVertexInputAttributeDescription::default(); 32],
            vd: [VkVertexInputBindingDivisorDescription::default(); 33],
            vds: VkPipelineVertexInputDivisorStateCreateInfo::default(),
            vi: VkPipelineVertexInputStateCreateInfo::default(),
            ia: VkPipelineInputAssemblyStateCreateInfo::default(),
            vp: VkPipelineViewportStateCreateInfo::default(),
            rs: VkPipelineRasterizationStateCreateInfo::default(),
            ms: VkPipelineMultisampleStateCreateInfo::default(),
            ds: VkPipelineDepthStencilStateCreateInfo::default(),
            cb: [VkPipelineColorBlendAttachmentState::default(); 8],
            bs: VkPipelineColorBlendStateCreateInfo::default(),
            dyn_states: [0; 24],
            dy: VkPipelineDynamicStateCreateInfo::default(),
            cf: [0; 8],
            ri: VkPipelineRenderingCreateInfo::default(),
            ci: VkGraphicsPipelineCreateInfo::default(),
            set0: VkDescriptorSetLayout::NULL,
            sh: [std::ptr::null_mut(); NSTAGE],
        }
    }

    /// `pstate_fill`: the whole description of a pipeline of these stages, this layout and this key.
    /// None: a stage's module is missing (logged by `vka_shader_module`), and the pipeline is not made.
    ///
    /// # Safety
    /// `sh`'s shaders live as long as the process, as every pipeline here does.
    #[cfg(all(target_os = "android", not(test)))]
    pub unsafe fn fill(sh: &[*mut Shader; NSTAGE], lay: &Layout, k: &GKey) -> Option<Pin<Box<State>>> {
        let mut b = Box::new(State::zero());
        let p = &mut *b;
        p.sh = *sh;
        let mut present = [false; 4];
        for (i, &o) in ORDER.iter().take(4).enumerate() {
            present[i] = !sh[o].is_null();
        }
        let last = last_pre(&present);
        p.gl_true = VK_TRUE;
        p.me = VkSpecializationMapEntry { constantID: SPEC_GL_DEPTH, offset: 0, size: std::mem::size_of::<VkBool32>() };
        p.afunc = k.alpha_func.into();
        p.ae = VkSpecializationMapEntry { constantID: SPEC_ALPHA_FUNC, offset: 0, size: std::mem::size_of::<u32>() };
        // The pointers below are taken from the boxed state, which never moves again.
        p.spec = VkSpecializationInfo { mapEntryCount: 1, pMapEntries: &raw const p.me, dataSize: std::mem::size_of_val(&p.gl_true), pData: &raw const p.gl_true as *const c_void };
        p.aspec = VkSpecializationInfo { mapEntryCount: 1, pMapEntries: &raw const p.ae, dataSize: std::mem::size_of_val(&p.afunc), pData: &raw const p.afunc as *const c_void };
        // SAFETY: the device is up.
        let v = unsafe { crate::gfx::vka::v() };
        for &o in &ORDER {
            let Some(s) = sh[o].as_mut() else { continue };
            let e = unsafe { &*s.e };
            let fs = o == 1;
            let gl = k.gl_depth != 0 && o as i8 == last && e.flags & F_GL_DEPTH != 0;
            let (mut fu, mut fsm) = (0, 0);
            if fs && k.fs_variant == FS_RETYPE {
                (fu, fsm) = retyped_outs(e.fout_mask, e.fout_types, k);
            }
            let variant = if fs { k.fs_variant } else { MOD_BASE as u8 };
            let mut mod_ = if o == 0 && (k.vin_u | k.vin_s) != 0 {
                crate::gfx::shader::modules::vin_module(s, k.vin_u, k.vin_s)
            } else if fs && k.fs_variant == FS_RETYPE {
                if fu | fsm != 0 {
                    crate::gfx::shader::modules::fout_module(s, fu, fsm)
                } else {
                    crate::gfx::shader::modules::module(s, MOD_BASE)
                }
            } else {
                crate::gfx::shader::modules::module(s, variant.into())
            };
            // The pixel shader's inputs the geometry shader does not write, added. The geometry claim
            // module is gone: the claim is always 0.
            if !mod_.is_null() && o == 2 && !sh[1].is_null() {
                let lm = crate::gfx::shader::modules::gs_link_module(s, sh[0], sh[1]);
                if !lm.is_null() {
                    mod_ = lm;
                }
            }
            if mod_.is_null() {
                return None;
            }
            // Float textures and images bound to integer texture views: the module above with them
            // retyped.
            let rg = crate::gfx::shader::modules::tex_range(s) as usize;
            if rg < 5 && (k.tex_u[rg] | k.tex_s[rg]) != 0 {
                let tk = TexKey {
                    variant: if fs {
                        if k.fs_variant == FS_RETYPE {
                            MOD_BASE
                        } else {
                            variant.into()
                        }
                    } else {
                        MOD_BASE
                    },
                    vin_u: if o == 0 { k.vin_u } else { 0 },
                    vin_s: if o == 0 { k.vin_s } else { 0 },
                    fout_u: fu,
                    fout_s: fsm,
                    tex_u: k.tex_u[rg],
                    tex_s: k.tex_s[rg],
                };
                let t = crate::gfx::shader::modules::tex_module(s, &tk);
                if !t.is_null() {
                    mod_ = t;
                } else {
                    pvred_once!(
                        "{:016x}: a stage module with its textures retyped was not made: its integer texture views are read as floats",
                        // SAFETY: the shader lives as long as the process.
                        (*s).key
                    );
                }
            }
            // A pixel module that reports its pool reads was given early depth tests where they give
            // the late ones' result; alpha to coverage, or its alpha test on, takes the twin without
            // them.
            if fs {
                mod_ = crate::gfx::shader::pool_reads::pick(mod_, k.a2c != 0, k.alpha_func.into());
            }
            let n = p.ns as usize;
            p.ns += 1;
            p.ss[n] = VkPipelineShaderStageCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                stage: stage_bit(e.stage),
                module: mod_,
                pName: c"main".as_ptr(),
                pSpecializationInfo: if gl {
                    &raw const p.spec
                } else if fs && p.afunc != 0 && e.flags & F_ALPHA_TEST != 0 {
                    &raw const p.aspec
                } else {
                    std::ptr::null()
                },
                ..Default::default()
            };
            // Subgroup shaders of a stage whose size the device varies: pinned to the library's.
            let pin = if e.flags & F_SUBGROUP != 0 { crate::gfx::shader::modules::sg_pin(e.stage.into()) } else { 0 };
            if pin != 0 {
                p.rsg[n] = VkPipelineShaderStageRequiredSubgroupSizeCreateInfo {
                    sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO,
                    requiredSubgroupSize: pin,
                    ..Default::default()
                };
                p.ss[n].pNext = &raw const p.rsg[n] as *const c_void;
            }
        }
        // The lists go into the state itself: the driver reads them long after this call.
        let (va, vb, vd) = vertex_input(k);
        p.va[..va.len()].copy_from_slice(&va);
        p.vb[..vb.len()].copy_from_slice(&vb);
        p.vd[..vd.len()].copy_from_slice(&vd);
        p.vds = VkPipelineVertexInputDivisorStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_DIVISOR_STATE_CREATE_INFO,
            vertexBindingDivisorCount: vd.len() as u32,
            pVertexBindingDivisors: p.vd.as_ptr(),
            ..Default::default()
        };
        p.vi = VkPipelineVertexInputStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            pNext: if !vd.is_empty() { &raw const p.vds as *const c_void } else { std::ptr::null() },
            vertexBindingDescriptionCount: vb.len() as u32,
            pVertexBindingDescriptions: p.vb.as_ptr(),
            vertexAttributeDescriptionCount: va.len() as u32,
            pVertexAttributeDescriptions: p.va.as_ptr(),
            ..Default::default()
        };
        p.ia = VkPipelineInputAssemblyStateCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, topology: k.topo.into(), ..Default::default() };
        // One viewport, as nvn_mtl.m draws.
        p.vp = VkPipelineViewportStateCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, viewportCount: 1, scissorCount: 1, ..Default::default() };
        p.rs = VkPipelineRasterizationStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
            depthClampEnable: (k.depth_clamp != 0 && v.depth_clamp != 0) as VkBool32,
            polygonMode: k.poly_mode.into(),
            lineWidth: 1.0,
            ..Default::default()
        };
        p.ms = VkPipelineMultisampleStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            rasterizationSamples: if k.samples != 0 { k.samples.into() } else { 1 },
            alphaToCoverageEnable: k.a2c.into(),
            ..Default::default()
        };
        p.ds = VkPipelineDepthStencilStateCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, maxDepthBounds: 1.0, ..Default::default() };
        for i in 0..k.ncolor as usize {
            let a = &k.att[i];
            p.cb[i] = VkPipelineColorBlendAttachmentState {
                blendEnable: a.en.into(),
                srcColorBlendFactor: a.src.into(),
                dstColorBlendFactor: a.dst.into(),
                colorBlendOp: a.op.into(),
                srcAlphaBlendFactor: a.srca.into(),
                dstAlphaBlendFactor: a.dsta.into(),
                alphaBlendOp: a.opa.into(),
                colorWriteMask: a.mask.into(),
            };
        }
        // DM_VK_DEPTH_ONLY_BLEND: on Qualcomm's own driver before 512.800 a draw that writes no colour
        // channel gets wrong pixel shader inputs, so its fixed-point targets are written through blend
        // ZERO, ONE. The edited p.cb is what the fragment output library is keyed on.
        if !sh[1].is_null() && k.ncolor != 0 && k.logic_en == 0 && v.qcom_old != 0 {
            let mut m = [0u8; 8];
            let mut written = 0u8;
            for i in 0..k.ncolor.min(8) as usize {
                m[i] = k.att[i].mask;
                written |= m[i];
            }
            if written == 0 {
                // SAFETY: the shader lives as long as the process.
                let fe = unsafe { &*(*sh[1]).e };
                let fo = fe.fout_mask as u32 & zonly::float_outs(fe.fout_types as u32, if k.fs_variant == MOD_UINT_MIXED { fe.uint_mask as u32 } else { 0 }, k.fs_variant == MOD_UINT);
                // The format query only for a pipeline that writes no colour, and only for the targets
                // the rule could take.
                let mut bl = 0u32;
                for i in 0..k.ncolor.min(8) as usize {
                    if k.cfmt[i] == 0 || fo >> i & 1 == 0 || !zonly::fixed(k.cfmt[i]) {
                        continue;
                    }
                    let mut fp = VkFormatProperties::default();
                    // SAFETY: the device is up and `fp` is this call's out parameter.
                    unsafe { vka::vkGetPhysicalDeviceFormatProperties(v.pd, k.cfmt[i] as i32, &mut fp) };
                    if fp.optimalTilingFeatures & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT != 0 {
                        bl |= 1 << i;
                    }
                }
                let w = zonly::targets(&k.cfmt[..k.ncolor.min(8) as usize], &m, fo, bl);
                for i in 0..k.ncolor.min(8) as usize {
                    if w >> i & 1 != 0 {
                        p.cb[i] = VkPipelineColorBlendAttachmentState {
                            blendEnable: VK_TRUE,
                            srcColorBlendFactor: VK_BLEND_FACTOR_ZERO,
                            dstColorBlendFactor: VK_BLEND_FACTOR_ONE,
                            colorBlendOp: VK_BLEND_OP_ADD,
                            srcAlphaBlendFactor: VK_BLEND_FACTOR_ZERO,
                            dstAlphaBlendFactor: VK_BLEND_FACTOR_ONE,
                            alphaBlendOp: VK_BLEND_OP_ADD,
                            colorWriteMask: 0xf,
                        };
                    }
                }
                // SAFETY: the shader lives as long as the process.
                let key = unsafe { (*sh[1]).key };
                static NW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                static NN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if w != 0 {
                    if NW.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                        pvlog!("depth-only blend: pixel shader {key:016x} writes no colour: targets {w:#x} written through blend ZERO, ONE (DM_VK_DEPTH_ONLY_BLEND)");
                    }
                } else if NN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                    pvlog!("depth-only blend: pixel shader {key:016x} writes no colour and has no fixed-point target it writes: drawn as asked");
                }
            }
        }
        p.bs = VkPipelineColorBlendStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            logicOpEnable: k.logic_en.into(),
            logicOp: k.logic_op.into(),
            attachmentCount: k.ncolor.into(),
            pAttachments: p.cb.as_ptr(),
            ..Default::default()
        };
        let dyns = dynamic_states(k.vin_static != 0, v.fb_loop != 0);
        p.dyn_states[..dyns.len()].copy_from_slice(&dyns);
        p.dy = VkPipelineDynamicStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
            dynamicStateCount: dyns.len() as u32,
            pDynamicStates: p.dyn_states.as_ptr(),
            ..Default::default()
        };
        for i in 0..k.ncolor as usize {
            p.cf[i] = k.cfmt[i] as i32;
        }
        p.ri = VkPipelineRenderingCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            colorAttachmentCount: k.ncolor.into(),
            pColorAttachmentFormats: p.cf.as_ptr(),
            depthAttachmentFormat: k.dfmt as i32,
            stencilAttachmentFormat: k.sfmt as i32,
            ..Default::default()
        };
        p.ci = VkGraphicsPipelineCreateInfo {
            sType: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            pNext: &raw const p.ri as *const c_void,
            stageCount: p.ns,
            pStages: p.ss.as_ptr(),
            pVertexInputState: &raw const p.vi,
            pInputAssemblyState: &raw const p.ia,
            pViewportState: &raw const p.vp,
            pRasterizationState: &raw const p.rs,
            pMultisampleState: &raw const p.ms,
            pDepthStencilState: &raw const p.ds,
            pColorBlendState: &raw const p.bs,
            pDynamicState: &raw const p.dy,
            layout: lay.layout,
            ..Default::default()
        };
        p.set0 = lay.set0;
        Some(Pin::new_unchecked(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::pso::key::{Va, Vb};
    use crate::gfx::shader_lib::Entry;

    fn _entry() -> Entry {
        Entry {
            key: 0,
            vin_types: 0,
            stage: 0,
            mod_count: 0,
            flags: 0,
            module: 0,
            bind: 0,
            bind_count: 0,
            fout_types: 0,
            local: [0; 3],
            fout_mask: 0,
            uint_mask: 0,
            shared: 0,
            c1_off: 0,
            c1_len: 0,
            vin_mask: 0,
            c1_off_hi: 0,
            reserved: 0,
        }
    }

    #[test]
    fn the_stage_order_is_the_c_one() {
        assert_eq!(ORDER, [0, 3, 4, 2, 1]);
    }

    #[test]
    fn the_last_pre_raster_stage_is_the_last_present_of_the_first_four() {
        assert_eq!(last_pre(&[false; 4]), -1);
        // The four are vertex, tess control, tess evaluation and geometry, in that order: the answer is
        // the stage number of the last one present, not its position.
        assert_eq!(last_pre(&[true, false, false, false]), 0);
        assert_eq!(last_pre(&[false, true, false, false]), 3);
        assert_eq!(last_pre(&[false, false, true, false]), 4);
        assert_eq!(last_pre(&[false, false, false, true]), 2);
        // The fragment stage is not among the four, so it is never the last one.
        assert_eq!(last_pre(&[true, false, false, true]), 2);
        assert_eq!(last_pre(&[true, true, true, true]), 2);
    }

    #[test]
    fn int_class_is_the_formats_class() {
        // The UINT formats of the table and their SINT twins.
        assert_eq!(int_class(13), 1);
        assert_eq!(int_class(14), 2);
        assert_eq!(int_class(119), 1);
        assert_eq!(int_class(120), 2);
        // Nothing else.
        assert_eq!(int_class(0), 0);
        assert_eq!(int_class(1), 0);
        assert_eq!(int_class(12), 0);
        assert_eq!(int_class(15), 0);
        assert_eq!(int_class(121), 0);
    }

    #[test]
    fn retyped_outs_are_the_float_outputs_of_integer_targets() {
        let mut k = GKey::ZERO;
        k.ncolor = 3;
        k.cfmt = [13, 14, 22, 0, 0, 0, 0, 0];
        // Target 0 is UINT and written, target 1 is SINT and written, target 2 is not an integer.
        assert_eq!(retyped_outs(0b011, TYPE_FLOAT, &k), (1, 2));
        // Not written: nothing retyped.
        assert_eq!(retyped_outs(0b000, TYPE_FLOAT, &k), (0, 0));
        // `fout_types` 1: target 0 is SINT, not float, so it is not retyped; target 1 is float.
        assert_eq!(retyped_outs(0b011, 1, &k), (0, 2));
        // Only the first 8 targets count.
        let mut k8 = GKey::ZERO;
        k8.ncolor = 8;
        k8.cfmt = [13; 8];
        assert_eq!(retyped_outs(0xff, TYPE_FLOAT, &k8), (0xff, 0));
    }

    #[test]
    fn the_static_vertex_input_is_three_lists() {
        let mut k = GKey::ZERO;
        // Nothing static: all three empty.
        let (va, vb, vd) = vertex_input(&k);
        assert!(va.is_empty() && vb.is_empty() && vd.is_empty());
        k.vin_static = 1;
        k.va[7] = Va { fmt: 9, offset: 128, binding: 3, used: 1, pad: [0; 2] };
        k.vb[0] = Vb { stride: 16, divisor: 0, used: 1, pad: [0; 3] };
        k.vb[1] = Vb { stride: 32, divisor: 2, used: 1, pad: [0; 3] };
        let (va, vb, vd) = vertex_input(&k);
        assert_eq!(va.len(), 1);
        assert_eq!(va[0].location, 7);
        assert_eq!(va[0].binding, 3);
        assert_eq!(va[0].format, 9);
        assert_eq!(va[0].offset, 128);
        assert_eq!(vb.len(), 2);
        assert_eq!(vb[0].inputRate, VK_VERTEX_INPUT_RATE_VERTEX);
        assert_eq!(vb[1].inputRate, VK_VERTEX_INPUT_RATE_INSTANCE);
        // Only a divisor above 1 is listed.
        assert_eq!(vd.len(), 1);
        assert_eq!(vd[0].binding, 1);
        assert_eq!(vd[0].divisor, 2);
    }

    #[test]
    fn the_dynamic_states_are_in_the_c_s_order() {
        let d = dynamic_states(true, false);
        assert_eq!(d.len(), 20);
        assert_eq!(d[0], VK_DYNAMIC_STATE_VIEWPORT);
        assert_eq!(d[19], VK_DYNAMIC_STATE_LINE_WIDTH);
        // The vertex input is dynamic only when the input is not static.
        let d = dynamic_states(false, false);
        assert_eq!(d.len(), 21);
        assert_eq!(d[20], VK_DYNAMIC_STATE_VERTEX_INPUT_EXT);
        // And the feedback loop is last of all.
        let d = dynamic_states(false, true);
        assert_eq!(d.len(), 22);
        assert_eq!(d[21], VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT);
        let d = dynamic_states(true, true);
        assert_eq!(d.len(), 21);
        assert_eq!(d[20], VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT);
    }

    #[test]
    fn the_retype_variants_are_the_c_s_numbers() {
        assert_eq!(FS_RETYPE, 4);
        assert_eq!(MOD_BASE, 0);
        assert_eq!(MOD_UINT, 1);
        assert_eq!(MOD_UINT_MIXED, 2);
    }

    #[test]
    #[cfg(all(target_os = "android", not(test)))]
    fn the_state_is_zeroed_like_a_memset() {
        let s = State::zero();
        assert_eq!(s.ns, 0);
        assert_eq!(s.ss[0].sType, VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO);
        assert_eq!(s.ci.sType, VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO);
        assert_eq!(s.ri.sType, VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO);
        assert!(s.sh.iter().all(|p| p.is_null()));
    }
}
