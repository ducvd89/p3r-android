//! The uploads of a sparse texture (`vka_tex.c` 1462-1630): levels and layers whose pages or mappings
//! changed since `(gen, stamp)`, or all of them, gathered from the page table and deswizzled by bands.
//! Bands with nothing mapped are zero texels from the zero buffer, bands that did not change are left
//! alone, and runs of mapped bands go through scratch memory of at most 16 MiB a run.
//!
//! `cb` becomes null after a GPU hang and ends all four loops; the last line is still written.

use super::cache::Cache;
use super::plan::{self, Level};
use super::sys;
use super::whole::Img;
use crate::gfx::tex_layout::TARGET_3D;
use crate::gfx::vk::*;
use std::sync::Mutex;

/// `g_zbuf` and `g_zstate`: 0 not tried, 1 made, -1 failed.
static ZBUF: Mutex<Zero> = Mutex::new(Zero { buf: VkBuffer::NULL, state: 0 });

#[derive(Clone, Copy)]
struct Zero {
    buf: VkBuffer,
    state: i32,
}

/// `zero_src`: a buffer of zero blocks (first half) and of ASTC's zero blocks (second half). Made once;
/// a failure is kept.
pub fn zero_src() -> bool {
    let mut z = ZBUF.lock().unwrap_or_else(|e| e.into_inner());
    if z.state != 0 {
        return z.state > 0;
    }
    z.state = -1;
    let (r, b) = sys::create_buffer((2 * plan::ZHALF) as u64, VK_BUFFER_USAGE_TRANSFER_SRC_BIT);
    if r != VK_SUCCESS {
        return false;
    }
    let mr = sys::buffer_memory_requirements(b);
    let t = sys::mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    let (r, m) = if t == u32::MAX {
        (VK_ERROR_UNKNOWN, VkDeviceMemory::NULL)
    } else {
        sys::allocate_memory(mr.size, t)
    };
    let (r, p) = if r != VK_SUCCESS {
        (r, std::ptr::null_mut())
    } else if sys::bind_buffer_memory(b, m, 0) != VK_SUCCESS {
        (VK_ERROR_UNKNOWN, std::ptr::null_mut())
    } else {
        sys::map_memory(m)
    };
    if r != VK_SUCCESS || p.is_null() {
        sys::red("zero texel buffer not made: unmapped parts of sparse textures go through scratch memory");
        if !m.is_null() {
            sys::free_memory(m);
        }
        sys::destroy_buffer(b);
        return false;
    }
    // SAFETY: the memory is of mr.size bytes and mapped.
    unsafe {
        std::ptr::write_bytes(p.cast::<u8>(), 0, plan::ZHALF);
        let mut k = 0;
        while k < plan::ZHALF {
            std::ptr::copy_nonoverlapping(plan::ASTC_ZERO.as_ptr(), p.cast::<u8>().add(plan::ZHALF + k), 16);
            k += 16;
        }
    }
    sys::unmap_memory(m);
    z.buf = b;
    z.state = 1;
    true
}

/// The zero buffer, once made.
fn zbuf() -> VkBuffer {
    ZBUF.lock().unwrap_or_else(|e| e.into_inner()).buf
}

/// `zero_rows`: block rows `[y0, y1)` of image level `i`, layer `ly` as zero texels from the zero buffer.
/// `false` = not done, the caller zeroes them through scratch memory.
pub fn zero_rows(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, i: u32, ly: u32, w: u32, h: u32, bx: u32, pitch: usize, y0: u32, y1: u32) -> bool {
    // SAFETY: im is a live image.
    let (f, aspect) = unsafe { (&(*im).f, (*im).aspect) };
    let l = Level { w, h, bx, by: plan::blocks(h, f.bh), pitch, rows: 1, bytes: 0 };
    let Some(zones) = plan::zero_rows(&l, f.bh, y0, y1) else {
        return false;
    };
    if !zero_src() {
        return false;
    }
    let mut rg: Vec<VkBufferImageCopy> = Vec::with_capacity(64);
    for z in &zones {
        rg.push(VkBufferImageCopy {
            bufferOffset: if plan::is_astc(f.vk) { plan::ZHALF as u64 } else { 0 },
            bufferRowLength: bx.wrapping_mul(u32::from(f.bw)),
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: aspect, mipLevel: i, baseArrayLayer: ly, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: z.py0 as i32, z: 0 },
            imageExtent: VkExtent3D { width: w, height: z.height, depth: 1 },
        });
        if rg.len() == 64 {
            sys::cmd_copy_to_image(cb, zbuf(), unsafe { (*im).img }, &rg);
            rg.clear();
        }
    }
    if !rg.is_empty() {
        sys::cmd_copy_to_image(cb, zbuf(), unsafe { (*im).img }, &rg);
    }
    let _ = c;
    true
}

