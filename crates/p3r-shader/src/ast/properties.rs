//! `ShaderProperties` and the definitions it holds. Left out: the Metal-only bounds and bias tables, the mesh layout (not reached) and
//! the two static `GetTextureFormat` helpers, which need the accessor.

use crate::net_map::NetMap;
use crate::types::{
    AggregateType, BufferLayout, SamplerType, SetBindingPair, TextureFormat, TextureUsageFlags,
};

#[derive(Clone, Debug, PartialEq)]
pub struct StructureField {
    pub kind: AggregateType,
    pub name: String,
    pub array_length: i32,
}

impl StructureField {
    pub fn new(kind: AggregateType, name: impl Into<String>, array_length: i32) -> Self {
        Self {
            kind,
            name: name.into(),
            array_length,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StructureType {
    pub fields: Vec<StructureField>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BufferDefinition {
    pub layout: BufferLayout,
    pub set: i32,
    pub binding: i32,
    pub name: String,
    pub kind: StructureType,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextureDefinition {
    pub set: i32,
    pub binding: i32,
    pub array_length: i32,
    pub separate: bool,
    pub name: String,
    pub kind: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureUsageFlags,
}

impl TextureDefinition {
    /// The C#'s four-argument constructor.
    pub fn new(set: i32, binding: i32, name: impl Into<String>, kind: SamplerType) -> Self {
        Self {
            set,
            binding,
            array_length: 1,
            separate: false,
            name: name.into(),
            kind,
            format: TextureFormat::Unknown,
            flags: TextureUsageFlags::None,
        }
    }

    pub fn set_flag(&self, flag: TextureUsageFlags) -> Self {
        Self {
            flags: self.flags | flag,
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryDefinition {
    pub name: String,
    pub kind: AggregateType,
    pub array_length: i32,
    pub zero_init: bool,
}

impl MemoryDefinition {
    pub fn new(name: impl Into<String>, kind: AggregateType) -> Self {
        Self {
            name: name.into(),
            kind,
            array_length: 1,
            zero_init: false,
        }
    }

    pub fn array(name: impl Into<String>, kind: AggregateType, array_length: i32) -> Self {
        Self {
            array_length,
            ..Self::new(name, kind)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharedSpillInfo {
    pub memory_id: i32,
    pub binding: i32,
    pub words: i32,
}

/// The dictionaries are read in their enumeration order (SPIR-V declarations).
#[derive(Clone, Debug, Default)]
pub struct ShaderProperties {
    /// By binding.
    pub constant_buffers: NetMap<i32, BufferDefinition>,
    pub storage_buffers: NetMap<i32, BufferDefinition>,
    /// By set and binding.
    pub textures: NetMap<SetBindingPair, TextureDefinition>,
    pub images: NetMap<SetBindingPair, TextureDefinition>,
    /// By id.
    pub local_memories: NetMap<i32, MemoryDefinition>,
    pub shared_memories: NetMap<i32, MemoryDefinition>,
    pub uses_physical_pointers: bool,
    pub shared_spill: Option<SharedSpillInfo>,
}

impl ShaderProperties {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_or_update_constant_buffer(&mut self, definition: BufferDefinition) {
        self.constant_buffers.insert(definition.binding, definition);
    }

    pub fn add_or_update_storage_buffer(&mut self, definition: BufferDefinition) {
        self.storage_buffers.insert(definition.binding, definition);
    }

    pub fn add_or_update_texture(&mut self, definition: TextureDefinition) {
        let key = SetBindingPair::new(definition.set, definition.binding);
        self.textures.insert(key, definition);
    }

    pub fn add_or_update_image(&mut self, definition: TextureDefinition) {
        let key = SetBindingPair::new(definition.set, definition.binding);
        self.images.insert(key, definition);
    }

    /// Returns the id.
    pub fn add_local_memory(&mut self, definition: MemoryDefinition) -> i32 {
        let id = self.local_memories.len() as i32;
        self.local_memories.insert(id, definition);
        id
    }

    pub fn add_shared_memory(&mut self, definition: MemoryDefinition) -> i32 {
        let id = self.shared_memories.len() as i32;
        self.shared_memories.insert(id, definition);
        id
    }
}
