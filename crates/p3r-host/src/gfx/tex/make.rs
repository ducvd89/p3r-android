//! Making an image (`vka_tex.c` 500-511 and 565-810): [`img_create`], the sparse start, and
//! `img_create_` split in the C's order into [`geometry`], [`usage_of`], [`formats`], the create flags,
//! [`residency_query`], zero sharing and the render scale, the family, the format queries, the image and
//! its memory.
//!
//! Everything outside goes through [`super::sys`], so a test on the Mac records every call and its
//! arguments. An error frees the `Img` and destroys the `VkImage` exactly where the C does.

use super::cache::Cache;
use super::family::{self, Desc};
use super::sys;
use super::{fmt, shape};
use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_1D, TARGET_1D_ARRAY, TARGET_2D, TARGET_2D_ARRAY, TARGET_3D, TARGET_BUFFER};
use crate::gfx::vka::tex::{Fmt, FmtList, Img, VKFL_MAX};
use crate::gfx::vk::*;
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;

/// NVN texture flags (`vka_tex.c` compares them by number).
const F_IMAGE: i32 = 0x4;
const F_LINEAR: i32 = 0x10;
const F_LINEAR_RT: i32 = 0x40;
const F_DISPLAY: i32 = 0x1;

/// What the C reads of `tex_t` (`nvn_obj.h`).
pub struct Src<'a> {
    pub serial: u64,
    pub mem: *const u8,
    pub pool: *const c_void,
    pub off: i64,
    pub has_layout: bool,
    pub d: &'a TexDesc,
    pub l: &'a TexLayout,
}

/// `g_zwant` and `g_rswant`, passed in place of statics.
#[derive(Clone, Copy)]
pub struct Want {
    /// A large GPU-content image is made to alias the zeroed memory of its create info.
    pub zero: bool,
}

/// Why [`img_create_`] made nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// The sparse address space is full: `need` bytes.
    Space(u64),
    /// Refused otherwise (a dense one may be made).
    Refused,
    /// The format has no sparse residency at this shape (a dense one may be made).
    NoResidency,
    /// No image at all.
    None,
}

/// The red line's table of formats logged once: at most 8, a ninth is not logged.
static SEEN: Mutex<Vec<VkFormat>> = Mutex::new(Vec::new());

/// What [`geometry`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geo {
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    pub samples: u32,
    pub base: u32,
    pub aspect: u32,
}

/// `geometry`: the sizes, layers, levels, samples, base and aspect of an image of `t` from level `base`.
///
/// `base` is set to 0 when it is past the levels or the texture is 3D, BEFORE the levels are cut; a shift
/// has a floor of 1; a 1D image has height 1.
pub fn geometry(t: &Src, f: &Fmt, base: u32, tbuf: bool, tbw: u32, tbh: u32) -> Geo {
    let d = t.d;
    let is3d = d.target == TARGET_3D;
    let is1d = d.target == TARGET_1D || d.target == TARGET_1D_ARRAY;
    let mut w = if tbuf { tbw } else { if d.width != 0 { d.width } else { 1 } };
    let mut h = if tbuf { tbh } else { if is1d { 1 } else { if d.height != 0 { d.height } else { 1 } } };
    let depth = if is3d { if d.depth != 0 { d.depth as u32 } else { 1 } } else { 1 };
    let mut base = base;
    let mut levels = if tbuf { 1 } else { if d.levels != 0 { d.levels } else { 1 } };
    let layers = if is3d || tbuf { 1 } else { if t.l.layers != 0 { t.l.layers } else { 1 } };
    let samples = if d.samples > 1 { d.samples as u32 } else { 1 };
    if base >= levels || is3d {
        base = 0;
    }
    levels -= base;
    w = if w >> base != 0 { w >> base } else { 1 };
    h = if h >> base != 0 { h >> base } else { 1 };
    Geo { w, h, depth, layers, levels, samples, base, aspect: fmt::aspect_of(f.kind as i32) }
}

/// `usage_of`: the usage an image of format `f` takes with the device's features `ff`.
pub fn usage_of(ff: u32, f: &Fmt, d: &TexDesc) -> VkImageUsageFlags {
    let mut u = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    if ff & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT != 0 {
        u |= VK_IMAGE_USAGE_SAMPLED_BIT;
    }
    if ff & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT != 0 && !f.compressed() {
        u |= VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    }
    if ff & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT != 0 {
        u |= VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
    }
    if ff & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT != 0 && d.flags & F_IMAGE != 0 {
        u |= VK_IMAGE_USAGE_STORAGE_BIT;
    }
    u
}

/// `im.fl` as the C fills it.
#[derive(Clone, Copy, Default)]
pub struct FmtListOut {
    pub any: c_int,
    pub alt: u32,
    pub x: [u32; VKFL_MAX],
    pub nx: c_int,
}

/// What [`formats`] answers: the format list, its entries and whether the image is made uncompressed.
pub struct Fmts {
    pub fl: FmtListOut,
    pub nfl: u32,
    /// `vkfl_entries`: own format first, no UNDEFINED one.
    pub flx: Vec<VkFormat>,
    pub rawv: bool,
}

/// `formats`: the twins, the learned formats, the buffer texture's class twin, the list and `rawv`.
///
/// `alt` is the sRGB twin, or else the raw UNORM twin, for kind 0 only. The learned formats come under
/// learn.rs's lock, at most VKFL_MAX of them.
pub fn formats(f: &Fmt, w: u32, h: u32, tbuf: bool, img: bool, learned: &mut dyn FnMut(VkFormat, u32, u32, bool, &mut Vec<VkFormat>, usize) -> usize) -> Fmts {
    let alt = if f.kind == 0 {
        let s = fmt::srgb_twin(f.vk);
        if s != f.vk {
            s
        } else {
            let r = fmt::raw_unorm_twin(f.vk);
            if r != f.vk {
                r
            } else {
                VK_FORMAT_UNDEFINED
            }
        }
    } else {
        VK_FORMAT_UNDEFINED
    };
    let mut fl = FmtListOut::default();
    fl.alt = alt as u32;
    if f.kind <= 2 {
        let mut x = Vec::new();
        let n = learned(f.vk, w, h, img, &mut x, VKFL_MAX);
        fl.nx = n as c_int;
        for (k, &v) in x.iter().enumerate().take(VKFL_MAX.min(n)) {
            fl.x[k] = v as u32;
        }
    }
    // A buffer texture's integer format takes its float twin in the list, a float one its uint twin.
    if tbuf && f.kind <= 2 {
        let tw = family::class_twin(f.vk, if f.kind != 0 { 0 } else { 1 });
        if tw != VK_FORMAT_UNDEFINED && !list_has(&fl, f.vk, tw) && (fl.nx as usize) < VKFL_MAX {
            fl.x[fl.nx as usize] = tw as u32;
            fl.nx += 1;
        }
    }
    let fls = entries(&fl, f.vk);
    let nfl = fls.len() as u32;
    let mut rawv = false;
    if nfl > 1 && f.kind <= 2 && family::RAWVIEW != 0 {
        for &x in &fls {
            if x != f.vk && x != fmt::srgb_twin(f.vk) && x != fmt::raw_unorm_twin(f.vk) && fmt::srgb_twin(x) != f.vk {
                rawv = true;
            }
        }
    }
    Fmts { fl, nfl, flx: fls, rawv }
}

