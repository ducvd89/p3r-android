//! Block-linear textures to linear rows and back.
//!
//! Offsets of levels and layers and each level's block size come from [`super::tex_layout`]; here is only
//! the addressing inside one level. The Switch 2 orders a GOB's 16-byte pieces as
//! x5 y2 x4 y1 y0 from the GOB's start:
//! `(x%64/32)·256 + (y%8/4)·128 + (x%32/16)·64 + (y%4/2)·32 + (y%2)·16 + x%16`.
//! A block is one GOB wide, 2^h GOBs high and 2^d deep (y first, then z inside it); blocks fill the level
//! in x → y → z order.

use super::tex_layout::{self, FLAGS_LINEAR, TARGET_1D, TARGET_1D_ARRAY, TARGET_2D_MS, TARGET_2D_MS_ARRAY, TARGET_3D, TARGET_BUFFER, TexDesc, mip};
use std::ffi::{c_int, c_uint, c_void};
use std::ptr;
use std::sync::atomic::AtomicI32;

/// Read by the compute-shader deswizzle and set at device initialize; this game is a Switch 2 title, so
/// it is always 1 and the code here knows no other order.
#[unsafe(no_mangle)]
pub static nvn_gob_switch2: AtomicI32 = AtomicI32::new(1);

/// Offsets inside a block row of the four 16-byte segments across a GOB (x % 64 = 0, 16, 32, 48).
const KOX: [usize; 4] = [0, 64, 256, 320];
/// Offsets of the eight rows of a GOB.
const KOY: [usize; 8] = [0, 16, 32, 48, 128, 144, 160, 176];

fn gob_offset(x: u32, y: u32) -> u64 {
    u64::from((x % 64 / 32) * 256 + (y % 8 / 4) * 128 + (x % 32 / 16) * 64 + (y % 4 / 2) * 32 + (y % 2) * 16 + x % 16)
}

/// The offset of byte `x` of block row `y` of slice `z` from the start of its level and layer.
/// `row_bytes` is the row as laid out (padded to whole tiles in a tiled level).
pub fn bl_offset(x: u32, y: u32, z: u32, row_bytes: u32, rows: u32, tile_h: u32, tile_d: u32) -> u64 {
    let (bh, bd) = (1u32 << tile_h, 1u32 << tile_d);
    let gobs_x = u64::from(row_bytes.wrapping_add(63) / 64);
    let blocks_y = u64::from(rows.wrapping_add(8 * bh - 1) / (8 * bh));
    let block = 512 * u64::from(bh) * u64::from(bd);
    u64::from(z / bd) * gobs_x * blocks_y * block
        + u64::from(y / (8 * bh)) * gobs_x * block
        + u64::from(x / 64) * block
        + u64::from((z % bd) * bh + (y % (8 * bh)) / 8) * 512
        + gob_offset(x, y)
}

/// One level of one layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geom {
    /// Bytes of a row of blocks, block rows, slices.
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    /// Where the level and layer start in the storage.
    pub base: u64,
    pub tile_h: u32,
    pub tile_d: u32,
    pub bpb: u32,
}

/// `None` for multisampled, buffer and linear textures and for a level or layer it does not have.
pub fn geom(d: &TexDesc, level: u32, layer: u32) -> Option<Geom> {
    if matches!(d.target, TARGET_2D_MS | TARGET_2D_MS_ARRAY | TARGET_BUFFER) || d.flags & FLAGS_LINEAR != 0 || d.samples > 1 {
        return None;
    }
    let (bpb, bw, bh) = tex_layout::format_block(d.format);
    if bpb == 0 || level >= d.levels.max(1) {
        return None;
    }
    let l = tex_layout::layout(d);
    if layer >= l.layers {
        return None;
    }
    let one_d = matches!(d.target, TARGET_1D | TARGET_1D_ARRAY);
    let w = mip(d.width, level);
    let h = if one_d { 1 } else { mip(d.height, level) };
    let (tile_h, tile_d) = tex_layout::level_tiles(d, level);
    Some(Geom {
        row_bytes: (w.wrapping_add(bw - 1) / bw).wrapping_mul(bpb),
        rows: h.wrapping_add(bh - 1) / bh,
        slices: if d.target == TARGET_3D { mip(d.depth.max(1), level) } else { 1 },
        base: u64::from(layer).wrapping_mul(l.layer_size).wrapping_add(tex_layout::level_offset(d, level)),
        tile_h,
        tile_d,
        bpb,
    })
}

