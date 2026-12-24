//! Walks, shaders and writes for the tests of `push`, `images` and `hazard`.

use crate::gfx::bind::{Res, NSTAGE};
use crate::gfx::draw::table::{Walk, Writes};
use crate::gfx::shader::types::Shader;
use crate::gfx::vk::*;
use std::ptr::addr_of;

pub fn res(what: u8, desc: VkDescriptorType, tid: i32) -> Res {
    Res { what, desc: desc as u8, flags: 0, dim: 1, binding: 0, elem: 0, bank: 0, tid, sid: 0, addr: 0, size: 0 }
}

/// A shader of key `key` that stays.
pub fn shader(key: u64) -> *mut Shader {
    Box::into_raw(Box::new(Shader::blank(key, std::ptr::null())))
}

/// Shaders in the stages named, the key the stage's number plus 1.
pub fn stages(at: &[usize]) -> [*mut Shader; NSTAGE] {
    let mut sh = [std::ptr::null_mut(); NSTAGE];
    for &st in at {
        sh[st] = shader(st as u64 + 1);
    }
    sh
}

pub fn walked(w: &mut Walk, st: usize, res: &[Res]) {
    w.r[st][..res.len()].copy_from_slice(res);
    w.n[st] = res.len() as i32;
}

fn entry(x: &mut Writes, k: usize, binding: u32, ty: VkDescriptorType) {
    x.w[k] = VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: binding, descriptorCount: 1, descriptorType: ty, ..Default::default() };
}

pub fn buffer(x: &mut Writes, k: usize, ty: VkDescriptorType, buf: u64, off: u64, range: u64) {
    entry(x, k, k as u32, ty);
    x.bi[k] = VkDescriptorBufferInfo { buffer: VkBuffer(buf), offset: off, range };
    x.w[k].pBufferInfo = addr_of!(x.bi[k]);
}

pub fn image(x: &mut Writes, k: usize, ty: VkDescriptorType, sampler: u64, view: u64) {
    entry(x, k, k as u32, ty);
    x.ii[k] = VkDescriptorImageInfo { sampler: VkSampler(sampler), imageView: VkImageView(view), imageLayout: VK_IMAGE_LAYOUT_GENERAL };
    x.w[k].pImageInfo = addr_of!(x.ii[k]);
}

pub fn texels(x: &mut Writes, k: usize, view: u64) {
    entry(x, k, k as u32, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER);
    x.bv[k] = VkBufferView(view);
    x.w[k].pTexelBufferView = addr_of!(x.bv[k]);
}
