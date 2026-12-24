//! The CPU's texel reads (`vka_tex.c` 5304-5432, `nvnTextureReadTexels`). Two sources: the GPU never wrote
//! the texture, so its guest storage holds the content, read (and de-swizzled) there; or the GPU wrote it
//! (render target, copy destination, shader image), and it is copied back from its Vulkan image.
//!
//! The copy's state (pool, command buffer, fence, buffer) is a mutex of its own, taken without the cache's
//! lock: a read runs on a game thread while the replay records.

use super::cache;
use super::registry::TexObj;
use super::sys;
use crate::gfx::nvn::rec::CopyRegion;
use crate::gfx::tex_layout::{self, TARGET_3D};
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};

/// `g_rtmu` and the four statics beside it: the copy's pool, command buffer, fence and buffer.
static RT: Mutex<Rt> = Mutex::new(Rt::new());

struct Rt {
    pool: VkCommandPool,
    cb: VkCommandBuffer,
    fence: VkFence,
    buf: VkBuffer,
    mem: VkDeviceMemory,
    map: *mut c_void,
    /// `g_rtsize`: the buffer's size. It grows, never shrinks.
    size: u64,
}

// SAFETY: the map belongs to the memory this mutex owns, and no other thread reads it.
unsafe impl Send for Rt {}

impl Rt {
    const fn new() -> Rt {
        Rt { pool: VkCommandPool::NULL, cb: VkCommandBuffer::NULL, fence: VkFence::NULL, buf: VkBuffer::NULL, mem: VkDeviceMemory::NULL, map: std::ptr::null_mut(), size: 0 }
    }
}

/// The copy's lock.
fn rt() -> MutexGuard<'static, Rt> {
    RT.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the region asks of the format: the guest's block size and the region's bytes.
#[derive(Clone, Copy)]
pub struct Plan {
    pub bw: u32,
    pub bh: u32,
    pub bpb: u32,
    /// The region's width in bytes, one row.
    pub wb: usize,
    /// The region's height in rows.
    pub hb: usize,
    /// The region's first byte in a row, and its first row in a level.
    pub x0: usize,
    pub y0: usize,
    pub nz: usize,
    pub is3d: bool,
}

/// `nvn_fmt_bpb` of the texture's format and the region's own numbers. `None` = no bytes per texel or a
/// region of no width, so nothing is read.
pub fn plan(t: &TexObj, r: &CopyRegion) -> Option<Plan> {
    let (bpb, bw, bh) = tex_layout::format_block(t.d.format);
    if bpb == 0 || r.width <= 0 {
        return None;
    }
    let wb = ((r.width as u32 + bw - 1) / bw) as usize * bpb as usize;
    let hb = ((if r.height > 0 { r.height as u32 } else { 1 }) + bh - 1) / bh;
    Some(Plan {
        bw,
        bh,
        bpb,
        wb,
        hb: hb as usize,
        x0: (r.xoffset / bw as i32) as usize * bpb as usize,
        y0: (r.yoffset as usize) / (bh as usize),
        nz: if r.depth > 0 { r.depth as usize } else { 1 },
        is3d: t.d.target == TARGET_3D,
    })
}

