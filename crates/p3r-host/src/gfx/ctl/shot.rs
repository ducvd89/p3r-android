//! The screenshot (`vka_ctl.c`, "Screenshot").
//!
//! A "screenshot" line asks for the next presented game frame. The present thread copies the window
//! texture's crop into a host-visible buffer of its own command buffer before it ends it
//! ([`vka_ctl_shot_record`]), and after the present's submission waits for that copy and hands the texels
//! to a thread named `vk-shot`, which writes the PNG beside the control file
//! ([`vka_ctl_shot_done`]). The pixels and the file's layout are [`png`]; what is here is the buffer, the
//! copies and the thread.

use super::png::{self, Texel};
use crate::gfx::replay::submission;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v, Img};
use crate::vlog;
use std::ffi::{CString, c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicI32, Ordering::*};

unsafe extern "C" {
    // vka_ctl.c: the switches' reader, still C.
    fn vka_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int;
    // vka_tex.c
    fn vka_tex_dump_record(cb: VkCommandBuffer, path: *const c_char);
    fn vka_tex_dump_done(fence: VkFence, dir: *const c_char);
    // vka_shader.c: shader libraries written to shaders/live/ while the game runs.
    fn vka_shader_live_poll();
    // vka_present.c: the swapchain's red-blue order.
    fn vka_swap_rb() -> c_int;
    // zlib: unsigned long lengths, which are 64 bits here, and an unsigned int length for crc32.
    fn compress2(dest: *mut u8, dest_len: *mut u64, source: *const u8, source_len: u64, level: c_int) -> c_int;
    fn compressBound(source_len: u64) -> u64;
    fn crc32(crc: u64, buf: *const u8, len: u32) -> u64;
}

/// The path a "shot <path>" asked for.
const PATH_MAX: usize = 1023;
/// The job's path, as the C's `char path[1100]`.
const JOB_PATH_MAX: usize = 1099;

struct State {
    /// Empty: the file goes beside the control file.
    path: Vec<u8>,
    buf: VkBuffer,
    mem: VkDeviceMemory,
    /// The mapping's address, 0 when there is none.
    map: usize,
    /// The bytes the buffer holds; a smaller crop reuses it.
    size: u64,
    /// A copy is in flight, of these.
    on: bool,
    w: usize,
    h: usize,
    tex: Texel,
    flip: bool,
    frame: u64,
}

static ST: Mutex<State> = Mutex::new(State {
    path: Vec::new(),
    buf: VkBuffer::NULL,
    mem: VkDeviceMemory::NULL,
    map: 0,
    size: 0,
    on: false,
    w: 0,
    h: 0,
    tex: Texel::Rgba8,
    flip: false,
    frame: 0,
});

/// A screenshot was asked for; the present thread takes it at the next frame.
static WANT: AtomicI32 = AtomicI32::new(0);

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The device.
fn dev() -> VkDevice {
    // SAFETY: the device is up before the present thread records.
    unsafe { v().dev }
}

/// An environment string, copied at once; empty when it is not set.
fn env(key: &CStr) -> Vec<u8> {
    // SAFETY: getenv returns the environment's own string, which stays until the next setenv; we copy it.
    let p = unsafe { libc::getenv(key.as_ptr()) };
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: as above, and it is NUL-terminated.
    unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
}

/// The control file's directory, once: `DM_CTL`'s, else `HOME`'s, else a fixed folder, without its last
/// '/'.
fn ctl_dir() -> &'static CString {
    static DIR: OnceLock<CString> = OnceLock::new();
    DIR.get_or_init(|| {
        let c = env(c"DM_CTL");
        let mut d = if c.is_empty() { env(c"HOME") } else { c };
        if d.is_empty() {
            d = b"/data/local/tmp/x".to_vec();
        }
        d.truncate(PATH_MAX);
        if let Some(i) = d.iter().rposition(|&b| b == b'/') {
            d.truncate(i);
        }
        // an environment string holds no NUL, so this cannot fail
        CString::new(d).unwrap_or_default()
    })
}

