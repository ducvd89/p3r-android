//! Buffer textures (`NVN_TEXTURE_TARGET_BUFFER`) on the Vulkan replay: a typed view of a pool's memory,
//! read through a texture handle.
//!
//! A texel buffer descriptor (UNIFORM_TEXEL_BUFFER, or STORAGE_TEXEL_BUFFER for an image slot) is a
//! `VkBufferView` over the placed guest memory, the segment's own buffer, so it reads and writes the
//! memory itself, in GPU order. Views are kept per (buffer, offset, range, format) and made again once a
//! segment's buffer is destroyed; a view that goes is destroyed when the GPU is past the last fence
//! reserved then.
//!
//! A sampled image cannot be a buffer through an image descriptor, so the buffer is copied into an image
//! of 16384-texel rows (or a 1D image) on the GPU, from the same guest memory, outside the render pass
//! and between full barriers: at its first use in a frame and again after a GPU write into its memory was
//! recorded since its last copy, so it reads what the work before it wrote.
//!
//! Not done: a buffer texture bound as a storage image (its writes would have to go back to the memory);
//! it reads and writes nothing (logged).

use super::shape::{self, Shape};
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v, Fmt};
use crate::{vlog, vred, vred_once};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

// C files that are not ported yet.
unsafe extern "C" {
    fn vka_tex_id_buffer(id: c_int, addr: *mut u64, elems: *mut u32, format: *mut c_int) -> c_int; // vka_tex.c: 0 = not a buffer texture
    fn vka_tex_id_is_buffer(id: c_int) -> c_int; // vka_tex.c: registered as a buffer texture, no lock
    fn vka_tex_gw_opaque(dst: u64, n: u64); // vka_tex.c: bytes the host does not know at recording
    fn vka_gpu_addr_run(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize) -> u64; // vka_mem.c: how much of a guest range is in one segment's buffer
    fn vka_mem_describe(addr: u64, out: *mut c_char, n: usize); // vka_mem.c: a line naming what is at an address
    static vka_seg_gen: AtomicU32; // vka_mem.c: bumped when a segment's buffer is destroyed
}

/// `vka_barrier(cb)`: the site names the step that ends there in the GPU profile's report.
macro_rules! barrier {
    ($cb:expr) => {
        vka::vka_barrier_at($cb, c"tbuf/live.rs".as_ptr(), line!() as c_int)
    };
}

/// The views and the images kept, as the C's fixed arrays.
const NVIEW: usize = 256;
const NIMG: usize = 256;

/// A texel buffer view, as the table keeps it.
struct View {
    buf: VkBuffer,
    off: u64,
    range: u64,
    fmt: VkFormat,
    v: VkBufferView,
    last: u64,
}

/// An image of a buffer texture, as the table keeps it.
#[derive(Clone)]
struct Img {
    addr: u64,
    bytes: u64,
    last: u64,
    copied_frame: u64,
    elems: u32,
    w: u32,
    format: c_int,
    is2d: bool,
    laid: bool,
    dirty: bool,
    img: VkImage,
    mem: VkDeviceMemory,
    v: VkImageView,
}

struct State {
    views: Vec<View>,
    imgs: Vec<Img>,
    /// The segment generation the views were made under.
    vgen: u32,
    noted_view: bool,
    noted_img: bool,
}

static ST: Mutex<State> = Mutex::new(State { views: Vec::new(), imgs: Vec::new(), vgen: 0, noted_view: false, noted_img: false });

/// How many images there are, read without the lock by [`vka_tbuf_wrote`], which runs for every GPU
/// write. Updated under it.
static NI: AtomicUsize = AtomicUsize::new(0);

