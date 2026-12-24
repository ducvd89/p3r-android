//! The game's textures, texture views and the CPU read of them.
//!
//! A texture is the game's own record: a descriptor, the layout computed from it, the pool storage it
//! points at and an initialization serial the replay layer keys its host texture by. Initialize releases
//! the host texture of a live object's old serial first, then clears the object, copies the builder,
//! computes the layout, tests for video memory (which makes the texture linear and computes the layout
//! again), takes a new serial, places the storage where the GPU needs it, copies packaged data and
//! registers the texture with the flush list.

use super::code::{self, Kind};
use super::flush;
use super::obj::{tex_flags, Dev, Pool, Tex, TexBuilder, View, MAGIC_TEX};
use super::sys;
use crate::gfx::nvn::rec::CopyRegion;
use crate::gfx::tex_layout::{self, TexDesc, TexLayout, TARGET_2D, TARGET_BUFFER};
use std::ffi::{c_int, c_uint, c_void};
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// `NVNtextureSparseTileLayout` (nvn.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SparseTileLayout {
    /// Levels laid out in whole 64 KB tiles; the rest are the mip tail.
    pub num_tiled_levels: c_int,
    /// One tile in texels.
    pub tile_width: c_int,
    pub tile_height: c_int,
    pub tile_depth: c_int,
    _reserved: [u8; 16],
}

const _: () = {
    assert!(size_of::<SparseTileLayout>() == 32);
    // SetDefaults clears exactly sizeof(tex_builder_t), Initialize exactly sizeof(tex_t).
    assert!(size_of::<TexBuilder>() == 96);
    assert!(size_of::<Tex>() == 128);
    assert!(size_of::<View>() == 16);
};

/// C's `%#x`: a plain 0 for zero, `0x` and the digits otherwise.
fn hx(v: u32) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

/// C's `%#llx`: a plain 0 for zero.
fn hx64(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

// ---- the builder ----

/// `nvnTextureBuilderSetDefaults`: the device survives the clear, the rest is zero and 2D of 1x1x1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetDefaults(b: *mut TexBuilder) {
    // SAFETY: b is the builder the game gave.
    let dev = unsafe { (*b).dev };
    // SAFETY: b is the builder the game gave; the whole record is cleared.
    unsafe {
        // as the C's memset: the bytes between the fields too, the game may hash the record
        std::ptr::write_bytes(b, 0, 1);
        (*b).dev = dev;
        (*b).d.target = TARGET_2D;
        (*b).d.width = 1;
        (*b).d.height = 1;
        (*b).d.depth = 1;
        (*b).d.levels = 1;
    }
}

/// `nvnTextureBuilderSetDevice`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetDevice(b: *mut TexBuilder, d: *mut Dev) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).dev = d };
}

/// `nvnTextureBuilderSetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetFlags(b: *mut TexBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.flags = f };
}

/// `nvnTextureBuilderSetTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetTarget(b: *mut TexBuilder, t: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.target = t };
}

/// `nvnTextureBuilderSetWidth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetWidth(b: *mut TexBuilder, v: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.width = v as u32 };
}

/// `nvnTextureBuilderSetHeight`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetHeight(b: *mut TexBuilder, v: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.height = v as u32 };
}

/// `nvnTextureBuilderSetDepth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetDepth(b: *mut TexBuilder, v: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.depth = v as u32 };
}

/// `nvnTextureBuilderSetSize1D`: a 1D texture is one row and one layer deep.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetSize1D(b: *mut TexBuilder, w: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).d.width = w as u32;
        (*b).d.height = 1;
        (*b).d.depth = 1;
    }
}

/// `nvnTextureBuilderSetLevels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetLevels(b: *mut TexBuilder, v: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.levels = v as u32 };
}

/// `nvnTextureBuilderSetFormat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetFormat(b: *mut TexBuilder, f: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.format = f };
}

/// `nvnTextureBuilderSetSamples`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetSamples(b: *mut TexBuilder, s: c_int) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.samples = s };
}

/// `nvnTextureBuilderSetStride`: the row stride of a linear texture, its low 32 bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetStride(b: *mut TexBuilder, s: i64) {
    // SAFETY: b is the builder the game gave.
    unsafe { (*b).d.stride = s as u32 };
}

/// `nvnTextureBuilderSetStorage`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetStorage(b: *mut TexBuilder, p: *mut Pool, off: i64) {
    // SAFETY: b is the builder the game gave.
    unsafe {
        (*b).pool = p;
        (*b).off = off;
    }
}

