//! The uploads of a tracked texture (`vka_tex.c` 1200-1212, 1262-1460): the storage's shared ends, the
//! content the GPU has pending writes over, the rows of a linear or buffer texture and the bands of a
//! block-linear one whose pages the CPU wrote.
//!
//! The order "stamp, protect, then read" is what keeps a CPU write during the copy from being lost: the
//! stamp is taken BEFORE the protection, both before any byte is read, and the old stamp is saved before
//! that.

use super::cache::Cache;
use super::plan::{self, RowsIn};
use super::registry::TexObj;
use super::sys;
use super::texel;
use super::whole::{self, Img};
use crate::gfx::tex_layout::TARGET_BUFFER;
use crate::gfx::vk::*;

/// `VKTR_MAX`.
const RANGES_MAX: usize = 32;

/// `gw_content`: the storage `[mem, mem + n)` as the GPU sees it after the writes recorded so far, and
/// the newest write the content includes. None = memory as it is.
pub fn gw_content(c: &Cache, mem: u64, n: u64) -> (Option<Vec<u8>>, u64) {
    let done = sys::done();
    c.gw.content(mem, n, done, &mut |a, out| {
        // SAFETY: the caller's buffer of out.len() bytes.
        sys::guest_read_mapped(out.as_mut_ptr().cast(), a as usize, out.len())
    })
}

/// `unmapped_content`: the storage read through the guest's mappings, or none when every page is mapped.
pub fn unmapped_content(t: &TexObj) -> Option<Vec<u8>> {
    let size = t.l.size as usize;
    let u = sys::guest_unmapped(t.mem as usize, size);
    if u == 0 {
        return None;
    }
    let mut v = vec![0u8; size];
    // SAFETY: the caller's buffer of size bytes.
    sys::guest_read_mapped(v.as_mut_ptr().cast(), t.mem as usize, size);
    if sys::counted("unmapped", 8) {
        sys::red(&format!(
            "texture serial {}: {} of its {} storage pages at {:p} are not mapped by the guest: read as zeros",
            t.serial,
            u,
            (size + 4095) / 4096,
            t.mem
        ));
    }
    Some(v)
}

/// `img_edges_take`: the storage's two shared ends hashed, and whether the whole pages between them are
/// clean.
pub fn edges_take(im: *mut Img) {
    if im.is_null() {
        return;
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).edged = 0;
        if !(*im).vpool.is_null() || (*im).span.is_null() || (*im).mem.is_null() {
            return;
        }
        // the edges are read in place: a page the guest has not mapped would fault
        if sys::guest_unmapped((*im).mem as usize, (*im).L.size as usize) != 0 {
            return;
        }
        let pg = block();
        let e = plan::edges((*im).mem as usize, (*im).L.size as usize, pg);
        (*im).edge_h[0] = if e.head.1 > e.head.0 { plan::edge_hash(slice(e.head)) } else { 0 };
        (*im).edge_h[1] = if e.tail.1 > e.tail.0 { plan::edge_hash(slice(e.tail)) } else { 0 };
        if (*im).open != 0 {
            // the pages between them answer for themselves (`open_clean`)
            (*im).edged = 1;
            return;
        }
        (*im).edged = !sys::dirty_since_span((*im).span, (*im).mem.cast(), (*im).L.size as usize, (*im).stamp) as i32;
    }
}

/// The guest addresses `[a, b)`.
///
/// # Safety
/// The range is mapped.
unsafe fn slice<'a>(r: (usize, usize)) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(r.0 as *const u8, r.1 - r.0) }
}

/// The dirty tracker's block, or the system's page when it has none.
fn block() -> usize {
    match sys::dirty_block_bytes() {
        0 => sys::page_size(),
        n => n,
    }
}

