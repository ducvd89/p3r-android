//! A texture's image, found or made (`vka_tex.c` 2517-2663), the holds around it (2664-2690) and the
//! finalized pool's sweep (2691-2726).
//!
//! [`get`], [`get_src`], [`acquire`], [`acquire_tex`], [`drop_im`], [`add_ref`] and [`drop_pool`] take the
//! cache's lock themselves; [`same_shape`] is called with it held.

use super::cache::{self, Cache};
use super::child;
use super::first::{self, Use};
use super::fmt;
use super::make::{self, Src, Want};
use super::mode::Mode;
use super::own;
use super::prune;
use super::registry::TexObj;
use super::shape::{self, Shape, Share};
use super::sync;
use super::sys;
use super::writes::Step;
use super::bc;
use crate::gfx::tex_layout::TARGET_3D;
use crate::gfx::vka::tex::{Fmt, Img};
use crate::gfx::vk::*;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// NVN texture flags (`vka_tex.c` compares them by number).
const F_IMAGE: i32 = 0x4;
const F_LINEAR: i32 = 0x10;

/// The stride a video texture with no stride of its own gets.
const VIDEO_STRIDE: u32 = 7680;

/// The storage mode, as a revived image's tracking is set from it.
const ST_TRACK: u8 = 2;

// `g_first_sampled`, `g_first_storage` and `g_first_copy_src`: the C's three thread-local first-use
// flags, set by the callers of `get` and by `get_src` itself.
thread_local! {
    static FIRST: Cell<(bool, bool, bool)> = const { Cell::new((false, false, false)) };
}

/// Set the two flags a caller of [`get`] sets around it (`write_tex`'s eager path and `id_view`).
pub fn set_first(sampled: bool, storage: bool) {
    FIRST.with(|f| {
        let copy_src = f.get().2;
        f.set((sampled, storage, copy_src));
    });
}

fn first_flags() -> Use {
    FIRST.with(|f| {
        let (sampled, storage, copy_src) = f.get();
        Use { sampled, storage, copy_src }
    })
}

/// Whether the image being made is for a shader to read, and not for a copy to fill.
pub fn first_sampled() -> bool {
    first_flags().sampled
}

/// `g_new_ns` and `g_new_n`: the time and count of the images made since the host came up.
static NEW_NS: AtomicU64 = AtomicU64::new(0);
static NEW_N: AtomicU64 = AtomicU64::new(0);

/// `vka_tex_new_stats`: the images made and the time making them took.
pub fn new_stats() -> (u64, u64) {
    (NEW_N.load(Ordering::Relaxed), NEW_NS.load(Ordering::Relaxed))
}

/// `g_over_evict`: the overwritten CPU-filled compressed images evicted on storage reuse.
static OVER: AtomicU64 = AtomicU64::new(0);

/// `same_shape`'s pairs, logged once each: at most 16.
static SEEN: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());

/// `pool_sparse`: the pool is live and sparse.
fn pool_sparse(pool: *const c_void) -> bool {
    let mut sp = 0;
    !pool.is_null() && sys::pool_live(pool, std::ptr::null_mut(), &mut sp) != 0 && sp != 0
}

/// `same_shape` without the learning: whether the image and the texture are the same shape, and, for a
/// pair of formats, whether the image's format list takes each of them. None: not the same shape.
fn shares(a: &Img, t: &TexObj, f: &Fmt) -> Option<(bool, bool)> {
    let sa = Shape {
        mem: a.mem as u64,
        target: a.d.target,
        width: a.d.width,
        height: a.d.height,
        depth: a.d.depth,
        levels: a.d.levels,
        samples: a.d.samples as u32,
        fmt: a.f,
    };
    let st = Shape {
        mem: t.mem as u64,
        target: t.d.target,
        width: t.d.width,
        height: t.d.height,
        depth: t.d.depth,
        levels: t.d.levels,
        samples: t.d.samples as u32,
        fmt: *f,
    };
    match shape::shares(&sa, &st) {
        Share::No => None,
        Share::Same => Some((true, true)),
        Share::Pair => Some((a.fl.has(a.f.vk as u32, f.vk as u32), a.fl.has(a.f.vk as u32, f.view as u32))),
    }
}

/// `same_shape`: whether an image of another texture of the same storage and shape is this texture's.
///
/// `learn` is the C's: false asks the question of a diagnostic and learns and prints nothing.
///
/// # Safety
/// `a` is a live image.
pub fn same_shape(c: &mut Cache, a: *mut Img, t: &TexObj, f: &Fmt, learn: bool) -> bool {
    // SAFETY: a is a live image.
    let (lv, lw) = match shares(unsafe { &*a }, t, f) {
        None => return false,
        Some(x) => x,
    };
    if lv && lw {
        return true;
    }
    if !learn {
        return false;
    }
    // SAFETY: a is a live image.
    let (vk, w, h, aw, ah) = unsafe {
        (
            (*a).f.vk,
            if (*a).rsc != 0 { (*a).d.width } else { (*a).w },
            if (*a).rsc != 0 { (*a).d.height } else { (*a).h },
            (*a).w,
            (*a).h,
        )
    };
    // The C's `|`: both are asked even when the first one learned.
    let a1 = if !lv { c.learned.learn(vk, f.vk, w, h, false) } else { false };
    let a2 = if !lw && f.view != f.vk { c.learned.learn(vk, f.view, w, h, false) } else { false };
    let learned = a1 || a2;
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !g.contains(&(vk, f.vk)) && g.len() < 16 {
        g.push((vk, f.vk));
        sys::log(&format!(
            "textures of VkFormat {} and {} over the same memory ({}x{}): separate images, the first's format list cannot take the second{}",
            vk,
            f.vk,
            aw,
            ah,
            if learned { " (learned: images of the first format and this size made from now on, and in the next runs, take it and are shared)" } else { "" }
        ));
    }
    false
}

