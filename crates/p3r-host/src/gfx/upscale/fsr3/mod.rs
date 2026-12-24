//! The numbers of AMD's FSR 3.1 temporal upscaler (`vka_fsr3.c`): its passes' bindings, its constant
//! blocks, the state one evaluation keeps for the next, and the tables and sharpening constants the
//! passes are dispatched with.
//!
//! Pure: no Vulkan here.

pub mod consts;

// The images, pipelines and the evaluation: Vulkan, so only where there is a device. `live` and `motion`
// take the game's TAA description, which is only crate-wide.
#[cfg(all(target_os = "android", not(test)))]
pub(crate) mod live;
#[cfg(all(target_os = "android", not(test)))]
pub(crate) mod motion;
#[cfg(all(target_os = "android", not(test)))]
pub mod setup;

use consts::{Consts, Spd};

/// What one binding of a pass is. The C writes them as the letters `T`, `I` and `U` of `g_kinds`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A sampled image.
    Texture,
    /// A storage image.
    Image,
    /// A uniform buffer.
    Uniform,
}

/// The nine compute passes, in the order they are made and run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pass {
    Prep,
    Luma,
    ShadingPyramid,
    Shading,
    React,
    Instability,
    Accumulate,
    AccumulateSharpen,
    Rcas,
}

impl Pass {
    pub const ALL: [Pass; 9] = [
        Pass::Prep,
        Pass::Luma,
        Pass::ShadingPyramid,
        Pass::Shading,
        Pass::React,
        Pass::Instability,
        Pass::Accumulate,
        Pass::AccumulateSharpen,
        Pass::Rcas,
    ];

    /// The pass's bindings in order, without the two samplers the caller pushes after them.
    pub fn kinds(self) -> &'static [Kind] {
        KINDS[self as usize]
    }
}

/// The largest pass has 13 bindings; with the two samplers that is the 15 push descriptors a set needs.
const MAX_BINDINGS: usize = 13;

const KINDS: [&[Kind]; 9] = {
    use Kind::{Image as I, Texture as T, Uniform as U};
    [
        &[T, T, T, I, I, I, I, I, U],
        &[T, T, I, I, I, I, I, I, I, I, I, U, U],
        &[T, T, T, T, I, I, I, I, I, I, I, U, U],
        &[T, I, U],
        &[T, T, T, T, T, T, T, T, T, I, I, I, U],
        &[T, T, T, T, T, T, T, I, I, U],
        &[T, T, T, T, T, T, T, T, T, I, I, I, U],
        &[T, T, T, T, T, T, T, T, T, I, I, I, U],
        &[T, T, I, U, U],
    ]
};

const _: () = {
    let mut i = 0;
    while i < KINDS.len() {
        assert!(KINDS[i].len() <= MAX_BINDINGS);
        i += 1;
    }
};

/// The most levels the SPD pyramids store: the shaders read six of them by name.
pub const STORED_MIPS: u32 = 6;
/// The most levels the SPD's constants ask for.
pub const MAX_MIPS: u32 = 12;

/// Texels per work group on one axis of the SPD pyramids.
pub const TILE: u32 = 64;

/// Work groups on one axis for a `size` over `tile` texels.
pub fn groups(v: u32, t: u32) -> u32 {
    // C unsigned arithmetic: the sum wraps before the division
    v.wrapping_add(t).wrapping_sub(1) / t
}

/// The SPD's constants for a render size: the levels it reduces over, capped, and the group count of the
/// luma and shading pyramids.
pub fn spd(rw: u32, rh: u32) -> Spd {
    let mx = rw.max(rh);
    // floor(log2(max)): the largest m with 2^m <= max, and 0 when max is under 2
    let mut mips = 0u32;
    while mips < MAX_MIPS && (2u32 << mips) <= mx {
        mips += 1;
    }
    Spd {
        mips,
        num_work_groups: groups(rw, TILE) * groups(rh, TILE),
        work_group_offset: [0, 0],
        render_size: [rw, rh],
    }
}

/// The levels of the half-size SPD image: one per halving of the larger axis, never fewer than the ones
/// the shaders read. Either axis may be 0.
pub fn stored_levels(hw: u32, hh: u32) -> u32 {
    let m = hw.max(hh);
    // floor(log2(max)) + 1; the shift is bounded so a size over 2^31 cannot loop for ever
    let mut levels = 1u32;
    while levels < 32 && (1u32 << levels) <= m {
        levels += 1;
    }
    levels.max(STORED_MIPS)
}