/// From guest storage: a linear texture's rows at the texture's pitch, or a block-linear level
/// de-swizzled and the region's rows copied out. True = done.
///
/// A sparse pool is read through the page table, unmapped pages as zeros; a plain pool is not asked twice.
/// `lin` is on the heap, and a level of no bytes is an empty allocation, as `malloc(0)` is in the C.
pub fn storage(p: &Plan, t: &TexObj, level: u32, layer0: u32, r: &CopyRegion, dst: &mut [u8], row: usize, img: usize) -> bool {
    if t.mem.is_null() {
        return false;
    }
    let mut mem = t.mem as *const u8;
    let mut part: Option<Vec<u8>> = None;
    // Through the page table, unmapped pages as 0: the range itself may be inaccessible.
    if !t.pool.is_null() && super::first::pool_sparse(t.pool) {
        let size = if t.l.size != 0 { t.l.size as usize } else { 1 };
        let mut v = vec![0u8; size];
        // SAFETY: nvn_sparse_copy writes size bytes at v.
        let got = sys::sparse_copy(t.pool, v.as_mut_ptr().cast(), t.mem as u64, t.l.size as u64);
        let _ = got;
        mem = v.as_ptr();
        part = Some(v);
    }
    let lw = if t.d.width >> level != 0 { t.d.width >> level } else { 1 };
    let lh = if t.d.height >> level != 0 { t.d.height >> level } else { 1 };
    let lz = if p.is3d { if t.d.depth >> level != 0 { t.d.depth >> level } else { 1 } } else { 1 };
    let lp = ((lw + p.bw - 1) / p.bw) as usize * p.bpb as usize;
    let lr = ((lh + p.bh - 1) / p.bh) as usize;
    let linear = t.d.flags & tex_layout::FLAGS_LINEAR != 0;
    if linear {
        // Rows at the texture's pitch, level 0 only, as the uploads take it.
        let pitch = if t.d.stride != 0 { t.d.stride as usize } else { lp };
        if level != 0 || p.is3d {
            return false;
        }
        for z in 0..p.nz {
            let lo = (layer0.wrapping_add(r.zoffset as u32 + z as u32) as u64).wrapping_mul(t.l.layer_size);
            for y in 0..p.hb {
                let so = lo.wrapping_add((p.y0 + y) as u64 * pitch as u64).wrapping_add(p.x0 as u64);
                let at = &mut dst[z * img + y * row..z * img + y * row + p.wb];
                if so.wrapping_add(p.wb as u64) <= t.l.size as u64 {
                    // SAFETY: the storage holds wb bytes at so.
                    unsafe { std::ptr::copy_nonoverlapping(mem.add(so as usize), at.as_mut_ptr(), p.wb) };
                } else {
                    at.fill(0);
                }
            }
        }
        return true;
    }
    // Block-linear: the whole level de-swizzled, then the region's rows copied.
    let mut lin = vec![0u8; lp * lr * lz as usize];
    let mut done = true;
    for z in 0..p.nz {
        let layer = if p.is3d { 0 } else { layer0.wrapping_add(r.zoffset as u32 + z as u32) };
        // A 3D level is de-swizzled once, at its first slice.
        if p.is3d && z != 0 {
            // SAFETY: the slice reads what the first one de-swizzled.
        } else if sys::deswizzle(&t.d, level, layer, mem.cast(), lin.as_mut_ptr().cast(), lp) {
            done = false;
            break;
        }
        let src = unsafe { lin.as_ptr().add(if p.is3d { (r.zoffset as usize + z) * lp * lr } else { 0 }) };
        for y in 0..p.hb {
            if p.y0 + y >= lr {
                break;
            }
            let at = &mut dst[z * img + y * row..z * img + y * row + p.wb];
            // SAFETY: the level holds lp bytes a row and lr of them.
            unsafe { std::ptr::copy_nonoverlapping(src.add((p.y0 + y) * lp + p.x0), at.as_mut_ptr(), p.wb) };
        }
    }
    drop(part);
    done
}