fn list_has(fl: &FmtListOut, own: VkFormat, v: VkFormat) -> bool {
    v != VK_FORMAT_UNDEFINED
        && (v == own || v == fl.alt as VkFormat || fl.any != 0 || fl.x[..(fl.nx.max(0) as usize).min(VKFL_MAX)].contains(&(v as u32)))
}

/// `vkfl_entries`: the entries, own format first, no UNDEFINED one; none at all when the image needs no
/// list (views in its own format only).
pub fn entries(fl: &FmtListOut, own: VkFormat) -> Vec<VkFormat> {
    if fl.alt == 0 && fl.nx == 0 {
        return Vec::new();
    }
    let mut out = vec![own];
    if fl.alt != 0 {
        out.push(fl.alt as VkFormat);
    }
    for &x in &fl.x[..(fl.nx.max(0) as usize).min(VKFL_MAX)] {
        if x != 0 {
            out.push(x as VkFormat);
        }
    }
    out
}

/// What [`residency_query`] answers.
pub struct Res {
    pub r1: VkResult,
    pub r2: VkResult,
    pub nsp: u32,
    pub sp: VkImageFormatProperties,
}

/// `residency_query`: the two format queries, the sparse one and the red line. `u` loses storage use when
/// the image is not GPU-written, and colour attachment use after a first refusal.
pub fn residency_query(t: &Src, f: &Fmt, g: &Geo, base: u32, u: &mut VkImageUsageFlags, fl: VkImageCreateFlags, gpu: bool, ntl: i32, nfl: u32) -> Res {
    let mut sp = VkImageFormatProperties::default();
    let sfl = fl | VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT;
    if !gpu {
        *u &= !VK_IMAGE_USAGE_STORAGE_BIT;
    }
    let r1 = sys::image_format_props(f.vk, VK_IMAGE_TYPE_2D, *u, sfl, &mut sp);
    let mut r2 = r1;
    if r1 != VK_SUCCESS && !gpu {
        *u &= !VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
        r2 = sys::image_format_props(f.vk, VK_IMAGE_TYPE_2D, *u, sfl, &mut sp);
    }
    let mut nsp = 0;
    if r2 == VK_SUCCESS && sp.maxArrayLayers >= g.layers && sp.maxMipLevels >= g.levels {
        nsp = sys::sparse_format_props(f.vk, VK_IMAGE_TYPE_2D, *u);
    }
    if (nsp == 0 || ntl <= base as i32) && SEEN.lock().unwrap_or_else(|e| e.into_inner()).len() < 8 {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&f.vk) {
            seen.push(f.vk);
            sys::red(
                &format!(
                    "VkFormat {} (serial {}): no sparse residency at {}x{} x{} levels {}: format query {}/{} (layers {} levels {}), {} sparse format properties, usage {:#x}, flags {:#x}{}, NVN tiled levels {} from {}: dense images instead",
                    f.vk,
                    t.serial,
                    g.w,
                    g.h,
                    g.layers,
                    g.levels,
                    r1,
                    r2,
                    sp.maxArrayLayers,
                    sp.maxMipLevels,
                    nsp,
                    *u,
                    sfl,
                    if nfl != 0 { " (format list)" } else { "" },
                    ntl,
                    base
                ),
            );
        }
    }
    Res { r1, r2, nsp, sp }
}

/// The zero-shared key (`vka_imem_bind_zero`): the whole create info, the format list, the memory type
/// and requirements. The C has 6 view formats; there is room for all of them.
#[repr(C)]
pub struct ZeroKey {
    pub fl: VkImageCreateFlags,
    pub f: VkFormat,
    pub it: VkImageType,
    pub w: u32,
    pub h: u32,
    pub dp: u32,
    pub lv: u32,
    pub ly: u32,
    pub sm: u32,
    pub u: VkImageUsageFlags,
    pub mt: u32,
    pub nfl: u32,
    pub fls: [VkFormat; 2 + VKFL_MAX],
    pub size: VkDeviceSize,
    pub al: VkDeviceSize,
}

const _: () = {
    assert!(std::mem::size_of::<ZeroKey>() == 104);
    // zshare::KEY is 128 (gfx/imgmem/zshare.rs).
    assert!(std::mem::size_of::<ZeroKey>() <= 128);
};

/// The family key (`vka_imem_bind_fam`). The C has 6 view formats; there is room for all of them.
#[repr(C)]
pub struct FamKey {
    pub pool: u64,
    pub pgen: u64,
    pub off: i64,
    pub nf: u32,
    pub vf: u32,
    pub u: VkImageUsageFlags,
    pub fl: VkImageCreateFlags,
    pub mt: u32,
    pub nfl: u32,
    pub unc: u32,
    pub pad: u32,
    pub fls: [VkFormat; 2 + VKFL_MAX],
}

const _: () = {
    assert!(std::mem::size_of::<FamKey>() == 96);
    // family::KEY is 96 (gfx/imgmem/family.rs).
    assert!(std::mem::size_of::<FamKey>() <= 96);
};

