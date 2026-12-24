//! The queued region writes of `vka_tex.c` 3383-3519: what a `WriteTexels` copy leaves for the next
//! prepare, the overlap check that separates two copies of the same texels, and the whole-image fallback
//! that replaces them.
//!
//! Pure logic: the writes are a `Vec` in the cache, the overlap check and the coalescing limit are
//! functions, and [`Seen`] is the check's index. The C's open-addressed texel set becomes a hash set with
//! a multiplying hasher: tens of thousands of copies a frame, and the default hasher is too slow there.

use super::cache::Cache;
use crate::gfx::vka::tex::Img;
use std::hash::{BuildHasherDefault, Hasher};

/// `RW_SMALL`: a copy of this many texels or fewer is kept as texels, not as a rectangle.
pub const SMALL: u64 = 16;

/// `tex_region_write_t`. `z` is always 0 (a region write never goes into depth) and `size` is the data's
/// length.
pub struct Write {
    pub im: *mut Img,
    pub level: u32,
    pub layer: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
    /// The drain recorded its copy: two copies over the same texels need a barrier between them.
    pub copied: bool,
}

/// `reg_write_overlap`: whether two recorded copies write a texel in common. A copy that was not recorded
/// writes nothing, so it overlaps nothing. The sums are i64: a region may start at a large x.
pub fn overlap(a: &Write, b: &Write) -> bool {
    if !a.copied || a.im != b.im || a.level != b.level || a.layer != b.layer {
        return false;
    }
    let (ax, ay, aw, ah) = (a.x as i64, a.y as i64, a.w as i64, a.h as i64);
    let (bx, by, bw, bh) = (b.x as i64, b.y as i64, b.w as i64, b.h as i64);
    ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah
}

/// `rw_coalesce_limit`: above this many pending region writes for one image in one submission, a single
/// whole-image re-upload is cheaper than hundreds of `vkCmdCopyBufferToImage`. Scaled by the storage so a
/// large tile atlas keeps its region copies: about one copy per 16 KiB, at least 64, at most 2048.
pub fn limit(size: u64) -> u32 {
    let mut lim = size >> 14;
    if lim < 64 {
        lim = 64;
    }
    if lim > 2048 {
        lim = 2048;
    }
    lim as u32
}

/// A small copy's texel: the image, its level and layer, and the texel's own coordinates.
type Texel = (usize, u32, u32, i32, i32);

/// A multiplying hasher: the keys are pointers and small integers, and the set is walked tens of thousands
/// of times a frame.
#[derive(Default)]
struct Mul(u64);

impl Hasher for Mul {
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0 ^ x as u64).wrapping_mul(0x100000001b3);
        }
    }
    fn write_usize(&mut self, v: usize) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0x9E3779B97F4A7C15).rotate_left(26);
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0xC2B2AE3D27D4EB4F);
    }
    fn write_i32(&mut self, v: i32) {
        self.write_u32(v as u32);
    }
    fn finish(&self) -> u64 {
        let mut x = self.0;
        x ^= x >> 33;
        x = x.wrapping_mul(0xFF51AFD7ED558CCD);
        x ^ (x >> 33)
    }
}

/// The overlap check's index since the last barrier (`g_rw_set`, `g_rw_large`, `rw_reset`): the texels of
/// the small copies, and the indices of the large ones.
#[derive(Default)]
pub struct Seen {
    set: std::collections::HashSet<Texel, BuildHasherDefault<Mul>>,
    large: Vec<usize>,
}

impl Seen {
    /// `rw_overlaps`: whether copy `i` writes a texel a copy since `since` wrote. A small one is tested
    /// texel by texel against the set and against every large copy; a large one against every copy from
    /// `since` to itself.
    pub fn overlaps(&self, writes: &[Option<Write>], i: usize, since: usize) -> bool {
        // SAFETY: the caller passes an index of `writes`.
        let w = writes[i].as_ref().unwrap();
        if small(w) {
            for y in 0..w.h {
                for x in 0..w.w {
                    if self.set.contains(&(w.im as usize, w.level, w.layer, w.x.wrapping_add(x as i32), w.y.wrapping_add(y as i32))) {
                        return true;
                    }
                }
            }
            for &k in &self.large {
                // SAFETY: the index was pushed by `note` for an entry of `writes`.
                if let Some(o) = writes[k].as_ref() {
                    if overlap(o, w) {
                        return true;
                    }
                }
            }
            return false;
        }
        (since..i).any(|j| writes[j].as_ref().is_some_and(|o| overlap(o, w)))
    }

