//! `ResourceReservations`: the bindings and the output layout set aside for running vertex and geometry stages as compute.

use crate::accessor::Accessor;
use crate::ast::IoDefinition;
use crate::defs::IoUsage;
use crate::net_map::NetMap;
use crate::types::{IoVariable, SetBindingPair, StorageKind};

const TEXTURE_SET_INDEX: i32 = 2;

#[derive(Clone, Debug, Default)]
pub struct ResourceReservations {
    pub vertex_info_constant_buffer_binding: i32,
    pub vertex_output_storage_buffer_binding: i32,
    pub geometry_vertex_output_storage_buffer_binding: i32,
    pub geometry_index_output_storage_buffer_binding: i32,
    pub index_buffer_texture_binding: i32,
    pub topology_remap_buffer_texture_binding: i32,
    pub reserved_constant_buffers: i32,
    pub reserved_storage_buffers: i32,
    pub reserved_textures: i32,
    pub reserved_images: i32,
    pub geometry_input_fixed: bool,
    pub input_size_per_invocation: i32,
    pub output_size_per_invocation: i32,
    tfe_buffer_sb_base_binding: i32,
    vertex_buffer_texture_base_binding: i32,
    offsets: NetMap<IoDefinition, i32>,
}

impl ResourceReservations {
    pub const TFE_BUFFERS_COUNT: i32 = 4;
    pub const MAX_VERTEX_BUFFER_TEXTURES: i32 = 32;

    pub fn new(
        gpu_accessor: &Accessor,
        is_transform_feedback_emulated: bool,
        vertex_as_compute: bool,
        vac_input: Option<IoUsage>,
        vac_output: IoUsage,
    ) -> Self {
        let mut r = Self::counts(is_transform_feedback_emulated, vertex_as_compute);
        if vertex_as_compute {
            r.geometry_input_fixed = gpu_accessor.query_geometry_input_fixed();
            if let Some(input) = vac_input {
                r.input_size_per_invocation = if r.geometry_input_fixed {
                    r.fill_geometry_input_map()
                } else {
                    r.fill_io_offset_map(gpu_accessor, StorageKind::Input, input)
                };
            }
            r.output_size_per_invocation =
                r.fill_io_offset_map(gpu_accessor, StorageKind::Output, vac_output);
        }
        r
    }

    /// The C#'s first constructor.
    fn counts(is_transform_feedback_emulated: bool, vertex_as_compute: bool) -> Self {
        // All stages reserve the first constant buffer binding for the support buffer.
        let mut r = Self {
            reserved_constant_buffers: 1,
            ..Self::default()
        };
        if is_transform_feedback_emulated {
            r.tfe_buffer_sb_base_binding = r.reserved_storage_buffers;
            r.reserved_storage_buffers = Self::TFE_BUFFERS_COUNT;
        }
        if vertex_as_compute {
            let next = |n: &mut i32| {
                *n += 1;
                *n - 1
            };
            r.vertex_info_constant_buffer_binding = next(&mut r.reserved_constant_buffers);
            r.vertex_output_storage_buffer_binding = next(&mut r.reserved_storage_buffers);
            r.geometry_vertex_output_storage_buffer_binding = next(&mut r.reserved_storage_buffers);
            r.geometry_index_output_storage_buffer_binding = next(&mut r.reserved_storage_buffers);
            r.index_buffer_texture_binding = r.reserved_textures;
            r.topology_remap_buffer_texture_binding = r.reserved_textures + 1;
            r.vertex_buffer_texture_base_binding = r.reserved_textures + 2;
            r.reserved_textures += 2 + Self::MAX_VERTEX_BUFFER_TEXTURES;
        }
        r
    }

    pub fn output_size_in_bytes_per_invocation(&self) -> i32 {
        self.output_size_per_invocation.wrapping_mul(4)
    }

    pub fn offsets(&self) -> &NetMap<IoDefinition, i32> {
        &self.offsets
    }

