//! What the bindings of one draw or dispatch are collected in: each stage's walked results, and the
//! descriptor writes of set 0 made from them. Both live in [`super::Draw`], which is on the heap and never
//! moved: a write's structure points into the arrays beside it.

use crate::gfx::bind::{Res, NSTAGE};
use crate::gfx::vk::*;

/// The most descriptors one draw or dispatch writes: a shader with arrays of texture handles read by
/// record has 256 an array.
pub const DESC_MAX: usize = 4096;

/// Set 0's descriptor writes. Valid as zero bytes.
pub struct Writes {
    pub w: [VkWriteDescriptorSet; DESC_MAX],
    pub bi: [VkDescriptorBufferInfo; DESC_MAX],
    pub ii: [VkDescriptorImageInfo; DESC_MAX],
    pub bv: [VkBufferView; DESC_MAX],
    /// A guest buffer's address (0: another write).
    pub ad: [u64; DESC_MAX],
    /// The shape the shader declares.
    pub dim: [u8; DESC_MAX],
    pub n: usize,
}

/// Each stage's bindings, walked once a draw or dispatch. Valid as zero bytes.
pub struct Walk {
    /// The results of a stage; negative: the walk failed, `why` says how (NUL-terminated).
    pub n: [i32; NSTAGE],
    pub pool: [i32; NSTAGE],
    pub why: [[u8; 200]; NSTAGE],
    /// A stage writes an image that has a texture ID (the fragment stage only when it runs).
    pub has_rw_img: bool,
    pub r: [[Res; DESC_MAX]; NSTAGE],
}

impl Walk {
    /// The walked results of stage `st`, none when its walk failed.
    pub fn results(&self, st: usize) -> &[Res] {
        &self.r[st][..usize::try_from(self.n[st]).unwrap_or(0)]
    }
}
