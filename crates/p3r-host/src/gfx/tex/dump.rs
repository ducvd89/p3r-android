//! The image dump of a `screenshot` (`vka_tex.c` 5020-5073, `DM_VK_IMG_DUMP=<w>x<h>[,<VkFormat number>]`):
//! level 0 of every live image of that size (and format) is copied to a host buffer outside a render pass
//! and written by [`done`] as `imgdump-<serial>-<w>x<h>-vk<format>.bin` beside the screenshot: the raw
//! blocks (compressed formats) or texels, rows top to bottom, no padding. At most 24 images and 64 MiB.

use super::cache;
use super::sys;
use crate::gfx::vk::*;
use std::ffi::CStr;
use std::sync::Mutex;

/// At most this many images, and this many bytes.
const MAX_N: usize = 24;
const MAX_BYTES: u64 = 64u64 << 20;

/// One image's part of the buffer.
#[derive(Clone, Copy)]
struct Ent {
    serial: u64,
    w: u32,
    h: u32,
    vkf: i32,
    off: u64,
    len: u64,
}

/// `g_idump`: the dump in flight.
struct Dump {
    n: usize,
    e: Vec<Ent>,
    buf: VkBuffer,
    mem: VkDeviceMemory,
    map: *mut u8,
}

impl Dump {
    const fn new() -> Dump {
        Dump { n: 0, e: Vec::new(), buf: VkBuffer::NULL, mem: VkDeviceMemory::NULL, map: std::ptr::null_mut() }
    }
}

// SAFETY: the map belongs to the memory this mutex owns, and no other thread reads it.
unsafe impl Send for Dump {}

static DUMP: Mutex<Dump> = Mutex::new(Dump::new());

fn dump() -> std::sync::MutexGuard<'static, Dump> {
    DUMP.lock().unwrap_or_else(|e| e.into_inner())
}

/// `sscanf("%ux%u,%d")`: two or three numbers. `None` = fewer than two.
pub fn parse(spec: &str) -> Option<(u32, u32, i32)> {
    let (head, fmt) = match spec.split_once(',') {
        Some((h, f)) => (h, Some(f)),
        None => (spec, None),
    };
    let (w, h) = head.split_once('x')?;
    let w = w.parse().ok()?;
    let h = h.parse().ok()?;
    let f = match fmt {
        Some(f) => f.parse().ok()?,
        None => 0,
    };
    Some((w, h, f))
}

/// `vka_tex_dump_record`: on the present's command buffer, as the screenshot's copy.
pub fn record(cb: VkCommandBuffer, spec: &str) {
    let mut d = dump();
    if d.n != 0 {
        return;
    }
    let Some((w, h, f)) = parse(spec) else { return };
    d.e.clear(); // the last dump's, or those of one that found no memory
    let mut ims: Vec<*mut super::super::vka::tex::Img> = Vec::new();
    let mut tot = 0u64;
    {
        let mut c = cache::lock();
        for i in 0..c.reg.pages.count() {
            if ims.len() == MAX_N {
                break;
            }
            let serial = c.reg.pages.at(i).t.serial;
            if serial == 0 {
                continue;
            }
            let Some(im) = c.map_get(serial).filter(|im| !im.is_null()) else { continue };
            // SAFETY: im is a live image.
            let (img, inited, iw, ih, samples, aspect, bpb, bw, bh, vk) = unsafe { ((*im).img, (*im).inited, (*im).w, (*im).h, (*im).samples, (*im).aspect, (*im).f.bpb, (*im).f.bw, (*im).f.bh, (*im).f.vk) };
            if img.0 == 0 || inited == 0 || iw != w || ih != h || samples != 1 || aspect != VK_IMAGE_ASPECT_COLOR_BIT || bpb == 0 || (f != 0 && vk != f as VkFormat) {
                continue;
            }
            if ims.contains(&im) {
                continue;
            }
            let (bpb, bw, bh) = (bpb as u32, bw as u32, bh as u32);
            let len = ((iw + bw - 1) / bw) as u64 * ((ih + bh - 1) / bh) as u64 * bpb as u64;
            if tot + len > MAX_BYTES {
                break;
            }
            ims.push(im);
            d.e.push(Ent { serial: unsafe { (*im).serial }, w: iw, h: ih, vkf: vk as i32, off: tot, len });
            tot += len;
        }
    }
    if ims.is_empty() {
        sys::log(&format!("ctl: img dump: no live image {w}x{h}{}", if f != 0 { " of that format" } else { "" }));
        return;
    }
    let (r, buf) = sys::create_buffer(tot, VK_BUFFER_USAGE_TRANSFER_DST_BIT);
    if r != VK_SUCCESS {
        sys::log(&format!("ctl: img dump: no buffer of {tot} bytes"));
        return;
    }
    let mr = sys::buffer_memory_requirements(buf);
    let mt = sys::mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    let (r, mem) = if mt == u32::MAX { (VK_ERROR_OUT_OF_DEVICE_MEMORY, VkDeviceMemory::NULL) } else { sys::allocate_memory(mr.size, mt) };
    if r != VK_SUCCESS || sys::bind_buffer_memory(buf, mem, 0) != VK_SUCCESS {
        if mem.0 != 0 {
            sys::free_memory(mem);
        }
        sys::destroy_buffer(buf);
        sys::log("ctl: img dump: no host-visible memory");
        return;
    }
    let (r, map) = sys::map_memory(mem);
    if r != VK_SUCCESS {
        sys::free_memory(mem);
        sys::destroy_buffer(buf);
        sys::log("ctl: img dump: no host-visible memory");
        return;
    }
    d.map = map as *mut u8;
    d.buf = buf;
    d.mem = mem;
    sys::full_barrier(cb);
    for (i, &im) in ims.iter().enumerate() {
        // SAFETY: im is a live image.
        let (img, iw, ih) = unsafe { ((*im).img, (*im).w, (*im).h) };
        // Tightly packed rows.
        let r = VkBufferImageCopy {
            bufferOffset: d.e[i].off,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: iw, height: ih, depth: 1 },
        };
        sys::cmd_copy_to_buffer(cb, img, buf, std::slice::from_ref(&r));
    }
    let mb = VkMemoryBarrier { srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, dstAccessMask: VK_ACCESS_HOST_READ_BIT, ..Default::default() };
    sys::cmd_barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, &mb);
    d.n = ims.len();
}