/// PI as the C writes it.
const PI: f32 = 3.14159265;
const FLT_EPSILON: f32 = 1.1920929e-7;
/// The camera the disocclusion thresholds are tuned for: a 60 degree vertical field of view and a
/// 0.1 near plane.
const NEAR_PLANE: f32 = 0.1;
const FOV: f32 = 60.0 * PI / 180.0;

/// A binary16's bits, rounded to nearest even as a C `_Float16` conversion does. Only the normal range
/// is exact; an overflow becomes an infinity and an underflow a zero or a subnormal.
pub fn half_bits(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let man = bits & 0x7F_FFFF;
    if exp == 0xFF {
        // an infinity, or a NaN kept as one
        return if man == 0 { sign | 0x7C00 } else { sign | 0x7C00 | 0x0200 | ((man >> 13) as u16 & 0x01FF) };
    }
    let e = exp - 127 + 15;
    if e >= 0x1F {
        return sign | 0x7C00;
    }
    if e <= 0 {
        // the result is subnormal or zero: the mantissa shifts right, with a round at its halfway point
        let full = man | 0x80_0000;
        let shift = 126 - exp;
        if shift >= 31 {
            return sign;
        }
        let m = full >> shift;
        let rem = full & ((1u32 << shift) - 1);
        let half = 1u32 << (shift - 1);
        let m = if rem > half || (rem == half && m & 1 != 0) { m + 1 } else { m };
        // a mantissa that rounds up to 1024 is the smallest normal, which the same bits say
        return sign | m as u16;
    }
    let mut m = man >> 13;
    let rem = man & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && m & 1 != 0) {
        m += 1;
    }
    if m == 0x400 {
        // the mantissa carried into the exponent
        let e = e + 1;
        if e >= 0x1F {
            return sign | 0x7C00;
        }
        return sign | ((e as u16) << 10);
    }
    sign | ((e as u16) << 10) | (m as u16)
}

/// RCAS's strength from the sharpness switch: the switch as f32, the stops it maps to, and the strength
/// as bits and as two half floats. `on` is whether the sharpen pass runs at all.
pub fn sharpen(v: f64) -> (bool, [u32; 4]) {
    let sharp = v as f32;
    let clamped = if sharp < 0.0 { 0.0 } else if sharp > 1.0 { 1.0 } else { sharp };
    let stops = 2.0 - 2.0 * clamped;
    let sx = (-stops).exp2();
    let h = half_bits(sx) as u32;
    (sharp > 0.0, [sx.to_bits(), h | (h << 16), 0, 0])
}

/// FSR's Lanczos-2 table, 128 int16 taps: the product of two sincs over the filter's support, scaled to
/// full scale. Entry 0 is the centre and is exactly 1.
pub fn lanczos() -> [i16; 128] {
    let mut lut = [0i16; 128];
    for (i, slot) in lut.iter_mut().enumerate() {
        let x = 2.0 * i as f32 / 127.0;
        let px = PI * x;
        let y = if x.abs() < FLT_EPSILON {
            1.0
        } else {
            (px.sin() / px) * ((0.5 * px).sin() / (0.5 * px))
        };
        // lroundf: halves away from zero
        *slot = (y * 32767.0).round() as i16;
    }
    lut
}

/// What one evaluation keeps for the next: the previous sizes and jitter, the jitter phase count and the
/// frame index.
#[derive(Clone, Copy)]
pub struct Track {
    prev_rs: [i32; 2],
    prev_us: [i32; 2],
    prev_jitter: [f32; 2],
    phase_count: f32,
    frame_index: f32,
}

impl Track {
    pub const fn new() -> Track {
        Track { prev_rs: [0; 2], prev_us: [0; 2], prev_jitter: [0.0; 2], phase_count: 0.0, frame_index: 0.0 }
    }

