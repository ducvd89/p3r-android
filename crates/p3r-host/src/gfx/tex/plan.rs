//! What an upload copies, and through which piece of scratch memory (`vka_tex.c` lines 1262-1560 and
//! 1623-1700, their arithmetic only): the rows of a linear texture, the bands of a block-linear one, the
//! runs of bands one copy takes, the tiles of a sparse residency level. The driver calls, the locks and
//! the dirty tracking come in a later target, which calls this file.

use crate::gfx::tex_layout::{TexDesc, TARGET_3D, TARGET_BUFFER, FLAGS_LINEAR};
use crate::gfx::vk::{VkFormat, VK_FORMAT_ASTC_4x4_UNORM_BLOCK, VK_FORMAT_ASTC_12x12_SRGB_BLOCK};
use crate::gfx::vka::tex::Fmt;

/// A block's width and height in texels, at least one: a format with no blocks has none to divide by.
pub fn blocks(n: u32, per: u8) -> u32 {
    let per = u32::from(per).max(1);
    n.wrapping_add(per - 1) / per
}

/// A level's size: `w >> lv`, at least one texel.
fn dim(w: u32, lv: u32) -> u32 {
    w.checked_shr(lv).unwrap_or(0).max(1)
}

/// The hash of a range of the storage: four sums side by side, 32 bytes at a time, as it is taken of
/// every open image before each submission.
pub fn edge_hash(b: &[u8]) -> u64 {
    const A: u64 = 0x87c37b91114253d5;
    const B: u64 = 0x4cf5ad432745937f;
    const S: u64 = 0x9e3779b97f4a7c15;
    let word = |w: &[u8]| u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
    let mix = |h: u64, w: u64| (h ^ w.wrapping_mul(A)).rotate_left(31).wrapping_mul(B);
    let mut s = [S, S ^ A, S ^ B, S ^ A ^ B];
    let mut wide = b.chunks_exact(32);
    for c in &mut wide {
        s = [mix(s[0], word(&c[..8])), mix(s[1], word(&c[8..16])), mix(s[2], word(&c[16..24])), mix(s[3], word(&c[24..32]))];
    }
    let mut h = s.into_iter().fold(S ^ b.len() as u64, mix);
    let mut rest = wide.remainder().chunks_exact(8);
    for w in &mut rest {
        h = mix(h, word(w));
    }
    for &v in rest.remainder() {
        h = (h ^ u64::from(v)).wrapping_mul(0x100000001b3);
    }
    h ^ (h >> 29)
}

/// The two shared ends of a storage range and the whole pages between them (`img_edges_take`,
/// `img_edges_clean`). An end that is empty has `lo == hi`; its hash is 0 in the C, the caller's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Edges {
    pub head: (usize, usize),
    pub tail: (usize, usize),
    pub inner: Option<(usize, usize)>,
}

pub fn edges(a: usize, len: usize, page: usize) -> Edges {
    let e = a.wrapping_add(len);
    let m = page.wrapping_sub(1);
    let ia = (a.wrapping_add(m)) & !m;
    let ie = e & !m;
    if ie <= ia {
        // no whole page inside: one end holds everything
        Edges { head: (a, e), tail: (0, 0), inner: None }
    } else {
        Edges { head: (a, ia), tail: (ie, e), inner: Some((ia, ie)) }
    }
}

/// One piece of a buffer texture's rows: at most [`TBUF_PIECE`] bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Piece {
    pub y0: u32,
    pub y1: u32,
    pub bytes: usize,
}

/// `tbuf_rows_copy`'s piece size.
pub const TBUF_PIECE: usize = 4 << 20;

/// The rows of a buffer texture's image, in pieces of at most [`TBUF_PIECE`] bytes. `r1` past the
/// image's height is cut to it.
pub fn tbuf_pieces(w: u32, h: u32, bpb: u8, r0: u32, r1: u32) -> Vec<Piece> {
    let pitch = w as usize * u32::from(bpb) as usize;
    let mut step = if pitch != 0 { (TBUF_PIECE / pitch) as u32 } else { 0 };
    if step == 0 {
        step = 1;
    }
    let r1 = r1.min(h);
    let mut out = Vec::new();
    let mut y0 = r0;
    while y0 < r1 {
        let y1 = if y0.wrapping_add(step) < r1 { y0.wrapping_add(step) } else { r1 };
        out.push(Piece { y0, y1, bytes: pitch * (y1 - y0) as usize });
        y0 = y0.wrapping_add(step);
    }
    out
}