/// `img_edges_clean`: the whole pages between the shared ends are clean and neither end changed, so the
/// re-upload is skipped and the stamp moved on.
pub fn edges_clean(c: &mut Cache, im: *mut Img) -> bool {
    if im.is_null() {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe {
        if (*im).edged == 0 || !(*im).vpool.is_null() || (*im).span.is_null() || (*im).mem.is_null() {
            return false;
        }
        if sys::guest_unmapped((*im).mem as usize, (*im).L.size as usize) != 0 {
            return false;
        }
        let pg = block();
        let e = plan::edges((*im).mem as usize, (*im).L.size as usize, pg);
        let (ia, ie) = e.inner.unwrap_or((0, 0));
        let st = sys::dirty_now();
        sys::dirty_protect((*im).mem.cast(), (*im).L.size as usize);
        let in_dirty = ie > ia && sys::dirty_since_span((*im).span, (ia as *const u8).cast(), ie - ia, (*im).stamp);
        let h0_bad = e.head.1 > e.head.0 && plan::edge_hash(slice(e.head)) != (*im).edge_h[0];
        let h1_bad = e.tail.1 > e.tail.0 && plan::edge_hash(slice(e.tail)) != (*im).edge_h[1];
        if in_dirty || h0_bad || h1_bad {
            return false;
        }
        (*im).stamp = st;
        edges_take(im);
        c.up.edge_skips += 1;
        (*im).beside = (*im).beside.saturating_add(1);
        let ends = (e.head.1 - e.head.0) + (e.tail.1 - e.tail.0);
        if (*im).beside >= BESIDE && (*im).beside != SHUT && ends <= OPEN_MAX && (*im).edged != 0 && open_on() {
            (*im).open = 1;
            c.up.opened += 1;
        }
        if c.up.edge_skips <= 8 {
            sys::log(&format!(
                "texture serial {} {}x{} format {:#x}: only shared pages written beside it, re-upload skipped ({} so far)",
                (*im).serial, (*im).w, (*im).h, (*im).d.format, c.up.edge_skips
            ));
        }
        true
    }
}

// ---- open images ----
//
// The game packs the small buffers it fills anew every frame next to each other and next to textures.
// Protected, every one of them costs an `mprotect`, a fault at the game's next write beside it and the
// `mprotect` that releases it: 330 times a frame in the mall, with nothing to upload again. An open image
// leaves its shared ends writable and answers by their hashes instead.

/// An image up to this size is open from its first upload; larger ones once their neighbours were written
/// [`BESIDE`] times and their shared ends are no more than this.
const OPEN_MAX: usize = 16 << 10;
const BESIDE: u8 = 3;
/// `beside` of an image that must not be open again.
const SHUT: u8 = u8::MAX;

/// `DM_VK_OPEN_ENDS`, live: 0 = every image is protected whole.
pub fn open_on() -> bool {
    crate::vka_env!("DM_VK_OPEN_ENDS", 1) != 0
}

/// The stamp of an upload and the protection its storage gets, before a byte of it is read.
///
/// # Safety
/// `im` is a live image over `t`.
unsafe fn begin(c: &mut Cache, im: *mut Img, t: &TexObj) {
    let (mem, size) = (t.mem as usize, t.l.size as usize);
    unsafe {
        (*im).stamp = sys::dirty_now();
        let dense = (*im).vpool.is_null() && !(*im).span.is_null() && mem == (*im).mem as usize && size == (*im).L.size as usize;
        if (*im).open == 0 && dense && size <= OPEN_MAX && (*im).beside == 0 && open_on() && sys::guest_unmapped(mem, size) == 0 {
            (*im).open = 1;
            c.up.opened += 1;
        }
        if (*im).open == 0 {
            sys::dirty_protect(t.mem.cast(), size);
        } else if let Some((a, e)) = plan::edges(mem, size, block()).inner {
            sys::dirty_protect((a as *const u8).cast(), e - a);
        }
    }
}

/// Whether an open image's storage is as it was uploaded. Else its next upload takes all of it, and an
/// image above [`OPEN_MAX`] is protected whole again.
///
/// # Safety
/// `im` is a live image with `open` set.
pub unsafe fn open_clean(c: &mut Cache, im: *mut Img) -> bool {
    unsafe {
        let (mem, size) = ((*im).mem as usize, (*im).L.size as usize);
        let t0 = ticks();
        let e = plan::edges(mem, size, block());
        let ends = (e.head.1 - e.head.0) + (e.tail.1 - e.tail.0);
        // tracking in larger blocks since makes the shared ends longer
        let valid = (*im).edged != 0 && ends <= OPEN_MAX && sys::guest_unmapped(mem, size) == 0;
        let clean = valid
            && !e.inner.is_some_and(|(a, z)| sys::dirty_since_span((*im).span, (a as *const u8).cast(), z - a, (*im).stamp))
            && (e.head.1 == e.head.0 || plan::edge_hash(slice(e.head)) == (*im).edge_h[0])
            && (e.tail.1 == e.tail.0 || plan::edge_hash(slice(e.tail)) == (*im).edge_h[1]);
        c.up.open_checks += 1;
        c.up.open_bytes += ends as u64;
        c.up.open_ticks += ticks().wrapping_sub(t0);
        if clean {
            // memory nobody writes near costs nothing when protected, and its hash costs at every check
            if c.up.open_scans & 15 == 0 {
                (*im).quiet += 1;
                if (*im).quiet >= 4 << (*im).closed.min(5) {
                    (*im).quiet = 0;
                    (*im).closed = (*im).closed.saturating_add(1);
                    close(im);
                    (*im).beside = 1;
                }
            }
            return true;
        }
        (*im).quiet = 0;
        c.up.open_changed += 1;
        if !valid || size > OPEN_MAX {
            (*im).open = 0;
            (*im).beside = if valid { 0 } else { SHUT };
        }
        // every page counts as written: the ends' writes left no mark
        (*im).stamp = 0;
        false
    }
}

/// An open image is protected whole from now on. One whose ends changed meanwhile counts as written.
pub fn shut(im: *mut Img) {
    if im.is_null() {
        return;
    }
    // SAFETY: im is a live image.
    unsafe {
        if (*im).open == 0 {
            return;
        }
        (*im).beside = SHUT;
        close(im);
    }
}

/// As [`shut`], for an open image that may be open again.
///
/// # Safety
/// `im` is a live image with `open` set.
unsafe fn close(im: *mut Img) {
    unsafe {
        (*im).open = 0;
        let (mem, size) = ((*im).mem as usize, (*im).L.size as usize);
        let now = sys::dirty_now();
        sys::dirty_protect((*im).mem.cast(), size);
        let e = plan::edges(mem, size, block());
        let same = (*im).edged != 0
            && sys::guest_unmapped(mem, size) == 0
            && !e.inner.is_some_and(|(a, z)| sys::dirty_since_span((*im).span, (a as *const u8).cast(), z - a, (*im).stamp))
            && (e.head.1 == e.head.0 || plan::edge_hash(slice(e.head)) == (*im).edge_h[0])
            && (e.tail.1 == e.tail.0 || plan::edge_hash(slice(e.tail)) == (*im).edge_h[1]);
        (*im).stamp = if same { now } else { 0 };
    }
}

/// The processor's counter, for the statistics.
fn ticks() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let v: u64;
        // SAFETY: the virtual counter.
        unsafe { std::arch::asm!("mrs {v}, cntvct_el0", v = out(reg) v, options(nomem, nostack, preserves_flags)) };
        v
    }
    #[cfg(not(target_arch = "aarch64"))]
    0
}

