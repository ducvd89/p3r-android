//! The part of `ResourceManager` the emitters call, by the C#'s method names.

use crate::error::Result;
use crate::resources::ResourceManager;
use crate::types::{Instruction, SamplerType, SetBindingPair, TextureFlags, TextureFormat};

/// The arguments of `GetTextureOrImageBinding` in the C#'s order.
#[derive(Clone, Copy, Debug)]
pub struct TextureBindingRequest {
    pub inst: Instruction,
    pub kind: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureFlags,
    pub cbuf_slot: i32,
    pub handle: i32,
    /// The C#'s default is 1.
    pub array_length: i32,
    pub separate: bool,
}

pub trait Resources {
    fn get_constant_buffer_binding(&mut self, slot: i32) -> Result<i32>;
    /// `LocalMemoryId`: -1 when the shader has none.
    fn local_memory_id(&self) -> i32;
    /// `SharedMemoryId`: -1 when the shader has none.
    fn shared_memory_id(&self) -> i32;
    fn get_texture_or_image_binding(
        &mut self,
        request: TextureBindingRequest,
    ) -> Result<SetBindingPair>;
}

/// The emitters' view of the real resource manager.
impl Resources for ResourceManager<'_> {
    fn get_constant_buffer_binding(&mut self, slot: i32) -> Result<i32> {
        ResourceManager::get_constant_buffer_binding(self, slot)
    }

    fn local_memory_id(&self) -> i32 {
        self.local_memory_id
    }

    fn shared_memory_id(&self) -> i32 {
        self.shared_memory_id
    }

    fn get_texture_or_image_binding(&mut self, r: TextureBindingRequest) -> Result<SetBindingPair> {
        ResourceManager::get_texture_or_image_binding(
            self,
            r.inst,
            r.kind,
            r.format,
            r.flags,
            r.cbuf_slot,
            r.handle,
            r.array_length,
            r.separate,
        )
    }
}