    /// `rw_note`: copy `i` was recorded.
    pub fn note(&mut self, writes: &[Option<Write>], i: usize) {
        // SAFETY: the caller passes an index of `writes`.
        let w = writes[i].as_ref().unwrap();
        if small(w) {
            for y in 0..w.h {
                for x in 0..w.w {
                    self.set.insert((w.im as usize, w.level, w.layer, w.x.wrapping_add(x as i32), w.y.wrapping_add(y as i32)));
                }
            }
            return;
        }
        self.large.push(i);
    }

    /// `rw_reset`: a barrier separates what came before from what comes after. The set keeps its
    /// allocation: it is made once and cleared every barrier.
    pub fn reset(&mut self) {
        self.set.clear();
        self.large.clear();
    }
}

/// `rw_small`: at most [`SMALL`] texels, in u64 so a wide region cannot wrap.
fn small(w: &Write) -> bool {
    (w.w as u64) * (w.h as u64) <= SMALL
}

/// `rw_cancel_locked`: drop the queued region writes of `im`. With `drop_refs` each entry's reference is
/// given back after the loop, and the last of them may free the image, so `im` is not read again.
pub fn cancel(c: &mut Cache, im: *mut Img, drop_refs: bool) {
    // SAFETY: im is a live image.
    if unsafe { (*im).rw_pend } == 0 {
        return;
    }
    let mut dropped = 0usize;
    for w in c.writes.iter_mut() {
        if w.as_ref().is_some_and(|e| e.im == im) {
            *w = None;
            dropped += 1;
        }
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).rw_pend = 0;
    }
    while c.writes.last().is_some_and(|w| w.is_none()) {
        c.writes.pop();
    }
    if drop_refs {
        for _ in 0..dropped {
            c.unref(im);
        }
    }
}