/// The "at most N times" lines, one counter per place.
static NPLACE: AtomicUsize = AtomicUsize::new(0);
static NELEM: AtomicUsize = AtomicUsize::new(0);
static NALIGN: AtomicUsize = AtomicUsize::new(0);
static NFORMAT: AtomicUsize = AtomicUsize::new(0);
static NVIEWFAIL: AtomicUsize = AtomicUsize::new(0);
static NOFFSET: AtomicUsize = AtomicUsize::new(0);
static NIMGFAIL: AtomicUsize = AtomicUsize::new(0);

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

/// As C's `%#x` and `%#llx`, which the log digest reads: 0 has no prefix.
fn hex(x: u64) -> String {
    if x == 0 { "0".into() } else { format!("{x:#x}") }
}

/// A buffer texture as this file reads it.
struct Tb {
    id: c_int,
    addr: u64,
    elems: u32,
    format: c_int,
    bytes: u64,
    f: Fmt,
}

/// The buffer texture of ID `id`, or None when it is not one this file can read.
fn tb_of(id: c_int) -> Option<Tb> {
    let mut addr = 0u64;
    let mut elems = 0u32;
    let mut format = 0;
    // SAFETY: the three locals outlive the call and vka_tex.c writes one value through each.
    if unsafe { vka_tex_id_buffer(id, &mut addr, &mut elems, &mut format) } == 0 || elems == 0 {
        return None;
    }
    let mut f = Fmt::default();
    // SAFETY: the local outlives the call.
    if unsafe { vka::vka_fmt_of(format, &mut f) } == 0 {
        return None; // logged by vka_fmt_of
    }
    if f.bw != 1 || f.bh != 1 || f.kind >= 3 || f.bpb == 0 {
        vred_once!("buffer texture of NVN format {}: not a plain colour format, not bound", hex(u64::from(format as u32)));
        return None;
    }
    Some(Tb { id, addr, elems, format, bytes: u64::from(elems) * u64::from(f.bpb), f })
}

/// A buffer texture whose bytes are not all in placed guest memory: said at most 8 times, over both
/// callers.
fn not_placed(t: &Tb, as_: &str) {
    if NPLACE.fetch_add(1, Relaxed) >= 8 {
        return;
    }
    let mut seg = [0 as c_char; 400];
    // SAFETY: the buffer is this call's own, of 400 bytes, and vka_mem_describe writes at most that many.
    unsafe { vka_mem_describe(t.addr, seg.as_mut_ptr(), seg.len()) };
    // SAFETY: vka_mem_describe ends its text with a 0 inside the buffer.
    let seg = unsafe { std::ffi::CStr::from_ptr(seg.as_ptr()) }.to_string_lossy();
    vred!(
        "buffer texture ID {} ({} elements, format {}) at {}: its {} bytes are not in placed guest memory, it is not bound as a {} ({})",
        t.id,
        t.elems,
        hex(u64::from(t.format as u32)),
        hex(t.addr),
        t.bytes,
        as_,
        seg
    );
}

// ---------- Texel buffer views ----------

// SAFETY: the argument is a VkBufferView handle passed as a pointer, and nothing else holds it.
unsafe extern "C" fn destroy_view(a: *mut c_void) {
    // SAFETY: the device is up.
    unsafe { vka::vkDestroyBufferView(v().dev, VkBufferView(a as u64), null()) };
}

fn retire_view(view: VkBufferView) {
    if view.is_null() {
        return;
    }
    // SAFETY: the view is the callback's own argument and the fence outlives the call.
    unsafe { vka::vka_after(vka::vka_fence_last(), Some(destroy_view), view.0 as *mut c_void) };
}