/// `vka_tex_get_src`: [`get`] with the first use marked as a copy source.
pub fn get_src(t: &TexObj, cb: VkCommandBuffer) -> *mut Img {
    let prev = FIRST.with(|f| f.get());
    FIRST.with(|f| f.set((prev.0, prev.1, true)));
    let im = get(t, cb);
    FIRST.with(|f| f.set(prev));
    im
}

/// `vka_tex_get`: the image of texture `t`, made when there is none. Null: the texture has no serial, no
/// device, or its format was refused — and then the map remembers that.
pub fn get(t: &TexObj, cb: VkCommandBuffer) -> *mut Img {
    if t.serial == 0 || !sys::has_dev() {
        return std::ptr::null_mut();
    }
    let mut c = cache::lock();
    let (im, throttle) = get_locked(&mut c, t, cb);
    drop(c);
    if throttle {
        // after the lock: it waits
        sys::up_throttle();
    }
    im
}

/// `vka_tex_get` under the lock. The answer is the image and whether an upload batch was used.
fn get_locked(c: &mut Cache, t0: &TexObj, cb: VkCommandBuffer) -> (*mut Img, bool) {
    if let Some(e) = c.map_get(t0.serial) {
        let im = e;
        if !im.is_null() {
            // SAFETY: im is the image the map holds.
            unsafe {
                (*im).last_frame = sys::frame();
                (*im).last_fence = sys::fence_last();
            }
        }
        // SAFETY: im is the image the map holds, or null.
        let vep = if !im.is_null() && unsafe { (*im).is_video == 0 && !(*im).mem.is_null() } { sys::video_epoch() } else { 0 };
        if vep != 0 && unsafe { (*im).vep } != vep {
            // The mark is written before the question, as the C's.
            // SAFETY: im is the image the map holds.
            unsafe { (*im).vep = vep };
            // SAFETY: im is the image the map holds.
            let (mem, size) = unsafe { ((*im).mem, (*im).L.size) };
            let mut vs = 0u32;
            if sys::video(mem, size, &mut vs) {
                // SAFETY: im is the image the map holds.
                unsafe {
                    (*im).is_video = 1;
                    (*im).d.flags |= F_LINEAR;
                    if (*im).d.stride == 0 {
                        (*im).d.stride = if vs != 0 { vs } else { VIDEO_STRIDE };
                    }
                    (*im).track = 1;
                    (*im).gpu_owned = 0;
                }
                for i in 0..c.reg.pages.count() {
                    let e = c.reg.pages.at(i);
                    if e.t.serial == t0.serial {
                        e.t.d.flags |= F_LINEAR;
                        if e.t.d.stride == 0 {
                            // SAFETY: im is the image the map holds.
                            e.t.d.stride = unsafe { (*im).d.stride };
                        }
                    }
                }
                // SAFETY: im is the image the map holds.
                sys::log(&format!("texture serial {}: late video pool detection, marked linear (stride {})", unsafe { (*im).serial }, unsafe { (*im).d.stride }));
            }
        }
        return (im, false);
    }
    // A video pool's texture is read as linear, with the codec's stride. Everything after uses the copy;
    // the caller's texture is never written.
    let mut t_mod = *t0;
    let mut video = false;
    let mut vs = 0u32;
    if sys::video(t0.mem, t0.l.size as u64, &mut vs) {
        video = true;
        t_mod.d.flags |= F_LINEAR;
        if t_mod.d.stride == 0 {
            t_mod.d.stride = if vs != 0 { vs } else { VIDEO_STRIDE };
        }
    }
    let t = if video { &t_mod } else { t0 };
    let mut im = std::ptr::null_mut();
    let mut throttle = false;
    let Some(f) = fmt::of(t.d.format) else {
        // a format the device refuses: the map remembers it, so the texture is never asked again
        c.map_put(t0.serial, std::ptr::null_mut());
        return (std::ptr::null_mut(), false);
    };
    let u = first_flags();
    // An image whose pool was finalized holds that pool's content. One the GPU drew is taken over by a
    // new texture of the same storage and shape; one whose content came from the storage is not.
    if !t.mem.is_null() {
        // Collected first: the loop below may free an image another step still looks at.
        let chain: Vec<*mut Img> = c.live_at(t.mem as usize).collect();
        for &o in &chain {
            // SAFETY: o is live in the list.
            if !same_shape(c, o, t, &f, true) {
                continue;
            }
            // SAFETY: o is live in the list.
            if unsafe { (*o).base } != 0 && shape::sparse_gpu(&t.d, true, || pool_sparse(t.pool), f.kind as i32) {
                continue;
            }
            // SAFETY: o is live in the list, and pool_dead writes into it and prints.
            if unsafe { first::pool_dead(o) } && unsafe { (*o).gpu_owned } == 0 {
                continue;
            }
            im = o;
            // SAFETY: im is the image taken over.
            if unsafe { (*im).linger } != 0 {
                c.linger_take(im);
            } else {
                // SAFETY: im is the image taken over.
                unsafe { (*im).refs += 1 };
            }
            // SAFETY: im is the image taken over.
            let revived = unsafe { (*im).pdead } != 0;
            if revived {
                // SAFETY: im is the image taken over.
                unsafe {
                    (*im).pdead = 0;
                    (*im).track = i32::from((*im).mode == ST_TRACK);
                    (*im).serial = t.serial;
                }
            }
            if !t.pool.is_null() && (revived || unsafe { (*im).pool } != t.pool.cast_const()) {
                // pool_fin is read before pool_live, as the C's.
                let fin = sys::pool_fin();
                let g = sys::pool_live(t.pool, std::ptr::null_mut(), std::ptr::null_mut());
                if g != 0 {
                    // SAFETY: im is the image taken over.
                    unsafe {
                        (*im).pool = t.pool.cast_const();
                        (*im).pfin = fin;
                        (*im).pgen = g;
                    }
                }
            }
            break;
        }
    }
    if im.is_null() {
        im = child::level_child(c, t, &f);
    }
    let mut vmin = 0u32;
    let base = if shape::sparse_sampled(&t.d, !t.mem.is_null(), || pool_sparse(t.pool), f.kind as i32) {
        let (b, v) = shape::base(
            &t.d,
            &t.l,
            |o, l| sys::sparse_any(t.pool, (t.mem as u64).wrapping_add(o), l),
            |o, l| sys::sparse_mapped(t.pool, (t.mem as u64).wrapping_add(o), l),
        );
        vmin = v;
        b
    } else {
        0
    };
    let mut mode = Mode::Zero;
    let mut tf_new = false;
    let mut tf_empty = false;
    let mut tf_first = false;
    let mut t_new = 0u64;
    if im.is_null() {
        t_new = sys::now_ns();
        c.linger_prune();
        prune::prune(c);
        let cw = c.cpuw_take(t.serial, false);
        let tfcw = c.tfcpuw.remove(&t.serial);
        let out = first::first_mode(c, t, &f, cw, tfcw, Use { sampled: u.sampled, storage: u.storage, copy_src: u.copy_src });
        mode = out.mode;
        tf_empty = out.empty;
        tf_first = out.first;
        // A 3D texture whose first use is a shader writing it starts as zeros: its storage holds no
        // content of its own, only what the game's memory held before.
        if mode == Mode::Fill && u.storage && t.d.target == TARGET_3D && !cw && crate::vka_env!("DM_VK_STORE_ZERO3D", 1) != 0 {
            mode = Mode::Zero;
            if sys::counted("zero3d", 4) {
                sys::log(&format!(
                    "texture serial {} ({}x{}x{}, format {:#x}): first used as a shader image, starts as zeros, not its storage's bytes (DM_VK_STORE_ZERO3D)",
                    t.serial, t.d.width, t.d.height, t.d.depth, t.d.format
                ));
            }
        }
        tf_new = mode == Mode::Track && out.rule;
        let src = Src { serial: t.serial, mem: t.mem, pool: t.pool, off: t.off, has_layout: t.has_layout != 0, d: &t.d, l: &t.l };
        im = make::img_create(c, &src, &f, base, Want { zero: mode == Mode::Zero && (t.d.flags & F_IMAGE) == 0 });
    }
    if !im.is_null() && unsafe { (*im).inited } == 0 {
        // SAFETY: im is a live image.
        unsafe { (*im).vmin = vmin };
        // A new CPU-filled compressed texture over guest pool memory whose storage overlaps an older one
        // not used this frame: the overwritten zombie goes now, so it neither leaks VRAM nor keeps the
        // tracking alive over the new texture's pages.
        // SAFETY: im is a live image.
        if unsafe { fmt::compressed(&(*im).f) && (mode == Mode::Track || mode == Mode::Fill) && !(*im).mem.is_null() && (*im).vpool.is_null() && (*im).layers == 1 } {
            // SAFETY: im is a live image.
            let a = unsafe { (*im).mem as u64 };
            // SAFETY: im is a live image.
            let e = a.wrapping_add(unsafe { (*im).L.size });
            let cf = sys::frame();
            let mut i = c.live.len() as i64 - 1;
            while i >= 0 {
                // The list may have shrunk under an eviction: this place is past the last image now.
                if i >= c.live.len() as i64 {
                    i = c.live.len() as i64 - 1;
                    continue;
                }
                let o = c.live.at(i as usize);
                // SAFETY: o is live in the list.
                if unsafe { (*o).gpu_owned != 0 || (*o).from_mem == 0 || !fmt::compressed(&(*o).f) || !(*o).vpool.is_null() || (*o).layers != 1 || (*o).is_video != 0 } {
                    i -= 1;
                    continue;
                }
                // SAFETY: o is live in the list.
                if unsafe { (*o).nkids != 0 || !(*o).par.is_null() || (*o).holds != 0 || (*o).rw_pend != 0 || (*o).cpu_dirty != 0 || (*o).mem.is_null() } {
                    i -= 1;
                    continue;
                }
                // SAFETY: o is live in the list.
                if cf != 0 && unsafe { (*o).last_frame >= cf } {
                    i -= 1;
                    continue;
                }
                // SAFETY: o is live in the list.
                let (oa, oe) = unsafe { let oa = (*o).mem as u64; (oa, oa.wrapping_add((*o).L.size)) };
                if oe <= a || oa >= e {
                    i -= 1;
                    continue;
                }
                prune::evict(c, o);
                let n = OVER.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= 4 || n & (n - 1) == 0 {
                    sys::log(&format!("image cache: evicted {} overwritten CPU-filled compressed texture(s) on storage reuse", n));
                }
                i -= 1;
            }
        }
        c.live_add(im);
        // A compressed image's GPU-written block-compressed alias waits for a copy into it.
        // SAFETY: im is a live image.
        if unsafe { fmt::compressed(&(*im).f) && !(*im).mem.is_null() } {
            // SAFETY: im is a live image.
            let mem = unsafe { (*im).mem as usize };
            let others: Vec<*mut Img> = c.live_at(mem).collect();
            for &o in &others {
                // SAFETY: o and im are live in the list.
                if unsafe { (*o).gpu_owned } != 0 && bc::matches(&sync::side(o), &sync::side(im)) {
                    sync::queue_locked(c, o, None);
                }
            }
        }
        if tf_new {
            // SAFETY: im is a live image.
            unsafe {
                (*im).tf = 1;
                (*im).tf_key = 0;
            }
            if tf_first {
                let k = c.tf_n[Step::First as usize];
                c.tf_n[Step::First as usize] = k + 1;
                c.tf_n[Step::FirstEmpty as usize] += u64::from(tf_empty);
                if k < 8 {
                    sys::log(&format!(
                        "texture follow: serial {} {}x{}x{} format {:#x} flags {}: first use a {}, storage {}: tracked from its storage ({} so far)",
                        t.serial,
                        t.d.width,
                        t.d.height,
                        t.d.depth,
                        t.d.format,
                        if t.d.flags == 0 { "0".to_string() } else { format!("{:#x}", t.d.flags) }, // as %#x prints a 0
                        if u.copy_src { "copy source" } else { "sample" },
                        if tf_empty { "all zero" } else { "with data" },
                        k + 1
                    ));
                }
            }
        }
        // Its first content through the upload batch when cb is the replay's.
        let batch = if !own::ds_here(im, cb) && !cb.is_null() && cb == sys::rp_cb() { sys::up_begin() } else { VkCommandBuffer::NULL };
        let use_cb = if batch.is_null() { cb } else { batch };
        first::first_use(c, im, t, use_cb, mode);
        if !batch.is_null() {
            sys::up_point(sys::up_cur(batch));
            sys::up_end();
            throttle = true;
        }
    }
    if t_new != 0 {
        NEW_NS.fetch_add(sys::now_ns().wrapping_sub(t_new), Ordering::Relaxed);
        NEW_N.fetch_add(1, Ordering::Relaxed);
    }
    if !im.is_null() {
        // SAFETY: im is a live image.
        unsafe {
            (*im).last_frame = sys::frame();
            (*im).last_fence = sys::fence_last();
        }
    }
    c.map_put(t0.serial, im);
    (im, throttle)
}