/// Where row `y` of a buffer texture's storage is, and how many of its bytes are there: the storage
/// holds exactly the elements, so the part of the last row past the end is zeros.
pub fn tbuf_row(y: u32, pitch: usize, size: usize) -> (usize /* offset */, usize /* bytes that are there */) {
    let o = (y as usize).wrapping_mul(pitch);
    let n = if o < size { (size - o).min(pitch) } else { 0 };
    (o, n)
}

/// The first `if` of `tbuf_update`: whether the whole-row update is worth it at all.
pub fn tbuf_update_ok(full: usize, has_span: bool, sweep: i32) -> bool {
    full >= 16384 && full <= TBUF_PIECE && has_span && sweep > 0
}

/// The buffer offsets of the rectangles `vktr_ranges` gave, and their total: each rounded up to 16
/// bytes. `total >= full` is the caller's test.
pub fn tbuf_pack(r: &[(u32, u32, u32, u32)] /* x y w h */, bpb: u8) -> (Vec<u64> /* buffer offsets */, usize /* total */) {
    let mut off = Vec::with_capacity(r.len());
    let mut total = 0usize;
    for &(_, _, w, h) in r {
        off.push(total as u64);
        let n = (w as usize).wrapping_mul(h as usize).wrapping_mul(u32::from(bpb) as usize);
        total += (n + 15) & !15;
    }
    (off, total)
}

/// The rows of a linear or buffer texture whose pages were written between `lo` and `hi`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rows {
    pub r0: u32,
    pub r1: u32,
    pub pitch: usize,
    pub stride: usize,
    pub bx: u32,
}

/// An image as the row and band plans see it.
#[derive(Clone, Copy)]
pub struct RowsIn<'a> {
    pub d: &'a TexDesc,
    pub f: &'a Fmt,
    /// The image's level 0 size, layers, depth and whether the GPU wrote it.
    pub w: u32,
    pub h: u32,
    pub levels: u32,
    pub layers: u32,
    pub depth: u32,
    pub video: bool,
    /// `im->d.stride`.
    pub im_stride: u32,
}

/// `upload_rows_tracked` up to its first dirty call. `None`: not such a texture, or a stride under the
/// pitch. `r0 >= r1` means ALL rows, not none.
pub fn rows(i: &RowsIn, lo: u64, hi: u64) -> Option<Rows> {
    let tbuf = i.d.target == TARGET_BUFFER;
    if !(i.video || tbuf || i.d.flags & FLAGS_LINEAR != 0) || i.levels > 1 || i.layers > 1 || i.depth > 1 || i.f.kind >= 3 {
        return None;
    }
    let bx = blocks(i.w, i.f.bw);
    let by = blocks(i.h, i.f.bh);
    let pitch = bx as usize * u32::from(i.f.bpb) as usize;
    let st = if tbuf {
        pitch
    } else if i.im_stride != 0 {
        i.im_stride as usize
    } else if i.d.stride != 0 {
        i.d.stride as usize
    } else {
        pitch
    };
    if st < pitch {
        return None;
    }
    // the divisions are 64-bit and the quotient is cut to 32 bits after them
    let mut r0 = (lo / st as u64) as u32;
    let mut r1 = (hi.wrapping_add(st as u64 - 1) / st as u64) as u32;
    if r1 > by {
        r1 = by;
    }
    if r0 >= r1 {
        r0 = 0;
        r1 = by;
    }
    Some(Rows { r0, r1, pitch, stride: st, bx })
}