/// `nvnTextureBuilderSetGLTextureName`: said once, there is no OpenGL layer here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetGLTextureName(_b: *mut TexBuilder, _name: c_uint) {
    static ONCE: AtomicU64 = AtomicU64::new(0);
    if ONCE.fetch_add(1, Relaxed) == 0 {
        crate::log!("[RED] [nvn] TextureBuilderSetGLTextureName: no OpenGL layer on this platform shares its textures with NVN");
    }
}

/// `nvnTextureBuilderGetGLTextureName`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetGLTextureName(b: *const TexBuilder) -> c_uint {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).gl_name }
}

/// `nvnTextureBuilderSetPackagedTextureLayout`: byte 0 gives the block height, byte 1 the tile width.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderSetPackagedTextureLayout(b: *mut TexBuilder, l: *const [u8; 8]) {
    // SAFETY: b is the builder the game gave and l is either null or 8 bytes of the game's.
    unsafe {
        (*b).has_layout = c_int::from(!l.is_null()) as u8;
        if !l.is_null() {
            (*b).layout = *l;
        }
        (*b).d.pkg_block_h = if l.is_null() {
            0
        } else {
            (i32::from((*l)[0]) + 1) | (i32::from((*l)[1]) << 16)
        };
    }
}

/// `nvnTextureBuilderGetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetFlags(b: *const TexBuilder) -> c_uint {
    // SAFETY: b is the builder the game filled.
    unsafe { (*b).d.flags as c_uint }
}

/// The packaged layouts said so far, at most 16.
static LAYOUT_LOGGED: AtomicU64 = AtomicU64::new(0);

/// `log_layout`: the first 16 packaged textures, with the layout bytes that decided the block height.
fn log_layout(b: &TexBuilder, l: &TexLayout) {
    if b.has_layout == 0 || LAYOUT_LOGGED.fetch_add(1, Relaxed) >= 16 {
        return;
    }
    crate::log!(
        "[nvn] packaged texture {}x{}x{} levels {} format {} target {} layout bytes {:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x} → block height log2={} (from layout byte 0) size {}",
        b.d.width,
        b.d.height,
        b.d.depth,
        b.d.levels,
        hx(b.d.format as u32),
        b.d.target,
        b.layout[0],
        b.layout[1],
        b.layout[2],
        b.layout[3],
        b.layout[4],
        b.layout[5],
        b.layout[6],
        b.layout[7],
        l.tile_h,
        hx64(l.size),
    );
}

/// `nvnTextureBuilderGetStorageSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetStorageSize(b: *const TexBuilder) -> usize {
    // SAFETY: b is the builder the game filled.
    let b = unsafe { &*b };
    let l = tex_layout::layout(&b.d);
    if l.bpb == 0 {
        crate::log!("[RED] TextureBuilderGetStorageSize unknown format {}", hx(b.d.format as u32));
    }
    log_layout(b, &l);
    l.size as usize
}

/// `nvnTextureBuilderGetStorageAlignment`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetStorageAlignment(b: *const TexBuilder) -> usize {
    // SAFETY: b is the builder the game filled.
    tex_layout::layout(&unsafe { &*b }.d).align as usize
}

/// `sparse_layout`: the tiled levels of a sparse texture and its tile size.
fn sparse_layout(d: &TexDesc, o: *mut SparseTileLayout) {
    let (n, t) = tex_layout::sparse_tiles(d);
    // SAFETY: o is the caller's record.
    unsafe {
        *o = SparseTileLayout::default();
        (*o).num_tiled_levels = n as c_int;
        (*o).tile_width = t[0] as c_int;
        (*o).tile_height = t[1] as c_int;
        (*o).tile_depth = t[2] as c_int;
    }
}

/// `nvnTextureBuilderGetSparseTileLayout`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetSparseTileLayout(b: *const TexBuilder, o: *mut SparseTileLayout) {
    // SAFETY: b is the builder the game filled and o is the caller's record.
    sparse_layout(&unsafe { &*b }.d, o);
}

// ---- Initialize and Finalize ----

/// The first texture initialized while its object was still live.
static LIVE_ONCE: AtomicU64 = AtomicU64::new(0);