/// `img_create`: the image of texture `t` from level `base`.
///
/// A sparse residency image when it is one; one that does not fit the sparse address space starts at a
/// coarser level, down to where it is no candidate any more, then dense from there.
pub fn img_create(c: &mut Cache, t: &Src, f: &Fmt, base: u32, want: Want) -> *mut Img {
    let mut b = base;
    let mut need = 0u64;
    let mut wlast = Why::None;
    loop {
        if !res_candidate(t, f, b) {
            break;
        }
        match img_create_(c, t, f, b, true, want) {
            Ok(im) => {
                super::trace::vol(im, "made");
                // SAFETY: im is the image just made.
                unsafe {
                    (*im).bfloor = if b > base { b } else { 0 };
                    (*im).bneed = need;
                }
                if b > base && sys::counted("sparse-left-out", 16) {
                    // SAFETY: im is the image just made.
                    let layers = unsafe { (*im).layers };
                    sys::red(&format!(
                        "sparse texture serial {} {}x{} layers {} format {:#x}: levels {}-{} left out, the sparse address space is full ({})",
                        t.serial,
                        t.d.width,
                        t.d.height,
                        layers,
                        t.d.format,
                        base,
                        b - 1,
                        sparse_line()
                    ));
                }
                return im;
            }
            Err(why) => {
                if let Why::Space(n) = why {
                    need = n;
                }
                wlast = why;
                if !matches!(why, Why::Space(_)) || !sparse_sampled(t, f) {
                    b = base;
                    break;
                }
                b += 1;
            }
        }
    }
    let bd = if sparse_sampled(t, f) { shape::dense_floor(t.d, t.l, b) } else { b };
    if bd > b && sys::counted("sparse-dense", 16) {
        sys::red(&format!(
            "sparse texture serial {} {}x{} layers {} format {:#x}: no residency image; dense from level {} (levels {}-{} left out: {:.0} MiB from level {}, {:.0} MiB from level {}, DM_VK_SPARSE_RES dense_mb=)",
            t.serial,
            t.d.width,
            t.d.height,
            t.l.layers,
            t.d.format,
            bd,
            b,
            bd - 1,
            shape::dense_bytes(t.d, t.l, b) as f64 / 1048576.0,
            b,
            shape::dense_bytes(t.d, t.l, bd) as f64 / 1048576.0,
            bd
        ));
    }
    let capped = bd > b;
    b = bd;
    match img_create_(c, t, f, b, false, want) {
        Ok(im) => {
            // SAFETY: im is the image just made.
            unsafe {
                (*im).bfloor = if b > base { b } else { 0 };
                (*im).bneed = need;
                // dcap only when residency is not to be tried again (a transient refusal retries it)
                (*im).dcap = (capped && wlast != Why::Refused) as u8;
            }
            if b > base && !capped && sys::counted("sparse-dense-full", 16) {
                sys::red(&format!(
                    "sparse texture serial {} {}x{} format {:#x}: dense from level {} (levels {}-{} left out: the sparse address space is full)",
                    t.serial,
                    t.d.width,
                    t.d.height,
                    t.d.format,
                    b,
                    base,
                    b - 1
                ));
            }
            im
        }
        Err(_) => std::ptr::null_mut(),
    }
}

/// The sparse residency's own words for a line (`vks_stats`).
fn sparse_line() -> String {
    let mut st = [0 as c_char; 256];
    sys::vks_stats(st.as_mut_ptr(), st.len());
    // SAFETY: the buffer is zeroed and vks_stats ends its text inside it.
    unsafe { std::ffi::CStr::from_ptr(st.as_ptr()) }.to_string_lossy().into_owned()
}

/// `res_candidate`: a sparse residency image instead of a dense one.
fn res_candidate(t: &Src, f: &Fmt, base: u32) -> bool {
    let d = t.d;
    if sys::vks_on() == 0 {
        return false;
    }
    if !(sparse_sampled(t, f) || (base == 0 && sparse_gpu(t, f))) || (d.target != TARGET_2D && d.target != TARGET_2D_ARRAY) || d.samples > 1 {
        return false;
    }
    let (n, tile) = crate::gfx::tex_layout::sparse_tiles(d);
    if n as i32 <= base as i32 || tile[2] != 1 {
        return false;
    }
    shape::res_worth(d, t.l, base, Some((n as i32, tile[2])))
}

/// `sparse_sampled` where `img_create` asks it: the storage is there and its pool is live and sparse.
fn sparse_sampled(t: &Src, f: &Fmt) -> bool {
    shape::sparse_sampled(t.d, !t.mem.is_null(), || pool_sparse(t), f.kind as i32)
}

fn sparse_gpu(t: &Src, f: &Fmt) -> bool {
    shape::sparse_gpu(t.d, !t.mem.is_null(), || pool_sparse(t), f.kind as i32)
}

fn pool_sparse(t: &Src) -> bool {
    let mut sp = 0;
    sys::pool_live(t.pool.cast(), std::ptr::null_mut(), &mut sp) != 0 && sp != 0
}

fn pool_flags(t: &Src) -> (u32, bool) {
    let mut fl = 0u32;
    let mut sp = 0;
    let live = sys::pool_live(t.pool.cast(), &mut fl, &mut sp) != 0;
    (fl, live && sp != 0)
}