/// The first `if` of `upload_bands_tracked`: whether the bands are worth it at all.
pub fn bands_ok(i: &RowsIn, vpool: bool, zero_shared: bool, size: u64) -> bool {
    !(vpool || zero_shared || i.video || i.f.kind >= 3 || i.d.target == TARGET_3D || i.d.target == TARGET_BUFFER || i.depth > 1
        || i.d.flags & FLAGS_LINEAR != 0
        || size < (1u64 << 20))
}

/// One level of an image, and its bands: one row of GOB blocks, one range of the storage.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Level {
    pub w: u32,
    pub h: u32,
    pub bx: u32,
    pub by: u32,
    pub pitch: usize,
    /// `band_rows`: block rows a band holds.
    pub rows: u32,
    /// `band_bytes`: storage bytes a band holds, 0 for one band of the whole level.
    pub bytes: u64,
}

/// `w`, `h` are the image's level 0 size; `block_rows` what `nvn_deswizzle_block_rows` said for the
/// texture's level, `bands` what `nvn_deswizzle_bands` gave (`None` when it answered not 0, or for a 3D
/// texture). A level whose block rows are not the format's, or whose bands are not known, is one band.
pub fn level(w: u32, h: u32, lv: u32, f: &Fmt, block_rows: i32, bands: Option<(u32, u64)>) -> Level {
    let sw = dim(w, lv);
    let sh = dim(h, lv);
    let bx = blocks(sw, f.bw);
    let by = blocks(sh, f.bh);
    let mut rows = by;
    let mut bytes = 0u64;
    if block_rows == by as i32 {
        if let Some((br, bb)) = bands {
            rows = br;
            bytes = bb;
        }
    }
    Level { w: sw, h: sh, bx, by, pitch: bx as usize * u32::from(f.bpb) as usize, rows, bytes }
}

impl Level {
    /// How many bands the level has.
    pub fn bands(&self) -> u32 {
        if self.bytes != 0 {
            self.by.wrapping_add(self.rows - 1) / self.rows
        } else {
            1
        }
    }

    /// Band `k` of a layer of `len` bytes: its offset in the layer and its length, 0 past the end.
    pub fn span(&self, k: u32, len: u64) -> (u64 /* offset */, u64 /* length, 0 past the end */) {
        if self.bytes == 0 {
            return (0, len);
        }
        let bo = (k as u64).wrapping_mul(self.bytes);
        if bo >= len {
            return (bo, 0);
        }
        (bo, (len - bo).min(self.bytes))
    }
}

/// A run of bands of one state, copied through one piece of scratch memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub k: u32,
    pub k1: u32,
    /// The bands' state: 0 left alone, 1 zero texels, 2 the page table.
    pub st: u8,
    pub y0: u32,
    pub y1: u32,
}

/// One run of scratch memory.
pub const RUN: usize = 16 << 20;

/// The bands of one state joined while the piece stays at or under `max(RUN, one band)`; runs of state
/// 0 are left out. With `bytes == 0` a run is everything.
pub fn runs(l: &Level, st: &[u8]) -> Vec<Run> {
    let nb = l.bands();
    let maxrun = RUN.max(l.rows as usize * l.pitch);
    let mut out = Vec::new();
    let mut k = 0;
    while k < nb {
        let mut k1 = k + 1;
        let s = *st.get(k as usize).unwrap_or(&0);
        if s == 0 {
            k += 1;
            continue;
        }
        while k1 < nb && (k1 + 1 - k) as usize * l.rows as usize * l.pitch <= maxrun && st.get(k1 as usize) == Some(&s) {
            k1 += 1;
        }
        if l.bytes == 0 {
            k1 = nb;
        }
        out.push(Run {
            k,
            k1,
            st: s,
            y0: k.wrapping_mul(l.rows),
            y1: (k1.wrapping_mul(l.rows)).min(l.by),
        });
        k = k1;
    }
    out
}

/// The texel rows of block rows `[y0, y1)` of a level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Zone {
    pub y0: u32,
    pub y1: u32,
    pub py0: u32,
    /// Up to the level's end.
    pub height: u32,
    /// `bufferImageHeight`: the whole span, past the level's end included.
    pub src_height: u32,
}

