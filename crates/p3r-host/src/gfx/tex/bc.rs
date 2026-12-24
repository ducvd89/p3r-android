//! What the GPU writes into an uncompressed image is copied into the block-compressed one over the same
//! storage (`vka_tex.c` `bc_alias_match`, `bc_sync_queue_rect_locked`, `bc_sync_flush_locked`).
//!
//! The images belong to the caller; this file sees them through [`Side`], so a queue holds the caller's
//! keys and takes a reference of its own only when it queues one.

/// `bc_rect`: one subregion of an image the GPU wrote.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub lv: u32,
    pub l0: u32,
    pub nl: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// An image as the queue and the copy see it: its storage, its format's blocks and its shape.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Side {
    /// Its storage (0: none, so nothing can alias it).
    pub mem: usize,
    /// `compressed`: a block-compressed format, its blocks spanning more than one texel.
    pub compressed: bool,
    pub bpb: u8,
    pub bw: u8,
    pub bh: u8,
    pub w: u32,
    pub h: u32,
    pub levels: u32,
    pub layers: u32,
}

/// How many entries the queue holds: past it the rest are skipped until it drains.
pub const MAX: usize = 64;
/// How many subregions one entry holds; past them the entry is copied whole.
pub const MAX_RECT: usize = 8;
/// How many copy regions one `vkCmdCopyImage` takes.
pub const MAX_REGION: usize = 16;

/// `bc_alias_match` without its `src == dst` test: the caller must not pass one image as both, and two
/// equal sides never match anyway, since the source is uncompressed and the destination compressed.
pub fn matches(src: &Side, dst: &Side) -> bool {
    if src.mem == 0 || src.mem != dst.mem {
        return false;
    }
    if src.compressed || !dst.compressed || src.bpb != dst.bpb {
        return false;
    }
    if src.levels != dst.levels || src.layers != dst.layers {
        return false;
    }
    src.w == blocks(dst.w, dst.bw) && src.h == blocks(dst.h, dst.bh)
}

/// `(n + per - 1) / per`, the 32-bit sums wrapping as the C's do. A block of 0 texels is no block.
fn blocks(n: u32, per: u8) -> u32 {
    let per = u32::from(per);
    if per == 0 {
        return 0;
    }
    n.wrapping_add(per - 1) / per
}

/// A level's size, at least one texel (the C's `w >> lv ? w >> lv : 1`).
fn dim(s: &Side, lv: u32) -> (u32, u32) {
    (s.w.checked_shr(lv).unwrap_or(0).max(1), s.h.checked_shr(lv).unwrap_or(0).max(1))
}

/// Whether an entry's rect covers `rc` whole: a write inside it needs no new entry.
fn covers(e: &Rect, rc: &Rect) -> bool {
    e.lv == rc.lv
        && e.l0 == rc.l0
        && e.nl == rc.nl
        && e.x <= rc.x
        && e.y <= rc.y
        && e.x.wrapping_add(e.w) >= rc.x.wrapping_add(rc.w)
        && e.y.wrapping_add(e.h) >= rc.y.wrapping_add(rc.h)
}

/// One queued image: its rect list, or `full` when the whole image is to be copied.
#[derive(Clone)]
pub struct Ent<K> {
    /// `None`: cancelled (its pool was dropped); the entry stays until the next flush.
    pub im: Option<K>,
    pub full: bool,
    pub r: Vec<Rect>,
}

/// What a flush copies: one region per rect, or one per level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Region {
    pub lv: u32,
    pub l0: u32,
    pub nl: u32,
    /// The source's texel corner and the destination's block corner.
    pub sx: u32,
    pub sy: u32,
    pub dx: u32,
    pub dy: u32,
    pub w: u32,
    pub h: u32,
}

/// `bc_sync_queue_rect_locked`, from its `for`: the caller checks the image first (not compressed, has
/// storage, has references) and takes the reference itself on [`Queued::New`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Queued {
    /// Queued: the caller takes a reference (`src->refs++`).
    New,
    /// Already queued: its rect list grew, or it is now whole.
    Known,
    /// No block-compressed image over the storage: nothing queued.
    NoAlias,
    /// The queue is full: the caller prints the red line once.
    Full,
}

/// The images waiting for a copy into their block-compressed alias, in the order they were queued.
pub struct Queue<K> {
    e: Vec<Ent<K>>,
}