/// `rt_gpu`: the region copied back from the image. True = done.
#[cfg(all(target_os = "android", not(test)))]
fn gpu(im: *mut Img, p: &Plan, level: u32, layer0: u32, r: &CopyRegion, dst: &mut [u8], row: usize, img: usize) -> bool {
    let mut lv = level;
    if !crate::gfx::replay::copy_buffer::img_lv(unsafe { &*im }, &mut lv) {
        return false;
    }
    // SAFETY: im is a held image.
    let (samples, aspect, fmt, target) = unsafe { ((*im).samples, (*im).aspect, (*im).d.format, (*im).d.target) };
    if samples > 1 || aspect & !VK_IMAGE_ASPECT_COLOR_BIT as u32 != 0 {
        return false;
    }
    // The image is not in the guest's bytes (a substituted format).
    let (gbpb, bw, bh) = tex_layout::format_block(fmt);
    // SAFETY: im is a held image.
    let (f_bpb, f_bw, f_bh) = unsafe { ((*im).f.bpb as u32, (*im).f.bw as u32, (*im).f.bh as u32) };
    if gbpb != f_bpb || bw != f_bw || bh != f_bh {
        return false;
    }
    let is3d = target == TARGET_3D;
    let n = p.wb as u64 * p.hb as u64 * p.nz as u64;
    let mut g = rt();
    if g.pool.0 == 0 {
        let pi = VkCommandPoolCreateInfo { flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, queueFamilyIndex: unsafe { crate::gfx::vka::v() }.qf, ..Default::default() };
        let (r2, p2) = sys::create_command_pool(&pi);
        g.pool = if r2 == VK_SUCCESS { p2 } else { VkCommandPool::NULL };
    }
    if g.pool.0 != 0 && g.cb.0 == 0 {
        let (r2, cb) = sys::allocate_command_buffer(g.pool);
        g.cb = if r2 == VK_SUCCESS { cb } else { VkCommandBuffer::NULL };
    }
    if g.fence.0 == 0 {
        let (r2, f) = sys::create_fence();
        g.fence = if r2 == VK_SUCCESS { f } else { VkFence::NULL };
    }
    if g.cb.0 == 0 || g.fence.0 == 0 || !rt_buf(&mut g, n) || !sys::queue_idle() {
        return false;
    }
    if sys::reset_command_buffer(g.cb) != VK_SUCCESS || sys::reset_fence(g.fence) != VK_SUCCESS {
        return false;
    }
    sys::begin_command_buffer(g.cb);
    let mb = VkMemoryBarrier { srcAccessMask: VK_ACCESS_MEMORY_WRITE_BIT, dstAccessMask: VK_ACCESS_TRANSFER_READ_BIT, ..Default::default() };
    sys::cmd_barrier(g.cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, &mb);
    // SAFETY: im is a held image.
    let (image, layers) = unsafe { ((*im).img, (*im).layers) };
    let mut c = [VkBufferImageCopy::default(); 64];
    let mut nc = 0usize;
    for z in 0..p.nz {
        if nc == 64 {
            break;
        }
        let sl = if is3d { 0 } else { layer0.wrapping_add(r.zoffset as u32 + z as u32) };
        if !is3d && sl >= layers {
            break; // one that is past the layers ends the list
        }
        c[nc] = VkBufferImageCopy {
            bufferOffset: z as u64 * p.wb as u64 * p.hb as u64,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: lv, baseArrayLayer: sl, layerCount: 1 },
            imageOffset: VkOffset3D { x: r.xoffset, y: r.yoffset, z: if is3d { r.zoffset + z as i32 } else { 0 } },
            imageExtent: VkExtent3D { width: r.width as u32, height: if r.height > 0 { r.height as u32 } else { 1 }, depth: 1 },
        };
        nc += 1;
    }
    if nc != 0 {
        sys::cmd_copy_to_buffer(g.cb, image, g.buf, &c[..nc]);
    }
    let hb_ = VkMemoryBarrier { srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, dstAccessMask: VK_ACCESS_HOST_READ_BIT, ..Default::default() };
    sys::cmd_barrier(g.cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, &hb_);
    sys::end_command_buffer(g.cb);
    let sr = sys::queue_submit(g.cb, g.fence);
    // A slice past the layers was left out: the copy does not cover the region.
    if nc == p.nz && sr == VK_SUCCESS && sys::wait_fence(g.fence, sys::hang_ns()) == VK_SUCCESS {
        for z in 0..p.nz {
            for y in 0..p.hb {
                let at = &mut dst[z * img + y * row..z * img + y * row + p.wb];
                // SAFETY: the buffer holds hb rows of wb bytes a slice.
                unsafe { std::ptr::copy_nonoverlapping(g.map.add((z * p.hb + y) * p.wb) as *const u8, at.as_mut_ptr(), p.wb) };
            }
        }
        return true;
    }
    false
}

