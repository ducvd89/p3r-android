//! What waits for the next sparse bind batch (`vka_sparse.c`): the tile, opaque and buffer binds made
//! since the last one, in the order they were made.
//!
//! One counter gives every bind its `seq`, and is never reset: it orders the binds of one resource
//! against each other. Before a batch the three lists are sorted by resource, then by where in it, then
//! by `seq`, so that of several binds of one tile only the last is kept — an unbind then a bind, or the
//! reverse, in one batch leaves the tile as the last of them has it.

/// A bind of one tile of an image: `image` is the image's address, the key the batch sorts by,
/// `handle` its VkImage. `mem` 0 with `off` 0 unbinds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub image: usize,
    pub handle: u64,
    pub layer: u32,
    pub level: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub mem: u64,
    pub off: u64,
    pub seq: u64,
}

/// A bind of a whole run of an image's resource (a mip tail): `mem` 0 unbinds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opaque {
    pub image: usize,
    pub handle: u64,
    pub at: u64,
    pub len: u64,
    pub mem: u64,
    pub off: u64,
    pub seq: u64,
}

/// A bind of a run of a sparse buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    pub buf: u64,
    pub at: u64,
    pub len: u64,
    pub mem: u64,
    pub off: u64,
    pub seq: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Pending {
    pub tiles: Vec<Tile>,
    pub opaques: Vec<Opaque>,
    pub buffers: Vec<Buffer>,
    /// The order the binds were made in, one counter for all three lists, never reset.
    pub seq: u64,
}

impl Pending {
    pub fn new() -> Pending {
        Pending::default()
    }

    pub fn push_tile(&mut self, image: usize, handle: u64, layer: u32, level: u32, x: i32, y: i32, w: u32, h: u32, mem: u64, off: u64) {
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        self.tiles.push(Tile { image, handle, layer, level, x, y, w, h, mem, off, seq });
    }

    pub fn push_opaque(&mut self, image: usize, handle: u64, at: u64, len: u64, mem: u64, off: u64) {
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        self.opaques.push(Opaque { image, handle, at, len, mem, off, seq });
    }

    pub fn push_buffer(&mut self, buf: u64, at: u64, len: u64, mem: u64, off: u64) {
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        self.buffers.push(Buffer { buf, at, len, mem, off, seq });
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty() && self.opaques.is_empty() && self.buffers.is_empty()
    }

    /// The binds are dropped, not waited for: they were queued with a batch that has run, or the
    /// device hangs and nothing runs any more. The counter goes on.
    pub fn clear(&mut self) {
        self.tiles.clear();
        self.opaques.clear();
        self.buffers.clear();
    }

    /// An image goes: its pending binds are dropped, the batches that bound into it waited for.
    pub fn drop_image(&mut self, image: usize) {
        self.tiles.retain(|t| t.image != image);
        self.opaques.retain(|o| o.image != image);
    }

    /// Orders the three lists for a batch, and of several binds of one tile keeps only the last.
    pub fn prepare(&mut self) {
        self.tiles.sort_by(|a, b| {
            a.image
                .cmp(&b.image)
                .then(a.layer.cmp(&b.layer))
                .then(a.level.cmp(&b.level))
                .then(a.y.cmp(&b.y))
                .then(a.x.cmp(&b.x))
                .then(a.seq.cmp(&b.seq))
        });
        let mut keep: Vec<Tile> = Vec::with_capacity(self.tiles.len());
        for (i, p) in self.tiles.iter().enumerate() {
            // a later bind of the same tile: the next one in order replaces this one
            if let Some(q) = self.tiles.get(i + 1) {
                if q.image == p.image && q.layer == p.layer && q.level == p.level && q.x == p.x && q.y == p.y {
                    continue;
                }
            }
            keep.push(*p);
        }
        self.tiles = keep;
        self.opaques.sort_by(|a, b| a.image.cmp(&b.image).then(a.seq.cmp(&b.seq)));
        self.buffers.sort_by(|a, b| a.buf.cmp(&b.buf).then(a.seq.cmp(&b.seq)));
    }

    /// After [`Pending::prepare`]: the runs of binds of one resource, in bind order. `key` is the
    /// image's address for the image lists and the buffer's handle for the buffers.
    pub fn groups(&self) -> Groups {
        Groups { tiles: runs(self.tiles.iter().map(|t| t.image)), opaques: runs(self.opaques.iter().map(|o| o.image)), buffers: runs(self.buffers.iter().map(|b| b.buf as usize)) }
    }
}

/// One run of equal keys, from its first bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub key: usize,
    pub first: usize,
    pub len: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    pub tiles: Vec<Group>,
    pub opaques: Vec<Group>,
    pub buffers: Vec<Group>,
}

