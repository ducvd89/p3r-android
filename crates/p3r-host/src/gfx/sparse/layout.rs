//! The tiles of one sparse image (`vka_sparse.c`, `vks_new`): where each tile of a level sits in the
//! image's slot table, and what the mip tail's binds cover.
//!
//! Levels below `mtfl` (the driver's first mip-tail level, or the last level) are bound tile by tile,
//! layer-major: one run of `ntx * nty` slots per layer, at `lofs[lv]` in it. Levels from `tiled` on are
//! bound whole and have no slots. The mip tail, which NVN packs but Vulkan may still tile, is bound as
//! opaque ranges of the image's resource.

use super::slots::TILE;

/// Levels a layout can hold: the slot tables are indexed by level.
pub const MAX_LEVELS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub w: u32,
    pub h: u32,
    pub tw: u32,
    pub th: u32,
    pub layers: u32,
    /// The first level of the mip tail, or the last level: the levels bound tile by tile end here.
    pub mtfl: u32,
    /// The levels bound tile by tile end here; from here on they are bound whole.
    pub tiled: u32,
    /// Slots one layer's tiles take.
    pub per_layer: u32,
    /// Tiles across and down, per level.
    pub ntx: [u32; MAX_LEVELS],
    pub nty: [u32; MAX_LEVELS],
    /// Where a level's tiles start in a layer's run.
    pub lofs: [u32; MAX_LEVELS],
}

/// `w >> lv`, and 1 when the shift takes the width to 0: a level is never smaller than one texel.
fn dim(w: u32, lv: u32) -> u32 {
    w.checked_shr(lv).unwrap_or(0).max(1)
}

impl Layout {
    /// `None` when more than 16 levels are tiled: the slot tables would not hold them.
    pub fn new(w: u32, h: u32, levels: u32, layers: u32, tw: u32, th: u32, tiled: u32, mip_tail_first_lod: u32) -> Option<Layout> {
        let mtfl = mip_tail_first_lod.min(levels);
        if mtfl > MAX_LEVELS as u32 {
            return None;
        }
        let mut l = Layout { w, h, tw, th, layers, mtfl, tiled: tiled.min(mtfl), per_layer: 0, ntx: [0; MAX_LEVELS], nty: [0; MAX_LEVELS], lofs: [0; MAX_LEVELS] };
        for lv in 0..mtfl {
            let ntx = dim(w, lv).wrapping_add(tw - 1) / tw;
            let nty = dim(h, lv).wrapping_add(th - 1) / th;
            l.ntx[lv as usize] = ntx;
            l.nty[lv as usize] = nty;
            l.lofs[lv as usize] = l.per_layer;
            l.per_layer = l.per_layer.wrapping_add(ntx.wrapping_mul(nty));
        }
        Some(l)
    }

    fn ntx(&self, lv: u32) -> u32 {
        self.ntx.get(lv as usize).copied().unwrap_or(0)
    }
    fn nty(&self, lv: u32) -> u32 {
        self.nty.get(lv as usize).copied().unwrap_or(0)
    }

    /// The slot of the tile of level `lv`, layer `ly` at `(tx, ty)`, in the image's slot table.
    pub fn index(&self, lv: u32, ly: u32, tx: u32, ty: u32) -> usize {
        let lofs = self.lofs.get(lv as usize).copied().unwrap_or(0);
        ly as usize * self.per_layer as usize + lofs as usize + ty as usize * self.ntx(lv) as usize + tx as usize
    }

    /// The tile is one of the image's: its layer and its tile coordinates are in range.
    pub fn inside(&self, lv: u32, ly: u32, tx: u32, ty: u32) -> bool {
        ly < self.layers && tx < self.ntx(lv) && ty < self.nty(lv)
    }

    /// Where the tile is in the level, in texels, cut at the level's edge: x, y, width, height.
    pub fn rect(&self, lv: u32, tx: u32, ty: u32) -> (i32, i32, u32, u32) {
        let (lw, lh) = (dim(self.w, lv), dim(self.h, lv));
        let x = tx.wrapping_mul(self.tw);
        let y = ty.wrapping_mul(self.th);
        let w = if x.wrapping_add(self.tw) <= lw { self.tw } else { lw.wrapping_sub(x) };
        let h = if y.wrapping_add(self.th) <= lh { self.th } else { lh.wrapping_sub(y) };
        (x as i32, y as i32, w, h)
    }
}

/// The mip tail's binds: how many tails there are and how many slots each takes.
#[derive(Clone, Copy, Debug)]
pub struct Tails {
    pub n: u32,
    pub each: u32,
    offset: u64,
    stride: u64,
    size: u64,
}

