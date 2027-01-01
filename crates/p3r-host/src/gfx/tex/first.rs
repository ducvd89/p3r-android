//! What a new image starts with (`vka_tex.c` 2225-2272 and 866-904): the mode [`super::mode`] decides,
//! and the first use that gives the image its content.
//!
//! Every function is called with the cache's lock held.

use super::barrier::{CAUSES, Why};
use super::cache::Cache;
use super::mode::{self, Ask, In, Mode, Out};
use super::registry::TexObj;
use super::shape;
use super::sys;
use super::tracked;
use super::writes::Step;
use crate::gfx::tex_layout::TARGET_BUFFER;
use crate::gfx::vka::tex::{Fmt, Img};
use crate::gfx::vk::*;

/// The C's three thread-local first-use flags, now a parameter: `g_first_sampled`, `g_first_storage` and
/// `g_first_copy_src`.
pub struct Use {
    /// The first use is a sample: a texture ID written into the sampled table.
    pub sampled: bool,
    /// The first use is as a shader image (`id_view` with storage).
    pub storage: bool,
    /// The first use is as a copy source (`vka_tex_get_src`).
    pub copy_src: bool,
}

/// `pool_sparse`: the pool is live and sparse.
pub fn pool_sparse(pool: *const std::ffi::c_void) -> bool {
    let mut sp = 0;
    !pool.is_null() && sys::pool_live(pool, std::ptr::null_mut(), &mut sp) != 0 && sp != 0
}

/// `img_pool_dead`: the image's texture's pool was finalized since the image was made, or is another pool
/// now. The game may have unmapped its storage, so it is not read again; the image keeps its content.
///
/// Cheap: the pool table is looked up only when a pool was finalized since the image's last check.
///
/// # Safety
/// `im` is a live image.
pub unsafe fn pool_dead(im: *mut Img) -> bool {
    // SAFETY: im is a live image.
    if unsafe { (*im).pdead != 0 } {
        return true;
    }
    // SAFETY: im is a live image.
    let (pool, pgen, pfin) = unsafe { ((*im).pool, (*im).pgen, (*im).pfin) };
    if pool.is_null() || pgen == 0 {
        return false;
    }
    let f = sys::pool_fin();
    if f == pfin {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe { (*im).pfin = f };
    if sys::pool_live(pool, std::ptr::null_mut(), std::ptr::null_mut()) == pgen {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).pdead = 1;
        (*im).track = 0;
    }
    if sys::counted("img-pdead", 8) {
        // SAFETY: im is a live image.
        unsafe {
            sys::log(&format!(
                "texture serial {} (storage {:p}): its pool {:p} was finalized: its image keeps its content, its storage is not read again",
                (*im).serial, (*im).mem, pool
            ));
        }
    }
    true
}

/// `gpu_image_over`: a GPU-written image of a live pool lies over the storage.
pub fn gpu_image_over(c: &Cache, mem: *const u8) -> bool {
    if mem.is_null() {
        return false;
    }
    c.live_at(mem as usize).any(|o| {
        // SAFETY: o is live in the list.
        unsafe { (*o).mem == mem && (*o).gpu_owned != 0 && !pool_dead(o) }
    })
}

/// `tf_gpu_over`: the newest GPU-write epoch of the ranges over `[mem, mem + n)`, `self` and its level
/// parent and children left out, and images of finalized pools not counted. 0: none.
pub fn gpu_epoch(c: &Cache, mem: *const u8, n: u64, self_im: *mut Img) -> u64 {
    if mem.is_null() || n == 0 {
        return 0;
    }
    c.tfgw.max(mem as u64, (mem as u64).wrapping_add(n), |o| {
        // SAFETY: o is an image the range holds.
        let o = unsafe { &*(o as *const Img) };
        let op = o as *const Img as *mut Img;
        if !self_im.is_null() && (op == self_im || o.par == self_im || unsafe { (*self_im).par } == op) {
            return 0;
        }
        // SAFETY: o is an image the range holds.
        if o.gpu_owned == 0 || unsafe { pool_dead(op) } {
            return 0;
        }
        if o.tf_gpu != 0 {
            o.tf_gpu
        } else {
            1
        }
    })
}