/// `rw_fallback_whole_locked`: schedule a whole-image upload from guest storage and drop the queued region
/// writes, so the drain cannot overwrite it with older bytes. A level child's storage is its parent's, so
/// the parent is the one re-uploaded and both are cancelled.
///
/// After the first cancel `im` still lives: that cancel only gives back the references of the *parent's*
/// entries, and the child keeps its own reference until the second one.
pub fn fallback_whole(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    let dst = unsafe { if !(*im).par.is_null() { (*im).par } else { im } };
    c.redo_add(dst);
    cancel(c, dst, true);
    if im != dst {
        cancel(c, im, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use super::super::sys;

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    fn w(im: *mut Img, level: u32, layer: u32, x: i32, y: i32, w: u32, h: u32) -> Write {
        Write { im, level, layer, x, y, w, h, data: vec![0; (w as usize) * (h as usize)], copied: true }
    }

    #[test]
    fn overlap_needs_the_same_image_level_and_layer() {
        let a = cache::Cache::img_new();
        let b = cache::Cache::img_new();
        let p = w(a, 0, 0, 0, 0, 4, 4);
        let mut q = w(a, 0, 0, 2, 2, 4, 4);
        assert!(overlap(&p, &q));
        assert!(overlap(&q, &p));
        q.layer = 1;
        assert!(!overlap(&p, &q));
        q.layer = 0;
        q.level = 1;
        assert!(!overlap(&p, &q));
        q.level = 0;
        q.im = b;
        assert!(!overlap(&p, &q));
        q.im = a;
        // disjoint
        q.x = 8;
        assert!(!overlap(&p, &q));
        // touching is not overlapping
        q.x = 4;
        assert!(!overlap(&p, &q));
        // a copy that was not recorded writes nothing: only the first argument's flag is asked, as in the
        // C, and the new copy is the second one
        q.x = 0;
        q.copied = false;
        assert!(!overlap(&q, &p));
        assert!(overlap(&p, &q));
    }

    #[test]
    fn overlap_sums_in_i64() {
        let a = cache::Cache::img_new();
        let p = w(a, 0, 0, i32::MAX - 1, 0, 4, 1);
        let q = w(a, 0, 0, i32::MAX - 3, 0, 4, 1);
        assert!(overlap(&p, &q));
    }

    #[test]
    fn the_limit_is_sixty_four_to_two_thousand_forty_eight() {
        assert_eq!(limit(0), 64);
        assert_eq!(limit(1 << 20), 64); // 1 MiB: exactly the floor
        assert_eq!(limit((1 << 20) - 1), 64);
        assert_eq!(limit(2 << 20), 128); // 2 MiB
        assert_eq!(limit(32 << 20), 2048); // 32 MiB: exactly the cap
        assert_eq!(limit(64 << 20), 2048);
        assert_eq!(limit(1 << 14), 64);
    }

    /// A deterministic xorshift, so a failure names the same writes every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    #[test]
    fn seen_agrees_with_every_pair() {
        let _g = guard();
        let mut c = cache::lock();
        *c = cache::Cache::new();
        let im = cache::Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe { (*im).refs = 1 };
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let mut writes: Vec<Option<Write>> = Vec::new();
        let mut seen = Seen::default();
        for _ in 0..2000 {
            let small = rng.next() % 3 != 0;
            let (cw, ch) = if small {
                let side = 1 + (rng.next() % 4) as u32;
                (side, side)
            } else {
                (5 + (rng.next() % 8) as u32, 5 + (rng.next() % 8) as u32)
            };
            let x = (rng.next() % 12) as i32 - 2;
            let y = (rng.next() % 12) as i32 - 2;
            let layer = (rng.next() % 2) as u32;
            writes.push(Some(w(im, 0, layer, x, y, cw, ch)));
            let i = writes.len() - 1;
            // the plain check: every recorded copy before i
            let mut plain = false;
            for j in 0..i {
                if let Some(o) = writes[j].as_ref() {
                    if overlap(o, writes[i].as_ref().unwrap()) {
                        plain = true;
                        break;
                    }
                }
            }
            assert_eq!(seen.overlaps(&writes, i, 0), plain, "write {i}");
            seen.note(&writes, i);
        }
        // a barrier empties both, and after it only the copies since it count
        seen.reset();
        assert!(!seen.overlaps(&writes, writes.len() - 1, writes.len() - 1));
        let n = writes.len();
        seen.note(&writes, n - 1);
        assert!(!seen.set.is_empty() || !seen.large.is_empty());
    }

    #[test]
    fn a_cancel_leaves_a_hole_and_gives_the_references_back() {
        let _g = guard();
        let mut c = cache::lock();
        *c = cache::Cache::new();
        let im = cache::Cache::img_new();
        let other = cache::Cache::img_new();
        // SAFETY: im and other are the images under test.
        unsafe {
            (*im).refs = 3;
            (*im).rw_pend = 2;
        }
        c.writes.push(Some(w(im, 0, 0, 0, 0, 1, 1)));
        c.writes.push(Some(w(im, 0, 0, 4, 0, 1, 1)));
        c.writes.push(Some(w(other, 0, 0, 8, 0, 1, 1)));
        cancel(&mut c, im, true);
        assert_eq!(c.writes.len(), 3);
        assert!(c.writes[0].is_none() && c.writes[1].is_none());
        assert!(c.writes[2].is_some());
        // SAFETY: im is live: one reference of the third entry is still held by it.
        assert_eq!(unsafe { (*im).rw_pend }, 0);
        // SAFETY: im is live.
        assert_eq!(unsafe { (*im).refs }, 1);
    }

    #[test]
    fn a_cancel_of_nothing_does_nothing() {
        let _g = guard();
        let mut c = cache::lock();
        *c = cache::Cache::new();
        let im = cache::Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe { (*im).refs = 1 };
        c.writes.push(Some(w(im, 0, 0, 0, 0, 1, 1)));
        cancel(&mut c, im, true);
        assert_eq!(c.writes.len(), 1);
        // SAFETY: im is live.
        assert_eq!(unsafe { (*im).refs }, 1);
    }

    #[test]
    fn the_last_reference_of_a_cancel_frees_the_image() {
        let _g = guard();
        let mut c = cache::lock();
        *c = cache::Cache::new();
        let im = cache::Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).refs = 2;
            (*im).rw_pend = 2;
            (*im).img.0 = 5;
        }
        c.writes.push(Some(w(im, 0, 0, 0, 0, 1, 1)));
        c.writes.push(Some(w(im, 0, 0, 1, 0, 1, 1)));
        cancel(&mut c, im, true);
        assert!(c.writes.is_empty()); // both holes were at the end
        sys::run_after(u64::MAX);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 1);
    }

    #[test]
    fn the_fallback_re_uploads_the_parent_and_cancels_both() {
        let _g = guard();
        let mut c = cache::lock();
        *c = cache::Cache::new();
        let p = cache::Cache::img_new();
        let k = cache::Cache::img_new();
        // SAFETY: p and k are the images under test.
        unsafe {
            (*k).refs = 2;
            (*k).par = p;
            (*k).rw_pend = 1;
            (*p).refs = 2;
            (*p).rw_pend = 1;
        }
        c.writes.push(Some(w(p, 0, 0, 0, 0, 1, 1)));
        c.writes.push(Some(w(k, 0, 0, 0, 0, 1, 1)));
        fallback_whole(&mut c, k);
        assert_eq!(c.redo.len(), 1);
        assert_eq!(c.redo[0], p);
        // SAFETY: both are live: each kept its own reference.
        assert_eq!(unsafe { (*p).refs }, 1);
        assert_eq!(unsafe { (*k).refs }, 1);
        // SAFETY: both are live.
        assert_eq!(unsafe { (*p).rw_pend }, 0);
        assert_eq!(unsafe { (*k).rw_pend }, 0);
        assert!(c.writes.is_empty());
        // SAFETY: p is queued.
        assert_eq!(unsafe { (*p).cpu_dirty }, 1);
    }
}
