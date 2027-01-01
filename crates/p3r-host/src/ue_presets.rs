//! What each Graphics option of the app writes (the `DM_UE_*` options of the game's profile).

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Type {
    Int,
    Float,
}

impl Type {
    /// The variable's 32 bits for a value.
    pub fn word(self, v: f32) -> u32 {
        match self {
            Type::Int => v as i32 as u32,
            Type::Float => v.to_bits(),
        }
    }

    pub fn show(self, word: u32) -> String {
        match self {
            Type::Int => (word as i32).to_string(),
            Type::Float => f32::from_bits(word).to_string(),
        }
    }
}

use Type::{Float, Int};

pub const CVARS: [(&str, Type); 24] = [
    ("r.Shadow.MaxResolution", Int),
    ("r.Shadow.MaxCSMResolution", Int),
    ("r.Shadow.CSM.MaxCascades", Int),
    ("r.Shadow.DistanceScale", Float),
    ("r.Streaming.MipBias", Float),
    ("r.MipMapLODBias", Float),
    ("r.MaxAnisotropy", Int),
    ("r.SSR.Quality", Int),
    ("r.DepthOfFieldQuality", Int),
    ("r.MotionBlurQuality", Int),
    ("r.AmbientOcclusionLevels", Int),
    ("r.SSS.Quality", Int),
    ("r.LightFunctionQuality", Int),
    ("r.EyeAdaptationQuality", Int),
    ("r.ViewDistanceScale", Float),
    ("r.StaticMeshLODDistanceScale", Float),
    ("r.DynamicRes.OperationMode", Int),
    ("r.DynamicRes.MinScreenPercentage", Float),
    ("r.DynamicRes.MaxScreenPercentage", Float),
    ("r.TemporalAA.Upsampling", Int),
    ("r.Upscale.Quality", Int),
    ("r.Shadow.MinResolution", Int),
    ("r.Shadow.FadeResolution", Int),
    ("r.TemporalAACurrentFrameWeight", Float),
];

/// Where main has the variables that a pack from before they were used does not list (`profile::MAIN_BUILD`).
pub const PLACES: [(&str, u64); 3] =
    [("r.Shadow.MinResolution", 0x857_26e0), ("r.Shadow.FadeResolution", 0x857_26c8), ("r.TemporalAACurrentFrameWeight", 0x855_84b0)];

const SHADOW_RES: usize = 0;
const CSM_RES: usize = 1;
const CASCADES: usize = 2;
const MIP_BIAS: usize = 4;
const LOD_BIAS: usize = 5;
const ANISOTROPY: usize = 6;
const SSR: usize = 7;
const DOF: usize = 8;
const MOTION_BLUR: usize = 9;
const AO: usize = 10;
const SSS: usize = 11;
const EYE: usize = 13;
const VIEW_DISTANCE: usize = 14;
const LOD_DISTANCE: usize = 15;
const DYNRES_MIN: usize = 17;
const DYNRES_MAX: usize = 18;
const TAA_UPSAMPLING: usize = 19;
const SHADOW_MIN: usize = 21;
const SHADOW_FADE: usize = 22;
const FRAME_WEIGHT: usize = 23;

/// On without a row in the app; `=0` is for tests.
pub const ALWAYS: [&str; 1] = ["DM_UE_TAA_CALM"];