/// `vka_tex_dump_done`: after the present's submission.
pub fn done(fence: VkFence, dir: &CStr) {
    let mut d = dump();
    if d.n == 0 {
        return;
    }
    let n = d.n;
    d.n = 0;
    if sys::wait_fence(fence, 2_000_000_000) == VK_SUCCESS {
        for i in 0..n {
            // SAFETY: the path is the directory, a slash, the file's name and a zero.
            let path = format_cstr(dir, &format!("/imgdump-{}-{}x{}-vk{}.bin", d.e[i].serial, d.e[i].w, d.e[i].h, d.e[i].vkf));
            let f = unsafe { libc::fopen(path.as_ptr(), c"wb".as_ptr()) };
            if !f.is_null() {
                // SAFETY: the buffer holds the image's bytes at its offset.
                let wrote = unsafe { libc::fwrite(d.map.add(d.e[i].off as usize).cast::<std::ffi::c_void>(), 1, d.e[i].len as usize, f) };
                if wrote == d.e[i].len as usize {
                    sys::log(&format!(
                        "ctl: img dump: image serial {} {}x{} VkFormat {}, {} bytes → {}",
                        d.e[i].serial, d.e[i].w, d.e[i].h, d.e[i].vkf, d.e[i].len, path.to_str().unwrap_or_default()
                    ));
                } else {
                    sys::log(&format!("ctl: img dump: cannot write {}", path.to_str().unwrap_or_default()));
                }
                unsafe { libc::fclose(f) };
            } else {
                sys::log(&format!("ctl: img dump: cannot write {}", path.to_str().unwrap_or_default()));
            }
        }
    } else {
        sys::log("ctl: img dump: the copy did not finish in 2 s");
    }
    sys::unmap_memory(d.mem);
    sys::free_memory(d.mem);
    sys::destroy_buffer(d.buf);
    d.buf = VkBuffer::NULL;
    d.mem = VkDeviceMemory::NULL;
    d.map = std::ptr::null_mut();
}

/// The path as a NUL-terminated buffer: the directory, then `name`.
fn format_cstr(dir: &CStr, name: &str) -> std::ffi::CString {
    let mut v = dir.to_bytes().to_vec();
    v.extend_from_slice(name.as_bytes());
    v.push(0);
    std::ffi::CString::from_vec_with_nul(v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_takes_two_or_three_numbers() {
        assert_eq!(parse("64x32"), Some((64, 32, 0)));
        assert_eq!(parse("64x32,7"), Some((64, 32, 7)));
        assert_eq!(parse("0x0,-1"), Some((0, 0, -1)));
        // fewer than two numbers
        assert_eq!(parse("64"), None);
        assert_eq!(parse("64x"), None);
        assert_eq!(parse("x32"), None);
        assert_eq!(parse("64x32,"), None);
        assert_eq!(parse(""), None);
    }
}