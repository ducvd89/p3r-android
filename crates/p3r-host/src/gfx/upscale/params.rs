//! The numbers of the two upscalers: GSR 2's tunes and the push constants of every pass.
//!
//! A push constant block is what a shader reads, so every value and every operation is the C's: f32
//! only, in the same order, never contracted into a fused multiply-add.

/// GSR 2's tunes, one per clarity step, in the order the steps read them.
#[derive(Clone, Copy)]
pub struct Tune {
    pub name: &'static str,
    /// Motion -> current weight.
    pub motw: f32,
    /// Motion -> box shrink.
    pub boxmotw: f32,
    /// History weight scale.
    pub hscale: f32,
    /// 3-pass box tolerance.
    pub boxtol3: f32,
    /// The motion ramp's bottom and top; top <= bottom is off.
    pub mlo: f32,
    pub mhi: f32,
    /// History weight scale on the ramp; `-1` takes the plain `hscale`.
    pub hsmov: f32,
    /// Anti-flicker fade on the ramp.
    pub afmot: f32,
    /// Box shrink on the ramp.
    pub bsmov: f32,
    /// Catmull-Rom history: 1 everywhere, 2 along the ramp.
    pub hcr: f32,
    /// The cap of the still-pixel box size.
    pub sfcap: f32,
    /// Velocity rejection: strength, threshold and slope in pixels of a 640x360 grid.
    pub vrej: f32,
    pub vlo: f32,
    pub vk: f32,
    /// The motion of the output pixel's render texel (1) in place of the bilinear one (0).
    pub mvnear: f32,
}

impl Tune {
    /// The history weight scale on the motion ramp: `-1` in the table means the plain one.
    pub fn hsmov(&self) -> f32 {
        if self.hsmov < 0.0 { self.hscale } else { self.hsmov }
    }
}

pub const TUNES: [Tune; 5] = [
    Tune { name: "c0", motw: 0.05, boxmotw: 0.15, hscale: 1.25, boxtol3: 0.03, mlo: 2.0, mhi: 8.0, hsmov: -1.0, afmot: 0.0, bsmov: 0.5, hcr: 2.0, sfcap: 12.0, vrej: 0.0, vlo: 0.0, vk: 0.0, mvnear: 1.0 },
    Tune { name: "c1", motw: 0.05, boxmotw: 0.20, hscale: 1.25, boxtol3: 0.03, mlo: 2.0, mhi: 8.0, hsmov: -1.0, afmot: 0.0, bsmov: 0.75, hcr: 2.0, sfcap: 8.0, vrej: 0.25, vlo: 0.5, vk: 1.0, mvnear: 1.0 },
    Tune { name: "m2", motw: 0.05, boxmotw: 0.30, hscale: 1.25, boxtol3: 0.03, mlo: 2.0, mhi: 8.0, hsmov: -1.0, afmot: 0.0, bsmov: 1.0, hcr: 2.0, sfcap: 4.0, vrej: 0.5, vlo: 0.5, vk: 1.0, mvnear: 1.0 },
    Tune { name: "c3", motw: 0.05, boxmotw: 0.50, hscale: 1.25, boxtol3: 0.03, mlo: 2.0, mhi: 8.0, hsmov: -1.0, afmot: 0.0, bsmov: 1.0, hcr: 2.0, sfcap: 2.0, vrej: 0.9, vlo: 0.5, vk: 1.0, mvnear: 1.0 },
    Tune { name: "c4", motw: 0.05, boxmotw: 0.50, hscale: 1.25, boxtol3: 0.03, mlo: 2.0, mhi: 8.0, hsmov: -1.0, afmot: 0.0, bsmov: 1.0, hcr: 2.0, sfcap: 2.0, vrej: 1.0, vlo: 0.75, vk: 0.75, mvnear: 1.0 },
];

/// The scale factors and weights every pass shares: the motion vectors', the field of view's, the
/// history's minimum lerp contribution and the smallest history weight.
pub const SG: f32 = 1.0;
pub const KFOV: f32 = 1.0;
pub const MINLERP: f32 = 0.3;
pub const HMIN: f32 = 0.1;
/// FSR 1 reads the colour at its output UV plus the jitter over the render size.
pub const UN: f32 = 1.0;

/// The clarity step 0..4, which is the row of [`TUNES`] it picks.
pub fn clarity(v: i32) -> u8 {
    if v < 0 { 0 } else if v > 4 { 4 } else { v as u8 }
}