impl Tails {
    /// The tail of a new image. `size`, `offset` and `stride` are the driver's
    /// `imageMipTailSize/Offset/Stride`; there are tails only while the tiled levels end before the
    /// last level and the tail is not empty, and one for the whole image when the format has a single
    /// mip tail, one a layer otherwise.
    pub fn new(size: u64, single: bool, layers: u32, mtfl: u32, levels: u32, offset: u64, stride: u64) -> Tails {
        let n = if mtfl < levels && size != 0 { if single { 1 } else { layers } } else { 0 };
        Tails { n, each: (size / TILE + u64::from(size % TILE != 0)) as u32, offset, stride, size }
    }

    /// The resource offset and length of slot `j` of tail `t`. The last slot of a tail is short.
    pub fn at(&self, t: u32, j: u32) -> (u64, u64) {
        let at = self.offset.wrapping_add(u64::from(t).wrapping_mul(self.stride)).wrapping_add(u64::from(j) * TILE);
        let len = self.size.wrapping_sub(u64::from(j) * TILE).min(TILE);
        (at, len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_runs_layer_major_and_a_tail_level_has_no_tiles() {
        // 512x256, 4 levels, 2 layers, 256x256 tiles: level 0 is 2x1, level 1 is 1x1
        let l = Layout::new(512, 256, 4, 2, 256, 256, 2, 3).unwrap();
        assert_eq!(l.mtfl, 3);
        assert_eq!(l.tiled, 2);
        assert_eq!((l.ntx[0], l.nty[0]), (2, 1));
        assert_eq!((l.ntx[1], l.nty[1]), (1, 1));
        assert_eq!((l.ntx[2], l.nty[2]), (1, 1));
        assert_eq!(l.per_layer, 4);
        assert_eq!(l.lofs[..3], [0, 2, 3]);
        assert_eq!(l.index(0, 0, 1, 0), 1);
        assert_eq!(l.index(1, 1, 0, 0), 6); // layer 1 starts at per_layer, level 1 at lofs[1]
        assert!(l.inside(0, 1, 1, 0));
        assert!(!l.inside(0, 2, 0, 0));
        assert!(!l.inside(0, 0, 2, 0));
        assert!(!l.inside(3, 0, 0, 0)); // past mtfl: no tiles at all
    }

    #[test]
    fn a_tile_at_the_levels_edge_is_cut() {
        let l = Layout::new(300, 100, 1, 1, 256, 64, 1, 1).unwrap();
        assert_eq!(l.rect(0, 0, 0), (0, 0, 256, 64));
        assert_eq!(l.rect(0, 1, 0), (256, 0, 44, 64)); // 300 - 256
        assert_eq!(l.rect(0, 0, 1), (0, 64, 256, 36)); // 100 - 64
        // a tile past the level wraps as the C's unsigned arithmetic does
        let (x, y, w, h) = l.rect(0, 2, 0);
        assert_eq!((x, w), (512, 300u32.wrapping_sub(512)));
        assert_eq!(y, 0);
        assert_eq!(h, 64);
    }

    #[test]
    fn sixteen_tiled_levels_are_the_last_that_fit() {
        let l = Layout::new(64, 64, 17, 1, 64, 64, 16, 16).unwrap();
        assert_eq!(l.mtfl, 16);
        assert_eq!(l.tiled, 16);
        assert!(Layout::new(64, 64, 17, 1, 64, 64, 16, 17).is_none()); // 17 levels before the tail
        // the tail level is not tiled: mtfl is the last level
        assert_eq!(Layout::new(64, 64, 3, 1, 64, 64, 9, 9).unwrap().tiled, 3);
    }

    #[test]
    fn the_tail_is_one_per_layer_unless_the_format_has_one() {
        let t = Tails::new(200_000, false, 3, 2, 5, 4096, 65536);
        assert_eq!(t.n, 3);
        assert_eq!(t.each, 4); // 200000 / 65536 rounded up
        assert_eq!(t.at(0, 0), (4096, TILE));
        assert_eq!(t.at(2, 3), (4096 + 2 * 65536 + 3 * TILE, 200_000 - 3 * TILE));
        assert_eq!(Tails::new(200_000, true, 3, 2, 5, 0, 0).n, 1);
        assert_eq!(Tails::new(0, false, 3, 2, 5, 0, 0).n, 0); // no tail at all
        assert_eq!(Tails::new(1000, false, 3, 5, 5, 0, 0).n, 0); // the tail starts at the last level
        // a slot past the tail's end: the length wraps as the C's does, and is cut to a tile
        let t = Tails::new(1000, true, 1, 0, 5, 0, 0);
        assert_eq!(t.at(0, 0), (0, 1000)); // the whole tail is one short slot
        assert_eq!(t.at(0, 1), (TILE, TILE));
    }

    #[test]
    fn a_long_run_matches_the_model() {
        let mut seed = 0x9e37_79b9_u64;
        for _ in 0..4000 {
            let w = 1 + (lcg(&mut seed) % 2000) as u32;
            let h = 1 + (lcg(&mut seed) % 2000) as u32;
            let levels = (1 + lcg(&mut seed) % 20) as u32;
            let layers = (1 + lcg(&mut seed) % 4) as u32;
            let tw = [64, 128, 256][(lcg(&mut seed) % 3) as usize];
            let th = [64, 128, 256][(lcg(&mut seed) % 3) as usize];
            let tiled = (lcg(&mut seed) % 20) as u32;
            let mtfl_lod = (lcg(&mut seed) % 20) as u32;
            let l = match Layout::new(w, h, levels, layers, tw, th, tiled, mtfl_lod) {
                Some(l) => l,
                None => {
                    assert!(mtfl_lod.min(levels) > 16);
                    continue;
                }
            };
            // the model: the same tables built by hand, level by level
            let mut per = 0u32;
            for lv in 0..l.mtfl {
                let lw = if lv >= 32 { 1 } else { (w >> lv).max(1) };
                let lh = if lv >= 32 { 1 } else { (h >> lv).max(1) };
                assert_eq!(l.ntx[lv as usize], (lw + tw - 1) / tw);
                assert_eq!(l.nty[lv as usize], (lh + th - 1) / th);
                assert_eq!(l.lofs[lv as usize], per);
                per += l.ntx[lv as usize] * l.nty[lv as usize];
            }
            assert_eq!(l.per_layer, per);
            for _ in 0..40 {
                let lv = (lcg(&mut seed) % 18) as u32;
                let ly = (lcg(&mut seed) % 5) as u32;
                let tx = (lcg(&mut seed) % 12) as u32;
                let ty = (lcg(&mut seed) % 12) as u32;
                let inside = ly < layers && tx < l.ntx(lv) && ty < l.nty(lv);
                assert_eq!(l.inside(lv, ly, tx, ty), inside);
                let lofs = if (lv as usize) < MAX_LEVELS { l.lofs[lv as usize] } else { 0 };
                let ntx = if (lv as usize) < MAX_LEVELS { l.ntx[lv as usize] } else { 0 };
                assert_eq!(l.index(lv, ly, tx, ty), ly as usize * per as usize + lofs as usize + ty as usize * ntx as usize + tx as usize);
                let lw = if lv >= 32 { 1 } else { (w >> lv).max(1) };
                let lh = if lv >= 32 { 1 } else { (h >> lv).max(1) };
                let x = (tx * tw) as i32;
                let y = (ty * th) as i32;
                let rw = if (tx as u64 * tw as u64 + tw as u64) <= lw as u64 { tw } else { (lw as u64).wrapping_sub(tx as u64 * tw as u64) as u32 };
                let rh = if (ty as u64 * th as u64 + th as u64) <= lh as u64 { th } else { (lh as u64).wrapping_sub(ty as u64 * th as u64) as u32 };
                assert_eq!(l.rect(lv, tx, ty), (x, y, rw, rh), "w {w} h {h} lv {lv}");
            }
            let size = lcg(&mut seed) % 300_000;
            let single = lcg(&mut seed) % 2 != 0;
            let offset = lcg(&mut seed) % 1_000_000;
            let stride = lcg(&mut seed) % 1_000_000;
            let t = Tails::new(size, single, layers, l.mtfl, levels, offset, stride);
            assert_eq!(t.n as usize, if l.mtfl < levels && size != 0 { if single { 1 } else { layers as usize } } else { 0 });
            assert_eq!(t.each as usize, (size as usize + TILE as usize - 1) / TILE as usize);
            for _ in 0..6 {
                let t_i = (lcg(&mut seed) % 4) as u32;
                let j = (lcg(&mut seed) % 6) as u32;
                let at = offset + t_i as u64 * stride + j as u64 * TILE;
                let len = if j as u64 * TILE >= size { TILE } else { (size - j as u64 * TILE).min(TILE) };
                assert_eq!(t.at(t_i, j), (at, len));
            }
        }
    }

    fn lcg(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 11
    }
}