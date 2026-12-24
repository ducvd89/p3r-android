//! Writing a texture from the CPU.
//!
//! Texture storage lies in pool memory in the block-linear layout. A region is written by address when
//! it can be, else the whole level is decoded, patched and encoded again. Write protection is lifted and
//! the range marked dirty first, so the replay uploads it again the next time it is used.

use super::code::hx;
use super::obj::{Sync, Tex, View, MAGIC_SYNC, MAGIC_TEX};
use super::rec::CopyRegion;
use super::sys;
use crate::gfx::deswizzle::{self, bl_offset};
use crate::gfx::tex_layout::{self, TARGET_3D};
use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// `ONCE_LOG`: one line per run per place.
macro_rules! once_log {
    ($($a:tt)*) => {{
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            crate::log!("[nvn] {}", ::core::format_args!($($a)*));
        }
    }};
}

/// A zeroed scratch buffer that ends the game with `why` when there is no memory.
struct Scratch {
    p: *mut u8,
    n: usize,
}

impl Scratch {
    fn new(n: usize, why: &str) -> Scratch {
        // SAFETY: a plain allocation.
        let p = unsafe { libc::calloc(n.max(1), 1) }.cast::<u8>();
        if p.is_null() {
            crate::die!("{why}");
        }
        Scratch { p, n }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // SAFETY: p is the calloc above.
        unsafe { libc::free(self.p.cast()) };
    }
}

/// `(n + b - 1) / b` as the C's int arithmetic, then widened to size_t.
fn blocks_int(n: c_int, b: c_int) -> usize {
    (n.wrapping_add(b - 1) / b) as usize
}

/// A level's size in texels along one axis, 1 at least.
fn level_dim(s: u32, level: u32) -> u32 {
    s.wrapping_shr(level).max(1)
}

/// The bytes of a region of a non-3D level, written by block-linear address without decoding the level.
/// The game writes single texels this way. False when the region is out of range or the texture cannot
/// be addressed, and the whole level is then decoded.
///
/// # Safety
/// `t` is a texture whose storage holds `l.size` bytes and `src` holds the region's rows `row` apart.
unsafe fn write_region_bl(t: &Tex, level: u32, layer: u32, r: &CopyRegion, src: *const u8, row: usize, bw: c_int, bh: c_int, bpb: c_int) -> bool {
    let Some(g) = deswizzle::geom(&t.d, level, layer) else { return false };
    if g.bpb as c_int != bpb || r.xoffset < 0 || r.yoffset < 0 || r.width < 0 || r.height < 0 {
        return false;
    }
    let x0 = ((r.xoffset / bw) as u32).wrapping_mul(bpb as u32);
    let y0 = (r.yoffset / bh) as u32;
    let wb = blocks_int(r.width, bw).wrapping_mul(bpb as usize);
    let hb = blocks_int(r.height, bh);
    if (x0 as u64).wrapping_add(wb as u64) > g.row_bytes as u64 || (y0 as u64).wrapping_add(hb as u64) > g.rows as u64 {
        return false;
    }
    if wb == 0 || hb == 0 {
        return true;
    }
    // The row as laid out: padded in a sparse texture's tiled levels.
    let lb = tex_layout::level_gobs(&t.d, level).wrapping_mul(64).max(g.row_bytes);
    let at = |x: u32, y: u32| bl_offset(x, y, 0, lb, g.rows, g.tile_h, g.tile_d);
    let off_lo = at(x0, y0);
    // One 16-byte piece of a GOB (every single texel write): just those bytes.
    if hb == 1 && (x0 >> 4) == (x0.wrapping_add(wb as u32).wrapping_sub(1) >> 4) {
        if g.base.wrapping_add(off_lo).wrapping_add(wb as u64) > t.l.size {
            return false;
        }
        let dst = t.mem.wrapping_add(g.base.wrapping_add(off_lo) as usize);
        sys::guest_write_prepare(dst, wb);
        ptr::copy_nonoverlapping(src, dst, wb);
        return true;
    }
    let off_hi = at(x0.wrapping_add(wb as u32).wrapping_sub(1), y0.wrapping_add(hb as u32).wrapping_sub(1)).wrapping_add(1);
    if off_hi < off_lo || g.base.wrapping_add(off_hi) > t.l.size {
        return false;
    }
    sys::guest_write_prepare(t.mem.wrapping_add(g.base.wrapping_add(off_lo) as usize), (off_hi - off_lo) as usize);
    for y in 0..hb {
        let mut x = 0;
        while x < wb {
            // 16-byte runs are contiguous within a GOB.
            let bx = x0.wrapping_add(x as u32);
            let n = (16 - (bx % 16) as usize).min(wb - x);
            let to = t.mem.wrapping_add(g.base.wrapping_add(at(bx, y0.wrapping_add(y as u32))) as usize);
            ptr::copy_nonoverlapping(src.wrapping_add(y.wrapping_mul(row).wrapping_add(x)), to, n);
            x += n;
        }
    }
    true
}