pub fn zone(l: &Level, bh: u8, y0: u32, y1: u32) -> Zone {
    let bh = u32::from(bh);
    let py0 = y0.wrapping_mul(bh);
    let py1 = y1.wrapping_mul(bh).min(l.h);
    Zone { y0, y1, py0, height: py1 - py0, src_height: (y1 - y0).wrapping_mul(bh) }
}

/// Half of the zero texel buffer: zeros in the first half, ASTC's zero blocks in the second.
pub const ZHALF: usize = 2 << 20;

/// The pieces block rows `[y0, y1)` take from the zero buffer. `None` when a row is wider than it.
pub fn zero_rows(l: &Level, bh: u8, y0: u32, y1: u32) -> Option<Vec<Zone>> {
    if l.pitch == 0 {
        return None;
    }
    let per = (ZHALF / l.pitch) as u32;
    if per == 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut y = y0;
    while y < y1 {
        let ye = if y.wrapping_add(per) < y1 { y.wrapping_add(per) } else { y1 };
        out.push(zone(l, bh, y, ye));
        y = y.wrapping_add(per);
    }
    Some(out)
}

/// An ASTC format: its all-zero block is a reserved mode, the error colour.
pub fn is_astc(vk: VkFormat) -> bool {
    (VK_FORMAT_ASTC_4x4_UNORM_BLOCK..=VK_FORMAT_ASTC_12x12_SRGB_BLOCK).contains(&vk)
}

/// `k_astc_zero`: a void-extent block of colour (0, 0, 0, 0). The C declares it `[16]` with eight
/// initialisers, so the last eight bytes are zero.
pub const ASTC_ZERO: [u8; 16] = [0xFC, 0xFD, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0];

/// The zeros of unmapped pages as zero texels: every all-zero block becomes ASTC's.
pub fn astc_zero_blocks(p: &mut [u8]) {
    let mut i = 0;
    while i + 16 <= p.len() {
        let mut a = [0u8; 8];
        let mut b = [0u8; 8];
        a.copy_from_slice(&p[i..i + 8]);
        b.copy_from_slice(&p[i + 8..i + 16]);
        if u64::from_le_bytes(a) | u64::from_le_bytes(b) == 0 {
            p[i..i + 16].copy_from_slice(&ASTC_ZERO);
        }
        i += 16;
    }
}

/// Tiles across a level of a sparse residency image.
pub fn tiles_across(w: u32, lv: u32, tw: u32) -> u32 {
    if tw == 0 {
        return 0;
    }
    dim(w, lv).wrapping_add(tw - 1) / tw
}

/// One run of bound tiles in a band: where it is in the staging and what of it to copy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileRun {
    /// From the start of the staging.
    pub off: u64,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// `bufferImageHeight`, rounded up to whole blocks.
    pub src_height: u32,
}

/// `copy_bound` without the driver call (its groups of 32 are the caller's): the runs of bound tiles of
/// bands `[k, k1)`. `is_bound` is asked for the tile that ends a run once, and the loop goes on after
/// it, as the C's `tx = t1 + 1` does.
pub fn bound(l: &Level, f: &Fmt, tw: u32, k: u32, k1: u32, y0: u32, mut is_bound: impl FnMut(u32 /* tx */, u32 /* band */) -> bool) -> Vec<TileRun> {
    let ntx = if tw == 0 { 0 } else { l.w.wrapping_add(tw - 1) / tw };
    let bh = u32::from(f.bh);
    let mut out = Vec::new();
    let mut kk = k;
    while kk < k1 {
        let r0 = kk.wrapping_mul(l.rows);
        let py0 = r0.wrapping_mul(bh);
        if py0 >= l.h {
            break;
        }
        let py1 = r0.wrapping_add(l.rows).wrapping_mul(bh).min(l.h);
        let mut tx = 0u32;
        while tx < ntx {
            let mut t1 = tx;
            while t1 < ntx && is_bound(t1, kk) {
                t1 += 1;
            }
            if t1 != tx {
                let px0 = tx.wrapping_mul(tw);
                let px1 = t1.wrapping_mul(tw).min(l.w);
                out.push(TileRun {
                    off: (r0 - y0) as u64 * l.pitch as u64 + (px0 / f.bw.max(1) as u32) as u64 * u32::from(f.bpb) as u64,
                    x: px0,
                    y: py0,
                    w: px1 - px0,
                    h: py1 - py0,
                    src_height: (py1 - py0).wrapping_add(bh - 1) / bh * bh,
                });
            }
            tx = t1 + 1;
        }
        kk += 1;
    }
    out
}