/// `rt_buf`: the host-visible buffer the GPU copies into, grown to `n` bytes.
#[cfg(all(target_os = "android", not(test)))]
fn rt_buf(g: &mut Rt, n: u64) -> bool {
    if g.size >= n {
        return true;
    }
    if g.buf.0 != 0 {
        sys::destroy_buffer(g.buf);
        sys::free_memory(g.mem);
        g.buf = VkBuffer::NULL;
        g.mem = VkDeviceMemory::NULL;
        g.size = 0;
    }
    let (r, b) = sys::create_buffer(n, VK_BUFFER_USAGE_TRANSFER_DST_BIT);
    if r != VK_SUCCESS {
        g.buf = VkBuffer::NULL;
        return false;
    }
    g.buf = b;
    let mr = sys::buffer_memory_requirements(b);
    let mut t = sys::mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if t == u32::MAX {
        t = sys::mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    }
    let (r, m) = if t == u32::MAX { (VK_ERROR_OUT_OF_DEVICE_MEMORY, VkDeviceMemory::NULL) } else { sys::allocate_memory(mr.size, t) };
    if r != VK_SUCCESS || sys::bind_buffer_memory(b, m, 0) != VK_SUCCESS {
        if m.0 != 0 {
            sys::free_memory(m);
        }
        sys::destroy_buffer(b);
        g.buf = VkBuffer::NULL;
        g.mem = VkDeviceMemory::NULL;
        return false;
    }
    let (r, map) = sys::map_memory(m);
    if r != VK_SUCCESS {
        sys::free_memory(m);
        sys::destroy_buffer(b);
        g.buf = VkBuffer::NULL;
        g.mem = VkDeviceMemory::NULL;
        return false;
    }
    g.mem = m;
    g.map = map;
    g.size = n;
    true
}