/// A host-visible buffer of at least `n` bytes, kept for the next screenshot. On a failure half-way
/// everything made so far is destroyed and the state is empty again.
fn shot_buf(st: &mut State, n: u64) -> bool {
    if st.size >= n {
        return true;
    }
    if st.buf != VkBuffer::NULL {
        // SAFETY: the buffer and its memory are ours and nothing else uses them.
        unsafe { vka::vkDestroyBuffer(dev(), st.buf, null()) };
        // SAFETY: as above.
        unsafe { vka::vkFreeMemory(dev(), st.mem, null()) };
        st.buf = VkBuffer::NULL;
        st.mem = VkDeviceMemory::NULL;
        st.size = 0;
    }
    let bi = VkBufferCreateInfo { size: n, usage: VK_BUFFER_USAGE_TRANSFER_DST_BIT, ..Default::default() };
    // SAFETY: the struct outlives the call and the driver writes st.buf on success.
    if unsafe { vka::vkCreateBuffer(dev(), &bi, null(), &mut st.buf) } != VK_SUCCESS {
        st.buf = VkBuffer::NULL;
        return false;
    }
    let mut mr = VkMemoryRequirements::default();
    // SAFETY: mr outlives the call.
    unsafe { vka::vkGetBufferMemoryRequirements(dev(), st.buf, &mut mr) };
    let host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    // SAFETY: the bits and the mask are the driver's own.
    let mut t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, host | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0) };
    if t == u32::MAX {
        // SAFETY: as above.
        t = unsafe { vka::vka_mem_type(mr.memoryTypeBits, host, 0) };
    }
    let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: t, ..Default::default() };
    let mut map: *mut c_void = null_mut();
    // SAFETY: the structs outlive the calls and the driver writes st.mem and map on success.
    if t == u32::MAX
        || unsafe { vka::vkAllocateMemory(dev(), &ai, null(), &mut st.mem) } != VK_SUCCESS
        || unsafe { vka::vkBindBufferMemory(dev(), st.buf, st.mem, 0) } != VK_SUCCESS
        || unsafe { vka::vkMapMemory(dev(), st.mem, 0, VK_WHOLE_SIZE, 0, &mut map) } != VK_SUCCESS
    {
        if st.mem != VkDeviceMemory::NULL {
            // SAFETY: it was allocated above.
            unsafe { vka::vkFreeMemory(dev(), st.mem, null()) };
        }
        // SAFETY: the buffer was created above.
        unsafe { vka::vkDestroyBuffer(dev(), st.buf, null()) };
        st.buf = VkBuffer::NULL;
        st.mem = VkDeviceMemory::NULL;
        st.map = 0;
        return false;
    }
    st.map = map as usize;
    st.size = n;
    true
}

/// The window texture's format as the writer takes it; None for one it does not take.
fn texel(f: VkFormat) -> Option<Texel> {
    match f {
        VK_FORMAT_R8G8B8A8_UNORM | VK_FORMAT_R8G8B8A8_SRGB => Some(Texel::Rgba8),
        VK_FORMAT_B8G8R8A8_UNORM | VK_FORMAT_B8G8R8A8_SRGB => Some(Texel::Bgra8),
        VK_FORMAT_A2B10G10R10_UNORM_PACK32 => Some(Texel::Rgb10a2),
        VK_FORMAT_R16G16B16A16_SFLOAT => Some(Texel::Rgba16f),
        _ => None,
    }
}

