//! FSR 3.1's motion pass. The game's TAA gives FSR 3.1 a depth and its clip-to-previous-clip matrix but
//! no motion image, so one is made from them by `spv/taa_motion.comp`.
//!
//! Its own pipeline, made at the first use and remembered after it; a failure is remembered too and
//! leaves the game's TAA to run.

use super::groups;
use super::setup::{settle, Setup};
use super::super::live::Taa;
use crate::gfx::vk::*;
use crate::gfx::vka;
use crate::vred_once;
use std::ptr::null;

use crate::spv;

spv!(F3_MOTION, "spv/taa_motion.spv");

/// The motion shader's push constants: the matrix's four rows, the render size, this frame's jitter.
/// The rows are the shader's four vec4s, so they are kept as the sixteen floats they are.
#[repr(C)]
struct Pc {
    rows: [f32; 16],
    size: [f32; 2],
    jc: [f32; 2],
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<Pc>() == 80);
};

/// The motion pass's pipeline: the depth as a combined image sampler at binding 0, the motion image as a
/// storage image at binding 4.
pub struct Motion {
    dsl: VkDescriptorSetLayout,
    lay: VkPipelineLayout,
    pipe: VkPipeline,
}

impl Motion {
    /// # Safety
    /// The replay's thread; the device is up.
    unsafe fn try_new() -> Option<Motion> {
        let v = vka::v();
        let mut m = Motion { dsl: VkDescriptorSetLayout::NULL, lay: VkPipelineLayout::NULL, pipe: VkPipeline::NULL };
        let b = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                descriptorCount: 1,
                stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
                pImmutableSamplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 4,
                descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                descriptorCount: 1,
                stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
                pImmutableSamplers: null(),
            },
        ];
        let dci = VkDescriptorSetLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
            bindingCount: 2,
            pBindings: b.as_ptr(),
            ..Default::default()
        };
        let mut r = vka::vkCreateDescriptorSetLayout(v.dev, &dci, null(), &mut m.dsl);
        let pc = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_COMPUTE_BIT, offset: 0, size: 80 };
        let li = VkPipelineLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            setLayoutCount: 1,
            pSetLayouts: &m.dsl,
            pushConstantRangeCount: 1,
            pPushConstantRanges: &pc,
            ..Default::default()
        };
        if r == VK_SUCCESS {
            r = vka::vkCreatePipelineLayout(v.dev, &li, null(), &mut m.lay);
        }
        let bytes = &F3_MOTION.code;
        let mi = VkShaderModuleCreateInfo { sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, codeSize: bytes.len(), pCode: bytes.as_ptr().cast(), ..Default::default() };
        let mut sh = VkShaderModule::NULL;
        if r == VK_SUCCESS {
            r = vka::vkCreateShaderModule(v.dev, &mi, null(), &mut sh);
        }
        let ci = VkComputePipelineCreateInfo {
            sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            stage: VkPipelineShaderStageCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                stage: VK_SHADER_STAGE_COMPUTE_BIT,
                module: sh,
                pName: c"main".as_ptr(),
                ..Default::default()
            },
            layout: m.lay,
            ..Default::default()
        };
        if r == VK_SUCCESS {
            r = vka::vkCreateComputePipelines(v.dev, VkPipelineCache::NULL, 1, &ci, null(), &mut m.pipe);
        }
        if !sh.is_null() {
            vka::vkDestroyShaderModule(v.dev, sh, null());
        }
        if r != VK_SUCCESS {
            vred_once!("FSR 3.1: the motion pass could not be made ({}): the game's TAA runs", r);
            m.free();
            return None;
        }
        Some(m)
    }

    /// A step failed: what was made goes.
    unsafe fn free(&mut self) {
        let v = vka::v();
        if !self.pipe.is_null() {
            vka::vkDestroyPipeline(v.dev, self.pipe, null());
        }
        if !self.lay.is_null() {
            vka::vkDestroyPipelineLayout(v.dev, self.lay, null());
        }
        if !self.dsl.is_null() {
            vka::vkDestroyDescriptorSetLayout(v.dev, self.dsl, null());
        }
        self.pipe = VkPipeline::NULL;
        self.lay = VkPipelineLayout::NULL;
        self.dsl = VkDescriptorSetLayout::NULL;
    }

    /// Record the pass: the depth at binding 0, the motion image at binding 4, the matrix, the size and
    /// the jitter as push constants, 8 x 8 texels per group.
    ///
    /// # Safety
    /// The replay's thread, recording into `cb`; `dep` and `mv` are views of live images of `tx`'s depth
    /// and of the set's motion image.
    pub unsafe fn run(&self, cb: VkCommandBuffer, st: &Setup, dep: VkImageView, mv: VkImageView, tx: &Taa, rw: u32, rh: u32) {
        let pc = Pc { rows: tx.m, size: [rw as f32, rh as f32], jc: tx.jc };
        let ii = [
            VkDescriptorImageInfo { sampler: st.point(), imageView: dep, imageLayout: VK_IMAGE_LAYOUT_GENERAL },
            VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: mv, imageLayout: VK_IMAGE_LAYOUT_GENERAL },
        ];
        let w = [
            VkWriteDescriptorSet {
                sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                dstBinding: 0,
                descriptorCount: 1,
                descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                pImageInfo: &ii[0],
                ..Default::default()
            },
            VkWriteDescriptorSet {
                sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                dstBinding: 4,
                descriptorCount: 1,
                descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                pImageInfo: &ii[1],
                ..Default::default()
            },
        ];
        vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, self.pipe);
        vka::vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, self.lay, 0, 2, w.as_ptr());
        vka::vkCmdPushConstants(cb, self.lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, 80, (&pc as *const Pc).cast());
        vka::vkCmdDispatch(cb, groups(rw, 8), groups(rh, 8), 1);
        settle(cb);
    }
}

/// Whether the motion pass was tried, and with what answer. One attempt only.
pub enum State {
    Untried,
    Failed,
    Ready(Motion),
}

impl State {
    /// The pipeline, made on the first call and remembered after it.
    ///
    /// # Safety
    /// The replay's thread; the device is up.
    pub unsafe fn ready(&mut self) -> bool {
        if let State::Untried = self {
            *self = match Motion::try_new() {
                Some(m) => State::Ready(m),
                None => State::Failed,
            };
        }
        matches!(self, State::Ready(_))
    }

    /// The pipeline, after [`State::ready`] said yes.
    pub fn motion(&self) -> &Motion {
        match self {
            State::Ready(m) => m,
            State::Untried | State::Failed => panic!("FSR 3.1's motion pass is not ready"),
        }
    }
}