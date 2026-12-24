//! What is known of a shader before its instructions: its header (ShaderHeader), its definitions, the attributes it uses, the flags and
//! the host's capabilities. Transform feedback is never on for this game, so its parts are left out.

use crate::accessor::Accessor;
use crate::net_map::{NetMap, NetSet};
use crate::types::*;

/// `AttributeConsts`: byte offsets in attribute space.
pub mod attribute_consts {
    pub const PRIMITIVE_ID: i32 = 0x060;
    pub const LAYER: i32 = 0x064;
    pub const VIEWPORT_INDEX: i32 = 0x068;
    pub const POSITION_X: i32 = 0x070;
    pub const POSITION_Y: i32 = 0x074;
    pub const FRONT_COLOR_DIFFUSE_R: i32 = 0x280;
    pub const BACK_COLOR_DIFFUSE_R: i32 = 0x2a0;
    pub const CLIP_DISTANCE0: i32 = 0x2c0;
    pub const CLIP_DISTANCE7: i32 = 0x2dc;
    pub const FOG_COORD: i32 = 0x2e8;
    pub const TESS_COORD_X: i32 = 0x2f0;
    pub const TESS_COORD_Y: i32 = 0x2f4;
    pub const INSTANCE_ID: i32 = 0x2f8;
    pub const VERTEX_ID: i32 = 0x2fc;
    pub const TEX_COORD_COUNT: i32 = 10;
    pub const TEX_COORD_BASE: i32 = 0x300;
    pub const TEX_COORD_END: i32 = TEX_COORD_BASE + TEX_COORD_COUNT * 16;
    pub const VIEWPORT_MASK: i32 = 0x3a0;
    pub const BARY_COORD_X: i32 = 0x3b4;
    pub const FRONT_FACING: i32 = 0x3fc;

    pub const USER_ATTRIBUTES_COUNT: i32 = 32;
    pub const USER_ATTRIBUTE_BASE: i32 = 0x80;
    pub const USER_ATTRIBUTE_END: i32 = USER_ATTRIBUTE_BASE + USER_ATTRIBUTES_COUNT * 16;

    pub const USER_ATTRIBUTE_PER_PATCH_BASE: i32 = 0x18;
    pub const USER_ATTRIBUTE_PER_PATCH_END: i32 = 0x200;
}