/// `rs_ntx`: tiles across image level `i`.
pub fn ntx(im: *mut Img, i: u32) -> u32 {
    // SAFETY: im is a live image.
    let (w, tw) = unsafe { ((*im).w, (*im).rs_tw) };
    plan::tiles_across(w, i, tw)
}

/// `res_level`: image level `i` is bound tile by tile, and its bands are its rows of 64 KB tiles. 1 =
/// that shape; 0 = bound whole and uploaded as a dense one.
pub fn res_level(im: *mut Img, i: u32, band_rows: u32, band_bytes: u64) -> bool {
    // SAFETY: im is a live image.
    let rs = unsafe { (*im).rs };
    if rs.is_null() || i >= sys::vks_tiled(rs.cast()) {
        return false;
    }
    let ntx = ntx(im, i);
    // SAFETY: im is a live image.
    let (h, tw, th, layers) = unsafe { ((*im).h, (*im).rs_tw, (*im).rs_th, (*im).layers) };
    let nty = (h.checked_shr(i).unwrap_or(0).max(1) + th - 1) / th;
    if band_rows.wrapping_mul(u32::from(unsafe { (*im).f.bh })) as u64 == th as u64 && band_bytes == ntx as u64 * 0x10000 {
        return true;
    }
    sys::red_once(
        "res-bands",
        &format!(
            "sparse texture serial {} level {}: bands of {} block rows / {} bytes are not rows of {}x{} tiles: the level is bound whole",
            unsafe { (*im).serial },
            i + unsafe { (*im).base },
            band_rows,
            band_bytes,
            tw,
            th
        ),
    );
    for ly in 0..layers {
        for ty in 0..nty {
            for tx in 0..ntx {
                sys::vks_tile(rs.cast(), i, ly, tx, ty, true);
            }
        }
    }
    false
}

/// `copy_bound`: the bound tiles of bands `[k, k1)` of image level `i`, layer `ly`, from staging `s`.
pub fn copy_bound(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, s: &Span2, i: u32, ly: u32, w: u32, h: u32, pitch: usize, band_rows: u32, k: u32, k1: u32, y0: u32) {
    // SAFETY: im is a live image.
    let (f, aspect, rs) = unsafe { (&(*im).f, (*im).aspect, (*im).rs) };
    let l = Level { w, h, bx: plan::blocks(w, f.bw), by: plan::blocks(h, f.bh), pitch, rows: band_rows, bytes: 0 };
    let mut rg: Vec<VkBufferImageCopy> = Vec::with_capacity(32);
    for r in plan::bound(&l, f, unsafe { (*im).rs_tw }, k, k1, y0, |tx, kk| sys::vks_tile_bound(rs.cast(), i, ly, tx, kk)) {
        rg.push(VkBufferImageCopy {
            bufferOffset: s.off + r.off,
            bufferRowLength: l.bx.wrapping_mul(u32::from(f.bw)),
            bufferImageHeight: r.src_height,
            imageSubresource: VkImageSubresourceLayers { aspectMask: aspect, mipLevel: i, baseArrayLayer: ly, layerCount: 1 },
            imageOffset: VkOffset3D { x: r.x as i32, y: r.y as i32, z: 0 },
            imageExtent: VkExtent3D { width: r.w, height: r.h, depth: 1 },
        });
        if rg.len() == 32 {
            sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, &rg);
            rg.clear();
        }
    }
    if !rg.is_empty() {
        sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, &rg);
    }
    let _ = c;
}

/// A scratch span.
#[derive(Clone, Copy)]
pub struct Span2 {
    pub buf: VkBuffer,
    pub ptr: *mut u8,
    pub off: u64,
}

// SAFETY: a span is made by one thread and read by the helpers through their parts.
unsafe impl Send for Span2 {}
// SAFETY: as above.
unsafe impl Sync for Span2 {}