/// One axis of the motion vectors: a zero scale means "one texel", then the render size's reciprocal.
/// The C tests the value, so a `-0.0` is zero and becomes one.
pub fn motion_scale(mv: f32, size: i32) -> f32 {
    let m = if mv != 0.0 { mv } else { 1.0 };
    m / size as f32 * SG
}

/// The output over the input's area, cubed: the still-pixel box's scale factor before the tune caps it.
fn area_cubed(iw: i32, ih: i32, ow: i32, oh: i32) -> f32 {
    let area = ow as f32 * oh as f32 / (iw as f32 * ih as f32);
    area * area * area
}

/// The scaling copy's push constants: the rectangle of the colour view, the texels per output texel and
/// the reciprocal of the input image's size.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcCopy {
    pub base: [f32; 2],
    pub scale: [f32; 2],
    pub rcp: [f32; 2],
    pub size: [i32; 2],
    pub enc: i32,
    pub pad: [i32; 23],
}

const _: () = assert!(core::mem::size_of::<PcCopy>() == 128);

impl PcCopy {
    pub fn new(sx: i32, sy: i32, iw: i32, ih: i32, tw: u32, th: u32, ow: i32, oh: i32, enc: i32) -> PcCopy {
        PcCopy {
            base: [sx as f32, sy as f32],
            scale: [iw as f32 / ow as f32, ih as f32 / oh as f32],
            rcp: [1.0 / tw as f32, 1.0 / th as f32],
            size: [ow, oh],
            enc,
            pad: [0; 23],
        }
    }
}

/// GSR 2's convert and activate passes: the render size and its reciprocal, the motion scale, the
/// reset, the colour rectangle's origin and the tune's velocity rejection. The jitter and the matrix
/// rows are only read when the pass is fused with the game's reprojection.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcConvert {
    pub rs: [f32; 2],
    pub rr: [f32; 2],
    pub mvs: [f32; 2],
    pub kfov: f32,
    pub reset: f32,
    pub cbase: [i32; 2],
    pub vrej: f32,
    pub vlo: f32,
    pub vk: f32,
    pub pad: f32,
    pub jc: [f32; 2],
    pub rows: [f32; 16],
}

const _: () = assert!(core::mem::size_of::<PcConvert>() == 128);

impl PcConvert {
    pub fn new(iw: i32, ih: i32, sx: i32, sy: i32, mvs: [f32; 2], reset: f32, t: &Tune, fused: Option<([f32; 2], [f32; 16])>) -> PcConvert {
        let (jc, rows) = fused.unwrap_or(([0.0; 2], [0.0; 16]));
        PcConvert {
            rs: [iw as f32, ih as f32],
            rr: [1.0 / iw as f32, 1.0 / ih as f32],
            mvs,
            kfov: KFOV,
            reset,
            cbase: [sx, sy],
            vrej: t.vrej,
            vlo: t.vlo,
            vk: t.vk,
            pad: 0.0,
            jc,
            rows,
        }
    }
}

/// GSR 2's upscale pass: both sizes and their reciprocals, the jitter, the still-pixel box's scale
/// factor capped by the tune, and the tune's history weights.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcUpscale {
    pub rs: [f32; 2],
    pub os: [f32; 2],
    pub rr: [f32; 2],
    pub orr: [f32; 2],
    pub jit: [f32; 2],
    pub scale: [f32; 2],
    pub minlerp: f32,
    pub reset: f32,
    pub tm: i32,
    pub tap9: i32,
    pub hmin: f32,
    pub motw: f32,
    pub boxtol: f32,
    pub boxmotw: f32,
    pub hscale: f32,
    pub mlo: f32,
    pub mrcp: f32,
    pub hsmov: f32,
    pub afmot: f32,
    pub bsmov: f32,
    pub hcr: f32,
    pub mvnear: f32,
    pub pad: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<PcUpscale>() == 128);