/// The row as laid out: padded in a tiled level.
fn laid_row_bytes(d: &TexDesc, level: u32, row_bytes: u32) -> u32 {
    tex_layout::level_gobs(d, level).wrapping_mul(64).max(row_bytes)
}

/// Copies block rows `[y0, y1)` of every slice between the level (at `bl`) and linear rows of `pitch`
/// bytes (at `lin`).
///
/// # Safety
/// `bl` must hold the level as `g` and `laid` describe it, `lin` `slices * rows` rows of `pitch` bytes.
/// Neither may be reached through a reference meanwhile: the game writes guest memory as it likes.
unsafe fn copy_level<const TO_LINEAR: bool>(g: &Geom, laid: u32, bl: *mut u8, lin: *mut u8, pitch: usize, y0: u32, y1: u32) {
    let (th, td) = (g.tile_h, g.tile_d);
    let (bh, bd) = (1u32 << th, 1u32 << td);
    let block = 512usize * bh as usize * bd as usize;
    let gobs_x = (laid as usize + 63) >> 6;
    let blocks_y = (g.rows as usize + 8 * bh as usize - 1) >> (3 + th);
    let full = (g.row_bytes >> 4) as usize;
    let tail = (g.row_bytes & 15) as usize;
    let y1 = g.rows.min(y1);
    let whole_gobs = (g.row_bytes as usize | pitch) & 63 == 0;
    for z in 0..g.slices {
        let zb = (z >> td) as usize * gobs_x * blocks_y * block + (z & (bd - 1)) as usize * bh as usize * 512;
        for y in y0..y1 {
            let in_level =
                (y >> (3 + th)) as usize * gobs_x * block + ((y & (8 * bh - 1)) >> 3) as usize * 512 + KOY[(y & 7) as usize];
            // The row's segment j lies in block column j / 4, at KOX[j % 4] in its GOB.
            let src = bl.add(zb + in_level);
            let row = lin.add((z as usize * g.rows as usize + y as usize) * pitch);
            // Constant 16-byte copies (a copy of a run-time length is a call per segment), a block
            // column's four at a time.
            let segment = |j: usize, a: *mut u8| {
                let b = row.add(j << 4);
                if TO_LINEAR {
                    ptr::copy_nonoverlapping(a, b, 16);
                } else {
                    ptr::copy_nonoverlapping(b, a, 16);
                }
            };
            // Rows of whole GOB widths at an aligned pitch go a block column's four segments at a
            // time, which is faster; other rows are half again slower that way than one segment at
            // a time.
            if whole_gobs {
                for column in 0..full >> 2 {
                    let a = src.add(column * block);
                    for (k, &at) in KOX.iter().enumerate() {
                        segment(column * 4 + k, a.add(at));
                    }
                }
            } else {
                for j in 0..full {
                    segment(j, src.add((j >> 2) * block + KOX[j & 3]));
                }
            }
            // A row whose length is not a multiple of 16 (R8 or RGB at an odd width).
            if tail != 0 {
                let a = src.add((full >> 2) * block + KOX[full & 3]);
                let b = row.add(full << 4);
                if TO_LINEAR {
                    ptr::copy_nonoverlapping(a, b, tail);
                } else {
                    ptr::copy_nonoverlapping(b, a, tail);
                }
            }
        }
    }
}