    fn add(
        &mut self,
        kind: StorageKind,
        variable: IoVariable,
        location: i32,
        component: i32,
        at: i32,
    ) {
        // The keys are distinct by construction (the C#'s `Add` would throw).
        self.offsets
            .insert(IoDefinition::new(kind, variable, location, component), at);
    }

    fn fill_geometry_input_map(&mut self) -> i32 {
        use IoVariable as V;
        let kind = StorageKind::Input;
        for c in 0..4 {
            self.add(kind, V::Position, 0, c, c);
        }
        self.add(kind, V::PointSize, 0, 0, 4);
        for c in 0..8 {
            self.add(kind, V::ClipDistance, 0, c, 5 + c);
        }
        self.add(kind, V::Layer, 0, 0, 13);
        self.add(kind, V::ViewportIndex, 0, 0, 14);
        for a in 0..32 {
            for c in 0..4 {
                self.add(kind, V::UserDefined, a, c, 16 + 4 * a + c);
            }
        }
        144
    }

    fn fill_io_offset_map(
        &mut self,
        gpu_accessor: &Accessor,
        kind: StorageKind,
        usage: IoUsage,
    ) -> i32 {
        use IoVariable as V;
        let mut offset = 0;
        let mut push = |r: &mut Self, variable, location, component| {
            r.add(kind, variable, location, component, offset);
            offset += 1;
        };
        for c in 0..4 {
            push(self, V::Position, 0, c);
        }
        push(self, V::PointSize, 0, 0);
        for index in 0..32 {
            if i32::from(usage.clip_distances_written) & (1 << index) != 0 {
                push(self, V::ClipDistance, 0, index);
            }
        }
        if usage.uses_rt_layer() {
            push(self, V::Layer, 0, 0);
        }
        if usage.uses_viewport_index()
            && gpu_accessor.query_host_supports_viewport_index_vertex_tessellation()
        {
            push(self, V::ViewportIndex, 0, 0);
        }
        if usage.uses_viewport_mask() && gpu_accessor.query_host_supports_viewport_mask() {
            push(self, V::ViewportMask, 0, 0);
        }
        for location in 0..32 {
            if (usage.user_defined_map as u32) & (1 << location) != 0 {
                for c in 0..4 {
                    push(self, V::UserDefined, location, c);
                }
            }
        }
        offset
    }

    pub fn is_vector_or_array_variable(variable: IoVariable) -> bool {
        matches!(variable, IoVariable::ClipDistance | IoVariable::Position)
    }

    pub fn get_tfe_buffer_storage_buffer_binding(&self, buffer_index: i32) -> i32 {
        self.tfe_buffer_sb_base_binding.wrapping_add(buffer_index)
    }

    pub fn get_vertex_buffer_texture_binding(&self, va_location: i32) -> i32 {
        self.vertex_buffer_texture_base_binding
            .wrapping_add(va_location)
    }

    pub fn get_vertex_buffer_texture_set_and_binding(&self, va_location: i32) -> SetBindingPair {
        SetBindingPair::new(
            TEXTURE_SET_INDEX,
            self.get_vertex_buffer_texture_binding(va_location),
        )
    }

    pub fn get_index_buffer_texture_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(TEXTURE_SET_INDEX, self.index_buffer_texture_binding)
    }

    pub fn get_topology_remap_buffer_texture_set_and_binding(&self) -> SetBindingPair {
        SetBindingPair::new(
            TEXTURE_SET_INDEX,
            self.topology_remap_buffer_texture_binding,
        )
    }

    /// The C#'s four `TryGetOffset`: give 0 for a location or component the overload leaves out.
    pub fn try_get_offset(
        &self,
        storage_kind: StorageKind,
        io_variable: IoVariable,
        location: i32,
        component: i32,
    ) -> Option<i32> {
        let key = IoDefinition::new(storage_kind, io_variable, location, component);
        self.offsets.get(&key).copied()
    }
}