/// `upload_sparse_parts`: the levels and layers whose pages or mappings changed since `(gen, stamp)`, or
/// all of them.
pub fn parts(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, sgen: u64, stamp: u64, all: bool, bind_only: bool) {
    // SAFETY: im is a live image.
    let (d, f, mem) = unsafe { ((*im).d, (*im).f, (*im).mem as u64) };
    let is3d = d.target == TARGET_3D;
    let mut part: Vec<u8> = Vec::new();
    let mut up = 0u64;
    let mut mapped = 0u64;
    let mut zeroed = 0u64;
    let mut nsub = 0u32;
    let mut nzero = 0u32;
    let mut cb = cb;
    let levels = unsafe { (*im).levels };
    let layers = unsafe { (*im).layers };
    let base = unsafe { (*im).base };
    'levels: for i in 0..levels {
        if cb.0 == 0 {
            break;
        }
        // SAFETY: im is a live image.
        let l = plan::level(unsafe { (*im).w }, unsafe { (*im).h }, i, &f, sys::deswizzle_block_rows(std::ptr::from_ref(&d).cast(), i + base), if is3d { None } else { sys::deswizzle_bands(std::ptr::from_ref(&d).cast(), i + base) });
        let mut bst: Vec<u8> = Vec::new();
        for ly in 0..layers {
            if cb.0 == 0 {
                break;
            }
            let (off, len) = super::shape::sub_range(&d, &unsafe { (*im).L }, i + base, ly);
            if len == 0 || (!all && !sys::sparse_since(unsafe { (*im).vpool }, mem.wrapping_add(off), len, sgen, stamp)) {
                continue;
            }
            let nb = l.bands();
            // Band k: 0 = left alone, 1 = zero texels, 2 = from the page table.
            let rt = res_level(im, i, l.rows, l.bytes);
            if bind_only && !rt {
                continue;
            }
            bst.resize(nb as usize, 0);
            let mut any = false;
            for k in 0..nb {
                let (bo, bl) = l.span(k, len);
                let at = mem.wrapping_add(off).wrapping_add(bo);
                let changed = || all || sys::sparse_since(unsafe { (*im).vpool }, at, bl, sgen, stamp);
                if !rt {
                    let st = if bl == 0 {
                        all as u8
                    } else if !changed() {
                        0
                    } else if sys::sparse_any(unsafe { (*im).vpool }, at, bl) {
                        2
                    } else {
                        1
                    };
                    bst[k as usize] = st;
                    continue;
                }
                // A tiled level: a band is one row of 64 KB tiles. Every changed tile is bound when a
                // page of it is mapped and unbound when none is; no short circuit.
                let mut b2 = 0i32;
                if changed() {
                    for tx in 0..ntx(im, i) {
                        let po = off.wrapping_add(bo).wrapping_add((tx as u64).wrapping_mul(0x10000));
                        b2 |= sys::vks_tile(unsafe { (*im).rs }.cast(), i, ly, tx, k, po < off.wrapping_add(len) && sys::sparse_any(unsafe { (*im).vpool }, mem.wrapping_add(po), 0x10000)) as i32;
                    }
                }
                bst[k as usize] = if b2 != 0 { 2 } else { 0 };
            }
            if bind_only {
                continue;
            }
            for run in plan::runs(&l, &bst) {
                if cb.0 == 0 {
                    break; // the level's line and the counts below are still the C's
                }
                any = true;
                let st = run.st;
                let sz = (run.y1 - run.y0) as usize * l.pitch * if is3d { unsafe { (*im).depth }.checked_shr(i).unwrap_or(0).max(1) } else { 1 } as usize;
                if st == 1 && !is3d && zero_rows(c, im, cb, i, ly, l.w, l.h, l.bx, l.pitch, run.y0, run.y1) {
                    zeroed = zeroed.wrapping_add(sz as u64);
                    continue;
                }
                let Some(s) = sys::scratch(sz as u64, 16) else {
                    sys::red(&format!("sparse texture serial {}: no scratch memory for level {} layer {} ({} bytes)", unsafe { (*im).serial }, i + base, ly, sz));
                    break 'levels;
                };
                let sp = Span2 { buf: s.buf, ptr: s.ptr, off: s.off };
                if st == 1 {
                    // SAFETY: the scratch is of sz bytes.
                    unsafe {
                        if plan::is_astc(f.vk) {
                            let mut q = 0;
                            while q + 16 <= sz {
                                std::ptr::copy_nonoverlapping(plan::ASTC_ZERO.as_ptr(), sp.ptr.add(q), 16);
                                q += 16;
                            }
                        } else {
                            std::ptr::write_bytes(sp.ptr, 0, sz);
                        }
                    }
                    zeroed = zeroed.wrapping_add(sz as u64);
                } else {
                    let so = off.wrapping_add(l.span(run.k, len).0);
                    let mut sl = if l.bytes != 0 { l.span(run.k1, len).0.wrapping_sub(l.span(run.k, len).0) } else { len };
                    if so.wrapping_add(sl) > off.wrapping_add(len) {
                        sl = off.wrapping_add(len).wrapping_sub(so);
                    }
                    if sl as usize > part.len() {
                        part.resize(sl as usize, 0);
                    }
                    mapped = mapped.wrapping_add(sl).wrapping_sub(sys::sparse_copy(unsafe { (*im).vpool }, part.as_mut_ptr().cast(), mem.wrapping_add(so), sl));
                    if plan::is_astc(f.vk) {
                        plan::astc_zero_blocks(&mut part[..sl as usize]);
                    }
                    // the deswizzler reads level lv of layer ly at its offset in the whole storage, and
                    // writes row y at y * pitch: part holds just this run's bytes
                    if sys::deswizzle_rows(
                        std::ptr::from_ref(&d).cast(),
                        i + base,
                        ly,
                        part.as_ptr().wrapping_sub(so as usize).cast(),
                        sp.ptr.wrapping_sub((run.y0 as usize).wrapping_mul(l.pitch)).cast(),
                        l.pitch,
                        run.y0,
                        run.y1,
                    ) {
                        sys::red_once(
                            "sparse-deswizzle",
                            &format!("texture serial {} format {:#x} target {}: no CPU deswizzle", unsafe { (*im).serial }, d.format, d.target),
                        );
                        break 'levels;
                    }
                    up = up.wrapping_add(sz as u64);
                }
                let z = plan::zone(&l, f.bh, run.y0, run.y1);
                let dz = if is3d { unsafe { (*im).depth }.checked_shr(i).unwrap_or(0).max(1) } else { 1 };
                let cp = VkBufferImageCopy {
                    bufferOffset: sp.off,
                    bufferRowLength: l.bx.wrapping_mul(u32::from(f.bw)),
                    bufferImageHeight: (run.y1 - run.y0).wrapping_mul(u32::from(f.bh)),
                    imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: i, baseArrayLayer: ly, layerCount: 1 },
                    imageOffset: VkOffset3D { x: 0, y: z.py0 as i32, z: 0 },
                    imageExtent: VkExtent3D { width: l.w, height: z.height, depth: dz },
                };
                if rt {
                    copy_bound(c, im, cb, &sp, i, ly, l.w, l.h, l.pitch, l.rows, run.k, run.k1, run.y0);
                } else {
                    sys::cmd_copy_to_image(cb, sp.buf, unsafe { (*im).img }, std::slice::from_ref(&cp));
                }
                cb = sys::up_point(cb);
            }
            nsub += any as u32;
            if any && !sys::sparse_any(unsafe { (*im).vpool }, mem.wrapping_add(off), len) {
                nzero += 1;
            }
        }
    }
    if nsub != 0 && sys::counted("sparse-up", 64) {
        sys::log(&format!(
            "sparse texture serial {} {}x{} layers {} levels {}+{} of {} format {:#x}: {} levels x layers uploaded ({} with nothing mapped), {:.1} MiB through staging, {:.1} MiB of zero texels, {:.1} MiB of pages mapped behind them{}",
            unsafe { (*im).serial },
            unsafe { (*im).d.width },
            unsafe { (*im).d.height },
            layers,
            base,
            levels,
            base + levels,
            d.format,
            nsub,
            nzero,
            up as f64 / 1048576.0,
            zeroed as f64 / 1048576.0,
            mapped as f64 / 1048576.0,
            if all { "" } else { " (changed since the last upload)" }
        ));
    }
}

