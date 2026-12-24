//! Storage size, alignment and level offsets of NVN textures (Tegra block-linear).
//!
//! A GOB is 64 bytes × 8 rows. A block is one GOB wide, 2^h GOBs high and 2^d deep; levels follow each
//! other, each padded to its own block size, which shrinks with the level. The size algorithm is ported
//! from deko3d `source/dk_image.cpp` (zlib license, Copyright (C) 2018-2020 fincs).

use std::ffi::{c_int, c_uint};
use std::mem::{offset_of, size_of};

/// `nvn_texdesc` (nvn_tex.h).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TexDesc {
    /// NVNtextureTarget, NVNformat, NVNtextureFlags, sample count (0 or 1 = one).
    pub target: c_int,
    pub format: c_int,
    pub flags: c_int,
    pub samples: c_int,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub stride: u32,
    /// Packaged layout byte 0 + 1 (low nibble log2 block height, high nibble log2 block depth), 0 when
    /// the texture has none. Bits 16-23: packaged byte 1, log2 of the tile width in GOBs (0: not tiled).
    pub pkg_block_h: c_int,
}

/// `nvn_texlayout` (nvn_tex.h).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TexLayout {
    pub size: u64,
    pub layer_size: u64,
    pub align: u32,
    pub layers: u32,
    pub bpb: u32,
    /// Block height and depth of level 0, log2 of the GOB count.
    pub tile_h: c_uint,
    pub tile_d: c_uint,
}

const _: () = {
    assert!(size_of::<TexDesc>() == 40);
    assert!(offset_of!(TexDesc, samples) == 12);
    assert!(offset_of!(TexDesc, width) == 16);
    assert!(offset_of!(TexDesc, stride) == 32);
    assert!(offset_of!(TexDesc, pkg_block_h) == 36);
    assert!(size_of::<TexLayout>() == 40);
    assert!(offset_of!(TexLayout, layer_size) == 8);
    assert!(offset_of!(TexLayout, align) == 16);
    assert!(offset_of!(TexLayout, bpb) == 24);
    assert!(offset_of!(TexLayout, tile_d) == 32);
};

pub const TARGET_1D: c_int = 0;
pub const TARGET_2D: c_int = 1;
pub const TARGET_3D: c_int = 2;
pub const TARGET_1D_ARRAY: c_int = 3;
pub const TARGET_2D_ARRAY: c_int = 4;
pub const TARGET_2D_MS: c_int = 5;
pub const TARGET_2D_MS_ARRAY: c_int = 6;
pub const TARGET_CUBEMAP: c_int = 8;
pub const TARGET_CUBEMAP_ARRAY: c_int = 9;
pub const TARGET_BUFFER: c_int = 10;

const FLAG_IMAGE_SPARSE: c_int = 0x20;
const FLAG_LINEAR_RT: c_int = 0x40;
/// LINEAR or LINEAR_RENDER_TARGET.
pub const FLAGS_LINEAR: c_int = 0x50;
const FLAG_MINIMAL_LAYOUT: c_int = 0x200;

/// A sparse texture is mapped in tiles of this many bytes.
const SPARSE_TILE: u64 = 0x10000;