/// `Constants.MaxAttributes`, `Constants.AllAttributesMask`.
const MAX_ATTRIBUTES: u32 = 32;
const ALL_ATTRIBUTES_MASK: i32 = -1;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct GpuGraphicsState {
    pub early_z_force: bool,
    pub topology: InputTopology,
    pub tess_cw: bool,
    pub tess_patch_type: TessPatchType,
    pub tess_spacing: TessSpacing,
    pub alpha_to_coverage_enable: bool,
    pub alpha_to_coverage_dither_enable: bool,
    pub viewport_transform_disable: bool,
    pub depth_mode: bool,
    pub program_point_size_enable: bool,
    pub point_size: f32,
    pub alpha_test_compare: AlphaTestOp,
    pub alpha_test_reference: f32,
    pub attribute_types: [AttributeType; 32],
    pub has_constant_buffer_draw_parameters: bool,
    pub fragment_output_types: [AttributeType; 8],
    pub dual_source_blend_enable: bool,
    pub y_negate_enabled: bool,
    pub origin_upper_left: bool,
    pub halve_primitive_id: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostCapabilities {
    pub metal_image_atomics: bool,
    pub metal_host: bool,
    pub reduced_precision: bool,
    pub supports_fragment_shader_interlock: bool,
    pub supports_fragment_shader_ordering_intel: bool,
    pub supports_geometry_shader_passthrough: bool,
    pub supports_shader_ballot: bool,
    pub supports_shader_barrier_divergence: bool,
    pub supports_shader_float64: bool,
    pub supports_shader_non_uniform_indexing: bool,
    pub supports_texture_shadow_lod: bool,
    pub supports_viewport_mask: bool,
}

impl HostCapabilities {
    /// As `TranslatorContext` makes them.
    pub fn new(accessor: &Accessor, flags: TranslationFlags) -> Self {
        let metal = TranslationFlags::MetalUniformBounds
            | TranslationFlags::MetalBufferImageBias
            | TranslationFlags::MetalStorageBounds;
        Self {
            metal_image_atomics: flags.has_flag(TranslationFlags::MetalImageAtomics),
            metal_host: (flags & metal) != TranslationFlags::None,
            reduced_precision: accessor.query_host_reduced_precision(),
            supports_fragment_shader_interlock: accessor
                .query_host_supports_fragment_shader_interlock(),
            supports_fragment_shader_ordering_intel: accessor
                .query_host_supports_fragment_shader_ordering_intel(),
            supports_geometry_shader_passthrough: accessor
                .query_host_supports_geometry_shader_passthrough(),
            supports_shader_ballot: accessor.query_host_supports_shader_ballot(),
            supports_shader_barrier_divergence: accessor
                .query_host_supports_shader_barrier_divergence(),
            supports_shader_float64: accessor.query_host_supports_shader_float64(),
            supports_shader_non_uniform_indexing: accessor
                .query_host_supports_shader_non_uniform_indexing(),
            supports_texture_shadow_lod: accessor.query_host_supports_texture_shadow_lod(),
            supports_viewport_mask: accessor.query_host_supports_viewport_mask(),
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum PixelImap {
    #[default]
    Unused = 0,
    Constant = 1,
    Perspective = 2,
    ScreenLinear = 3,
}

impl PixelImap {
    fn of(bits: u8) -> Self {
        match bits & 3 {
            0 => Self::Unused,
            1 => Self::Constant,
            2 => Self::Perspective,
            _ => Self::ScreenLinear,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Unused => "Unused",
            Self::Constant => "Constant",
            Self::Perspective => "Perspective",
            Self::ScreenLinear => "ScreenLinear",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ImapPixelType {
    pub x: PixelImap,
    pub y: PixelImap,
    pub z: PixelImap,
    pub w: PixelImap,
}

impl ImapPixelType {
    pub fn first_used_type(self) -> PixelImap {
        [self.x, self.y, self.z]
            .into_iter()
            .find(|&t| t != PixelImap::Unused)
            .unwrap_or(self.w)
    }
}

/// The 0x50 bytes before a graphics shader's instructions.
#[derive(Clone, Debug)]
pub struct ShaderHeader {
    pub sph_type: i32,
    pub version: i32,
    pub stage: ShaderStage,
    pub mrt_enable: bool,
    pub kills_pixels: bool,
    pub does_global_store: bool,
    pub sass_version: i32,
    pub gp_passthrough: bool,
    pub does_load_or_store: bool,
    pub does_fp64: bool,
    pub stream_out_mask: i32,
    pub shader_local_memory_low_size: i32,
    pub per_patch_attribute_count: i32,
    pub shader_local_memory_high_size: i32,
    pub threads_per_input_primitive: i32,
    pub shader_local_memory_crs_size: i32,
    pub output_topology: OutputTopology,
    pub max_output_vertex_count: i32,
    pub store_req_start: i32,
    pub store_req_end: i32,
    pub imap_types: [ImapPixelType; 32],
    pub omap_targets: i32,
    pub omap_sample_mask: bool,
    pub omap_depth: bool,
    /// The attribute words a vertex, tessellation or geometry shader writes (OMAP); empty for pixel shaders.
    pub output_words: Vec<i32>,
}

impl ShaderHeader {
    pub fn new(accessor: &Accessor, address: u64) -> Result<Self, String> {
        let code = accessor.get_code(address);
        let bytes: &[u8; 0x50] = code
            .get(..0x50)
            .and_then(|b| b.try_into().ok())
            .ok_or("the shader header is cut short")?;
        let word = |i: usize| {
            u32::from_le_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ])
        };
        let extract = |w: u32, lsb: u32, length: u32| ((w >> lsb) & ((1 << length) - 1)) as i32;
        let bit = |w: u32, lsb: u32| (w >> lsb) & 1 != 0;
        let [w0, w1, w2, w3, w4] = [0, 1, 2, 3, 4].map(word);

        let raw_stage = (w0 >> 10) & 0xf;
        let mut stage = ShaderStage::from_raw(raw_stage)
            .ok_or_else(|| format!("unknown shader stage {raw_stage} in the header"))?;
        if stage == ShaderStage::Compute {
            stage = ShaderStage::Vertex;
        }

        let mut imap_types = [ImapPixelType::default(); 32];
        for (i, t) in imap_types.iter_mut().enumerate() {
            let imap = (word(6 + (i >> 2)) >> ((i & 3) * 8)) as u8;
            *t = ImapPixelType {
                x: PixelImap::of(imap),
                y: PixelImap::of(imap >> 2),
                z: PixelImap::of(imap >> 4),
                w: PixelImap::of(imap >> 6),
            };
        }

        let omap = word(19);
        let output_words = if stage == ShaderStage::Fragment {
            Vec::new()
        } else {
            (0..240)
                .filter(|b| bytes[0x32 + (b >> 3)] & (1 << (b & 7)) != 0)
                .map(|b| b as i32 * 4)
                .collect()
        };

        Ok(Self {
            sph_type: extract(w0, 0, 5),
            version: extract(w0, 5, 5),
            stage,
            mrt_enable: bit(w0, 14),
            kills_pixels: bit(w0, 15),
            does_global_store: bit(w0, 16),
            sass_version: extract(w0, 17, 4),
            gp_passthrough: bit(w0, 24),
            does_load_or_store: bit(w0, 26),
            does_fp64: bit(w0, 27),
            stream_out_mask: extract(w0, 28, 4),
            shader_local_memory_low_size: extract(w1, 0, 24),
            per_patch_attribute_count: extract(w1, 24, 8),
            shader_local_memory_high_size: extract(w2, 0, 24),
            threads_per_input_primitive: extract(w2, 24, 8),
            shader_local_memory_crs_size: extract(w3, 0, 24),
            output_topology: OutputTopology(extract(w3, 24, 4) as u8),
            max_output_vertex_count: extract(w4, 0, 12),
            store_req_start: extract(w4, 12, 8),
            store_req_end: extract(w4, 24, 8),
            imap_types,
            omap_targets: word(18) as i32,
            omap_sample_mask: bit(omap, 0),
            omap_depth: bit(omap, 1),
            output_words,
        })
    }

    /// `Translator.GetLocalMemorySize`.
    pub fn local_memory_size(&self) -> i32 {
        const THREADS_PER_WARP: i32 = 32;
        self.shader_local_memory_low_size
            + self.shader_local_memory_high_size
            + self.shader_local_memory_crs_size / THREADS_PER_WARP
    }
}

#[derive(Clone, Debug)]
pub struct ShaderDefinitions {
    /// All zero for compute, as in the C#.
    pub graphics_state: GpuGraphicsState,
    pub stage: ShaderStage,
    pub compute_local_size_x: i32,
    pub compute_local_size_y: i32,
    pub compute_local_size_z: i32,
    pub gp_passthrough: bool,
    pub last_in_vertex_pipeline: bool,
    pub output_words: Vec<i32>,
    pub per_patch_attribute_count: i32,
    pub threads_per_input_primitive: i32,
    pub output_topology: OutputTopology,
    pub max_output_vertices: i32,
    pub imap_types: Vec<ImapPixelType>,
    pub ia_indexing: bool,
    pub oa_indexing: bool,
    pub omap_targets: i32,
    pub omap_sample_mask: bool,
    pub omap_depth: bool,
    pub supports_scaled_vertex_formats: bool,
}

impl ShaderDefinitions {
    pub fn compute(stage: ShaderStage, x: i32, y: i32, z: i32) -> Self {
        Self {
            graphics_state: GpuGraphicsState::default(),
            stage,
            compute_local_size_x: x,
            compute_local_size_y: y,
            compute_local_size_z: z,
            gp_passthrough: false,
            last_in_vertex_pipeline: false,
            output_words: Vec::new(),
            per_patch_attribute_count: 0,
            threads_per_input_primitive: 0,
            output_topology: OutputTopology::default(),
            max_output_vertices: 0,
            imap_types: Vec::new(),
            ia_indexing: false,
            oa_indexing: false,
            omap_targets: 0,
            omap_sample_mask: false,
            omap_depth: false,
            supports_scaled_vertex_formats: false,
        }
    }

    /// `CreateGraphicsDefinitions`.
    pub fn graphics(accessor: &Accessor, header: &ShaderHeader) -> Result<Self, String> {
        let state = accessor.query_graphics_state()?;
        let passthrough = header.stage == ShaderStage::Geometry && header.gp_passthrough;
        // Geometry passthrough inherits the input primitive; its header's output declaration is unused.
        let (output_topology, max_output_vertices) = if passthrough {
            let topology = match state.topology {
                InputTopology::Points => OutputTopology::PointList,
                InputTopology::Lines | InputTopology::LinesAdjacency => OutputTopology::LineStrip,
                _ => OutputTopology::TriangleStrip,
            };
            (topology, state.topology.input_vertex_count_no_adjacency())
        } else {
            (header.output_topology, header.max_output_vertex_count)
        };
        Ok(Self {
            graphics_state: state,
            gp_passthrough: passthrough,
            threads_per_input_primitive: header.threads_per_input_primitive,
            output_topology,
            max_output_vertices,
            imap_types: header.imap_types.to_vec(),
            omap_targets: header.omap_targets,
            omap_sample_mask: header.omap_sample_mask,
            omap_depth: header.omap_depth,
            last_in_vertex_pipeline: header.stage < ShaderStage::Fragment,
            supports_scaled_vertex_formats: accessor.query_host_supports_scaled_vertex_formats(),
            output_words: header.output_words.clone(),
            per_patch_attribute_count: header.per_patch_attribute_count,
            ..Self::compute(header.stage, 0, 0, 0)
        })
    }

    pub fn tess_cw(&self) -> bool {
        self.graphics_state.tess_cw
    }

    pub fn tess_patch_type(&self) -> TessPatchType {
        self.graphics_state.tess_patch_type
    }

    pub fn tess_spacing(&self) -> TessSpacing {
        self.graphics_state.tess_spacing
    }

    pub fn alpha_to_coverage_dither_enable(&self) -> bool {
        self.graphics_state.alpha_to_coverage_enable
            && self.graphics_state.alpha_to_coverage_dither_enable
    }

    pub fn viewport_transform_disable(&self) -> bool {
        self.graphics_state.viewport_transform_disable
    }

    pub fn depth_mode(&self) -> bool {
        self.graphics_state.depth_mode
    }

    pub fn point_size(&self) -> f32 {
        self.graphics_state.point_size
    }

    pub fn alpha_test_compare(&self) -> AlphaTestOp {
        self.graphics_state.alpha_test_compare
    }

    pub fn alpha_test_reference(&self) -> f32 {
        self.graphics_state.alpha_test_reference
    }

    pub fn input_topology(&self) -> InputTopology {
        self.graphics_state.topology
    }

    pub fn dual_source_blend(&self) -> bool {
        self.graphics_state.dual_source_blend_enable
    }

    pub fn early_z_force(&self) -> bool {
        self.graphics_state.early_z_force
    }

    pub fn y_negate_enabled(&self) -> bool {
        self.graphics_state.y_negate_enabled
    }

    pub fn origin_upper_left(&self) -> bool {
        self.graphics_state.origin_upper_left
    }

    pub fn halve_primitive_id(&self) -> bool {
        self.graphics_state.halve_primitive_id
    }

    pub fn enable_input_indexing(&mut self) {
        self.ia_indexing = true;
    }

    pub fn enable_output_indexing(&mut self) {
        self.oa_indexing = true;
    }

    pub fn has_per_location_input_or_output(
        &self,
        io_variable: IoVariable,
        is_output: bool,
    ) -> bool {
        if io_variable == IoVariable::UserDefined {
            return (!is_output && !self.ia_indexing) || (is_output && !self.oa_indexing);
        }
        io_variable == IoVariable::FragmentOutputColor
            || (io_variable == IoVariable::UserDefinedPerVertex && !is_output)
    }

    /// Only transform feedback splits a location into components.
    pub fn has_per_location_input_or_output_component(
        &self,
        _io_variable: IoVariable,
        _location: i32,
        _component: i32,
        _is_output: bool,
    ) -> bool {
        false
    }

    pub fn fragment_output_color_type(&self, location: i32) -> Option<AggregateType> {
        let t = *self
            .graphics_state
            .fragment_output_types
            .get(usize::try_from(location).ok()?)?;
        Some(AggregateType::Vector4 | t.aggregate().ok()?)
    }

    pub fn user_defined_type(&self, location: i32, is_output: bool) -> Option<AggregateType> {
        if (!is_output && self.ia_indexing) || (is_output && self.oa_indexing) {
            return Some(AggregateType::Array | AggregateType::Vector4 | AggregateType::FP32);
        }
        let element = if self.stage == ShaderStage::Vertex && !is_output {
            self.attribute_type(location)?
                .as_aggregate(self.supports_scaled_vertex_formats)
                .ok()?
        } else {
            AggregateType::FP32
        };
        Some(AggregateType::Vector4 | element)
    }

    pub fn attribute_type(&self, location: i32) -> Option<AttributeType> {
        self.graphics_state
            .attribute_types
            .get(usize::try_from(location).ok()?)
            .copied()
    }

    pub fn is_attribute_sint(&self, location: i32) -> Option<bool> {
        let t = self.attribute_type(location)?;
        Some(AttributeType(t.0 & !AttributeType::AnyPacked.0) == AttributeType::Sint)
    }

    pub fn is_attribute_packed(&self, location: i32) -> Option<bool> {
        Some(self.attribute_type(location)?.has_flag(AttributeType::Packed))
    }

    pub fn is_attribute_packed_rgb10a2_signed(&self, location: i32) -> Option<bool> {
        let t = self.attribute_type(location)?;
        Some(t.has_flag(AttributeType::PackedRgb10A2Signed))
    }

    pub fn geometry_output_index_buffer_stride_per_instance(&self, fixed_input: bool) -> i32 {
        let max = self.max_output_vertices;
        if fixed_input {
            return max * 2;
        }
        max + match self.output_topology {
            OutputTopology::LineStrip => max / 2,
            OutputTopology::TriangleStrip => max / 3,
            _ => max,
        }
    }

    pub fn geometry_output_index_buffer_stride(&self, fixed_input: bool) -> i32 {
        self.geometry_output_index_buffer_stride_per_instance(fixed_input)
            * self.threads_per_input_primitive
    }
}

#[derive(Clone, Debug, Default)]
pub struct AttributeUsage {
    pub next_uses_fixed_func_attributes: bool,
    pub used_input_attributes: i32,
    pub used_output_attributes: i32,
    pub used_input_attributes_per_patch: NetSet<i32>,
    pub used_output_attributes_per_patch: NetSet<i32>,
    pub next_used_input_attributes_per_patch: Option<NetSet<i32>>,
    pub passthrough_attributes: i32,
    next_used_input_attributes: i32,
    this_used_input_attributes: i32,
    per_patch_attribute_locations: Option<NetMap<i32, i32>>,
    pub next_input_attributes_components: u128,
    pub this_input_attributes_components: u128,
}

impl AttributeUsage {
    pub fn set_input_user_attribute(&mut self, index: i32, component: i32) {
        let mask = 1i32.wrapping_shl(index as u32);
        self.used_input_attributes |= mask;
        self.this_used_input_attributes |= mask;
        self.this_input_attributes_components |= 1u128.wrapping_shl((index * 4 + component) as u32);
    }

    pub fn set_input_user_attribute_per_patch(&mut self, index: i32) {
        self.used_input_attributes_per_patch.insert(index);
    }

    pub fn set_output_user_attribute(&mut self, index: i32) {
        self.used_output_attributes |= 1i32.wrapping_shl(index as u32);
    }

    pub fn set_output_user_attribute_per_patch(&mut self, index: i32) {
        self.used_output_attributes_per_patch.insert(index);
    }

    /// `MergeFromtNextStage`.
    pub fn merge_from_next_stage(
        &mut self,
        gp_passthrough: bool,
        next_uses_fixed_function_attributes: bool,
        next: &mut AttributeUsage,
        accessor: &Accessor,
    ) {
        self.next_input_attributes_components = next.this_input_attributes_components;
        self.next_used_input_attributes_per_patch =
            Some(next.used_input_attributes_per_patch.clone());
        self.next_uses_fixed_func_attributes = next_uses_fixed_function_attributes;

        self.next_used_input_attributes = next.used_input_attributes;
        if gp_passthrough {
            self.passthrough_attributes = next.used_input_attributes & !self.used_output_attributes;
        } else {
            self.used_output_attributes |= next.used_input_attributes;
            self.used_output_attributes_per_patch
                .extend(next.used_input_attributes_per_patch.iter().copied());
        }

        if !self.used_output_attributes_per_patch.is_empty() {
            // Regular and per-patch locations can't overlap: per-patch ones take unused regular locations.
            let mut locations = NetMap::new();
            let mut free_mask = !self.used_output_attributes;
            for &attr in self.used_output_attributes_per_patch.iter() {
                let location = free_mask.trailing_zeros();
                if location == 32 {
                    accessor.log(&format!(
                        "No enough free locations for patch input/output 0x{attr:X}."
                    ));
                    break;
                }
                locations.insert(attr, location as i32);
                free_mask &= !(1i32.wrapping_shl(location));
            }
            // Both stages must agree on the locations.
            self.per_patch_attribute_locations = Some(locations.clone());
            next.per_patch_attribute_locations = Some(locations);
        }
    }

    pub fn per_patch_attribute_location(&self, index: i32) -> i32 {
        self.per_patch_attribute_locations
            .as_ref()
            .and_then(|m| m.get(&index))
            .copied()
            .unwrap_or(index)
    }

    pub fn is_used_output_attribute(&self, attr: i32) -> bool {
        use attribute_consts::{USER_ATTRIBUTE_BASE, USER_ATTRIBUTE_END};
        if self.next_uses_fixed_func_attributes
            && (USER_ATTRIBUTE_BASE..USER_ATTRIBUTE_END).contains(&attr)
        {
            let index = (attr - USER_ATTRIBUTE_BASE) >> 4;
            return self.next_used_input_attributes & (1 << index) != 0;
        }
        true
    }

    pub fn free_user_attribute(&self, is_output: bool, mut index: i32) -> i32 {
        let mut use_mask = if is_output {
            self.next_used_input_attributes
        } else {
            self.this_used_input_attributes
        };
        let mut bit = -1;
        while use_mask != -1 {
            bit = (!use_mask).trailing_zeros() as i32;
            if bit == 32 {
                bit = -1;
                break;
            } else if index < 1 {
                break;
            }
            use_mask |= 1i32.wrapping_shl(bit as u32);
            index -= 1;
        }
        bit
    }

    pub fn set_all_input_user_attributes(&mut self) {
        self.used_input_attributes |= ALL_ATTRIBUTES_MASK;
        self.this_input_attributes_components |= !0u128 >> (128 - MAX_ATTRIBUTES * 4);
    }

    pub fn set_all_output_user_attributes(&mut self) {
        self.used_output_attributes |= ALL_ATTRIBUTES_MASK;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoUsage {
    used_features: FeatureFlags,
    pub clip_distances_written: u8,
    pub user_defined_map: i32,
}

impl IoUsage {
    pub fn new(used_features: FeatureFlags, clip: u8, user_defined_map: i32) -> Self {
        Self {
            used_features,
            clip_distances_written: clip,
            user_defined_map,
        }
    }

    pub fn uses_rt_layer(self) -> bool {
        self.used_features.has_flag(FeatureFlags::RtLayer)
    }

    pub fn uses_viewport_index(self) -> bool {
        self.used_features.has_flag(FeatureFlags::ViewportIndex)
    }

    pub fn uses_viewport_mask(self) -> bool {
        self.used_features.has_flag(FeatureFlags::ViewportMask)
    }

    pub fn combine(self, other: Self) -> Self {
        Self {
            used_features: self.used_features | other.used_features,
            clip_distances_written: self.clip_distances_written | other.clip_distances_written,
            user_defined_map: self.user_defined_map | other.user_defined_map,
        }
    }
}
