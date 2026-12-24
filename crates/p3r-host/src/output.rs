//! The size the game draws at, chosen by the app (`DM_UE_OUTPUT=<w>x<h>`): Unreal's own window options, and the camera's shape.
//!
//! The game locks its cameras to 16:9 and draws bars around them. For another shape the lock is taken out of the one function every
//! view goes through (`FMinimalViewInfo::CalculateProjectionMatrixGivenView`), and the side of the view that 16:9 shows whole is kept:
//! the width on a narrower screen, the height on a wider one. Nothing the console shows is cut off either way.

use crate::env;

pub fn parse(text: &str) -> Option<(i32, i32)> {
    let (w, h) = text.split_once('x')?;
    let size = (w.parse().ok()?, h.parse().ok()?);
    ((320..=4096).contains(&size.0) && (240..=4096).contains(&size.1)).then_some(size)
}

pub fn wanted() -> Option<(i32, i32)> {
    env::non_empty("DM_UE_OUTPUT").and_then(|t| parse(&t))
}

pub fn arguments((w, h): (i32, i32)) -> [String; 2] {
    [format!("-ResX={w}"), format!("-ResY={h}")]
}

/// One instruction of main: where, what the game has there, what goes in.
#[derive(Debug, PartialEq, Eq)]
pub struct Word {
    pub at: usize,
    pub was: u32,
    pub now: u32,
}

/// `tbnz w8, #0, constrained`: bConstrainAspectRatio.
const LOCK: Word = Word { at: 0x34c_e7a0, was: 0x3700_0228, now: 0xd503_201f };
/// `and x11, x1, #0xff`: the player's EAspectRatioAxisConstraint, 0 keeps the height, 1 the width.
const AXIS: (usize, u32) = (0x34c_e7b4, 0x9240_1c2b);

/// What to change in main for a picture of this size; nothing for 16:9 (within a pixel or two of rounding).
pub fn words((w, h): (i32, i32)) -> Vec<Word> {
    let wide = w * 9 - h * 16;
    if wide.abs() <= 32 {
        return Vec::new();
    }
    // mov x11, #0 / #1
    vec![LOCK, Word { at: AXIS.0, was: AXIS.1, now: 0xd280_000b | u32::from(wide < 0) << 5 }]
}

/// All or nothing: false when the code is not the known one.
pub fn apply(text: &mut [u32], words: &[Word]) -> bool {
    if words.iter().any(|w| text.get(w.at / 4) != Some(&w.was)) {
        return false;
    }
    for w in words {
        text[w.at / 4] = w.now;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse("1240x1080"), Some((1240, 1080)));
        for bad in ["", "1240", "x", "0x0", "1240x", "99999x1080", "-1240x1080"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(arguments((1240, 1080)), ["-ResX=1240", "-ResY=1080"]);
    }

    #[test]
    fn only_another_shape_changes_the_camera() {
        for s in [(1920, 1080), (1280, 720), (854, 480), (1240, 698)] {
            assert_eq!(words(s), [], "{s:?}");
        }
        let axis = |s| words(s)[1].now;
        assert_eq!(axis((1240, 1080)), 0xd280_002b, "narrower: the width stays");
        assert_eq!(axis((2400, 1080)), 0xd280_000b, "wider: the height stays");
        assert_eq!(words((1240, 1080))[0], LOCK);
    }

    #[test]
    fn unknown_code_is_left_alone() {
        let known = words((1240, 1080));
        let mut text = vec![0u32; AXIS.0 / 4 + 1];
        text[LOCK.at / 4] = LOCK.was;
        assert!(!apply(&mut text, &known));
        assert_eq!(text[LOCK.at / 4], LOCK.was);
        assert!(!apply(&mut [0; 4], &known));
        text[AXIS.0 / 4] = AXIS.1;
        assert!(apply(&mut text, &known));
        assert_eq!((text[LOCK.at / 4], text[AXIS.0 / 4]), (0xd503_201f, 0xd280_002b));
    }
}
