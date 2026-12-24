//! `Program.cs`'s `Accessor`: every host query the translator makes, answered from the job, and `Main`'s retry of a translation whose
//! texture or image types had to be guessed. `IGpuAccessor`'s defaults are here too, for the queries the program does not override.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};

use crate::defs::{GpuGraphicsState};
use crate::types::{TranslationFlags};
use crate::job::{Job, SharedSpill, Texture};
use crate::types::*;

const TEX_BASE: i32 = 0x20;
const IMG_BASE: i32 = 0x120;
const IMG_SLOTS: i32 = 8;
const SEP_TEX_BASE: i32 = 0x168;
const SEP_TEX_SLOT0: i32 = 128;
const SAMP_BASE: i32 = 0x568;
const C2_HANDLE_WORDS: i32 = (SAMP_BASE + 8 * 128) / 8;

/// The translation flags `Main` gives a job.
pub fn translation_flags(job: &Job) -> TranslationFlags {
    let mut flags = TranslationFlags::MetalImageAtomics;
    if job.ssbo_align.is_none() {
        flags |= TranslationFlags::MetalUniformBounds
            | TranslationFlags::MetalBufferImageBias
            | TranslationFlags::MetalStorageBounds;
    }
    if job.debug {
        flags |= TranslationFlags::DebugMode;
    }
    flags |= match job.stage.as_str() {
        "cs" => TranslationFlags::Compute,
        "ts" => TranslationFlags::Compute | TranslationFlags::TaskShader,
        "ms" => TranslationFlags::Compute | TranslationFlags::MeshShader,
        _ => TranslationFlags::None,
    };
    if job.arch.as_deref() == Some("sm86") {
        flags |= TranslationFlags::Ampere;
    }
    flags
}

/// The queries share one accessor (the C# passes it everywhere), so the answers' side effects sit in cells.
pub struct Accessor<'a> {
    job: &'a Job,
    code: &'a [u8],
    binding: Cell<i32>,
    notes: RefCell<Vec<String>>,
    image_types: Option<HashMap<i32, SamplerType>>,
    texture_types: Option<HashMap<i32, SamplerType>>,
    image_query_guessed: Cell<bool>,
    guessed_handles: RefCell<BTreeSet<i32>>,
    fetch_1d: RefCell<BTreeSet<i32>>,
    shared_spill: Cell<Option<SharedSpill>>,
}

/// A handle's texture or image slot as the job's tables number them, -1 when neither word is in the table.
fn slot(handle: i32, cbuf_slot: i32, image: bool) -> i32 {
    if cbuf_slot >= 0 && (cbuf_slot & 0xffff) != 2 {
        return -1;
    }
    let (w0, w1, kind) = unpack_offsets(handle);
    let one = kind == TextureHandleType::CombinedSampler as u32
        || kind == TextureHandleType::SeparateConstantSamplerHandle as u32;
    for w in [w0, w1].into_iter().take(if one { 1 } else { 2 }) {
        let b = w * 4;
        if b % 8 != 0 {
            continue;
        }
        if image && (IMG_BASE..IMG_BASE + 8 * IMG_SLOTS).contains(&b) {
            return (b - IMG_BASE) / 8;
        }
        if !image && (TEX_BASE..SEP_TEX_BASE).contains(&b) {
            return (b - TEX_BASE) / 8;
        }
        if !image && (SEP_TEX_BASE..SAMP_BASE).contains(&b) {
            return SEP_TEX_SLOT0 + (b - SEP_TEX_BASE) / 8;
        }
    }
    -1
}

fn attribute(s: &str) -> AttributeType {
    match s {
        "sint" => AttributeType::Sint,
        "uint" => AttributeType::Uint,
        _ => AttributeType::Float,
    }
}

fn find<T>(table: &[(u32, T)], slot: i32) -> Option<&T> {
    let slot = u32::try_from(slot).ok()?;
    table.iter().find(|(s, _)| *s == slot).map(|(_, v)| v)
}