/// A texel buffer view over buffer texture `id`'s guest memory; NULL when there is none (logged).
/// `writes`: the shader may store into the memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tbuf_view(id: c_int, writes: c_int) -> VkBufferView {
    let writes = writes != 0;
    let Some(t) = tb_of(id) else { return VkBufferView::NULL };
    let max = v().props.limits.maxTexelBufferElements;
    let n = t.elems.min(max);
    if n < t.elems && NELEM.fetch_add(1, Relaxed) < 4 {
        vred!("buffer texture ID {}: {} elements, the device's texel buffers hold {}: the rest reads as zero", id, t.elems, max);
    }
    let range = u64::from(n) * u64::from(t.f.bpb);
    let mut buf = VkBuffer::NULL;
    let mut off = 0u64;
    // SAFETY: the two locals outlive the call and vka_mem.c writes the buffer and the offset through them.
    if unsafe { vka_gpu_addr_run(t.addr, range, &mut buf, &mut off) } < range {
        not_placed(&t, "texel buffer");
        return VkBufferView::NULL;
    }
    let al = v().props.limits.minTexelBufferOffsetAlignment;
    if al > 1 && off % al != 0 {
        if NALIGN.fetch_add(1, Relaxed) < 8 {
            vred!(
                "buffer texture ID {} at {}: offset {} in its segment is not a multiple of the device's texel buffer alignment {}: not bound",
                id,
                hex(t.addr),
                hex(off),
                al
            );
        }
        return VkBufferView::NULL;
    }
    // An sRGB format's raw twin: a texel buffer has no sRGB decode.
    let fmt = t.f.vk;
    let mut fp = VkFormatProperties::default();
    // SAFETY: the local outlives the call and the driver writes the whole struct through it.
    unsafe { vka::vkGetPhysicalDeviceFormatProperties(v().pd, fmt, &mut fp) };
    let need = if writes { VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT } else { VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT };
    if fp.bufferFeatures & need == 0 {
        if NFORMAT.fetch_add(1, Relaxed) < 8 {
            vred!("buffer texture ID {}: VkFormat {} is not a {} texel buffer format on this device: not bound", id, fmt, if writes { "storage" } else { "uniform" });
        }
        return VkBufferView::NULL;
    }
    if writes {
        // The shader may store into the memory, so images over it are uploaded again. Before the lock: it
        // can come back into this file through vka_tbuf_wrote.
        // SAFETY: a plain call into vka_tex.c; this file's lock is not held.
        unsafe { vka_tex_gw_opaque(t.addr, range) };
    }
    let now = crate::gfx::replay::submission::shared().frame();
    let mut st = lock();
    // Acquire: a new generation is seen together with the buffers destroyed before it
    let sg = vka_seg_gen.load(Acquire);
    if sg != st.vgen {
        for i in 0..st.views.len() {
            retire_view(st.views[i].v);
        }
        st.views.clear();
        st.vgen = sg;
    }
    if let Some(i) = st.views.iter().position(|w| w.buf == buf && w.off == off && w.range == range && w.fmt == fmt) {
        st.views[i].last = now;
        return st.views[i].v;
    }
    let ci = VkBufferViewCreateInfo { sType: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, buffer: buf, format: fmt, offset: off, range, ..Default::default() };
    let mut view = VkBufferView::NULL;
    // SAFETY: the structs outlive the call and the driver writes one handle through pView.
    let r = unsafe { vka::vkCreateBufferView(v().dev, &ci, null(), &mut view) };
    if r != VK_SUCCESS {
        drop(st);
        if NVIEWFAIL.fetch_add(1, Relaxed) < 8 {
            vred!("buffer texture ID {}: vkCreateBufferView (VkFormat {}, {} bytes) failed ({r}): not bound", id, fmt, range);
        }
        return VkBufferView::NULL;
    }
    let w = View { buf, off, range, fmt, v: view, last: now };
    if st.views.len() < NVIEW {
        st.views.push(w);
    } else {
        let slot = shape::lru(st.views.iter().map(|w| w.last));
        retire_view(st.views[slot].v);
        st.views[slot] = w;
    }
    if !st.noted_view {
        st.noted_view = true;
        vlog!("buffer textures: bound as texel buffers over guest memory (first: texture ID {}, {} elements, VkFormat {})", id, t.elems, fmt);
    }
    view
}

// ---------- Images of buffer textures ----------

