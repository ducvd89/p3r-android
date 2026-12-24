//! A texture's views (`vka_tex.c` 2729-2765): one VkImageView per image, format, view type, aspect, level
//! range, layer range and swizzle, kept in the image's own list and moved to its front when found.
//!
//! [`image_view`] and [`view`] take the cache's lock themselves.

use super::cache::{self, ViewEnt};
use super::fmt;
use super::relist;
use super::sys;
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::sync::Mutex;

/// The pairs a view was asked for outside the image's format list and not learned: at most 32, and not
/// while the image waits to be remade with it.
static SEEN: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());

/// `image_view`: the view of `im` in `fmt`, made when there is none.
///
/// `strict` answers null instead of falling back to the image's own format, after the lines. `actual`,
/// when given, takes the format the view is made in, a cache hit included.
pub fn image_view(
    im: *mut Img,
    fmt0: VkFormat,
    ty: VkImageViewType,
    asp: VkImageAspectFlags,
    l0: u32,
    nl: u32,
    a0: u32,
    na: u32,
    swz: Option<VkComponentMapping>,
    strict: bool,
    actual: Option<&mut VkFormat>,
) -> VkImageView {
    let swz = swz.unwrap_or_default();
    let mut c = cache::lock();
    let mut fmt = fmt0;
    let listed = {
        // SAFETY: im is a live image.
        let (fl, vk) = unsafe { ((*im).fl, (*im).f.vk) };
        fl.has(vk as u32, fmt as u32) || fmt == fmt::raw_unorm_twin(vk)
    };
    if !listed {
        // A format outside the image's format list: its own format instead, and the pair learned for the
        // images made from now on.
        // SAFETY: im is a live image.
        let learn = unsafe { (*im).f.kind <= 2 && !(*im).f.compressed() };
        let mut learned = false;
        if learn {
            // SAFETY: im is a live image.
            let (vk, w, h) = unsafe {
                (
                    (*im).f.vk,
                    if (*im).rsc != 0 { (*im).d.width } else { (*im).w },
                    if (*im).rsc != 0 { (*im).d.height } else { (*im).h },
                )
            };
            learned = c.learned.learn(vk, fmt, w, h, false);
        }
        if learned {
            // SAFETY: im is a live image.
            let (vk, nf, w, h) = unsafe { ((*im).f.vk, (*im).d.format, (*im).w, (*im).h) };
            sys::log(&format!(
                "image VkFormat {} (NVN {:#x}, {}x{}) asked for a view as VkFormat {}, which its format list does not have: viewed in its own format; learned (images of this format and size made from now on, and in the next runs, take it)",
                vk, nf, w, h, fmt
            ));
        } else {
            let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: im is a live image.
            let vk = unsafe { (*im).f.vk };
            if !g.contains(&(vk, fmt)) && g.len() < 32 && !c.relist_waits(im, fmt as u32) {
                g.push((vk, fmt));
                // SAFETY: im is a live image.
                let (nf, w, h) = unsafe { ((*im).d.format, (*im).w, (*im).h) };
                sys::red(&format!(
                    "image VkFormat {} (NVN {:#x}, {}x{}) asked for a view as VkFormat {}, which its format list does not have: viewed in its own format (an image made before the pair was learned, or the table is full)",
                    vk, nf, w, h, fmt
                ));
            }
        }
        if strict {
            return VkImageView::NULL;
        }
        // SAFETY: im is a live image.
        fmt = unsafe { (*im).f.vk };
    }
    if let Some(a) = actual {
        *a = fmt;
    }
    // Moved to the front when found: an image shared by many textures has a long list, and the draws ask
    // for the same few views again and again.
    // SAFETY: the list's links are ViewEnts made by Box::into_raw, changed only under the cache's lock.
    unsafe {
        let mut prev: *mut ViewEnt = std::ptr::null_mut();
        let mut v = (*im).views as *mut ViewEnt;
        while !v.is_null() {
            let e = &*v;
            if e.f == fmt
                && e.t == ty as i32
                && e.asp == asp
                && e.l0 == l0
                && e.nl == nl
                && e.a0 == a0
                && e.na == na
                && e.swz == [swz.r, swz.g, swz.b, swz.a]
            {
                if !prev.is_null() {
                    (*prev).next = (*v).next;
                    (*v).next = (*im).views as *mut ViewEnt;
                    (*im).views = v.cast();
                }
                return VkImageView((*v).v as u64);
            }
            prev = v;
            v = (*v).next;
        }
    }
    // A view in a format without storage use leaves storage out; a view in another format that has it
    // keeps it.
    // SAFETY: im is a live image.
    let usage = unsafe { (*im).usage };
    let vu = VkImageViewUsageCreateInfo { sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO, pNext: std::ptr::null(), usage: relist::view_usage(usage, sys::feats(fmt)) };
    let ci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        // SAFETY: vu outlives the call below.
        pNext: if vu.usage != usage { (&vu as *const VkImageViewUsageCreateInfo).cast() } else { std::ptr::null() },
        flags: 0,
        image: unsafe { (*im).img },
        viewType: ty,
        format: fmt,
        components: swz,
        subresourceRange: VkImageSubresourceRange { aspectMask: asp, baseMipLevel: l0, levelCount: nl, baseArrayLayer: a0, layerCount: na },
    };
    let (r, view) = sys::create_view(&ci);
    if r != VK_SUCCESS {
        // SAFETY: im is a live image.
        let serial = unsafe { (*im).serial };
        if sys::counted("view-fail", 8) {
            sys::red(&format!(
                "image view of serial {} format {} type {} levels {}+{} layers {}+{}: {}",
                serial, fmt, ty as i32, l0, nl, a0, na, r as i32
            ));
        }
    } else {
        // SAFETY: im is a live image, and the new link hangs off its list.
        unsafe {
            (*im).views = Box::into_raw(Box::new(ViewEnt {
                next: (*im).views as *mut ViewEnt,
                v: view.0 as usize,
                f: fmt,
                t: ty as i32,
                asp,
                l0,
                nl,
                a0,
                na,
                swz: [swz.r, swz.g, swz.b, swz.a],
            }))
            .cast();
        }
    }
    view
}