/// Bytes per block (0 = unknown format), block width and block height.
pub fn format_block(f: c_int) -> (u32, u32, u32) {
    const ASTC: [(u32, u32); 14] =
        [(4, 4), (5, 4), (5, 5), (6, 5), (6, 6), (8, 5), (8, 6), (8, 8), (10, 5), (10, 6), (10, 8), (10, 10), (12, 10), (12, 12)];
    if (0x79..=0x94).contains(&f) {
        let (w, h) = ASTC[((f - 0x79) % 14) as usize];
        return (16, w, h);
    }
    // DXT / RGTC / BPTC
    if (0x41..=0x50).contains(&f) {
        let eight = matches!(f, 0x41 | 0x42 | 0x45 | 0x46 | 0x49 | 0x4A);
        return (if eight { 8 } else { 16 }, 4, 4);
    }
    let bpb = match f {
        0x01..=0x04 | 0x31 | 0x51..=0x52 => 1,
        0x05..=0x09 | 0x0D..=0x10 | 0x32 | 0x39..=0x3C | 0x53..=0x54 | 0x57..=0x58 | 0x95..=0x98 => 2,
        0x19..=0x1C | 0x5D..=0x5E => 3,
        0x0A..=0x0C | 0x11..=0x15 | 0x25..=0x28 | 0x33..=0x35 | 0x37..=0x38 | 0x3D..=0x40 => 4,
        0x55..=0x56 | 0x59..=0x5A | 0x63..=0x64 | 0x69..=0x70 | 0x99..=0x9C => 4,
        0x1D..=0x21 | 0x5F..=0x60 => 6,
        0x16..=0x18 | 0x29..=0x2D | 0x36 | 0x5B..=0x5C | 0x65..=0x66 | 0x71..=0x75 => 8,
        0x22..=0x24 | 0x61..=0x62 => 12,
        0x2E..=0x30 | 0x67..=0x68 | 0x76..=0x78 => 16,
        _ => 0,
    };
    (bpb, 1, 1)
}

/// A level's size in texels along one axis.
pub(crate) fn mip(s: u32, level: u32) -> u32 {
    s.checked_shr(level).unwrap_or(0).max(1)
}

fn blocks(s: u32, b: u32) -> u32 {
    s.wrapping_add(b - 1) / b
}

fn pick_tile(gobs: u32) -> u32 {
    match gobs {
        16.. => 4,
        8.. => 3,
        4.. => 2,
        2.. => 1,
        _ => 0,
    }
}

/// The block size a level of `dim` rows (or slices) is laid out with: level 0's, halved while half of it
/// still holds the level.
fn level_tile(mut shift: u32, unit: u32, dim: u32) -> u32 {
    if shift == 0 {
        return 0;
    }
    let mut x = unit << (shift - 1);
    if x >= dim {
        loop {
            shift -= 1;
            if shift == 0 {
                break;
            }
            x >>= 1;
            if x < dim {
                break;
            }
        }
    }
    shift
}

/// What the target says about the descriptor: dimensions, whether `z` counts layers, and the size.
struct Shape {
    dims: u32,
    layered: bool,
    w: u32,
    h: u32,
    z: u32,
}

fn shape(d: &TexDesc) -> Shape {
    let (dims, layered, h, z) = match d.target {
        TARGET_1D => (1, false, 1, 1),
        TARGET_1D_ARRAY => (1, true, 1, d.height), // the layer count is in `height`
        TARGET_3D => (3, false, d.height, d.depth),
        TARGET_2D_ARRAY | TARGET_2D_MS_ARRAY => (2, true, d.height, d.depth),
        TARGET_CUBEMAP => (2, true, d.height, 6),
        TARGET_CUBEMAP_ARRAY => (2, true, d.height, d.depth), // depth counts layer-faces
        _ => (2, false, d.height, 1),
    };
    Shape { dims, layered, w: d.width, h, z: z.max(1) }
}

fn samples_xy(samples: c_int) -> (u32, u32) {
    match samples {
        2 => (2, 1),
        4 => (2, 2),
        8 => (4, 2),
        _ => (1, 1),
    }
}

fn is_sparse(d: &TexDesc) -> bool {
    d.flags & FLAG_IMAGE_SPARSE != 0 && d.flags & FLAGS_LINEAR == 0 && d.target != TARGET_BUFFER
}

/// Log2 of the tile width in GOBs of a texture packaged in 64 KB tiles (packaged byte 1), with or
/// without the SPARSE flag; 0 for one packed as usual. The game's files hold such levels padded to whole
/// tiles: read packed, every block row after the first is shifted. It changes the level layout only, not
/// the storage alignment or the sparse tile queries.
fn packaged_tile_w(d: &TexDesc) -> u32 {
    let b = (d.pkg_block_h as u32 >> 16) & 0xff;
    if d.pkg_block_h != 0 && b <= 7 && d.flags & FLAGS_LINEAR == 0 && d.target != TARGET_BUFFER { b } else { 0 }
}