/// `write_texels`: `row` and `img` are the source's strides, 0 meaning tightly packed.
///
/// # Safety
/// `tp` is a texture object, `v` a view or null, `rp` a region, and `src` holds what the region and the
/// strides name.
unsafe fn write_texels(tp: *const Tex, v: *const View, rp: *const CopyRegion, src: *const u8, row: usize, img: usize) {
    let t = tp.read_unaligned();
    if t.mem.is_null() {
        crate::log!("[RED] WriteTexels: texture has no storage");
        return;
    }
    let (bpb, bw, bh) = tex_layout::format_block(t.d.format);
    if bpb == 0 {
        once_log!("[RED] WriteTexels: unknown format {}", hx(u64::from(t.d.format as u32)));
        return;
    }
    let (bpb, bw, bh) = (bpb as c_int, bw as c_int, bh as c_int);
    let r = rp.read_unaligned();
    let view = if v.is_null() { None } else { Some(v.read_unaligned()) };
    let level = view.filter(View::set_levels).map_or(0, |v| u32::from(v.base_level));
    let layer0 = view.filter(View::set_layers).map_or(0, |v| u32::from(v.min_layer));
    let is3d = t.d.target == TARGET_3D;
    let nz = if r.depth != 0 { r.depth } else { 1 };
    if !is3d {
        let wb0 = blocks_int(r.width, bw).wrapping_mul(bpb as usize);
        let row0 = if row != 0 { row } else { wb0 };
        let img0 = if img != 0 { img } else { row0.wrapping_mul(blocks_int(r.height, bh)) };
        // Only the touched block-linear span of each layer is prepared.
        let mut ok = true;
        for z in 0..nz {
            let zz = r.zoffset.wrapping_add(z);
            if zz < 0 {
                ok = false;
                break;
            }
            let s = src.wrapping_add((z as usize).wrapping_mul(img0));
            ok = write_region_bl(&t, level, layer0.wrapping_add(zz as u32), &r, s, row0, bw, bh, bpb);
            if !ok {
                break;
            }
        }
        if ok {
            sys::tex_write_region(tp, level, layer0, rp, src, row0, img0);
            return;
        }
    }
    let lw = level_dim(t.d.width, level);
    let lh = level_dim(t.d.height, level);
    let lz = if is3d { level_dim(t.d.depth, level) } else { 1 };
    let lp = ((lw.wrapping_add(bw as u32 - 1) / bw as u32) as usize).wrapping_mul(bpb as usize);
    let lr = (lh.wrapping_add(bh as u32 - 1) / bh as u32) as usize;
    let wb = blocks_int(r.width, bw).wrapping_mul(bpb as usize);
    // The C casts the sum to size_t before the division here.
    let hb = (r.height.wrapping_add(bh - 1) as usize) / bh as usize;
    let row = if row != 0 { row } else { wb };
    let img = if img != 0 { img } else { row.wrapping_mul(hb) };
    let lin = Scratch::new(lp.wrapping_mul(lr).wrapping_mul(lz as usize), "WriteTexels allocation failed");
    sys::guest_write_prepare(t.mem, t.l.size as usize);
    // A region that is exactly the whole 2D level overwrites every texel, so the old content is not
    // decoded first (movies write whole frames).
    let whole = !is3d && r.xoffset == 0 && r.yoffset == 0 && r.width as u32 == lw && r.height as u32 == lh;
    for z in 0..nz {
        let zz = r.zoffset.wrapping_add(z);
        let layer = if is3d { 0 } else { layer0.wrapping_add(zz as u32) };
        if ((is3d && z == 0) || !is3d)
            && !whole
            && deswizzle::nvn_deswizzle(&t.d, level, layer, t.mem.cast(), lin.p.cast(), lp) != 0
        {
            once_log!("[RED] WriteTexels deswizzle failed (format {} target {})", hx(u64::from(t.d.format as u32)), t.d.target);
            return;
        }
        let dst = (if is3d { (zz as usize).wrapping_mul(lp).wrapping_mul(lr) } else { 0 })
            .wrapping_add(((r.yoffset / bh) as usize).wrapping_mul(lp))
            .wrapping_add(((r.xoffset / bw) as usize).wrapping_mul(bpb as usize));
        // The C does not check the region against the level. A row that would leave the scratch buffer
        // is left out here instead of overwriting the heap; no row past `limit` can be inside it.
        let limit = lr.wrapping_mul(lz as usize).wrapping_mul(2).wrapping_add(2);
        for y in 0..hb.min(limit) {
            let off = dst.wrapping_add(y.wrapping_mul(lp));
            if off <= lin.n && wb <= lin.n - off {
                let from = src.wrapping_add((z as usize).wrapping_mul(img).wrapping_add(y.wrapping_mul(row)));
                ptr::copy_nonoverlapping(from, lin.p.add(off), wb);
            }
        }
        if !is3d || z == nz - 1 {
            deswizzle::nvn_swizzle(&t.d, level, layer, lin.p.cast_const().cast(), lp, t.mem.cast());
        }
    }
    drop(lin);
    sys::tex_cpu_written(tp);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureWriteTexels(t: *const Tex, v: *const View, r: *const CopyRegion, src: *const c_void) {
    // SAFETY: the game's texture, view, region and source.
    unsafe { write_texels(t, v, r, src.cast(), 0, 0) };
}

/// With the source's row and image strides in bytes (0 = tightly packed, as WriteTexels).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureWriteTexelsStrided(t: *const Tex, v: *const View, r: *const CopyRegion, src: *const c_void, row: isize, img: isize) {
    // SAFETY: as above.
    unsafe { write_texels(t, v, r, src.cast(), row as usize, img as usize) };
}

