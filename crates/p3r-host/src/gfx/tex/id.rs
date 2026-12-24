//! The view and the answers of one texture ID (`vka_tex.c` 4308-4541, 4787-4945 and 5010-5019): what a
//! draw binds, and what the draw and the reports ask about the ID.
//!
//! [`id_view`] is the whole of it: the registration under the lock, the image made outside it, the hold
//! given back on every way out, and the pool slot written after the last unlock.

use super::cache;
use super::fmt;
use super::get;
use super::learn;
use super::own::own as img_own;
use super::pool_reads;
use super::registry::Entry;
use super::remake;
use super::rules;
use super::slots;
use super::sys;
use super::tables;
use super::tables_vk;
use super::twin;
use super::viewof;
use super::wback;
use crate::gfx::tex_layout::TARGET_BUFFER;
use crate::gfx::vka::tex::{Fmt, Img};
use crate::gfx::vk::*;

/// `DMSH_VK_DIM_MS`: the binding asks for a multisampled view.
const DIM_MS: u8 = 16;
/// `NVN_TEXTURE_FLAGS_IMAGE`.
const F_IMAGE: i32 = 0x4;
/// `buf_feats`' cache: at most this many formats.
const BUFEATS: usize = 64;

/// What [`id_view`] hands back beside the view: the image it was made of, the format the view is in and
/// the registration's stamp, taken under the same lock as the registration.
pub struct Out {
    pub im: *mut Img,
    pub actual: VkFormat,
    pub stamp: tables::Stamp,
}

impl Out {
    /// An empty answer: no image, no format, a stamp of serial 0.
    pub fn new() -> Out {
        Out { im: std::ptr::null_mut(), actual: VK_FORMAT_UNDEFINED, stamp: cache::stamp(0) }
    }
}

impl Default for Out {
    fn default() -> Out {
        Out::new()
    }
}