/// The option and the variables it holds. A later option wins over an earlier one.
pub const PRESETS: [(&str, &[(usize, f32)]); 17] = [
    ("DM_UE_SHADOW_MED", &[(SHADOW_RES, 1024.0), (CSM_RES, 1024.0)]),
    ("DM_UE_SHADOW_LOW", &[(SHADOW_RES, 512.0), (CSM_RES, 512.0), (CASCADES, 2.0)]),
    ("DM_UE_TEX_LOW", &[(MIP_BIAS, 1.0), (ANISOTROPY, 4.0)]),
    ("DM_UE_TEX_LOWEST", &[(MIP_BIAS, 2.0), (ANISOTROPY, 1.0), (LOD_BIAS, 1.0)]),
    ("DM_UE_FX_REDUCED", &[(SSR, 0.0), (DOF, 0.0), (MOTION_BLUR, 0.0)]),
    ("DM_UE_FX_MINIMAL", &[(SSR, 0.0), (DOF, 0.0), (MOTION_BLUR, 0.0), (AO, 0.0), (SSS, 0.0), (EYE, 0.0)]),
    ("DM_UE_DIST_SHORT", &[(VIEW_DISTANCE, 0.8), (LOD_DISTANCE, 1.5)]),
    ("DM_UE_DIST_SHORTEST", &[(VIEW_DISTANCE, 0.5), (LOD_DISTANCE, 3.0)]),
    // GSR 2 and FSR 3.1 run in the place of the engine's TAA pass that upscales (the graphics layer reads
    // these two as well). They make an image of one size bigger and start over when it changes, so the
    // game's dynamic resolution (down to 65 % on a slow GPU) is held at 100 unless a size below is chosen.
    ("DM_UE_GSR2", &[(TAA_UPSAMPLING, 1.0), (DYNRES_MIN, 100.0), (DYNRES_MAX, 100.0)]),
    ("DM_UE_FSR3", &[(TAA_UPSAMPLING, 1.0), (DYNRES_MIN, 100.0), (DYNRES_MAX, 100.0)]),
    // the scene's size: Unreal's dynamic resolution, which the game runs always, held at one percentage.
    // (r.ScreenPercentage has no effect in this game.)
    ("DM_UE_RES_HIGH", &[(DYNRES_MIN, 85.0), (DYNRES_MAX, 85.0)]),
    ("DM_UE_RES_MED", &[(DYNRES_MIN, 75.0), (DYNRES_MAX, 75.0)]),
    ("DM_UE_RES_LOW", &[(DYNRES_MIN, 67.0), (DYNRES_MAX, 67.0)]),
    ("DM_UE_RES_LOWEST", &[(DYNRES_MIN, 50.0), (DYNRES_MAX, 50.0)]),
    // the engine's temporal upsampling, so its TAA pass upscales
    ("DM_UE_TAA_UP", &[(TAA_UPSAMPLING, 1.0)]),
    // a light far enough away that its shadow map would be smaller than this fades its shadows out, then draws none
    ("DM_UE_SHADOW_LEAST", &[(SHADOW_MIN, 450.0), (SHADOW_FADE, 900.0)]),
    // The game takes 0.2 of each new frame, and its camera has only 2 or 3 places inside a pixel: thin lines on floors
    // ripple, about 15 times a second, with the camera still. 0.04 is the engine's own value.
    ("DM_UE_TAA_CALM", &[(FRAME_WEIGHT, 0.04)]),
];

/// A variable the engine reads as a plain word of main's data.
pub struct Word {
    /// Any of them holds the new value.
    pub options: &'static [&'static str],
    pub name: &'static str,
    /// main's offset.
    pub at: u64,
    pub ty: Type,
    /// The game's value and the option's.
    pub own: f32,
    pub new: f32,
}

pub const WORDS: [Word; 2] = [
    // objects whose shadow covers less of the screen than this get none
    Word { options: &["DM_UE_SHADOW_FEW", "DM_UE_SHADOW_LEAST"], name: "r.Shadow.RadiusThreshold", at: 0x78d_aab0, ty: Float, own: 0.01, new: 0.06 },
    // the edge of the 3D grid that lights smoke, glass and particles
    Word { options: &["DM_UE_GLOW_LOW"], name: "r.TranslucencyLightingVolumeDim", at: 0x78d_aadc, ty: Int, own: 64.0, new: 32.0 },
];

impl Word {
    /// What to write over `current`: nothing when it is right already, or is neither value.
    pub fn next(&self, current: u32, on: bool) -> Option<u32> {
        let (own, new) = (self.ty.word(self.own), self.ty.word(self.new));
        let (from, to) = if on { (own, new) } else { (new, own) };
        (current == from).then_some(to)
    }
}

/// The value wanted per variable, and a bit per option that is on.
pub fn wanted(on: impl Fn(&str) -> bool) -> ([Option<f32>; CVARS.len()], u32) {
    let mut want = [None; CVARS.len()];
    let mut bits = 0;
    for (k, (option, sets)) in PRESETS.iter().enumerate() {
        if on(option) {
            bits |= 1 << k;
            for &(i, v) in *sets {
                want[i] = Some(v);
            }
        }
    }
    (want, bits)
}

/// What the host remembers of one variable.
#[derive(Clone, Copy, Default)]
pub struct Saved {
    /// What the game had when the host first wrote it.
    pub original: Option<u32>,
    pub applied: bool,
}