/// `tf_gpu_wrote_locked`: a GPU write into `im`. Its storage range joins the GPU-written ranges the first
/// time, while the rule is on.
pub fn gpu_wrote(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    c.tf_epoch = c.tf_epoch.wrapping_add(1);
    // SAFETY: im is a live image.
    let (e, mem, size) = unsafe { (c.tf_epoch, (*im).mem, (*im).L.size) };
    // SAFETY: im is a live image.
    unsafe { (*im).tf_gpu = e };
    // SAFETY: im is a live image.
    unsafe {
        if (*im).tf_in == 0 && !mem.is_null() && size != 0 && sys::tex_follow() {
            (*im).tf_in = u8::from(c.tfgw.add(mem as u64, (mem as u64).wrapping_add(size as u64), im as usize));
        }
    }
}

/// `vka_tf_reupload_ok`: a GPU-written image over the storage was written after the last upload, so the
/// GPU's content there is newer than anything the storage can say.
pub fn reupload_ok(gpu_over: u64, up: u64) -> bool {
    gpu_over <= up
}

/// `tf_skip_locked`: a followed image whose storage the CPU wrote again. 1 = declined: it stops following
/// with no upload, the first eight are logged.
pub fn skip_followed(c: &mut Cache, im: *mut Img) -> bool {
    // SAFETY: im is a live image.
    let (mem, size, up) = unsafe { ((*im).mem, (*im).L.size, (*im).tf_up) };
    let g = gpu_epoch(c, mem, size as u64, im);
    if reupload_ok(g, up) {
        c.tf_n[Step::Reup as usize] += 1;
        return false;
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).track = 0;
        (*im).tf = 0;
    }
    let k = c.tf_n[Step::SkipGpu as usize];
    c.tf_n[Step::SkipGpu as usize] = k + 1;
    if k < 8 {
        // SAFETY: im is a live image.
        unsafe {
            sys::log(&format!(
                "texture follow: serial {} {}x{} format {:#x}: the CPU wrote its storage after a GPU write over it (epoch {}, its upload {}): not uploaded, no longer follows its storage ({} so far)",
                (*im).serial, (*im).w, (*im).h, (*im).d.format, g, up, k + 1
            ));
        }
    }
    true
}

/// `mem_any_mapped`: whether the storage holds any non-zero byte, pages the guest has not mapped read as
/// zeros. `con` is the content the checks look at: the copy [`tracked::gw_content`] made, or the storage.
fn any_mapped(con: &[u8], t: &TexObj) -> bool {
    if std::ptr::eq(con.as_ptr(), t.mem) && sys::guest_unmapped(t.mem as usize, t.l.size as usize) != 0 {
        let size = t.l.size as usize;
        let mut p = t.mem as usize;
        let e = p.wrapping_add(size);
        while p < e {
            let mut q = (p & !0xfff).wrapping_add(0x1000);
            if q > e {
                q = e;
            }
            // Copied, not read in place: the guest may unmap the page after the check.
            let mut pg = vec![0u8; q - p];
            if sys::guest_unmapped(p, 1) == 0 {
                // SAFETY: pg is q - p bytes at p.
                sys::guest_read_mapped(pg.as_mut_ptr().cast(), p, q - p);
                if mode::any(&pg) {
                    return true;
                }
            }
            p = q;
        }
        return false;
    }
    mode::any(con)
}

/// The questions [`mode::decide`] asks, each answered from the host where the C answers it.
struct Q<'a> {
    c: &'a mut Cache,
    t: &'a TexObj,
    con: &'a [u8],
    /// `nvn_pool_live`'s flags from the last call, for the two log lines.
    pf: u32,
}