/// `id_view`: the view texture ID `id` stands for in the shape the shader's binding names.
///
/// `storage` is the binding's `VKA_VIEW_*` bits; only [`rules::VIEW_STORAGE`] of it reaches the image.
/// `force` is a view format of the same texel size as the texture's (a host pass's own storage view).
/// Runs WITHOUT the cache's lock and takes it for each part.
pub fn id_view(id: i32, cb: VkCommandBuffer, dim: u8, storage: i32, force: VkFormat, out: &mut Out) -> VkImageView {
    // a shader image the shader only reads is not a write
    let writes = rules::view_writes(storage);
    let storage = storage & rules::VIEW_STORAGE;
    let (mut e, e0);
    {
        let c = cache::lock();
        let Some(te) = c.reg.lookup(id) else { return VkImageView::NULL };
        if id <= 0 || te.t.serial == 0 {
            return VkImageView::NULL;
        }
        e = te.clone();
        e0 = e;
        out.stamp = cache::stamp(e.t.serial);
        // bound to an image slot: image intent
        if storage != 0 {
            e.t.d.flags |= F_IMAGE;
        }
    }
    sys::pool_use(true);
    get::set_first(storage == 0, storage != 0);
    let im = if slots::dead(id, &e) { std::ptr::null_mut() } else { get::get(&e.t, cb) };
    get::set_first(false, false);
    sys::pool_use(false);
    if im.is_null() {
        return VkImageView::NULL;
    }
    {
        let _c = cache::lock();
        // SAFETY: im is a live image.
        unsafe { (*im).holds += 1 };
    }
    let vt = twin::dim_view_type(dim);
    if vt < 0 {
        return unhold(im);
    }
    // the multisample test compares the shader's bit with the image's own
    // SAFETY: im is a live image.
    let samples = unsafe { (*im).samples };
    if (dim & DIM_MS != 0) != (samples > 1) {
        return unhold(im);
    }
    // The sampled type must be the view format's class: another class is undefined in Vulkan. The view's,
    // not the image's: a texture view may name another format of the same texel size.
    // SAFETY: im is a live image.
    let vf = view_fmt(&e, im);
    // SAFETY: im is a live image.
    let aspect = unsafe { (*im).aspect };
    let ovr = if force != VK_FORMAT_UNDEFINED {
        let (bw, bh, bpb) = (vf.bw, vf.bh, vf.bpb);
        if bw != 1 || bh != 1 || bpb as i32 != learn::bytes(force) || aspect != VK_IMAGE_ASPECT_COLOR_BIT {
            return unhold(im);
        }
        // the view's own format is no reinterpretation
        if force == vf.vk {
            VK_FORMAT_UNDEFINED
        } else {
            force
        }
    } else {
        match twin::fmt_ovr(&vf, dim, storage != 0, aspect) {
            Some(o) => o,
            None => return unhold(im),
        }
    };
    // a storage view in a format the image's list lacks: learned, the image remade below
    let need = if storage != 0 { remake::learn_fmt(if ovr != VK_FORMAT_UNDEFINED { ovr } else { vf.vk }, im) } else { VK_FORMAT_UNDEFINED };
    // SAFETY: im is a live image.
    let z = unsafe { (*im).m.z() };
    if storage != 0 && z {
        // a shader image: memory of its own before the draw writes it
        let owned = {
            let mut c = cache::lock();
            img_own(&mut c, im, cb)
        };
        if owned == 2 {
            slots::rewrite_now(im);
        }
    }
    if storage != 0 {
        // SAFETY: im is a live image.
        let (usage, rsc) = unsafe { ((*im).usage, (*im).rsc) };
        if usage & VK_IMAGE_USAGE_STORAGE_BIT == 0 || need != VK_FORMAT_UNDEFINED || rsc != 0 {
            let ok = {
                let mut c = cache::lock();
                remake::storage_upgrade(&mut c, im, cb, need)
            };
            // a failed upgrade is a refusal only when the image has no storage use
            // SAFETY: im is a live image.
            if ok == 0 && unsafe { (*im).usage } & VK_IMAGE_USAGE_STORAGE_BIT == 0 {
                return unhold(im);
            }
            if ok == 2 {
                slots::rewrite_now(im);
            }
        }
    }
    // Bound as a shader image the shader writes: the GPU writes it, so its storage is no longer its
    // content. A shader image only read is not a write.
    // SAFETY: im is a live image.
    if writes && unsafe { (*im).is_video } == 0 {
        wback::written(im, -1, wback::Bc::Full, file!(), line!() as i32);
    }
    // SAFETY: im is a live image.
    if storage == 0 && unsafe { (*im).usage } & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return unhold(im);
    }
    out.im = im;
    // Strict for a class reinterpretation, and for a shader image in another format than the image's
    // SAFETY: im is a live image.
    let f_vk = unsafe { (*im).f.vk };
    let strict = ovr != VK_FORMAT_UNDEFINED || (storage != 0 && vf.vk != f_vk);
    // a sampled view in a format the image's list lacks: the image remade with it first. The lock only
    // when such a view is asked or a remake waits.
    let mut rv = if storage != 0 {
        VK_FORMAT_UNDEFINED
    } else if ovr != VK_FORMAT_UNDEFINED {
        ovr
    } else if e.img {
        vf.vk
    } else {
        // the view format's own, not the image's: textures of one memory share an image of another format
        vf.view
    };
    if rv == f_vk || rv == fmt::raw_unorm_twin(f_vk) {
        rv = VK_FORMAT_UNDEFINED;
    }
    if rv != VK_FORMAT_UNDEFINED || cache::relist_npend() != 0 {
        let mut c = cache::lock();
        remake::relist_step(&mut c, im, cb, rv);
    }
    let vw = viewof::view_of(&e, im, vt, storage != 0, ovr, strict, Some(&mut out.actual));
    // The pool table's slot: the texture's own view, written only when it changes. Its view is that of the
    // registration WITHOUT the IMAGE flag added, and not with `force`.
    let mut sv = VkImageView::NULL;
    if tables_vk::set().0 != 0 && !vw.is_null() && force == VK_FORMAT_UNDEFINED && id > 0 && id < if e0.img { tables_vk::img_slots() as i32 } else { tables_vk::tex_slots() as i32 } {
        sv = if slots::dead(id, &e0) { VkImageView::NULL } else { viewof::view_of(&e0, im, -1, false, VK_FORMAT_UNDEFINED, false, None) };
    }
    // SAFETY: im is a live image.
    let serial = unsafe { (*im).serial };
    let put;
    {
        let mut c = cache::lock();
        put = !sv.is_null() && slots::put(&mut c, if e0.img { 2 } else { 0 }, id, sv.0 as usize, serial);
        if put && !e0.img {
            if let Some(s) = pool_reads::state(&mut c) {
                if id >= 0 && (id as usize) < s.len() {
                    s[id as usize] &= !pool_reads::NULL;
                }
            }
        }
        c.unhold(im);
    }
    if put {
        let di = VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: sv, imageLayout: VK_IMAGE_LAYOUT_GENERAL };
        let wr = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: tables_vk::set(),
            dstBinding: if e0.img { 2 } else { 0 },
            dstArrayElement: id as u32,
            descriptorCount: 1,
            descriptorType: if e0.img { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE } else { VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE },
            pImageInfo: &di,
            ..Default::default()
        };
        sys::desc_write(tables_vk::set(), std::slice::from_ref(&wr));
    }
    vw
}