/// The present thread, before `vkEndCommandBuffer`: copies the crop into the buffer.
///
/// # Safety
/// `im` is the window texture, held by its owner for the frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_ctl_shot_record(
    cb: VkCommandBuffer,
    im: *mut Img,
    fmt: VkFormat,
    cx: c_int,
    cy: c_int,
    cw: c_int,
    ch: c_int,
) {
    // SAFETY: it takes no arguments and may run on any thread.
    unsafe { vka_shader_live_poll() };
    {
        let mut st = lock();
        st.on = false;
        if WANT.load(Relaxed) == 0 || im.is_null() || unsafe { (*im).inited } == 0 {
            return;
        }
    }
    WANT.store(0, Relaxed);
    {
        let mut sp = [0u8; 64];
        // SAFETY: sp is 64 bytes and vka_env_str writes at most n of them with a NUL.
        if unsafe { vka_env_str(c"DM_VK_IMG_DUMP".as_ptr(), sp.as_mut_ptr().cast(), sp.len()) } != 0 {
            // SAFETY: sp is a C string of at most 63 bytes.
            unsafe { vka_tex_dump_record(cb, sp.as_ptr().cast()) };
        }
    }
    // SAFETY: im is held, so its fields are the owner's.
    let (img, iw, ih, samples, aspect) = unsafe { ((*im).img, (*im).w, (*im).h, (*im).samples, (*im).aspect) };
    let fmt = if fmt == 0 { unsafe { (*im).f.vk } } else { fmt };
    let Some(tex) = texel(fmt).filter(|_| samples == 1 && aspect == VK_IMAGE_ASPECT_COLOR_BIT) else {
        // SAFETY: im is held.
        vlog!("ctl: screenshot: the window texture's format {} is not one the writer takes (RGBA8, BGRA8, RGB10A2, RGBA16F)", unsafe { (*im).f.vk });
        return;
    };
    let (mut cx, mut cy, mut cw, mut ch) = (cx, cy, cw, ch);
    if cx < 0 || cy < 0 || cw <= 0 || ch <= 0 || (cx.wrapping_add(cw) as u32) > iw || (cy.wrapping_add(ch) as u32) > ih {
        cx = 0;
        cy = 0;
        cw = iw as c_int;
        ch = ih as c_int;
    }
    let n = (cw as u64) * (ch as u64) * (tex.bytes() as u64);
    let buf = {
        let mut st = lock();
        if !shot_buf(&mut st, n) {
            vlog!("ctl: screenshot: no host-visible buffer of {} x {}", cw, ch);
            return;
        }
        st.buf
    };
    // SAFETY: cb is being recorded by this thread.
    unsafe { vka::vka_barrier_at(cb, c"shot.rs".as_ptr(), line!() as c_int) };
    let r = VkBufferImageCopy {
        imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
        imageOffset: VkOffset3D { x: cx, y: cy, z: 0 },
        imageExtent: VkExtent3D { width: cw as u32, height: ch as u32, depth: 1 },
        ..Default::default()
    };
    // SAFETY: cb is being recorded and r outlives the call.
    unsafe { vka::vkCmdCopyImageToBuffer(cb, img, VK_IMAGE_LAYOUT_GENERAL, buf, 1, &r) };
    let mb = VkMemoryBarrier { srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, dstAccessMask: VK_ACCESS_HOST_READ_BIT, ..Default::default() };
    // SAFETY: cb is being recorded and mb outlives the call.
    unsafe { vka::vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, null(), 0, null()) };
    let mut st = lock();
    st.on = true;
    st.w = cw as usize;
    st.h = ch as usize;
    st.tex = tex;
    st.flip = crate::gfx::replay::capi::vka_present_origin_ll() != 0;
    st.frame = submission::shared().frame();
}

/// zlib's crc32 over a slice.
fn zlib_crc(c: u32, d: &[u8]) -> u32 {
    // SAFETY: the slice outlives the call and zlib only reads it.
    (unsafe { crc32(c as u64, d.as_ptr(), d.len() as u32) }) as u32
}