/// The CPU copy of a texture copy into guest memory. 0 when it happened, -1 when the two textures or
/// the regions cannot be mirrored.
///
/// # Safety
/// `s` and `d` are texture objects and `sr` and `dr` regions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_tex_mirror_t2t(
    s: *const Tex,
    sl: u32,
    ss: u32,
    sr: *const CopyRegion,
    d: *const Tex,
    dl: u32,
    ds: u32,
    dr: *const CopyRegion,
) -> c_int {
    let (s, d) = (s.read_unaligned(), d.read_unaligned());
    let (bpb, bw, bh) = tex_layout::format_block(s.d.format);
    let (dbpb, dbw, dbh) = tex_layout::format_block(d.d.format);
    if s.mem.is_null()
        || d.mem.is_null()
        || bpb == 0
        || bpb != dbpb
        || bw != dbw
        || bh != dbh
        || s.d.target == TARGET_3D
        || d.d.target == TARGET_3D
    {
        return -1;
    }
    let (sr, dr) = (sr.read_unaligned(), dr.read_unaligned());
    if sl >= s.d.levels
        || dl >= d.d.levels
        || sr.width != dr.width
        || sr.height != dr.height
        || sr.xoffset < 0
        || sr.yoffset < 0
        || sr.zoffset < 0
        || dr.zoffset < 0
        || sr.width < 0
        || sr.height < 0
    {
        return -1;
    }
    let lw = level_dim(s.d.width, sl);
    let lh = level_dim(s.d.height, sl);
    let lp = ((lw.wrapping_add(bw - 1) / bw) as usize).wrapping_mul(bpb as usize);
    let lr = (lh.wrapping_add(bh - 1) / bh) as usize;
    let (bpb, bw, bh) = (bpb as c_int, bw as c_int, bh as c_int);
    let x0 = ((sr.xoffset / bw) as usize).wrapping_mul(bpb as usize);
    let y0 = (sr.yoffset / bh) as usize;
    if x0.wrapping_add(blocks_int(sr.width, bw).wrapping_mul(bpb as usize)) > lp || y0.wrapping_add(blocks_int(sr.height, bh)) > lr {
        return -1;
    }
    let lin = Scratch::new(lp.wrapping_mul(lr), "texture copy mirror allocation failed");
    let nz = if sr.depth != 0 { sr.depth } else { 1 };
    let mut ok = true;
    for z in 0..nz {
        let layer = ds.wrapping_add(dr.zoffset.wrapping_add(z) as u32);
        let slayer = ss.wrapping_add(sr.zoffset.wrapping_add(z) as u32);
        ok = deswizzle::nvn_deswizzle(&s.d, sl, slayer, s.mem.cast(), lin.p.cast(), lp) == 0
            && write_region_bl(&d, dl, layer, &dr, lin.p.wrapping_add(y0.wrapping_mul(lp).wrapping_add(x0)), lp, bw, bh, bpb);
        if !ok {
            break;
        }
    }
    if ok { 0 } else { -1 }
}

