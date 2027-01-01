//! Smaller levels of our own for world textures the game ships with one level (`DM_VK_OWN_MIPS`, live).
//!
//! Some of the game's floors and walls (Paulownia Mall's floors, brick wall and fountain among them) have only their
//! full-size level. Far away, a pixel then takes one texel out of many, and another one each time the camera
//! turns: fine lines crawl. Their images are made with a whole chain, and the levels below the game's are
//! worked out from its texels when it fills the texture.
//!
//! `Img::xl` counts our levels, which `Img::levels` leaves out: to the game the texture still has one.
//! `Img::xl_ok` says they hold the content of level 0; only then, and with the switch on, a view takes them.

use super::cache::Cache;
use super::registry::{self, TexObj};
use super::sys;
use crate::gfx::tex_layout::{FLAGS_LINEAR, TARGET_2D, TexDesc};
use crate::gfx::vk::*;
use crate::gfx::vka::tex::{Fmt, Img};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering};

/// Below this, signs and the like: left as they are.
const MIN: u32 = 128;
const MAX: u32 = 2048;
/// Larger ones only when square: the battle cut-ins are 2048x1024, and a fight must not wait for them.
const MAX_OBLONG: u32 = 1 << 20;
const F_IMAGE: i32 = 0x4;
/// Threads the work of one texture is split over, this one among them.
const THREADS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Bc1 { alpha: bool, srgb: bool },
    Bc5,
}

fn kind(f: &Fmt) -> Option<Kind> {
    let srgb = f.srgb != 0;
    Some(match f.vk {
        VK_FORMAT_BC1_RGB_UNORM_BLOCK => Kind::Bc1 { alpha: false, srgb },
        VK_FORMAT_BC1_RGBA_UNORM_BLOCK => Kind::Bc1 { alpha: true, srgb },
        VK_FORMAT_BC1_RGB_SRGB_BLOCK => Kind::Bc1 { alpha: false, srgb: true },
        VK_FORMAT_BC1_RGBA_SRGB_BLOCK => Kind::Bc1 { alpha: true, srgb: true },
        VK_FORMAT_BC5_UNORM_BLOCK => Kind::Bc5,
        _ => return None,
    })
}

/// The levels to add to an image of `d`, 0 for none.
pub fn extra(d: &TexDesc, layers: u32, f: &Fmt) -> u32 {
    let (w, h) = (d.width, d.height);
    let plain = d.target == TARGET_2D && d.levels <= 1 && layers <= 1 && d.samples <= 1 && d.flags & (F_IMAGE | FLAGS_LINEAR) == 0;
    if !plain || kind(f).is_none() || !w.is_power_of_two() || !h.is_power_of_two() || w.min(h) < MIN || w.max(h) > MAX {
        return 0;
    }
    if w != h && w * h > MAX_OBLONG {
        return 0;
    }
    w.max(h).ilog2()
}

/// `DM_VK_OWN_MIPS`.
pub fn on() -> bool {
    crate::vka_env!("DM_VK_OWN_MIPS", 1) != 0
}

/// Once a submission: a changed switch has the views of the textures it is about made again.
pub fn follow(c: &mut Cache) {
    static WAS: AtomicI32 = AtomicI32::new(-1);
    let now = on() as i32;
    let was = WAS.swap(now, Ordering::Relaxed);
    if was == now || was < 0 {
        return;
    }
    let all: Vec<*mut Img> = (0..c.live.len()).map(|i| c.live.at(i)).collect();
    let mut n = 0;
    for im in all {
        // SAFETY: the list holds live images, and the cache's lock is held.
        if unsafe { (*im).xl_ok } != 0 {
            registry::redirty(c, Some(im));
            n += 1;
        }
    }
    Cache::raise_tgen();
    sys::log(&format!("smaller levels of our own {}: {n} textures (DM_VK_OWN_MIPS)", if now != 0 { "on" } else { "off" }));
}

/// The content of `im`'s level 0 changed without ours: a view must not take them.
pub fn stale(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    unsafe {
        if (*im).xl_ok == 0 {
            return;
        }
        (*im).xl_ok = 0;
    }
    registry::redirty(c, Some(im));
    Cache::raise_tgen();
}