/// `mtl_read_texels`: the game has waited for the GPU, as NVN requires. `row` and `img` are dst's pitches.
pub fn read_texels(t: *const TexObj, level: u32, layer0: u32, r: &CopyRegion, dst: &mut [u8], row: usize, img: usize) {
    let Some(t) = (unsafe { t.as_ref() }) else { return };
    let Some(p) = plan(t, r) else { return };
    let im = if sys::has_dev() {
        let mut c = cache::lock();
        c.acquire(t.serial)
    } else {
        std::ptr::null_mut()
    };
    let mut done = false;
    let mut how = "storage";
    if !im.is_null() {
        // SAFETY: im is a held image.
        if unsafe { (*im).gpu_owned } != 0 {
            #[cfg(all(target_os = "android", not(test)))]
            {
                done = gpu(im, &p, level, layer0, r, dst, row, img);
            }
            #[cfg(not(all(target_os = "android", not(test))))]
            {
                let _ = (im, level, layer0);
            }
            how = if done { "image (GPU-written)" } else { "storage (the GPU-written image could not be copied back)" };
        }
    }
    if !done && !t.mem.is_null() {
        done = storage(&p, t, level, layer0, r, dst, row, img);
    }
    if !done {
        // Zeros rather than whatever dst held.
        let n = img * (p.nz - 1) + row * (p.hb - 1) + p.wb;
        dst[..n].fill(0);
    }
    if sys::counted("read-texels", 8) {
        sys::log(&format!(
            "{}ReadTexels: texture serial {} {}x{}x{} target {} format {:#x} flags {:#x} level {} layer {}, region {},{},{} {}x{}x{}: read from its {}{}",
            if done { "" } else { "[RED] " },
            t.serial,
            t.d.width,
            t.d.height,
            t.d.depth,
            t.d.target,
            t.d.format,
            t.d.flags,
            level,
            layer0,
            r.xoffset,
            r.yoffset,
            r.zoffset,
            r.width,
            r.height,
            r.depth,
            if done { how } else { "nothing readable" },
            if done { "" } else { ": zeros" }
        ));
    }
    if !im.is_null() {
        let mut c = cache::lock();
        c.drop_im(im);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::TARGET_2D;

    /// Real memory of `size` bytes at a known address: the reads go through the pointer.
    fn mem(size: usize) -> usize {
        let b: Box<[u8]> = vec![0u8; size].into_boxed_slice();
        Box::into_raw(b).cast::<u8>() as usize
    }

    /// A 64x64 RGBA8 texture, swizzled with the crate's own swizzle into guest memory.
    fn swizzled() -> (TexObj, Vec<u8>) {
        let mut t = TexObj {
            d: tex_layout::TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, levels: 1, ..Default::default() },
            l: tex_layout::TexLayout { size: 64 * 64 * 4, layer_size: 64 * 64 * 4, layers: 1, bpb: 4, ..Default::default() },
            mem: std::ptr::null_mut(),
            serial: 7,
            ..Default::default()
        };
        t.l = tex_layout::layout(&t.d);
        // A pattern the deswizzler must undo: byte i of the level is (i % 251) as u8.
        let mut src = vec![0u8; t.l.size as usize];
        for (i, b) in src.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let mut lin = vec![0u8; t.l.size as usize];
        let m = mem(t.l.size as usize);
        t.mem = m as *mut u8;
        // SAFETY: the storage is of the layout's size.
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), t.mem, src.len()) };
        assert!(!sys::deswizzle(&t.d, 0, 0, src.as_ptr().cast(), lin.as_mut_ptr().cast(), 64 * 4));
        (t, lin)
    }

    fn region(x: i32, y: i32, w: i32, h: i32) -> CopyRegion {
        CopyRegion { xoffset: x, yoffset: y, zoffset: 0, width: w, height: h, depth: 1 }
    }

    /// The events of a kind, in order.
    fn kinds(ev: &[sys::Event]) -> Vec<(&'static str, u64, u64)> {
        ev.iter().map(|e| (e.what, e.a, e.b)).collect()
    }

    /// A region inside a swizzled 64x64 RGBA8 level comes back as the level's own bytes.
    #[test]
    fn a_region_of_a_swizzled_level_is_read() {
        let (t, lin) = swizzled();
        let p = plan(&t, &region(8, 16, 16, 8)).unwrap();
        assert_eq!(p.wb, 64); // 16 texels of 4 bytes
        assert_eq!(p.hb, 8);
        assert_eq!(p.x0, 32);
        assert_eq!(p.y0, 16);
        let mut dst = vec![0xAAu8; 8 * 64];
        assert!(storage(&p, &t, 0, 0, &region(8, 16, 16, 8), &mut dst, 64, 8 * 64));
        for y in 0..8 {
            for x in 0..16 {
                let want = lin[(16 + y) * 256 + 8 * 4 + x * 4];
                assert_eq!(dst[y * 64 + x * 4], want, "texel {x},{y}");
            }
        }
    }

    /// A linear texture's rows are read at the texture's pitch, and a row past the storage's end is zeros.
    #[test]
    fn a_linear_row_past_the_end_is_zeroed() {
        let m = mem(512 * 4);
        let mut t = TexObj {
            d: tex_layout::TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 4, levels: 1, stride: 512, ..Default::default() },
            l: tex_layout::TexLayout { size: 512 * 4, layer_size: 512 * 4, layers: 1, bpb: 4, ..Default::default() },
            mem: m as *mut u8,
            serial: 7,
            ..Default::default()
        };
        t.d.flags = tex_layout::FLAGS_LINEAR;
        // SAFETY: the storage is of the layout's size.
        unsafe {
            for y in 0..4 {
                std::ptr::write_bytes((t.mem as *mut u8).add(y * 512), (y + 1) as u8, 512);
            }
            sys::guest_write(t.mem as usize, unsafe { std::slice::from_raw_parts(t.mem as *const u8, t.l.size as usize) });
        }
        let p = plan(&t, &region(0, 0, 64, 4)).unwrap();
        let mut dst = vec![0xAAu8; 4 * 256];
        assert!(storage(&p, &t, 0, 0, &region(0, 0, 64, 4), &mut dst, 256, 4 * 256));
        for y in 0..4 {
            assert_eq!(dst[y * 256], (y + 1) as u8);
        }
        // a row past the storage's end: zeros, not whatever dst held
        let p2 = plan(&t, &region(0, 3, 64, 2)).unwrap();
        let mut dst2 = vec![0xAAu8; 2 * 256];
        assert!(storage(&p2, &t, 0, 0, &region(0, 3, 64, 2), &mut dst2, 256, 2 * 256));
        assert_eq!(dst2[256..].to_vec(), vec![0u8; 256]);
    }

    /// A level of no bytes is an empty allocation, as `malloc(0)` is in the C: done, and nothing copied.
    #[test]
    fn a_level_of_no_bytes_is_done() {
        let mut t = TexObj {
            d: tex_layout::TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, levels: 1, ..Default::default() },
            l: tex_layout::TexLayout { size: 0, layer_size: 0, layers: 1, bpb: 4, ..Default::default() },
            mem: mem(1) as *mut u8,
            serial: 7,
            ..Default::default()
        };
        let p = plan(&t, &region(0, 0, 1, 1)).unwrap();
        let mut dst = vec![0xAAu8; 4];
        assert!(storage(&p, &t, 0, 0, &region(0, 0, 1, 1), &mut dst, 4, 4));
    }

    /// A sparse pool is read through its page table, the pages without memory as zeros; a plain pool is not
    /// asked and reads the storage as it is.
    #[test]
    fn a_sparse_pool_is_read_through_its_page_table() {
        let (t, lin) = swizzled();
        sys::set_make(|m| {
            m.pool = 1;
            m.pool_sparse = true;
        });
        sys::set_sparse(&[t.mem as u64]);
        // SAFETY: the image lies over a pool of that handle.
        let mut t = t;
        t.pool = 1 as *mut c_void;
        let p = plan(&t, &region(0, 0, 4, 4)).unwrap();
        let mut dst = vec![0xAAu8; 64];
        assert!(storage(&p, &t, 0, 0, &region(0, 0, 4, 4), &mut dst, 16, 64));
        // the whole level was asked for, and the pages it found are the ones read
        let ev = sys::take().0;
        assert_eq!(kinds(&ev), vec![("sparse_copy", t.mem as u64, t.l.size as u64)]);
        assert_eq!(dst, vec![0u8; 64]);
        // a plain pool: the storage is read as it is
        sys::set_make(|m| m.pool_sparse = false);
        let mut dst2 = vec![0xAAu8; 64];
        assert!(storage(&p, &t, 0, 0, &region(0, 0, 4, 4), &mut dst2, 16, 64));
        // the same bytes as the level, row by row at the level's pitch
        for y in 0..4 {
            assert_eq!(&dst2[y * 16..y * 16 + 16], &lin[y * 256..y * 256 + 16], "row {y}");
        }
    }

    #[test]
    fn no_bytes_per_texel_or_no_width_reads_nothing() {
        let t = TexObj { d: tex_layout::TexDesc { target: TARGET_2D, format: 0, ..Default::default() }, ..Default::default() };
        assert!(plan(&t, &region(0, 0, 4, 4)).is_none());
        let t = TexObj { d: tex_layout::TexDesc { target: TARGET_2D, format: 0x25, ..Default::default() }, ..Default::default() };
        assert!(plan(&t, &region(0, 0, 0, 4)).is_none());
        assert!(plan(&t, &region(0, 0, 4, 4)).is_some());
    }
}