/// `upload_sparse`: generation and stamp, protect the physical pages behind it, then read.
pub fn upload_sparse(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, all: bool) {
    // SAFETY: im is a live image.
    unsafe {
        let (sgen, stamp) = ((*im).vgen, (*im).stamp);
        (*im).vgen = sys::sparse_gen();
        (*im).stamp = sys::dirty_now();
        sys::sparse_protect((*im).vpool, (*im).mem as u64, (*im).L.size as u64);
        parts(c, im, cb, sgen, stamp, all, false);
    }
}

/// `sparse_bind`: a GPU-written sparse texture's residency image, its tiles bound where pages are mapped
/// and unbound where none is, nothing read.
pub fn sparse_bind(c: &mut Cache, im: *mut Img, cb: VkCommandBuffer, all: bool) {
    // SAFETY: im is a live image.
    unsafe {
        let (sgen, stamp) = ((*im).vgen, (*im).stamp);
        (*im).vgen = sys::sparse_gen();
        (*im).stamp = sys::dirty_now();
        parts(c, im, cb, sgen, stamp, all, true);
        if sys::counted("sparse-bind", 24) {
            sys::log(&format!(
                "sparse GPU-written texture serial {} {}x{} layers {} levels {} format {:#x}: tiles bound {}, {:.1} MiB bound of {:.1} MiB of address space",
                (*im).serial,
                (*im).w,
                (*im).h,
                (*im).layers,
                (*im).levels,
                (*im).d.format,
                if all { "at its first use" } else { "again (its mappings changed)" },
                sys::vks_img_bytes((*im).rs.cast()) as f64 / 1048576.0,
                (*im).va as f64 / 1048576.0
            ));
        }
    }
}