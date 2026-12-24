//! The mip copy of a streamed texture into guest storage (`vka_tex.c` 3399-3455): a plain image copy that
//! the game also writes from the CPU must leave the same bytes in the storage, or the next CPU write and
//! the next re-upload read what the copy did not write.
//!
//! `sparse_plain_all` is on for this game (`DM_GAME_SPARSE_PLAIN_ALL` 0 is the unset value, whose default
//! is on), so the conditions it guarded are gone: a 2D_ARRAY destination mirrors per layer, a SPARSE
//! plain-pool destination qualifies without `tex_flush_upload`, a pending region write blocks only its own
//! layer, and a region's z offset and depth are not required to be whole.

use super::cache::{self, Cache};
use super::gwlog::Kind;
use super::registry::TexObj;
use super::shape;
use super::sys;
use crate::gfx::nvn::rec::{CopyRegion, CopyT2T};
use crate::gfx::vka::tex::Img;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// `NVN_TEXTURE_FLAGS_SPARSE`.
const TEX_SPARSE: u32 = 0x20;
/// `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS`.
const POOL_CPU_NO_ACCESS: u32 = 0x1;
/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const POOL_VIRTUAL: u32 = 0x200;
/// `NVN_TEXTURE_FLAGS_IMAGE`.
const TEX_IMAGE: u32 = 0x4;
/// `NVN_TEXTURE_FLAGS_COMPRESSIBLE`.
const TEX_COMPRESSIBLE: u32 = 0x8;
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: u32 = 0x10;
/// `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const TEX_LINEAR_RT: u32 = 0x40;
/// NVN texture targets.
const T_2D: i32 = 0x1;
const T_2D_ARRAY: i32 = 0x4;
/// `DM_COPY_RESOLVE`: a Downsample recorded as a texture copy.
const DM_COPY_RESOLVE: i32 = 0x40000000;

/// `g_gml_init` and `g_gml[].used`: a raw global memory write log is in flight, so no guest level is known
/// not to overlap a store the log has not consumed. The raw-store log is not ported yet, so nothing sets
/// this; the check stays where the C makes it.
static GML_BUSY: AtomicBool = AtomicBool::new(false);

/// Whether a raw global memory write log is in flight.
pub fn set_gml_busy(on: bool) {
    GML_BUSY.store(on, Ordering::Relaxed);
}

/// Whether a raw global memory write log is in flight.
pub fn gml_busy() -> bool {
    GML_BUSY.load(Ordering::Relaxed)
}

/// `nvn_ft_tracked`: the destination is registered and not resolved yet, so its storage holds whatever
/// the CPU has written.
fn ft_tracked(serial: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe { crate::gfx::nvn::flush::nvn_ft_tracked(serial) != 0 }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = serial;
        false
    }
}

/// `nvn_tex_mirror_t2t`: the copy into guest memory. True = it happened (the C's 0).
fn mirror_t2t(s: *const TexObj, sl: u32, ss: u32, sr: &CopyRegion, d: *const TexObj, dl: u32, ds: u32, dr: &CopyRegion) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the two textures and their regions outlive the call.
    unsafe { crate::gfx::nvn::texels::nvn_tex_mirror_t2t(s.cast(), sl, ss, sr, d.cast(), dl, ds, dr) == 0 }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (s, sl, ss, sr, d, dl, ds, dr);
        true
    }
}

