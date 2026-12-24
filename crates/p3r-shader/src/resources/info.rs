//! `ShaderProgramInfo`, and `Program.cs`'s `res.json` from it.

use crate::accessor::Accessor;
use crate::job;
use crate::types::{BufferDescriptor, ShaderStage, TextureDescriptor};

use super::ResourceManager;
use crate::defs::ShaderDefinitions;
use crate::types::{FeatureFlags, OutputTopology};

#[derive(Clone, Debug, PartialEq)]
pub struct ShaderProgramInfo {
    pub c_buffers: Vec<BufferDescriptor>,
    pub s_buffers: Vec<BufferDescriptor>,
    pub textures: Vec<TextureDescriptor>,
    pub images: Vec<TextureDescriptor>,
    pub stage: ShaderStage,
    pub geometry_vertices_per_primitive: i32,
    pub geometry_max_output_vertices: i32,
    pub threads_per_input_primitive: i32,
    pub uses_frag_coord: bool,
    pub uses_instance_id: bool,
    pub uses_draw_parameters: bool,
    pub uses_rt_layer: bool,
    pub clip_distances_written: u8,
    pub fragment_output_map: i32,
}

impl ShaderProgramInfo {
    /// The construction in `TranslatorContext.Generate`. `definitions` are the ones the stage is generated with,
    /// `original_definitions` the program's own.
    pub fn new(
        resource_manager: &ResourceManager,
        definitions: &ShaderDefinitions,
        original_definitions: &ShaderDefinitions,
        used_features: FeatureFlags,
        clip_distances_written: u8,
    ) -> Self {
        Self {
            c_buffers: resource_manager.get_constant_buffer_descriptors(),
            s_buffers: resource_manager.get_storage_buffer_descriptors(),
            textures: resource_manager.get_texture_descriptors(true),
            images: resource_manager.get_image_descriptors(true),
            stage: original_definitions.stage,
            geometry_vertices_per_primitive: match definitions.output_topology {
                OutputTopology::LineStrip => 2,
                OutputTopology::TriangleStrip => 3,
                _ => 1,
            },
            geometry_max_output_vertices: original_definitions.max_output_vertices,
            threads_per_input_primitive: original_definitions.threads_per_input_primitive,
            uses_frag_coord: used_features.has_flag(FeatureFlags::FragCoordXY),
            uses_instance_id: used_features.has_flag(FeatureFlags::InstanceId),
            uses_draw_parameters: used_features.has_flag(FeatureFlags::DrawParameters),
            uses_rt_layer: used_features.has_flag(FeatureFlags::RtLayer),
            clip_distances_written,
            fragment_output_map: original_definitions.omap_targets,
        }
    }
}

/// `res.json`'s content. `stage` is the job's, not the program's. `geometry_stride` is 0 unless the job asks for geometry as
/// compute; the notes, the spill and the 1D fetches are the accessor's.
pub fn program_resources(
    key: &str,
    stage: &str,
    info: &ShaderProgramInfo,
    accessor: &Accessor,
    geometry_stride: i32,
) -> job::Resources {
    let texture = |t: &TextureDescriptor| job::Texture {
        binding: t.binding,
        kind: t.kind.0 as i32,
        format: t.format.name().to_string(),
        cbuf_slot: t.cbuf_slot,
        handle: t.handle_index,
        array: t.array_length,
        separate: t.separate,
        flags: t.flags.0 as i32,
        tbx: (t.buffer_bias >= 0).then_some(t.buffer_bias),
    };
    job::Resources {
        key: key.to_string(),
        stage: stage.to_string(),
        notes: accessor.notes(),
        cbufs: info
            .c_buffers
            .iter()
            .map(|b| job::ConstantBuffer {
                binding: b.binding,
                slot: b.slot.into(),
                fixed: b.fixed_size,
            })
            .collect(),
        sbufs: info
            .s_buffers
            .iter()
            .map(|b| job::StorageBuffer {
                binding: b.binding,
                slot: b.slot.into(),
                cb_slot: b.sb_cb_slot.into(),
                cb_offset: b.sb_cb_offset.into(),
                flags: b.flags.0.into(),
            })
            .collect(),
        textures: info.textures.iter().map(texture).collect(),
        images: info.images.iter().map(texture).collect(),
        geometry_stride,
        uses_frag_coord: info.uses_frag_coord,
        frag_out_map: info.fragment_output_map,
        shared_spill: accessor.shared_spill(),
        fetch1d: accessor.fetch_1d(),
    }
}