    /// This frame's constants, and the state the next frame reads.
    ///
    /// `first` is the first evaluation after the images were made: the previous sizes and jitter are then
    /// the current ones, so no history is read. `reset` and whether `dt_ms` is too long to accumulate are
    /// the caller's; both are passed in already decided.
    pub fn eval(
        &mut self,
        rw: u32,
        rh: u32,
        uw: u32,
        uh: u32,
        jitter: [f32; 2],
        mv: [f32; 2],
        dt_ms: f32,
        first: bool,
        reset: bool,
    ) -> Consts {
        let rs = [rw as i32, rh as i32];
        let us = [uw as i32, uh as i32];
        let mut k = Consts {
            render_size: rs,
            previous_render_size: if first { rs } else { self.prev_rs },
            upscale_size: us,
            previous_upscale_size: if first { us } else { self.prev_us },
            max_render_size: rs,
            max_upscale_size: us,
            device_to_view_depth: [0.0; 4],
            jitter,
            previous_jitter: if first { jitter } else { self.prev_jitter },
            motion_vector_scale: [0.0; 2],
            downscale_factor: [0.0; 2],
            motion_vector_jitter_cancellation: [0.0; 2],
            tan_half_fov: 0.0,
            jitter_phase_count: 0.0,
            delta_time: 0.0,
            delta_pre_exposure: 0.0,
            view_space_to_meters: 0.0,
            frame_index: 0.0,
            velocity_factor: 0.0,
            reactiveness_scale: 0.0,
            shading_change_scale: 0.0,
            accumulation_added_per_frame: 0.0,
            min_disocclusion_accumulation: 0.0,
        };
        // Reversed infinite depth with a typical camera: only FSR's disocclusion thresholds use it
        let aspect = rw as f32 / rh as f32;
        let cot = (0.5 * FOV).cos() / (0.5 * FOV).sin();
        k.device_to_view_depth = [-1.0 * (0.0 + FLT_EPSILON), NEAR_PLANE, 1.0 / (cot / aspect), 1.0 / cot];
        k.tan_half_fov = ((FOV * 0.5).tan() * aspect).atan().tan();
        k.motion_vector_scale = [mv[0] / rw as f32, mv[1] / rh as f32];
        k.downscale_factor = [rw as f32 / uw as f32, rh as f32 / uh as f32];
        // The jitter phase count follows the upscale ratio in one step per frame, so a changing ratio
        // does not jump the accumulation window
        let ratio = uw as f32 / rw as f32;
        let phases = (8.0 * ratio * ratio) as i32 as f32;
        if reset || self.phase_count == 0.0 {
            self.phase_count = phases;
        } else if phases > self.phase_count {
            self.phase_count += 1.0;
        } else if phases < self.phase_count {
            self.phase_count -= 1.0;
        }
        k.jitter_phase_count = self.phase_count;
        // A frame longer than a second is no longer a delta: the accumulation would smear
        k.delta_time = if dt_ms / 1000.0 > 1.0 { 1.0 } else if dt_ms < 0.0 { 0.0 } else { dt_ms / 1000.0 };
        k.delta_pre_exposure = 1.0;
        k.view_space_to_meters = 1.0;
        self.frame_index = if reset { 0.0 } else { self.frame_index + 1.0 };
        k.frame_index = self.frame_index;
        k.velocity_factor = 1.0;
        k.reactiveness_scale = 1.0;
        k.shading_change_scale = 1.0;
        k.accumulation_added_per_frame = 1.0 / 3.0;
        k.min_disocclusion_accumulation = -1.0 / 3.0;
        self.prev_rs = k.render_size;
        self.prev_us = k.upscale_size;
        self.prev_jitter = k.jitter;
        k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_passes_bind_what_the_c_says() {
        assert_eq!(Pass::Prep.kinds().len(), 9);
        assert_eq!(Pass::Luma.kinds().len(), 13);
        assert_eq!(Pass::ShadingPyramid.kinds().len(), 13);
        assert_eq!(Pass::Shading.kinds(), &[Kind::Texture, Kind::Image, Kind::Uniform]);
        assert_eq!(Pass::React.kinds().len(), 13);
        assert_eq!(Pass::Instability.kinds().len(), 10);
        assert_eq!(Pass::Accumulate.kinds().len(), 13);
        assert_eq!(Pass::AccumulateSharpen.kinds(), Pass::Accumulate.kinds());
        assert_eq!(Pass::Rcas.kinds().len(), 5);
        // the two samplers come after, so no pass needs more than 15 push descriptors
        for p in Pass::ALL {
            assert!(p.kinds().len() <= MAX_BINDINGS);
            // every pass reads its constants last
            assert_eq!(p.kinds().last(), Some(&Kind::Uniform));
        }
        // the order of the letters, spelled out
        let letters = |p: Pass| p.kinds().iter().map(|k| match k { Kind::Texture => 'T', Kind::Image => 'I', Kind::Uniform => 'U' }).collect::<String>();
        assert_eq!(letters(Pass::Prep), "TTTIIIIIU");
        assert_eq!(letters(Pass::Luma), "TTIIIIIIIIIUU");
        assert_eq!(letters(Pass::ShadingPyramid), "TTTTIIIIIIIUU");
        assert_eq!(letters(Pass::Shading), "TIU");
        assert_eq!(letters(Pass::React), "TTTTTTTTTIIIU");
        assert_eq!(letters(Pass::Instability), "TTTTTTTIIU");
        assert_eq!(letters(Pass::Accumulate), "TTTTTTTTTIIIU");
        assert_eq!(letters(Pass::AccumulateSharpen), "TTTTTTTTTIIIU");
        assert_eq!(letters(Pass::Rcas), "TTIUU");
    }

    #[test]
    fn the_groups_round_up() {
        assert_eq!(groups(0, 8), 0);
        assert_eq!(groups(1, 8), 1);
        assert_eq!(groups(8, 8), 1);
        assert_eq!(groups(9, 8), 2);
        assert_eq!(groups(64, 8), 8);
        assert_eq!(groups(65, 8), 9);
        assert_eq!(groups(1920, 16), 120);
        assert_eq!(groups(1921, 16), 121);
    }

    #[test]
    fn the_spd_levels_are_the_log_of_the_larger_axis() {
        let s = spd(1920, 1080);
        assert_eq!(s.mips, 10); // 2^10 = 1024 <= 1920 < 2048
        assert_eq!(s.num_work_groups, 30 * 17); // groups of 64 texels
        assert_eq!(s.work_group_offset, [0, 0]);
        assert_eq!(s.render_size, [1920, 1080]);
        assert_eq!(spd(1, 1).mips, 0);
        assert_eq!(spd(2, 2).mips, 1);
        assert_eq!(spd(1024, 1024).mips, 10);
        assert_eq!(spd(2048, 1).mips, 11);
        assert_eq!(spd(4096, 1).mips, 12);
        // over the cap: the shaders read twelve levels at most
        assert_eq!(spd(8192, 8192).mips, MAX_MIPS);
        assert_eq!(spd(0, 0).mips, 0);
    }

    #[test]
    fn the_stored_levels_are_at_least_six() {
        assert_eq!(stored_levels(960, 540), 10);
        assert_eq!(stored_levels(0, 0), STORED_MIPS);
        assert_eq!(stored_levels(1, 1), STORED_MIPS);
        assert_eq!(stored_levels(4, 1), STORED_MIPS);
        assert_eq!(stored_levels(33, 1), 6); // 2^5 = 32 <= 33 -> 6 on its own
        assert_eq!(stored_levels(64, 1), 7);
        assert_eq!(stored_levels(1, 1000), 10);
    }

    #[test]
    fn the_half_float_rounds_to_nearest_even() {
        assert_eq!(half_bits(1.0), 0x3C00);
        assert_eq!(half_bits(0.5), 0x3800);
        assert_eq!(half_bits(0.25), 0x3400);
        assert_eq!(half_bits(-1.0), 0xBC00);
        assert_eq!(half_bits(-0.0), 0x8000);
        assert_eq!(half_bits(2.0), 0x4000);
        // 1/3 is not a half float: the nearest is 0x3555, the remainder below the halfway point
        assert_eq!(half_bits(1.0 / 3.0), 0x3555);
        // 0.7 rounds up to 0x399A, whose value is 0.7001953125
        assert_eq!(half_bits(0.7), 0x399A);
        // exactly between two half floats: the even mantissa wins. Both are built with the halfway bit
        // set and nothing below it, in the exponent the target half has.
        let tie_up = ((125u32) << 23) | (0x155 << 13) | 0x1000; // 0x155 is odd, so it rounds up
        assert_eq!(half_bits(f32::from_bits(tie_up)), 0x3556);
        let tie_stay = ((125u32) << 23) | (0x156 << 13) | 0x1000; // 0x156 is even, so it stays
        assert_eq!(half_bits(f32::from_bits(tie_stay)), 0x3556);
        // overflow to an infinity, and the subnormal range
        assert_eq!(half_bits(65504.0), 0x7BFF);
        assert_eq!(half_bits(65520.0), 0x7C00);
        assert_eq!(half_bits(70000.0), 0x7C00);
        assert_eq!(half_bits(-70000.0), 0xFC00);
        assert_eq!(half_bits(6.1035156e-5), 0x0400); // 2^-14, the smallest normal
        assert_eq!(half_bits(3.0517578e-5), 0x0200);
        assert_eq!(half_bits(1.0e-8), 0x0000);
        assert_eq!(half_bits(f32::INFINITY), 0x7C00);
        assert_eq!(half_bits(f32::NEG_INFINITY), 0xFC00);
        assert!(half_bits(f32::NAN) & 0x7C00 == 0x7C00);
    }

    #[test]
    fn the_sharpness_becomes_the_rcas_strength() {
        let (on, rcas) = sharpen(0.5);
        assert!(on);
        // stops = 2 - 2 * 0.5 = 1, so the strength is 2^-1
        assert_eq!(rcas[0], 0.5f32.to_bits());
        assert_eq!(rcas[1], 0x3800 | (0x3800 << 16));
        assert_eq!(rcas[2..], [0, 0]);
        // the ends of the range: stops 2 at sharpness 0, stops 0 at 1
        assert_eq!(sharpen(0.0).1[0], 0.25f32.to_bits());
        assert!(!sharpen(0.0).0);
        assert_eq!(sharpen(1.0).1[0], 1.0f32.to_bits());
        assert_eq!(sharpen(-1.0).1[0], 0.25f32.to_bits());
        assert!(!sharpen(-1.0).0);
        // over the top: clamped to 1
        assert_eq!(sharpen(5.0).1[0], 1.0f32.to_bits());
        // the switch is read as f32 first
        assert_eq!(sharpen(0.5f64).1[0], 0.5f32.to_bits());
    }

    #[test]
    fn the_lanczos_table_is_the_sinc_product() {
        let lut = lanczos();
        // the centre tap is the whole filter; the last one sits at x = 2, where both sincs vanish
        assert_eq!(lut[0], 32767);
        assert_eq!(lut[127], 0);
        assert!(lut[1].abs() < lut[0]);
        // no tap overflows int16
    }

    #[test]
    fn the_first_evaluation_reads_its_own_history() {
        let mut t = Track::new();
        let k = t.eval(1920, 1080, 2560, 1440, [0.5, -0.25], [1.0, 2.0], 16.6, true, true);
        assert_eq!(k.render_size, [1920, 1080]);
        assert_eq!(k.upscale_size, [2560, 1440]);
        // first: the previous sizes and jitter are the current ones
        assert_eq!(k.previous_render_size, k.render_size);
        assert_eq!(k.previous_upscale_size, k.upscale_size);
        assert_eq!(k.previous_jitter, k.jitter);
        assert_eq!(k.max_render_size, k.render_size);
        assert_eq!(k.max_upscale_size, k.upscale_size);
        // a reset starts the frame index at 0 and the phase count at the ratio's
        assert_eq!(k.frame_index, 0.0);
        let ratio = 2560.0 / 1920.0;
        assert_eq!(k.jitter_phase_count, (8.0 * ratio * ratio) as i32 as f32);
        assert_eq!(k.delta_time, 16.6 / 1000.0);
        assert_eq!((k.delta_pre_exposure, k.view_space_to_meters), (1.0, 1.0));
        assert_eq!(k.velocity_factor, 1.0);
        assert_eq!(k.reactiveness_scale, 1.0);
        assert_eq!(k.shading_change_scale, 1.0);
        assert_eq!(k.accumulation_added_per_frame, 1.0 / 3.0);
        assert_eq!(k.min_disocclusion_accumulation, -1.0 / 3.0);
        assert_eq!(k.motion_vector_jitter_cancellation, [0.0; 2]);
        // the motion vectors are the game's over the render size
        assert_eq!(k.motion_vector_scale, [1.0 / 1920.0, 2.0 / 1080.0]);
        assert_eq!(k.downscale_factor, [1920.0 / 2560.0, 1080.0 / 1440.0]);
        // the camera: a 60 degree field of view, aspect 16:9
        let aspect = 1920.0 / 1080.0;
        let cot = (0.5 * FOV).cos() / (0.5 * FOV).sin();
        assert_eq!(k.device_to_view_depth[0], -1.0 * FLT_EPSILON);
        assert_eq!(k.device_to_view_depth[1], 0.1);
        assert_eq!(k.device_to_view_depth[2], 1.0 / (cot / aspect));
        assert_eq!(k.device_to_view_depth[3], 1.0 / cot);
        assert_eq!(k.tan_half_fov, ((FOV * 0.5).tan() * aspect).atan().tan());
    }

    #[test]
    fn the_second_evaluation_keeps_the_previous_frame() {
        let mut t = Track::new();
        let a = t.eval(1920, 1080, 2560, 1440, [0.5, -0.25], [1.0, 2.0], 16.6, true, false);
        let b = t.eval(1920, 1080, 2560, 1440, [0.25, 0.0], [1.0, 2.0], 16.6, false, false);
        // not first: the previous sizes are the ones the last evaluation had
        assert_eq!(b.previous_render_size, a.render_size);
        assert_eq!(b.previous_upscale_size, a.upscale_size);
        assert_eq!(b.previous_jitter, a.jitter);
        assert_eq!(b.jitter, [0.25, 0.0]);
        // the frame index counts on from the first evaluation, reset or not
        assert_eq!(a.frame_index, 1.0);
        assert_eq!(b.frame_index, 2.0);
        // the phase count moves one step per frame; here the ratio did not change, so it holds
        assert_eq!(a.jitter_phase_count, 14.0);
        assert_eq!(b.jitter_phase_count, 14.0);
    }

    #[test]
    fn the_phase_count_follows_the_ratio_in_one_step() {
        let mut t = Track::new();
        // 8 * (2560/1920)^2 = 14.2 -> 14
        let a = t.eval(1920, 1080, 2560, 1440, [0.0; 2], [0.0; 2], 16.6, true, true);
        assert_eq!(a.jitter_phase_count, 14.0);
        // a smaller ratio: one step down per frame, not straight to 9
        let b = t.eval(1920, 1080, 2048, 1152, [0.0; 2], [0.0; 2], 16.6, false, false);
        assert_eq!(b.jitter_phase_count, 13.0);
        let c = t.eval(1920, 1080, 2048, 1152, [0.0; 2], [0.0; 2], 16.6, false, false);
        assert_eq!(c.jitter_phase_count, 12.0);
        let d = t.eval(1920, 1080, 2048, 1152, [0.0; 2], [0.0; 2], 16.6, false, false);
        assert_eq!(d.jitter_phase_count, 11.0);
        let e = t.eval(1920, 1080, 2048, 1152, [0.0; 2], [0.0; 2], 16.6, false, false);
        assert_eq!(e.jitter_phase_count, 10.0);
        // at the target it stops moving
        let f = t.eval(1920, 1080, 2048, 1152, [0.0; 2], [0.0; 2], 16.6, false, false);
        assert_eq!(f.jitter_phase_count, 9.0);
        // a reset sets it at once, whatever the ratio
        let g = t.eval(1920, 1080, 3840, 2160, [0.0; 2], [0.0; 2], 16.6, false, true);
        assert_eq!(g.jitter_phase_count, (8.0 * 2.0 * 2.0) as i32 as f32);
        assert_eq!(g.frame_index, 0.0);
    }

    #[test]
    fn a_delta_over_a_second_is_one_and_a_negative_one_is_zero() {
        let mut t = Track::new();
        assert_eq!(t.eval(1920, 1080, 1920, 1080, [0.0; 2], [0.0; 2], 1001.0, true, false).delta_time, 1.0);
        assert_eq!(t.eval(1920, 1080, 1920, 1080, [0.0; 2], [0.0; 2], 1000.0, false, false).delta_time, 1.0);
        assert_eq!(t.eval(1920, 1080, 1920, 1080, [0.0; 2], [0.0; 2], -1.0, false, false).delta_time, 0.0);
        assert_eq!(t.eval(1920, 1080, 1920, 1080, [0.0; 2], [0.0; 2], 0.0, false, false).delta_time, 0.0);
        assert_eq!(t.eval(1920, 1080, 1920, 1080, [0.0; 2], [0.0; 2], 33.0, false, false).delta_time, 33.0 / 1000.0);
    }

    #[test]
    fn a_new_sizes_set_reads_the_previous_frame_not_the_new_one() {
        let mut t = Track::new();
        let _a = t.eval(1920, 1080, 2560, 1440, [0.5, 0.5], [0.0; 2], 16.6, true, false);
        // the images were made for the new size, so this is first again
        let b = t.eval(1280, 720, 1920, 1080, [0.125, 0.125], [0.0; 2], 16.6, true, false);
        assert_eq!(b.previous_render_size, b.render_size);
        assert_eq!(b.previous_jitter, b.jitter);
        // and the frame after that reads it
        let c = t.eval(1280, 720, 1920, 1080, [0.0, 0.0], [0.0; 2], 16.6, false, false);
        assert_eq!(c.previous_render_size, b.render_size);
        assert_eq!(c.previous_jitter, b.jitter);
        assert_eq!(c.previous_upscale_size, b.upscale_size);
    }
}