/// `nvnTextureInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureInitialize(t: *mut Tex, b: *const TexBuilder) -> c_uint {
    // SAFETY: t is the texture object and b the builder the game filled.
    let (s, o) = unsafe { (&*b, &mut *t) };
    // A live object initialized again without a Finalize: release the host texture of the old serial
    // first, or every init leaves one in the serial table and GPU memory grows every frame.
    if o.magic == MAGIC_TEX && o.serial != 0 {
        if LIVE_ONCE.fetch_add(1, Relaxed) == 0 {
            crate::log!("[nvn] TextureInitialize on a texture object that is still live (no Finalize): releasing the old host texture (first case ser={})", o.serial);
        }
        sys::tex_release(o as *mut Tex);
    }
    // SAFETY: a Tex of zero bytes is valid; the C's memset clears the bytes between the fields too.
    unsafe { std::ptr::write_bytes(std::ptr::from_mut(o), 0, 1) };
    o.magic = MAGIC_TEX;
    o.d = s.d;
    o.pool = s.pool;
    o.off = s.off;
    o.has_layout = s.has_layout;
    o.layout = s.layout;
    if s.set_swz() {
        o.mark_set_swz();
    }
    if s.stencil() {
        o.mark_stencil(true);
    }
    o.swz = s.swz;
    o.l = tex_layout::layout(&o.d);
    o.mem = storage(s.pool, s.off);
    // A texture over video memory is linear, with the codec's row stride when it did not give one.
    let mut vstride: c_uint = 0;
    if !o.mem.is_null() && o.d.flags & tex_flags::FLAGS_LINEAR == 0 && sys::video_mem(o.mem.cast(), o.l.size, &mut vstride) != 0 {
        o.d.flags |= tex_flags::LINEAR;
        if o.d.stride == 0 {
            o.d.stride = if vstride != 0 { vstride } else { 7680 };
        }
        o.l = tex_layout::layout(&o.d);
    }
    o.serial = sys::new_serial();
    sys::tex_init(o);
    // A texture in a shader-code pool is a data use: its range is placed.
    if !o.mem.is_null() && code::data_use(Kind::Tex, o.mem as u64, o.l.size) {
        sys::pool_need(o.mem.cast(), o.l.size, c"a texture in a shader-code pool");
    }
    // A linear texture's GPU content is copied back into the storage.
    if !o.mem.is_null() && o.d.flags & tex_flags::FLAGS_LINEAR != 0 {
        sys::pool_need(o.mem.cast(), o.l.size, c"a linear texture");
    }
    // A buffer texture's storage is read and written by the GPU itself.
    if !o.mem.is_null() && o.d.target == TARGET_BUFFER {
        let (bpb, _, _) = tex_layout::format_block(o.d.format);
        let n = if bpb > 0 { u64::from(o.d.width) * u64::from(bpb) } else { 0 };
        sys::pool_need(o.mem.cast(), n.max(o.l.size), c"a buffer texture");
    }
    // A linear texture is not re-uploaded as packaged: it is created on the pool buffer and reads what
    // was copied in.
    if !s.pkg_data.is_null() && !o.mem.is_null() {
        // SAFETY: o.l.size bytes of the game's packaged data into the pool storage.
        unsafe { std::ptr::copy_nonoverlapping(s.pkg_data.cast::<u8>(), o.mem, o.l.size as usize) };
        if o.d.flags & tex_flags::FLAGS_LINEAR == 0 {
            sys::tex_cpu_written(o);
        }
    }
    flush::add_tex(o);
    1
}

/// The pool storage a builder's pool and offset name, null without either.
fn storage(pool: *mut Pool, off: i64) -> *mut u8 {
    if pool.is_null() {
        return null_mut();
    }
    // SAFETY: pool is a pool object the texture was built over.
    let p = unsafe { &*pool };
    if p.mem.is_null() {
        null_mut()
    } else {
        p.mem.wrapping_add(off as usize)
    }
}

/// `nvnTextureFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureFinalize(t: *mut Tex) {
    // SAFETY: t is the texture object the game gave.
    let o = unsafe { &*t };
    flush::del(o.serial);
    sys::tex_release(t);
    // SAFETY: t is the texture object the game gave.
    unsafe { (*t).magic = 0 };
}

// ---- the queries ----

/// `nvnTextureGetFlags`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetFlags(t: *const Tex) -> c_uint {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.flags as c_uint }
}

/// `nvnTextureGetWidth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetWidth(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.width as c_int }
}

/// `nvnTextureGetHeight`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetHeight(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.height as c_int }
}

/// `nvnTextureGetDepth`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetDepth(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.depth as c_int }
}

/// `nvnTextureGetStorageSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetStorageSize(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).l.size as c_int }
}

/// `nvnTextureGetStride`: the row stride of a linear texture as built, 0 for a block-linear one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetStride(t: *const Tex) -> i64 {
    // SAFETY: t is the texture object.
    i64::from(unsafe { (*t).d.stride })
}

/// `nvnTextureGetLevels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetLevels(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.levels as c_int }
}

/// `nvnTextureGetSparseTileLayout`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetSparseTileLayout(t: *const Tex, o: *mut SparseTileLayout) {
    // SAFETY: t is the texture object and o is the caller's record.
    sparse_layout(&unsafe { &*t }.d, o);
}

/// `nvnTextureGetSamples`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetSamples(t: *const Tex) -> c_int {
    // SAFETY: t is the texture object.
    unsafe { (*t).d.samples }
}