// SAFETY: the argument is a Box<Img> made by retire_img, or by img_make for one that failed half way.
unsafe extern "C" fn destroy_img(a: *mut c_void) {
    // SAFETY: retire_img made it with Box::new and nothing else holds it.
    let x = unsafe { Box::from_raw(a.cast::<Img>()) };
    let d = v().dev;
    if !x.v.is_null() {
        vka::vkDestroyImageView(d, x.v, null());
    }
    if !x.img.is_null() {
        vka::vkDestroyImage(d, x.img, null());
    }
    if !x.mem.is_null() {
        vka::vkFreeMemory(d, x.mem, null());
    }
}

fn retire_img(x: &Img) {
    // SAFETY: the box is made here and the fence outlives the call.
    unsafe { vka::vka_after(vka::vka_fence_last(), Some(destroy_img), Box::into_raw(Box::new(x.clone())).cast()) };
}

/// GPU work that writes guest memory `[addr, addr + n)` was recorded: images of buffer textures over it
/// are copied again at their next use. Runs for every GPU write, so it takes no lock when there are no
/// images.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tbuf_wrote(addr: u64, n: u64) {
    if NI.load(Relaxed) == 0 {
        return;
    }
    let mut st = lock();
    for x in st.imgs.iter_mut() {
        if addr < x.addr.wrapping_add(x.bytes) && x.addr < addr.wrapping_add(n) {
            x.dirty = true;
        }
    }
}

/// The image of (`addr`, `elems`, `format`) read as `is2d`, if it is kept.
fn img_find(st: &State, t: &Tb, is2d: bool) -> Option<usize> {
    st.imgs.iter().position(|x| x.addr == t.addr && x.elems == t.elems && x.format == t.format && x.is2d == is2d)
}