/// `im_unhold_locked` under the lock: a way out of [`id_view`] after the hold.
fn unhold(im: *mut Img) -> VkImageView {
    let mut c = cache::lock();
    c.unhold(im);
    VkImageView::NULL
}

/// `view_fmt`: the format texture `e` is viewed in — its texture view's, else its own.
fn view_fmt(e: &Entry, im: *mut Img) -> Fmt {
    // SAFETY: im is a live image.
    let own = unsafe { (*im).f };
    fmt::of(view_nf(e)).unwrap_or(own)
}

/// The NVN format a registration is read in: its view's when it sets one, else the texture's.
fn view_nf(e: &Entry) -> i32 {
    if e.has_v && e.v.set_format() {
        e.v.format as i32
    } else {
        e.t.d.format
    }
}

/// `vka_tex_id_view`.
pub fn view(id: i32, cb: VkCommandBuffer, dim: u8, storage: i32) -> VkImageView {
    id_view(id, cb, dim, storage, VK_FORMAT_UNDEFINED, &mut Out::new())
}

/// `vka_tex_id_view_bits`: the replay's own storage view of the image as R32_UINT, its texels' 32-bit
/// words. The bindless table is not written.
pub fn view_bits(id: i32, cb: VkCommandBuffer) -> VkImageView {
    id_view(id, cb, 1, rules::VIEW_STORAGE, VK_FORMAT_R32_UINT, &mut Out::new())
}

/// `vka_tex_id_view_decl`: a shader image declared in format `decl`, viewed in it when it has the texel
/// size of the format the texture is viewed in; unbound otherwise. The pair learned is for this run only.
pub fn view_decl(id: i32, cb: VkCommandBuffer, dim: u8, storage: i32, decl: VkFormat, actual: &mut VkFormat) -> VkImageView {
    learn::set_run(true);
    let mut out = Out::new();
    let v = id_view(id, cb, dim, storage, decl, &mut out);
    learn::set_run(false);
    *actual = out.actual;
    v
}

/// `vka_tex_id_img`: the image of texture ID id, or none.
pub fn img(id: i32, cb: VkCommandBuffer) -> *mut Img {
    let e = {
        let c = cache::lock();
        match c.reg.lookup(id) {
            Some(te) if id > 0 && te.t.serial != 0 => te.clone(),
            _ => return std::ptr::null_mut(),
        }
    };
    sys::pool_use(true);
    let im = if slots::dead(id, &e) { std::ptr::null_mut() } else { get::get(&e.t, cb) };
    sys::pool_use(false);
    im
}

/// `vka_tex_id_target`: what texture ID id's target is, or -1.
pub fn target(id: i32) -> i32 {
    let c = cache::lock();
    match c.reg.lookup(id) {
        Some(te) if id > 0 && te.t.serial != 0 => {
            if te.has_v && te.v.set_target() {
                te.v.target as i32
            } else {
                te.t.d.target
            }
        }
        _ => -1,
    }
}

/// `vka_tex_id_vkfmt`: the Vulkan format texture ID id is viewed in, UNDEFINED for none. Not its image's:
/// textures of one memory and shape share an image made in the first one's format.
pub fn vkfmt(id: i32) -> VkFormat {
    let c = cache::lock();
    match c.reg.lookup(id) {
        Some(te) if id > 0 && te.t.serial != 0 => fmt::of(view_nf(te)).map_or(VK_FORMAT_UNDEFINED, |f| f.vk),
        _ => VK_FORMAT_UNDEFINED,
    }
}

/// `vka_tex_id_texel`: the bytes of texture ID id's texel in the format it is viewed in, 0 for a
/// block-compressed format or none.
pub fn texel(id: i32) -> (i32, VkFormat) {
    let c = cache::lock();
    match c.reg.lookup(id) {
        Some(te) if id > 0 && te.t.serial != 0 => match fmt::of(view_nf(te)) {
            Some(f) => (if f.bw == 1 && f.bh == 1 { f.bpb as i32 } else { 0 }, f.vk),
            None => (0, VK_FORMAT_UNDEFINED),
        },
        _ => (0, VK_FORMAT_UNDEFINED),
    }
}