/// `img_create_`: the whole body, in the C's order.
fn img_create_(c: &mut Cache, t: &Src, f: &Fmt, base: u32, res: bool, want: Want) -> Result<*mut Img, Why> {
    let d = t.d;
    // A buffer texture (TARGET_BUFFER) is a 2D image of NVN_TBUF_ROW-element rows over its elements.
    let tbuf = d.target == TARGET_BUFFER;
    let mut tbw = 0u32;
    let mut tbh = 0u32;
    if tbuf {
        let rows = crate::gfx::tex_layout::tbuf_rows(d.width as u64, f.bpb as u32, 1);
        if let Some((tw, th, _, _)) = rows {
            (tbw, tbh) = (tw, th);
        }
        let lim = sys::max_image_dimension2d();
        if f.kind >= 3 || f.compressed() || rows.is_none() || tbw > lim || tbh > lim {
            sys::red_once(
                "tbuf-rows",
                &format!("buffer texture serial {}: {} elements of format {:#x} have no 2D-row image (first case)", t.serial, d.width, d.format),
            );
            return Err(Why::None);
        }
    }
    let mut im = Box::new(unsafe { std::mem::zeroed::<Img>() });
    sys::img_made();
    im.serial = t.serial;
    im.mem = t.mem;
    im.d = *d;
    im.L = *t.l;
    im.f = *f;
    im.refs = 1;
    im.last_frame = sys::frame();
    im.last_fence = sys::fence_last();
    let is3d = d.target == TARGET_3D;
    let is1d = d.target == TARGET_1D || d.target == TARGET_1D_ARRAY;
    let g = geometry(t, f, base, tbuf, tbw, tbh);
    im.w = g.w;
    im.h = g.h;
    im.depth = g.depth;
    im.layers = g.layers;
    im.levels = g.levels;
    im.samples = g.samples;
    im.base = g.base;
    im.aspect = g.aspect;
    let full = geometry(t, f, 0, tbuf, tbw, tbh); // (the C logs before it takes the base off)
    let mut vstride = 0u32;
    im.xl = if res || tbuf { 0 } else { super::own_mips::extra(d, im.layers, f) as u8 };
    let is_vid = sys::video(im.mem, im.L.size, &mut vstride);
    if is_vid {
        im.xl = 0;
        im.is_video = 1;
        im.d.flags |= F_LINEAR;
        if im.d.stride == 0 {
            im.d.stride = if vstride != 0 { vstride } else { 7680 };
        }
        sys::log(&format!(
            "video texture serial {} {}x{}: mem={:p} size={} is_vid={} vstride={} flags={:#x}",
            im.serial, full.w, full.h, im.mem, im.L.size, i32::from(is_vid), im.d.stride, im.d.flags
        ));
    }
    if !t.pool.is_null() && pool_sparse(t) {
        im.vpool = t.pool;
    }
    im.pool = t.pool;
    im.pfin = sys::pool_fin();
    im.pgen = sys::pool_live(t.pool.cast(), std::ptr::null_mut(), std::ptr::null_mut()); // (the count first)
    let mut u = usage_of(sys::feats(f.vk), f, d);
    let fm = formats(f, im.w, im.h, tbuf, d.flags & F_IMAGE != 0, &mut |a, w, h, img, out, max| c.learned.formats(a, w, h, img, out, max));
    im.fl = FmtList { any: fm.fl.any, alt: fm.fl.alt, x: fm.fl.x, nx: fm.fl.nx };
    if fm.rawv && sys::comp_ctl() != 0 {
        if let Some(n) = sys::counted_pow2("ubwc-rawview") {
            sys::log(&format!(
                "UBWC_RAWVIEW: a {}x{} image of format {} made uncompressed (its view list holds another texel layout); {} so far",
                im.w,
                im.h,
                f.vk,
                n
            ));
        }
    }
    let mut fl = if fm.nfl != 0 || im.fl.any != 0 { VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT } else { 0 };
    // Storage use through a listed view format that has it (EXTENDED_USAGE).
    if u & VK_IMAGE_USAGE_STORAGE_BIT == 0 && d.flags & F_IMAGE != 0 && f.kind <= 2 {
        for k in 0..im.fl.nx.max(0) as usize {
            if sys::feats(im.fl.x[k] as VkFormat) & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT != 0 {
                u |= VK_IMAGE_USAGE_STORAGE_BIT;
                fl |= VK_IMAGE_CREATE_EXTENDED_USAGE_BIT;
                break;
            }
        }
    }
    if !res && !is3d && !is1d && im.w == im.h && im.layers >= 6 && im.layers % 6 == 0 && im.samples == 1 {
        fl |= VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT;
    }
    let (mut rtw, mut rth, mut ntl) = (0u32, 0u32, 0i32);
    if res {
        let (n, tile) = crate::gfx::tex_layout::sparse_tiles(d);
        (rtw, rth, ntl) = (tile[0], tile[1], n as i32);
        let gpu = !sparse_sampled(t, f);
        let r = residency_query(t, f, &g, g.base, &mut u, fl, gpu, ntl, fm.nfl);
        if r.nsp == 0 || ntl <= g.base as i32 {
            sys::img_freed();
            drop(im);
            return Err(Why::NoResidency);
        }
        fl |= VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT;
    }
    // A 3D texture is drawn into slice by slice: 2D / 2D-array views of slices need this.
    if is3d && u & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_STORAGE_BIT) != 0 {
        fl |= VK_IMAGE_CREATE_2D_ARRAY_COMPATIBLE_BIT;
    }
    // Zero-shared images.
    let turnip = sys::driver_id() == VK_DRIVER_ID_MESA_TURNIP;
    let mut zs = want.zero
        && family::zshare_candidate(
            im.L.size,
            (4.0 * 1048576.0) as u64,
            family::zshare_max(f.kind >= 3, turnip),
            res,
            im.samples,
            is3d,
            f.compressed(),
            d.flags & (F_LINEAR | F_LINEAR_RT | F_DISPLAY) != 0,
        );
    if zs {
        fl |= VK_IMAGE_CREATE_ALIAS_BIT;
    }
    let it = if is3d { VK_IMAGE_TYPE_3D } else { VK_IMAGE_TYPE_2D };
    // Image families: an image of the shape whose (pool, offset, format) holds live descriptions of
    // other sizes may be bound to the family's allocation.
    let (mut flw, mut flh, mut fcand) = (0u32, 0u32, false);
    if !zs && !res && !tbuf && !is_vid && im.xl == 0 && f.kind <= 2 && sys::comp_ctl() != 0 && !c.families.is_empty() && im.levels == 1 && im.layers == 1 && im.samples == 1 && g.base == 0 {
        if ifam_shape(t) {
            let (fam, lw, lh) = c.families.family(t.pool as usize as u64, t.off, d.format as u32, im.w, im.h);
            if fam {
                fcand = true;
                (flw, flh) = (lw, lh);
            }
        }
    }
    let icc = VkImageCompressionControlEXT { flags: VK_IMAGE_COMPRESSION_DISABLED_EXT, ..Default::default() };
    let ficc = VkImageCompressionControlEXT { flags: VK_IMAGE_COMPRESSION_DISABLED_EXT, ..Default::default() };
    let mut fli = VkImageFormatListCreateInfo::default();
    fli.viewFormatCount = fm.nfl;
    fli.pViewFormats = fm.flx.as_ptr();
    if fm.rawv && sys::comp_ctl() != 0 {
        fli.pNext = (&icc as *const VkImageCompressionControlEXT).cast();
    }
    if fcand && !(fm.rawv && sys::comp_ctl() != 0) {
        fli.pNext = (&ficc as *const VkImageCompressionControlEXT).cast();
    }
    // The format query, up to three times, dropping storage then the attachments.
    let mut ip = VkImageFormatProperties::default();
    let mut k = 0;
    while k < 3 && sys::image_format_props(f.vk, it, u, fl, &mut ip) != VK_SUCCESS {
        u &= if k == 0 { !VK_IMAGE_USAGE_STORAGE_BIT } else { !(VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT) };
        k += 1;
    }
    im.usage = u;
    im.cflags = fl;
    im.nvf = fm.nfl;
    im.vf[..(fm.nfl as usize).min(VKFL_MAX + 2)].copy_from_slice(&fm.flx[..(fm.nfl as usize).min(VKFL_MAX + 2)]);
    let mut ci = VkImageCreateInfo::default();
    let ci_pnext = if fm.nfl != 0 { (&fli as *const VkImageFormatListCreateInfo).cast() } else if fcand { (&ficc as *const VkImageCompressionControlEXT).cast() } else { std::ptr::null() };
    ci.pNext = ci_pnext;
    ci.flags = fl;
    ci.imageType = it;
    ci.format = f.vk;
    ci.extent = VkExtent3D { width: im.w, height: im.h, depth: im.depth };
    ci.mipLevels = im.levels + u32::from(im.xl);
    ci.arrayLayers = im.layers;
    ci.samples = im.samples;
    ci.tiling = VK_IMAGE_TILING_OPTIMAL;
    ci.usage = u;
    ci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    let (mut r, mut img) = sys::create_image(&ci);
    if r != VK_SUCCESS && fcand {
        // uncompressed refused: no family, as before
        fcand = false;
        fli.pNext = if fm.rawv && sys::comp_ctl() != 0 { (&icc as *const VkImageCompressionControlEXT).cast() } else { std::ptr::null() };
        ci.pNext = if fm.nfl != 0 { (&fli as *const VkImageFormatListCreateInfo).cast() } else { std::ptr::null() };
        (r, img) = sys::create_image(&ci);
    }
    if r != VK_SUCCESS && res {
        sys::red_once(
            "sparse-create",
            &format!("sparse residency image of serial {}: vkCreateImage {}: dense images instead", t.serial, r),
        );
        sys::img_freed();
        drop(im);
        return Err(Why::Refused);
    }
    if r != VK_SUCCESS {
        sys::red(&format!(
            "texture serial {} {}x{}x{} format {:#x} (VkFormat {}) levels {} layers {} samples {}: vkCreateImage {}",
            t.serial, im.w, im.h, im.depth, d.format, f.vk, im.levels, im.layers, im.samples, r
        ));
        sys::img_freed();
        drop(im);
        return Err(Why::None);
    }
    im.img = img;
    let mr = sys::image_memory_requirements(img);
    let mut mt = sys::mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    if mt == u32::MAX {
        mt = sys::mem_type(mr.memoryTypeBits, 0, 0);
    }
    if res {
        return residency_memory(t, im, &mr, mt, rtw, rth, ntl, g.base, d);
    }
    dense_memory(c, t, f, d, im, &mr, mt, &mut zs, &mut fcand, flw, flh, &fm, it, ci_pnext)
}