/// The `vk-shot` thread: compresses the rows and writes the file.
fn shot_main(rgb: Vec<u8>, w: usize, h: usize, path: CString, frame: u64) {
    let flt = png::rows(&rgb, w, h);
    let raw = flt.len();
    // SAFETY: a plain calculation.
    let mut zn = unsafe { compressBound(raw as u64) };
    let mut z = vec![0u8; zn as usize];
    let mut f: *mut libc::FILE = null_mut();
    // SAFETY: z holds compressBound bytes and flt holds raw; zlib reads them and writes at most zn.
    if unsafe { compress2(z.as_mut_ptr(), &mut zn, flt.as_ptr(), raw as u64, 3) } == 0 {
        // SAFETY: path is a C string.
        f = unsafe { libc::fopen(path.as_ptr(), c"wb".as_ptr()) };
    }
    if f.is_null() {
        vlog!("ctl: screenshot: cannot write {}", path.to_string_lossy());
        return;
    }
    let mut out = png::SIGNATURE.to_vec();
    png::chunk(&mut out, b"IHDR", &png::ihdr(w as u32, h as u32), zlib_crc);
    png::chunk(&mut out, b"IDAT", &z[..zn as usize], zlib_crc);
    png::chunk(&mut out, b"IEND", &[], zlib_crc);
    // SAFETY: f is open and out outlives the call.
    unsafe { libc::fwrite(out.as_ptr().cast(), 1, out.len(), f) };
    // SAFETY: f is ours.
    unsafe { libc::fclose(f) };
    // SAFETY: path is a C string.
    unsafe { libc::chmod(path.as_ptr(), 0o644) };
    vlog!("ctl: screenshot of frame {}, {}x{} → {}", frame, w, h, path.to_string_lossy());
}

/// The present thread, after the present's submission: waits for the copy and starts the writer.
///
/// # Safety
/// `fence` signals the submission that holds the copy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_ctl_shot_done(fence: VkFence) {
    // SAFETY: dir is a C string and lives until the call returns.
    unsafe { vka_tex_dump_done(fence, ctl_dir().as_ptr()) };
    let (w, h, tex, flip, frame, map) = {
        let mut st = lock();
        if !st.on {
            return;
        }
        st.on = false;
        (st.w, st.h, st.tex, st.flip, st.frame, st.map)
    };
    // SAFETY: the fence is the present's and the driver only reads it.
    if unsafe { vka::vkWaitForFences(dev(), 1, &fence, VK_TRUE, 2_000_000_000) } != VK_SUCCESS {
        vlog!("ctl: screenshot: the present's copy did not finish in 2 s");
        return;
    }
    // SAFETY: the present thread reads its own swapchain's order.
    let swap_rb = unsafe { vka_swap_rb() } != 0;
    // SAFETY: the buffer holds w * h * tex.bytes() bytes and the copy is finished.
    let texels = unsafe { std::slice::from_raw_parts(map as *const u8, w * h * tex.bytes()) };
    let rgb = png::to_rgb(texels, w, h, tex, swap_rb, flip);
    let st = lock();
    let mut path: Vec<u8> = if st.path.is_empty() {
        let mut p = ctl_dir().to_bytes().to_vec();
        p.extend_from_slice(b"/ctl-shot-");
        p.extend_from_slice(frame.to_string().as_bytes());
        p.extend_from_slice(b".png");
        p
    } else {
        st.path.clone()
    };
    path.truncate(JOB_PATH_MAX);
    drop(st);
    let path = CString::new(path).unwrap_or_default();
    // The C frees the job and the pixels when the thread cannot be made and says nothing; so does this:
    // the closure, with the pixels and the path, is dropped and the frame goes without a screenshot.
    let _ = std::thread::Builder::new().name("vk-shot".to_string()).spawn(move || shot_main(rgb, w, h, path, frame));
}

/// The control thread: asks for the next presented frame, at `path` or beside the control file.
///
/// # Safety
/// `path` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_gfx_shot_at(k: libc::c_long, path: *const c_char) {
    let _ = k;
    // SAFETY: path is a C string or null.
    let p = if path.is_null() { &[][..] } else { unsafe { CStr::from_ptr(path) }.to_bytes() };
    let mut st = lock();
    st.path.clear();
    st.path.extend_from_slice(&p[..p.len().min(PATH_MAX)]);
    drop(st);
    WANT.store(1, Relaxed);
}