/// 0, or -1 for a texture [`geom`] refuses or a pitch shorter than a row.
///
/// # Safety
/// `storage` must hold the whole texture; `lin` must hold the level's rows at `pitch`.
unsafe fn copy<const TO_LINEAR: bool>(
    d: &TexDesc,
    level: u32,
    layer: u32,
    storage: *mut u8,
    lin: *mut u8,
    pitch: usize,
    y0: u32,
    y1: u32,
) -> c_int {
    let Some(g) = geom(d, level, layer) else { return -1 };
    if pitch < g.row_bytes as usize {
        return -1;
    }
    copy_level::<TO_LINEAR>(&g, laid_row_bytes(d, level, g.row_bytes), storage.add(g.base as usize), lin, pitch, y0, y1);
    0
}

// ---- the C interface ----

#[unsafe(no_mangle)]
pub extern "C" fn nvn_bl_offset(x: u32, y: u32, z: u32, row_bytes: u32, rows: u32, tile_h: c_uint, tile_d: c_uint) -> u64 {
    bl_offset(x, y, z, row_bytes, rows, tile_h, tile_d)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_deswizzle_geom(
    d: *const TexDesc,
    level: c_uint,
    layer: c_uint,
    row_bytes: *mut u32,
    rows: *mut u32,
    slices: *mut u32,
    base: *mut u64,
    tile_h: *mut c_uint,
    tile_d: *mut c_uint,
    bpb: *mut u32,
) -> c_int {
    let Some(g) = geom(&*d, level, layer) else { return -1 };
    (*row_bytes, *rows, *slices) = (g.row_bytes, g.rows, g.slices);
    (*base, *tile_h, *tile_d, *bpb) = (g.base, g.tile_h, g.tile_d, g.bpb);
    0
}

/// Level `level` of layer `layer` into `dst`, one row of blocks each `pitch` bytes; a 3D level's slices
/// follow each other.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_deswizzle(
    d: *const TexDesc,
    level: c_uint,
    layer: c_uint,
    src: *const c_void,
    dst: *mut c_void,
    pitch: usize,
) -> c_int {
    // SAFETY: the caller's buffers hold the texture and the level; the source is only read.
    copy::<true>(&*d, level, layer, src.cast_mut().cast(), dst.cast(), pitch, 0, u32::MAX)
}

/// The same for block rows `[y0, y1)` of every slice, each at its place in `dst`, so that several threads
/// can decode one level.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_deswizzle_rows(
    d: *const TexDesc,
    level: c_uint,
    layer: c_uint,
    src: *const c_void,
    dst: *mut c_void,
    pitch: usize,
    y0: u32,
    y1: u32,
) -> c_int {
    copy::<true>(&*d, level, layer, src.cast_mut().cast(), dst.cast(), pitch, y0, y1)
}

/// Block rows of a level's slice, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_deswizzle_block_rows(d: *const TexDesc, level: c_uint) -> c_int {
    geom(&*d, level, 0).map_or(-1, |g| g.rows as c_int)
}

/// A level's bands (not 3D): band k is block rows `[k·rows, (k+1)·rows)`, one row of GOB blocks, stored in
/// bytes `[k·bytes, (k+1)·bytes)` from the level's start, so a band's decode reads only those bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_deswizzle_bands(d: *const TexDesc, level: c_uint, band_rows: *mut u32, band_bytes: *mut u64) -> c_int {
    let d = &*d;
    if d.target == TARGET_3D {
        return -1;
    }
    let Some(g) = geom(d, level, 0) else { return -1 };
    *band_rows = 8 << g.tile_h;
    *band_bytes = u64::from(laid_row_bytes(d, level, g.row_bytes).wrapping_add(63) / 64) * (512u64 << g.tile_h);
    0
}