/// The block height that shapes a sparse 2D texture's 64 KB tile (the standard tile shape for its block
/// size). The automatic height would shuffle the tiles.
fn sparse_tile_height(bpb: u32) -> Option<u32> {
    match bpb {
        1 => Some(5),
        2 | 4 => Some(4),
        8 | 16 => Some(3),
        _ => None,
    }
}

/// Block height and depth of a sparse 3D texture's tile: Vulkan's standard 3D block shape. Laid out with
/// the automatic 1-GOB height, pre-swizzled tiles land scattered over the volume.
fn sparse3d_tile(bpb: u32) -> Option<(u32, u32)> {
    match bpb {
        1 | 2 => Some((2, 5)),
        4 => Some((2, 4)),
        8 | 16 => Some((1, 4)),
        _ => None,
    }
}

/// GOB columns of a 64 KB tile with blocks of 2^sum GOBs.
fn tile_gobs(sum: u32) -> u32 {
    128u32.checked_shr(sum).unwrap_or(0).max(1)
}

/// What the level walk needs of a descriptor.
struct Walk<'a> {
    d: &'a TexDesc,
    s: Shape,
    bpb: u32,
    bw: u32,
    bh: u32,
}

impl<'a> Walk<'a> {
    fn new(d: &'a TexDesc) -> Walk<'a> {
        let (bpb, bw, bh) = format_block(d.format);
        Walk { d, s: shape(d), bpb, bw, bh }
    }

    /// Level `i` in blocks: bytes per row, rows, slices.
    fn level(&self, i: u32) -> (u32, u32, u32) {
        let (sx, sy) = samples_xy(self.d.samples);
        let row = blocks(mip(self.s.w.wrapping_mul(sx), i), self.bw).wrapping_mul(self.bpb);
        let rows = if self.s.dims >= 2 { blocks(mip(self.s.h.wrapping_mul(sy), i), self.bh) } else { 1 };
        let slices = if self.s.dims >= 3 { mip(self.s.z, i) } else { 1 };
        (row, rows, slices)
    }

    /// The block height that shapes the sparse tiles: the standard one for the block size, or the
    /// texture's own when it has a packaged layout or another block size.
    fn tile_shape_h(&self, tile_h: u32) -> u32 {
        match sparse_tile_height(self.bpb) {
            Some(h) if self.s.dims == 2 && self.d.pkg_block_h == 0 => h,
            _ => tile_h,
        }
    }

    /// Offset of `level` from the start of its layer, and the GOB columns it is laid out with.
    fn to_level(&self, level: u32, tile_h: u32, tile_d: u32) -> (u64, u32) {
        let sh = self.tile_shape_h(tile_h);
        let mut tw = tile_gobs(sh + tile_d);
        // Still in the tiled levels: those at least a tile wide, high and deep. The mip tail after
        // them is packed as usual.
        let mut tiled = is_sparse(self.d) && self.d.pkg_block_h == 0;
        let packaged = packaged_tile_w(self.d);
        if packaged != 0 {
            tw = 1u32.wrapping_shl(packaged);
            tiled = true;
        }
        let mut off = 0u64;
        let mut i = 0;
        loop {
            let (lwb, lh, ld) = self.level(i);
            let th = level_tile(tile_h, 8, lh);
            let td = level_tile(tile_d, 1, ld);
            let mut wg = lwb.wrapping_add(63) / 64;
            let hg = lh.wrapping_add(7) / 8;
            tiled = tiled && lwb >= tw * 64 && lh >= 8 << sh && ld >= 1 << tile_d;
            if tiled {
                wg = wg.wrapping_add(tw - 1) / tw * tw;
            }
            if i == level {
                return (off, wg);
            }
            let ht = (hg + (1 << th) - 1) >> th;
            let dt = (ld + (1 << td) - 1) >> td;
            off = off.wrapping_add((u64::from(wg) * u64::from(ht) * u64::from(dt)) << (9 + th + td));
            i += 1;
        }
    }

    /// Bytes of one layer with all its levels: a sparse texture's whole tiles, a layered texture's
    /// layer aligned to its block.
    fn layer_bytes(&self, tile_h: u32, tile_d: u32) -> u64 {
        let mut ls = self.to_level(self.d.levels.max(1), tile_h, tile_d).0;
        if is_sparse(self.d) {
            ls = (ls + SPARSE_TILE - 1) & !(SPARSE_TILE - 1);
        }
        if self.s.layered {
            let hh = blocks(self.s.h, self.bh);
            let (mut th, mut td) = (tile_h, tile_d);
            while th != 0 && hh <= 8 << (th - 1) {
                th -= 1;
            }
            while td != 0 && self.s.z <= 1 << (td - 1) {
                td -= 1;
            }
            let shift = th + td + 9;
            let g = ls >> shift;
            if ls != g << shift {
                ls = (g + 1) << shift;
            }
        }
        ls
    }

    fn layout(&self) -> TexLayout {
        let (d, s) = (self.d, &self.s);
        let mut o = TexLayout { bpb: self.bpb, layers: if s.layered { s.z } else { 1 }, ..TexLayout::default() };
        if self.bpb == 0 {
            o.align = 512;
            return o;
        }
        if d.target == TARGET_BUFFER {
            o.layer_size = u64::from(self.bpb) * u64::from(d.width);
            o.size = o.layer_size;
            o.align = if self.bpb == 12 { 4 } else { self.bpb };
            return o;
        }
        // LINEAR_RENDER_TARGET is linear by itself.
        if d.flags & FLAGS_LINEAR != 0 {
            o.align = if d.flags & FLAG_LINEAR_RT != 0 { 128 } else { 32 };
            let stride = if d.stride != 0 {
                d.stride
            } else {
                self.bpb.wrapping_mul(blocks(s.w, self.bw)).wrapping_add(o.align - 1) & !(o.align - 1)
            };
            // The driver counts pixel rows, also for block-compressed formats.
            o.layer_size = u64::from(stride) * u64::from(s.h);
            o.size = o.layer_size;
            return o;
        }
        let (mut th, mut td) = (0, 0);
        let (sx, sy) = samples_xy(d.samples);
        let sparse = is_sparse(d);
        if d.pkg_block_h != 0 {
            // A packaged layout takes precedence over the automatic choice.
            let p = (d.pkg_block_h - 1) as u32 & 0xff;
            if s.dims >= 2 {
                th = p & 0xf;
            }
            if s.dims == 3 {
                td = p >> 4;
            }
        } else if s.dims == 2 {
            // A sparse texture at least one tile wide and high takes its tile's block height; a
            // smaller one is all mip tail and keeps the automatic height.
            let tile = sparse_tile_height(self.bpb).filter(|&h| {
                sparse
                    && blocks(s.w.wrapping_mul(sx), self.bw).wrapping_mul(self.bpb) >= tile_gobs(h) * 64
                    && blocks(s.h.wrapping_mul(sy), self.bh) >= 8 << h
            });
            // The automatic height truncates rows × 1.5 / 8 before picking the power of two.
            th = tile.unwrap_or_else(|| pick_tile(blocks(s.h.wrapping_mul(sy), self.bh).wrapping_mul(3) / 16));
        } else if s.dims == 3 {
            let tile = sparse3d_tile(self.bpb).filter(|&(h, deep)| {
                sparse
                    && blocks(s.w, self.bw).wrapping_mul(self.bpb) >= tile_gobs(h + deep) * 64
                    && blocks(s.h, self.bh) >= 8 << h
                    && s.z >= 1 << deep
            });
            (th, td) = tile.unwrap_or_else(|| (0, pick_tile(s.z.wrapping_add(s.z / 2))));
        }
        let mut ls = self.layer_bytes(th, td);
        // MINIMAL_LAYOUT: the automatic block is kept only when the whole layer is no larger than with
        // 1-GOB blocks. Too large a size makes WriteTexels overwrite what follows the texture in the
        // pool. A packaged layout and sparse tiles keep their own.
        if d.flags & FLAG_MINIMAL_LAYOUT != 0 && d.pkg_block_h == 0 && !sparse && (th != 0 || td != 0) {
            let one = self.layer_bytes(0, 0);
            if one != ls {
                (th, td, ls) = (0, 0, one);
            }
        }
        o.tile_h = th;
        o.tile_d = td;
        o.layer_size = ls;
        o.size = if s.layered { ls.wrapping_mul(u64::from(s.z)) } else { ls };
        o.align = if sparse { SPARSE_TILE as u32 } else { 512 };
        o
    }

    /// Neither linear nor a buffer, of a known format.
    fn block_linear(&self) -> bool {
        self.bpb != 0 && self.d.flags & FLAGS_LINEAR == 0 && self.d.target != TARGET_BUFFER
    }
}

pub fn layout(d: &TexDesc) -> TexLayout {
    Walk::new(d).layout()
}

/// Where `level` starts in its layer; 0 for a texture that is not block-linear.
pub fn level_offset(d: &TexDesc, level: u32) -> u64 {
    let w = Walk::new(d);
    if !w.block_linear() {
        return 0;
    }
    let l = w.layout();
    w.to_level(level, l.tile_h, l.tile_d).0
}

/// GOB columns `level` is laid out with: its width in GOBs, padded to whole tiles in a tiled level.
pub fn level_gobs(d: &TexDesc, level: u32) -> u32 {
    let w = Walk::new(d);
    if !w.block_linear() {
        return 0;
    }
    let l = w.layout();
    w.to_level(level, l.tile_h, l.tile_d).1
}

/// Block height and depth (log2 GOBs) `level` uses: they shrink with the level.
pub fn level_tiles(d: &TexDesc, level: u32) -> (u32, u32) {
    let w = Walk::new(d);
    let l = w.layout();
    let (_, rows, slices) = w.level(level);
    (level_tile(l.tile_h, 8, rows), level_tile(l.tile_d, 1, slices))
}

/// A sparse texture's tiled levels (those before the mip tail) and one tile in texels; 0 and no tile for
/// a texture that is not sparse.
pub fn sparse_tiles(d: &TexDesc) -> (u32, [u32; 3]) {
    let w = Walk::new(d);
    if !is_sparse(d) || w.bpb == 0 {
        return (0, [0; 3]);
    }
    let (sx, sy) = samples_xy(d.samples);
    let l = w.layout();
    let sh = w.tile_shape_h(l.tile_h);
    let gw = tile_gobs(sh + l.tile_d);
    let tile = [
        (gw * 64 / w.bpb).wrapping_mul(w.bw) / sx,
        if w.s.dims >= 2 { (8u32 << sh).wrapping_mul(w.bh) / sy } else { 1 },
        if w.s.dims >= 3 { 1 << l.tile_d } else { 1 },
    ];
    let levels = d.levels.max(1);
    let n = (0..levels)
        .find(|&n| {
            let (lwb, lh, ld) = w.level(n);
            lwb < gw * 64 || lh < 8 << sh || ld < 1 << l.tile_d
        })
        .unwrap_or(levels);
    (n, tile)
}

/// A single-layer, single-sample, block-linear 2D texture that is not sparse: its levels are one run.
fn one_run(d: &TexDesc) -> bool {
    d.target == TARGET_2D && d.flags & (FLAGS_LINEAR | FLAG_IMAGE_SPARSE) == 0 && d.samples <= 1 && format_block(d.format).0 != 0
}

/// Where level `lv`'s bytes end in a layer.
fn level_end(d: &TexDesc, lv: u32) -> u64 {
    if lv + 1 < d.levels.max(1) { level_offset(d, lv + 1) } else { layout(d).layer_size }
}

/// Textures over the same pool memory are one storage on the console. `Some(k)` (k ≥ 1) when every level
/// j of `c` is level k + j of `p`, `c`'s storage starting `off` bytes into `p`'s: the same format, texel
/// sizes, offsets, block height, block depth and GOB width, and no more bytes than `p`'s level holds.
pub fn level_of(p: &TexDesc, c: &TexDesc, off: u64) -> Option<u32> {
    if off == 0 || !one_run(p) || !one_run(c) || p.format != c.format {
        return None;
    }
    let (pn, cn) = (p.levels.max(1), c.levels.max(1));
    let mut k = 1;
    while k < pn && level_offset(p, k) < off {
        k += 1;
    }
    if k >= pn || level_offset(p, k) != off || k.wrapping_add(cn) > pn {
        return None;
    }
    for j in 0..cn {
        let pl = k + j;
        if mip(p.width, pl) != mip(c.width, j) || mip(p.height, pl) != mip(c.height, j) {
            return None;
        }
        let po = level_offset(p, pl).wrapping_sub(off);
        let co = level_offset(c, j);
        if po != co || level_end(c, j).wrapping_sub(co) > level_end(p, pl).wrapping_sub(off).wrapping_sub(po) {
            return None;
        }
        if level_tiles(p, pl) != level_tiles(c, j) || level_gobs(p, pl) != level_gobs(c, j) {
            return None;
        }
    }
    Some(k)
}

/// Where level `k` starts in a texture of `c`'s shape 2^k times larger: a candidate parent for
/// [`level_of`] lies that many bytes before `c`'s storage. 0: none.
pub fn parent_off(c: &TexDesc, k: u32) -> u64 {
    if k == 0 || k > 15 || !one_run(c) || u64::from(c.width) << k > 65536 || u64::from(c.height) << k > 65536 {
        return 0;
    }
    let g = TexDesc { width: c.width << k, height: c.height << k, levels: c.levels.max(1) + k, ..*c };
    level_offset(&g, k)
}

/// Texels per row of a texture buffer read as 2D (the shader translator's wrapped 1D fetch).
pub const TBUF_ROW: u32 = 16384;

/// A texture buffer of `n` elements of `bpb` bytes as a linear 2D texture over the same memory: width,
/// height and bytes per row, and whether it can be read so (several rows must lie back to back).
pub fn tbuf_rows(n: u64, bpb: u32, align: u32) -> Option<(u32, u32, u32, bool)> {
    if n == 0 || bpb == 0 {
        return None;
    }
    let align = u64::from(align.max(1));
    let w = n.min(u64::from(TBUF_ROW)) as u32;
    let h = n.wrapping_add(u64::from(TBUF_ROW) - 1) / u64::from(TBUF_ROW);
    let row = (u64::from(w) * u64::from(bpb)).wrapping_add(align - 1) / align * align;
    let whole = h as u32 == 1 || row == u64::from(TBUF_ROW) * u64::from(bpb);
    Some((w, h as u32, row as u32, whole))
}

// ---- the C interface (nvn_tex.h) ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_layout(d: *const TexDesc, o: *mut TexLayout) {
    // SAFETY: the caller's descriptor and result.
    o.write(layout(&*d));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_level_offset(d: *const TexDesc, level: c_uint) -> u64 {
    level_offset(&*d, level)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_level_of(p: *const TexDesc, c: *const TexDesc, off: u64, k: *mut c_uint) -> c_int {
    match level_of(&*p, &*c, off) {
        Some(v) => {
            *k = v;
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_parent_off(c: *const TexDesc, k: c_uint) -> u64 {
    parent_off(&*c, k)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_level_gobs(d: *const TexDesc, level: c_uint) -> u32 {
    level_gobs(&*d, level)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_fmt_bpb(format: c_int, bw: *mut c_int, bh: *mut c_int) -> c_int {
    let (bpb, w, h) = format_block(format);
    if !bw.is_null() {
        *bw = w as c_int;
    }
    if !bh.is_null() {
        *bh = h as c_int;
    }
    bpb as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_sparse_tiles(d: *const TexDesc, tw: *mut u32, th: *mut u32, td: *mut u32) -> c_int {
    let (n, tile) = sparse_tiles(&*d);
    [*tw, *th, *td] = tile;
    n as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tbuf_rows(n: u64, bpb: u32, align: u32, w: *mut u32, h: *mut u32, row: *mut u32) -> c_int {
    match tbuf_rows(n, bpb, align) {
        Some((tw, th, tr, whole)) => {
            (*w, *h, *row) = (tw, th, tr);
            c_int::from(whole)
        }
        None => 0,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn desc(c: [i64; 10]) -> TexDesc {
        let [target, format, flags, samples] = [c[0] as i32, c[1] as i32, c[2] as i32, c[3] as i32];
        let [width, height, depth, levels, stride] = [c[4] as u32, c[5] as u32, c[6] as u32, c[7] as u32, c[8] as u32];
        TexDesc { target, format, flags, samples, width, height, depth, levels, stride, pkg_block_h: c[9] as i32 }
    }

    /// Descriptor, then the C's size, layer size, alignment, layers, block height and depth, offsets of levels 1 and
    /// 2, GOB columns of levels 0 and 1, sparse tiled levels and tile.
    #[rustfmt::skip]
    const LAYOUTS: &[([i64; 10], [u64; 14])] = &[
        ([0, 37, 0, 0, 300, 1, 1, 3, 0, 0], [17408, 17408, 512, 1, 0, 0, 9728, 14848, 19, 10, 0, 0, 0, 0]), // 1D
        ([3, 1, 0, 0, 100, 7, 1, 2, 0, 0], [10752, 1536, 512, 7, 0, 0, 1024, 1536, 2, 1, 0, 0, 0, 0]), // 1D array
        ([1, 37, 0, 0, 1920, 1080, 1, 1, 0, 0], [8847360, 8847360, 512, 1, 4, 0, 8847360, 11304960, 120, 60, 0, 0, 0, 0]), // screen RGBA8
        ([1, 66, 4, 0, 1024, 1024, 1, 11, 0, 4], [701440, 701440, 512, 1, 3, 0, 524288, 655360, 32, 16, 0, 0, 0, 0]), // BC1 packaged
        ([1, 68, 4, 0, 4096, 4096, 1, 13, 0, 5], [22371840, 22371840, 512, 1, 4, 0, 16777216, 20971520, 256, 128, 0, 0, 0, 0]), // BC3 packaged
        ([1, 77, 0, 0, 672, 160, 1, 1, 0, 0], [172032, 172032, 512, 1, 2, 0, 172032, 215040, 42, 21, 0, 0, 0, 0]), // BC7 40 block rows
        ([1, 72, 64, 0, 256, 256, 1, 1, 0, 0], [262144, 262144, 128, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), // linear render target
        ([1, 37, 68, 0, 16, 16, 1, 1, 128, 0], [2048, 2048, 128, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), // linear with stride
        ([1, 66, 16, 0, 100, 30, 1, 1, 0, 0], [6720, 6720, 32, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), // linear block-compressed
        ([2, 41, 0, 0, 32, 32, 32, 1, 0, 0], [262144, 262144, 512, 1, 0, 4, 262144, 294912, 4, 2, 0, 0, 0, 0]), // 3D LUT
        ([2, 37, 0, 0, 32, 32, 32, 3, 0, 19], [151552, 151552, 512, 1, 2, 1, 131072, 147456, 2, 1, 0, 0, 0, 0]), // 3D packaged
        ([2, 80, 32, 0, 512, 256, 368, 1, 0, 0], [48234496, 48234496, 65536, 1, 1, 4, 48234496, 54525952, 32, 16, 1, 64, 64, 16]), // 3D sparse BC6H
        ([2, 66, 32, 0, 512, 256, 368, 2, 0, 0], [27262976, 27262976, 65536, 1, 1, 4, 24117248, 27262976, 16, 8, 2, 128, 64, 16]), // 3D sparse BC1
        ([4, 68, 0, 0, 64, 64, 2, 4, 0, 0], [12288, 6144, 512, 2, 1, 0, 4096, 5120, 4, 2, 0, 0, 0, 0]), // 2D array
        ([8, 77, 512, 0, 512, 512, 1, 10, 0, 0], [2110464, 351744, 512, 6, 0, 0, 262144, 327680, 32, 16, 0, 0, 0, 0]), // cube minimal
        ([9, 37, 0, 0, 64, 64, 18, 3, 0, 0], [442368, 24576, 512, 18, 3, 0, 16384, 20480, 4, 2, 0, 0, 0, 0]), // cube array
        ([5, 37, 0, 4, 1280, 720, 1, 1, 0, 0], [15728640, 15728640, 512, 1, 4, 0, 15728640, 19660800, 160, 80, 0, 0, 0, 0]), // 4x MS
        ([1, 15, 512, 0, 320, 320, 1, 1, 0, 0], [204800, 204800, 512, 1, 0, 0, 204800, 256000, 10, 5, 0, 0, 0, 0]), // minimal layout
        ([1, 139, 32, 0, 1024, 1024, 1, 8, 0, 4], [786432, 786432, 65536, 1, 3, 0, 528384, 708608, 43, 22, 2, 384, 384, 1]), // sparse packaged
        ([1, 125, 4, 0, 1024, 1024, 1, 5, 0, 262148], [912384, 912384, 512, 1, 3, 0, 589824, 851968, 48, 32, 0, 0, 0, 0]), // packaged in tiles
        ([1, 66, 32, 0, 4096, 2048, 1, 12, 0, 0], [5636096, 5636096, 65536, 1, 3, 0, 4194304, 5242880, 128, 64, 4, 512, 256, 1]), // sparse BC1
        ([1, 37, 32, 0, 1350, 270, 1, 3, 0, 0], [3145728, 3145728, 65536, 1, 4, 0, 2162688, 2949120, 88, 48, 2, 128, 128, 1]), // sparse RGBA8
        ([1, 68, 32, 0, 192, 160, 1, 1, 0, 0], [65536, 65536, 65536, 1, 2, 0, 49152, 61440, 12, 6, 0, 256, 256, 1]), // sparse under one tile
        ([10, 34, 0, 0, 1000, 1, 1, 1, 0, 0], [12000, 12000, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), // buffer
        ([1, 0, 0, 0, 64, 64, 1, 1, 0, 0], [0, 0, 512, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), // unknown format
    ];

    #[test]
    fn layouts_are_the_c_ones() {
        for &(c, want) in LAYOUTS {
            let d = desc(c);
            let l = layout(&d);
            let (tiled, tile) = sparse_tiles(&d);
            let got = [
                l.size,
                l.layer_size,
                l.align.into(),
                l.layers.into(),
                l.tile_h.into(),
                l.tile_d.into(),
                level_offset(&d, 1),
                level_offset(&d, 2),
                level_gobs(&d, 0).into(),
                level_gobs(&d, 1).into(),
                tiled.into(),
                tile[0].into(),
                tile[1].into(),
                tile[2].into(),
            ];
            assert_eq!(got, want, "{c:?}");
        }
    }

    #[test]
    fn a_texture_over_another_level_is_found() {
        let p = desc([1, 0x34, 4, 0, 7168, 7168, 1, 4, 0, 0]);
        let c = desc([1, 0x34, 4, 0, 3584, 3584, 1, 1, 0, 0]);
        assert_eq!(parent_off(&c, 1), 205_520_896);
        assert_eq!(level_of(&p, &c, 205_520_896), Some(1));
        assert_eq!(level_of(&p, &c, 205_520_384), None);
        assert_eq!(level_of(&p, &desc([1, 0x25, 4, 0, 3584, 3584, 1, 1, 0, 0]), 205_520_896), None);
    }

    #[test]
    fn texture_buffers_become_rows() {
        assert_eq!(tbuf_rows(100, 4, 64), Some((100, 1, 448, true)));
        assert_eq!(tbuf_rows(16384, 16, 256), Some((16384, 1, 262_144, true)));
        assert_eq!(tbuf_rows(100_000, 4, 64), Some((16384, 7, 65536, true)));
        assert_eq!(tbuf_rows(100_000, 12, 7), Some((16384, 7, 196_609, false)));
        assert_eq!(tbuf_rows(0, 4, 64), None);
    }
}