/// Ours are filled: views take them from now on.
pub fn filled(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    unsafe {
        if (*im).xl_ok != 0 {
            return;
        }
        (*im).xl_ok = 1;
    }
    registry::redirty(c, Some(im));
    Cache::raise_tgen();
}

/// Fills our levels from the blocks of level 0 (`row` bytes between two rows), recorded into `cb`.
pub fn fill(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, src: &[u8], row: usize) {
    let began = sys::now_ns();
    // SAFETY: im is a live image.
    let (f, w, h, n, img) = unsafe { ((*im).f, (*im).w, (*im).h, u32::from((*im).xl), (*im).img) };
    let Some(bytes) = chain(&f, w, h, n, src, row) else { return };
    let Some(s) = sys::scratch(bytes.len() as u64, 16) else { return };
    // SAFETY: the scratch block is of that many bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), s.ptr, bytes.len()) };
    sys::cmd_copy_to_image(cb, s.buf, img, &copies(&levels(w, h, n, f.bpb as usize).0, s.off));
    filled(c, im);
    if sys::counted("own-mips", 200) {
        // SAFETY: im is a live image.
        let (serial, pool) = unsafe { ((*im).serial, !(*im).vpool.is_null()) };
        sys::log(&format!(
            "smaller levels of our own: texture serial {serial} {w}x{h} VkFormat {} has one level, {n} made in {:.1} ms{}",
            f.vk,
            sys::now_ns().wrapping_sub(began) as f64 / 1e6,
            if pool { " (sparse pool)" } else { "" }
        ));
    }
}

/// The same after the game's own storage filled level 0.
pub fn from_storage(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer) {
    // SAFETY: im is a live image.
    let (xl, ok, f, w, h, sparse) = unsafe { ((*im).xl, (*im).xl_ok, (*im).f, (*im).w, (*im).h, !(*im).vpool.is_null()) };
    if xl == 0 || sparse || t.mem.is_null() {
        return;
    }
    if ok == 0 && !super::get::first_sampled() {
        return; // made for the copy that brings its content: ours come with that one
    }
    let row = w as usize / 4 * f.bpb as usize;
    let mut blocks = vec![0u8; row * (h as usize / 4)];
    if sys::deswizzle(std::ptr::from_ref(&t.d).cast(), 0, 0, t.mem.cast(), blocks.as_mut_ptr().cast(), row) {
        stale(c, im);
        return;
    }
    fill(c, im, cb, &blocks, row);
}

/// One of our levels in the packed bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub w: u32,
    pub h: u32,
    pub off: usize,
}

/// The levels below a `w` x `h` one, packed one after the other, and the bytes of all.
pub fn levels(w: u32, h: u32, n: u32, bpb: usize) -> (Vec<Level>, usize) {
    let (mut out, mut off) = (Vec::new(), 0);
    for l in 1..=n {
        let (w, h) = ((w >> l).max(1), (h >> l).max(1));
        out.push(Level { w, h, off });
        off += (w.div_ceil(4) * h.div_ceil(4)) as usize * bpb;
    }
    (out, off)
}

/// The copies of `lv` from a buffer at `base`.
pub fn copies(lv: &[Level], base: VkDeviceSize) -> Vec<VkBufferImageCopy> {
    lv.iter()
        .zip(1u32..)
        .map(|(l, mip)| VkBufferImageCopy {
            bufferOffset: base + l.off as VkDeviceSize,
            bufferRowLength: l.w.div_ceil(4) * 4,
            bufferImageHeight: l.h.div_ceil(4) * 4,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: mip, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: l.w, height: l.h, depth: 1 },
        })
        .collect()
}

/// A texel while it is averaged: linear light for colours, 0 to 1. The fourth is the alpha.
type Px = [f32; 4];

struct Curve {
    to_linear: [f32; 256],
    to_srgb: Vec<u8>,
}

const STEPS: f32 = 16383.0;

fn curve() -> &'static Curve {
    static C: OnceLock<Curve> = OnceLock::new();
    C.get_or_init(|| {
        let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let enc = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        Curve {
            to_linear: std::array::from_fn(|i| lin(i as f32 / 255.0)),
            to_srgb: (0..=STEPS as usize).map(|i| (enc(i as f32 / STEPS) * 255.0 + 0.5) as u8).collect(),
        }
    })
}