/// `vka_tex_id_class`: the numeric class of the format texture ID id is viewed in: 1 uint, 2 sint,
/// 0 float / normalized / depth / none.
pub fn class(id: i32) -> i32 {
    let c = cache::lock();
    match c.reg.lookup(id) {
        Some(te) if id > 0 && te.t.serial != 0 => match fmt::of(view_nf(te)) {
            Some(f) if f.kind == 1 => 1,
            Some(f) if f.kind == 2 => 2,
            _ => 0,
        },
        _ => 0,
    }
}

/// `vka_tex_id_buffer`: a buffer texture of texture ID id: its storage's guest address, its element
/// count and its NVN format. None = not a live buffer texture.
pub fn buffer(id: i32) -> Option<(usize, u32, i32)> {
    let c = cache::lock();
    let Some(te) = c.reg.lookup(id) else { return None };
    if id <= 0 || te.t.serial == 0 {
        return None;
    }
    let tgt = if te.has_v && te.v.set_target() { te.v.target as i32 } else { te.t.d.target };
    if tgt != TARGET_BUFFER || te.t.mem.is_null() || slots::dead(id, te) {
        return None;
    }
    Some((te.t.mem as usize, te.t.d.width, view_nf(te)))
}

/// `buf_feats`: the texel buffer use of a format, cached for at most 64 formats.
fn buf_feats(f: VkFormat) -> VkFormatFeatureFlags {
    static CACHE: std::sync::Mutex<Vec<(VkFormat, VkFormatFeatureFlags)>> = std::sync::Mutex::new(Vec::new());
    {
        let g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = g.iter().find(|(k, _)| *k == f) {
            return e.1;
        }
    }
    let ff = sys::format_buffer_features(f);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() < BUFEATS {
        g.push((f, ff));
    }
    ff
}

/// `vka_tex_id_tbuf`: a buffer texture as a texel buffer. `want` is the numeric class the shader
/// declares; a texture of another class of the same texel size is read through its class twin. None =
/// the ID is no buffer texture, the format has no texel buffer use, or it is not whole texels.
pub fn tbuf(id: i32, want: i32, storage: i32) -> Option<(usize, u64, VkFormat, u32)> {
    let c = cache::lock();
    let Some(te) = c.reg.lookup(id) else { return None };
    if id <= 0 || te.t.serial == 0 || te.t.d.target != TARGET_BUFFER || te.t.mem.is_null() {
        return None;
    }
    let Some(f) = fmt::of(view_nf(te)) else { return None };
    if f.bw != 1 || f.bh != 1 || f.kind >= 3 || f.bpb == 0 {
        return None;
    }
    let have = if f.kind == 1 { 1 } else if f.kind == 2 { 2 } else { 0 };
    let mut vf = f.vk;
    if want != have {
        vf = twin::class_twin(f.vk, want);
    }
    let mut n = (te.t.d.width as u64).wrapping_mul(f.bpb as u64);
    if te.t.l.size != 0 && n > te.t.l.size {
        n = te.t.l.size / f.bpb as u64 * f.bpb as u64;
    }
    let need = if storage != 0 { VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT } else { VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT };
    if vf == VK_FORMAT_UNDEFINED || n == 0 || buf_feats(vf) & need == 0 {
        return None;
    }
    Some((te.t.mem as usize, n, vf, f.bpb as u32))
}

/// `vka_tex_id_in_pass`: texture ID id stands for an image the open pass draws into: 1 = colour
/// attachment, 2 = depth / stencil attachment, 0 = neither.
pub fn in_pass(id: i32) -> i32 {
    if viewof::fb_n() == 0 || id <= 0 {
        return 0;
    }
    let c = cache::lock();
    let Some(te) = c.reg.lookup(id) else { return 0 };
    if te.t.serial == 0 {
        return 0;
    }
    let im = c.map_get(te.t.serial).unwrap_or(std::ptr::null_mut());
    if im.is_null() || !viewof::in_fb(im) {
        return 0;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).f.kind } >= 3 {
        2
    } else {
        1
    }
}