/// `nvnTextureGetMemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetMemoryPool(t: *const Tex) -> *mut Pool {
    // SAFETY: t is the texture object.
    unsafe { (*t).pool }
}

/// `nvnTextureGetMemoryOffset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetMemoryOffset(t: *const Tex) -> i64 {
    // SAFETY: t is the texture object.
    unsafe { (*t).off }
}

/// `nvnTextureGetTextureAddress`: the storage's GPU address, the same space as a pool's buffer address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetTextureAddress(t: *const Tex) -> u64 {
    // SAFETY: t is the texture object.
    let o = unsafe { &*t };
    if o.pool.is_null() {
        return 0;
    }
    // SAFETY: o.pool is a pool object the texture was built over.
    let p = unsafe { &*o.pool };
    let a = p.mem.wrapping_add(o.off as usize);
    if !p.mem.is_null() {
        sys::pool_need(a.cast(), o.l.size, c"a texture's address");
    }
    a as u64
}

/// `zcull_size`: the size of a texture's ZCull save area. The host does no ZCull and never touches the
/// area, but games allocate it from their own pools and NVN does not report 0: 8 bytes per 32x32 tile and
/// layer, at least 256.
pub(super) fn zcull_size(d: &TexDesc) -> usize {
    let tiles = u64::from(d.width.wrapping_add(31) / 32) * u64::from(d.height.wrapping_add(31) / 32) * u64::from(if d.depth != 0 { d.depth } else { 1 });
    if tiles == 0 {
        0x100
    } else {
        ((tiles * 8 + 0xff) & !0xff) as usize
    }
}

/// `nvnTextureGetZCullStorageSize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetZCullStorageSize(t: *const Tex) -> usize {
    // SAFETY: t is the texture object.
    zcull_size(&unsafe { &*t }.d)
}

/// `nvnTextureCompare`: the same descriptor, the same storage and the same channel mapping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureCompare(a: *const Tex, b: *const Tex) -> c_uint {
    // SAFETY: a and b are texture objects.
    let (x, y) = unsafe { (&*a, &*b) };
    c_uint::from(x.d == y.d && x.mem == y.mem && super::obj::tex_swz(x) == super::obj::tex_swz(y))
}

/// `nvnTextureGetRawStorageClass`: no prototype in the header, the meaning unverified.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetRawStorageClass(_t: *const Tex) -> c_int {
    1
}

/// `nvnTextureBuilderGetRawStorageClass`: the class a texture from this builder would report.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureBuilderGetRawStorageClass(_b: *const TexBuilder) -> c_int {
    1
}

// ---- the views ----

/// `nvnTextureViewSetDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetDefaults(v: *mut View) {
    // SAFETY: v is the view the game gave.
    unsafe { *v = View::new() };
}

/// `nvnTextureViewSetLevels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetLevels(v: *mut View, base: c_int, n: c_int) {
    // SAFETY: v is the view the game gave.
    unsafe {
        (*v).mark_set_levels();
        (*v).base_level = base as u8;
        (*v).nlevels = n as u8;
    }
}

/// `nvnTextureViewSetLayers`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetLayers(v: *mut View, min: c_int, n: c_int) {
    // SAFETY: v is the view the game gave.
    unsafe {
        (*v).mark_set_layers();
        (*v).min_layer = min as u16;
        (*v).nlayers = n as u16;
    }
}

/// `nvnTextureViewSetFormat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetFormat(v: *mut View, f: c_int) {
    // SAFETY: v is the view the game gave.
    unsafe {
        (*v).mark_set_format();
        (*v).format = f as u16;
    }
}

/// `nvnTextureViewSetTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewSetTarget(v: *mut View, t: c_int) {
    // SAFETY: v is the view the game gave.
    unsafe {
        (*v).mark_set_target();
        (*v).target = t as u8;
    }
}

/// `nvnTextureViewGetLayers`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureViewGetLayers(v: *const View, min: *mut c_int, n: *mut c_int) -> c_uint {
    // SAFETY: v is the view the game filled and the out pointers are the caller's.
    unsafe {
        let o = &*v;
        if !min.is_null() {
            *min = i32::from(o.min_layer);
        }
        if !n.is_null() {
            *n = i32::from(o.nlayers);
        }
        c_uint::from(o.set_layers())
    }
}

/// `nvnTextureGetViewOffset`: where a view's first level and layer start in the texture's storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureGetViewOffset(t: *const Tex, v: *const View) -> i64 {
    // SAFETY: t is the texture object and v is either null or the view the game filled.
    let (o, w) = unsafe { (&*t, v.as_ref()) };
    let Some(w) = w else { return 0 };
    let mut off = if w.set_levels() { tex_layout::level_offset(&o.d, u32::from(w.base_level)) } else { 0 };
    if w.set_layers() {
        off = off.wrapping_add(u64::from(w.min_layer) * o.l.layer_size);
    }
    off as i64
}