/// A tick of it in ms.
pub fn tick_ms() -> f64 {
    #[cfg(target_arch = "aarch64")]
    {
        let f: u64;
        // SAFETY: the counter's frequency.
        unsafe { std::arch::asm!("mrs {f}, cntfrq_el0", f = out(reg) f, options(nomem, nostack, preserves_flags)) };
        1e3 / f.max(1) as f64
    }
    #[cfg(not(target_arch = "aarch64"))]
    0.0
}

/// `upload_tracked`: stamp, protect, then read. A write during the copy is seen at the next check.
pub fn upload_tracked(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer) {
    // SAFETY: im is a live image.
    unsafe {
        begin(c, im, t);
        if crate::vka_env!("DM_VK_UP_TRACE", 0) != 0 {
            let e = c.up.sorts.entry((t.d.target as u32, t.d.format as u32, t.l.size as u64, (*im).gw_seen == 0 && (*im).edge_h == [0; 2])).or_default();
            *e = (e.0 + 1, e.1 + t.l.size as u64);
        }
        (*im).tf_up = c.tf_epoch;
    }
    edges_take(im);
    let dense = unsafe { (*im).vpool }.is_null();
    let mut over = None;
    if dense {
        let (v, seen) = gw_content(c, t.mem as u64, t.l.size as u64);
        over = v;
        // SAFETY: im is a live image.
        unsafe { (*im).gw_seen = seen };
    }
    let mut over = over.or_else(|| if dense { unmapped_content(t) } else { None });
    match over.take() {
        Some(bytes) => {
            let mut tc = *t;
            tc.mem = bytes.as_ptr().cast_mut();
            whole::upload(c, im, &tc, cb);
            c.up.gw_over += 1;
        }
        None => whole::upload(c, im, t, cb),
    }
}