impl Saved {
    /// The word to hold copy `c` at: the option's, or with it off the original; None when there is nothing
    /// to hold.
    pub fn word_for(&mut self, target: Option<u32>, c: usize, current: u32) -> Option<u32> {
        match target {
            Some(t) => {
                // taken again each time the option comes on: the game may have changed it since
                if self.original.is_none() || (!self.applied && c == 0) {
                    self.original = Some(current);
                }
                Some(t)
            }
            None => self.original,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_of_the_profile_has_a_preset() {
        let options = [
            "SHADOW_MED", "SHADOW_LOW", "TEX_LOW", "TEX_LOWEST", "FX_REDUCED", "FX_MINIMAL", "DIST_SHORT", "DIST_SHORTEST",
            "RES_HIGH", "RES_MED", "RES_LOW", "RES_LOWEST", "TAA_UP", "GSR2",
            "SHADOW_LEAST", "TAA_CALM",
        ];
        for o in options {
            let (want, bits) = wanted(|n| n == format!("DM_UE_{o}"));
            assert_eq!(bits.count_ones(), 1, "{o}");
            assert!(want.iter().any(Option::is_some));
        }
        assert_eq!(wanted(|_| false), ([None; CVARS.len()], 0));
        assert!(ALWAYS.iter().all(|a| PRESETS.iter().any(|p| p.0 == *a)));
    }

    /// Issue 16: at 100 % the game went down to 65 % by itself, which GSR 2 and FSR 3.1 do not follow.
    #[test]
    fn the_host_s_upscalers_hold_the_scene_s_size() {
        for up in ["DM_UE_GSR2", "DM_UE_FSR3"] {
            let (want, _) = wanted(|n| n == up);
            assert_eq!((want[DYNRES_MIN], want[DYNRES_MAX], want[TAA_UPSAMPLING]), (Some(100.0), Some(100.0), Some(1.0)));
            // a chosen size wins
            let (want, _) = wanted(|n| n == up || n == "DM_UE_RES_LOW");
            assert_eq!((want[DYNRES_MIN], want[DYNRES_MAX]), (Some(67.0), Some(67.0)));
        }
        // the engine's own upscaling follows the size: left to the game
        assert_eq!(wanted(|n| n == "DM_UE_TAA_UP").0[DYNRES_MIN], None);
    }

    #[test]
    fn a_word_goes_to_the_option_s_value_and_back() {
        for w in &WORDS {
            let (own, new) = (w.ty.word(w.own), w.ty.word(w.new));
            assert_eq!((w.next(own, true), w.next(new, true)), (Some(new), None), "{}", w.name);
            assert_eq!((w.next(new, false), w.next(own, false)), (Some(own), None), "{}", w.name);
            // another build's data, or a value the game chose itself
            assert_eq!((w.next(7, true), w.next(7, false)), (None, None));
        }
        assert_eq!((WORDS[0].ty.word(0.01), WORDS[1].ty.word(64.0)), (0x3c23_d70a, 64));
    }

    #[test]
    fn indices_name_what_they_say() {
        assert_eq!(CVARS[CASCADES].0, "r.Shadow.CSM.MaxCascades");
        assert_eq!(CVARS[EYE].0, "r.EyeAdaptationQuality");
        assert_eq!(CVARS[DYNRES_MAX].0, "r.DynamicRes.MaxScreenPercentage");
        assert_eq!(CVARS[TAA_UPSAMPLING].0, "r.TemporalAA.Upsampling");
        assert_eq!([SHADOW_MIN, SHADOW_FADE, FRAME_WEIGHT].map(|i| CVARS[i].0), PLACES.map(|p| p.0));
    }

    #[test]
    fn originals_come_back() {
        let mut s = Saved::default();
        assert_eq!(s.word_for(None, 0, 7), None);
        assert_eq!(s.word_for(Some(1), 0, 2048), Some(1));
        assert_eq!(s.word_for(Some(1), 1, 2048), Some(1));
        s.applied = true;
        // the game wrote its own again: written over, the original kept
        assert_eq!(s.word_for(Some(1), 0, 4096), Some(1));
        assert_eq!(s.word_for(None, 0, 1), Some(2048));
        s.applied = false;
        assert_eq!(s.word_for(Some(1), 0, 4096), Some(1));
        assert_eq!(s.original, Some(4096));
    }
}