/// The image of `t` read as `shape`, made and kept; its slot, or None when the device cannot take it.
fn img_make(st: &mut State, t: &Tb, shape: Shape) -> Option<usize> {
    let is2d = shape.rows();
    // SAFETY: the device is up and the properties are written once, before any thread runs.
    let (max2d, max1d) = unsafe { (v().props.limits.maxImageDimension2D, v().props.limits.maxImageDimension1D) };
    let Some(sz) = shape::size(t.elems, shape, max2d, max1d) else {
        vred_once!("buffer texture of {} elements read as 2D rows of {}: larger than the device's 2D images, not bound", t.elems, shape::ROW);
        return None;
    };
    if sz.cut {
        vred_once!("buffer texture of {} elements read as a 1D image: only its first {} (the device's 1D images)", t.elems, sz.w);
    }
    let mut x = Img {
        addr: t.addr,
        bytes: t.bytes,
        last: 0,
        copied_frame: 0,
        elems: t.elems,
        w: sz.w,
        format: t.format,
        is2d,
        laid: false,
        dirty: true,
        img: VkImage::NULL,
        mem: VkDeviceMemory::NULL,
        v: VkImageView::NULL,
    };
    // A format whose views may take another format is made mutable, with both of them listed.
    let fls = [t.f.vk, t.f.view];
    let fli = VkImageFormatListCreateInfo { sType: VK_STRUCTURE_TYPE_IMAGE_FORMAT_LIST_CREATE_INFO, viewFormatCount: 2, pViewFormats: fls.as_ptr(), ..Default::default() };
    let mut ci = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        flags: if t.f.vk != t.f.view { VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT } else { 0 },
        imageType: if is2d { VK_IMAGE_TYPE_2D } else { VK_IMAGE_TYPE_1D },
        format: t.f.vk,
        extent: VkExtent3D { width: sz.w, height: sz.h, depth: 1 },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        ..Default::default()
    };
    if t.f.vk != t.f.view {
        ci.pNext = addr_of!(fli).cast();
    }
    // SAFETY: the structs and the array behind pNext outlive the call.
    let mut r = unsafe { vka::vkCreateImage(v().dev, &ci, null(), &mut x.img) };
    if r == VK_SUCCESS {
        let mut mr = VkMemoryRequirements::default();
        // SAFETY: the local outlives the call.
        unsafe { vka::vkGetImageMemoryRequirements(v().dev, x.img, &mut mr) };
        let mut ty = unsafe { vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0) };
        if ty == u32::MAX {
            ty = unsafe { vka::vka_mem_type(mr.memoryTypeBits, 0, 0) };
        }
        let ai = VkMemoryAllocateInfo { sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, allocationSize: mr.size, memoryTypeIndex: ty, ..Default::default() };
        // SAFETY: the structs outlive the call and the driver writes one handle through pMemory.
        r = if ty == u32::MAX {
            VK_ERROR_OUT_OF_DEVICE_MEMORY
        } else {
            unsafe { vka::vkAllocateMemory(v().dev, &ai, null(), &mut x.mem) }
        };
        if r == VK_SUCCESS {
            // SAFETY: the image and the memory are this call's own.
            r = unsafe { vka::vkBindImageMemory(v().dev, x.img, x.mem, 0) };
        }
    }
    if r == VK_SUCCESS {
        let vi = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            image: x.img,
            viewType: if is2d { VK_IMAGE_VIEW_TYPE_2D } else { VK_IMAGE_VIEW_TYPE_1D },
            format: t.f.view,
            subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
            ..Default::default()
        };
        // SAFETY: the struct outlives the call and the driver writes one handle through pView.
        r = unsafe { vka::vkCreateImageView(v().dev, &vi, null(), &mut x.v) };
    }
    if r != VK_SUCCESS {
        if NIMGFAIL.fetch_add(1, Relaxed) < 8 {
            vred!(
                "buffer texture ID {} ({} elements, VkFormat {}): its {} image {}x{} could not be made ({r}): not bound",
                t.id,
                t.elems,
                t.f.vk,
                if is2d { "2D" } else { "1D" },
                sz.w,
                sz.h
            );
        }
        // SAFETY: the box is made here and nothing else holds it; only what exists is destroyed.
        unsafe { destroy_img(Box::into_raw(Box::new(x)).cast()) };
        return None;
    }
    if st.imgs.len() < NIMG {
        st.imgs.push(x);
        NI.store(st.imgs.len(), Relaxed);
        return Some(st.imgs.len() - 1);
    }
    let slot = shape::lru(st.imgs.iter().map(|i| i.last));
    retire_img(&st.imgs[slot]);
    st.imgs[slot] = x;
    Some(slot)
}

/// Buffer texture `id` read as an image of shape `dim` needs its copy refreshed: 1 = yes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tbuf_pending(id: c_int, dim: u8) -> c_int {
    // SAFETY: vka_tex.c reads its own table without a lock.
    if unsafe { vka_tex_id_is_buffer(id) } == 0 {
        return 0;
    }
    let shape = Shape::of(dim);
    if shape == Shape::None {
        return 0;
    }
    let Some(t) = tb_of(id) else { return 0 };
    let st = lock();
    let Some(i) = img_find(&st, &t, shape.rows()) else { return 1 };
    c_int::from(st.imgs[i].copied_frame != crate::gfx::replay::submission::shared().frame() || st.imgs[i].dirty)
}