/// `upload_fill`: the same without tracking.
pub fn upload_fill(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer) {
    // SAFETY: im is a live image.
    unsafe {
        (*im).tf_up = c.tf_epoch;
    }
    let dense = unsafe { (*im).vpool }.is_null();
    let mut over = None;
    if dense {
        let (v, seen) = gw_content(c, t.mem as u64, t.l.size as u64);
        over = v;
        // SAFETY: im is a live image.
        unsafe { (*im).gw_seen = seen };
    }
    let mut over = over.or_else(|| if dense { unmapped_content(t) } else { None });
    match over.take() {
        Some(bytes) => {
            let mut tc = *t;
            tc.mem = bytes.as_ptr().cast_mut();
            whole::upload(c, im, &tc, cb);
            c.up.gw_over += 1;
        }
        None => whole::upload(c, im, t, cb),
    }
}

/// `tbuf_rows_copy`: rows `[r0, r1)` of a buffer texture's image copied from the storage through scratch
/// memory, in pieces of at most 4 MiB. The part of the last row past the storage's end is zeros.
/// `false` = no scratch, or no command buffer after a GPU hang.
pub fn tbuf_rows_copy(im: *mut Img, t: &TexObj, cb: VkCommandBuffer, r0: u32, r1: u32, nbytes: &mut u64) -> bool {
    // SAFETY: im is a live image.
    let (w, h, size) = unsafe { ((*im).w, (*im).h, t.l.size as usize) };
    let pitch = w as usize * u32::from(unsafe { (*im).f.bpb }) as usize;
    let mut cb = cb;
    for p in plan::tbuf_pieces(w, h, unsafe { (*im).f.bpb }, r0, r1) {
        let Some(s) = sys::scratch(p.bytes as u64, 16) else {
            return false;
        };
        // SAFETY: the scratch is of the piece's bytes and the storage of size.
        unsafe {
            for y in p.y0..p.y1 {
                let (o, n) = plan::tbuf_row(y, pitch, size);
                let dst = s.ptr.add((y - p.y0) as usize * pitch);
                if n != 0 {
                    std::ptr::copy_nonoverlapping(t.mem.add(o), dst, n);
                }
                if (n as u32) < pitch as u32 {
                    std::ptr::write_bytes(dst.add(n), 0, pitch - n);
                }
            }
        }
        let r = VkBufferImageCopy {
            bufferOffset: s.off,
            bufferRowLength: w,
            bufferImageHeight: p.y1 - p.y0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: p.y0 as i32, z: 0 },
            imageExtent: VkExtent3D { width: w, height: p.y1 - p.y0, depth: 1 },
        };
        sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, std::slice::from_ref(&r));
        *nbytes = nbytes.wrapping_add(p.bytes as u64);
        cb = sys::up_point(cb);
        if cb.0 == 0 {
            return false;
        }
    }
    true
}

/// `tbuf_update`: only for updates. Sends only when `DM_VK_TBUF_SWEEP > 0`, and adds to `tb_full` before
/// any early exit.
pub fn tbuf_update(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer, r0: u32, r1: u32, old: u64) -> bool {
    // SAFETY: im is a live image.
    let (pitch, span, bpb) = unsafe {
        (
            (*im).w as usize * u32::from((*im).f.bpb) as usize,
            (*im).span,
            (*im).f.bpb,
        )
    };
    let full = pitch * (r1 - r0) as usize;
    c.up.tb_full = c.up.tb_full.wrapping_add(full as u64);
    if !plan::tbuf_update_ok(full, !span.is_null(), crate::env::int("DM_VK_TBUF_SWEEP", 0)) {
        return false;
    }
    let size = t.l.size as usize;
    let mut out: Vec<texel::Rect> = Vec::with_capacity(RANGES_MAX);
    if !texel::ranges(&mut out, size, unsafe { (*im).w }, u32::from(bpb), r0, r1, |off, len| {
        sys::dirty_bounds_since(span, unsafe { t.mem.add(off) }.cast(), len, old)
    }) || out.is_empty()
    {
        return false;
    }
    let (offs, total) = plan::tbuf_pack(&out.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>(), bpb);
    if total >= full {
        return false;
    }
    let Some(s) = sys::scratch(total as u64, 16) else {
        return false;
    };
    let mut copies: Vec<VkBufferImageCopy> = Vec::with_capacity(out.len());
    for (i, r) in out.iter().enumerate() {
        copies.push(VkBufferImageCopy {
            bufferOffset: offs[i],
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: r.x as i32, y: r.y as i32, z: 0 },
            imageExtent: VkExtent3D { width: r.w, height: r.h, depth: 1 },
        });
    }
    // SAFETY: the scratch is of total bytes and the storage of size.
    unsafe {
        for (i, r) in out.iter().enumerate() {
            let off = (r.y as usize).wrapping_mul(pitch).wrapping_add((r.x as usize).wrapping_mul(u32::from(bpb) as usize));
            std::ptr::copy_nonoverlapping(t.mem.add(off), s.ptr.add(offs[i] as usize), (r.w as usize).wrapping_mul(r.h as usize).wrapping_mul(u32::from(bpb) as usize));
            copies[i].bufferOffset += s.off;
        }
    }
    sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, &copies);
    c.up.rows_up = c.up.rows_up.wrapping_add(total as u64);
    sys::up_point(cb);
    true
}

