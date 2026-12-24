//! Where the game's picture lands on the display, and how a turn puts it there: `vka_present_fit.h`
//! and the two turns of `vka_present.c` (`letterbox_turn`, the switch of `rot_copy`), without Vulkan.
//!
//! The picture is the window texture's crop; the display is the swapchain image turned back by the
//! preTransform. Fit keeps the crop's aspect at the largest size that fits, stretch fills the display,
//! `DM_VK_PICTURE_SIZE` then shrinks the rectangle about its own aspect and `set_picture_place`
//! puts it in the free space.

use crate::gfx::vk::{
    VkExtent2D, VkSurfaceTransformFlagBitsKHR, VkViewport, VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR, VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR,
    VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR,
};

/// `vka_fit_size`: the in-game panel's Picture size, % of the fitted (or stretched) size, 50..100.
pub fn fit_size(pct: i32) -> i32 {
    if pct <= 0 || pct > 100 {
        100
    } else if pct < 50 {
        50
    } else {
        pct
    }
}

/// `vka_fit_rect`: the letterboxed picture of a `ew` x `eh` display as `[x, y, w, h]`.
pub fn fit_rect(ew: i32, eh: i32, cw: i32, ch: i32, stretch: bool, size_pct: i32, place_x: i32, place_y: i32) -> [i32; 4] {
    let cw = if cw <= 0 { 1 } else { cw };
    let ch = if ch <= 0 { 1 } else { ch };
    let pct = fit_size(size_pct);
    let (mut dw, mut dh) = if stretch {
        (ew, eh)
    } else {
        let s = if (ew as f64) / (cw as f64) < (eh as f64) / (ch as f64) {
            (ew as f64) / (cw as f64)
        } else {
            (eh as f64) / (ch as f64)
        };
        let dw = (cw as f64 * s + 0.5) as i32;
        let dh = (ch as f64 * s + 0.5) as i32;
        (dw.min(ew), dh.min(eh))
    };
    if pct < 100 {
        dw = (dw as i64 * pct as i64 / 100) as i32;
        dh = (dh as i64 * pct as i64 / 100) as i32;
    }
    if dw < 1 {
        dw = 1;
    }
    if dh < 1 {
        dh = 1;
    }
    [
        ((ew - dw) as i64 * place_x as i64 / 10000) as i32,
        ((eh - dh) as i64 * place_y as i64 / 10000) as i32,
        dw,
        dh,
    ]
}

/// One `%d` of a `sscanf`: leading blanks, a sign, digits; `None` when there is no digit.
fn scan_int(b: &[u8], mut i: usize) -> Option<(i32, usize)> {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let neg = b.get(i) == Some(&b'-');
    if neg || b.get(i) == Some(&b'+') {
        i += 1;
    }
    let first = i;
    let mut v = 0i64;
    while i < b.len() && b[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add(i64::from(b[i] - b'0'));
        i += 1;
    }
    if i == first {
        return None;
    }
    Some(((if neg { -v } else { v }).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32, i))
}

/// `sscanf(text, "%d:%d", &a, &b)`: two numbers around a literal ':', text after the second ignored.
fn scan_w_h(text: &str) -> Option<(i32, i32)> {
    let b = text.as_bytes();
    let (w, i) = scan_int(b, 0)?;
    if b.get(i) != Some(&b':') {
        return None;
    }
    let (h, _) = scan_int(b, i + 1)?;
    Some((w, h))
}

/// `DM_VK_PICTURE_ASPECT` ("w:h", the launcher's Aspect ratio) as the picture's width for its height:
/// the crop's own width when it is not set or not two positive numbers. Read with getenv at every
/// present, not through `VKA_ENV`.
pub fn aspect_width(text: Option<&str>, cw: i32, ch: i32) -> i32 {
    let Some((aw, ah)) = text.and_then(scan_w_h) else { return cw };
    if aw <= 0 || ah <= 0 {
        return cw;
    }
    (ch as i64 * aw as i64 / ah as i64) as i32
}

/// `stretch_wanted`: Game settings › Display: Stretch to screen.
pub fn stretch_wanted() -> bool {
    crate::vka_env!("DM_VK_STRETCH", 0) != 0
}

