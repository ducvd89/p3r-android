//! The game's temporal AA compute run as GSR 2 or FSR 3.1 instead (the profile's Upscaler choices).
//!
//! The game hands its TAA a table at binding 2 (the storage buffer, at least 0xc0 bytes) whose words are
//! NVN texture handles: the output at +0x20, the scene colour at +0x40 and the depth at +0x50. Binding 5
//! is the shader's c4: the projection's jitter (NDC) at vec4 30 and the clip-to-previous-clip matrix at
//! vec4 122..125. Its plain form and its temporal-upsampling form (the output at the screen's size, the
//! colour and depth at the scene's) share the layout.

use super::ubq::Ubq;
use crate::gfx::bind::{what, Res};
use crate::gfx::vk::*;
use crate::{vlog, vred_once};

pub const KEYS: [u64; 2] = [0x18f5e79357d48c1b, 0x48613c29ab1fbb62];

/// The table's bytes, and c4's.
const TABLE: usize = 192;
const C4: usize = 0x1690;

/// Which upscaler the profile chose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Upscaler {
    Gsr2,
    Fsr3,
}

/// What the passes need of an image, and the image itself.
#[derive(Clone, Copy)]
pub struct Image {
    pub img: usize,
    pub w: u32,
    pub h: u32,
    pub aspect: VkImageAspectFlags,
    /// The format's block width.
    pub bw: u8,
    pub samples: u32,
    /// The image's own level 0; `None`: left out of it.
    pub lv: Option<u32>,
}

/// The colour, depth and output of a run, and the reprojection.
pub struct Run {
    pub cb: VkCommandBuffer,
    pub colour: Image,
    pub depth: Image,
    pub out: Image,
    pub iw: i32,
    pub ih: i32,
    /// The content's shift in pixels (x right, y down).
    pub jitter: [f32; 2],
    /// The projection's jitter, NDC.
    pub jc: [f32; 2],
    pub m: [f32; 16],
}

pub trait Api {
    /// `DM_UE_FSR3`, else `DM_UE_GSR2`.
    fn upscaler(&mut self) -> Option<Upscaler>;
    /// `DM_VK_FSR3_JSIGN` (default -1).
    fn fsr3_sign(&mut self) -> f32;
    /// `rd_cb`: the guest bytes as the GPU will see them.
    fn rd(&mut self, q: &Ubq, addr: u64, out: &mut [u8]) -> bool;
    fn image(&mut self, tid: i32, cb: VkCommandBuffer) -> Option<Image>;
    /// `vka_tex_own` of the output.
    fn own(&mut self, out: &Image, cb: VkCommandBuffer);
    /// `vka_fsr3_taa`; `jitter` carries the sign.
    fn fsr3(&mut self, r: &Run, jitter: [f32; 2]) -> bool;
    /// `vka_dlss_taa`.
    fn gsr2(&mut self, r: &Run, cl: u32, dl: u32) -> bool;
    /// `vka_img_written` of the output.
    fn written(&mut self, out: &Image);
}

/// Valid as zero bytes.
pub struct State {
    /// c4's bytes: too large for the stack.
    c4: [u8; C4],
    said: u32,
}

/// What the table and c4 say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    /// The texture IDs of the output, colour and depth; 0 is none.
    pub handles: [i32; 3],
    /// Their words in the table.
    pub words: [u32; 3],
    /// The projection's jitter, NDC.
    pub jc: [f32; 2],
    pub m: [f32; 16],
}

/// `taa_h2t`: a handle's texture ID in the bound pool.
fn h2t(h: u32, first: i32, base: i32) -> i32 {
    let t = h & 0xfffff;
    if t != 0 && t >= first as u32 {
        (t as i32).wrapping_add(base)
    } else {
        0
    }
}

fn float(c4: &[u8], i: usize) -> f32 {
    f32::from_le_bytes([c4[4 * i], c4[4 * i + 1], c4[4 * i + 2], c4[4 * i + 3]])
}

/// `table` holds 192 bytes, `c4` at least 0x7e0.
pub fn pick(table: &[u8], c4: &[u8], first: i32, base: i32) -> Pick {
    let word = |at: usize| u32::from_le_bytes([table[at], table[at + 1], table[at + 2], table[at + 3]]);
    let words = [word(0x20), word(0x40), word(0x50)];
    Pick {
        handles: words.map(|w| h2t(w, first, base)),
        words,
        jc: [float(c4, 30 * 4), float(c4, 30 * 4 + 1)],
        m: std::array::from_fn(|i| float(c4, 122 * 4 + i)),
    }
}