/// The sparse residency image's memory: no memory of its own.
fn residency_memory(t: &Src, mut im: Box<Img>, mr: &VkMemoryRequirements, mt: u32, rtw: u32, rth: u32, ntl: i32, base: u32, d: &TexDesc) -> Result<*mut Img, Why> {
    let mut ok = mt != u32::MAX && mr.alignment != 0 && 0x10000 % mr.alignment == 0;
    if ok && sys::vks_va_take(mr.size) == 0 {
        sys::destroy_image(im.img.0 as usize);
        sys::img_freed();
        drop(im);
        return Err(Why::Space(mr.size));
    }
    if ok {
        let rs = sys::vks_new(im.img, mt, im.w, im.h, im.levels, im.layers, rtw, rth, (ntl as u32).wrapping_sub(base));
        if rs.is_null() {
            sys::vks_va_give(mr.size);
            ok = false;
        } else {
            im.rs = rs;
        }
    } else {
        sys::red_once(
            "sparse-align",
            &format!("sparse residency image of serial {}: memory alignment {}, type {}: dense images instead", t.serial, mr.alignment, mt),
        );
    }
    if !ok {
        sys::destroy_image(im.img.0 as usize);
        sys::img_freed();
        drop(im);
        return Err(Why::Refused);
    }
    im.va = mr.size;
    im.rs_tw = rtw;
    im.rs_th = rth;
    im.bytes = 0;
    if sys::counted("sparse-res", 32) {
        sys::log(&format!(
            "sparse residency image: serial {} {}x{} layers {} levels {}+{} format {:#x}, tiles {}x{}, {} levels by tile, {:.0} MiB of address space ({})",
            t.serial,
            im.w,
            im.h,
            im.layers,
            base,
            im.levels,
            d.format,
            rtw,
            rth,
            sys::vks_tiled(im.rs),
            mr.size as f64 / 1048576.0,
            sparse_line()
        ));
    }
    Ok(Box::into_raw(im))
}

