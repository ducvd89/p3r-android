//! Level children (`vka_tex.c` 2482-2515): a texture whose storage is levels k.. of a live image's is a
//! child of that image, seeing its VkImage from level k, not an image of its own.
//!
//! Called with the cache's lock held.

use super::cache::Cache;
use super::first;
use super::registry::TexObj;
use super::sys;
use super::whole::Img;
use crate::gfx::tex_layout::{self, TARGET_2D};
use crate::gfx::vka::tex::Fmt;
use std::sync::atomic::Ordering;

/// How far up a parent is looked for: `nvn_tex_parent_off`'s k, 1 to 4.
const MAX_K: u32 = 4;

/// The line's count: the first sixteen.
static N_CHILD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `level_child`: the parent's image seen from level k, or none.
pub fn level_child(c: &mut Cache, t: &TexObj, f: &Fmt) -> *mut Img {
    if t.mem.is_null() || t.d.target != TARGET_2D {
        return std::ptr::null_mut();
    }
    let cn = if t.d.levels != 0 { t.d.levels } else { 1 };
    for k in 1..=MAX_K {
        let off = tex_layout::parent_off(&t.d, k);
        if off == 0 || off > t.mem as u64 {
            continue;
        }
        let pm = (t.mem as u64 - off) as *const u8;
        for p in c.live_at(pm as usize) {
            // SAFETY: p is live in the list.
            if !unsafe { fits(c, p, t, f, k, cn, off) } {
                continue;
            }
            let ch = Cache::img_new();
            // SAFETY: ch is a fresh image and p is a live one.
            unsafe {
                (*ch).serial = t.serial;
                (*ch).mem = t.mem;
                (*ch).d = t.d;
                (*ch).L = t.l;
                (*ch).img = (*p).img;
                (*ch).f = (*p).f;
                (*ch).usage = (*p).usage;
                (*ch).aspect = (*p).aspect;
                (*ch).cflags = (*p).cflags;
                (*ch).nvf = (*p).nvf;
                std::ptr::copy_nonoverlapping((*p).vf.as_ptr(), (*ch).vf.as_mut_ptr(), (*p).vf.len());
                (*ch).fl = (*p).fl;
                (*ch).w = (*p).w;
                (*ch).h = (*p).h;
                (*ch).depth = (*p).depth;
                (*ch).layers = (*p).layers;
                (*ch).levels = (*p).levels;
                (*ch).samples = (*p).samples;
                (*ch).refs = 1;
                (*ch).inited = 1;
                (*ch).gpu_owned = (*p).gpu_owned;
                (*ch).mode = (*p).mode;
                (*ch).pool = (*p).pool;
                (*ch).pgen = (*p).pgen;
                (*ch).pfin = (*p).pfin;
                (*ch).par = p;
                (*ch).lvk = k;
                (*p).refs += 1;
                (*p).nkids += 1;
            }
            if N_CHILD.fetch_add(1, Ordering::Relaxed) < 16 {
                // SAFETY: p and ch are live images.
                unsafe {
                    sys::log(&format!(
                        "texture serial {} {}x{} format {:#x} ({} levels) over level {} of serial {}'s storage ({}x{}, {} levels): that level of its image, not an image of its own",
                        t.serial, t.d.width, t.d.height, t.d.format, cn, k, (*p).serial, (*p).w, (*p).h, (*p).levels
                    ));
                }
            }
            return ch;
        }
    }
    std::ptr::null_mut()
}