impl PcUpscale {
    pub fn new(iw: i32, ih: i32, ow: i32, oh: i32, jx: f32, jy: f32, reset: f32, t: &Tune) -> PcUpscale {
        let sr = area_cubed(iw, ih, ow, oh);
        PcUpscale {
            rs: [iw as f32, ih as f32],
            os: [ow as f32, oh as f32],
            rr: [1.0 / iw as f32, 1.0 / ih as f32],
            orr: [1.0 / ow as f32, 1.0 / oh as f32],
            jit: [jx, jy],
            scale: [ow as f32 / iw as f32, if sr < t.sfcap { sr } else { t.sfcap }],
            minlerp: MINLERP,
            reset,
            tm: 1,
            tap9: 1,
            hmin: HMIN,
            motw: t.motw,
            boxtol: t.boxtol3,
            boxmotw: t.boxmotw,
            hscale: t.hscale,
            mlo: t.mlo,
            // the ramp's slope, 0 while the ramp is off
            mrcp: if t.mhi > t.mlo { 1.0 / (t.mhi - t.mlo) } else { 0.0 },
            hsmov: t.hsmov(),
            afmot: t.afmot,
            bsmov: t.bsmov,
            hcr: t.hcr,
            mvnear: t.mvnear,
            pad: [0.0; 4],
        }
    }
}

/// FSR 1's prep pass: the render size, the colour rectangle's origin and the tonemap on.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcPrep {
    pub size: [i32; 2],
    pub base: [i32; 2],
    pub tm: i32,
    pub pad: [i32; 27],
}

const _: () = assert!(core::mem::size_of::<PcPrep>() == 128);

impl PcPrep {
    pub fn new(iw: i32, ih: i32, sx: i32, sy: i32) -> PcPrep {
        PcPrep { size: [iw, ih], base: [sx, sy], tm: 1, pad: [0; 27] }
    }
}

/// FSR 1's EASU: the sampling coefficients as bits, then the output size. Output pixel `o` reads
/// `(o + 0.5) * scale - 0.5 + jitter`, so the jitter moves the whole filter.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcEasu {
    pub con: [u32; 16],
    pub size: [u32; 2],
    pub pad: [u32; 14],
}

const _: () = assert!(core::mem::size_of::<PcEasu>() == 128);

impl PcEasu {
    pub fn new(iw: i32, ih: i32, ow: i32, oh: i32, jx: f32, jy: f32) -> PcEasu {
        let sxr = iw as f32 / ow as f32;
        let syr = ih as f32 / oh as f32;
        let rw = 1.0 / iw as f32;
        let rh = 1.0 / ih as f32;
        let mut con = [0u32; 16];
        con[0] = sxr.to_bits();
        con[1] = syr.to_bits();
        con[2] = (0.5 * sxr - 0.5 + jx * UN).to_bits();
        con[3] = (0.5 * syr - 0.5 + jy * UN).to_bits();
        con[4] = rw.to_bits();
        con[5] = rh.to_bits();
        con[6] = rw.to_bits();
        con[7] = (-rh).to_bits();
        con[8] = (-rw).to_bits();
        con[9] = (2.0 * rh).to_bits();
        con[10] = rw.to_bits();
        con[11] = (2.0 * rh).to_bits();
        con[12] = 0;
        con[13] = (4.0 * rh).to_bits();
        PcEasu { con, size: [ow as u32, oh as u32], pad: [0; 14] }
    }
}

/// RCAS: the strength as bits, the output size, the tonemap undone and the sRGB encoding.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcRcas {
    pub con0: [u32; 4],
    pub size: [i32; 2],
    pub itm: i32,
    pub enc: i32,
    pub pad: [i32; 24],
}

const _: () = assert!(core::mem::size_of::<PcRcas>() == 128);

impl PcRcas {
    pub fn new(sharp: f32, ow: i32, oh: i32, enc: i32) -> PcRcas {
        PcRcas { con0: [sharp.to_bits(), 0, 0, 0], size: [ow, oh], itm: 1, enc, pad: [0; 24] }
    }
}

/// The 20 floats that say whether the passes have to be logged again: the shared constants, the tune's
/// row and the fields the log line prints.
pub fn signature(t: &Tune, row: usize, cl: u8, sharp: f32, jsx: f32, jsy: f32) -> [f32; 20] {
    [
        SG, jsx, jsy, KFOV, MINLERP, HMIN, row as f32, sharp, 0.0, cl as f32, t.sfcap, t.vrej, t.vlo,
        t.vk, t.mvnear, t.boxmotw, t.bsmov, 0.0, 0.0, 0.0,
    ]
}