/// The dense image's memory: zero-shared, a family's, or its own.
#[allow(clippy::too_many_arguments)]
fn dense_memory(
    c: &mut Cache,
    t: &Src,
    f: &Fmt,
    d: &TexDesc,
    mut im: Box<Img>,
    mr: &VkMemoryRequirements,
    mt: u32,
    zs: &mut bool,
    fcand: &mut bool,
    flw: u32,
    flh: u32,
    fm: &Fmts,
    it: VkImageType,
    ci_pnext: *const c_void,
) -> Result<*mut Img, Why> {
    let mut fresh = false;
    if *zs && mt != u32::MAX {
        let mut k = ZeroKey {
            fl: im.cflags,
            f: f.vk,
            it,
            w: im.w,
            h: im.h,
            dp: im.depth,
            lv: im.levels,
            ly: im.layers,
            sm: im.samples,
            u: im.usage,
            mt,
            nfl: 0,
            fls: [VK_FORMAT_UNDEFINED; 2 + VKFL_MAX],
            size: mr.size,
            al: mr.alignment,
        };
        if fm.nfl != 0 {
            k.nfl = fm.nfl;
            k.fls[..fm.nfl as usize].copy_from_slice(&fm.flx[..fm.nfl as usize]);
        }
        let mut fr = 0;
        if sys::imem_bind_zero(im.img, mt, mr, (&k as *const ZeroKey).cast(), std::mem::size_of::<ZeroKey>() as u32, &mut im.m, &mut fr) != VK_SUCCESS {
            *zs = false; // refused: the image's own memory, as before
        } else {
            fresh = fr != 0;
            if !im.m.z() {
                *zs = false; // the table had no room: the allocation is its own
            }
        }
    } else {
        *zs = false;
    }
    let mut fam = false;
    let ffresh;
    let mut fgrew = 0u64;
    if *fcand && !*zs && mt != u32::MAX {
        let mut cap = mr.size;
        if flw != im.w || flh != im.h {
            let mut pci = VkImageCreateInfo::default();
            pci.pNext = ci_pnext;
            pci.flags = im.cflags;
            pci.imageType = it;
            pci.format = f.vk;
            pci.extent = VkExtent3D { width: flw, height: flh, depth: im.depth };
            pci.mipLevels = im.levels;
            pci.arrayLayers = im.layers;
            pci.samples = im.samples;
            pci.tiling = VK_IMAGE_TILING_OPTIMAL;
            pci.usage = im.usage;
            pci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
            let (pr, probe) = sys::create_image(&pci);
            if pr == VK_SUCCESS {
                let p = sys::image_memory_requirements(probe);
                sys::destroy_image(probe.0 as usize);
                if p.memoryTypeBits >> mt & 1 != 0 && p.size > cap {
                    cap = p.size;
                }
            }
        }
        let mut k = FamKey {
            pool: t.pool as usize as u64,
            pgen: im.pgen,
            off: t.off,
            nf: d.format as u32,
            vf: f.vk as u32,
            u: im.usage,
            fl: im.cflags,
            mt,
            nfl: 0,
            unc: 1,
            pad: 0,
            fls: [VK_FORMAT_UNDEFINED; 2 + VKFL_MAX],
        };
        if fm.nfl != 0 {
            k.nfl = fm.nfl;
            let n = (fm.nfl as usize).min(2 + VKFL_MAX);
            k.fls[..n].copy_from_slice(&fm.flx[..n]);
        }
        let (mut fr, mut g) = (0, 0u64);
        let bound = sys::imem_bind_fam(im.img, mt, mr, cap, (&k as *const FamKey).cast(), std::mem::size_of::<FamKey>() as u32, &mut im.m, &mut fr, &mut g) == VK_SUCCESS;
        fgrew = g; // (also when the table had no room: the allocation is this image's own, as large as the family's)
        if bound && im.m.fam() {
            fam = true;
            ffresh = fr != 0;
            if sys::counted("image-family", 32) {
                sys::log(&format!(
                    "image family: texture serial {} {}x{} format {:#x} at pool {:p} + {:#x}: {} ({:.1} MiB; the family's largest description {}x{}; uncompressed) (DM_VK_IMG_FAMILY)",
                    t.serial,
                    im.w,
                    im.h,
                    d.format,
                    t.pool,
                    t.off,
                    if ffresh { "made the family's allocation" } else { "bound to the family's allocation" },
                    (if ffresh { fgrew } else { mr.size }) as f64 / 1048576.0,
                    flw,
                    flh
                ));
            }
        }
    }
    let r = if im.m.dm.is_null() { sys::imem_bind(im.img, mt, mr, &mut im.m) } else { VK_SUCCESS };
    if r != VK_SUCCESS {
        sys::red(&format!(
            "texture serial {}: {} bytes of image memory not allocated ({}; {:.0} MiB in {} images, {} image allocations, at most {} allocations)",
            t.serial,
            mr.size,
            r,
            c.img_bytes as f64 / 1048576.0,
            c.live.len(),
            sys::imem_allocations(),
            sys::max_memory_allocation_count()
        ));
        sys::destroy_image(im.img.0 as usize);
        sys::img_freed();
        drop(im);
        return Err(Why::None);
    }
    if fam {
        // its bytes are the family allocation's, counted once
        im.bytes = 0;
        if fgrew != 0 {
            sys::mem_grew(fgrew);
        }
    } else if *zs {
        im.bytes = 0;
        if fresh {
            sys::mem_grew(mr.size);
        }
        if sys::counted("zero-shared", 32) {
            sys::log(&format!(
                "zero-shared image: texture serial {} {}x{} layers {} levels {} format {:#x} flags {:#x}: {:.1} MiB of zeroed memory {} (memory of its own at its first write)",
                t.serial,
                im.w,
                im.h,
                im.layers,
                im.levels,
                d.format,
                d.flags,
                mr.size as f64 / 1048576.0,
                if fresh { "made for its create info" } else { "shared with images of the same create info" }
            ));
        }
    } else {
        let own = if fgrew != 0 { fgrew } else { mr.size };
        im.bytes = own;
        c.img_bytes = c.img_bytes.wrapping_add(own);
        sys::mem_grew(own);
    }
    c.shape_note(d, &im, false, t.serial);
    c.made_n += 1;
    c.made_b += if im.bytes != 0 { im.bytes } else { if fresh { mr.size } else { 0 } };
    if mr.size >= (64.0 * 1048576.0) as u64 && sys::counted("large-image", 32) {
        let (pf, _) = pool_flags(t);
        sys::log(&format!(
            "large image: texture serial {} {}x{}x{} layers {} levels {} (base {}) samples {} format {:#x} target {} flags {:#x}: {:.1} MiB of image memory (storage {:.1} MiB at {:p}, pool flags {:#x})",
            t.serial,
            im.w,
            im.h,
            im.depth,
            im.layers,
            im.levels,
            im.base,
            im.samples,
            d.format,
            d.target,
            d.flags,
            mr.size as f64 / 1048576.0,
            t.l.size as f64 / 1048576.0,
            t.mem,
            pf
        ));
    }
    let mut sb = VkBuffer::NULL;
    let mut so = 0u64;
    im.pool_fit = (!t.mem.is_null()
        && sys::guest_type() < 32
        && mr.memoryTypeBits >> sys::guest_type() & 1 != 0
        && mr.size <= t.l.size
        && sys::addr(t.mem as usize, if t.l.size != 0 { t.l.size } else { 1 }, &mut sb, &mut so, std::ptr::null_mut()) != 0
        && mr.alignment != 0
        && so % mr.alignment == 0) as u8;
    if im.usage & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT) != 0 && im.w >= 1024 && im.levels == 1 && im.layers == 1 && sys::counted("target-ubwc", 6) {
        sys::log(&format!(
            "target {}x{} VkFormat {}{}: {} bytes ({:.2} a texel)",
            im.w,
            im.h,
            f.vk,
            if fm.nfl != 0 { " (format list)" } else if im.cflags != 0 { " (mutable)" } else { "" },
            mr.size,
            mr.size as f64 / (im.w as f64 * im.h as f64)
        ));
    }
    Ok(Box::into_raw(im))
}