impl Ask for Q<'_> {
    fn pool(&mut self) -> Option<(u32, bool)> {
        let mut pf = 0u32;
        let mut sp = 0;
        let g = sys::pool_live(self.t.pool, &mut pf, &mut sp);
        self.pf = pf;
        (g != 0).then_some((pf, sp != 0))
    }
    fn video(&mut self) -> bool {
        sys::video(self.t.mem, self.t.l.size as u64, std::ptr::null_mut())
    }
    fn any(&mut self) -> bool {
        any_mapped(self.con, self.t)
    }
    fn gpu_over(&mut self) -> bool {
        gpu_image_over(self.c, self.t.mem)
    }
    fn gpu_epoch(&mut self) -> u64 {
        gpu_epoch(self.c, self.t.mem, self.t.l.size as u64, std::ptr::null_mut())
    }
    fn flushed(&mut self) -> bool {
        sys::flushed(self.t.mem, self.t.l.size as usize)
    }
    fn span(&mut self) -> bool {
        !sys::dirty_span(self.t.mem, self.t.l.size as usize).is_null()
    }
}

/// `first_mode`: the mode a new texture's image starts with.
pub fn first_mode(c: &mut Cache, t: &TexObj, f: &Fmt, cpu: bool, rule_cpu: bool, u: Use) -> Out {
    let samples = if t.d.samples > 1 { t.d.samples } else { 1 };
    let vpool = pool_sparse(t.pool);
    // The content the mode's "holds data" checks look at: what the GPU will see, the pending GPU writes
    // over the storage included.
    let copy = if samples == 1 && !t.mem.is_null() && !vpool {
        tracked::gw_content(c, t.mem as u64, t.l.size as u64).0
    } else {
        None
    };
    let con: &[u8] = match &copy {
        Some(v) => v,
        None if t.mem.is_null() => &[],
        None => unsafe { std::slice::from_raw_parts(t.mem, t.l.size as usize) },
    };
    let mut q = Q { c, t, con, pf: 0 };
    let i = In {
        d: &t.d,
        f,
        has_mem: !t.mem.is_null(),
        has_pool: !t.pool.is_null(),
        has_layout: t.has_layout != 0,
        cpuw: cpu,
        rule_cpuw: cpu && rule_cpu,
        sampled: u.sampled,
        copy_src: u.copy_src,
    };
    let out = if samples == 1 { mode::decide(&i, &mut q) } else { Out::default() };
    // The counters and lines `storage_mode` raises beside deciding.
    let pf = q.pf;
    drop(q);
    if out.first_gpu {
        c.tf_n[Step::FirstGpu as usize] += 1;
    }
    if let Some(comp) = out.sparse_plain {
        let k = c.sparse_plain[usize::from(!comp)];
        c.sparse_plain[usize::from(!comp)] = k + 1;
        if k < 4 {
            sys::log(&format!(
                "sparse-flagged texture serial {} {}x{} format {:#x}{} in a plain pool (flags {:#x}), storage {} at its first use: tracked",
                t.serial,
                t.d.width,
                t.d.height,
                t.d.format,
                if comp { "" } else { " (uncompressed)" },
                pf,
                if any_mapped(con, t) { "with data" } else { "empty" }
            ));
        }
    }
    if let Some(any) = out.nvn2 {
        let k = c.nvn2_first[usize::from(!any)];
        c.nvn2_first[usize::from(!any)] = k + 1;
        if any && k < 4 {
            sys::log(&format!(
                "texture serial {} {}x{}x{} format {:#x} pool flags {:#x}: written by the CPU before its first use, a sample (NVN2): uploaded from its storage, re-uploaded when it changes ({} so far, {} more with empty storage)",
                t.serial,
                t.d.width,
                t.d.height,
                t.d.depth,
                t.d.format,
                pf,
                k + 1,
                c.nvn2_first[1]
            ));
        }
    }
    out
}

/// Whether `im`'s first content is the only work on it in the upload batch `cb`: a buffer texture with memory of
/// its own, filled from the game's memory. Nothing in the batch reads it or writes it again, and the batch ends
/// with a full barrier before the work that does, so it needs none of its own. Unreal's particles make a
/// hundred and more a frame.
fn alone_in_batch(im: *mut Img, cb: VkCommandBuffer, mode: Mode) -> bool {
    // SAFETY: im is a live image.
    let own = unsafe { (*im).d.target == TARGET_BUFFER && !(*im).m.fam() && !(*im).m.z() && (*im).vpool.is_null() };
    own && matches!(mode, Mode::Track | Mode::Fill) && sys::up_here() && !cb.is_null() && cb != sys::rp_cb() && sys::bar_scope()
}