/// `img_rebase`'s test under which the old image stays: going finer but the address space did not take
/// it, or the same start, levels and residency.
pub fn rebase_kept(im_base: u32, im_levels: u32, im_rs: bool, n_base: u32, n_levels: u32, n_rs: bool, base: u32) -> bool {
    (base < im_base && (n_base >= im_base || (im_rs && !n_rs))) || (n_base == im_base && n_levels == im_levels && n_rs == im_rs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::TARGET_2D;

    // ASTC 8x5: 16 bytes a block, 8 x 5 texels.
    fn astc() -> Fmt {
        Fmt { vk: VK_FORMAT_ASTC_4x4_UNORM_BLOCK + 10, view: 0, kind: 0, srgb: 0, bpb: 16, bw: 8, bh: 5 }
    }
    fn lin() -> Fmt {
        Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 }
    }
    fn desc(target: i32, flags: i32, stride: u32) -> TexDesc {
        TexDesc { target, flags, stride, ..Default::default() }
    }

    #[test]
    fn edge_hash_and_edges() {
        // every byte of every length counts, in its place
        for len in [1usize, 7, 8, 9, 31, 32, 33, 40, 64, 100] {
            let mut b: Vec<u8> = (0..len as u8).collect();
            let h = edge_hash(&b);
            assert_eq!(edge_hash(&b), h);
            assert_ne!(edge_hash(&b[1..]), h);
            for i in 0..len {
                b[i] ^= 0x10;
                assert_ne!(edge_hash(&b), h, "byte {i} of {len}");
                b[i] ^= 0x10;
            }
        }
        let (a, b) = ([[1u8; 8], [2; 8], [3; 8], [4; 8]].concat(), [[2u8; 8], [1; 8], [3; 8], [4; 8]].concat());
        assert_ne!(edge_hash(&a), edge_hash(&b));
        // a page of 4 KiB, a range that starts mid-page: a shared head, one whole page, no tail
        let e = edges(0x1800, 0x2800, 4096);
        assert_eq!(e.head, (0x1800, 0x2000));
        assert_eq!(e.tail, (0x4000, 0x4000));
        assert_eq!(e.inner, Some((0x2000, 0x4000)));
        // a range that starts on a page boundary: the head is empty
        let e1 = edges(0x2000, 0x2000, 4096);
        assert_eq!(e1.head, (0x2000, 0x2000));
        assert_eq!(e1.inner, Some((0x2000, 0x4000)));
        // no whole page inside: one end holds everything
        let e2 = edges(0x1800, 0x100, 4096);
        assert_eq!(e2.head, (0x1800, 0x1900));
        assert_eq!(e2.tail, (0, 0));
        assert_eq!(e2.inner, None);
        // an empty range
        let e3 = edges(0x2000, 0, 4096);
        assert_eq!(e3.head, (0x2000, 0x2000));
        assert_eq!(e3.tail, (0, 0));
    }

    #[test]
    fn tbuf_pieces_split_at_four_mebibytes() {
        // 1 MiB rows (16384 x 64): four a piece
        let p = tbuf_pieces(16384, 10, 64, 0, 10);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], Piece { y0: 0, y1: 4, bytes: 4 * 1024 * 1024 });
        assert_eq!(p[2], Piece { y0: 8, y1: 10, bytes: 2 * 1024 * 1024 });
        // a row wider than a piece: one row a piece
        let p2 = tbuf_pieces(131072, 3, 64, 0, 3);
        assert_eq!(p2.len(), 3);
        assert_eq!(p2[0].bytes, 8 * 1024 * 1024);
        // r1 past the height is cut to it
        assert_eq!(tbuf_pieces(1024, 2, 1, 0, 9).last().unwrap().y1, 2);
        // no rows
        assert!(tbuf_pieces(1024, 4, 1, 4, 4).is_empty());
    }

    #[test]
    fn tbuf_row_is_zeros_past_the_storage() {
        assert_eq!(tbuf_row(0, 16, 48), (0, 16));
        assert_eq!(tbuf_row(2, 16, 40), (32, 8)); // the last row has 8 of its 16 bytes
        assert_eq!(tbuf_row(3, 16, 40), (48, 0));
    }

    #[test]
    fn tbuf_update_and_pack() {
        assert!(tbuf_update_ok(16384, true, 1));
        assert!(!tbuf_update_ok(16383, true, 1));
        assert!(!tbuf_update_ok(TBUF_PIECE + 1, true, 1));
        assert!(!tbuf_update_ok(16384, false, 1));
        assert!(!tbuf_update_ok(16384, true, 0));
        // 3 x 4 x 16 = 192 bytes, already a multiple of 16; then 1 x 1 x 16
        let (off, total) = tbuf_pack(&[(0, 0, 3, 4), (1, 1, 1, 1)], 16);
        assert_eq!(off, vec![0, 192]);
        assert_eq!(total, 192 + 16);
        // a rect that is not a multiple of 16 rounds up
        let (_, total2) = tbuf_pack(&[(0, 0, 1, 1)], 1);
        assert_eq!(total2, 16);
    }

    #[test]
    fn rows_of_a_linear_texture() {
        let f = lin();
        let d = desc(TARGET_2D, FLAGS_LINEAR, 0);
        let i = RowsIn { d: &d, f: &f, w: 64, h: 64, levels: 1, layers: 1, depth: 1, video: false, im_stride: 0 };
        // pitch 64, stride 0: the rows of bytes 100..200 are rows 1 and 2
        let r = rows(&i, 100, 200).unwrap();
        assert_eq!((r.r0, r.r1, r.pitch, r.stride, r.bx), (1, 4, 64, 64, 64));
        // a stride under the pitch: not such a texture
        let d2 = desc(TARGET_2D, FLAGS_LINEAR, 32);
        let i2 = RowsIn { d: &d2, f: &f, ..i };
        assert!(rows(&i2, 0, 10).is_none());
        // lo == hi: all rows
        assert_eq!(rows(&i, 0, 0).unwrap().r1, 64);
        // past the image's rows
        assert_eq!(rows(&i, 0, 100_000).unwrap().r1, 64);
        // not a linear texture, or more than one level
        let d3 = desc(TARGET_2D, 0, 0);
        let i3 = RowsIn { d: &d3, f: &f, ..i };
        assert!(rows(&i3, 0, 10).is_none());
        let i4 = RowsIn { levels: 2, ..i };
        assert!(rows(&i4, 0, 10).is_none());
        // a video texture is taken whatever its flags
        let i5 = RowsIn { video: true, d: &desc(TARGET_2D, 0, 0), ..i };
        assert!(rows(&i5, 0, 10).is_some());
        // a buffer texture's rows are at the pitch, whatever its stride
        let i6 = RowsIn { d: &desc(TARGET_BUFFER, 0, 4096), ..i };
        assert_eq!(rows(&i6, 0, 10).unwrap().stride, 64);
    }

    #[test]
    fn bands_are_refused_for_what_they_cannot_do() {
        let f = lin();
        let d = desc(TARGET_2D, 0, 0);
        let i = RowsIn { d: &d, f: &f, w: 1024, h: 1024, levels: 1, layers: 1, depth: 1, video: false, im_stride: 0 };
        assert!(bands_ok(&i, false, false, 1 << 20));
        assert!(!bands_ok(&i, true, false, 1 << 20));
        assert!(!bands_ok(&i, false, true, 1 << 20));
        assert!(!bands_ok(&i, false, false, (1 << 20) - 1));
        assert!(!bands_ok(&RowsIn { depth: 2, ..i }, false, false, 1 << 20));
        assert!(!bands_ok(&RowsIn { d: &desc(TARGET_3D, 0, 0), ..i }, false, false, 1 << 20));
        assert!(!bands_ok(&RowsIn { d: &desc(TARGET_BUFFER, 0, 0), ..i }, false, false, 1 << 20));
        assert!(!bands_ok(&RowsIn { d: &desc(TARGET_2D, FLAGS_LINEAR, 0), ..i }, false, false, 1 << 20));
    }

    #[test]
    fn an_astc_8x5_of_100_by_33_at_each_level() {
        let f = astc();
        // level 0: 13 x 7 blocks, 208 bytes a row
        let l0 = level(100, 33, 0, &f, 7, None);
        assert_eq!((l0.w, l0.h, l0.bx, l0.by, l0.pitch, l0.rows, l0.bytes), (100, 33, 13, 7, 208, 7, 0));
        assert_eq!(l0.bands(), 1);
        // level 1: 50 x 16, 7 x 4 blocks
        let l1 = level(100, 33, 1, &f, 4, None);
        assert_eq!((l1.w, l1.h, l1.bx, l1.by, l1.pitch), (50, 16, 7, 4, 112));
        // level 5: 3 x 1, one block
        let l5 = level(100, 33, 5, &f, 1, None);
        assert_eq!((l5.w, l5.h, l5.bx, l5.by, l5.pitch), (3, 1, 1, 1, 16));
        // a band of 4 rows of it: two bands, the second of one row
        let l = level(100, 33, 0, &f, 7, Some((4, 832)));
        assert_eq!((l.rows, l.bytes, l.bands()), (4, 832, 2));
        assert_eq!(l.span(0, 1000), (0, 832));
        assert_eq!(l.span(1, 1000), (832, 168));
        assert_eq!(l.span(2, 1000), (1664, 0));
        // block rows the format does not have: one band of the whole level
        let l2 = level(100, 33, 0, &f, 6, Some((4, 832)));
        assert_eq!((l2.rows, l2.bytes, l2.bands()), (7, 0, 1));
    }

    #[test]
    fn a_run_is_cut_at_sixteen_mebibytes() {
        // 1 MiB a band, 40 of them: 16 in a run
        let l = Level { w: 1, h: 40, bx: 1, by: 40, pitch: 1024 * 1024, rows: 1, bytes: 1024 * 1024 };
        let st = vec![2u8; 40];
        let r = runs(&l, &st);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].k, r[0].k1, r[0].st, r[0].y0, r[0].y1), (0, 16, 2, 0, 16));
        assert_eq!((r[1].k, r[1].k1), (16, 32));
        assert_eq!((r[2].k, r[2].k1), (32, 40));
        // a band larger than a run: one band a run, and a state 0 band breaks the runs
        let big = Level { w: 1, h: 4, bx: 1, by: 4, pitch: 20 * 1024 * 1024, rows: 1, bytes: 20 * 1024 * 1024 };
        let r2 = runs(&big, &[2, 2, 0, 2]);
        assert_eq!(r2.len(), 3);
        assert_eq!((r2[0].k, r2[0].k1), (0, 1));
        assert_eq!((r2[1].k, r2[1].k1), (1, 2));
        assert_eq!((r2[2].k, r2[2].k1), (3, 4));
        // state 0 is left out, and a run of one band does not join the next
        let l3 = Level { w: 1, h: 4, bx: 1, by: 4, pitch: 16, rows: 1, bytes: 16 };
        assert_eq!(runs(&l3, &[0, 2, 0, 2]), vec![
            Run { k: 1, k1: 2, st: 2, y0: 1, y1: 2 },
            Run { k: 3, k1: 4, st: 2, y0: 3, y1: 4 },
        ]);
        // no bytes: one band of the whole level, and a run of it
        let whole = Level { w: 1, h: 4, bx: 1, by: 4, pitch: 16, rows: 1, bytes: 0 };
        assert_eq!(whole.bands(), 1);
        assert_eq!(runs(&whole, &[2, 0, 2, 0]), vec![Run { k: 0, k1: 1, st: 2, y0: 0, y1: 1 }]);
    }

    #[test]
    fn zones_and_zero_rows() {
        let f = astc();
        let l = level(100, 33, 0, &f, 7, None);
        let z = zone(&l, 5, 2, 5);
        assert_eq!(z, Zone { y0: 2, y1: 5, py0: 10, height: 15, src_height: 15 });
        // past the level's end: the height stops, the source height does not
        let z2 = zone(&l, 5, 6, 9);
        assert_eq!((z2.py0, z2.height, z2.src_height), (30, 3, 15));
        // a row of 208 bytes: 10129 a piece from the zero buffer
        let zr = zero_rows(&l, 5, 0, 40).unwrap();
        assert_eq!(zr.len(), 1);
        assert_eq!(zr[0].y1, 40);
        // a row wider than the buffer: none
        let wide = Level { w: 1, h: 1, bx: 1, by: 1, pitch: ZHALF + 1, rows: 1, bytes: 0 };
        assert!(zero_rows(&wide, 1, 0, 1).is_none());
    }

    #[test]
    fn astc_zeros() {
        assert!(is_astc(VK_FORMAT_ASTC_4x4_UNORM_BLOCK));
        assert!(is_astc(VK_FORMAT_ASTC_12x12_SRGB_BLOCK));
        assert!(!is_astc(VK_FORMAT_ASTC_4x4_UNORM_BLOCK - 1));
        assert!(!is_astc(0));
        let mut p = [0u8; 32];
        p[16..24].copy_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
        astc_zero_blocks(&mut p);
        assert_eq!(&p[..16], &ASTC_ZERO);
        assert_eq!(&p[16..24], &[1, 0, 0, 0, 0, 0, 0, 0]); // not zero: left alone
        assert_eq!(&p[24..32], &[0; 8]);
    }

    #[test]
    fn tiles_across_and_bound() {
        assert_eq!(tiles_across(100, 0, 64), 2);
        assert_eq!(tiles_across(100, 1, 64), 1); // 50 texels
        assert_eq!(tiles_across(1, 40, 64), 1);
        // 4 tiles of 64 over a 200-wide level, every pattern of bound tiles
        let f = lin();
        let l = Level { w: 200, h: 8, bx: 200, by: 8, pitch: 200, rows: 4, bytes: 0 };
        for mask in 0u32..16 {
            let got = bound(&l, &f, 64, 0, 1, 0, |tx, _| mask & (1 << tx) != 0);
            let mut want = Vec::new();
            let mut tx = 0;
            while tx < 4 {
                let mut t1 = tx;
                while t1 < 4 && mask & (1 << t1) != 0 {
                    t1 += 1;
                }
                if t1 != tx {
                    want.push(TileRun {
                        off: (tx * 64) as u64, // px0 / bw * bpb, from the run's first block row
                        x: tx * 64,
                        y: 0,
                        w: (t1 * 64).min(200) - tx * 64,
                        h: 4,
                        src_height: 4,
                    });
                }
                tx = t1 + 1;
            }
            assert_eq!(got, want, "mask {mask}");
        }
        // the offset is from the run's first block row, and a band past the level's end ends it
        let runs = bound(&l, &f, 64, 1, 3, 4, |_, _| true);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].off, 0);
        let past = bound(&l, &f, 64, 2, 4, 0, |_, _| true);
        assert!(past.is_empty()); // py0 = 8 >= h
    }

    #[test]
    fn rebase_keeps_what_it_must() {
        // going finer, refused: stays
        assert!(rebase_kept(2, 4, false, 2, 4, false, 1));
        // going finer, and the residency image was refused: stays
        assert!(rebase_kept(2, 4, true, 3, 4, false, 1));
        // going finer, taken: swapped
        assert!(!rebase_kept(2, 4, false, 1, 8, false, 1));
        // the same start, levels and residency: stays
        assert!(rebase_kept(2, 4, false, 2, 4, false, 2));
        // the same start, more levels: swapped
        assert!(!rebase_kept(2, 4, false, 2, 8, false, 2));
        // the same start, another residency: swapped
        assert!(!rebase_kept(2, 4, true, 2, 4, false, 2));
        // a coarser start: swapped
        assert!(!rebase_kept(2, 4, false, 3, 2, false, 3));
    }
}