fn runs<I: Iterator<Item = usize>>(k: I) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for (i, key) in k.enumerate() {
        match out.last_mut() {
            Some(g) if g.key == key => g.len += 1,
            _ => out.push(Group { key, first: i, len: 1 }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(image: usize, seq: u64, layer: u32, level: u32, x: i32, y: i32) -> Tile {
        Tile { image, handle: 7, layer, level, x, y, w: 64, h: 64, mem: 1, off: 2, seq }
    }

    #[test]
    fn one_counter_orders_all_three_lists_and_is_never_reset() {
        let mut p = Pending::new();
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_opaque(1, 7, 0, 64, 1, 0);
        p.push_buffer(9, 0, 64, 1, 0);
        assert_eq!((p.tiles[0].seq, p.opaques[0].seq, p.buffers[0].seq), (0, 1, 2));
        assert_eq!(p.seq, 3);
        p.clear();
        assert!(p.is_empty());
        assert_eq!(p.seq, 3);
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        assert_eq!(p.tiles[0].seq, 3);
    }

    #[test]
    fn of_several_binds_of_one_tile_only_the_last_is_kept() {
        let mut p = Pending::new();
        // an unbind then a bind of the same tile, in the wrong order
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 0, 0);
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 64);
        // and the same tile of another layer, which is another tile
        p.push_tile(1, 7, 1, 0, 0, 0, 64, 64, 2, 0);
        p.prepare();
        assert_eq!(p.tiles.len(), 2);
        assert_eq!(p.tiles[0].layer, 0);
        assert_eq!(p.tiles[0].mem, 1); // the bind, not the unbind before it
        assert_eq!(p.tiles[1].layer, 1);
        // a tile bound twice at different offsets is two tiles
        let mut p = Pending::new();
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_tile(1, 7, 0, 0, 64, 0, 64, 64, 2, 0);
        p.prepare();
        assert_eq!(p.tiles.len(), 2);
    }

    #[test]
    fn the_sorts_are_by_resource_then_where_then_order() {
        let mut p = Pending::new();
        p.push_tile(2, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_tile(1, 7, 0, 1, 0, 0, 64, 64, 1, 0);
        p.push_tile(1, 7, 0, 0, 0, 64, 64, 64, 1, 0);
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_tile(1, 7, 1, 0, 0, 0, 64, 64, 1, 0);
        p.push_opaque(2, 7, 0, 64, 1, 0);
        p.push_opaque(1, 7, 0, 64, 1, 0);
        p.push_buffer(5, 0, 64, 1, 0);
        p.push_buffer(5, 64, 64, 1, 0);
        p.push_buffer(4, 0, 64, 1, 0);
        p.prepare();
        assert_eq!(p.tiles.iter().map(|t| (t.image, t.layer, t.level, t.y, t.x)).collect::<Vec<_>>(), [(1, 0, 0, 0, 0), (1, 0, 0, 64, 0), (1, 0, 1, 0, 0), (1, 1, 0, 0, 0), (2, 0, 0, 0, 0)]);
        assert_eq!(p.opaques.iter().map(|o| o.image).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(p.buffers.iter().map(|b| (b.buf, b.at)).collect::<Vec<_>>(), [(4, 0), (5, 0), (5, 64)]);
        let g = p.groups();
        assert_eq!(g.tiles, vec![Group { key: 1, first: 0, len: 4 }, Group { key: 2, first: 4, len: 1 }]);
        assert_eq!(g.opaques, vec![Group { key: 1, first: 0, len: 1 }, Group { key: 2, first: 1, len: 1 }]);
        assert_eq!(g.buffers, vec![Group { key: 4, first: 0, len: 1 }, Group { key: 5, first: 1, len: 2 }]);
    }

    #[test]
    fn an_image_going_drops_its_binds_and_leaves_the_others() {
        let mut p = Pending::new();
        p.push_tile(1, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_tile(2, 7, 0, 0, 0, 0, 64, 64, 1, 0);
        p.push_opaque(1, 7, 0, 64, 1, 0);
        p.push_buffer(3, 0, 64, 1, 0);
        p.drop_image(1);
        assert_eq!(p.tiles.len(), 1);
        assert_eq!(p.tiles[0].image, 2);
        assert!(p.opaques.is_empty());
        assert_eq!(p.buffers.len(), 1); // a buffer bind is not an image's
        assert!(!p.is_empty());
    }

    #[test]
    fn a_long_run_matches_the_model() {
        let mut p = Pending::new();
        let mut seed = 0xa5a5_1234_u64;
        let mut images: Vec<usize> = vec![];
        for step in 0..20_000u32 {
            match lcg(&mut seed) % 6 {
                0 | 1 => {
                    if images.is_empty() || lcg(&mut seed) % 4 == 0 {
                        images.push(images.len() + 1);
                    }
                    let image = images[(lcg(&mut seed) % images.len() as u64) as usize];
                    let layer = (lcg(&mut seed) % 3) as u32;
                    let level = (lcg(&mut seed) % 4) as u32;
                    let x = (lcg(&mut seed) % 3) as i32 * 64;
                    let y = (lcg(&mut seed) % 3) as i32 * 64;
                    p.push_tile(image, 7, layer, level, x, y, 64, 64, lcg(&mut seed) % 2, 0);
                }
                2 => p.push_opaque(*images.first().unwrap_or(&1), 7, lcg(&mut seed) % 2, 64, 1, 0),
                3 => p.push_buffer(lcg(&mut seed) % 3, lcg(&mut seed) % 2, 64, 1, 0),
                4 if !images.is_empty() => p.drop_image(images[(lcg(&mut seed) % images.len() as u64) as usize]),
                _ => {
                    let before = (p.tiles.len(), p.opaques.len(), p.buffers.len());
                    p.prepare();
                    let model = Model::of(&p);
                    assert_eq!(p.tiles.len(), model.tiles.len(), "step {step} {before:?}");
                    assert_eq!(p.opaques.len(), model.opaques.len(), "step {step}");
                    assert_eq!(p.buffers.len(), model.buffers.len(), "step {step}");
                    for (a, b) in p.tiles.iter().zip(model.tiles.iter()) {
                        assert_eq!(a, b, "step {step}");
                    }
                    for (a, b) in p.opaques.iter().zip(model.opaques.iter()) {
                        assert_eq!(a, b, "step {step}");
                    }
                    for (a, b) in p.buffers.iter().zip(model.buffers.iter()) {
                        assert_eq!(a, b, "step {step}");
                    }
                    assert_eq!(p.groups(), model.groups());
                }
            }
        }
    }

    /// The C's sorts and dedup, written out long-hand over copies of the lists.
    struct Model {
        tiles: Vec<Tile>,
        opaques: Vec<Opaque>,
        buffers: Vec<Buffer>,
    }

    impl Model {
        fn of(p: &Pending) -> Model {
            let mut m = Model { tiles: p.tiles.clone(), opaques: p.opaques.clone(), buffers: p.buffers.clone() };
            m.tiles.sort_by(|a, b| {
                if a.image != b.image {
                    return a.image.cmp(&b.image);
                }
                if a.layer != b.layer {
                    return a.layer.cmp(&b.layer);
                }
                if a.level != b.level {
                    return a.level.cmp(&b.level);
                }
                if a.y != b.y {
                    return a.y.cmp(&b.y);
                }
                if a.x != b.x {
                    return a.x.cmp(&b.x);
                }
                a.seq.cmp(&b.seq)
            });
            let mut keep: Vec<Tile> = vec![];
            // the last bind of a tile is the one with the greatest seq of its tile
            let mut last: std::collections::HashMap<(usize, u32, u32, i32, i32), u64> = std::collections::HashMap::new();
            for t in m.tiles.iter() {
                let k = (t.image, t.layer, t.level, t.x, t.y);
                last.entry(k).and_modify(|s| *s = (*s).max(t.seq)).or_insert(t.seq);
            }
            for t in m.tiles.iter() {
                if last[&(t.image, t.layer, t.level, t.x, t.y)] == t.seq {
                    keep.push(*t);
                }
            }
            m.tiles = keep;
            m.opaques.sort_by(|a, b| if a.image != b.image { a.image.cmp(&b.image) } else { a.seq.cmp(&b.seq) });
            m.buffers.sort_by(|a, b| if a.buf != b.buf { a.buf.cmp(&b.buf) } else { a.seq.cmp(&b.seq) });
            m
        }

        fn groups(&self) -> Groups {
            Groups {
                tiles: self.runs(self.tiles.iter().map(|t| t.image)),
                opaques: self.runs(self.opaques.iter().map(|o| o.image)),
                buffers: self.runs(self.buffers.iter().map(|b| b.buf as usize)),
            }
        }

        fn runs<I: Iterator<Item = usize>>(&self, k: I) -> Vec<Group> {
            let mut out: Vec<Group> = vec![];
            for (i, key) in k.enumerate() {
                let mut found = false;
                for g in out.iter_mut() {
                    if g.key == key {
                        g.len += 1;
                        found = true;
                    }
                }
                if !found {
                    out.push(Group { key, first: i, len: 1 });
                }
            }
            out
        }
    }

    fn lcg(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 11
    }
}