/// After an upload that ended in `cb`, null after a GPU hang. `alone`: [`alone_in_batch`], unless the upload went
/// on in the submission, where its readers are the next commands.
fn uploaded(cb: VkCommandBuffer, alone: bool) {
    if cb.is_null() {
        return;
    }
    if alone && sys::up_here() && cb != sys::rp_cb() {
        CAUSES.left_out();
    } else {
        sys::full_barrier_for(cb, Why::FirstUse);
    }
}

/// `img_first_use`: the image's first use gives it its content.
pub fn first_use(c: &mut Cache, im: *mut Img, t: &TexObj, mut cb: VkCommandBuffer, mode: Mode) {
    // SAFETY: im is a live image.
    let (img, aspect) = unsafe { ((*im).img, (*im).aspect) };
    let alone = alone_in_batch(im, cb, mode);
    if alone {
        sys::img_new_barrier(cb, img, aspect, VK_IMAGE_LAYOUT_GENERAL);
    } else {
        sys::img_barrier(cb, img, aspect, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    }
    // SAFETY: im is a live image.
    unsafe { (*im).inited = 1 };
    // An image family's allocation is zeroed whole at the first use of any of its images, so no later
    // image, the one that made the allocation included, wipes what another drew.
    // SAFETY: im is a live image.
    let fam = unsafe { (*im).m.fam() && !cb.is_null() };
    if fam {
        // SAFETY: im is a live image.
        let (fuse, zb, zn) = sys::fam_use(unsafe { &(*im).m });
        if fuse == VKIF_USE_ALL {
            sys::cmd_fill_buffer(cb, zb, 0, zn, 0);
            sys::full_barrier_for(cb, Why::FirstUse);
        }
        if (fuse == VKIF_USE_KEEP && (mode == Mode::Zero || mode == Mode::Fill)) || (fuse == VKIF_USE_ALL && mode == Mode::Zero) {
            // SAFETY: im is a live image.
            unsafe { (*im).mode = mode as u8 };
            c.up_modes[mode as usize] += 1;
            sys::full_barrier_for(cb, Why::FirstUse);
            return;
        }
    }
    if mode != Mode::Zero {
        // SAFETY: im is a live image.
        unsafe { (*im).from_mem = 1 };
    }
    // SAFETY: im is a live image.
    unsafe { (*im).mode = mode as u8 };
    // SAFETY: im is a live image.
    let rs = unsafe { (*im).rs };
    if !rs.is_null() && mode == Mode::Zero && shape::sparse_gpu(&t.d, !t.mem.is_null(), || pool_sparse(t.pool), unsafe { (*im).f.kind } as i32) {
        // SAFETY: im is a live image.
        unsafe { (*im).vbind = 1 };
        super::paged::sparse_bind(c, im, cb, true);
    }
    // An upload into the upload batch may send it and go on in the next one: up_cur is where it ended.
    // Null: none could be begun after a GPU hang.
    match mode {
        Mode::Track => {
            // SAFETY: im is a live image.
            unsafe {
                (*im).track = 1;
                (*im).span = sys::dirty_span(t.mem, t.l.size as usize);
            }
            tracked::upload_tracked(c, im, t, cb);
            c.up_modes[mode as usize] += 1;
            uploaded(sys::up_cur(cb), alone);
        }
        Mode::Sparse => {
            // SAFETY: im is a live image.
            unsafe { (*im).vtrack = 1 };
            super::paged::upload_sparse(c, im, cb, true);
            c.up_modes[mode as usize] += 1;
            let cb = sys::up_cur(cb);
            if !cb.is_null() {
                sys::full_barrier_for(cb, Why::FirstUse);
            }
        }
        Mode::Fill => {
            tracked::upload_fill(c, im, t, cb);
            c.up_modes[mode as usize] += 1;
            uploaded(sys::up_cur(cb), alone);
        }
        Mode::Zero => {
            c.up_modes[mode as usize] += 1;
            // SAFETY: im is a live image.
            let (kind, compressed) = unsafe { ((*im).f.kind, (*im).f.compressed()) };
            let rg = VkImageSubresourceRange { aspectMask: aspect, baseMipLevel: 0, levelCount: VK_REMAINING_MIP_LEVELS, baseArrayLayer: 0, layerCount: VK_REMAINING_ARRAY_LAYERS };
            if kind >= 3 {
                sys::cmd_clear_depth(cb, img, VK_IMAGE_LAYOUT_GENERAL, &rg);
            } else if !compressed {
                sys::cmd_clear_color(cb, img, VK_IMAGE_LAYOUT_GENERAL, &rg);
            } else if !t.mem.is_null() {
                // A compressed texture with no data yet: its storage (zeros) is a valid block pattern;
                // Vulkan cannot clear it.
                // SAFETY: im is a live image.
                unsafe { (*im).from_mem = 1 };
                tracked::upload_fill(c, im, t, cb);
                cb = sys::up_cur(cb);
            }
            if !cb.is_null() {
                sys::full_barrier_for(cb, Why::FirstUse);
            }
        }
    }
}

/// `mtl_pkg_stats`: the uploads of a texture's first use, and the re-uploads.
pub fn pkg_stats(c: &Cache) -> (u64, u64) {
    (c.up_modes[Mode::Track as usize] + c.up_modes[Mode::Fill as usize] + c.up_modes[Mode::Sparse as usize], c.reup)
}

/// `VKIF_USE_ALL`: the first use of the family's allocation.
const VKIF_USE_ALL: i32 = 0;
/// `VKIF_USE_KEEP`: nothing cleared, the bytes are what the family drew.
const VKIF_USE_KEEP: i32 = 2;

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache;
    use crate::gfx::tex_layout::{TexDesc, TexLayout};


    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::take();
        sys::set_make(|m| {
            m.fam_use = (0, VkBuffer::NULL, 0);
            m.flushed = false;
            m.pool = 0;
            m.pool_flags = 0;
            m.pool_sparse = false;
            m.up_cur_null = false;
            m.span = false;
        });
        let mut c = cache::lock();
        // only what this module reads: another module's tests share the cache
        c.tf_n = [0; super::super::writes::Step::N];
        c.tfgw = Default::default();
        c.tf_epoch = 0;
        c.up_modes = [0; 4];
        c.reup = 0;
        c.nvn2_first = [0; 2];
        c.sparse_plain = [0; 2];
        c
    }

    fn img() -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64, layer_size: 64 * 64, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).img = VkImage(7);
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).serial = 11;
            (*im).refs = 1;
        }
        im
    }

    fn tex(mem: *mut u8) -> TexObj {
        TexObj { mem, ..Default::default() }
    }

    fn kinds(ev: &[sys::Event]) -> Vec<&'static str> {
        ev.iter().map(|e| e.what).collect()
    }

    #[test]
    fn a_zero_image_is_cleared_and_barriered() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Zero);
        let ev = sys::take().0;
        assert_eq!(kinds(&ev), vec!["imgbar", "clear", "fullbar"]);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).inited }, 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).mode }, Mode::Zero as u8);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).from_mem }, 0);
        assert_eq!(c.up_modes[Mode::Zero as usize], 1);
    }

    #[test]
    fn a_depth_image_is_cleared_over_its_depth() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).f.kind = 3 }
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Zero);
        assert_eq!(kinds(&sys::take().0), vec!["imgbar", "clearz", "fullbar"]);
    }

    #[test]
    fn a_compressed_zero_image_is_filled_from_its_storage() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).f.bw = 4; (*im).f.bh = 4; (*im).f.bpb = 8 }
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Zero);
        let ev = sys::take().0;
        let k = kinds(&ev);
        assert_eq!(k, vec!["imgbar", "copyimg", "upcur", "fullbar"], "{:?}", k);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).from_mem }, 1);
    }

    #[test]
    fn a_compressed_zero_image_without_storage_records_nothing_but_the_barrier() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).f.bw = 4; (*im).f.bh = 4; (*im).f.bpb = 8; (*im).mem = std::ptr::null() }
        let t = TexObj::default();
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Zero);
        assert_eq!(kinds(&sys::take().0), vec!["imgbar", "fullbar"]);
    }

    #[test]
    fn a_tracked_image_is_uploaded_and_barriered_where_the_batch_ended() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Track);
        let k = kinds(&sys::take().0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).track }, 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).from_mem }, 1);
        assert_eq!(c.up_modes[Mode::Track as usize], 1);
        assert_eq!(k.last(), Some(&"fullbar"));
        assert!(k.contains(&"upcur"));
    }

    /// The first use of a buffer texture's image, recorded into `cb`; what was recorded.
    fn first_of_buffer(cb: usize, mode: Mode, change: impl FnOnce(*mut Img)) -> Vec<&'static str> {
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).d.target = TARGET_BUFFER;
            (*im).f.bpb = 4;
            ((*im).w, (*im).h) = (1024, 1);
        }
        change(im);
        let mem = vec![0u8; 64 * 64];
        let mut t = tex(mem.as_ptr().cast_mut());
        t.d.target = TARGET_BUFFER;
        t.l.size = 4096;
        first_use(&mut c, im, &t, VkCommandBuffer(cb), mode);
        kinds(&sys::take().0)
    }

    #[test]
    fn a_buffer_texture_uploaded_into_the_batch_leaves_its_barrier_to_the_batch_s_end() {
        let _g = crate::gfx::tex::sys::test_lock();
        sys::set_make(|m| (m.up_here, m.rp_cb, m.bar_full) = (true, 5, false));
        for mode in [Mode::Track, Mode::Fill] {
            let k = first_of_buffer(1005, mode, |_| ());
            assert_eq!(k.first(), Some(&"imgnew"), "{k:?}");
            assert!(k.contains(&"copyimg") && !k.contains(&"fullbar") && !k.contains(&"imgbar"), "{k:?}");
        }
        let full = |k: Vec<&'static str>| assert!(k.contains(&"imgbar") && !k.contains(&"imgnew") && k.last() == Some(&"fullbar"), "{k:?}");
        // in the submission itself its readers may be next
        full(first_of_buffer(5, Mode::Track, |_| ()));
        // an image, whose content may come another way
        full(first_of_buffer(1005, Mode::Track, |im| unsafe { (*im).d.target = crate::gfx::tex_layout::TARGET_2D }));
        // cleared, not copied
        full(first_of_buffer(1005, Mode::Zero, |_| ()));
        // not in a batch
        sys::set_make(|m| m.up_here = false);
        full(first_of_buffer(1005, Mode::Track, |_| ()));
        // DM_VK_BAR_SCOPE=0: as before
        sys::set_make(|m| (m.up_here, m.bar_full) = (true, true));
        full(first_of_buffer(1005, Mode::Track, |_| ()));
        sys::set_make(|m| (m.up_here, m.rp_cb, m.bar_full) = (false, 0, false));
    }

    #[test]
    fn an_upload_that_went_on_in_the_submission_ends_with_its_barrier() {
        let _g = crate::gfx::tex::sys::test_lock();
        drop(fresh());
        sys::set_make(|m| (m.up_here, m.rp_cb, m.bar_full) = (true, 5, false));
        uploaded(VkCommandBuffer(1005), true);
        assert!(sys::take().0.is_empty());
        uploaded(VkCommandBuffer(5), true);
        assert_eq!(kinds(&sys::take().0), ["fullbar"]);
        uploaded(VkCommandBuffer(1005), false);
        assert_eq!(kinds(&sys::take().0), ["fullbar"]);
        uploaded(VkCommandBuffer::NULL, false);
        assert!(sys::take().0.is_empty());
        sys::set_make(|m| (m.up_here, m.rp_cb) = (false, 0));
    }

    #[test]
    fn a_null_up_cur_ends_the_first_use_without_a_barrier() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        // up_cur answers null: none could be begun after a GPU hang
        sys::set_make(|m| m.up_cur_null = true);
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Fill);
        let k = kinds(&sys::take().0);
        assert_eq!(k.last(), Some(&"upcur"), "{:?}", k);
        assert!(!k.contains(&"fullbar"));
        assert_eq!(c.up_modes[Mode::Fill as usize], 1);
    }

    #[test]
    fn a_family_image_keeps_the_bytes_it_drew() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        // SAFETY: im is the image under test.
        unsafe { (*im).m.mark_fam() };
        sys::set_make(|m| m.fam_use = (VKIF_USE_KEEP, VkBuffer(3), 4096));
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Zero);
        let ev = sys::take().0;
        // KEEP with Zero: nothing filled, nothing cleared, one barrier
        assert_eq!(kinds(&ev), vec!["imgbar", "famuse", "fullbar"]);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).mode }, Mode::Zero as u8);
        assert_eq!(c.up_modes[Mode::Zero as usize], 1);
    }

    #[test]
    fn a_family_image_of_the_first_use_is_zeroed_whole() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        // SAFETY: im is the image under test.
        unsafe { (*im).m.mark_fam() };
        sys::set_make(|m| m.fam_use = (VKIF_USE_ALL, VkBuffer(3), 4096));
        first_use(&mut c, im, &t, VkCommandBuffer(1), Mode::Fill);
        let ev = sys::take().0;
        // ALL fills the whole allocation, then the barrier; Fill is not Zero, so the image is its own
        let k = kinds(&ev);
        assert_eq!(&k[..4], &["imgbar", "famuse", "fill", "fullbar"][..], "{:?}", k);
        assert_eq!(c.up_modes[Mode::Fill as usize], 1);
    }

    #[test]
    fn a_gpu_write_joins_the_ranges_and_a_later_one_declines() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        // SAFETY: im is the image under test.
        unsafe { (*im).mem = mem.as_ptr() }
        // SAFETY: im is the image under test.
        unsafe { (*im).tf_up = 1 }
        gpu_wrote(&mut c, im);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).tf_gpu }, 1);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).tf_in }, 1);
        // its own write does not count against it: nothing over the storage but itself
        assert!(!skip_followed(&mut c, im));
        // another GPU-written image of a live pool over the same storage, newer than its upload: declined
        let other = img();
        // SAFETY: other is the image under test.
        unsafe { (*other).mem = mem.as_ptr(); (*other).gpu_owned = 1 }
        gpu_wrote(&mut c, other);
        // SAFETY: other is the image under test.
        assert_eq!(unsafe { (*other).tf_gpu }, 2);
        assert!(skip_followed(&mut c, im));
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).track }, 0);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).tf }, 0);
        // an upload after it: taken again
        // SAFETY: im is the image under test.
        unsafe { (*im).tf_up = 9 }
        assert!(!skip_followed(&mut c, im));
        // both times it was taken: the self-excluded one and this one
        assert_eq!(c.tf_n[Step::Reup as usize], 2);
    }

    #[test]
    fn reupload_ok_is_the_c_comparison() {
        assert!(reupload_ok(5, 5));
        assert!(reupload_ok(4, 5));
        assert!(!reupload_ok(6, 5));
    }

    #[test]
    fn pkg_stats_counts_the_first_uses() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        c.up_modes[Mode::Zero as usize] = 7; // not counted
        c.up_modes[Mode::Track as usize] = 2;
        c.up_modes[Mode::Fill as usize] = 3;
        c.up_modes[Mode::Sparse as usize] = 4;
        c.reup = 6;
        assert_eq!(pkg_stats(&c), (9, 6));
    }

    #[test]
    fn a_multisampled_texture_is_zero_and_asks_nothing() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let mem = vec![0u8; 64 * 64];
        let mut t = tex(mem.as_ptr().cast_mut());
        t.d.samples = 4;
        let f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
        let out = first_mode(&mut c, &t, &f, false, false, Use { sampled: true, storage: false, copy_src: false });
        assert_eq!(out.mode, Mode::Zero);
    }

    #[test]
    fn a_cpu_written_texture_is_tracked_and_counted() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        let f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
        sys::set_make(|m| m.span = true);
        let out = first_mode(&mut c, &t, &f, true, false, Use { sampled: false, storage: false, copy_src: false });
        assert_eq!(out.mode, Mode::Track);
        // the storage lies outside every tracked range: a fill, not a track
        sys::set_make(|m| m.span = false);
        let out = first_mode(&mut c, &t, &f, true, false, Use { sampled: false, storage: false, copy_src: false });
        assert_eq!(out.mode, Mode::Fill);
    }
}