/// `vka_view`: [`image_view`] without the strictness and without the format it answers.
pub fn view(im: *mut Img, fmt: VkFormat, ty: VkImageViewType, asp: VkImageAspectFlags, l0: u32, nl: u32, a0: u32, na: u32, swz: Option<VkComponentMapping>) -> VkImageView {
    image_view(im, fmt, ty, asp, l0, nl, a0, na, swz, false, None)
}

/// The view list of an image, as [`image_view`] walks it.
pub fn views_of(im: *mut Img) -> *mut ViewEnt {
    // SAFETY: im is a live image.
    unsafe { (*im).views as *mut ViewEnt }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::{self, Cache};
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const VK_RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;
    const VK_R8: VkFormat = VK_FORMAT_R8_UNORM;

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT
    }

    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        sys::set_frame(1);
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.feats.push((VK_RGBA8, feats()));
            m.feats.push((VK_R8, feats()));
            m.feat_default = feats();
            m.views.push((VK_SUCCESS, VkImageView(21)));
        });
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut c = cache::lock();
        c.live = Default::default();
        c.live_gen = 0;
        c.smap = Default::default();
        c
    }

    fn unlock(c: std::sync::MutexGuard<'static, Cache>) {
        drop(c);
    }

    /// An image of one layer and one level, whose format list takes its own format and R8.
    fn img(c: &mut Cache, serial: u64) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = serial;
            (*im).d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, align: 256, layers: 1, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: VK_RGBA8, view: VK_RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).inited = 1;
            (*im).img = VkImage(9);
            (*im).usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT;
            (*im).fl.any = 0;
            (*im).fl.alt = VK_R8 as u32;
            (*im).fl.nx = 0;
        }
        c.live_add(im);
        im
    }

    fn one() -> (VkImageViewType, VkImageAspectFlags) {
        (VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT)
    }

    #[test]
    fn a_view_is_made_and_then_found() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 1);
        let (ty, asp) = one();
        let mut got: VkFormat = 0;
        let v = {
            unlock(c);
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, Some(&mut got))
        };
        assert_eq!(v, VkImageView(21));
        assert_eq!(got, VK_RGBA8);
        let mut c = cache::lock();
        // SAFETY: the view is the image's first and only one.
        let e = views_of(im);
        assert!(!e.is_null());
        // SAFETY: e is the view.
        assert_eq!(unsafe { (*e).v }, 21);
        // SAFETY: e is the view.
        assert_eq!(unsafe { (*e).f }, VK_RGBA8);
        // SAFETY: e is the view.
        assert_eq!(unsafe { (*e).next }, std::ptr::null_mut());
        unlock(c);
        // the second call finds it: no view is made
        let (_, _) = sys::take();
        let v2 = {
            unlock(cache::lock());
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        assert_eq!(v2, VkImageView(21));
        let (events, _) = sys::take();
        assert!(!events.iter().any(|e| e.what == "view"));
    }

    #[test]
    fn a_view_found_in_the_middle_is_moved_to_the_front() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 2);
        let (ty, asp) = one();
        // three views, made in this order
        let _ = {
            unlock(c);
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        let _ = {
            unlock(cache::lock());
            image_view(im, VK_R8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        let _ = {
            unlock(cache::lock());
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        // SAFETY: the image has three views.
        let mut head = unsafe { (*im).views as *mut ViewEnt };
        // SAFETY: head is a view.
        let mid = unsafe { (*head).next };
        assert!(!mid.is_null());
        // the first is asked for again: it moves to the front
        let _ = {
            unlock(cache::lock());
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        let mut c = cache::lock();
        // SAFETY: the image has three views.
        head = unsafe { (*im).views as *mut ViewEnt };
        // SAFETY: head is the view found.
        assert_eq!(unsafe { (*head).f }, VK_RGBA8);
        // SAFETY: head is the view found.
        assert_eq!(unsafe { (*head).next }, mid);
        unlock(c);
    }

    #[test]
    fn a_format_outside_the_list_is_viewed_in_the_image_s_own_and_strict_is_null() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 3);
        let (ty, asp) = one();
        let mut got: VkFormat = 0;
        let v = {
            unlock(c);
            image_view(im, VK_FORMAT_R8G8B8A8_SNORM, ty, asp, 0, 1, 0, 1, None, false, Some(&mut got))
        };
        // the image's own format, and the pair learned
        assert_eq!(v, VkImageView(21));
        assert_eq!(got, VK_RGBA8);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("asked for a view as VkFormat")));
        // strict: null, after the lines
        let v2 = {
            unlock(cache::lock());
            image_view(im, VK_FORMAT_R8G8B8A8_SNORM, ty, asp, 0, 1, 0, 1, None, true, None)
        };
        assert!(v2.is_null());
    }

    #[test]
    fn a_listed_format_needs_no_learning_and_no_line() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 4);
        let (ty, asp) = one();
        // R8 is in the image's format list
        let v = {
            unlock(c);
            image_view(im, VK_R8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        assert_eq!(v, VkImageView(21));
        assert!(sys::logs().iter().all(|(_, s)| !s.contains("asked for a view as VkFormat")));
    }

    #[test]
    fn a_failed_view_is_red_and_nothing_is_cached() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 5);
        let (ty, asp) = one();
        sys::set_make(|m| {
            m.views.clear();
            m.views.push((VK_ERROR_UNKNOWN, VkImageView::NULL));
        });
        let v = {
            unlock(c);
            image_view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None, false, None)
        };
        assert!(v.is_null());
        assert!(sys::logs().iter().any(|(_, s)| s.contains("image view of serial 5")));
        let mut c = cache::lock();
        // SAFETY: nothing was cached.
        assert!(views_of(im).is_null());
        unlock(c);
    }

    #[test]
    fn the_usage_structure_is_chained_only_when_the_usage_differs() {
        let _g = guard();
        let mut c = fresh();
        let (ty, asp) = one();
        // the image's usage is TRANSFER_DST; the view's is that less storage, so it differs and is chained
        let im = img(&mut c, 6);
        let _ = {
            unlock(c);
            view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None)
        };
        let (events, _) = sys::take();
        assert!(events.iter().any(|e| e.what == "view"));
        // an image whose usage is already what the view takes: the structure is not chained, and the view
        // is still made
        let im2 = {
            let mut c = cache::lock();
            img(&mut c, 8)
        };
        let mut c = cache::lock();
        // SAFETY: im2 is the image under test.
        unsafe { (*im2).usage = relist::view_usage(VK_IMAGE_USAGE_TRANSFER_DST_BIT, feats()) };
        unlock(c);
        let _ = {
            unlock(cache::lock());
            view(im2, VK_RGBA8, ty, asp, 0, 1, 0, 1, None)
        };
        let (events, _) = sys::take();
        assert!(events.iter().any(|e| e.what == "view"));
    }

    #[test]
    fn a_view_in_another_layer_range_is_another_view() {
        let _g = guard();
        let mut c = fresh();
        let im = img(&mut c, 7);
        let (ty, asp) = one();
        let a = {
            unlock(c);
            view(im, VK_RGBA8, ty, asp, 0, 1, 0, 1, None)
        };
        let b = {
            unlock(cache::lock());
            view(im, VK_RGBA8, ty, asp, 0, 1, 1, 1, None)
        };
        // another layer range is another view, made beside the first
        assert_ne!(a, b);
        let mut c = cache::lock();
        // SAFETY: the image has two views.
        let head = views_of(im);
        // SAFETY: head is the view made last.
        assert_ne!(unsafe { (*head).next }, std::ptr::null_mut());
        unlock(c);
    }
}