/// `vka_tex_acquire`: a reference and a hold on the serial's image.
pub fn acquire(serial: u64) -> *mut Img {
    let mut c = cache::lock();
    c.acquire(serial)
}

/// `vka_tex_acquire_tex`: the present's window texture. No pin when its serial has an image, else the
/// live image over the same storage and shape [`get`] would share. Nothing is learned: this asks a
/// question, it does not decide.
pub fn acquire_tex(t: &TexObj) -> *mut Img {
    if t.mem.is_null() {
        return std::ptr::null_mut();
    }
    let Some(f) = fmt::of(t.d.format) else {
        return std::ptr::null_mut();
    };
    let mut c = cache::lock();
    c.acquire_tex(t.serial, t.mem as usize, |o| shares(o, t, &f) == Some((true, true)))
}

/// `vka_tex_drop`: a holder lets go.
pub fn drop_im(im: *mut Img) {
    let mut c = cache::lock();
    c.drop_im(im);
}

/// `vka_tex_ref`: a reference and a hold, without the frame stamp.
pub fn add_ref(im: *mut Img) -> *mut Img {
    let mut c = cache::lock();
    c.add_ref(im)
}

/// The two cancels of a finalized pool's images that are not ported yet: the write-back's and the region
/// writes'. The cache is locked when they are called and is theirs for the call. Set once, before anything
/// is replayed.
#[derive(Clone, Copy)]
pub struct PoolCancel {
    pub wb: Option<fn(&mut Cache, *mut Img)>,
    pub rw: Option<fn(&mut Cache, *mut Img)>,
}

