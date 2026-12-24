//! `ResourceManager`: binding allocation, resource names, texture and image types, and what fills `ShaderProperties`.
//!
//! The Metal-only flags (`UniformBounds`, `BufferImageBias`, `StorageBounds`) are off for this game's jobs (they have `ssbo_align`):
//! setting one is an error, and `note_uniform_read` / `note_buffer_resource` are the no-ops they are with the flags off.

mod info;
mod reservations;

pub use info::{ShaderProgramInfo, program_resources};
pub use reservations::ResourceReservations;

use crate::accessor::Accessor;
use crate::ast::{
    BufferDefinition, MemoryDefinition, ShaderProperties, StructureField, StructureType,
    TextureDefinition,
};
use crate::error::{Error, Result, fail};
use crate::ir::{Function, Ir, OpId};
use crate::net_map::{NetMap, NetSet};
use crate::types::{
    AggregateType, BufferDescriptor, BufferLayout, BufferUsageFlags, InputTopology, Instruction,
    SUPPORT_BUFFER_BINDING, SamplerType, SetBindingPair, ShaderStage, TextureDescriptor,
    TextureFlags, TextureFormat, TextureUsageFlags, constants, texture_handle,
};

// Used when the shader has local or shared memory accesses but the supplied size was 0.
const DEFAULT_LOCAL_MEMORY_SIZE: i32 = 128;
const DEFAULT_SHARED_MEMORY_SIZE: i32 = 4096;

const CB_SLOTS: usize = constants::NX_STORAGE_LENGTHS_BANK as usize + 1;
const SB_SLOTS: usize = 32;
const UNBOUND: SetBindingPair = SetBindingPair {
    set_index: -1,
    binding: -1,
};

const STAGE_PREFIXES: [&str; 6] = ["cp", "vp", "tcp", "tep", "gp", "fp"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextureInfo {
    cbuf_slot: i32,
    handle: i32,
    array_length: i32,
    separate: bool,
    kind: SamplerType,
    format: TextureFormat,
}

#[derive(Clone, Copy, Debug)]
struct TextureMeta {
    set: i32,
    binding: i32,
    accurate_type: bool,
    kind: SamplerType,
    usage_flags: TextureUsageFlags,
}

pub struct ResourceManager<'a> {
    gpu_accessor: &'a Accessor<'a>,
    stage: ShaderStage,
    stage_prefix: &'static str,

    cb_slot_to_binding_map: [SetBindingPair; CB_SLOTS],
    sb_slot_to_binding_map: [SetBindingPair; SB_SLOTS],
    sb_slot_written: u32,
    sb_slots: NetMap<i32, i32>,
    used_constant_buffer_bindings: NetSet<i32>,
    used_textures: NetMap<TextureInfo, TextureMeta>,
    used_images: NetMap<TextureInfo, TextureMeta>,
    raw_vector_memory_id: i32,

    pub local_memory_id: i32,
    pub shared_memory_id: i32,
    pub hmma_scratch_memory_id: i32,
    pub local_vertex_data_memory_id: i32,
    pub local_topology_remap_memory_id: i32,
    pub local_vertex_index_vertex_rate_memory_id: i32,
    pub local_vertex_index_instance_rate_memory_id: i32,
    pub local_geometry_output_vertex_count_memory_id: i32,
    pub local_geometry_output_index_count_memory_id: i32,
    pub local_geometry_primitive_open_memory_id: i32,

    pub properties: ShaderProperties,
    /// `None` where the C# makes the manager without them.
    pub reservations: Option<ResourceReservations>,
}