impl<K: Copy + PartialEq> Queue<K> {
    pub fn new() -> Queue<K> {
        Queue { e: Vec::new() }
    }

    /// `has_dst`: whether a block-compressed image of the same storage and shape is live. Asked only for
    /// an image not queued yet, with room in the queue.
    pub fn queue(&mut self, src: K, rc: Option<&Rect>, has_dst: impl FnOnce() -> bool) -> Queued {
        if let Some(i) = self.e.iter().position(|e| e.im == Some(src)) {
            let e = &mut self.e[i];
            let Some(rc) = rc else {
                e.full = true;
                return Queued::Known;
            };
            if e.full {
                return Queued::Known;
            }
            if e.r.iter().any(|x| covers(x, rc)) {
                return Queued::Known;
            }
            if e.r.len() < MAX_RECT {
                e.r.push(*rc);
            } else {
                e.full = true;
            }
            return Queued::Known;
        }
        if self.e.len() >= MAX {
            return Queued::Full;
        }
        if !has_dst() {
            return Queued::NoAlias;
        }
        self.e.push(Ent {
            im: Some(src),
            full: rc.is_none(),
            r: match rc {
                Some(rc) => vec![*rc],
                None => Vec::new(),
            },
        });
        Queued::New
    }

    /// `bc_cancel_locked`: the entry stays with no image, still taking one of the 64 places until the
    /// next flush.
    pub fn cancel(&mut self, im: K) {
        for e in &mut self.e {
            if e.im == Some(im) {
                e.im = None;
            }
        }
    }

    /// Whether anything is queued at all (a cancelled entry counts, as `g_nbc_sync` does).
    pub fn pending(&self) -> bool {
        !self.e.is_empty()
    }

    /// `vka_tex_bc_sync_reads_pending`'s loop: stops at the first entry `f` answers true for.
    pub fn any(&self, mut f: impl FnMut(K) -> bool) -> bool {
        self.e.iter().any(|e| e.im.map_or(false, |k| f(k)))
    }

    /// The entries a flush copies, in order. Those `f` answers true for stay in the queue, in order;
    /// cancelled ones go without being returned. The C asks `f` only when it has ids: pass `|_| false`
    /// otherwise. Every entry returned had its queue reference let go by the caller.
    pub fn take(&mut self, mut f: impl FnMut(K) -> bool) -> Vec<Ent<K>> {
        let mut out = Vec::new();
        let mut keep = Vec::new();
        for e in std::mem::take(&mut self.e) {
            match e.im {
                None => {}
                Some(k) if f(k) => keep.push(e),
                Some(_) => out.push(e),
            }
        }
        self.e = keep;
        out
    }
}

impl<K: Copy + PartialEq> Default for Queue<K> {
    fn default() -> Queue<K> {
        Queue::new()
    }
}