// ---- the CPU read ----

/// The byte strides a read takes when the caller gave none: one block row and one block slice.
fn read_strides(d: &TexDesc, r: &CopyRegion, row: i64, img: i64) -> (i64, i64) {
    let (bpb, bw, bh) = tex_layout::format_block(d.format);
    let wb = (u32::try_from(r.width).unwrap_or(0).wrapping_add(bw - 1) / bw) * bpb;
    let hb = u32::try_from(r.height).unwrap_or(0).wrapping_add(bh - 1) / bh;
    let row = if row == 0 { wb as i64 } else { row };
    let img = if img == 0 { row.wrapping_mul(hb as i64) } else { img };
    (row, img)
}

/// `read_texels`: for a packaged texture the pool memory is the ground truth, a GPU-written texture is
/// read back from its image.
fn read_texels(o: &Tex, v: Option<&View>, r: &CopyRegion, dst: *mut u8, row: i64, img: i64) {
    let (row, img) = read_strides(&o.d, r, row, img);
    let level = v.filter(|v| v.set_levels()).map_or(0, |v| u32::from(v.base_level));
    let layer0 = v.filter(|v| v.set_layers()).map_or(0, |v| u32::from(v.min_layer));
    sys::read_texels(o, level, layer0, r, dst, row as usize, img as usize);
}

/// `nvnTextureReadTexels`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureReadTexels(t: *const Tex, v: *const View, r: *const CopyRegion, dst: *mut c_void) {
    // SAFETY: t is the texture object, v and r are either null or the game's, dst is the caller's.
    let (o, r) = unsafe { (&*t, &*r) };
    read_texels(o, unsafe { v.as_ref() }, r, dst.cast(), 0, 0);
}

/// `nvnTextureReadTexelsStrided`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureReadTexelsStrided(t: *const Tex, v: *const View, r: *const CopyRegion, dst: *mut c_void, row: i64, img: i64) {
    // SAFETY: t is the texture object, v and r are either null or the game's, dst is the caller's.
    let (o, r) = unsafe { (&*t, &*r) };
    read_texels(o, unsafe { v.as_ref() }, r, dst.cast(), row, img);
}