static POOLCANCEL: OnceLock<PoolCancel> = OnceLock::new();

/// Set the hooks. A second call is a bug: they are set once, at device init.
pub fn set_pool_cancel(p: PoolCancel) {
    let _ = POOLCANCEL.set(p);
}

/// `vka_tex_drop_pool`: every image of a finalized pool that no holder has.
pub fn drop_pool(pool: *const c_void) {
    if pool.is_null() {
        return;
    }
    let h = POOLCANCEL.get().copied().unwrap_or(PoolCancel { wb: None, rw: None });
    let (ndrop, bytes) = {
        let mut c = cache::lock();
        c.drop_pool(pool as usize, |c, im| {
            if let Some(f) = h.wb {
                f(c, im);
            }
            if let Some(f) = h.rw {
                f(c, im);
            }
            sync::cancel(c, im);
        })
    };
    if ndrop != 0 {
        sys::log(&format!("finalized pool {:p}: evicted {} images ({:.1} MiB freed)", pool, ndrop, bytes as f64 / 1048576.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::bc;
    use super::super::prune::Limits;
    use super::super::registry::TexObj;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D, TARGET_3D};
    use crate::gfx::vka::tex::Fmt;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const NVN_RGBA8: i32 = 0x25;
    const VK_RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
    }

    fn rgba8() -> Fmt {
        Fmt { vk: VK_RGBA8, view: VK_RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 }
    }

    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        sys::set_frame(1);
        sys::set_fence(0);
        sys::set_done(0);
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.feats.push((VK_RGBA8, feats()));
            m.feat_default = feats();
            m.fmt_props.push((VK_SUCCESS, VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() }));
            m.created.push((VK_SUCCESS, VkImage(7)));
            m.reqs = VkMemoryRequirements { size: 4096, alignment: 4096, memoryTypeBits: 3 };
            m.mem_types.push(1);
            m.mem_types.push(1);
            m.bind = VK_SUCCESS;
            m.views.push((VK_SUCCESS, VkImageView(21)));
            m.rp_cb = 5;
        });
        FIRST.with(|f| f.set((false, false, false)));
        OVER.store(0, Ordering::Relaxed);
        NEW_N.store(0, Ordering::Relaxed);
        NEW_NS.store(0, Ordering::Relaxed);
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut c = cache::lock();
        // only what this module reads: another module's tests share the cache
        c.smap = Default::default();
        c.live = Default::default();
        c.live_gen = 0;
        c.cpuw = Default::default();
        c.tfcpuw = Default::default();
        c.tf_n = [0; Step::N];
        c.tfgw = Default::default();
        c.tf_epoch = 0;
        c.bc = bc::Queue::new();
        c.lim = Limits::default();
        c.img_bytes = 0;
        c.made_n = 0;
        c.made_b = 0;
        c.evict_n = 0;
        c.evict_b = 0;
        c.linger = Default::default();
        c
    }

    /// The lock let go, for the calls that take it themselves.
    fn unlock(c: std::sync::MutexGuard<'static, Cache>) {
        drop(c);
    }

    fn desc() -> TexDesc {
        TexDesc { target: TARGET_2D, format: NVN_RGBA8, flags: 0, samples: 1, width: 64, height: 64, depth: 1, levels: 1, stride: 0, ..Default::default() }
    }

    fn layout() -> TexLayout {
        TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, align: 256, layers: 1, bpb: 4, tile_h: 3, tile_d: 0 }
    }

    fn tex(mem: *mut u8, serial: u64) -> TexObj {
        TexObj { magic: 0, d: desc(), has_layout: 0, bits: 0, swz: 0, l: layout(), mem, pool: std::ptr::null_mut(), off: 0, layout: [0; 8], serial }
    }

    /// A live image of a texture's shape over `mem`.
    fn live_img(c: &mut Cache, mem: *mut u8, serial: u64) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = serial;
            (*im).mem = mem;
            (*im).d = desc();
            (*im).L = layout();
            (*im).f = rgba8();
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).inited = 1;
            (*im).img = VkImage(9);
        }
        c.live_add(im);
        im
    }

    fn mem() -> *mut u8 {
        Box::into_raw(vec![1u8; 64 * 64 * 4].into_boxed_slice()).cast::<u8>()
    }

    fn whats(events: &[sys::Event]) -> Vec<&'static str> {
        events.iter().map(|e| e.what).collect()
    }

    #[test]
    fn a_texture_with_no_serial_or_no_device_gets_nothing() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let t = tex(m, 0);
        assert!(get(&t, VkCommandBuffer::NULL).is_null());
        sys::set_make(|mm| mm.dev = false);
        let t = tex(m, 4);
        assert!(get(&t, VkCommandBuffer::NULL).is_null());
        // SAFETY: nothing was put in the map.
        assert!(c.map_get(4).is_none());
        unlock(c);
    }

    #[test]
    fn a_refused_format_is_remembered_and_asked_no_more() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_make(|mm| {
            mm.feats.clear();
            mm.feat_default = 0;
        });
        let t = tex(m, 5);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert!(im.is_null());
        let mut c = cache::lock();
        // SAFETY: the serial is in the map, without an image.
        assert_eq!(c.map_get(5), Some(std::ptr::null_mut()));
        // the second call answers from the map and makes nothing
        sys::set_make(|mm| {
            mm.feats.push((VK_RGBA8, feats()));
            mm.feat_default = feats();
        });
        unlock(c);
        assert!(get(&t, VkCommandBuffer::NULL).is_null());
    }

    #[test]
    fn an_image_of_the_same_storage_and_shape_is_taken_over() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let old = live_img(&mut c, m, 11);
        let t = tex(m, 12);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).refs }, 2);
        // SAFETY: im is the image taken over: its serial is the one that made it, until it is revived.
        assert_eq!(unsafe { (*im).serial }, 11);
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).last_frame }, 1);
        // SAFETY: the map holds the image.
        assert_eq!(c.map_get(12), Some(im));
        unlock(c);
    }

    #[test]
    fn a_dead_pool_s_image_the_gpu_did_not_draw_is_not_taken() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let pool = 0xB001 as *const std::ffi::c_void;
        let old = live_img(&mut c, m, 11);
        // SAFETY: old is the image under test.
        unsafe {
            (*old).pool = pool;
            (*old).pgen = 1;
            (*old).pfin = 0;
            (*old).gpu_owned = 0;
        }
        sys::set_make(|mm| mm.pool_fin = 2);
        let t = tex(m, 12);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert_ne!(im, old);
        let mut c = cache::lock();
        // SAFETY: old is the image under test, and pool_dead wrote into it.
        assert_eq!(unsafe { (*old).pdead }, 1);
        // SAFETY: the new image is made, not the old one.
        assert_ne!(c.map_get(12), Some(old));
        unlock(c);
    }

    #[test]
    fn a_gpu_drawn_image_of_a_dead_pool_is_taken_and_revived() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let pool = 0xB001 as *const std::ffi::c_void;
        let old = live_img(&mut c, m, 11);
        // SAFETY: old is the image under test.
        unsafe {
            (*old).pool = pool;
            (*old).pgen = 1;
            (*old).pfin = 0;
            (*old).gpu_owned = 1;
            (*old).pdead = 1;
            (*old).mode = ST_TRACK;
        }
        sys::set_make(|mm| {
            mm.pool_fin = 2;
            mm.pool = 3;
        });
        let mut t = tex(m, 12);
        t.pool = pool as *mut std::ffi::c_void;
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).pdead }, 0);
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).track }, 1);
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).serial }, 12);
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).pgen }, 3);
        unlock(c);
    }

    #[test]
    fn a_lingering_image_s_reference_becomes_the_texture_s() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let old = live_img(&mut c, m, 11);
        // SAFETY: old is the image under test.
        unsafe { (*old).linger = 2 };
        c.linger.push(old);
        let t = tex(m, 12);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image taken over.
        assert_eq!(unsafe { (*im).linger }, 0);
        // SAFETY: im is the image taken over: the lingering reference became this texture's, so no new one.
        assert_eq!(unsafe { (*im).refs }, 1);
        // SAFETY: the lingering list is empty.
        assert!(c.linger.is_empty());
        unlock(c);
    }

    #[test]
    fn the_late_video_check_marks_the_image_and_its_textures() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let old = live_img(&mut c, m, 11);
        // SAFETY: old is the image under test.
        unsafe { (*old).vep = 1 };
        let mut t = tex(m, 11);
        c.map_put(11, old);
        c.reg.register(3, Some(&t), None, false, 0);
        sys::set_make(|mm| {
            mm.vepoch = 2;
            mm.video = true;
            mm.vstride = 4096;
        });
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).vep }, 2);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).is_video }, 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).d.flags } & F_LINEAR, F_LINEAR);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).d.stride }, 4096);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).gpu_owned }, 0);
        // SAFETY: the registration of ID 3 names the serial.
        let e = c.reg.lookup(3).unwrap();
        assert_eq!(e.t.d.flags & F_LINEAR, F_LINEAR);
        assert_eq!(e.t.d.stride, 4096);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("late video pool detection, marked linear (stride 4096)")));
        unlock(c);
    }

    #[test]
    fn a_video_texture_is_read_as_linear_with_the_codec_s_stride() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_make(|mm| {
            mm.video = true;
            mm.vstride = 0;
        });
        let t = tex(m, 21);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert!(!im.is_null());
        let mut c = cache::lock();
        // SAFETY: im is the image made for the texture.
        assert_eq!(unsafe { (*im).d.flags } & F_LINEAR, F_LINEAR);
        // SAFETY: im is the image made for the texture.
        assert_eq!(unsafe { (*im).d.stride }, VIDEO_STRIDE);
        unlock(c);
    }

    #[test]
    fn the_zero_3d_rule_and_each_of_its_conditions() {
        // A pool the CPU cannot access and storage with data: the mode is Fill.
        for (storage, target, written, want) in [(true, TARGET_3D, false, true), (false, TARGET_3D, false, false), (true, TARGET_2D, false, false), (true, TARGET_3D, true, false)] {
            let _g = guard();
            let m = mem();
            let mut c = fresh();
            sys::set_make(|mm| {
                mm.pool = 0xB001;
                mm.pool_flags = 0x2; // POOL_CPU_NO_ACCESS
            });
            set_first(false, storage);
            let mut d = desc();
            d.target = target;
            d.depth = 4;
            let mut t = TexObj { d, ..tex(m, 31) };
            t.pool = 0xB001 as *mut std::ffi::c_void;
            if written {
                c.cpuw.insert(t.serial);
            }
            let im = {
                unlock(c);
                get(&t, VkCommandBuffer::NULL)
            };
            assert!(!im.is_null());
            let mut c = cache::lock();
            // SAFETY: im is the image made for the texture.
            let mode = unsafe { (*im).mode };
            unlock(c);
            assert_eq!(mode == 0, want, "storage={storage} target={target} written={written}");
        }
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_make(|mm| {
            mm.pool = 0xB001;
            mm.pool_flags = 0x2;
        });
        set_first(false, true);
        let mut d = desc();
        d.target = TARGET_3D;
        let mut t = TexObj { d, ..tex(m, 32) };
        t.pool = 0xB001 as *mut std::ffi::c_void;
        let _ = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        assert!(sys::logs().iter().any(|(_, s)| s.contains("starts as zeros, not its storage's bytes")));
    }

    #[test]
    fn the_first_use_goes_through_the_batch_and_the_throttle_after_the_unlock() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_make(|mm| {
            mm.rp_cb = 5;
            mm.up_here = false;
            mm.rp_open = false;
        });
        let t = tex(m, 41);
        let im = {
            unlock(c);
            get(&t, VkCommandBuffer(5))
        };
        assert!(!im.is_null());
        let (events, _) = sys::take();
        let w = whats(&events);
        // the batch is begun, pointed at and closed, and the throttle waits after the lock is let go
        assert_eq!(w.iter().filter(|&&x| x == "upbegin").count(), 1);
        assert_eq!(w.iter().filter(|&&x| x == "upend").count(), 1);
        assert_eq!(w.iter().filter(|&&x| x == "upthrottle").count(), 1);
        assert!(w.windows(2).any(|w| w == ["upend", "upthrottle"]));
        let mut c = cache::lock();
        // SAFETY: im is the image made for the texture.
        assert_eq!(unsafe { (*im).inited }, 1);
        unlock(c);
    }

    #[test]
    fn no_batch_is_begun_when_the_caller_s_cb_is_not_the_replay_s() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_make(|mm| mm.rp_cb = 5);
        let t = tex(m, 42);
        let _ = {
            unlock(c);
            get(&t, VkCommandBuffer(6))
        };
        let (events, _) = sys::take();
        let w = whats(&events);
        assert!(!w.contains(&"upbegin"));
        assert!(!w.contains(&"upthrottle"));
    }

    #[test]
    fn the_new_image_s_time_and_count_are_added() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        sys::set_now(1000);
        let t = tex(m, 43);
        let _ = {
            unlock(c);
            get(&t, VkCommandBuffer::NULL)
        };
        let (n, ns) = new_stats();
        assert_eq!(n, 1);
        // the clock did not move inside the call, so the time added is nothing
        assert_eq!(ns, 0);
    }

    #[test]
    fn an_overwritten_compressed_image_goes_and_each_condition_keeps_one() {
        for keep in 0..7 {
            let _g = guard();
            let m = mem();
            let mut c = fresh();
            // SAFETY: the bytes are written by the test and read back through the same pointer.
            let old = live_img(&mut c, m, 51);
            // SAFETY: old is the image under test.
            unsafe {
                // BC2, so the new BC1 texture is not taken over by it: two compressed formats are not a
                // pair, and the new image is made beside it
                (*old).f = Fmt { vk: VK_FORMAT_BC2_UNORM_BLOCK, view: VK_FORMAT_BC2_UNORM_BLOCK, kind: 0, srgb: 0, bpb: 8, bw: 4, bh: 4 };
                (*old).from_mem = 1;
                (*old).gpu_owned = 0;
                (*old).last_frame = 0;
            }
            match keep {
                0 => {}
                1 => unsafe { (*old).gpu_owned = 1 },
                2 => unsafe { (*old).from_mem = 0 },
                3 => unsafe { (*old).layers = 2 },
                4 => unsafe { (*old).is_video = 1 },
                5 => unsafe { (*old).holds = 1 },
                _ => unsafe { (*old).last_frame = 1 },
            }
            // the new texture is compressed and CPU-filled over the same storage, in a pool the CPU
            // cannot access
            sys::set_make(|mm| {
                mm.pool = 0xB001;
                mm.pool_flags = 0x2;
            });
            let mut d = desc();
            d.format = 0x41; // BC1: a block-compressed NVN format
            let mut t = TexObj { d, ..tex(m, 52) };
            t.pool = 0xB001 as *mut std::ffi::c_void;
            let im = {
                unlock(c);
                get(&t, VkCommandBuffer::NULL)
            };
            assert!(!im.is_null(), "keep={keep}: no image was made");
            let mut c = cache::lock();
            // SAFETY: im is the image made for the texture.
            assert!(unsafe { fmt::compressed(&(*im).f) }, "keep={keep}: the new image is not compressed: vk {} same {}", unsafe { (*im).f.vk }, im == old);
            // SAFETY: im is the image made for the texture.
            assert!(matches!(unsafe { (*im).mode }, 1 | 2), "keep={keep}: the mode is {}", unsafe { (*im).mode });
            // SAFETY: old is the image under test.
            let gone = unsafe { (*old).live_ix } == 0;
            unlock(c);
            assert_eq!(gone, keep == 0, "keep={keep}");
        }
    }

    #[test]
    fn acquire_ref_and_drop_follow_their_counts() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let old = live_img(&mut c, m, 61);
        // SAFETY: old is the image under test.
        unsafe { (*old).holds = 1 };
        c.map_put(61, old);
        let im = {
            unlock(c);
            acquire(61)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).refs }, 2);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 2);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).last_frame }, 1);
        unlock(c);
        let im = {
            unlock(cache::lock());
            add_ref(old)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).refs }, 3);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 3);
        unlock(c);
        drop_im(old);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 2);
        unlock(c);
    }

    #[test]
    fn acquire_tex_pins_the_image_a_get_would_share_and_nothing_is_learned() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let old = live_img(&mut c, m, 71);
        let t = tex(m, 72);
        let im = {
            unlock(c);
            acquire_tex(&t)
        };
        assert_eq!(im, old);
        let mut c = cache::lock();
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).refs }, 2);
        // SAFETY: im is the image under test: it had no hold before.
        assert_eq!(unsafe { (*im).holds }, 1);
        // nothing was learned or printed
        assert!(sys::logs().iter().all(|(_, s)| !s.contains("over the same memory")));
        // the serial has an image of its own: no pin
        c.map_put(72, old);
        unlock(c);
        assert!(acquire_tex(&t).is_null());
    }

    #[test]
    fn drop_pool_takes_the_images_no_holder_has() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let pool = 0xB001 as *const std::ffi::c_void;
        let a = live_img(&mut c, m, 81);
        let b = live_img(&mut c, m, 82);
        // SAFETY: a and b are the images under test.
        unsafe {
            (*a).pool = pool;
            (*b).pool = pool;
            (*b).holds = 1;
        }
        set_pool_cancel(PoolCancel { wb: None, rw: None });
        unlock(c);
        drop_pool(pool);
        let mut c = cache::lock();
        // SAFETY: a left the list, b is held and stays.
        assert_eq!(c.live.len(), 1);
        assert_eq!(c.live.at(0), b);
        // SAFETY: b is the image under test.
        assert_eq!(unsafe { (*b).holds }, 1);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("evicted 1 images")));
        unlock(c);
    }

    #[test]
    fn same_shape_needs_the_same_storage_and_shape() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let a = live_img(&mut c, m, 1);
        let t = tex(m, 2);
        let f = rgba8();
        assert!(same_shape(&mut c, a, &t, &f, false));
        // another storage, another target, another size, another level count, another sample count
        let mut t2 = tex((m.wrapping_add(4096)) as *mut u8, 2);
        assert!(!same_shape(&mut c, a, &t2, &f, false));
        t2 = tex(m, 2);
        t2.d.target = TARGET_3D;
        assert!(!same_shape(&mut c, a, &t2, &f, false));
        t2 = tex(m, 2);
        t2.d.width = 32;
        assert!(!same_shape(&mut c, a, &t2, &f, false));
        t2 = tex(m, 2);
        t2.d.levels = 2;
        assert!(!same_shape(&mut c, a, &t2, &f, false));
        t2 = tex(m, 2);
        t2.d.samples = 4;
        assert!(!same_shape(&mut c, a, &t2, &f, false));
        unlock(c);
    }

    #[test]
    fn a_pair_of_formats_is_learned_and_logged_once() {
        let _g = guard();
        let m = mem();
        let mut c = fresh();
        let a = live_img(&mut c, m, 1);
        // SAFETY: a is the image under test.
        unsafe { (*a).f = Fmt { vk: VK_RGBA8, view: VK_RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 } };
        let mut t = tex(m, 2);
        t.d.format = 0x25;
        // a format of the same texel size the image's list does not take
        let f = Fmt { vk: VK_FORMAT_R8G8B8A8_UINT, view: VK_FORMAT_R8G8B8A8_UINT, kind: 1, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        assert!(!same_shape(&mut c, a, &t, &f, false));
        assert!(sys::logs().iter().all(|(_, s)| !s.contains("over the same memory")));
        // a pair never shares: the answer is no, and the pair is learned and logged
        assert!(!same_shape(&mut c, a, &t, &f, true));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("separate images, the first's format list cannot take the second")));
        // the second time: not logged again
        let before = sys::logs().iter().filter(|(_, s)| s.contains("over the same memory")).count();
        assert!(!same_shape(&mut c, a, &t, &f, true));
        let after = sys::logs().iter().filter(|(_, s)| s.contains("over the same memory")).count();
        assert_eq!(before, after);
        unlock(c);
    }
}