/// The parent's reasons for refusal, as `level_child`'s `continue` lists them.
///
/// # Safety
/// `p` is a live image.
unsafe fn fits(_c: &Cache, p: *mut Img, t: &TexObj, f: &Fmt, k: u32, cn: u32, off: u64) -> bool {
    // SAFETY: p is a live image.
    if !(*p).par.is_null()
        || (*p).base != 0
        || !(*p).rs.is_null()
        || (*p).soft != 0
        || (*p).m.z()
        || (*p).is_video != 0
        || (*p).pdead != 0
        || first::pool_dead(p)
        || (*p).f.vk != f.vk
        || (*p).layers != 1
        || (*p).samples != 1
        || k.wrapping_add(cn) > (*p).levels
    {
        return false;
    }
    // SAFETY: p is a live image.
    tex_layout::level_of(&(*p).d, &t.d, off).is_some_and(|kk| kk == k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use crate::gfx::tex_layout::{TexDesc, TexLayout};
    use crate::gfx::vka::tex::Fmt;
    use crate::gfx::vk::VkImage;


    /// A blocked format: only one has a block, so only one can be laid out level by level.
    const FMT: i32 = 0x11;

    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        let mut c = cache::lock();
        c.live = Default::default();
        c.live_gen = 0;
        c
    }

    /// A parent of 128x128 with two levels, over `mem`.
    fn parent(c: &mut Cache, mem: *mut u8) -> *mut Img {
        let p = Cache::img_new();
        // SAFETY: p is the image under test.
        unsafe {
            (*p).f = Fmt { vk: 5, view: 5, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*p).d = TexDesc { target: TARGET_2D, width: 128, height: 128, levels: 2, format: FMT, ..Default::default() };
            (*p).L = TexLayout { size: 128 * 128 * 4, layer_size: 128 * 128 * 4, ..Default::default() };
            (*p).w = 128;
            (*p).h = 128;
            (*p).depth = 1;
            (*p).layers = 1;
            (*p).levels = 2;
            (*p).samples = 1;
            (*p).refs = 1;
            (*p).img = VkImage(9);
            (*p).mem = mem;
            (*p).serial = 7;
        }
        c.live_add(p);
        p
    }

    /// A child's texture: 64x64, one level, over `mem`.
    fn tex(mem: *mut u8) -> TexObj {
        TexObj {
            mem,
            serial: 8,
            d: TexDesc { target: TARGET_2D, width: 64, height: 64, levels: 1, format: FMT, ..Default::default() },
            l: TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, ..Default::default() },
            ..Default::default()
        }
    }

    fn fmt() -> Fmt {
        Fmt { vk: 5, view: 5, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 }
    }

    #[test]
    fn a_level_of_a_live_image_is_a_child_of_it() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let mem = vec![0u8; 128 * 128 * 4].into_boxed_slice();
        let p = parent(&mut c, mem.as_ptr().cast_mut());
        // the child's storage is level 1 of the parent's: that many bytes into it
        let off = tex_layout::parent_off(&tex(mem.as_ptr().cast_mut()).d, 1);
        let t = tex(unsafe { mem.as_ptr().cast_mut().add(off as usize) });
        let ch = level_child(&mut c, &t, &fmt());
        assert!(!ch.is_null());
        // SAFETY: ch and p are the images under test.
        unsafe {
            assert_eq!((*ch).par, p);
            assert_eq!((*ch).lvk, 1);
            assert_eq!((*ch).img, (*p).img);
            assert_eq!((*ch).refs, 1);
            assert_eq!((*ch).inited, 1);
            assert_eq!((*p).refs, 2);
            assert_eq!((*p).nkids, 1);
            assert_eq!((*ch).serial, 8);
            assert_eq!((*ch).mem, t.mem);
        }
        assert!(sys::logs().iter().any(|(_, s)| s.contains("over level 1 of serial 7's storage")));
    }

    #[test]
    fn each_reason_a_parent_is_refused() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let mem = vec![0u8; 128 * 128 * 4].into_boxed_slice();
        let p = parent(&mut c, mem.as_ptr().cast_mut());
        let off = tex_layout::parent_off(&tex(mem.as_ptr().cast_mut()).d, 1);
        let t = tex(unsafe { mem.as_ptr().cast_mut().add(off as usize) });
        let f = fmt();
        // no storage, or not a 2D texture
        assert!(level_child(&mut c, &TexObj { mem: std::ptr::null_mut(), ..t }, &f).is_null());
        assert!(level_child(&mut c, &TexObj { d: TexDesc { target: 3, ..t.d }, ..t }, &f).is_null());
        // the parent is a child itself
        // SAFETY: p is the image under test.
        unsafe { (*p).par = Cache::img_new() };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).par = std::ptr::null_mut(); (*p).base = 1 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).base = 0; (*p).rs = 0x1 as *mut std::ffi::c_void };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).rs = std::ptr::null_mut(); (*p).soft = 1 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).soft = 0; (*p).m.mark_z() };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).m.flags = 0; (*p).is_video = 1 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).is_video = 0; (*p).pdead = 1 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).pdead = 0; (*p).f.vk = 6 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).f.vk = 5; (*p).layers = 2 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).layers = 1; (*p).samples = 2 };
        assert!(level_child(&mut c, &t, &f).is_null());
        // SAFETY: p is the image under test.
        unsafe { (*p).samples = 1; (*p).levels = 1 };
        assert!(level_child(&mut c, &t, &f).is_null()); // k + cn > levels
        // a format that is not the parent's
        assert!(level_child(&mut c, &t, &Fmt { vk: 6, ..f }).is_null());
    }
}