/// Two signatures are the same when every float has the same bits: the C compares them with memcmp, so
/// `-0.0` and `0.0` differ and so do two NaNs of different payloads.
pub fn same_bits(a: &[f32; 20], b: &[f32; 20]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// Whether the `n`th evaluation logs its line: the first, the powers of two up to 4096, then every
/// 18000th.
pub fn say_now(n: u64) -> bool {
    n == 1 || (n & n.wrapping_sub(1) == 0 && n <= 4096) || n % 18000 == 0
}

/// RCAS's strength: the switch's value as f32, limited to 0..100, then a fraction.
pub fn sharpness(v: f64) -> f32 {
    let s = v as f32;
    let s = if s < 0.0 { 0.0 } else if s > 100.0 { 100.0 } else { s };
    s / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn the_tunes_are_the_clarity_steps_in_order() {
        let names: [&str; 5] = ["c0", "c1", "m2", "c3", "c4"];
        for (t, n) in TUNES.iter().zip(names) {
            assert_eq!(t.name, n);
        }
        assert_eq!(clarity(2), 2);
        assert_eq!(TUNES[clarity(2) as usize].name, "m2");
        assert_eq!(clarity(-1), 0);
        assert_eq!(clarity(0), 0);
        assert_eq!(clarity(4), 4);
        assert_eq!(clarity(9), 4);
        assert_eq!(TUNES[clarity(9) as usize].name, "c4");
        assert_eq!(motion_scale(-0.0, 100), 0.01); // the C tests the value: -0.0 is zero
    }

    #[test]
    fn a_tune_without_its_own_ramp_scale_uses_the_plain_one() {
        for t in &TUNES {
            assert_eq!(t.hsmov(), t.hscale);
        }
        assert_eq!(TUNES[2].hscale, 1.25);
        assert_eq!(TUNES[2].sfcap, 4.0);
        assert_eq!(TUNES[0].mlo, 2.0);
        assert_eq!(TUNES[0].mhi, 8.0);
        assert_eq!(TUNES[4].vrej, 1.0);
        assert_eq!(TUNES[4].vlo, 0.75);
        assert_eq!(TUNES[4].vk, 0.75);
    }

    #[test]
    fn the_copy_pass_lays_out_as_the_c() {
        assert_eq!(size_of::<PcCopy>(), 128);
        assert_eq!(offset_of!(PcCopy, base), 0);
        assert_eq!(offset_of!(PcCopy, scale), 8);
        assert_eq!(offset_of!(PcCopy, rcp), 16);
        assert_eq!(offset_of!(PcCopy, size), 24);
        assert_eq!(offset_of!(PcCopy, enc), 32);
        assert_eq!(offset_of!(PcCopy, pad), 36);
        let pc = PcCopy::new(10, 20, 100, 50, 200, 100, 50, 25, 1);
        assert_eq!(pc.base, [10.0, 20.0]);
        assert_eq!(pc.scale, [2.0, 2.0]);
        assert_eq!(pc.rcp, [1.0 / 200.0, 1.0 / 100.0]);
        assert_eq!(pc.size, [50, 25]);
        assert_eq!(pc.enc, 1);
        assert_eq!(pc.pad, [0; 23]);
    }

    #[test]
    fn the_convert_pass_carries_the_jitter_only_when_it_is_fused() {
        assert_eq!(size_of::<PcConvert>(), 128);
        assert_eq!(offset_of!(PcConvert, rs), 0);
        assert_eq!(offset_of!(PcConvert, rr), 8);
        assert_eq!(offset_of!(PcConvert, mvs), 16);
        assert_eq!(offset_of!(PcConvert, kfov), 24);
        assert_eq!(offset_of!(PcConvert, reset), 28);
        assert_eq!(offset_of!(PcConvert, cbase), 32);
        assert_eq!(offset_of!(PcConvert, vrej), 40);
        assert_eq!(offset_of!(PcConvert, vk), 48);
        assert_eq!(offset_of!(PcConvert, pad), 52);
        assert_eq!(offset_of!(PcConvert, jc), 56);
        assert_eq!(offset_of!(PcConvert, rows), 64);
        let t = &TUNES[2];
        let mvs = [motion_scale(0.0, 100), motion_scale(2.0, 50)];
        assert_eq!(mvs, [0.01, 0.04]);
        let pc = PcConvert::new(100, 50, 3, 4, mvs, 1.0, t, None);
        assert_eq!(pc.rs, [100.0, 50.0]);
        assert_eq!(pc.rr, [0.01, 0.02]);
        assert_eq!(pc.mvs, mvs);
        assert_eq!(pc.kfov, 1.0);
        assert_eq!(pc.reset, 1.0);
        assert_eq!(pc.cbase, [3, 4]);
        assert_eq!((pc.vrej, pc.vlo, pc.vk), (0.5, 0.5, 1.0));
        assert_eq!(pc.pad, 0.0);
        assert_eq!(pc.jc, [0.0, 0.0]);
        assert_eq!(pc.rows, [0.0; 16]);
        let fused = PcConvert::new(100, 50, 0, 0, mvs, 0.0, t, Some(([0.125, -0.25], [7.0; 16])));
        assert_eq!(fused.jc, [0.125, -0.25]);
        assert_eq!(fused.rows, [7.0; 16]);
    }

    #[test]
    fn the_upscale_pass_caps_the_still_pixel_box_and_sets_the_ramp_slope() {
        assert_eq!(size_of::<PcUpscale>(), 128);
        assert_eq!(offset_of!(PcUpscale, rs), 0);
        assert_eq!(offset_of!(PcUpscale, os), 8);
        assert_eq!(offset_of!(PcUpscale, rr), 16);
        assert_eq!(offset_of!(PcUpscale, orr), 24);
        assert_eq!(offset_of!(PcUpscale, jit), 32);
        assert_eq!(offset_of!(PcUpscale, scale), 40);
        assert_eq!(offset_of!(PcUpscale, minlerp), 48);
        assert_eq!(offset_of!(PcUpscale, reset), 52);
        assert_eq!(offset_of!(PcUpscale, tm), 56);
        assert_eq!(offset_of!(PcUpscale, tap9), 60);
        assert_eq!(offset_of!(PcUpscale, hmin), 64);
        assert_eq!(offset_of!(PcUpscale, motw), 68);
        assert_eq!(offset_of!(PcUpscale, mvnear), 108);
        assert_eq!(offset_of!(PcUpscale, pad), 112);
        // 2x in both axes: the area is 4, its cube 64, over m2's cap of 4
        let pc = PcUpscale::new(100, 50, 200, 100, 0.5, -0.5, 0.0, &TUNES[2]);
        assert_eq!(pc.rs, [100.0, 50.0]);
        assert_eq!(pc.os, [200.0, 100.0]);
        assert_eq!(pc.rr, [0.01, 0.02]);
        assert_eq!(pc.orr, [0.005, 0.01]);
        assert_eq!(pc.jit, [0.5, -0.5]);
        assert_eq!(pc.scale, [2.0, 4.0]);
        assert_eq!(pc.minlerp, 0.3);
        assert_eq!((pc.tm, pc.tap9), (1, 1));
        assert_eq!(pc.hmin, 0.1);
        assert_eq!((pc.motw, pc.boxtol, pc.boxmotw), (0.05, 0.03, 0.30));
        assert_eq!(pc.mrcp, 1.0 / 6.0);
        assert_eq!(pc.hsmov, 1.25);
        assert_eq!((pc.afmot, pc.bsmov, pc.hcr, pc.mvnear), (0.0, 1.0, 2.0, 1.0));
        assert_eq!(pc.pad, [0.0; 4]);
        // a 1:1 pass has an area of 1, under every tune's cap
        let one = PcUpscale::new(100, 50, 100, 50, 0.0, 0.0, 1.0, &TUNES[0]);
        assert_eq!(one.scale, [1.0, 1.0]);
        assert_eq!(one.reset, 1.0);
    }

    #[test]
    fn the_prep_pass_tonemaps() {
        assert_eq!(size_of::<PcPrep>(), 128);
        assert_eq!(offset_of!(PcPrep, size), 0);
        assert_eq!(offset_of!(PcPrep, base), 8);
        assert_eq!(offset_of!(PcPrep, tm), 16);
        assert_eq!(offset_of!(PcPrep, pad), 20);
        let pc = PcPrep::new(100, 50, 3, 4);
        assert_eq!(pc.size, [100, 50]);
        assert_eq!(pc.base, [3, 4]);
        assert_eq!(pc.tm, 1);
        assert_eq!(pc.pad, [0; 27]);
    }

    #[test]
    fn the_easu_coefficients_carry_the_jitter() {
        assert_eq!(size_of::<PcEasu>(), 128);
        assert_eq!(offset_of!(PcEasu, con), 0);
        assert_eq!(offset_of!(PcEasu, size), 64);
        assert_eq!(offset_of!(PcEasu, pad), 72);
        let pc = PcEasu::new(100, 50, 200, 100, 0.5, -0.5);
        let f = |i: usize| f32::from_bits(pc.con[i]);
        assert_eq!(f(0), 0.5); // the input texels per output texel
        assert_eq!(f(1), 0.5);
        assert_eq!(f(2), 0.25); // 0.5 * 0.5 - 0.5 + 0.5
        assert_eq!(f(3), -0.75); // 0.5 * 0.5 - 0.5 - 0.5
        assert_eq!(f(4), 0.01);
        assert_eq!(f(5), 0.02);
        assert_eq!(f(6), 0.01);
        assert_eq!(f(7), -0.02);
        assert_eq!(f(8), -0.01);
        assert_eq!(f(9), 0.04);
        assert_eq!(f(10), 0.01);
        assert_eq!(f(11), 0.04);
        assert_eq!(f(12), 0.0);
        assert_eq!(f(13), 0.08);
        assert_eq!(pc.con[14], 0);
        assert_eq!(pc.con[15], 0);
        assert_eq!(pc.size, [200, 100]);
        assert_eq!(pc.pad, [0; 14]);
        // no jitter: the filter sits on the pixel centres
        let still = PcEasu::new(100, 50, 200, 100, 0.0, 0.0);
        assert_eq!(f32::from_bits(still.con[2]), -0.25);
        assert_eq!(f32::from_bits(still.con[3]), -0.25);
    }

    #[test]
    fn rcas_takes_the_strength_as_bits() {
        assert_eq!(size_of::<PcRcas>(), 128);
        assert_eq!(offset_of!(PcRcas, con0), 0);
        assert_eq!(offset_of!(PcRcas, size), 16);
        assert_eq!(offset_of!(PcRcas, itm), 24);
        assert_eq!(offset_of!(PcRcas, enc), 28);
        assert_eq!(offset_of!(PcRcas, pad), 32);
        let pc = PcRcas::new(sharpness(15.0), 200, 100, 1);
        assert_eq!(pc.con0[0], 0.15f32.to_bits());
        assert_eq!(pc.con0[1..], [0, 0, 0]);
        assert_eq!(pc.size, [200, 100]);
        assert_eq!(pc.itm, 1);
        assert_eq!(pc.enc, 1);
        assert_eq!(pc.pad, [0; 24]);
    }

    #[test]
    fn the_signature_holds_the_constants_then_the_tune() {
        let t = &TUNES[2];
        let s = signature(t, 2, 2, 0.15, 1.0, -1.0);
        assert_eq!(s[0], SG);
        assert_eq!((s[1], s[2]), (1.0, -1.0));
        assert_eq!((s[3], s[4], s[5]), (KFOV, MINLERP, HMIN));
        assert_eq!((s[6], s[7], s[8], s[9]), (2.0, 0.15, 0.0, 2.0));
        assert_eq!(&s[10..17], &[4.0, 0.5, 0.5, 1.0, 1.0, 0.30, 1.0]);
        assert_eq!(&s[17..], &[0.0, 0.0, 0.0]);
        assert!(same_bits(&s, &signature(t, 2, 2, 0.15, 1.0, -1.0)));
        // memcmp compares bits: a sign or a NaN payload is a change
        let mut other = s;
        other[0] = -0.0;
        assert!(!same_bits(&s, &other));
        let mut nan = s;
        nan[7] = f32::NAN;
        assert!(same_bits(&nan, &nan));
        assert!(!same_bits(&nan, &s));
        let mut nan2 = s;
        nan2[7] = f32::from_bits(0x7fc0_0001);
        assert!(!same_bits(&nan, &nan2));
    }

    #[test]
    fn the_log_line_comes_at_the_first_power_of_two_and_every_18000th() {
        assert!(say_now(1));
        assert!(say_now(2));
        assert!(say_now(4096));
        assert!(!say_now(3));
        assert!(!say_now(4097));
        assert!(!say_now(8192));
        assert!(say_now(18000));
        assert!(say_now(36000));
        assert!(!say_now(18001));
    }

    #[test]
    fn the_strength_is_limited_before_it_is_divided() {
        assert_eq!(sharpness(15.0), 0.15);
        assert_eq!(sharpness(-5.0), 0.0);
        assert_eq!(sharpness(250.0), 1.0);
        assert_eq!(sharpness(0.0), 0.0);
        assert_eq!(sharpness(100.0), 1.0);
        // the switch is read as f32 first, so a value f64 cannot hold exactly lands where f32 puts it
        assert_eq!(sharpness(15.0f64), 15.0f32 / 100.0);
    }
}