/// `vka_tex_id_storage_pending`: the image of texture ID id must be remade before the pass goes on.
pub fn storage_pending(id: i32) -> bool {
    let c = cache::lock();
    let Some(te) = c.reg.lookup(id) else { return false };
    if id <= 0 || te.t.serial == 0 {
        return false;
    }
    let im = c.map_get(te.t.serial).unwrap_or(std::ptr::null_mut());
    if im.is_null() {
        return false;
    }
    // SAFETY: im is a live image.
    let im = unsafe { &*im };
    // a zero-shared image gets memory of its own: outside the pass too. - rb_holds: a texture readback's
    // hold does not put the upgrade off, so the pass is ended for it as for an image nobody holds.
    (im.usage & VK_IMAGE_USAGE_STORAGE_BIT == 0 && remake::storage_able(im, VK_FORMAT_UNDEFINED) && im.holds - im.rb_holds as i32 == 0) || im.m.z() || im.rsc != 0
}

/// `vka_tex_id_pending`: the image of texture ID id is not made yet, or its image waits to be remade with
/// a view format in its list, outside the pass.
pub fn pending(id: i32) -> bool {
    let mut c = cache::lock();
    let Some(te) = c.reg.lookup(id) else { return false };
    let mut r = id > 0 && te.t.serial != 0 && c.map_get(te.t.serial).is_none();
    if !r {
        r = remake::relist_pending(&mut c, id);
    }
    r
}

/// The registration and its image, or none when the ID is not registered. `Some(null)` is an image the
/// map remembers as refused.
fn registered(id: i32) -> Option<(Entry, *mut Img, bool)> {
    let c = cache::lock();
    let te = c.reg.lookup(id)?;
    if id <= 0 || te.t.serial == 0 {
        return None;
    }
    let e = te.clone();
    let im = c.map_get(e.t.serial).unwrap_or(std::ptr::null_mut());
    Some((e, im, c.map_get(e.t.serial).is_some()))
}

/// `vka_tex_id_desc`: what texture ID id is, for a report: its texture, the registration's view and the
/// image (or why there is none).
pub fn desc(id: i32) -> String {
    let Some((e, im, in_map)) = registered(id) else { return "not registered".to_owned() };
    let v = e.has_v.then_some(&e.v);
    // SAFETY: im is a live image, or null.
    let (w, h, d, l, usage) = if im.is_null() {
        (0, 0, 0, 0, 0)
    } else {
        unsafe { ((*im).w, (*im).h, (*im).depth, (*im).layers, (*im).usage) }
    };
    format!(
        "serial {} target {} format {} {}x{}x{} levels {} flags {}{}; view target {} layers {}+{} format {}; image {} {}x{}x{} layers {} usage {}",
        e.t.serial,
        e.t.d.target,
        hex(e.t.d.format as u64),
        e.t.d.width,
        e.t.d.height,
        e.t.d.depth,
        e.t.d.levels,
        hex(e.t.d.flags as u64),
        if e.img { " (image slot)" } else { "" },
        v.map_or(-1, |v| if v.set_target() { v.target as i32 } else { -1 }),
        v.map_or(0, |v| if v.set_layers() { v.min_layer as u32 } else { 0 }),
        v.map_or(0, |v| if v.set_layers() { v.nlayers as u32 } else { 0 }),
        hex(v.map_or(0, |v| if v.set_format() { v.format } else { 0 }) as u64),
        if !im.is_null() { "made" } else if in_map { "refused" } else { "not made" },
        w,
        h,
        d,
        l,
        hex(usage as u64)
    )
}

/// `vka_tex_id_peek`: a texture ID and what it stands for, with the guest storage and the image, to tell
/// which textures share an image.
pub fn peek(id: i32) -> String {
    let Some((e, im, in_map)) = registered(id) else { return "not registered".to_owned() };
    let v = e.has_v.then_some(&e.v);
    // SAFETY: im is a live image, or null.
    let (ims, imm, iw, ih, il, iv, fv) = if im.is_null() {
        (0u64, 0usize, 0u32, 0u32, 0u32, 0u32, 0i32)
    } else {
        unsafe { ((*im).serial, (*im).mem as usize, (*im).w, (*im).h, (*im).layers, (*im).levels, (*im).f.vk as i32) }
    };
    format!(
        "serial {} target {} format {} {}x{}x{} levels {} mem {} flags {} stride {} packaged block height {} (0 = automatic); view target {} levels {}+{} layers {}+{}; image {} serial {} mem {} {}x{} layers {} levels {} vk {}",
        e.t.serial,
        e.t.d.target,
        hex(e.t.d.format as u64),
        e.t.d.width,
        e.t.d.height,
        e.t.d.depth,
        e.t.d.levels,
        slots::ptr(e.t.mem as usize),
        hex(e.t.d.flags as u64),
        e.t.d.stride,
        e.t.d.pkg_block_h,
        v.map_or(-1, |v| if v.set_target() { v.target as i32 } else { -1 }),
        v.map_or(0, |v| if v.set_levels() { v.base_level as u32 } else { 0 }),
        v.map_or(0, |v| if v.set_levels() { v.nlevels as u32 } else { 0 }),
        v.map_or(0, |v| if v.set_layers() { v.min_layer as u32 } else { 0 }),
        v.map_or(0, |v| if v.set_layers() { v.nlayers as u32 } else { 0 }),
        if !im.is_null() { "made" } else if in_map { "refused" } else { "not made" },
        ims,
        slots::ptr(imm),
        iw,
        ih,
        il,
        iv,
        fv
    )
}