/// `mirror_mip_storage`: whether the level's bytes can be mirrored into the storage. `dst` says the
/// destination's own checks (a buffer copy that has not been consumed must not read the destination
/// early). The pool's flags are valid only while the pool is alive, which is the `pgen` test before it.
pub fn storage_ok(c: &Cache, t: &TexObj, im: *const Img, lv: u32, layer0: u32, r: &CopyRegion, dst: bool) -> bool {
    let mut pf = 0u32;
    // SAFETY: im is a live image.
    let (mem, pool, pgen, gpu_owned, vpool, par, rsc, samples, layers, kind) = unsafe {
        ((*im).mem, (*im).pool, (*im).pgen, (*im).gpu_owned, (*im).vpool, (*im).par, (*im).rsc, (*im).samples, (*im).layers, (*im).f.kind)
    };
    if t.mem.is_null()
        || t.mem as *const u8 != mem
        || t.pool.is_null()
        || t.pool as *const std::ffi::c_void != pool
        || pgen == 0
        || pgen != sys::pool_live(t.pool, &mut pf, std::ptr::null_mut())
        || pf & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) != 0
        || gpu_owned != 0
        || !vpool.is_null()
        || !par.is_null()
        || rsc != 0
        || t.d != unsafe { (*im).d }
        || samples != 1
        || kind >= 3
        || !(t.d.target == T_2D || t.d.target == T_2D_ARRAY)
        || lv >= t.d.levels
        || lv >= 32
        || t.d.flags as u32 & (TEX_IMAGE | TEX_COMPRESSIBLE | TEX_LINEAR | TEX_LINEAR_RT) != 0
    {
        return false;
    }
    let w = t.d.width >> lv;
    let h = t.d.height >> lv;
    let nz = if r.depth > 0 { r.depth } else { 1 };
    if r.xoffset != 0 || r.yoffset != 0 || r.zoffset < 0 || r.width != (if w != 0 { w } else { 1 }) as i32 || r.height != (if h != 0 { h } else { 1 }) as i32 {
        return false;
    }
    let la0 = layer0.wrapping_add(r.zoffset as u32);
    if la0.wrapping_add(nz as u32) > layers {
        return false;
    }
    for z in 0..nz {
        let la = la0.wrapping_add(z as u32);
        let (off, len) = shape::sub_range(&t.d, &t.l, lv, la);
        if len == 0 || off > t.l.size || len > t.l.size - off {
            return false;
        }
        let lo = t.mem as usize + off as usize;
        if sys::guest_unmapped(lo, len as usize) != 0 {
            return false;
        }
        // A write into this level makes the CPU mirror ambiguous: it may be of a different layer that has
        // not landed yet.
        if unsafe { (*im).rw_pend } != 0 && c.writes.iter().flatten().any(|w| w.im == im.cast_mut() && w.level == lv) {
            return false;
        }
        // A buffer write prepare has not consumed can leave the image and the storage with different
        // bytes, and an earlier buffer copy must not read our destination early.
        let lo64 = lo as u64;
        let hi64 = lo64.wrapping_add(len);
        for g in c.gw.iter() {
            if (g.lo < hi64 && lo64 < g.hi) || (dst && g.kind == Kind::Copy && g.src < hi64 && lo64 < g.src.wrapping_add(g.hi - g.lo)) {
                return false;
            }
        }
    }
    true
}

/// The first eight streamed-mip lines of the process.
static N_STREAMED: AtomicU32 = AtomicU32::new(0);

/// `vka_tex_mirror_mip`: called only after a plain image copy was recorded. The destination keeps
/// following CPU writes, so it is queued for a whole re-upload unless it already does.
pub fn mirror_mip(c: &CopyT2T, s: *mut Img, d: *mut Img) -> bool {
    // SAFETY: the copy owns its two textures, whose heads are tex_t.
    let (src, dst) = unsafe { (&*c.src.cast::<TexObj>(), &*c.dst.cast::<TexObj>()) };
    let sl = if c.has_sv != 0 && c.sv.set_levels() { c.sv.base_level as u32 } else { 0 };
    let dl = if c.has_dv != 0 && c.dv.set_levels() { c.dv.base_level as u32 } else { 0 };
    let sz0 = if c.has_sv != 0 && c.sv.set_layers() { c.sv.min_layer as u32 } else { 0 };
    let dz0 = if c.has_dv != 0 && c.dv.set_layers() { c.dv.min_layer as u32 } else { 0 };
    if (src.d.levels <= 1 && dst.d.levels <= 1) || s == d || src.d.format != dst.d.format || c.flags & DM_COPY_RESOLVE != 0 {
        return false;
    }
    // A new destination can still be entirely empty: its registration, or its being SPARSE in a plain
    // CPU-accessible pool, says to follow its first CPU write.
    let registered = ft_tracked(dst.serial);
    let sparse_plain = dst.d.flags as u32 & TEX_SPARSE != 0;
    // The flush registry's lock is taken by the caller before this one.
    sys::pool_use(true);
    let mut g = cache::lock();
    let ok = mirror_locked(&mut g, c, s, d, src, dst, sl, dl, sz0, dz0, registered, sparse_plain);
    drop(g);
    sys::pool_use(false);
    ok
}

