//! The two constant blocks FSR 3.1's passes read (`vka_fsr3.c`'s `f3_consts` and `f3_spd`), and where
//! each evaluation's copy of them sits in the uniform buffer.
//!
//! A uniform block is what a shader reads, so every field is the C's, in the C's order and width: 148
//! bytes for the upscaler's, 24 for the SPD's.

/// One evaluation's constant block: the upscaler's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Consts {
    pub render_size: [i32; 2],
    pub previous_render_size: [i32; 2],
    pub upscale_size: [i32; 2],
    pub previous_upscale_size: [i32; 2],
    pub max_render_size: [i32; 2],
    pub max_upscale_size: [i32; 2],
    /// Reversed infinite depth with a typical camera; only the disocclusion thresholds read it.
    pub device_to_view_depth: [f32; 4],
    /// This frame's sub-pixel jitter, in input pixels.
    pub jitter: [f32; 2],
    pub previous_jitter: [f32; 2],
    /// The game's motion vectors (DLSS's, to input pixels) over the render size.
    pub motion_vector_scale: [f32; 2],
    pub downscale_factor: [f32; 2],
    /// Never set by the host: the passes read it as zero.
    pub motion_vector_jitter_cancellation: [f32; 2],
    pub tan_half_fov: f32,
    pub jitter_phase_count: f32,
    pub delta_time: f32,
    pub delta_pre_exposure: f32,
    pub view_space_to_meters: f32,
    pub frame_index: f32,
    pub velocity_factor: f32,
    pub reactiveness_scale: f32,
    pub shading_change_scale: f32,
    pub accumulation_added_per_frame: f32,
    pub min_disocclusion_accumulation: f32,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Consts>() == 148);
    assert!(offset_of!(Consts, render_size) == 0);
    assert!(offset_of!(Consts, previous_render_size) == 8);
    assert!(offset_of!(Consts, upscale_size) == 16);
    assert!(offset_of!(Consts, previous_upscale_size) == 24);
    assert!(offset_of!(Consts, max_render_size) == 32);
    assert!(offset_of!(Consts, max_upscale_size) == 40);
    assert!(offset_of!(Consts, device_to_view_depth) == 48);
    assert!(offset_of!(Consts, jitter) == 64);
    assert!(offset_of!(Consts, previous_jitter) == 72);
    assert!(offset_of!(Consts, motion_vector_scale) == 80);
    assert!(offset_of!(Consts, downscale_factor) == 88);
    assert!(offset_of!(Consts, motion_vector_jitter_cancellation) == 96);
    assert!(offset_of!(Consts, tan_half_fov) == 104);
    assert!(offset_of!(Consts, jitter_phase_count) == 108);
    assert!(offset_of!(Consts, delta_time) == 112);
    assert!(offset_of!(Consts, delta_pre_exposure) == 116);
    assert!(offset_of!(Consts, view_space_to_meters) == 120);
    assert!(offset_of!(Consts, frame_index) == 124);
    assert!(offset_of!(Consts, velocity_factor) == 128);
    assert!(offset_of!(Consts, reactiveness_scale) == 132);
    assert!(offset_of!(Consts, shading_change_scale) == 136);
    assert!(offset_of!(Consts, accumulation_added_per_frame) == 140);
    assert!(offset_of!(Consts, min_disocclusion_accumulation) == 144);
};

/// The SPD pyramids' constants: how many levels they reduce over and how many work groups run.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Spd {
    pub mips: u32,
    pub num_work_groups: u32,
    pub work_group_offset: [u32; 2],
    pub render_size: [u32; 2],
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Spd>() == 24);
    assert!(offset_of!(Spd, mips) == 0);
    assert!(offset_of!(Spd, num_work_groups) == 4);
    assert!(offset_of!(Spd, work_group_offset) == 8);
    assert!(offset_of!(Spd, render_size) == 16);
};

/// One constant block's bytes in the uniform buffer: Adreno's offset alignment is 64, so a block never
/// shares a cache line's worth of offset with the next.
pub const SLOT: u32 = 256;
/// One evaluation's three blocks: the upscaler's, then the SPD's (the pyramids) or RCAS's.
pub const FRAME: u32 = 3 * SLOT;
/// Evaluations in flight at most, each with its own three blocks.
pub const RING: u32 = 16;
/// The Lanczos table's upload, after the ring.
pub const LUT_OFF: u32 = RING * FRAME;

/// The Lanczos table's own size in bytes, what the buffer is made with after [`LUT_OFF`].
pub const LUT_BYTES: u32 = 256;