impl<'a> ResourceManager<'a> {
    pub fn new(
        stage: ShaderStage,
        gpu_accessor: &'a Accessor<'a>,
        reservations: Option<ResourceReservations>,
    ) -> Self {
        let mut properties = ShaderProperties::new();
        properties.add_or_update_constant_buffer(BufferDefinition {
            layout: BufferLayout::Std140,
            set: 0,
            binding: SUPPORT_BUFFER_BINDING,
            name: "support_buffer".into(),
            kind: support_buffer_structure_type(),
        });
        Self {
            gpu_accessor,
            stage,
            stage_prefix: Self::get_shader_stage_prefix(stage),
            cb_slot_to_binding_map: [UNBOUND; CB_SLOTS],
            sb_slot_to_binding_map: [UNBOUND; SB_SLOTS],
            sb_slot_written: 0,
            sb_slots: NetMap::new(),
            used_constant_buffer_bindings: NetSet::new(),
            used_textures: NetMap::new(),
            used_images: NetMap::new(),
            raw_vector_memory_id: -1,
            local_memory_id: -1,
            shared_memory_id: -1,
            hmma_scratch_memory_id: -1,
            local_vertex_data_memory_id: 0,
            local_topology_remap_memory_id: 0,
            local_vertex_index_vertex_rate_memory_id: 0,
            local_vertex_index_instance_rate_memory_id: 0,
            local_geometry_output_vertex_count_memory_id: 0,
            local_geometry_output_index_count_memory_id: 0,
            local_geometry_primitive_open_memory_id: 0,
            properties,
            reservations,
        }
    }