/// `vka_samp_peek`: the registered sampler's wrap modes, filters, lod range and border as the replay
/// resolves the ID now, with the registration's version.
pub fn samp_peek(id: i32) -> String {
    let c = cache::lock();
    if id <= 0 || (id as usize) >= c.samp.sreg.len() {
        return format!("sampler ID {id} not registered (default clamp sampler)");
    }
    let p = &c.samp.sreg[id as usize];
    let cached = (id as usize) < c.samp.sres.len() && (c.samp.sres[id as usize][0].0 != 0 || c.samp.sres[id as usize][1].0 != 0);
    format!(
        "wrap {},{},{} filter min {} mag {} lod {}..{} bias {} aniso {} border {},{},{},{} version {} cached {}",
        p.ws,
        p.wt,
        p.wr,
        p.minf,
        p.magf,
        c_g(p.lod_min as f64),
        c_g(p.lod_max as f64),
        c_g(p.lod_bias as f64),
        c_g(p.aniso as f64),
        c_g(p.border[0] as f64),
        c_g(p.border[1] as f64),
        c_g(p.border[2] as f64),
        c_g(p.border[3] as f64),
        super::registry::sver(id),
        if cached { "yes" } else { "no" }
    )
}

/// C's `%#x`: `0` for zero, where Rust writes `0x0`.
fn hex(v: u64) -> String {
    if v == 0 {
        "0".to_owned()
    } else {
        format!("{v:#x}")
    }
}