/// The two arms of `bc_sync_flush_locked`: the entry's rects when it is not whole and has some, else
/// every level. At most [`MAX_REGION`]; a rect that does not fit is skipped, a level that does not fit
/// ends the list.
pub fn regions(src: &Side, dst: &Side, full: bool, r: &[Rect]) -> Vec<Region> {
    let mut out = Vec::new();
    if !full && !r.is_empty() {
        for rc in r.iter().take(MAX_REGION) {
            if rc.lv >= src.levels || rc.lv >= dst.levels {
                continue;
            }
            if rc.nl == 0 || rc.l0.wrapping_add(rc.nl) > src.layers || rc.l0.wrapping_add(rc.nl) > dst.layers {
                continue;
            }
            let (sw, sh) = dim(src, rc.lv);
            let (dw, dh) = dim(dst, rc.lv);
            if sw != blocks(dw, dst.bw) || sh != blocks(dh, dst.bh) {
                continue;
            }
            if rc.x >= sw || rc.y >= sh || rc.w == 0 || rc.h == 0 {
                continue;
            }
            let rw = if rc.x.wrapping_add(rc.w) > sw { sw - rc.x } else { rc.w };
            let rh = if rc.y.wrapping_add(rc.h) > sh { sh - rc.y } else { rc.h };
            out.push(Region {
                lv: rc.lv,
                l0: rc.l0,
                nl: rc.nl,
                sx: rc.x,
                sy: rc.y,
                dx: rc.x.wrapping_mul(u32::from(dst.bw)),
                dy: rc.y.wrapping_mul(u32::from(dst.bh)),
                w: rw,
                h: rh,
            });
        }
    } else {
        for lv in 0..src.levels {
            if out.len() == MAX_REGION {
                break;
            }
            let (sw, sh) = dim(src, lv);
            let (dw, dh) = dim(dst, lv);
            if sw != blocks(dw, dst.bw) || sh != blocks(dh, dst.bh) {
                break;
            }
            out.push(Region { lv, l0: 0, nl: src.layers, sx: 0, sy: 0, dx: 0, dy: 0, w: sw, h: sh });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // An uncompressed 4x4 image (bpb 8) over the storage of a 16x16 BC1 image (blocks 4x4, bpb 8).
    fn src() -> Side {
        Side { mem: 0x1000, compressed: false, bpb: 8, bw: 1, bh: 1, w: 4, h: 4, levels: 1, layers: 1 }
    }
    fn dst() -> Side {
        Side { mem: 0x1000, compressed: true, bpb: 8, bw: 4, bh: 4, w: 16, h: 16, levels: 1, layers: 1 }
    }

    #[test]
    fn matches_every_branch() {
        assert!(matches(&src(), &dst()));
        let mut s = src();
        s.mem = 0;
        assert!(!matches(&s, &dst())); // no storage
        s = src();
        s.mem = 0x2000;
        assert!(!matches(&s, &dst())); // another storage
        s = src();
        s.compressed = true;
        assert!(!matches(&s, &dst())); // the source is compressed
        let mut d = dst();
        d.compressed = false;
        assert!(!matches(&src(), &d)); // the destination is not
        d = dst();
        d.bpb = 4;
        assert!(!matches(&src(), &d)); // another texel size
        d = dst();
        d.levels = 2;
        assert!(!matches(&src(), &d));
        d = dst();
        d.layers = 2;
        assert!(!matches(&src(), &d));
        d = dst();
        d.w = 12; // 3 blocks, not 4
        assert!(!matches(&src(), &d));
        d = dst();
        d.h = 20; // 5 blocks, not 4
        assert!(!matches(&src(), &d));
    }

    #[test]
    fn queue_takes_a_reference_only_once() {
        let mut q = Queue::<u32>::new();
        let rc = Rect { lv: 0, l0: 0, nl: 1, x: 0, y: 0, w: 2, h: 2 };
        assert_eq!(q.queue(7, Some(&rc), || false), Queued::NoAlias);
        assert!(!q.pending());
        assert_eq!(q.queue(7, Some(&rc), || true), Queued::New);
        assert!(q.pending());
        // the same rect again: covered, nothing added
        assert_eq!(q.queue(7, Some(&rc), || true), Queued::Known);
        assert_eq!(q.e[0].r.len(), 1);
        // a rect it does not cover: added
        let rc2 = Rect { lv: 0, l0: 0, nl: 1, x: 2, y: 0, w: 2, h: 2 };
        assert_eq!(q.queue(7, Some(&rc2), || true), Queued::Known);
        assert_eq!(q.e[0].r.len(), 2);
        // a whole queue: no more
        assert_eq!(q.queue(7, None, || true), Queued::Known);
        assert!(q.e[0].full);
        assert_eq!(q.queue(8, None, || true), Queued::New);
        assert!(q.e[1].full); // no rect: the whole image
        // another image, no room left for it
        for i in 0..62 {
            assert_eq!(q.queue(100 + i, None, || true), Queued::New);
        }
        assert_eq!(q.e.len(), MAX);
        assert_eq!(q.queue(999, None, || true), Queued::Full);
    }

    #[test]
    fn the_ninth_rect_makes_the_entry_whole() {
        let mut q = Queue::<u32>::new();
        assert_eq!(q.queue(1, Some(&Rect { lv: 0, l0: 0, nl: 1, x: 0, y: 0, w: 2, h: 2 }), || true), Queued::New);
        for k in 1..MAX_RECT {
            let rc = Rect { lv: 0, l0: 0, nl: 1, x: (k as u32) * 2, y: 0, w: 2, h: 2 };
            assert_eq!(q.queue(1, Some(&rc), || true), Queued::Known);
        }
        assert_eq!(q.e[0].r.len(), MAX_RECT);
        let ninth = Rect { lv: 0, l0: 0, nl: 1, x: 100, y: 0, w: 2, h: 2 };
        assert_eq!(q.queue(1, Some(&ninth), || true), Queued::Known);
        assert!(q.e[0].full);
        assert_eq!(q.e[0].r.len(), MAX_RECT);
    }

    #[test]
    fn cancel_keeps_the_place() {
        let mut q = Queue::<u32>::new();
        q.queue(1, None, || true);
        q.queue(2, None, || true);
        q.cancel(1);
        assert!(q.pending());
        assert_eq!(q.e[0].im, None);
        assert_eq!(q.e[1].im, Some(2));
        assert_eq!(q.take(|_| false).len(), 1);
        assert!(q.e.is_empty());
    }

    #[test]
    fn take_keeps_what_it_is_asked_for() {
        let mut q = Queue::<u32>::new();
        q.queue(1, None, || true);
        q.queue(2, None, || true);
        q.queue(3, None, || true);
        let out = q.take(|k| k == 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].im, Some(1));
        assert_eq!(out[1].im, Some(3));
        assert_eq!(q.e.len(), 1);
        assert_eq!(q.e[0].im, Some(2));
        assert!(q.any(|k| k == 2));
        assert!(!q.any(|k| k == 9));
    }

    #[test]
    fn whole_levels_are_copied() {
        let r = regions(&src(), &dst(), true, &[]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0], Region { lv: 0, l0: 0, nl: 1, sx: 0, sy: 0, dx: 0, dy: 0, w: 4, h: 4 });
        // a level whose blocks do not line up ends the list at once
        let mut d = dst();
        d.w = 8; // 2 blocks across, against the source's 4
        assert!(regions(&src(), &d, true, &[]).is_empty());
    }

    #[test]
    fn rects_are_cropped_and_skipped() {
        let mut s = src();
        s.levels = 2;
        s.w = 4;
        s.h = 4;
        let mut d = dst();
        d.levels = 2;
        let r = vec![
            Rect { lv: 0, l0: 0, nl: 1, x: 3, y: 3, w: 4, h: 4 }, // cropped to 1x1
            Rect { lv: 1, l0: 0, nl: 1, x: 0, y: 0, w: 4, h: 4 }, // level 1 is 2x2
            Rect { lv: 2, l0: 0, nl: 1, x: 0, y: 0, w: 1, h: 1 }, // past the levels
            Rect { lv: 0, l0: 0, nl: 0, x: 0, y: 0, w: 1, h: 1 }, // no layers
            Rect { lv: 0, l0: 0, nl: 1, x: 9, y: 0, w: 1, h: 1 }, // past the level
            Rect { lv: 0, l0: 0, nl: 1, x: 0, y: 0, w: 0, h: 1 }, // no width
        ];
        let out = regions(&s, &d, false, &r);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], Region { lv: 0, l0: 0, nl: 1, sx: 3, sy: 3, dx: 12, dy: 12, w: 1, h: 1 });
        assert_eq!(out[1], Region { lv: 1, l0: 0, nl: 1, sx: 0, sy: 0, dx: 0, dy: 0, w: 2, h: 2 });
    }

    #[test]
    fn a_one_by_one_image_at_its_last_level() {
        // 2x2 with two levels: level 1 is 1x1, over an 8x8 BC1 image (2x2 blocks, then 1x1)
        let s = Side { mem: 0x1000, compressed: false, bpb: 8, bw: 1, bh: 1, w: 2, h: 2, levels: 2, layers: 1 };
        let d = Side { mem: 0x1000, compressed: true, bpb: 8, bw: 4, bh: 4, w: 8, h: 8, levels: 2, layers: 1 };
        assert!(matches(&s, &d));
        let r = regions(&s, &d, false, &[Rect { lv: 1, l0: 0, nl: 1, x: 0, y: 0, w: 1, h: 1 }]);
        assert_eq!(r, vec![Region { lv: 1, l0: 0, nl: 1, sx: 0, sy: 0, dx: 0, dy: 0, w: 1, h: 1 }]);
        let whole = regions(&s, &d, true, &[]);
        assert_eq!(whole.len(), 2);
        assert_eq!(whole[0].w, 2);
        assert_eq!(whole[1], Region { lv: 1, l0: 0, nl: 1, sx: 0, sy: 0, dx: 0, dy: 0, w: 1, h: 1 });
    }
}