    pub fn get_shader_stage_prefix(stage: ShaderStage) -> &'static str {
        STAGE_PREFIXES
            .get(stage.value() as usize)
            .copied()
            .unwrap_or("invalid")
    }

    pub fn set_uniform_bounds(&mut self, value: bool) -> Result<()> {
        metal_only(value, "UniformBounds")
    }

    pub fn set_buffer_image_bias(&mut self, value: bool) -> Result<()> {
        metal_only(value, "BufferImageBias")
    }

    pub fn set_storage_bounds(&mut self, value: bool) -> Result<()> {
        metal_only(value, "StorageBounds")
    }

    pub fn set_current_local_memory(&mut self, size: i32, is_used: bool) {
        self.local_memory_id = if is_used {
            let size = if size <= 0 {
                DEFAULT_LOCAL_MEMORY_SIZE
            } else {
                size
            };
            self.properties.add_local_memory(MemoryDefinition::array(
                "local_memory",
                AggregateType::Array | AggregateType::U32,
                words(size),
            ))
        } else {
            -1
        };
    }

    pub fn set_current_shared_memory(&mut self, size: i32, is_used: bool) {
        self.shared_memory_id = if is_used {
            let size = if size <= 0 {
                DEFAULT_SHARED_MEMORY_SIZE
            } else {
                size
            };
            self.properties.add_shared_memory(MemoryDefinition::array(
                "shared_memory",
                AggregateType::Array | AggregateType::U32,
                words(size),
            ))
        } else {
            -1
        };
    }

    pub fn get_hmma_scratch_memory_id(&mut self, subgroups: i32) -> i32 {
        if self.hmma_scratch_memory_id < 0 {
            self.hmma_scratch_memory_id =
                self.properties.add_shared_memory(MemoryDefinition::array(
                    "hmma_scratch",
                    AggregateType::Array | AggregateType::U32,
                    256i32.wrapping_mul(subgroups),
                ));
        }
        self.hmma_scratch_memory_id
    }

    pub fn set_vertex_as_compute_local_memories(
        &mut self,
        stage: ShaderStage,
        input_topology: InputTopology,
    ) -> Result<()> {
        let (output_size, input_fixed) = match &self.reservations {
            Some(r) => (r.output_size_per_invocation, r.geometry_input_fixed),
            None => fail!("no resource reservations"),
        };
        let fp32s = AggregateType::Array | AggregateType::FP32;
        let u32s = AggregateType::Array | AggregateType::U32;
        self.local_vertex_data_memory_id =
            self.add_memory_definition("local_vertex_data", fp32s, output_size);
        if stage == ShaderStage::Vertex {
            self.local_vertex_index_vertex_rate_memory_id =
                self.add_memory_definition("local_vertex_index_vr", AggregateType::U32, 1);
            self.local_vertex_index_instance_rate_memory_id =
                self.add_memory_definition("local_vertex_index_ir", AggregateType::U32, 1);
        } else if stage == ShaderStage::Geometry {
            self.local_topology_remap_memory_id = self.add_memory_definition(
                "local_topology_remap",
                u32s,
                input_topology.input_vertex_count(),
            );
            self.local_geometry_output_vertex_count_memory_id =
                self.add_memory_definition("local_geometry_output_vertex", AggregateType::U32, 1);
            self.local_geometry_output_index_count_memory_id =
                self.add_memory_definition("local_geometry_output_index", AggregateType::U32, 1);
            if input_fixed {
                self.local_geometry_primitive_open_memory_id = self.add_memory_definition(
                    "local_geometry_primitive_open",
                    AggregateType::U32,
                    1,
                );
            }
        }
        Ok(())
    }

    pub fn add_raw_last_entry_memory(&mut self) -> i32 {
        let name = format!("gmem_last_{}", self.properties.local_memories.len());
        self.properties.add_local_memory(MemoryDefinition {
            zero_init: true,
            ..MemoryDefinition::new(name, AggregateType::U32)
        })
    }

    pub fn get_raw_vector_memory(&mut self) -> i32 {
        if self.raw_vector_memory_id < 0 {
            self.raw_vector_memory_id = self.add_memory_definition(
                "gmem_vec",
                AggregateType::Array | AggregateType::U32,
                3,
            );
        }
        self.raw_vector_memory_id
    }

    fn add_memory_definition(&mut self, name: &str, kind: AggregateType, array_length: i32) -> i32 {
        self.properties
            .add_local_memory(MemoryDefinition::array(name, kind, array_length))
    }

    pub fn get_constant_buffer_binding(&mut self, slot: i32) -> Result<i32> {
        let index = usize::try_from(slot).ok().filter(|&s| s < CB_SLOTS);
        let Some(index) = index else {
            fail!("Index was outside the bounds of the array.");
        };
        let mut pair = self.cb_slot_to_binding_map[index];
        if pair.binding < 0 {
            pair = self.gpu_accessor.create_constant_buffer_binding(slot);
            self.cb_slot_to_binding_map[index] = pair;
            let name = format!("{}_c{slot}", self.stage_prefix);
            self.add_new_constant_buffer(pair.set_index, pair.binding, name);
        }
        Ok(pair.binding)
    }

    pub fn note_uniform_read(&mut self, _binding: i32, _fixed_offset: bool, _word: i32) {}

    pub fn note_buffer_resource(&mut self, _is_image: bool, _set_index: i32, _binding: i32) {}

    /// The C#'s `TryGetStorageBufferBinding`; `None` is its `false`.
    pub fn try_get_storage_buffer_binding(
        &mut self,
        sb_cb_slot: i32,
        sb_cb_offset: i32,
        write: bool,
    ) -> Option<i32> {
        let slot = self.try_get_sb_slot(sb_cb_slot as u8, sb_cb_offset as u16)?;
        let mut pair = self.sb_slot_to_binding_map[slot as usize];
        if pair.binding < 0 {
            pair = self.gpu_accessor.create_storage_buffer_binding(slot);
            self.sb_slot_to_binding_map[slot as usize] = pair;
            let name = format!("{}_s{slot}", self.stage_prefix);
            self.add_new_storage_buffer(pair.set_index, pair.binding, name);
        }
        if write {
            self.sb_slot_written |= 1 << slot;
        }
        Some(pair.binding)
    }

    fn try_get_sb_slot(&mut self, sb_cb_slot: u8, sb_cb_offset: u16) -> Option<i32> {
        let key = i32::from(sb_cb_offset) | (i32::from(sb_cb_slot) << 16);
        if let Some(&slot) = self.sb_slots.get(&key) {
            return Some(slot);
        }
        let slot = self.sb_slots.len();
        if slot >= SB_SLOTS {
            return None;
        }
        self.sb_slots.insert(key, slot as i32);
        Some(slot as i32)
    }

    pub fn try_get_constant_buffer_slot(&self, binding: i32) -> Option<i32> {
        self.cb_slot_to_binding_map
            .iter()
            .position(|p| p.binding == binding)
            .map(|s| s as i32)
    }

    #[allow(clippy::too_many_arguments)] // the C#'s argument list
    pub fn get_texture_or_image_binding(
        &mut self,
        inst: Instruction,
        kind: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        cbuf_slot: i32,
        handle: i32,
        array_length: i32,
        separate: bool,
    ) -> Result<SetBindingPair> {
        let inst = inst & Instruction::Mask;
        let is_image = inst.is_image();
        let is_write = inst.is_image_store();
        let accurate_type = !inst.is_texture_query();
        let int_coords = is_image
            || flags.has_flag(TextureFlags::IntCoords)
            || inst == Instruction::TextureQuerySize;
        let coherent = flags.has_flag(TextureFlags::Coherent);
        let info = TextureInfo {
            cbuf_slot,
            handle,
            array_length,
            separate,
            // Arrays also key by type: handles of different types may sit in one buffer.
            kind: if array_length > 1 {
                kind
            } else {
                SamplerType::None
            },
            format: if is_image {
                format
            } else {
                TextureFormat::Unknown
            },
        };
        let pair = self.declare_texture_or_image(
            info,
            kind,
            is_image,
            int_coords,
            is_write,
            accurate_type,
            coherent,
        )?;
        self.gpu_accessor.register_texture(handle, cbuf_slot);
        Ok(pair)
    }

    /// The C#'s private `GetTextureOrImageBinding`.
    #[allow(clippy::too_many_arguments)]
    fn declare_texture_or_image(
        &mut self,
        info: TextureInfo,
        kind: SamplerType,
        is_image: bool,
        int_coords: bool,
        write: bool,
        accurate_type: bool,
        coherent: bool,
    ) -> Result<SetBindingPair> {
        let array_length = info.array_length;
        let dimensions = if kind == SamplerType::None {
            0
        } else {
            kind.dimensions()?
        };
        let mut usage_flags = TextureUsageFlags::None;
        if int_coords {
            usage_flags |= TextureUsageFlags::NeedsScaleValue;
            let can_scale = self.stage.supports_render_scale()
                && array_length == 1
                && !write
                && dimensions == 2;
            if !can_scale {
                usage_flags |= TextureUsageFlags::ResScaleUnsupported;
            }
        }
        if write {
            usage_flags |= TextureUsageFlags::ImageStore;
        }
        if coherent {
            usage_flags |= TextureUsageFlags::ImageCoherent;
        }

        // `meta` stays this call's own: the definition below takes its type and flags, not the merged ones.
        let mut meta = TextureMeta {
            set: 0,
            binding: 0,
            accurate_type,
            kind,
            usage_flags,
        };
        let dict = if is_image {
            &mut self.used_images
        } else {
            &mut self.used_textures
        };
        let (set_index, binding);
        if let Some(&existing) = dict.get(&info) {
            dict.insert(info, merge_texture_meta(meta, existing));
            (set_index, binding) = (existing.set, existing.binding);
        } else {
            let extra = if array_length > 1 {
                self.gpu_accessor.create_extra_set()
            } else {
                -1
            };
            (set_index, binding) = if extra >= 0 {
                (extra, 0)
            } else {
                let is_buffer = (kind & SamplerType::Mask) == SamplerType::TextureBuffer;
                let pair = if is_image {
                    self.gpu_accessor
                        .create_image_binding(array_length, is_buffer)
                } else {
                    self.gpu_accessor
                        .create_texture_binding(array_length, is_buffer)
                };
                (pair.set_index, pair.binding)
            };
            meta.set = set_index;
            meta.binding = binding;
            dict.insert(info, meta);
        }

        let mut prefix = String::from(if is_image { "i" } else { "t" });
        if array_length != 1 && kind != SamplerType::None {
            prefix.push_str(&kind.short_type_name()?);
        }
        let TextureInfo {
            cbuf_slot, handle, ..
        } = info;
        let at = if cbuf_slot < 0 {
            "tcb".to_string()
        } else {
            format!("cb{cbuf_slot}")
        };
        let suffix = if is_image {
            format!("{prefix}_{at}_{handle:X}_{}", info.format.to_glsl_format())
        } else if kind == SamplerType::None {
            format!("s_{at}_{handle:X}")
        } else {
            format!("{prefix}_{at}_{handle:X}")
        };
        let definition = TextureDefinition {
            set: set_index,
            binding,
            array_length,
            separate: info.separate,
            name: format!("{}_{suffix}", self.stage_prefix),
            kind: meta.kind,
            format: info.format,
            flags: meta.usage_flags,
        };
        if is_image {
            self.properties.add_or_update_image(definition);
        } else {
            self.properties.add_or_update_texture(definition);
        }
        Ok(SetBindingPair::new(set_index, binding))
    }

    fn used(&self, is_image: bool) -> &NetMap<TextureInfo, TextureMeta> {
        if is_image {
            &self.used_images
        } else {
            &self.used_textures
        }
    }

    pub fn get_texture_types(
        &self,
        cbuf_slot: i32,
        texture_offset: i32,
        is_image: bool,
    ) -> Vec<SamplerType> {
        self.used(is_image)
            .iter()
            .filter(|(info, meta)| {
                let (offset, _, _) = texture_handle::unpack_offsets(info.handle);
                let (slot, _) = texture_handle::unpack_slots(info.cbuf_slot, cbuf_slot);
                info.array_length == 1
                    && meta.accurate_type
                    && slot == cbuf_slot
                    && offset == texture_offset
            })
            .map(|(_, meta)| meta.kind)
            .collect()
    }

    /// A binding read both as an array and as a plain texture becomes an array for every instruction.
    pub fn unify_array_types(&mut self, ir: &mut Ir, funcs: &[Function]) -> Result<()> {
        let mut ops: NetMap<SetBindingPair, Vec<OpId>> = NetMap::new();
        for func in funcs {
            for &block in &func.blocks {
                for op in ir.ops(block) {
                    let node = &ir[op];
                    let Some(tex) = node.texture() else {
                        continue;
                    };
                    if node.inst().is_image()
                        || tex.flags.intersects(TextureFlags::Bindless)
                        || tex.sampler_type == SamplerType::None
                    {
                        continue;
                    }
                    let pair = SetBindingPair::new(tex.set, tex.binding);
                    match ops.get_mut(&pair) {
                        Some(list) => list.push(op),
                        None => {
                            ops.insert(pair, vec![op]);
                        }
                    }
                }
            }
        }

        for (&pair, list) in ops.iter() {
            let Some(definition) = self.properties.textures.get(&pair) else {
                continue;
            };
            if definition.array_length != 1 {
                continue; // an array of textures: its instructions' first source is the index
            }
            let types: Vec<SamplerType> = list.iter().map(|&op| sampler_type(ir, op)).collect();
            let kind = types[0] & SamplerType::Mask;
            let same_kind = types.iter().all(|&t| {
                (t & SamplerType::Mask) == kind && !t.intersects(SamplerType::Multisample)
            });
            let mixed = types.iter().any(|t| t.intersects(SamplerType::Array))
                && types.iter().any(|t| !t.intersects(SamplerType::Array));
            if !same_kind
                || !mixed
                || !(kind == SamplerType::Texture1D || kind == SamplerType::Texture2D)
            {
                continue;
            }
            let definition = TextureDefinition {
                kind: definition.kind | SamplerType::Array,
                ..definition.clone()
            };

            for &op in list {
                let Some(&tex) = ir[op].texture() else {
                    continue;
                };
                if tex.sampler_type.intersects(SamplerType::Array) {
                    continue;
                }
                if ir[op].inst() == Instruction::TextureSample {
                    let layer = if tex.flags.intersects(TextureFlags::IntCoords) {
                        ir.constant(0)
                    } else {
                        ir.const_f(0.0)
                    };
                    let at = usize::try_from(tex.sampler_type.dimensions()?)
                        .map_err(|_| Error("negative dimensions".into()))?;
                    ir.insert_source(op, at, Some(layer))?;
                }
                if let Some(tex) = ir[op].texture_mut() {
                    tex.sampler_type |= SamplerType::Array;
                }
            }

            self.properties.add_or_update_texture(definition);

            let arrays: Vec<(TextureInfo, TextureMeta)> = self
                .used_textures
                .iter()
                .filter(|(_, meta)| {
                    meta.set == pair.set_index
                        && meta.binding == pair.binding
                        && meta.kind != SamplerType::None
                })
                .map(|(&info, &meta)| (info, meta))
                .collect();
            for (info, mut meta) in arrays {
                meta.kind |= SamplerType::Array;
                self.used_textures.insert(info, meta);
            }
        }
        Ok(())
    }

    pub fn set_usage_flags_for_texture_query(
        &mut self,
        binding: i32,
        kind: SamplerType,
    ) -> Result<()> {
        let found = self
            .used_textures
            .iter()
            .find(|(_, meta)| meta.binding == binding)
            .map(|(&info, &meta)| (info, meta));
        if let Some((info, mut meta)) = found {
            meta.usage_flags |= TextureUsageFlags::NeedsScaleValue;
            let dimensions = kind.dimensions()?;
            let can_scale =
                self.stage.supports_render_scale() && info.array_length == 1 && dimensions == 2;
            if !can_scale {
                meta.usage_flags |= TextureUsageFlags::ResScaleUnsupported;
            }
            self.used_textures.insert(info, meta);
        }
        Ok(())
    }

    pub fn set_used_constant_buffer_binding(&mut self, binding: i32) {
        self.used_constant_buffer_bindings.insert(binding);
    }

    pub fn get_constant_buffer_descriptors(&self) -> Vec<BufferDescriptor> {
        self.cb_slot_to_binding_map
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.binding >= 0 && self.used_constant_buffer_bindings.contains(&p.binding)
            })
            .map(|(slot, p)| BufferDescriptor::new(p.set_index, p.binding, slot as i32, 0))
            .collect()
    }

    pub fn get_storage_buffer_descriptors(&self) -> Vec<BufferDescriptor> {
        self.sb_slots
            .iter()
            .filter_map(|(&key, &slot)| {
                let p = self.sb_slot_to_binding_map[slot as usize];
                if p.binding < 0 {
                    return None;
                }
                let flags = if self.sb_slot_written & (1 << slot) != 0 {
                    BufferUsageFlags::Write
                } else {
                    BufferUsageFlags::None
                };
                Some(BufferDescriptor::storage(
                    p.set_index,
                    p.binding,
                    slot,
                    i32::from((key >> 16) as u8),
                    i32::from(key as u16),
                    flags,
                ))
            })
            .collect()
    }

    pub fn get_texture_descriptors(&self, include_arrays: bool) -> Vec<TextureDescriptor> {
        descriptors(&self.used_textures, include_arrays)
    }

    pub fn get_image_descriptors(&self, include_arrays: bool) -> Vec<TextureDescriptor> {
        descriptors(&self.used_images, include_arrays)
    }

    /// `(cbuf_slot, handle)`.
    pub fn try_get_cbuf_slot_and_handle_for_texture(&self, binding: i32) -> Option<(i32, i32)> {
        self.used_textures
            .iter()
            .find(|(_, meta)| meta.binding == binding)
            .map(|(info, _)| (info.cbuf_slot, info.handle))
    }

    pub fn find_texture_descriptor_index(&self, binding: i32) -> i32 {
        find_descriptor_index(&self.get_texture_descriptors(true), binding)
    }

    pub fn find_image_descriptor_index(&self, binding: i32) -> i32 {
        find_descriptor_index(&self.get_image_descriptors(true), binding)
    }

    pub fn is_array_of_textures_or_images(&self, binding: i32, is_image: bool) -> bool {
        self.used(is_image)
            .iter()
            .find(|(_, meta)| meta.binding == binding)
            .is_some_and(|(info, _)| info.array_length != 1)
    }

    fn add_new_constant_buffer(&mut self, set: i32, binding: i32, name: String) {
        self.properties
            .add_or_update_constant_buffer(BufferDefinition {
                layout: BufferLayout::Std140,
                set,
                binding,
                name,
                kind: StructureType {
                    fields: vec![StructureField::new(
                        AggregateType::Array | AggregateType::Vector4 | AggregateType::FP32,
                        "data",
                        constants::CONSTANT_BUFFER_SIZE / 16,
                    )],
                },
            });
    }

    fn add_new_storage_buffer(&mut self, set: i32, binding: i32, name: String) {
        self.properties
            .add_or_update_storage_buffer(BufferDefinition {
                layout: BufferLayout::Std430,
                set,
                binding,
                name,
                kind: StructureType {
                    fields: vec![StructureField::new(
                        AggregateType::Array | AggregateType::U32,
                        "data",
                        0,
                    )],
                },
            });
    }
}