/// C's `%g` at its default precision: six significant digits, `%e` when the exponent is below -4 or at
/// least the precision, trailing zeros removed and the exponent kept as `%e` writes it.
pub fn c_g(v: f64) -> String {
    if v.is_nan() {
        return if v.is_sign_negative() { "-nan".to_owned() } else { "nan".to_owned() };
    }
    if v.is_infinite() {
        return if v.is_sign_negative() { "-inf".to_owned() } else { "inf".to_owned() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".to_owned() } else { "0".to_owned() };
    }
    const P: i32 = 6;
    let e = v.abs().log10().floor() as i32;
    if e < -4 || e >= P {
        return trim(&exp(&format!("{:.*e}", (P - 1) as usize, v)));
    }
    trim(&format!("{:.*}", (P - 1 - e).max(0) as usize, v))
}

/// The exponent of a `%e` result as C writes it: a sign and at least two digits.
fn exp(s: &str) -> String {
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    format!("{m}e{e:+03}")
}

/// Removes the trailing zeros of a `%e` or `%f` result, as `%g` does.
fn trim(s: &str) -> String {
    match s.split_once('e') {
        Some((m, e)) => format!("{}e{}", m.trim_end_matches('0').trim_end_matches('.'), e),
        None => s.trim_end_matches('0').trim_end_matches('.').to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::{self, Cache};
    use super::super::registry::TexObj;
    use super::super::viewof;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D, TARGET_BUFFER};
    use crate::gfx::vka::tex::Fmt;

    /// One test at a time: the cache, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;
    const D16: VkFormat = VK_FORMAT_D16_UNORM;

    fn setup() {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.feats.push((RGBA8, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT));
            m.feats.push((D16, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT));
            m.feat_default = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT;
            m.views.push((VK_SUCCESS, VkImageView(21)));
            m.fmt_props.push((VK_SUCCESS, VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() }));
            m.created.push((VK_SUCCESS, VkImage(7)));
            m.reqs = VkMemoryRequirements { size: 4096, alignment: 4096, memoryTypeBits: 3 };
            m.mem_types.push(1);
            m.mem_types.push(1);
            m.bind = VK_SUCCESS;
        });
        viewof::feedback(&[], &[]);
        *cache::lock() = Cache::new();
    }

    /// A registered ID whose serial has an image of `usage` and `samples`, held `holds` times.
    fn put(id: i32, fmt: i32, usage: u32, samples: u32, holds: i32) -> *mut Img {
        let mut c = cache::lock();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 1000 + id as u64;
            (*im).d = TexDesc { target: TARGET_2D, format: fmt, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 4096, layer_size: 4096, align: 256, layers: 1, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: RGBA8, view: RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = samples;
            (*im).refs = 1;
            (*im).img = VkImage(9);
            (*im).usage = usage;
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).fl.any = 1;
            (*im).holds = holds;
        }
        c.map_put(1000 + id as u64, im);
        let mut t = TexObj::default();
        t.serial = 1000 + id as u64;
        t.d = TexDesc { target: TARGET_2D, format: fmt, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
        c.reg.register(id, Some(&t), None, false, 0);
        im
    }

    fn holds_of(im: *mut Img) -> i32 {
        let _c = cache::lock();
        unsafe { (*im).holds }
    }

    fn out() -> Out {
        Out::new()
    }

    #[test]
    fn every_early_return_gives_the_hold_back() {
        let _g = guard();
        // no registration at all: no hold was taken
        setup();
        assert!(id_view(7, VkCommandBuffer::NULL, 1, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        // a registration with no serial
        setup();
        {
            let mut c = cache::lock();
            let t = TexObj::default();
            c.reg.register(7, Some(&t), None, false, 0);
        }
        assert!(id_view(7, VkCommandBuffer::NULL, 1, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        // a dim that is not 1D, 2D, 3D or cube: after the hold
        setup();
        let im = put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 3);
        assert!(id_view(7, VkCommandBuffer::NULL, 7, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        assert_eq!(holds_of(im), 3);
        // the shader's multisample bit against the image's own
        setup();
        let im = put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 3);
        assert!(id_view(7, VkCommandBuffer::NULL, 1 | DIM_MS, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        assert_eq!(holds_of(im), 3);
        // a forced format of another texel size
        setup();
        let im = put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 3);
        assert!(id_view(7, VkCommandBuffer::NULL, 1, 0, VK_FORMAT_R8_UINT, &mut out()).is_null());
        assert_eq!(holds_of(im), 3);
        // a depth format read as uint: no class twin
        setup();
        let im = put(7, 0x32, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 3);
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: D16, view: D16, kind: 3, srgb: 0, bpb: 2, bw: 1, bh: 1 };
        }
        assert!(id_view(7, VkCommandBuffer::NULL, 1 | 128, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        assert_eq!(holds_of(im), 3);
        // a sampled view of an image without sampled use
        setup();
        let im = put(7, 0x25, 0, 1, 3);
        assert!(id_view(7, VkCommandBuffer::NULL, 1, 0, VK_FORMAT_UNDEFINED, &mut out()).is_null());
        assert_eq!(holds_of(im), 3);
    }

    #[test]
    fn a_sampled_view_is_made_and_its_slot_is_not_written_without_a_set() {
        let _g = guard();
        setup();
        let im = put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 0);
        let mut o = out();
        let v = id_view(7, VkCommandBuffer::NULL, 1, 0, VK_FORMAT_UNDEFINED, &mut o);
        assert_eq!(v, VkImageView(21));
        assert_eq!(o.im, im);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 0);
        // the view was made, and no descriptor write: the bindless set is not made in a test
        let ev = sys::events();
        assert_eq!(ev.iter().filter(|e| e.what == "view").count(), 1);
        assert_eq!(ev.iter().filter(|e| e.what == "dwrite").count(), 0);
    }

    #[test]
    fn a_forced_view_of_the_image_s_own_format_is_no_override() {
        let _g = guard();
        setup();
        let _im = put(7, 0x25, VK_IMAGE_USAGE_STORAGE_BIT, 1, 0);
        let mut o = out();
        // force == the view's own format: no override, and the pool slot is not written (force)
        let v = id_view(7, VkCommandBuffer::NULL, 1, rules::VIEW_STORAGE, RGBA8, &mut o);
        assert_eq!(v, VkImageView(21));
        assert_eq!(o.actual, RGBA8);
    }

    #[test]
    fn a_storage_view_remakes_its_image_before_the_view_is_made() {
        let _g = guard();
        setup();
        // the image is made without storage use, so the binding remakes it with it
        let im = put(7, 0x25, VK_IMAGE_USAGE_TRANSFER_DST_BIT, 1, 0);
        let cb = VkCommandBuffer(5);
        let before = sys::events();
        let mut o = out();
        let v = id_view(7, cb, 1, rules::VIEW_STORAGE, VK_FORMAT_UNDEFINED, &mut o);
        assert_eq!(v, VkImageView(21));
        assert_eq!(o.im, im);
        // SAFETY: im is the image under test.
        assert_ne!(unsafe { (*im).usage } & VK_IMAGE_USAGE_STORAGE_BIT, 0);
        // SAFETY: im is the image under test, and the hold was given back.
        assert_eq!(unsafe { (*im).holds }, 0);
        // the new image is made and bound, its content copied, and only then the view of it
        let ev: Vec<&str> = sys::events()[before.len()..].iter().map(|e| e.what).collect();
        let at = |w: &str| ev.iter().position(|&e| e == w).unwrap_or_else(|| panic!("{w} not in {ev:?}"));
        assert!(at("create") < at("bind"), "{ev:?}");
        assert!(at("bind") < at("copyimg2"), "{ev:?}");
        assert!(at("copyimg2") < at("view"), "{ev:?}");
        assert_eq!(ev, vec!["create", "reqs", "bind", "imgbar", "copyimg2", "fullbar", "view"]);
    }

    #[test]
    fn the_answers_of_a_registered_id() {
        let _g = guard();
        setup();
        let im = put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 0);
        assert_eq!(target(7), TARGET_2D);
        assert_eq!(vkfmt(7), RGBA8);
        assert_eq!(texel(7), (4, RGBA8));
        assert_eq!(class(7), 0);
        assert_eq!(img(7, VkCommandBuffer::NULL), im);
        assert!(!pending(7));
        // made without storage use and able to take it: the pass is ended for it
        assert!(storage_pending(7));
        assert_eq!(in_pass(7), 0);
        // an ID that is not registered
        assert_eq!(target(8), -1);
        assert_eq!(vkfmt(8), VK_FORMAT_UNDEFINED);
        assert_eq!(texel(8), (0, VK_FORMAT_UNDEFINED));
        assert_eq!(class(8), 0);
        assert!(img(8, VkCommandBuffer::NULL).is_null());
        // an ID with no serial is not pending: the C's test is on the serial, not on the registration
        assert!(!pending(8));
        // a buffer texture
        setup();
        {
            let mut c = cache::lock();
            let mut t = TexObj::default();
            t.serial = 2000;
            t.d = TexDesc { target: TARGET_BUFFER, format: 0x25, width: 16, ..Default::default() };
            t.mem = 0x4000 as *mut u8;
            t.l.size = 64;
            c.reg.register(9, Some(&t), None, false, 0);
        }
        assert_eq!(buffer(9), Some((0x4000, 16, 0x25)));
        assert_eq!(tbuf(9, 0, 0), Some((0x4000, 64, RGBA8, 4)));
        // the storage is smaller than the elements: whole texels of it
        assert_eq!(tbuf(9, 0, 0).map(|r| r.1), Some(64));
        assert!(buffer(10).is_none());
    }

    #[test]
    fn the_reports_name_what_they_are() {
        let _g = guard();
        setup();
        assert_eq!(desc(7), "not registered");
        assert_eq!(peek(7), "not registered");
        put(7, 0x25, VK_IMAGE_USAGE_SAMPLED_BIT, 1, 0);
        let d = desc(7);
        assert!(d.starts_with("serial 1007 target 1 format 0x25 64x64x1 levels 1 flags 0;"), "{d}");
        assert!(d.ends_with("; image made 64x64x1 layers 1 usage 0x4"), "{d}");
        let p = peek(7);
        assert!(p.contains("image made serial 1007"), "{p}");
        assert!(p.contains("vk 37"), "{p}");
    }

    #[test]
    fn c_g_prints_as_the_c_does() {
        assert_eq!(c_g(0.0), "0");
        assert_eq!(c_g(-0.0), "-0");
        assert_eq!(c_g(1.0), "1");
        assert_eq!(c_g(1.5), "1.5");
        assert_eq!(c_g(1234.5), "1234.5");
        assert_eq!(c_g(123456.0), "123456");
        assert_eq!(c_g(1234567.0), "1.23457e+06");
        assert_eq!(c_g(0.0001), "0.0001");
        assert_eq!(c_g(0.00001), "1e-05");
        assert_eq!(c_g(f64::NAN), "nan");
        assert_eq!(c_g(f64::INFINITY), "inf");
    }
}