fn mirror_locked(
    c: &mut Cache,
    copy: &CopyT2T,
    s: *mut Img,
    d: *mut Img,
    src: &TexObj,
    dst: &TexObj,
    sl: u32,
    dl: u32,
    sz0: u32,
    dz0: u32,
    registered: bool,
    sparse_plain: bool,
) -> bool {
    // A raw global store names its pages only after completion; until its log is consumed, no guest level
    // is known not to overlap it.
    if gml_busy() {
        return false;
    }
    // SAFETY: s and d are live images.
    let taken = unsafe { (*s).from_mem != 0 || (*s).track != 0 || (*s).wt != 0 }
        && (registered || sparse_plain || unsafe { (*d).from_mem != 0 || (*d).track != 0 || (*d).wt != 0 })
        && storage_ok(c, src, s, sl, sz0, &copy.sr, false)
        && storage_ok(c, dst, d, dl, dz0, &copy.dr, true)
        && mirror_t2t(src, sl, sz0, &copy.sr, dst, dl, dz0, &copy.dr);
    if !taken {
        return false;
    }
    // SAFETY: d is a live image.
    unsafe { (*d).from_mem = 1 };
    // A tracked image sees the mirror's dirty pages; a WriteTexels image already has the VkImage copy. A
    // previously empty or fill-once image starts following storage.
    // SAFETY: d is a live image.
    if unsafe { (*d).track } == 0 && unsafe { (*d).wt } == 0 {
        c.redo_add(d);
    }
    let n = N_STREAMED.fetch_add(1, Ordering::Relaxed);
    if n < 8 {
        sys::log(&format!(
            "streamed mip: serial {} level {} -> serial {} level {} ({}x{}): copied into guest storage too; destination keeps following CPU writes",
            unsafe { (*s).serial },
            sl,
            unsafe { (*d).serial },
            dl,
            copy.dr.width,
            copy.dr.height
        ));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::regions::Write;
    use crate::gfx::nvn::obj::View;
    use crate::gfx::tex_layout::{TexDesc, TexLayout};
    use crate::gfx::vka::tex::Fmt;

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// The cache's content taken out, for a look at it without its lock: a guard kept in a test would make
    /// the next [`fresh`] or the function under test wait for the test itself.
    fn taken() -> Box<Cache> {
        Box::new(std::mem::replace(&mut *cache::lock(), Cache::new()))
    }

    /// The cache reset and the stand-ins cleared. The guard is let go again: [`mirror_mip`] takes the
    /// cache's lock itself, as the C does.
    fn fresh() {
        sys::take();
        sys::take_logs();
        sys::set_frame(1);
        sys::set_fence(0);
        let mut c = cache::lock();
        *c = Cache::new();
    }

    /// The cache, under the lock and let go again.
    fn with(f: impl FnOnce(&mut Cache)) {
        let mut c = cache::lock();
        f(&mut c);
    }

    const MEM: usize = 0x4000;
    const POOL: usize = 0xB001;

    fn img() -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { target: T_2D, width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 64 * 64, layer_size: 64 * 64, layers: 1, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).mem = MEM as *const u8;
            (*im).pool = POOL as *const std::ffi::c_void;
            (*im).pgen = 1;
            (*im).refs = 1;
        }
        im
    }

    fn tex() -> TexObj {
        TexObj {
            d: TexDesc { target: T_2D, width: 64, height: 64, levels: 1, ..Default::default() },
            l: TexLayout { size: 64 * 64, layer_size: 64 * 64, layers: 1, ..Default::default() },
            mem: MEM as *mut u8,
            pool: POOL as *mut std::ffi::c_void,
            serial: 11,
            ..Default::default()
        }
    }

    fn whole() -> CopyRegion {
        CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 64, height: 64, depth: 1 }
    }

    /// The pool is alive with generation 1 and no flags.
    fn pool_ok() {
        sys::set_make(|m| {
            m.pool = 1;
            m.pool_flags = 0;
            m.pool_sparse = false;
        });
    }

    /// A copy of two textures of its own, both whole, of the same format and with mips (a copy of two
    /// single-level textures is not mirrored).
    fn copy_of(src: TexObj, dst: TexObj) -> CopyT2T {
        CopyT2T {
            src: Box::into_raw(Box::new(src)).cast(),
            dst: Box::into_raw(Box::new(dst)).cast(),
            sv: View::new(),
            dv: View::new(),
            has_sv: 0,
            has_dv: 0,
            sr: whole(),
            dr: whole(),
            flags: 0,
        }
    }

    /// Both images and both textures of a copy have mips, and the copy is of the coarsest level: with a
    /// packaged layout's absence a level's length is zero except the last one's.
    fn mipped(s: *mut Img, d: *mut Img, copy: &mut CopyT2T) {
        // SAFETY: s and d are the images under test.
        unsafe {
            (*s).d.levels = 2;
            (*d).d.levels = 2;
            (*copy.src.cast_mut()).d.levels = 2;
            (*copy.dst.cast_mut()).d.levels = 2;
        }
        copy.has_sv = 1;
        copy.sv.mark_set_levels();
        copy.sv.base_level = 1;
        copy.has_dv = 1;
        copy.dv.mark_set_levels();
        copy.dv.base_level = 1;
        // the region is the level's own size: half of level 0's
        copy.sr.width = 32;
        copy.sr.height = 32;
        copy.dr.width = 32;
        copy.dr.height = 32;
    }

    #[test]
    fn a_plain_two_dimensional_copy_is_mirrored() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        let r = whole();
        let c = taken();
        assert!(storage_ok(&c, &t, im, 0, 0, &r, false));
    }

    #[test]
    fn every_condition_of_storage_ok() {
        let _g = guard();
        pool_ok();
        // no storage
        fresh();
        let im = img();
        let mut t = tex();
        t.mem = std::ptr::null_mut();
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // a different storage
        fresh();
        let im = img();
        let mut t = tex();
        t.mem = (MEM + 0x100) as *mut u8;
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // no pool, or another one
        fresh();
        let im = img();
        let mut t = tex();
        t.pool = std::ptr::null_mut();
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        fresh();
        let im = img();
        let mut t = tex();
        t.pool = (POOL + 8) as *mut std::ffi::c_void;
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // the pool is not the generation the image was made in
        fresh();
        let im = img();
        let t = tex();
        sys::set_make(|m| m.pool = 2);
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // a pool the CPU cannot write, or a virtual one
        fresh();
        let im = img();
        let t = tex();
        sys::set_make(|m| m.pool_flags = POOL_CPU_NO_ACCESS);
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        sys::set_make(|m| m.pool_flags = POOL_VIRTUAL);
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // no generation at all
        fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).pgen = 0 };
        let t = tex();
        pool_ok();
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // GPU content, a virtual pool, a level child, a scaled image
        for case in 0..4 {
            fresh();
            let im = img();
            // SAFETY: im is the image under test.
            unsafe {
                match case {
                    0 => (*im).gpu_owned = 1,
                    1 => (*im).vpool = 1 as *const std::ffi::c_void,
                    2 => (*im).par = img(),
                    _ => (*im).rsc = 1,
                }
            }
            let t = tex();
            pool_ok();
            let c = taken();
            assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false), "case {case}");
        }
        // a different description, more than one sample, a depth format, another target, a level past the
        // texture's, or a flag that keeps it out
        for case in 0..7 {
            fresh();
            let im = img();
            let mut t = tex();
            match case {
                0 => t.d.width = 32,
                1 => unsafe { (*im).samples = 2 },
                2 => unsafe { (*im).f.kind = 3 },
                3 => t.d.target = T_2D_ARRAY + 1,
                4 => t.d.levels = 1, // lv 1 is past it
                5 => t.d.flags = TEX_IMAGE as i32,
                _ => t.d.flags = TEX_COMPRESSIBLE as i32,
            }
            pool_ok();
            let lv = if case == 4 { 1 } else { 0 };
            let c = taken();
            assert!(!storage_ok(&c, &t, im, lv, 0, &whole(), false), "case {case}");
        }
        // a 2D_ARRAY is mirrored per layer, so it is allowed
        fresh();
        let im = img();
        let mut t = tex();
        t.d.target = T_2D_ARRAY;
        // SAFETY: im is the image under test.
        unsafe { (*im).d.target = T_2D_ARRAY };
        pool_ok();
        let c = taken();
        assert!(storage_ok(&c, &t, im, 0, 0, &whole(), false));
    }

    #[test]
    fn a_region_that_is_not_the_whole_level_is_refused() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        let c = taken();
        let mut r = whole();
        r.xoffset = 1;
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        let mut r = whole();
        r.yoffset = 1;
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        let mut r = whole();
        r.zoffset = -1;
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        let mut r = whole();
        r.width = 32;
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        let mut r = whole();
        r.height = 32;
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        drop(c);
        // a level whose width is 0 counts as 1
        fresh();
        let im = img();
        let mut t = tex();
        t.d.levels = 2;
        t.d.width = 1;
        t.d.height = 1;
        // SAFETY: im is the image under test.
        unsafe {
            (*im).d.levels = 2;
            (*im).d.width = 1;
            (*im).d.height = 1;
        }
        pool_ok();
        let mut r = whole();
        r.width = 1;
        r.height = 1;
        let c = taken();
        assert!(storage_ok(&c, &t, im, 1, 0, &r, false));
    }

    #[test]
    fn a_layer_past_the_image_is_refused() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let mut t = tex();
        t.d.target = T_2D_ARRAY;
        t.l.size = 2 * 64 * 64;
        // SAFETY: im is the image under test.
        unsafe {
            (*im).layers = 2;
            (*im).d.target = T_2D_ARRAY;
        }
        let mut r = whole();
        r.zoffset = 1;
        r.depth = 2;
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &r, false));
        r.depth = 1;
        assert!(storage_ok(&c, &t, im, 0, 0, &r, false));
    }

    #[test]
    fn a_pending_write_on_the_level_blocks() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        // SAFETY: im is the image under test.
        unsafe { (*im).rw_pend = 1 };
        with(|c| c.writes.push(Some(Write { im, level: 0, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![], copied: false })));
        let mut c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        // another level does not
        c.writes[0] = Some(Write { im, level: 1, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![], copied: false });
        assert!(storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // no pending write: the list is not walked
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        with(|c| c.writes.push(Some(Write { im, level: 0, layer: 0, x: 0, y: 0, w: 1, h: 1, data: vec![], copied: false })));
        let c = taken();
        assert!(storage_ok(&c, &t, im, 0, 0, &whole(), false));
    }

    #[test]
    fn a_gpu_write_over_the_level_blocks() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        with(|c| {
            c.gw.add(Kind::Fill, MEM as u64, 16, 0, 0, None);
        });
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // outside the storage: no
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        with(|c| {
            c.gw.add(Kind::Fill, (MEM + 0x10000) as u64, 16, 0, 0, None);
        });
        let c = taken();
        assert!(storage_ok(&c, &t, im, 0, 0, &whole(), false));
    }

    #[test]
    fn an_unconsumed_buffer_copy_of_the_destination_blocks() {
        let _g = guard();
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        // a copy whose range lies over the storage blocks both of them
        with(|c| {
            c.gw.add(Kind::Copy, MEM as u64, 16, 0x9000, 0, None);
        });
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), true));
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), false));
        drop(c);
        // a copy elsewhere whose source is the storage blocks the destination only
        fresh();
        pool_ok();
        let im = img();
        let t = tex();
        with(|c| {
            c.gw.add(Kind::Copy, 0x20000, 16, MEM as u64, 0, None);
        });
        let c = taken();
        assert!(!storage_ok(&c, &t, im, 0, 0, &whole(), true));
        assert!(storage_ok(&c, &t, im, 0, 0, &whole(), false));
    }

    #[test]
    fn the_mirror_takes_the_destination_over() {
        let _g = guard();
        fresh();
        pool_ok();
        let s = img();
        let d = img();
        // A SPARSE destination in a plain pool qualifies without tex_flush_upload.
        // SAFETY: s and d are the images under test.
        unsafe {
            (*s).from_mem = 1;
            (*d).serial = 12;
            (*d).d.flags = TEX_SPARSE as i32;
        }
        let mut t = tex();
        t.d.flags = TEX_SPARSE as i32;
        let mut copy = copy_of(tex(), t);
        mipped(s, d, &mut copy);
        assert!(mirror_mip(&copy, s, d));
        // SAFETY: d is the destination.
        assert_eq!(unsafe { (*d).from_mem }, 1);
        // SAFETY: d started empty: it now follows its storage.
        assert_eq!(unsafe { (*d).cpu_dirty }, 1);
        let logs = sys::logs();
        assert!(logs.iter().any(|l| l.1.contains("streamed mip: serial")), "{:?}", logs);
        assert!(!sys::pool_use_on());
    }

    #[test]
    fn the_mirror_leaves_a_destination_that_already_follows() {
        let _g = guard();
        fresh();
        pool_ok();
        let s = img();
        let d = img();
        // SAFETY: s and d are the images under test.
        unsafe {
            (*s).from_mem = 1;
            (*d).track = 1;
        }
        let mut copy = copy_of(tex(), tex());
        mipped(s, d, &mut copy);
        assert!(mirror_mip(&copy, s, d));
        // SAFETY: d already followed: it is not queued again.
        assert_eq!(unsafe { (*d).cpu_dirty }, 0);
        assert!(!sys::pool_use_on());
    }

    #[test]
    fn the_mirror_refuses_what_it_cannot_copy() {
        let _g = guard();
        fresh();
        pool_ok();
        let s = img();
        let d = img();
        let mut copy = copy_of(tex(), tex());
        mipped(s, d, &mut copy);
        // the same image
        assert!(!mirror_mip(&copy, s, s));
        // a Downsample
        copy.flags = DM_COPY_RESOLVE;
        assert!(!mirror_mip(&copy, s, d));
        copy.flags = 0;
        // neither texture has mips
        // SAFETY: the copy owns two textures of its own.
        unsafe { (*copy.src.cast_mut()).d.levels = 1; (*copy.dst.cast_mut()).d.levels = 1 }
        assert!(!mirror_mip(&copy, s, d));
        // another format
        // SAFETY: the copy owns two textures of its own.
        unsafe { (*copy.src.cast_mut()).d.levels = 4; (*copy.dst.cast_mut()).d.format = 1 }
        assert!(!mirror_mip(&copy, s, d));
        // a raw global store log in flight
        // SAFETY: the copy owns two textures of its own.
        unsafe { (*copy.dst.cast_mut()).d.format = 0 }
        set_gml_busy(true);
        assert!(!mirror_mip(&copy, s, d));
        set_gml_busy(false);
        // the pool's lock is let go on every way out
        assert!(!sys::pool_use_on());
    }

    /// A raw global store log in flight blocks the mirror, and the same copy is taken once the last log is
    /// let go: the flag is true exactly while an entry is in use.
    #[test]
    fn a_log_in_flight_blocks_the_mirror_until_it_is_let_go() {
        let _g = guard();
        fresh();
        pool_ok();
        set_gml_busy(false);
        let s = img();
        let d = img();
        // SAFETY: s and d are the images under test; both follow their storage.
        unsafe {
            (*s).from_mem = 1;
            (*d).from_mem = 1;
        }
        let mut copy = copy_of(tex(), tex());
        mipped(s, d, &mut copy);
        set_gml_busy(true);
        assert!(!mirror_mip(&copy, s, d));
        set_gml_busy(false);
        assert!(mirror_mip(&copy, s, d));
        // SAFETY: d is the destination.
        assert_eq!(unsafe { (*d).from_mem }, 1);
        assert!(!sys::pool_use_on());
    }
}