fn metal_only(value: bool, name: &str) -> Result<()> {
    if value {
        fail!("{name}: the Metal host's bounds tables are not ported");
    }
    Ok(())
}

/// `BitUtils.DivRoundUp(size, sizeof(uint))`, in C# `int` arithmetic.
fn words(size: i32) -> i32 {
    size.wrapping_add(3) / 4
}

fn sampler_type(ir: &Ir, op: OpId) -> SamplerType {
    ir[op]
        .texture()
        .map_or(SamplerType::None, |t| t.sampler_type)
}

fn merge_texture_meta(mut meta: TextureMeta, existing: TextureMeta) -> TextureMeta {
    meta.set = existing.set;
    meta.binding = existing.binding;
    meta.usage_flags |= existing.usage_flags;
    // Prefer the accurate type information.
    if existing.accurate_type {
        meta.accurate_type = true;
        meta.kind = existing.kind;
    }
    meta
}

/// `GetDescriptors`: the plain ones first, then the arrays. No buffer image or texture has an offset table index (Metal only).
fn descriptors(
    used: &NetMap<TextureInfo, TextureMeta>,
    include_arrays: bool,
) -> Vec<TextureDescriptor> {
    let descriptor = |(info, meta): (&TextureInfo, &TextureMeta)| TextureDescriptor {
        set: meta.set,
        binding: meta.binding,
        kind: meta.kind,
        format: info.format,
        cbuf_slot: info.cbuf_slot,
        handle_index: info.handle,
        array_length: info.array_length,
        separate: info.separate,
        flags: meta.usage_flags,
        buffer_bias: -1,
    };
    let mut out: Vec<TextureDescriptor> = used
        .iter()
        .filter(|(info, _)| info.array_length <= 1)
        .map(descriptor)
        .collect();
    if include_arrays {
        out.extend(
            used.iter()
                .filter(|(info, _)| info.array_length > 1)
                .map(descriptor),
        );
    }
    out
}

fn find_descriptor_index(array: &[TextureDescriptor], binding: i32) -> i32 {
    array
        .iter()
        .position(|x| x.binding == binding)
        .map_or(-1, |i| i as i32)
}

/// `SupportBuffer.GetStructureType`.
pub fn support_buffer_structure_type() -> StructureType {
    let u = AggregateType::U32;
    let f4 = AggregateType::Vector4 | AggregateType::FP32;
    let field = StructureField::new;
    StructureType {
        fields: vec![
            field(u, "alpha_test", 1),
            field(AggregateType::Array | u, "is_bgra", 8),
            field(f4, "viewport_inverse", 1),
            field(f4, "viewport_size", 1),
            field(AggregateType::S32, "frag_scale_count", 1),
            field(
                AggregateType::Array | AggregateType::FP32,
                "render_scale",
                73,
            ),
            field(AggregateType::Vector4 | AggregateType::S32, "tfe_offset", 1),
            field(AggregateType::S32, "tfe_vertex_count", 1),
        ],
    }
}