/// The movie decoder's native-texture output: a whole frame into level 0 of the client texture, as
/// WriteTexels does. Returns the texture format, or -1 when the object is not a texture. With `src`
/// null it only asks for the size.
///
/// # Safety
/// `tw` and `th` are writable or null, and `src` holds `h` rows of `row` bytes or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_host_write_texture(
    nvntex: *const c_void,
    src: *const c_void,
    w: c_int,
    h: c_int,
    row: usize,
    tw: *mut c_int,
    th: *mut c_int,
) -> c_int {
    let t = nvntex.cast::<Tex>();
    // The value the client gives is not necessarily a pointer: it is test-read first.
    if t.is_null() || t as usize & 7 != 0 || !sys::mem_readable(t as u64) {
        return -1;
    }
    if ptr::addr_of!((*t).magic).read() != MAGIC_TEX {
        return -1;
    }
    if !tw.is_null() {
        *tw = ptr::addr_of!((*t).d.width).read() as c_int;
    }
    if !th.is_null() {
        *th = ptr::addr_of!((*t).d.height).read() as c_int;
    }
    if !src.is_null() {
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: w, height: h, depth: 1 };
        write_texels(t, ptr::null(), &r, src.cast(), row, 0);
    }
    ptr::addr_of!((*t).d.format).read()
}

/// Work the host finished on the CPU: the sync object counts as signalled at once (fence 0 is always
/// complete).
///
/// # Safety
/// `nvnsync` is null or points at a sync object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_host_signal_sync(nvnsync: *mut c_void) -> c_int {
    let o = nvnsync.cast::<Sync>();
    if o.is_null() || ptr::addr_of!((*o).magic).read() != MAGIC_SYNC {
        return -1;
    }
    // The fence first: a waiter takes `fenced` as saying the fence is there.
    ptr::addr_of_mut!((*o).fence).write_volatile(0);
    ptr::addr_of_mut!((*o).fenced).write_volatile(1);
    0
}