/// `picture_size`: the in-game panel's Picture size, % of the fitted (or stretched) size.
pub fn picture_size() -> i32 {
    fit_size(crate::vka_env!("DM_VK_PICTURE_SIZE", 100))
}

/// `rot_rotates`: a turn the swapchain can take as its preTransform.
pub fn rotates(t: VkSurfaceTransformFlagBitsKHR) -> bool {
    t == VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR
}

/// `rot_quarter`: a turn that swaps the display's width and height.
pub fn quarter(t: VkSurfaceTransformFlagBitsKHR) -> bool {
    t == VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR
}

/// The swapchain image's size as the user sees it: turned back by a quarter turn's preTransform.
pub fn display(pre: VkSurfaceTransformFlagBitsKHR, ext: VkExtent2D) -> (i32, i32) {
    if quarter(pre) {
        (ext.height as i32, ext.width as i32)
    } else {
        (ext.width as i32, ext.height as i32)
    }
}

/// `letterbox_turn`: the viewport of the letterbox `[dx, dx + dw) x [dy, dy + dh)` of a `ext` image
/// turned by `pre`, and `m`, the swapchain pixel q back to the letterbox's
/// (`q.x * m[0..2] + q.y * m[2..4] + m[4..6]`). One function for the present's own passes and for
/// `fsr_copy`'s RCAS pass, which turns the same way.
pub fn letterbox_turn(pre: VkSurfaceTransformFlagBitsKHR, ext: VkExtent2D, dx: i32, dy: i32, dw: i32, dh: i32) -> (VkViewport, [i32; 6]) {
    let w = ext.width as i32;
    let h = ext.height as i32;
    match pre {
        VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR => (
            VkViewport { x: (w - dy - dh) as f32, y: dx as f32, width: dh as f32, height: dw as f32, minDepth: 0.0, maxDepth: 1.0 },
            [0, -1, 1, 0, -dx, w - 1 - dy],
        ),
        VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR => (
            VkViewport { x: dy as f32, y: (h - dx - dw) as f32, width: dh as f32, height: dw as f32, minDepth: 0.0, maxDepth: 1.0 },
            [0, 1, -1, 0, h - 1 - dx, -dy],
        ),
        VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR => (
            VkViewport { x: (w - dx - dw) as f32, y: (h - dy - dh) as f32, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 },
            [-1, 0, 0, -1, w - 1 - dx, h - 1 - dy],
        ),
        _ => (
            VkViewport { x: dx as f32, y: dy as f32, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 },
            [1, 0, 0, 1, -dx, -dy],
        ),
    }
}