/// `Desc` of a texture of the family's shape, as `mtl_tex_init` records it (C 2941: a zero side is 1).
pub fn desc(t: &Src) -> Desc {
    Desc {
        serial: t.serial,
        pool: t.pool as usize as u64,
        off: t.off,
        format: t.d.format as u32,
        w: if t.d.width != 0 { t.d.width } else { 1 },
        h: if t.d.height != 0 { t.d.height } else { 1 },
    }
}

/// `ifam_shape`: the texture may share an allocation with its resolution variants. The cheap checks run
/// first, with the pool's flags taken as every bit set.
pub fn ifam_shape(t: &Src) -> bool {
    let d = t.d;
    if t.pool.is_null() || !family::shape(d, t.has_layout, true, u32::MAX, false) {
        return false;
    }
    let (fl, sp) = pool_flags(t);
    family::shape(d, t.has_layout, true, fl, sp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex::cache;

    const MIB: u64 = 1048576;

    /// A plain RGBA8 format, and the device's features of it.
    fn rgba8() -> Fmt {
        Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 }
    }

    fn feats() -> u32 {
        VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
    }

    /// A cache, a cleared log and the stand-ins answering for an image that is made.
    fn fresh() -> cache::Cache {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.feats.push((VK_FORMAT_R8G8B8A8_UNORM, feats()));
            m.feat_default = feats();
            m.fmt_props.push((
                VK_SUCCESS,
                VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() },
            ));
            m.created.push((VK_SUCCESS, VkImage(7)));
            m.reqs = VkMemoryRequirements { size: 4096, alignment: 4096, memoryTypeBits: 3 };
            m.mem_types.push(1);
            m.mem_types.push(1);
            m.bind = VK_SUCCESS;
            m.pool = 0xB001;
            m.pool_flags = 1;
        });
        cache::Cache::new()
    }

    fn src<'a>(d: &'a TexDesc, l: &'a TexLayout, serial: u64) -> Src<'a> {
        Src { serial, mem: 0x1000 as *const u8, pool: 0xB001 as *const c_void, off: 0, has_layout: false, d, l }
    }

    fn free(im: *mut Img) {
        if !im.is_null() {
            // SAFETY: im is the image the test made.
            unsafe { drop(Box::from_raw(im.cast::<Img>())) };
        }
    }

    #[test]
    fn geometry_sizes_levels_and_base() {
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 64, height: 32, depth: 0, levels: 3, stride: 0, ..Default::default() };
        let l = TexLayout { size: 64 * 32 * 4, layer_size: 64 * 32 * 4, layers: 1, bpb: 4, ..Default::default() };
        let t = src(&d, &l, 1);
        let f = rgba8();
        // from level 1: the levels are cut first, then the size is shifted
        let g = geometry(&t, &f, 1, false, 0, 0);
        assert_eq!((g.w, g.h, g.levels, g.base), (32, 16, 2, 1));
        // a base past the levels, and a 3D texture: base 0 before the levels are cut
        assert_eq!(geometry(&t, &f, 9, false, 0, 0).base, 0);
        let d3 = TexDesc { target: TARGET_3D, width: 8, height: 8, depth: 4, levels: 2, ..d };
        let g3 = geometry(&src(&d3, &l, 1), &f, 1, false, 0, 0);
        assert_eq!((g3.base, g3.levels, g3.depth), (0, 2, 4));
        // a 1D image has height 1
        let d1 = TexDesc { target: TARGET_1D, width: 64, height: 7, ..d };
        assert_eq!(geometry(&src(&d1, &l, 1), &f, 0, false, 0, 0).h, 1);
        // a shift past the width has a floor of 1
        let d8 = TexDesc { levels: 8, ..d };
        let gb = geometry(&src(&d8, &l, 1), &f, 6, false, 0, 0);
        assert_eq!((gb.w, gb.h, gb.levels, gb.base), (1, 1, 2, 6));
    }

    #[test]
    fn usage_follows_the_features() {
        let d = TexDesc { flags: F_IMAGE, ..Default::default() };
        let f = rgba8();
        assert_eq!(usage_of(0, &f, &d), VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT);
        assert_eq!(usage_of(feats(), &f, &d), VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_IMAGE_USAGE_STORAGE_BIT);
        // a compressed format takes no colour attachment use
        let bc = Fmt { vk: VK_FORMAT_BC1_RGB_UNORM_BLOCK, view: VK_FORMAT_BC1_RGB_UNORM_BLOCK, kind: 1, srgb: 0, bpb: 8, bw: 4, bh: 4 };
        assert_eq!(usage_of(feats(), &bc, &d) & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, 0);
        // storage use needs the image intent
        assert_eq!(usage_of(feats(), &f, &TexDesc::default()) & VK_IMAGE_USAGE_STORAGE_BIT, 0);
    }

    #[test]
    fn a_plain_2d_image() {
        let mut c = fresh();
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 64, height: 64, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, layers: 1, bpb: 4, ..Default::default() };
        let t = src(&d, &l, 11);
        let im = img_create(&mut c, &t, &rgba8(), 0, Want { zero: false });
        assert!(!im.is_null());
        // SAFETY: im is the image just made.
        unsafe {
            assert_eq!((*im).w, 64);
            assert_eq!((*im).h, 64);
            assert_eq!((*im).levels, 1);
            assert_eq!((*im).layers, 1);
            assert_eq!((*im).refs, 1);
            assert_eq!((*im).img.0, 7);
            assert_eq!((*im).bytes, 4096);
            assert!((*im).m.dm.0 != 0);
            assert_eq!((*im).pool_fit, 0);
        }
        assert_eq!(c.img_bytes, 4096);
        assert_eq!(c.made_n, 1);
        assert_eq!(c.made_b, 4096);
        assert_eq!(c.shapes.len(), 1);
        let ev = sys::take().0;
        // one image made, one memory bound, nothing destroyed
        assert_eq!(ev.iter().filter(|e| e.what == "create").count(), 1);
        assert_eq!(ev.iter().filter(|e| e.what == "bind").count(), 1);
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 0);
        assert_eq!(sys::imgs_live(), 1);
        free(im);
    }

    #[test]
    fn a_3d_image_is_a_3d_image() {
        let mut c = fresh();
        let d = TexDesc { target: TARGET_3D, format: 0x19, flags: 0xc, samples: 1, width: 8, height: 8, depth: 4, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 8 * 8 * 4 * 4, layer_size: 8 * 8 * 4, layers: 4, bpb: 4, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 12), &rgba8(), 0, Want { zero: false });
        assert!(!im.is_null());
        // SAFETY: im is the image just made.
        unsafe {
            assert_eq!((*im).depth, 4);
            assert_eq!((*im).layers, 1);
            // 2D / 2D-array views of its slices need this
            assert_ne!((*im).cflags & VK_IMAGE_CREATE_2D_ARRAY_COMPATIBLE_BIT, 0);
        }
        free(im);
    }

    #[test]
    fn a_buffer_texture_is_rows_of_its_elements() {
        let mut c = fresh();
        let d = TexDesc { target: TARGET_BUFFER, format: 0x25, flags: 0xc, samples: 1, width: 1024, height: 0, levels: 4, stride: 0, ..Default::default() };
        let l = TexLayout { size: 1024 * 16, layer_size: 1024 * 16, layers: 1, bpb: 16, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 13), &Fmt { vk: VK_FORMAT_R32G32B32A32_SFLOAT, view: VK_FORMAT_R32G32B32A32_SFLOAT, kind: 0, srgb: 0, bpb: 16, bw: 1, bh: 1 }, 0, Want { zero: false });
        assert!(!im.is_null());
        // SAFETY: im is the image just made.
        unsafe {
            // 1024 elements of 16 bytes: one row of 16384 texels
            assert_eq!((*im).w, 1024);
            assert_eq!((*im).h, 1);
            assert_eq!((*im).levels, 1);
            assert_eq!((*im).layers, 1);
        }
        free(im);
    }

    #[test]
    fn a_refused_residency_query_frees_what_it_made() {
        let mut c = fresh();
        sys::set_make(|m| {
            m.pool_sparse = true;
            m.sparse_props = 0;
        });
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0x20, samples: 1, width: 4096, height: 4096, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 4096 * 4096 * 4, layer_size: 4096 * 4096 * 4, layers: 1, bpb: 4, tile_h: 3, tile_d: 0, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 14), &rgba8(), 0, Want { zero: false });
        // the residency image was refused before it was made; the dense one from the same level is what is left
        assert!(!im.is_null());
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "create").count(), 1);
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 0);
        assert_eq!(c.made_n, 1);
        assert_eq!(sys::imgs_live(), 1);
        free(im);
    }

    #[test]
    fn a_refused_image_is_destroyed_and_freed() {
        let mut c = fresh();
        sys::set_make(|m| {
            m.created.clear();
            m.created.push((VK_ERROR_INITIALIZATION_FAILED, VkImage::NULL));
        });
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 64, height: 64, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, layers: 1, bpb: 4, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 15), &rgba8(), 0, Want { zero: false });
        assert!(im.is_null());
        let ev = sys::take().0;
        // no image was made, so none is destroyed; the Img is freed and nothing counted
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 0);
        assert_eq!(ev.iter().filter(|e| e.what == "bind").count(), 0);
        assert_eq!(c.img_bytes, 0);
        assert_eq!(c.made_n, 0);
        assert_eq!(sys::imgs_live(), 0);
        assert!(sys::logs().iter().any(|(_, s)| s.contains("vkCreateImage")));
    }

    #[test]
    fn a_refused_memory_frees_the_image() {
        let mut c = fresh();
        sys::set_make(|m| m.bind = VK_ERROR_OUT_OF_DEVICE_MEMORY);
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 64, height: 64, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, layers: 1, bpb: 4, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 16), &rgba8(), 0, Want { zero: false });
        assert!(im.is_null());
        let ev = sys::take().0;
        // the image it made is destroyed, the Img freed, nothing counted
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 1);
        assert_eq!(c.img_bytes, 0);
        assert_eq!(c.made_n, 0);
        assert_eq!(sys::imgs_live(), 0);
    }

    #[test]
    fn the_format_query_is_made_up_to_three_times() {
        let mut c = fresh();
        sys::set_make(|m| {
            m.fmt_props.clear();
            // the first two refusals, then it takes
            m.fmt_props.push((VK_ERROR_FORMAT_NOT_SUPPORTED, VkImageFormatProperties::default()));
            m.fmt_props.push((VK_ERROR_FORMAT_NOT_SUPPORTED, VkImageFormatProperties::default()));
            m.fmt_props.push((
                VK_SUCCESS,
                VkImageFormatProperties { maxArrayLayers: 256, maxMipLevels: 32, ..Default::default() },
            ));
        });
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 64, height: 64, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, layers: 1, bpb: 4, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 17), &rgba8(), 0, Want { zero: false });
        assert!(!im.is_null());
        // SAFETY: im is the image just made.
        unsafe {
            // storage went at the first refusal, both attachments at the second
            assert_eq!((*im).usage & VK_IMAGE_USAGE_STORAGE_BIT, 0);
            assert_eq!((*im).usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, 0);
            assert_eq!((*im).usage & VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 0);
            assert_ne!((*im).usage & VK_IMAGE_USAGE_SAMPLED_BIT, 0);
        }
        free(im);
    }

    #[test]
    fn a_zero_shared_image_counts_its_allocation_once() {
        let mut c = fresh();
        sys::set_make(|m| {
            m.bind_zero = (VK_SUCCESS, true, true);
            m.reqs = VkMemoryRequirements { size: 8 * MIB, alignment: 4096, memoryTypeBits: 3 };
        });
        let d = TexDesc { target: TARGET_2D, format: 0x19, flags: 0xc, samples: 1, width: 1024, height: 1024, levels: 1, stride: 0, ..Default::default() };
        let l = TexLayout { size: 1024 * 1024 * 4, layer_size: 1024 * 1024 * 4, layers: 1, bpb: 4, ..Default::default() };
        let im = img_create(&mut c, &src(&d, &l, 18), &rgba8(), 0, Want { zero: true });
        assert!(!im.is_null());
        // SAFETY: im is the image just made.
        unsafe {
            assert!((*im).m.z());
            assert_eq!((*im).bytes, 0); // the shared allocation's, counted once
            assert_ne!((*im).cflags & VK_IMAGE_CREATE_ALIAS_BIT, 0);
        }
        assert_eq!(c.img_bytes, 0);
        assert_eq!(c.made_b, 8 * MIB); // counted when it is made
        assert_eq!(sys::make().grew, vec![8 * MIB]);
        free(im);
    }
}