/// Copies buffer texture `id`'s guest memory into its image of shape `dim`, outside a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tbuf_refresh(id: c_int, dim: u8, cb: VkCommandBuffer) {
    if cb.is_null() {
        return;
    }
    let Some(t) = tb_of(id) else { return };
    let shape = Shape::of(dim);
    if shape == Shape::None {
        vred_once!("buffer texture ID {} read as an image of shape {} (not 1D or 2D): not bound", id, hex(u64::from(dim)));
        return;
    }
    let is2d = shape.rows();
    let mut st = lock();
    let slot = img_find(&st, &t, is2d).or_else(|| img_make(&mut st, &t, shape));
    let fr = crate::gfx::replay::submission::shared().frame();
    let Some(slot) = slot else { return };
    if st.imgs[slot].copied_frame == fr && !st.imgs[slot].dirty {
        return;
    }
    let n = if is2d { t.elems } else { st.imgs[slot].w };
    let bytes = u64::from(n) * u64::from(t.f.bpb);
    let mut buf = VkBuffer::NULL;
    let mut off = 0u64;
    // SAFETY: the two locals outlive the call and vka_mem.c writes the buffer and the offset through them.
    if unsafe { vka_gpu_addr_run(t.addr, bytes, &mut buf, &mut off) } < bytes {
        drop(st);
        not_placed(&t, "sampled image");
        return;
    }
    if off % u64::from(t.f.bpb) != 0 {
        drop(st);
        if NOFFSET.fetch_add(1, Relaxed) < 8 {
            vred!(
                "buffer texture ID {} at {}: offset {} in its segment is not a multiple of its texel size ({}): not copied into its image",
                id,
                hex(t.addr),
                hex(off),
                t.f.bpb
            );
        }
        return;
    }
    // The work recorded before (stores into the memory) before the copy reads it.
    barrier!(cb);
    if !st.imgs[slot].laid {
        let b = VkImageMemoryBarrier {
            sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
            dstAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT,
            oldLayout: VK_IMAGE_LAYOUT_UNDEFINED,
            newLayout: VK_IMAGE_LAYOUT_GENERAL,
            srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            image: st.imgs[slot].img,
            subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
            ..Default::default()
        };
        // SAFETY: the struct outlives the call and the arrays are empty, as the C passes.
        unsafe { vka::vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, null_mut(), 0, null_mut(), 1, &b) };
        st.imgs[slot].laid = true;
    }
    let rg: Vec<VkBufferImageCopy> = shape::regions(off, t.elems, shape, st.imgs[slot].w, u64::from(t.f.bpb) as u32)
        .iter()
        .map(|r| VkBufferImageCopy {
            bufferOffset: r.off,
            bufferRowLength: r.row,
            bufferImageHeight: r.height,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: r.y, z: 0 },
            imageExtent: VkExtent3D { width: r.w, height: r.h, depth: 1 },
        })
        .collect();
    // SAFETY: the array outlives the call and its count is its length.
    unsafe { vka::vkCmdCopyBufferToImage(cb, buf, st.imgs[slot].img, VK_IMAGE_LAYOUT_GENERAL, rg.len() as u32, rg.as_ptr()) };
    // The copy before the reads.
    barrier!(cb);
    st.imgs[slot].copied_frame = fr;
    st.imgs[slot].dirty = false;
    st.imgs[slot].last = fr;
    if !st.noted_img {
        st.noted_img = true;
        vlog!(
            "buffer textures: read as {} images, copied from guest memory on the GPU at their first use in a frame and after GPU writes (first: texture ID {}, {} elements, VkFormat {})",
            if is2d { "2D (16384-texel rows)" } else { "1D" },
            id,
            t.elems,
            t.f.vk
        );
    }
}

/// The copied image's view of buffer texture `id` read as an image of shape `dim`; NULL when there is copy
/// yet. `actual`: on success, the view format the image takes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tbuf_image_view(id: c_int, dim: u8, actual: *mut VkFormat) -> VkImageView {
    let shape = Shape::of(dim);
    if shape == Shape::None {
        return VkImageView::NULL;
    }
    let Some(t) = tb_of(id) else { return VkImageView::NULL };
    let mut st = lock();
    let Some(i) = img_find(&st, &t, shape.rows()) else { return VkImageView::NULL };
    if st.imgs[i].copied_frame == 0 {
        return VkImageView::NULL;
    }
    st.imgs[i].last = crate::gfx::replay::submission::shared().frame();
    let view = st.imgs[i].v;
    if !actual.is_null() {
        // SAFETY: the caller's out parameter.
        unsafe { *actual = t.f.view };
    }
    view
}