/// `nvnTextureInvalidateTexels`: unified memory, nothing to invalidate.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnTextureInvalidateTexels(_t: *const Tex, _v: *const View, _r: *const CopyRegion) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{SWZ_IDENTITY, MAGIC_POOL};
    use crate::gfx::nvn::sys::SERIAL;
    use std::ptr::null;

    fn pool(mem: u64, size: u64) -> Pool {
        Pool { magic: MAGIC_POOL, flags: 0, mem: mem as *mut u8, size, vp: null_mut(), vmode: 0 }
    }

    fn built() -> TexBuilder {
        let mut b = TexBuilder::new();
        // SAFETY: b is the test's.
        unsafe { nvnTextureBuilderSetDefaults(&mut b) };
        b
    }

    #[test]
    fn set_defaults_clears_the_record_and_keeps_the_device() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = 0x1 as *mut Dev;
        let mut b = TexBuilder::new();
        b.dev = d;
        b.d.width = 64;
        b.gl_name = 7;
        // SAFETY: b is the test's.
        unsafe { nvnTextureBuilderSetDefaults(&mut b) };
        assert_eq!(b.dev, d, "the device survives the clear");
        assert_eq!(b.d.target, TARGET_2D);
        assert_eq!((b.d.width, b.d.height, b.d.depth, b.d.levels), (1, 1, 1, 1));
        assert_eq!(b.gl_name, 0);
        assert_eq!(b.has_layout, 0);
        assert_eq!(b.pkg_data, null());
        assert_eq!(b.swz, 0);
        assert!(!b.set_swz() && !b.stencil());
    }

    #[test]
    fn the_setters_write_the_fields_they_name() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = built();
        let mut p = pool(0x1_0000, 0x1000);
        // SAFETY: b and p are the test's.
        unsafe {
            nvnTextureBuilderSetFlags(&mut b, 0x10);
            nvnTextureBuilderSetTarget(&mut b, TARGET_BUFFER);
            nvnTextureBuilderSetWidth(&mut b, 32);
            nvnTextureBuilderSetHeight(&mut b, 16);
            nvnTextureBuilderSetDepth(&mut b, 4);
            nvnTextureBuilderSetLevels(&mut b, 3);
            nvnTextureBuilderSetFormat(&mut b, 0x19);
            nvnTextureBuilderSetSamples(&mut b, 4);
            nvnTextureBuilderSetStride(&mut b, -1);
            nvnTextureBuilderSetStorage(&mut b, &raw mut p, 0x80);
            nvnTextureBuilderSetGLTextureName(&mut b, 9);
            nvnTextureBuilderSetSize1D(&mut b, 128);
        }
        assert_eq!(b.d.flags, 0x10);
        assert_eq!(b.d.target, TARGET_BUFFER);
        assert_eq!((b.d.width, b.d.height, b.d.depth), (128, 1, 1), "SetSize1D sets height and depth to 1");
        assert_eq!(b.d.levels, 3);
        assert_eq!(b.d.format, 0x19);
        assert_eq!(b.d.samples, 4);
        assert_eq!(b.d.stride, u32::MAX, "the stride keeps its low 32 bits");
        assert_eq!(b.pool, &raw mut p);
        assert_eq!(b.off, 0x80);
        // SetGLTextureName only says its line: the name is not kept, so it reads back as none.
        // SAFETY: b is the test's.
        assert_eq!(unsafe { (nvnTextureBuilderGetFlags(&b), nvnTextureBuilderGetGLTextureName(&b)) }, (0x10, 0));
    }

    #[test]
    fn a_packaged_layout_takes_its_block_height_from_two_bytes() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = built();
        let l = [3u8, 2, 0, 0, 0, 0, 0, 0];
        // SAFETY: b and l are the test's.
        unsafe { nvnTextureBuilderSetPackagedTextureLayout(&mut b, &l) };
        assert_eq!(b.has_layout, 1);
        assert_eq!(b.layout, l);
        assert_eq!(b.d.pkg_block_h, 4 | 2 << 16);
        // SAFETY: b is the test's.
        unsafe { nvnTextureBuilderSetPackagedTextureLayout(&mut b, null()) };
        assert_eq!(b.has_layout, 0);
        assert_eq!(b.d.pkg_block_h, 0);
        assert_eq!(b.layout, l, "the bytes stay from the last layout");
    }

    #[test]
    fn initialize_places_and_marks_what_the_c_says() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::set_video_mem(false, 0);
        sys::clear();
        let mut store = [0u8; 4096];
        let mut p = Pool { magic: MAGIC_POOL, flags: 0, mem: store.as_mut_ptr(), size: store.len() as u64, vp: null_mut(), vmode: 0 };
        let mut b = built();
        b.pool = &raw mut p;
        b.off = 0;
        b.d.format = 0x0A; // 4 bytes per texel, 1x1 blocks
        b.d.width = 4;
        b.d.height = 4;
        let mut t = Tex::new();
        // SAFETY: t, b, p and store are the test's.
        assert_eq!(unsafe { nvnTextureInitialize(&mut t, &b) }, 1);
        assert_eq!(t.magic, MAGIC_TEX);
        assert_ne!(t.serial, 0);
        assert_eq!(t.mem, store.as_mut_ptr());
        assert!(t.l.size <= store.len() as u64);
        // The serial, then the storage of a plain texture: nothing else places it.
        let calls = sys::calls();
        assert_eq!(calls, vec![sys::Call::TexInit((&raw const t) as u64)]);
        // Every later init of the same live object releases the old host texture first.
        let rel = sys::Call::TexRel((&raw const t) as u64);
        let init = sys::Call::TexInit((&raw const t) as u64);
        let at = store.as_mut_ptr() as u64;
        // A linear texture is placed for its write back.
        sys::clear();
        b.d.flags = tex_flags::LINEAR;
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(sys::calls(), vec![rel, init, sys::Call::PoolNeed(at, t.l.size, "a linear texture")]);
        // A buffer texture is placed for the larger of width * bpb and the layout's size.
        sys::clear();
        b.d.flags = 0;
        b.d.target = TARGET_BUFFER;
        b.d.width = 8;
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(sys::calls(), vec![rel, init, sys::Call::PoolNeed(at, 32.max(t.l.size), "a buffer texture")]);
        // Video memory makes it linear, with the codec's stride, and the layout is computed again.
        sys::clear();
        sys::set_video_mem(true, 4096);
        b.d.target = TARGET_2D;
        b.d.width = 4;
        b.d.stride = 0;
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(t.d.flags & tex_flags::LINEAR, tex_flags::LINEAR);
        assert_eq!(t.d.stride, 4096);
        assert_eq!(sys::calls(), vec![rel, init, sys::Call::PoolNeed(at, t.l.size, "a linear texture")]);
        // A stride the builder gave is kept.
        sys::clear();
        b.d.stride = 2048;
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(t.d.stride, 2048);
        sys::set_video_mem(false, 0);
        // Packaged data is copied into the storage and marks the texture CPU-written.
        sys::clear();
        b.d.flags = 0;
        b.d.target = TARGET_2D;
        b.d.width = 4;
        b.d.stride = 0;
        let mut data = vec![0xABu8; tex_layout::layout(&b.d).size as usize];
        b.pkg_data = data.as_ptr().cast();
        // SAFETY: t, b and data are the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(unsafe { std::slice::from_raw_parts(t.mem, t.l.size as usize) }, data.as_slice());
        assert_eq!(sys::calls(), vec![rel, init, sys::Call::TexCpuWritten((&raw const t) as u64)]);
        b.pkg_data = null();
    }

    #[test]
    fn a_texture_initialized_twice_releases_the_old_host_texture() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = pool(0x3_0000, 0x1000);
        let mut b = built();
        b.pool = &raw mut p;
        let mut t = Tex::new();
        // SAFETY: t, b and p are the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        let first = t.serial;
        sys::clear();
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_ne!(t.serial, first, "a new serial");
        assert_eq!(
            sys::calls(),
            vec![sys::Call::TexRel((&raw const t) as u64), sys::Call::TexInit((&raw const t) as u64)],
            "the old host texture goes before the new one is made"
        );
        // Finalize drops the entry and clears the magic.
        sys::clear();
        // SAFETY: t is the test's.
        unsafe { nvnTextureFinalize(&mut t) };
        assert_eq!(t.magic, 0);
        assert_eq!(sys::calls(), vec![sys::Call::TexRel((&raw const t) as u64)]);
        // A finalized object initialized again has nothing live to release.
        sys::clear();
        // SAFETY: t is the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        assert_eq!(sys::calls(), vec![sys::Call::TexInit((&raw const t) as u64)]);
    }

    #[test]
    fn the_queries_answer_what_the_builder_gave() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = pool(0x4_0000, 0x1000);
        let mut b = built();
        b.pool = &raw mut p;
        b.off = 0x40;
        b.d.format = 0x19;
        b.d.width = 64;
        b.d.height = 32;
        b.d.depth = 2;
        b.d.levels = 2;
        b.d.samples = 1;
        b.d.stride = 256;
        let mut t = Tex::new();
        let mut q = Tex::new();
        // SAFETY: t, b, p and q are the test's.
        unsafe {
            nvnTextureInitialize(&mut t, &b);
            q = Tex { pool: null_mut(), ..t };
        }
        // SAFETY: t and q are the test's.
        assert_eq!(
            unsafe {
                (
                    nvnTextureGetWidth(&t),
                    nvnTextureGetHeight(&t),
                    nvnTextureGetDepth(&t),
                    nvnTextureGetLevels(&t),
                    nvnTextureGetSamples(&t),
                    nvnTextureGetStride(&t),
                    nvnTextureGetStorageSize(&t),
                    nvnTextureGetMemoryOffset(&t),
                    nvnTextureGetTextureAddress(&t),
                    nvnTextureGetTextureAddress(&q),
                    nvnTextureGetRawStorageClass(&t),
                    nvnTextureBuilderGetRawStorageClass(&b),
                )
            },
            (64, 32, 2, 2, 1, 256, t.l.size as c_int, 0x40, 0x4_0040, 0, 1, 1)
        );
        // SAFETY: t is the test's.
        assert_eq!(unsafe { nvnTextureGetMemoryPool(&t) }, &raw mut p);
        assert_eq!(sys::calls().last(), Some(&sys::Call::PoolNeed(0x4_0040, t.l.size, "a texture's address")));
    }

    #[test]
    fn zcull_size_grows_with_the_texture_and_is_never_zero() {
        let mut d = TexDesc::default();
        assert_eq!(zcull_size(&d), 0x100, "an empty texture still gets an area");
        d.width = 32;
        d.height = 32;
        assert_eq!(zcull_size(&d), 256, "one tile: 8 bytes rounded up to 256");
        d.width = 1024;
        d.height = 1024;
        d.depth = 4;
        // 32 x 32 tiles of 4 layers: 4096 tiles, 8 bytes each.
        assert_eq!(zcull_size(&d), 32 * 32 * 4 * 8);
        d.depth = 0;
        assert_eq!(zcull_size(&d), 32 * 32 * 8, "a zero depth counts as one layer");
    }

    #[test]
    fn compare_needs_the_same_descriptor_storage_and_mapping() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut x = Tex::new();
        x.d.width = 8;
        x.mem = 0x5_0000 as *mut u8;
        let mut y = x;
        // SAFETY: x and y are the test's.
        assert_eq!(unsafe { nvnTextureCompare(&x, &y) }, 1, "the same object");
        // The identity mapping written out is the default, so it still compares the same.
        y.mark_set_swz();
        y.swz = SWZ_IDENTITY;
        // SAFETY: x and y are the test's.
        assert_eq!(unsafe { nvnTextureCompare(&x, &y) }, 1);
        // A mapping that is not the identity differs.
        y.swz = 0;
        // SAFETY: x and y are the test's.
        assert_eq!(unsafe { nvnTextureCompare(&x, &y) }, 0);
        y.swz = SWZ_IDENTITY;
        y.d.width = 9;
        // SAFETY: x and y are the test's.
        assert_eq!(unsafe { nvnTextureCompare(&x, &y) }, 0, "a different descriptor");
        y.d.width = 8;
        y.mem = 0x5_1000 as *mut u8;
        // SAFETY: x and y are the test's.
        assert_eq!(unsafe { nvnTextureCompare(&x, &y) }, 0, "a different storage");
    }

    #[test]
    fn a_view_answers_its_layers_and_offsets() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = View::new();
        let mut min = -1;
        let mut n = -1;
        // SAFETY: v and the out pointers are the test's.
        unsafe {
            nvnTextureViewSetDefaults(&mut v);
            assert_eq!(nvnTextureViewGetLayers(&v, &mut min, &mut n), 0);
        }
        assert_eq!(v.flags, 0);
        assert_eq!((min, n), (0, 0));
        // SAFETY: v is the test's.
        unsafe {
            nvnTextureViewSetLayers(&mut v, 2, 3);
            nvnTextureViewSetLevels(&mut v, 1, 2);
            nvnTextureViewSetFormat(&mut v, 0x19);
            nvnTextureViewSetTarget(&mut v, TARGET_BUFFER);
        }
        // SAFETY: v and the out pointers are the test's.
        assert_eq!(unsafe { nvnTextureViewGetLayers(&v, &mut min, &mut n) }, 1);
        assert_eq!((min, n), (2, 3));
        assert_eq!(v.format, 0x19);
        assert_eq!(v.target, TARGET_BUFFER as u8);
        // A null view is at offset 0.
        let mut p = pool(0x6_0000, 0x1000);
        let mut b = built();
        b.pool = &raw mut p;
        b.d.format = 0x19;
        b.d.width = 64;
        b.d.height = 64;
        let mut t = Tex::new();
        // SAFETY: t, b and p are the test's.
        unsafe { nvnTextureInitialize(&mut t, &b) };
        let want = i64::try_from(2u64 * t.l.layer_size + tex_layout::level_offset(&t.d, 1)).unwrap();
        // SAFETY: t and v are the test's.
        assert_eq!(unsafe { (nvnTextureGetViewOffset(&t, null()), nvnTextureGetViewOffset(&t, &v)) }, (0, want));
    }

    #[test]
    fn a_read_takes_the_caller_s_strides_or_computes_them() {
        let mut d = TexDesc::default();
        d.format = 0x0A; // 4 bytes per texel, 1x1 blocks
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 5, height: 3, depth: 1 };
        // 5 texels of one row are 20 bytes; 3 rows of one block each.
        assert_eq!(read_strides(&d, &r, 0, 0), (20, 60));
        assert_eq!(read_strides(&d, &r, 16, 0), (16, 48), "the image stride is the row stride times the rows");
        assert_eq!(read_strides(&d, &r, 0, 32), (20, 32));
        // A compressed format rounds the width up to its block.
        d.format = 0x45; // BC1: 8 bytes per 4x4 block
        assert_eq!(read_strides(&d, &r, 0, 0), (16, 16));
    }

    #[test]
    fn a_read_goes_to_the_texture_at_its_level_and_layer() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        sys::clear();
        let mut p = pool(0x7_0000, 0x1000);
        let mut b = built();
        b.pool = &raw mut p;
        b.d.format = 0x0A;
        b.d.width = 64;
        b.d.height = 64;
        let mut t = Tex::new();
        let mut v = View::new();
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 4, height: 4, depth: 1 };
        let mut dst = [0u8; 64];
        // SAFETY: t, v, r and dst are the test's.
        unsafe {
            nvnTextureViewSetLevels(&mut v, 2, 1);
            nvnTextureViewSetLayers(&mut v, 1, 1);
            nvnTextureInitialize(&mut t, &b);
            nvnTextureInvalidateTexels(&t, &v, &r);
        }
        sys::clear();
        // SAFETY: t, v, r and dst are the test's.
        unsafe {
            nvnTextureReadTexels(&t, &v, &r, dst.as_mut_ptr().cast());
            nvnTextureReadTexelsStrided(&t, null(), &r, dst.as_mut_ptr().cast(), 8, 16);
        }
        assert_eq!(
            sys::calls(),
            vec![
                sys::Call::ReadTexels((&raw const t) as u64, 2, 1),
                sys::Call::ReadTexels((&raw const t) as u64, 0, 0),
            ]
        );
    }
}