/// `upload_rows_tracked`: a linear 2D texture of one level and layer whose pages the CPU wrote between
/// `lo` and `hi`: only those rows again. `false` = not such a texture. `true` = done (1), including when
/// the scratch was refused.
pub fn rows(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer, lo: u64, hi: u64) -> bool {
    // SAFETY: im is a live image.
    let i = RowsIn {
        d: &t.d,
        f: &unsafe { (*im).f },
        w: unsafe { (*im).w },
        h: unsafe { (*im).h },
        levels: unsafe { (*im).levels },
        layers: unsafe { (*im).layers },
        depth: unsafe { (*im).depth },
        video: unsafe { (*im).is_video != 0 },
        im_stride: unsafe { (*im).d.stride },
    };
    let Some(r) = plan::rows(&i, lo, hi) else {
        return false;
    };
    let tbuf = t.d.target == TARGET_BUFFER;
    // stamp, protect, then read (upload_tracked); the old stamp is what tbuf_update compares against
    // SAFETY: im is a live image.
    let old = unsafe {
        let old = (*im).stamp;
        begin(c, im, t);
        old
    };
    edges_take(im);
    if tbuf {
        let before = c.up.rows_up;
        if !tbuf_update(c, im, t, cb, r.r0, r.r1, old) {
            let mut nb = 0u64;
            tbuf_rows_copy(im, t, cb, r.r0, r.r1, &mut nb);
            c.up.rows_up = c.up.rows_up.wrapping_add(nb);
        }
        c.up.tb_sent = c.up.tb_sent.wrapping_add(c.up.rows_up.wrapping_sub(before));
        super::refresh::uploaded(c, im);
        return true;
    }
    let Some(s) = sys::scratch((r.pitch * (r.r1 - r.r0) as usize) as u64, 16) else {
        return true; // as the C: the scratch refused, the rows are not uploaded
    };
    // SAFETY: the scratch is of the rows' bytes and the storage of at least r.r1 * r.stride.
    unsafe {
        for y in r.r0..r.r1 {
            std::ptr::copy_nonoverlapping(t.mem.add((y as usize).wrapping_mul(r.stride)), s.ptr.add((y - r.r0) as usize * r.pitch), r.pitch);
        }
    }
    let f = unsafe { &(*im).f };
    let y0 = r.r0.wrapping_mul(u32::from(f.bh));
    let y1 = (r.r1.wrapping_mul(u32::from(f.bh))).min(unsafe { (*im).h });
    let rr = VkBufferImageCopy {
        bufferOffset: s.off,
        bufferRowLength: r.bx.wrapping_mul(u32::from(f.bw)),
        bufferImageHeight: (r.r1 - r.r0).wrapping_mul(u32::from(f.bh)),
        imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
        imageOffset: VkOffset3D { x: 0, y: y0 as i32, z: 0 },
        imageExtent: VkExtent3D { width: unsafe { (*im).w }, height: y1 - y0, depth: 1 },
    };
    sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, std::slice::from_ref(&rr));
    c.up.rows_up = c.up.rows_up.wrapping_add((r.pitch * (r.r1 - r.r0) as usize) as u64);
    true
}