/// The reverse of [`nvn_deswizzle`]: linear rows into the level and layer of the storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_swizzle(
    d: *const TexDesc,
    level: c_uint,
    layer: c_uint,
    src: *const c_void,
    pitch: usize,
    dst: *mut c_void,
) -> c_int {
    // SAFETY: the caller's buffers; the linear source is only read.
    copy::<false>(&*d, level, layer, dst.cast(), src.cast_mut().cast(), pitch, 0, u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::tests::desc;

    /// Descriptor, level, layer, then the FNV-1a of what the C deswizzled and swizzled.
    #[rustfmt::skip]
    #[allow(clippy::type_complexity)]
    const COPIES: &[([i64; 10], u32, u32, u64, u64)] = &[
        ([1, 66, 4, 0, 256, 256, 1, 9, 0, 4], 0, 0, 0x8a12da2e8be54d49, 0x7e08a8b0491bfb2a),
        ([1, 66, 4, 0, 256, 256, 1, 9, 0, 4], 3, 0, 0xa12063eb782ced70, 0x10c57810d8ca1698),
        ([1, 77, 0, 0, 672, 160, 1, 1, 0, 0], 0, 0, 0xcba263978b9d56da, 0xcca3171581bb01c2),
        ([1, 1, 0, 0, 100, 37, 1, 4, 0, 0], 1, 0, 0x8be5ab233a20998e, 0x61a658dfacc35c1f),
        ([4, 37, 0, 0, 100, 37, 3, 3, 0, 0], 1, 2, 0x18a2a19913006911, 0x3d84b31caca39925),
        ([2, 37, 0, 0, 40, 30, 20, 3, 0, 0], 0, 0, 0x5e8d698bbaf680b5, 0x87813b811810250a),
        ([2, 46, 0, 0, 40, 30, 9, 3, 0, 19], 1, 0, 0xc0b8cdf38c968c88, 0xf42a1a32c9b97ae),
        ([8, 68, 0, 0, 64, 64, 1, 4, 0, 0], 0, 5, 0x9e497b18f473a649, 0x90a3e0671e1064d9),
        ([1, 139, 32, 0, 1024, 1024, 1, 8, 0, 4], 2, 0, 0xe78847aed41713d2, 0xadef48a4958d8c2f),
        ([0, 25, 0, 0, 300, 1, 1, 1, 0, 0], 0, 0, 0x672461e0ba02084b, 0x12c835245569ef9b),
    ];

    fn pattern(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed * 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        };
        (0..n).map(|_| next()).collect()
    }

    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
    }

    #[test]
    fn copies_are_the_c_ones() {
        for &(c, level, layer, linear, swizzled) in COPIES {
            let d = desc(c);
            let g = geom(&d, level, layer).unwrap();
            let pitch = g.row_bytes as usize + 5;
            let mut storage = pattern(tex_layout::layout(&d).size as usize, 1);
            let mut out = vec![0xAA; pitch * (g.rows * g.slices) as usize];
            // SAFETY: buffers of the texture's and the level's sizes.
            unsafe {
                assert_eq!(nvn_deswizzle(&d, level, layer, storage.as_ptr().cast(), out.as_mut_ptr().cast(), pitch), 0);
                assert_eq!(fnv(&out), linear, "deswizzle {c:?} {level} {layer}");
                let src = pattern(out.len(), 2);
                assert_eq!(nvn_swizzle(&d, level, layer, src.as_ptr().cast(), pitch, storage.as_mut_ptr().cast()), 0);
                assert_eq!(fnv(&storage), swizzled, "swizzle {c:?} {level} {layer}");
            }
        }
    }

    /// Both loops of the copy (whole GOB widths at an aligned pitch, and any other row) against the
    /// address of each byte.
    #[test]
    fn every_byte_is_at_its_address() {
        // RGBA8 of whole GOB widths, BC1 likewise, R8 and RGB32F with a row tail, a 3D texture.
        for c in [
            [1, 0x25, 0, 0, 64, 40, 1, 1, 0, 0],
            [1, 0x42, 0, 0, 256, 64, 1, 1, 0, 0],
            [1, 0x01, 0, 0, 201, 33, 1, 1, 0, 0],
            [1, 0x22, 0, 0, 43, 20, 1, 1, 0, 0],
            [2, 0x25, 0, 0, 32, 16, 12, 1, 0, 0],
        ] {
            let d = desc(c);
            let g = geom(&d, 0, 0).unwrap();
            let laid = laid_row_bytes(&d, 0, g.row_bytes);
            let storage = pattern(tex_layout::layout(&d).size as usize, 3);
            let row = g.row_bytes as usize;
            for pitch in [row.next_multiple_of(64), row + 5] {
                let mut out = vec![0xAA; pitch * (g.rows * g.slices) as usize];
                // SAFETY: buffers of the texture's and the level's sizes.
                assert_eq!(unsafe { nvn_deswizzle(&d, 0, 0, storage.as_ptr().cast(), out.as_mut_ptr().cast(), pitch) }, 0);
                for (n, &byte) in out.iter().enumerate() {
                    let (line, x) = ((n / pitch) as u32, (n % pitch) as u32);
                    let want = if x < g.row_bytes {
                        storage[bl_offset(x, line % g.rows, line / g.rows, laid, g.rows, g.tile_h, g.tile_d) as usize]
                    } else {
                        0xAA
                    };
                    assert_eq!(byte, want, "{c:?} pitch {pitch} row {line} byte {x}");
                }
                let mut back = storage.clone();
                back.fill(0);
                let mut again = vec![0xAA; out.len()];
                // SAFETY: as above.
                unsafe {
                    nvn_swizzle(&d, 0, 0, out.as_ptr().cast(), pitch, back.as_mut_ptr().cast());
                    nvn_deswizzle(&d, 0, 0, back.as_ptr().cast(), again.as_mut_ptr().cast(), pitch);
                }
                assert_eq!(out, again, "{c:?} pitch {pitch}");
            }
        }
    }

    #[test]
    fn rows_in_parts_give_the_whole() {
        let d = desc([1, 0x42, 4, 0, 256, 256, 1, 9, 0, 4]);
        let storage = pattern(tex_layout::layout(&d).size as usize, 1);
        let (mut whole, mut parts) = (vec![0; 512 * 64], vec![0; 512 * 64]);
        // SAFETY: as above.
        unsafe {
            nvn_deswizzle(&d, 0, 0, storage.as_ptr().cast(), whole.as_mut_ptr().cast(), 512);
            for (a, b) in [(0, 10), (10, 63), (63, 1000)] {
                nvn_deswizzle_rows(&d, 0, 0, storage.as_ptr().cast(), parts.as_mut_ptr().cast(), 512, a, b);
            }
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn a_gob_is_in_the_switch_2_order() {
        for (x, y, at) in [(0, 0, 0), (16, 0, 64), (0, 2, 32), (21, 5, 213), (17, 3, 113), (70, 9, 1558)] {
            assert_eq!(bl_offset(x, y, 0, 128, 32, 1, 0), at, "({x}, {y})");
        }
        // Block row, block column, GOB in the block, place in the GOB.
        assert_eq!(bl_offset(200, 40, 0, 256, 64, 2, 0), 8192 + 6144 + 512 + 8);
        assert_eq!(bl_offset(0, 0, 2, 64, 8, 0, 1), 1024);
    }

    #[test]
    fn refused_textures() {
        assert_eq!(geom(&desc([5, 0x25, 0, 4, 64, 64, 1, 1, 0, 0]), 0, 0), None);
        assert_eq!(geom(&desc([1, 0x25, 0x40, 0, 64, 64, 1, 1, 0, 0]), 0, 0), None);
        assert_eq!(geom(&desc([10, 0x25, 0, 0, 64, 1, 1, 1, 0, 0]), 0, 0), None);
        assert_eq!(geom(&desc([1, 0x25, 0, 0, 64, 64, 1, 1, 0, 0]), 1, 0), None);
        assert_eq!(geom(&desc([1, 0x25, 0, 0, 64, 64, 1, 1, 0, 0]), 0, 1), None);
    }
}