fn rgb565(v: u16) -> [u8; 3] {
    let (r, g, b) = ((v >> 11) as u8, (v >> 5 & 63) as u8, (v & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// The four colours of a BC1 block, and whether the last one is transparent.
fn palette(c0: u16, c1: u16) -> ([[u8; 3]; 4], bool) {
    let (a, b) = (rgb565(c0), rgb565(c1));
    let mix = |x: u16, y: u16| std::array::from_fn(|i| ((a[i] as u16 * x + b[i] as u16 * y) / (x + y)) as u8);
    if c0 > c1 { ([a, b, mix(2, 1), mix(1, 2)], false) } else { ([a, b, mix(1, 1), [0; 3]], true) }
}

fn bc4_palette(a: u8, b: u8) -> [u8; 8] {
    let (x, y) = (a as u32, b as u32);
    std::array::from_fn(|i| {
        let k = i as u32;
        match i {
            0 => a,
            1 => b,
            _ if a > b => (((8 - k) * x + (k - 1) * y) / 7) as u8,
            6 => 0,
            7 => 255,
            _ => (((6 - k) * x + (k - 1) * y) / 5) as u8,
        }
    })
}

fn decode(k: Kind, b: &[u8]) -> [Px; 16] {
    let mut out = [[0.0, 0.0, 0.0, 1.0]; 16];
    match k {
        Kind::Bc1 { alpha, srgb } => {
            let (c0, c1) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
            let (p, three) = palette(c0, c1);
            let ix = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let lin = |v: u8| if srgb { curve().to_linear[v as usize] } else { v as f32 / 255.0 };
            let pal: [Px; 4] = std::array::from_fn(|i| [lin(p[i][0]), lin(p[i][1]), lin(p[i][2]), if three && alpha && i == 3 { 0.0 } else { 1.0 }]);
            for (i, o) in out.iter_mut().enumerate() {
                *o = pal[(ix >> (2 * i) & 3) as usize];
            }
        }
        Kind::Bc5 => {
            for ch in 0..2 {
                let b = &b[8 * ch..8 * ch + 8];
                let p = bc4_palette(b[0], b[1]);
                let ix = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
                for (i, o) in out.iter_mut().enumerate() {
                    o[ch] = p[(ix >> (3 * i) & 7) as usize] as f32 / 255.0;
                }
            }
        }
    }
    out
}

fn bc4_block(v: &[f32; 16]) -> [u8; 8] {
    let q = v.map(|x| (x * 255.0 + 0.5) as u8);
    let (hi, lo) = (*q.iter().max().unwrap(), *q.iter().min().unwrap());
    let mut ix = 0u64;
    if hi > lo {
        let d = (hi - lo) as u32;
        for (i, &x) in q.iter().enumerate() {
            let s = ((hi - x) as u32 * 14 + d) / (2 * d); // 0 at hi, 7 at lo
            let code = match s {
                0 => 0,
                7 => 1,
                s => s as u64 + 1,
            };
            ix |= code << (3 * i);
        }
    }
    let t = ix.to_le_bytes();
    [hi, lo, t[0], t[1], t[2], t[3], t[4], t[5]]
}

fn to565(c: [f32; 3]) -> u16 {
    let q = |v: f32, m: f32| (v.clamp(0.0, 255.0) * m / 255.0 + 0.5) as u16;
    q(c[0], 31.0) << 11 | q(c[1], 63.0) << 5 | q(c[2], 31.0)
}

/// A BC1 block of colours 0 to 255. `clear` marks the transparent texels.
fn bc1_block(px: &[[f32; 3]; 16], clear: u16) -> [u8; 8] {
    let solid = || (0..16).filter(|i| clear >> i & 1 == 0);
    let n = solid().count() as f32;
    if n == 0.0 {
        return [0, 0, 0, 0, 255, 255, 255, 255];
    }
    let mut mean = [0f32; 3];
    for i in solid() {
        for (m, v) in mean.iter_mut().zip(px[i]) {
            *m += v / n;
        }
    }
    // the longest axis of the colours
    let mut cov = [[0f32; 3]; 3];
    for i in solid() {
        let d: [f32; 3] = std::array::from_fn(|k| px[i][k] - mean[k]);
        for a in 0..3 {
            for b in 0..3 {
                cov[a][b] += d[a] * d[b];
            }
        }
    }
    let widest = (0..3).max_by(|&a, &b| cov[a][a].total_cmp(&cov[b][b])).unwrap();
    let mut ax = cov[widest];
    for _ in 0..4 {
        let v: [f32; 3] = std::array::from_fn(|a| cov[a][0] * ax[0] + cov[a][1] * ax[1] + cov[a][2] * ax[2]);
        let l = v.iter().fold(0f32, |m, x| m.max(x.abs()));
        if l < 1e-6 {
            break;
        }
        ax = v.map(|x| x / l);
    }
    let l2 = ax.iter().map(|x| x * x).sum::<f32>();
    let (mut lo, mut hi) = (0f32, 0f32);
    if l2 > 1e-9 {
        for i in solid() {
            let t = (0..3).map(|k| (px[i][k] - mean[k]) * ax[k]).sum::<f32>() / l2;
            (lo, hi) = (lo.min(t), hi.max(t));
        }
        let inset = (hi - lo) / 32.0;
        (lo, hi) = (lo + inset, hi - inset);
    }
    let end = |t: f32| to565(std::array::from_fn(|k| mean[k] + ax[k] * t));
    let (a, b) = (end(hi), end(lo));
    // four colours need the first larger; three and the transparent one need it not to be
    let (c0, c1) = if clear != 0 { (a.min(b), a.max(b)) } else { (a.max(b), a.min(b)) };
    let (pal, three) = palette(c0, c1);
    let usable = if c0 == c1 { 1 } else if three { 3 } else { 4 };
    let mut ix = 0u32;
    for i in 0..16 {
        let code = if clear >> i & 1 != 0 {
            3
        } else {
            let far = |p: &[u8; 3]| (0..3).map(|k| (px[i][k] - p[k] as f32).powi(2)).sum::<f32>();
            (0..usable).min_by(|&x, &y| far(&pal[x]).total_cmp(&far(&pal[y]))).unwrap() as u32
        };
        ix |= code << (2 * i);
    }
    let (c0, c1, ix) = (c0.to_le_bytes(), c1.to_le_bytes(), ix.to_le_bytes());
    [c0[0], c0[1], c1[0], c1[1], ix[0], ix[1], ix[2], ix[3]]
}

fn encode(k: Kind, px: &[Px; 16], out: &mut [u8]) {
    match k {
        Kind::Bc1 { alpha, srgb } => {
            let c = curve();
            let show = |v: f32| if srgb { c.to_srgb[(v.clamp(0.0, 1.0) * STEPS + 0.5) as usize] as f32 } else { v * 255.0 };
            let rgb = px.map(|p| [show(p[0]), show(p[1]), show(p[2])]);
            let clear = if alpha { (0..16).filter(|&i| px[i][3] < 0.5).fold(0u16, |m, i| m | 1 << i) } else { 0 };
            out.copy_from_slice(&bc1_block(&rgb, clear));
        }
        Kind::Bc5 => {
            for ch in 0..2 {
                out[8 * ch..8 * ch + 8].copy_from_slice(&bc4_block(&px.map(|p| p[ch])));
            }
        }
    }
}

/// The mean of four texels; a transparent one has no say in the colour.
fn mean4(p: [Px; 4]) -> Px {
    let a = p[0][3] + p[1][3] + p[2][3] + p[3][3];
    if a <= 0.0 {
        return [0.0; 4];
    }
    let c = |k: usize| (p[0][k] * p[0][3] + p[1][k] * p[1][3] + p[2][k] * p[2][3] + p[3][k] * p[3][3]) / a;
    [c(0), c(1), c(2), a / 4.0]
}

/// `work(first row, its rows)` over `out` cut into rows of `row` items, on up to [`THREADS`] threads.
fn by_rows<T: Send>(out: &mut [T], row: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let rows = out.len() / row;
    let per = rows.div_ceil(THREADS).max(16);
    std::thread::scope(|s| {
        let mut parts = out.chunks_mut(per * row).enumerate();
        let first = parts.next();
        for (i, p) in parts {
            let work = &work;
            s.spawn(move || work(i * per, p));
        }
        if let Some((_, p)) = first {
            work(0, p);
        }
    });
}

/// The levels below level 0, packed as [`levels`] lays them out. `src` has its rows of blocks `row` bytes apart.
/// None: not a format or a size this is for.
pub fn chain(f: &Fmt, w: u32, h: u32, n: u32, src: &[u8], row: usize) -> Option<Vec<u8>> {
    let k = kind(f)?;
    let bpb = f.bpb as usize;
    let (bw, bh) = (w as usize / 4, h as usize / 4);
    if w % 4 != 0 || h % 4 != 0 || row < bw * bpb || src.len() < row * (bh - 1) + bw * bpb {
        return None;
    }
    let (lv, size) = levels(w, h, n, bpb);
    let mut out = vec![0u8; size];
    // the first of ours straight from the game's blocks: four texels each way give two
    let (mut pw, mut ph) = (w as usize / 2, h as usize / 2);
    let mut px = vec![[0f32; 4]; pw * ph];
    by_rows(&mut px, pw * 2, |by0, part| {
        for (i, two) in part.chunks_mut(pw * 2).enumerate() {
            for bx in 0..bw {
                let at = (by0 + i) * row + bx * bpb;
                let t = decode(k, &src[at..at + bpb]);
                for y in 0..2 {
                    for x in 0..2 {
                        let o = y * 8 + x * 2;
                        two[y * pw + bx * 2 + x] = mean4([t[o], t[o + 1], t[o + 4], t[o + 5]]);
                    }
                }
            }
        }
    });
    for (i, l) in lv.iter().enumerate() {
        if i > 0 {
            let (nw, nh) = (l.w as usize, l.h as usize);
            let mut next = vec![[0f32; 4]; nw * nh];
            let (from, sx, sy) = (&px, pw / nw, ph / nh);
            by_rows(&mut next, nw, |y0, part| {
                for (j, line) in part.chunks_mut(nw).enumerate() {
                    let y = (y0 + j) * sy;
                    for (x, o) in line.iter_mut().enumerate() {
                        let at = |dx: usize, dy: usize| from[(y + dy.min(sy - 1)) * pw + x * sx + dx.min(sx - 1)];
                        *o = mean4([at(0, 0), at(1, 0), at(0, 1), at(1, 1)]);
                    }
                }
            });
            (px, pw, ph) = (next, nw, nh);
        }
        let (bw, bh) = (pw.div_ceil(4), ph.div_ceil(4));
        let from = &px;
        by_rows(&mut out[l.off..l.off + bw * bh * bpb], bw * bpb, |y0, part| {
            for (j, line) in part.chunks_mut(bw * bpb).enumerate() {
                for (bx, o) in line.chunks_mut(bpb).enumerate() {
                    let t = std::array::from_fn(|i| from[((y0 + j) * 4 + i / 4).min(ph - 1) * pw + (bx * 4 + i % 4).min(pw - 1)]);
                    encode(k, &t, o);
                }
            }
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BC1: Fmt = Fmt { vk: VK_FORMAT_BC1_RGBA_UNORM_BLOCK, view: 0, kind: 0, srgb: 1, bpb: 8, bw: 4, bh: 4 };
    const BC5: Fmt = Fmt { vk: VK_FORMAT_BC5_UNORM_BLOCK, view: 0, kind: 0, srgb: 0, bpb: 16, bw: 4, bh: 4 };

    fn d(w: u32, h: u32) -> TexDesc {
        TexDesc { target: TARGET_2D, width: w, height: h, levels: 1, ..Default::default() }
    }

    #[test]
    fn only_one_level_world_textures() {
        assert_eq!(extra(&d(1024, 1024), 1, &BC1), 10);
        assert_eq!(extra(&d(512, 256), 1, &BC5), 9);
        assert_eq!(extra(&d(2048, 2048), 1, &BC1), 11);
        assert_eq!(extra(&d(2048, 1024), 1, &BC1), 0, "a battle cut-in");
        assert_eq!(extra(&d(64, 32), 1, &BC1), 0, "a small sign");
        assert_eq!(extra(&d(4096, 4096), 1, &BC1), 0);
        assert_eq!(extra(&d(1000, 512), 1, &BC1), 0);
        assert_eq!(extra(&TexDesc { levels: 11, ..d(1024, 1024) }, 1, &BC1), 0, "it has its own");
        assert_eq!(extra(&d(1024, 1024), 6, &BC1), 0);
        assert_eq!(extra(&d(1024, 1024), 1, &Fmt { vk: VK_FORMAT_BC3_UNORM_BLOCK, ..BC5 }), 0);
    }

    #[test]
    fn the_levels_go_down_to_one_texel() {
        let (l, n) = levels(512, 256, 9, 8);
        assert_eq!(l.len(), 9);
        assert_eq!((l[0], l[1].off), (Level { w: 256, h: 128, off: 0 }, 64 * 32 * 8));
        assert_eq!((l[8].w, l[8].h, l[8].off + 8), (1, 1, n));
        let c = copies(&l, 64);
        assert_eq!((c[8].bufferOffset, c[8].imageSubresource.mipLevel, c[8].imageExtent.width, c[8].bufferRowLength), (64 + n as u64 - 8, 9, 1, 4));
    }

    #[test]
    fn a_flat_texture_stays_its_colour() {
        // rows further apart than they are long, with rubbish between
        let block = [0x10, 0x84, 0x10, 0x84, 0, 0, 0, 0];
        let mut src = vec![0xEE; 40 * 8 * 32];
        for y in 0..32 {
            for x in 0..32 {
                src[y * 320 + x * 8..][..8].copy_from_slice(&block);
            }
        }
        let out = chain(&BC1, 128, 128, 7, &src, 320).unwrap();
        for b in out.chunks(8) {
            let t = decode(kind(&BC1).unwrap(), b);
            let want = decode(kind(&BC1).unwrap(), &block);
            for (a, w) in t.iter().zip(&want) {
                assert!((0..4).all(|i| (a[i] - w[i]).abs() < 0.02), "{a:?} {w:?}");
            }
        }
    }

    #[test]
    fn black_and_white_average_in_linear_light() {
        // columns of black and white texels: half the light is 188 of 255 on an sRGB screen, not 128
        let b = [0xFF, 0xFF, 0, 0, 0x44, 0x44, 0x44, 0x44];
        let src: Vec<u8> = b.iter().copied().cycle().take(32 * 32 * 8).collect();
        let out = chain(&BC1, 128, 128, 7, &src, 256).unwrap();
        let p = rgb565(u16::from_le_bytes([out[0], out[1]]));
        assert!((p[1] as i32 - 188).abs() < 4, "{p:?}");
    }

    #[test]
    fn normals_average_by_channel() {
        let one = |hi: u8, lo: u8| [hi, lo, 0b0000_1000, 0b1000_0010, 0b0010_0000, 0b0000_1000, 0b1000_0010, 0b0010_0000];
        let mut b = Vec::new();
        b.extend(one(200, 100));
        b.extend([90, 90, 0, 0, 0, 0, 0, 0]);
        let t = decode(Kind::Bc5, &b);
        let want: f32 = (t[0][0] + t[1][0] + t[4][0] + t[5][0]) / 4.0;
        let src: Vec<u8> = b.iter().copied().cycle().take(32 * 32 * 16).collect();
        let out = chain(&BC5, 128, 128, 7, &src, 512).unwrap();
        let got = decode(Kind::Bc5, &out[..16]);
        assert!((got[0][0] - want).abs() < 0.01 && (got[0][1] - 90.0 / 255.0).abs() < 0.01);
    }

    #[test]
    fn a_block_comes_back_close() {
        // a slope of colours through the encoder and back
        let px: [Px; 16] = std::array::from_fn(|i| [i as f32 / 20.0, 0.5, 1.0 - i as f32 / 20.0, 1.0]);
        let k = Kind::Bc1 { alpha: true, srgb: false };
        let mut b = [0u8; 8];
        encode(k, &px, &mut b);
        for (a, w) in decode(k, &b).iter().zip(&px) {
            assert!((0..3).all(|i| (a[i] - w[i]).abs() < 0.16), "{a:?} {w:?}");
            assert_eq!(a[3], 1.0);
        }
        // holes stay holes, and the rest stays solid
        let mut holes = px;
        holes[3][3] = 0.0;
        holes[9][3] = 0.0;
        encode(k, &holes, &mut b);
        for (i, a) in decode(k, &b).iter().enumerate() {
            assert_eq!(a[3] == 0.0, i == 3 || i == 9);
        }
    }

    #[test]
    fn a_source_too_short_is_refused() {
        assert!(chain(&BC1, 128, 128, 7, &[0; 8000], 256).is_none());
        assert!(chain(&BC1, 128, 128, 7, &[0; 8192], 128).is_none());
    }
}