impl<'a> Accessor<'a> {
    pub fn new(job: &'a Job, code: &'a [u8]) -> Self {
        Self {
            job,
            code,
            binding: Cell::new(1),
            notes: RefCell::default(),
            image_types: None,
            texture_types: None,
            image_query_guessed: Cell::new(false),
            guessed_handles: RefCell::default(),
            fetch_1d: RefCell::default(),
            shared_spill: Cell::new(None),
        }
    }

    /// An accessor with the types a second translation is given (for replaying recordings).
    pub fn with_types(
        job: &'a Job,
        code: &'a [u8],
        image_types: Option<HashMap<i32, SamplerType>>,
        texture_types: Option<HashMap<i32, SamplerType>>,
    ) -> Self {
        Self {
            image_types,
            texture_types,
            ..Self::new(job, code)
        }
    }

    pub fn job(&self) -> &'a Job {
        self.job
    }

    // ---- what `Main` reads back

    pub fn notes(&self) -> Vec<String> {
        self.notes.borrow().clone()
    }

    /// A note that is not the translator's own message (`Notes.Add`).
    pub fn note(&self, text: String) {
        self.notes.borrow_mut().push(text);
    }

    pub fn shared_spill(&self) -> Option<SharedSpill> {
        self.shared_spill.get()
    }

    /// `res.json`'s `fetch1d`, ascending.
    pub fn fetch_1d(&self) -> Vec<i32> {
        self.fetch_1d.borrow().iter().copied().collect()
    }

    pub fn image_query_guessed(&self) -> bool {
        self.image_query_guessed.get()
    }

    fn image_types_of(images: &[Texture]) -> HashMap<i32, SamplerType> {
        let mask = SamplerType::Mask | SamplerType::Array;
        images
            .iter()
            .filter(|im| im.cbuf_slot == 2 || im.cbuf_slot < 0)
            .map(|im| (im.handle, SamplerType(im.kind as u32) & mask))
            .collect()
    }

    fn texture_types_of(&self, textures: &[Texture]) -> HashMap<i32, SamplerType> {
        let mask = SamplerType::Mask | SamplerType::Array | SamplerType::Multisample;
        let guessed_handles = self.guessed_handles.borrow();
        let mut types = HashMap::new();
        let mut mixed = BTreeSet::new();
        for t in textures.iter().filter(|t| t.array == 1) {
            let ty = SamplerType(t.kind as u32) & mask;
            let slot = slot(t.handle, t.cbuf_slot, false);
            if slot < 0 || (ty == SamplerType::Texture2D && guessed_handles.contains(&t.handle)) {
                continue;
            }
            match types.get(&slot) {
                Some(&seen) if seen != ty => {
                    mixed.insert(slot);
                }
                _ => {
                    types.insert(slot, ty);
                }
            }
        }
        let guessed: BTreeSet<i32> = guessed_handles
            .iter()
            .map(|&h| self::slot(h, -1, false))
            .collect();
        types.retain(|k, v| {
            !mixed.contains(k) && guessed.contains(k) && *v != SamplerType::Texture2D
        });
        types
    }

    // ---- the queries

    pub fn query_geometry_input_fixed(&self) -> bool {
        false
    }

    pub fn query_constant_buffer1_size(&self) -> i32 {
        self.job.c1.len() as i32
    }

    pub fn query_ampere_compute_c0_layout(&self) -> Option<[i32; 7]> {
        self.job.nvn2_cs.map(|l| l.map(|v| v as i32))
    }

    pub fn query_mesh_shader_layout(&self) -> Option<Vec<i32>> {
        None
    }

    pub fn query_mesh_shader_topology(&self) -> i32 {
        3
    }

    pub fn query_mesh_shader_gl_depth_spec_id(&self) -> i32 {
        -1
    }

    pub fn query_ampere_stage_bank(&self) -> i32 {
        -1
    }

    pub fn query_ampere_stage_memory(&self) -> Option<Vec<i32>> {
        None
    }

    pub fn query_host_storage_handles(&self) -> bool {
        self.job.ssbo_align.is_none()
    }

    pub fn constant_buffer1_read(&self, offset: i32) -> u32 {
        let c1 = &self.job.c1;
        let word = usize::try_from(offset)
            .ok()
            .and_then(|at| c1.get(at..at.checked_add(4)?));
        match word {
            Some(w) => u32::from_le_bytes([w[0], w[1], w[2], w[3]]),
            None => {
                self.note(format!(
                    "c1 read out of bounds +{offset:X} (c1 length {})",
                    c1.len()
                ));
                0
            }
        }
    }

    /// The translator's own messages.
    pub fn log(&self, message: &str) {
        self.note(format!("translator: {message}"));
    }

    pub fn create_constant_buffer_binding(&self, _index: i32) -> SetBindingPair {
        self.take_bindings(1)
    }

    pub fn create_image_binding(&self, count: i32, _is_buffer: bool) -> SetBindingPair {
        self.take_bindings(count)
    }

    pub fn create_storage_buffer_binding(&self, _index: i32) -> SetBindingPair {
        self.take_bindings(1)
    }

    pub fn create_texture_binding(&self, count: i32, _is_buffer: bool) -> SetBindingPair {
        self.take_bindings(count)
    }

    fn take_bindings(&self, count: i32) -> SetBindingPair {
        let binding = self.binding.get();
        self.binding.set(binding.wrapping_add(count));
        SetBindingPair {
            set_index: 0,
            binding,
        }
    }

    pub fn create_extra_set(&self) -> i32 {
        -1
    }

    /// The code from `address` to its end (the C# gives whole 8-byte words of it, so the rest is cut).
    pub fn get_code(&self, address: u64) -> &'a [u8] {
        let rest = usize::try_from(address)
            .ok()
            .and_then(|at| self.code.get(at..))
            .unwrap_or_default();
        &rest[..rest.len() & !7]
    }

    pub fn query_sampler_array_length_from_pool(&self) -> i32 {
        1 << 12
    }

    pub fn query_texture_array_length_from_buffer(&self, slot: i32) -> i32 {
        if slot == 2 { C2_HANDLE_WORDS } else { 32 }
    }

    pub fn query_texture_array_length_from_pool(&self) -> i32 {
        1 << 20
    }

    pub fn query_sampler_type(&self, handle: i32, cbuf_slot: i32) -> SamplerType {
        let tex_slot = slot(handle, cbuf_slot, false);
        let img_slot = slot(handle, cbuf_slot, true);
        let t = find(&self.job.tex, tex_slot)
            .map(String::as_str)
            .or_else(|| find(&self.job.img, img_slot).map(|i| i.kind.as_str()));
        if t.is_none() && img_slot >= 0 && cbuf_slot < 0 {
            if let Some(&it) = self.image_types.as_ref().and_then(|m| m.get(&handle)) {
                self.note(format!(
                    "texture handle {handle:X} is image slot {img_slot}: type {} from the shader's image instructions",
                    it.to_csharp_string()
                ));
                return it;
            }
            self.image_query_guessed.set(true);
        }
        if t.is_none() && tex_slot >= 0 && img_slot < 0 {
            if let Some(&tt) = self.texture_types.as_ref().and_then(|m| m.get(&tex_slot)) {
                self.note(format!(
                    "texture handle {handle:X} is texture slot {tex_slot}: type {} from the shader's other instructions",
                    tt.to_csharp_string()
                ));
                return tt;
            }
            self.guessed_handles.borrow_mut().insert(handle);
        }
        let Some(t) = t else {
            self.note(format!(
                "texture handle {handle:X} (constant buffer {cbuf_slot}, slot {tex_slot}) has no type in the answer table, using 2D"
            ));
            return SamplerType::Texture2D;
        };
        match t {
            "1d" => SamplerType::Texture1D,
            "1darray" => SamplerType::Texture1D | SamplerType::Array,
            "buffer" => SamplerType::TextureBuffer,
            "2darray" => SamplerType::Texture2D | SamplerType::Array,
            "2dms" => SamplerType::Texture2D | SamplerType::Multisample,
            "2dmsarray" => SamplerType::Texture2D | SamplerType::Multisample | SamplerType::Array,
            "3d" => SamplerType::Texture3D,
            "cube" => SamplerType::TextureCube,
            "cubearray" => SamplerType::TextureCube | SamplerType::Array,
            _ => SamplerType::Texture2D,
        }
    }

    pub fn record_texel_fetch_1d(&self, handle: i32) {
        let slot = slot(handle, -1, false);
        if slot >= 0 {
            self.fetch_1d.borrow_mut().insert(slot);
        }
    }

    pub fn query_texture_format(&self, handle: i32, cbuf_slot: i32) -> TextureFormat {
        let slot = slot(handle, cbuf_slot, true);
        let Some(f) = find(&self.job.img, slot).and_then(|i| i.format.as_deref()) else {
            self.note(format!(
                "image handle {handle:X} slot {slot} has no format in the answer table, using R8G8B8A8Unorm"
            ));
            return TextureFormat::R8G8B8A8Unorm;
        };
        TextureFormat::ALL
            .iter()
            .copied()
            .find(|t| t.name().eq_ignore_ascii_case(f.trim()))
            .unwrap_or(TextureFormat::R8G8B8A8Unorm)
    }

    pub fn query_texture_coord_normalized(&self, _handle: i32, _cbuf_slot: i32) -> bool {
        true
    }

    fn local(&self, i: usize) -> i32 {
        self.job.local.map_or(1, |l| l[i] as i32)
    }

    pub fn query_compute_local_size_x(&self) -> i32 {
        self.local(0)
    }

    pub fn query_compute_local_size_y(&self) -> i32 {
        self.local(1)
    }

    pub fn query_compute_local_size_z(&self) -> i32 {
        self.local(2)
    }

    pub fn query_compute_local_memory_size(&self) -> i32 {
        0x1000
    }

    pub fn query_compute_shared_memory_size(&self) -> i32 {
        self.job.shared.map_or(0, |n| n as i32)
    }

    pub fn query_host_compute_shared_memory_max(&self) -> i32 {
        self.job.shared_max.map_or(0, |n| n as i32)
    }

    pub fn record_shared_spill(&self, slice_bytes: i32, workgroup_bytes: i32) {
        self.shared_spill.set(Some(SharedSpill {
            bytes: slice_bytes as u32,
            workgroup: workgroup_bytes as u32,
        }));
    }

    pub fn query_constant_buffer_use(&self) -> u32 {
        0
    }

    /// An error where `attr` or `fout` name a location past the C#'s arrays.
    pub fn query_graphics_state(&self) -> Result<GpuGraphicsState, String> {
        let mut state = GpuGraphicsState {
            topology: InputTopology::Triangles,
            tess_patch_type: TessPatchType::Triangles,
            tess_spacing: TessSpacing::EqualSpacing,
            point_size: 1.0,
            alpha_test_compare: AlphaTestOp::Always,
            origin_upper_left: true,
            ..GpuGraphicsState::default()
        };
        for (location, s) in &self.job.attr {
            *state
                .attribute_types
                .get_mut(*location as usize)
                .ok_or("attribute location out of range")? = attribute(s);
        }
        for (location, s) in &self.job.fout {
            *state
                .fragment_output_types
                .get_mut(*location as usize)
                .ok_or("fragment output out of range")? = attribute(s);
        }
        Ok(state)
    }

    pub fn query_has_constant_buffer_draw_parameters(&self) -> bool {
        self.job.ssbo_align.is_some()
    }

    pub fn query_has_unaligned_storage_buffer(&self) -> bool {
        self.job.ssbo_align.is_some()
    }

    pub fn query_host_gather_bias_precision(&self) -> i32 {
        self.job.gather_bias.map_or(0, |n| n as i32)
    }

    pub fn query_host_reduced_precision(&self) -> bool {
        self.job.reduced
    }

    pub fn query_host_has_front_facing_bug(&self) -> bool {
        false
    }

    pub fn query_host_has_vector_indexing_bug(&self) -> bool {
        false
    }

    pub fn query_host_storage_buffer_offset_alignment(&self) -> i32 {
        self.job.ssbo_align.map_or(16, |n| n as i32)
    }

    pub fn query_host_subgroup_size(&self) -> i32 {
        self.job.subgroup_size.map_or(32, |n| n as i32)
    }

    pub fn query_host_supports_bgra_format(&self) -> bool {
        true
    }

    pub fn query_host_supports_fragment_shader_interlock(&self) -> bool {
        true
    }

    pub fn query_host_supports_fragment_shader_ordering_intel(&self) -> bool {
        false
    }

    pub fn query_host_supports_geometry_shader(&self) -> bool {
        true
    }

    pub fn query_host_supports_geometry_shader_passthrough(&self) -> bool {
        self.job.gs_passthrough != Some(false)
    }

    pub fn query_host_supports_image_load_formatted(&self) -> bool {
        true
    }

    pub fn query_host_supports_layer_vertex_tessellation(&self) -> bool {
        true
    }

    pub fn query_host_supports_non_constant_texture_offset(&self) -> bool {
        true
    }

    pub fn query_host_supports_scaled_vertex_formats(&self) -> bool {
        true
    }

    pub fn query_host_supports_separate_sampler(&self) -> bool {
        true
    }

    pub fn query_host_supports_shader_ballot(&self) -> bool {
        true
    }

    pub fn query_host_supports_shader_barrier_divergence(&self) -> bool {
        true
    }

    pub fn query_host_supports_shader_float64(&self) -> bool {
        true
    }

    pub fn query_host_supports_shader_non_uniform_indexing(&self) -> bool {
        false
    }

    pub fn query_host_supports_snorm_buffer_texture_format(&self) -> bool {
        true
    }

    pub fn query_host_supports_texture_gather_offsets(&self) -> bool {
        true
    }

    pub fn query_host_supports_texture_shadow_lod(&self) -> bool {
        true
    }

    pub fn query_host_supports_transform_feedback(&self) -> bool {
        true
    }

    pub fn query_host_supports_viewport_index_vertex_tessellation(&self) -> bool {
        true
    }

    pub fn query_host_supports_viewport_mask(&self) -> bool {
        true
    }

    pub fn query_host_supports_depth_clip_control(&self) -> bool {
        false
    }

    pub fn query_transform_feedback_enabled(&self) -> bool {
        false
    }

    pub fn query_transform_feedback_varying_locations(&self, _buffer: i32) -> &'static [u8] {
        &[]
    }

    pub fn query_transform_feedback_stride(&self, _buffer: i32) -> i32 {
        0
    }

    pub fn register_texture(&self, _handle: i32, _cbuf_slot: i32) {}
}

/// What the retry looks at in a finished translation: `ShaderProgram.Info`'s textures and images, as `res.json` writes them.
pub trait Bindings {
    fn textures(&self) -> &[Texture];
    fn images(&self) -> &[Texture];
}

/// `Main`: translates, and translates once more with the types the first pass found when a query had to be guessed. The accessor
/// returned is the one of the translation returned (its notes are `res.json`'s).
pub fn translate_job<'a, T: Bindings, E>(
    job: &'a Job,
    code: &'a [u8],
    mut translate: impl FnMut(&Accessor<'a>) -> Result<T, E>,
) -> Result<(T, Accessor<'a>), E> {
    let accessor = Accessor::new(job, code);
    let result = translate(&accessor)?;
    let image_types = accessor
        .image_query_guessed()
        .then(|| Accessor::image_types_of(result.images()))
        .filter(|t| !t.is_empty());
    let texture_types =
        Some(accessor.texture_types_of(result.textures())).filter(|t| !t.is_empty());
    if image_types.is_none() && texture_types.is_none() {
        return Ok((result, accessor));
    }
    let accessor = Accessor {
        image_types,
        texture_types,
        ..Accessor::new(job, code)
    };
    let result = translate(&accessor)?;
    Ok((result, accessor))
}