/// `upload_bands_tracked`: a dense block-linear 2D texture whose pages the CPU wrote since `old`: only
/// the bands with a written page are deswizzled and copied. `false` = not such a texture, or content the
/// GPU has pending writes over.
pub fn bands(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer, lo: u64, hi: u64, old: u64) -> bool {
    // SAFETY: im is a live image.
    let i = RowsIn {
        d: &t.d,
        f: &unsafe { (*im).f },
        w: unsafe { (*im).w },
        h: unsafe { (*im).h },
        levels: unsafe { (*im).levels },
        layers: unsafe { (*im).layers },
        depth: unsafe { (*im).depth },
        video: unsafe { (*im).is_video != 0 },
        im_stride: unsafe { (*im).d.stride },
    };
    if !plan::bands_ok(&i, !unsafe { (*im).vpool }.is_null(), unsafe { (*im).m.z() }, unsafe { (*im).L.size } as u64) {
        return false;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).xl } != 0 {
        return false; // whole, so that our smaller levels follow
    }
    let (v, seen) = gw_content(c, t.mem as u64, t.l.size as u64);
    if v.is_some() || unmapped_content(t).is_some() {
        return false;
    }
    // SAFETY: im is a live image.
    unsafe {
        (*im).gw_seen = seen;
        begin(c, im, t);
    }
    edges_take(im);
    let mut up = 0u64;
    let levels = unsafe { (*im).levels };
    let layers = unsafe { (*im).layers };
    let base = unsafe { (*im).base };
    let mut cb = cb;
    for lv in 0..levels {
        // SAFETY: im is a live image.
        let f = unsafe { &(*im).f };
        let l = plan::level(unsafe { (*im).w }, unsafe { (*im).h }, lv, f, sys::deswizzle_block_rows(std::ptr::from_ref(&t.d).cast(), lv + base), sys::deswizzle_bands(std::ptr::from_ref(&t.d).cast(), lv + base));
        for ly in 0..layers {
            let (off, len) = super::shape::sub_range(&t.d, &unsafe { (*im).L }, lv + base, ly);
            if len == 0 || off.wrapping_add(len) <= lo || off >= hi {
                continue;
            }
            let nb = l.bands();
            let mut bst = vec![0u8; nb as usize];
            let mut any = false;
            for k in 0..nb {
                let (bo, bl) = l.span(k, len);
                if bl == 0 || off.wrapping_add(bo).wrapping_add(bl) <= lo || off.wrapping_add(bo) >= hi {
                    continue;
                }
                let s = sys::dirty_since_span(unsafe { (*im).span }, unsafe { t.mem.add((off + bo) as usize) }.cast(), bl as usize, old);
                bst[k as usize] = s as u8;
                any |= s;
            }
            if !any {
                continue;
            }
            for run in plan::runs(&l, &bst) {
                let sz = (run.y1 - run.y0) as usize * l.pitch;
                let Some(s) = sys::scratch(sz as u64, 16) else {
                    return false;
                };
                if sys::deswizzle_rows(
                    std::ptr::from_ref(&t.d).cast(),
                    lv + base,
                    ly,
                    t.mem.cast(),
                    s.ptr.wrapping_sub((run.y0 as usize).wrapping_mul(l.pitch)).cast(),
                    l.pitch,
                    run.y0,
                    run.y1,
                ) {
                    sys::red_once(
                        "band-deswizzle",
                        &format!("texture serial {} format {:#x} target {}: no CPU deswizzle", t.serial, t.d.format, t.d.target),
                    );
                    return false;
                }
                let z = plan::zone(&l, f.bh, run.y0, run.y1);
                let cp = VkBufferImageCopy {
                    bufferOffset: s.off,
                    bufferRowLength: l.bx.wrapping_mul(u32::from(f.bw)),
                    bufferImageHeight: (run.y1 - run.y0).wrapping_mul(u32::from(f.bh)),
                    imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: lv, baseArrayLayer: ly, layerCount: 1 },
                    imageOffset: VkOffset3D { x: 0, y: z.py0 as i32, z: 0 },
                    imageExtent: VkExtent3D { width: l.w, height: z.height, depth: 1 },
                };
                sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, std::slice::from_ref(&cp));
                up = up.wrapping_add(sz as u64);
                cb = sys::up_point(cb);
                if cb.0 == 0 {
                    return false;
                }
            }
        }
    }
    super::whole::add_bytes(up);
    true
}