/// The jitter in pixels of an `iw x ih` input: x right, y down.
pub fn jitter_px(jc: [f32; 2], iw: i32, ih: i32) -> [f32; 2] {
    [jc[0] * 0.5 * iw as f32, -jc[1] * 0.5 * ih as f32]
}

/// The addresses of the table and c4 among the walked compute results: the last match of each counts.
fn buffers(r: &[Res]) -> (Option<u64>, Option<u64>) {
    let (mut table, mut c4) = (None, None);
    for x in r {
        if x.what != what::BUF || x.addr == 0 {
            continue;
        }
        if i32::from(x.desc) == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER && x.binding == 2 && x.size >= TABLE as u64 {
            table = Some(x.addr);
        } else if i32::from(x.desc) == VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER && x.binding == 5 && x.size >= C4 as u64 {
            c4 = Some(x.addr);
        }
    }
    (table, c4)
}

/// `taa_gsr2`: true when the upscaler ran; false and the game's own TAA runs.
pub fn run(api: &mut impl Api, st: &mut State, q: &Ubq, r: &[Res], cb: VkCommandBuffer, first: i32, base: i32) -> bool {
    let Some(up) = api.upscaler() else {
        return false;
    };
    let (Some(table_at), Some(c4_at)) = buffers(r) else {
        vred_once!("TAA GSR2: the TAA's table (binding 2) or its c4 (binding 5) not found: the game's TAA runs");
        return false;
    };
    let mut table = [0u8; TABLE];
    if !api.rd(q, table_at, &mut table) || !api.rd(q, c4_at, &mut st.c4) {
        return false;
    }
    let p = pick(&table, &st.c4, first, base);
    let [to, tc, tz] = p.handles;
    if to == 0 || tc == 0 || tz == 0 {
        vred_once!(
            "TAA GSR2: no output ({}), colour ({}) or depth ({}) handle in the table: the game's TAA runs",
            super::unplaced::hex(u64::from(p.words[0])),
            super::unplaced::hex(u64::from(p.words[1])),
            super::unplaced::hex(u64::from(p.words[2]))
        );
        return false;
    }
    let (o, c, z) = (api.image(to, cb), api.image(tc, cb), api.image(tz, cb));
    let (Some(o), Some(c), Some(z)) = (o, c, z) else {
        return false;
    };
    if z.w != c.w
        || z.h != c.h
        || z.aspect & VK_IMAGE_ASPECT_DEPTH_BIT == 0
        || c.aspect & VK_IMAGE_ASPECT_COLOR_BIT == 0
        || o.aspect & VK_IMAGE_ASPECT_COLOR_BIT == 0
        || o.bw > 1
        || o.samples > 1
    {
        let hex = |a: u32| super::unplaced::hex(u64::from(a));
        vred_once!(
            "TAA GSR2: colour {}x{} (aspect {}), depth {}x{} (aspect {}), output {}x{} (aspect {}) do not fit: the game's TAA runs",
            c.w,
            c.h,
            hex(c.aspect),
            z.w,
            z.h,
            hex(z.aspect),
            o.w,
            o.h,
            hex(o.aspect)
        );
        return false;
    }
    let (Some(cl), Some(dl)) = (c.lv, o.lv) else {
        return false;
    };
    api.own(&o, cb);
    let (iw, ih) = (c.w as i32, c.h as i32);
    let run = Run { cb, colour: c, depth: z, out: o, iw, ih, jitter: jitter_px(p.jc, iw, ih), jc: p.jc, m: p.m };
    if up == Upscaler::Fsr3 {
        // FSR 3.1 takes the projection's jitter the other way round, as GSR 2 does here
        let js = api.fsr3_sign();
        if cl != 0 || dl != 0 || !api.fsr3(&run, [run.jitter[0] * js, run.jitter[1] * js]) {
            vred_once!("TAA FSR 3.1: it could not run (levels {cl} {dl}): the game's TAA runs");
            return false;
        }
    } else if !api.gsr2(&run, cl, dl) {
        vred_once!("TAA GSR2: the GSR2 passes could not run (no depth view or pipelines): the game's TAA runs");
        return false;
    }
    api.written(&o);
    if st.said < 2 {
        st.said += 1;
        vlog!(
            "TAA {}: colour texture {tc}, depth {tz} -> output {to} ({iw}x{ih}), jitter {:.3} {:.3} px, matrix row 3 {:.4} {:.4} {:.4} {:.4}",
            if up == Upscaler::Fsr3 { "FSR 3.1" } else { "GSR2" },
            run.jitter[0],
            run.jitter[1],
            p.m[12],
            p.m[13],
            p.m[14],
            p.m[15]
        );
    }
    true
}

#[cfg(test)]
mod tests;