/// Unified memory and dirty page tracking: nothing to flush.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureFlushTexels(_t: *const Tex, _v: *const View, _r: *const CopyRegion) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::sys::{Call, SERIAL};
    use crate::gfx::tex_layout::TexDesc;

    const RGBA8: c_int = 0x25;
    const BC1: c_int = 0x42;
    const BC7: c_int = 0x4D;
    const TARGET_2D: c_int = 1;
    const TARGET_ARRAY: c_int = 4;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 24) % u64::from(n)) as u32
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next(256) as u8).collect()
        }
    }

    /// A texture over its own storage.
    struct T {
        tex: Box<Tex>,
        mem: Vec<u8>,
    }

    fn make(target: c_int, format: c_int, w: u32, h: u32, depth: u32, levels: u32, seed: u64) -> T {
        let d = TexDesc { target, format, flags: 0, samples: 0, width: w, height: h, depth, levels, stride: 0, pkg_block_h: 0 };
        let mut tex = Box::new(Tex::new());
        tex.magic = MAGIC_TEX;
        tex.d = d;
        tex.l = tex_layout::layout(&d);
        let mut mem = Rng(seed * 77 + 1).bytes(tex.l.size as usize);
        tex.mem = mem.as_mut_ptr();
        T { tex, mem }
    }

    /// The level's rows at the layout's own pitch.
    fn decode(t: &T, level: u32, layer: u32) -> (Vec<u8>, usize, usize) {
        let g = deswizzle::geom(&t.tex.d, level, layer).unwrap();
        let pitch = g.row_bytes as usize;
        let rows = g.rows as usize;
        let mut lin = vec![0; pitch * rows * g.slices as usize];
        // SAFETY: the buffers hold the texture and the level.
        assert_eq!(unsafe { deswizzle::nvn_deswizzle(&t.tex.d, level, layer, t.mem.as_ptr().cast(), lin.as_mut_ptr().cast(), pitch) }, 0);
        (lin, pitch, rows)
    }

    fn encode(mem: &mut [u8], t: &T, level: u32, layer: u32, lin: &[u8], pitch: usize) {
        // SAFETY: as above.
        unsafe { deswizzle::nvn_swizzle(&t.tex.d, level, layer, lin.as_ptr().cast(), pitch, mem.as_mut_ptr().cast()) };
    }

    #[test]
    fn a_region_written_by_address_equals_decode_patch_encode() {
        let _g = lock();
        let mut rng = Rng(12345);
        for (format, bpb, b) in [(RGBA8, 4usize, 1u32), (BC1, 8, 4), (BC7, 16, 4)] {
            for round in 0..200 {
                let t = make(TARGET_ARRAY, format, 200, 96, 3, 4, round);
                let (level, layer) = (rng.next(4), rng.next(3));
                let (lin, pitch, rows) = decode(&t, level, layer);
                let (bw, bh) = (pitch / bpb, rows);
                // Every third round is one block (the single-segment path).
                let (x, y) = (rng.next(bw as u32) as usize, rng.next(bh as u32) as usize);
                let (w, h) = if round % 3 == 0 {
                    (1, 1)
                } else {
                    (1 + rng.next((bw - x) as u32) as usize, 1 + rng.next((bh - y) as u32) as usize)
                };
                let r = CopyRegion {
                    xoffset: (x as u32 * b) as i32,
                    yoffset: (y as u32 * b) as i32,
                    zoffset: 0,
                    width: (w as u32 * b) as i32,
                    height: (h as u32 * b) as i32,
                    depth: 1,
                };
                let row = w * bpb + rng.next(3) as usize * 7;
                let src = rng.bytes(row * h);
                let mut expected = t.mem.clone();
                let mut patched = lin.clone();
                for k in 0..h {
                    patched[(y + k) * pitch + x * bpb..][..w * bpb].copy_from_slice(&src[k * row..][..w * bpb]);
                }
                encode(&mut expected, &t, level, layer, &patched, pitch);
                // SAFETY: the texture's storage and the source's rows.
                let done = unsafe {
                    write_region_bl(&t.tex, level, layer, &r, src.as_ptr(), row, b as c_int, b as c_int, bpb as c_int)
                };
                assert!(done);
                assert!(expected == t.mem, "format {format:#x} round {round} level {level} {x},{y} {w}x{h}");
            }
        }
    }

    #[test]
    fn a_region_that_cannot_be_addressed_is_refused_and_an_empty_one_passes() {
        let _g = lock();
        let t = make(TARGET_2D, RGBA8, 64, 32, 1, 1, 1);
        let before = t.mem.clone();
        let src = [7u8; 64];
        let region = |x, y, w, h| CopyRegion { xoffset: x, yoffset: y, zoffset: 0, width: w, height: h, depth: 1 };
        let go = |r: CopyRegion, level, bpb| unsafe { write_region_bl(&t.tex, level, 0, &r, src.as_ptr(), 16, 1, 1, bpb) };
        for r in [region(63, 0, 2, 1), region(0, 31, 1, 2), region(-1, 0, 1, 1), region(0, -1, 1, 1), region(0, 0, -1, 1), region(0, 0, 1, -1)] {
            assert!(!go(r, 0, 4));
        }
        assert!(!go(region(0, 0, 1, 1), 1, 4), "a level it does not have");
        assert!(!go(region(0, 0, 1, 1), 0, 8), "another block size");
        assert!(go(region(0, 0, 0, 5), 0, 4));
        assert!(go(region(0, 0, 5, 0), 0, 4));
        assert!(before == t.mem);
    }

    fn view(level: Option<u8>, layer: Option<u16>) -> View {
        let mut v = View::new();
        if let Some(l) = level {
            v.mark_set_levels();
            v.base_level = l;
        }
        if let Some(l) = layer {
            v.mark_set_layers();
            v.min_layer = l;
        }
        v
    }

    fn relevant() -> Vec<Call> {
        sys::calls()
            .into_iter()
            .filter(|c| matches!(c, Call::WritePrepare(..) | Call::TexWriteRegion(..) | Call::TexCpuWritten(..)))
            .collect()
    }

    #[test]
    fn a_strided_source_goes_to_the_view_level_and_layers() {
        let _g = lock();
        let t = make(TARGET_ARRAY, RGBA8, 64, 64, 4, 3, 3);
        let v = view(Some(1), Some(1));
        let r = CopyRegion { xoffset: 4, yoffset: 2, zoffset: 1, width: 8, height: 4, depth: 2 };
        let (row, img) = (48usize, 48 * 7);
        let mut rng = Rng(9);
        let src = rng.bytes(img * 2);
        let mut expected = t.mem.clone();
        // Level 1 of the layers 1 + 1 and 1 + 2.
        for z in 0..2 {
            let layer = 2 + z as u32;
            let (mut lin, pitch, _) = decode(&t, 1, layer);
            for k in 0..4 {
                lin[(2 + k) * pitch + 16..][..32].copy_from_slice(&src[z * img + k * row..][..32]);
            }
            encode(&mut expected, &t, 1, layer, &lin, pitch);
        }
        sys::clear();
        // SAFETY: the texture, the view, the region and the source.
        unsafe { nvnTextureWriteTexelsStrided(&*t.tex, &v, &r, src.as_ptr().cast(), row as isize, img as isize) };
        assert!(expected == t.mem);
        let tex = &*t.tex as *const Tex as u64;
        let calls = relevant();
        // Two prepared spans, then the host image is told once, with the layer of the view alone.
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2], Call::TexWriteRegion(tex, 1, 1, src.as_ptr() as u64, row, img));
    }

    #[test]
    fn a_tight_source_and_a_negative_row_stride() {
        let _g = lock();
        let t = make(TARGET_2D, RGBA8, 64, 32, 1, 1, 4);
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 16, height: 3, depth: 0 };
        let src = Rng(5).bytes(64 * 3);
        for (row, start, order) in [(0isize, 0usize, [0, 1, 2]), (-64, 128, [2, 1, 0])] {
            let (mut lin, pitch, _) = decode(&t, 0, 0);
            for (k, &s) in order.iter().enumerate() {
                lin[k * pitch..][..64].copy_from_slice(&src[s * 64..][..64]);
            }
            let mut expected = t.mem.clone();
            encode(&mut expected, &t, 0, 0, &lin, pitch);
            sys::clear();
            // SAFETY: the rows lie in src.
            unsafe { nvnTextureWriteTexelsStrided(&*t.tex, ptr::null(), &r, src.as_ptr().add(start).cast(), row, 0) };
            assert!(expected == t.mem, "row {row}");
        }
    }

    #[test]
    fn a_region_past_the_row_falls_back_to_the_whole_level() {
        let _g = lock();
        let t = make(TARGET_2D, RGBA8, 64, 32, 1, 1, 6);
        // x 62, width 4: two texels of every row run into the next one, inside the level.
        let r = CopyRegion { xoffset: 62, yoffset: 1, zoffset: 0, width: 4, height: 2, depth: 1 };
        let src = Rng(7).bytes(32);
        let (mut lin, pitch, _) = decode(&t, 0, 0);
        for k in 0..2 {
            lin[(1 + k) * pitch + 248..][..16].copy_from_slice(&src[k * 16..][..16]);
        }
        let mut expected = t.mem.clone();
        encode(&mut expected, &t, 0, 0, &lin, pitch);
        sys::clear();
        // SAFETY: as above.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, src.as_ptr().cast()) };
        assert!(expected == t.mem);
        let tex = &*t.tex as *const Tex;
        assert_eq!(
            relevant(),
            [Call::WritePrepare(t.tex.mem as u64, t.tex.l.size as usize), Call::TexCpuWritten(tex as u64)]
        );
    }

    #[test]
    fn a_region_past_the_scratch_buffer_is_cut_and_a_bad_layer_ends_without_the_upload() {
        let _g = lock();
        let t = make(TARGET_2D, RGBA8, 64, 32, 1, 1, 8);
        let src = vec![1u8; 64 * 64 * 4];
        let r = CopyRegion { xoffset: 0, yoffset: 30, zoffset: 0, width: 64, height: 40, depth: 1 };
        sys::clear();
        // SAFETY: as above.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, src.as_ptr().cast()) };
        let (lin, pitch, _) = decode(&t, 0, 0);
        assert!(lin[30 * pitch..].iter().all(|&b| b == 1));
        assert_eq!(relevant().len(), 2);
        // Layer -1: the decode refuses it.
        let before = t.mem.clone();
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: -1, width: 4, height: 1, depth: 1 };
        sys::clear();
        // SAFETY: as above.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, src.as_ptr().cast()) };
        assert!(before == t.mem);
        assert_eq!(relevant(), [Call::WritePrepare(t.tex.mem as u64, t.tex.l.size as usize)]);
    }

    #[test]
    fn no_storage_and_an_unknown_format_write_nothing() {
        let _g = lock();
        let mut t = make(TARGET_2D, RGBA8, 16, 16, 1, 1, 9);
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 1, height: 1, depth: 1 };
        sys::clear();
        t.tex.d.format = 0;
        // SAFETY: nothing is read from the source.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, ptr::null()) };
        t.tex.d.format = RGBA8;
        t.tex.mem = ptr::null_mut();
        // SAFETY: as above.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, ptr::null()) };
        assert!(relevant().is_empty());
    }

    #[test]
    fn a_3d_texture_is_decoded_once_and_encoded_after_the_last_slice() {
        let _g = lock();
        let t = make(TARGET_3D, RGBA8, 32, 16, 8, 2, 10);
        let r = CopyRegion { xoffset: 4, yoffset: 2, zoffset: 3, width: 8, height: 3, depth: 4 };
        let src = Rng(11).bytes(8 * 4 * 3 * 4);
        let (mut lin, pitch, rows) = decode(&t, 0, 0);
        for z in 0..4 {
            for k in 0..3 {
                lin[(3 + z) * pitch * rows + (2 + k) * pitch + 16..][..32].copy_from_slice(&src[z * 96 + k * 32..][..32]);
            }
        }
        let mut expected = t.mem.clone();
        encode(&mut expected, &t, 0, 0, &lin, pitch);
        sys::clear();
        // SAFETY: as above.
        unsafe { nvnTextureWriteTexels(&*t.tex, ptr::null(), &r, src.as_ptr().cast()) };
        assert!(expected == t.mem);
        assert_eq!(relevant().len(), 2);
    }

    #[test]
    fn the_mirror_copies_a_region_between_textures() {
        let _g = lock();
        let s = make(TARGET_ARRAY, BC1, 128, 64, 4, 2, 12);
        let d = make(TARGET_ARRAY, BC1, 96, 48, 3, 2, 13);
        let sr = CopyRegion { xoffset: 8, yoffset: 4, zoffset: 1, width: 16, height: 8, depth: 2 };
        let dr = CopyRegion { xoffset: 4, yoffset: 12, zoffset: 0, width: 16, height: 8, depth: 9 };
        let mut expected = d.mem.clone();
        // Source level 0 layers 1 and 2 (+1), destination level 1 layers 1 and 2 (ds 1 + 0).
        for z in 0..2u32 {
            let (src, sp, _) = decode(&s, 0, 2 + z);
            let (mut dst, dp, _) = decode(&d, 1, 1 + z);
            for k in 0..2 {
                dst[(3 + k) * dp + 8..][..32].copy_from_slice(&src[(1 + k) * sp + 16..][..32]);
            }
            encode(&mut expected, &d, 1, 1 + z, &dst, dp);
        }
        // SAFETY: two textures and two regions.
        let go = |sr: &CopyRegion, dr: &CopyRegion, sl, dl| unsafe { nvn_tex_mirror_t2t(&*s.tex, sl, 1, sr, &*d.tex, dl, 1, dr) };
        assert_eq!(go(&sr, &dr, 0, 1), 0);
        assert!(expected == d.mem);
        for bad in [
            CopyRegion { width: 12, ..sr },
            CopyRegion { height: 4, ..sr },
            CopyRegion { xoffset: -4, ..sr },
            CopyRegion { zoffset: -1, ..sr },
            CopyRegion { xoffset: 120, ..sr },
        ] {
            assert_eq!(go(&bad, &dr, 0, 1), -1);
        }
        assert_eq!(go(&sr, &CopyRegion { zoffset: -1, ..dr }, 0, 1), -1);
        assert_eq!(go(&sr, &CopyRegion { xoffset: 100, ..dr }, 0, 1), -1);
        assert_eq!(go(&sr, &dr, 2, 1), -1);
        assert_eq!(go(&sr, &dr, 0, 2), -1);
        assert!(expected == d.mem);
        let other = make(TARGET_ARRAY, BC7, 96, 48, 3, 2, 14);
        // SAFETY: as above.
        assert_eq!(unsafe { nvn_tex_mirror_t2t(&*s.tex, 0, 1, &sr, &*other.tex, 0, 1, &dr) }, -1);
    }

    #[test]
    fn the_host_write_checks_the_object_and_the_sync_is_signalled() {
        let _g = lock();
        let t = make(TARGET_2D, RGBA8, 32, 16, 1, 1, 15);
        let p = (&*t.tex as *const Tex).cast::<c_void>();
        let (mut w, mut h) = (0, 0);
        sys::clear();
        // SAFETY: a texture object and two out words.
        unsafe {
            assert_eq!(nvn_host_write_texture(p, ptr::null(), 0, 0, 0, &mut w, &mut h), RGBA8);
            assert_eq!((w, h), (32, 16));
            assert!(relevant().is_empty());
            assert_eq!(nvn_host_write_texture(ptr::null(), ptr::null(), 0, 0, 0, &mut w, &mut h), -1);
            assert_eq!(nvn_host_write_texture(p.wrapping_byte_add(4), ptr::null(), 0, 0, 0, &mut w, &mut h), -1);
            sys::set_unreadable(p as u64);
            assert_eq!(nvn_host_write_texture(p, ptr::null(), 0, 0, 0, &mut w, &mut h), -1);
            sys::set_unreadable(0);
            let not = [0u64; 16];
            assert_eq!(nvn_host_write_texture(not.as_ptr().cast(), ptr::null(), 0, 0, 0, &mut w, &mut h), -1);
        }
        let src = Rng(16).bytes(128 * 16);
        let mut expected = t.mem.clone();
        encode(&mut expected, &t, 0, 0, &src, 128);
        // SAFETY: src holds 16 rows of 128 bytes.
        assert_eq!(unsafe { nvn_host_write_texture(p, src.as_ptr().cast(), 32, 16, 128, ptr::null_mut(), ptr::null_mut()) }, RGBA8);
        assert!(expected == t.mem);

        let mut s = Sync { magic: MAGIC_SYNC, fenced: 0, fence: 99 };
        // SAFETY: a sync object, then null and a wrong magic.
        unsafe {
            assert_eq!(nvn_host_signal_sync((&raw mut s).cast()), 0);
            assert_eq!((s.fence, s.fenced), (0, 1));
            assert_eq!(nvn_host_signal_sync(ptr::null_mut()), -1);
            s = Sync { magic: 1, fenced: 0, fence: 99 };
            assert_eq!(nvn_host_signal_sync((&raw mut s).cast()), -1);
            assert_eq!((s.fence, s.fenced), (99, 0));
        }
    }
}