/// `rot_copy`'s switch and texture arithmetic: the viewport of the letterbox on the image, and the
/// six push constants that map the viewport's own (0..1) position to texture coordinates, in the C's
/// order of operations. `tw`/`th` are the window texture's size, `cx, cy, cw, ch` its crop,
/// `origin_ll` the window's lower-left origin (the texture is stored bottom-up).
pub fn rot_uniforms(
    pre: VkSurfaceTransformFlagBitsKHR,
    ext: VkExtent2D,
    tw: i32,
    th: i32,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    origin_ll: bool,
) -> (VkViewport, [f32; 6]) {
    let w = ext.width as f32;
    let h = ext.height as f32;
    let (v, a, b, c, d, e, f) = match pre {
        VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR => (
            VkViewport { x: w - (dy + dh) as f32, y: dx as f32, width: dh as f32, height: dw as f32, minDepth: 0.0, maxDepth: 1.0 },
            0.0,
            1.0,
            -1.0,
            0.0,
            0.0,
            1.0,
        ),
        VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR => (
            VkViewport { x: dy as f32, y: h - (dx + dw) as f32, width: dh as f32, height: dw as f32, minDepth: 0.0, maxDepth: 1.0 },
            0.0,
            -1.0,
            1.0,
            0.0,
            1.0,
            0.0,
        ),
        VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR => (
            VkViewport { x: w - (dx + dw) as f32, y: h - (dy + dh) as f32, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 },
            -1.0,
            0.0,
            0.0,
            -1.0,
            1.0,
            1.0,
        ),
        _ => (
            VkViewport { x: dx as f32, y: dy as f32, width: dw as f32, height: dh as f32, minDepth: 0.0, maxDepth: 1.0 },
            1.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
        ),
    };
    // texture (u, v) = (cx + ul cw, cy + vl ch) / size, vl turned over for a lower-left origin
    let twf = tw as f32;
    let thf = th as f32;
    let su = cw as f32 / twf;
    let mut sv = ch as f32 / thf;
    let ou = cx as f32 / twf;
    let mut ov = cy as f32 / thf;
    if origin_ll {
        sv = -sv;
        ov = (cy + ch) as f32 / thf;
    }
    (v, [su * a, su * b, sv * c, sv * d, ou + su * e, ov + sv * f])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vk::VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;

    fn ext(w: u32, h: u32) -> VkExtent2D {
        VkExtent2D { width: w, height: h }
    }

    const ID: VkSurfaceTransformFlagBitsKHR = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;

    #[test]
    fn fit_size_clamps() {
        assert_eq!(fit_size(100), 100);
        assert_eq!(fit_size(75), 75);
        assert_eq!(fit_size(50), 50);
        assert_eq!(fit_size(49), 50, "below 50 is 50");
        assert_eq!(fit_size(1), 50);
        assert_eq!(fit_size(0), 100, "0 or less is the default");
        assert_eq!(fit_size(-3), 100);
        assert_eq!(fit_size(101), 100);
    }

    #[test]
    fn fit_rect_keeps_the_aspect() {
        // 16:9 on 16:9: the whole display, no bars.
        assert_eq!(fit_rect(1920, 1080, 1920, 1080, false, 100, 5000, 5000), [0, 0, 1920, 1080]);
        // 16:9 on 4:3: the width fills it, bars above and below (768 - 576) / 2 = 96.
        assert_eq!(fit_rect(1024, 768, 1920, 1080, false, 100, 5000, 5000), [0, 96, 1024, 576]);
        // 16:9 on 21:9: the height fills it, side bars (2560 - 1920) / 2 = 320.
        assert_eq!(fit_rect(2560, 1080, 1920, 1080, false, 100, 5000, 5000), [320, 0, 1920, 1080]);
        // a 4:3 picture on 16:9: the height fills it, side bars (1920 - 1440) / 2 = 240.
        assert_eq!(fit_rect(1920, 1080, 1024, 768, false, 100, 5000, 5000), [240, 0, 1440, 1080]);
        // a smaller crop is enlarged to fit, not left as it is.
        assert_eq!(fit_rect(1920, 1080, 640, 360, false, 100, 5000, 5000), [0, 0, 1920, 1080]);
        // a half pixel rounds up: 1080 * 1000/1920 is exactly 562.5
        assert_eq!(fit_rect(1000, 1000, 1920, 1080, false, 100, 5000, 5000), [0, 218, 1000, 563]);
    }

    #[test]
    fn fit_rect_stretch_and_size() {
        // stretch fills the display whatever the crop's shape.
        assert_eq!(fit_rect(1024, 768, 1920, 1080, true, 100, 5000, 5000), [0, 0, 1024, 768]);
        // 50 % of a fitted 1920x1080 on 16:9, centred.
        assert_eq!(fit_rect(1920, 1080, 1920, 1080, false, 50, 5000, 5000), [480, 270, 960, 540]);
        // the place is in 1/10000 of the free space: the whole way to one corner.
        assert_eq!(fit_rect(1920, 1080, 1024, 768, false, 100, 0, 0), [0, 0, 1440, 1080]);
        assert_eq!(fit_rect(1920, 1080, 1024, 768, false, 100, 10000, 10000), [480, 0, 1440, 1080]);
    }

    #[test]
    fn fit_rect_edges() {
        // a crop of no size is taken as one pixel, and then scaled up to the display.
        assert_eq!(fit_rect(1920, 1080, 0, 0, false, 100, 5000, 5000), [420, 0, 1080, 1080]);
        assert_eq!(fit_rect(1920, 1080, -4, 0, true, 100, 5000, 5000), [0, 0, 1920, 1080]);
        // a size below 50 is 50, and 50 % of one pixel is none: raised back to one.
        assert_eq!(fit_rect(1, 1, 1, 1, true, 1, 5000, 5000), [0, 0, 1, 1]);
    }

    #[test]
    fn aspect_width_reads_w_h() {
        assert_eq!(aspect_width(Some("4:3"), 1920, 1080), 1440);
        assert_eq!(aspect_width(Some(" 4:3x"), 1920, 1080), 1440, "leading blanks and trailing text");
        assert_eq!(aspect_width(Some("4:"), 1920, 1080), 1920, "no second number");
        assert_eq!(aspect_width(Some("0:3"), 1920, 1080), 1920, "not positive");
        assert_eq!(aspect_width(Some("-4:3"), 1920, 1080), 1920, "not positive");
        assert_eq!(aspect_width(Some("4 :3"), 1920, 1080), 1920, "the ':' must follow the first number");
        assert_eq!(aspect_width(Some("4: 3"), 1920, 1080), 1440, "blanks before the second number");
        assert_eq!(aspect_width(None, 1920, 1080), 1920, "not set");
        assert_eq!(aspect_width(Some(""), 1920, 1080), 1920);
        assert_eq!(aspect_width(Some("16:9"), 1920, 1080), 1920);
    }

    #[test]
    fn turns() {
        assert!(rotates(2) && rotates(4) && rotates(8));
        assert!(!rotates(1) && !rotates(0));
        assert!(quarter(2) && quarter(8));
        assert!(!quarter(4) && !quarter(1));
        assert_eq!(display(1, ext(1920, 1080)), (1920, 1080));
        assert_eq!(display(2, ext(1080, 1920)), (1920, 1080), "a quarter turn swaps them back");
        assert_eq!(display(4, ext(1920, 1080)), (1920, 1080), "half a turn does not");
    }

    #[test]
    fn letterbox_turn_per_turn() {
        let e = ext(1920, 1080);
        let (v, m) = letterbox_turn(ID, e, 100, 50, 800, 600);
        assert_eq!((v.x, v.y, v.width, v.height, v.minDepth, v.maxDepth), (100.0, 50.0, 800.0, 600.0, 0.0, 1.0));
        assert_eq!(m, [1, 0, 0, 1, -100, -50]);
        let (v, m) = letterbox_turn(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR, e, 100, 50, 800, 600);
        assert_eq!((v.x, v.y, v.width, v.height), (1920.0 - 650.0, 100.0, 600.0, 800.0));
        assert_eq!(m, [0, -1, 1, 0, -100, 1920 - 1 - 50]);
        let (v, m) = letterbox_turn(VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR, e, 100, 50, 800, 600);
        assert_eq!((v.x, v.y, v.width, v.height), (50.0, 1080.0 - 900.0, 600.0, 800.0));
        assert_eq!(m, [0, 1, -1, 0, 1080 - 1 - 100, -50]);
        let (v, m) = letterbox_turn(VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR, e, 100, 50, 800, 600);
        assert_eq!((v.x, v.y, v.width, v.height), (1920.0 - 900.0, 1080.0 - 650.0, 800.0, 600.0));
        assert_eq!(m, [-1, 0, 0, -1, 1920 - 1 - 100, 1080 - 1 - 50]);
    }

    #[test]
    fn rot_uniforms_per_turn() {
        let e = ext(1920, 1080);
        // identity: the crop maps straight onto the viewport.
        let (v, pc) = rot_uniforms(ID, e, 1920, 1080, 0, 0, 960, 540, 100, 50, 800, 600, false);
        assert_eq!((v.x, v.y, v.width, v.height), (100.0, 50.0, 800.0, 600.0));
        assert_eq!(pc, [0.5, 0.0, 0.0, 0.5, 0.0, 0.0]);
        // a quarter turn: the texture's v runs down the viewport's x, and f lifts the offset by one.
        let (_, pc) = rot_uniforms(VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR, e, 1920, 1080, 0, 0, 960, 540, 100, 50, 800, 600, false);
        assert_eq!(pc, [0.0, 0.5, -0.5, 0.0, 0.0, 0.5]);
        // a lower-left origin turns v over and moves its offset to the crop's top.
        let (_, pc) = rot_uniforms(ID, e, 1920, 1080, 0, 100, 960, 540, 100, 50, 800, 600, true);
        assert_eq!(pc, [0.5, 0.0, 0.0, -0.5, 0.0, (100.0 + 540.0) / 1080.0]);
    }
}