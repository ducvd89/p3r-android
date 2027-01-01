//! The buffer ↔ texture copies (`vka_exec.c`'s `copy_bt`, `copy_aspect`).
//!
//! Rows are `SetCopyRowStride` bytes apart (tightly packed without it) and layers or slices
//! `SetCopyImageStride` apart. Vulkan wants a block-aligned buffer offset and layers a whole number of
//! rows apart, so a copy whose offset or image stride is not is bounced through scratch: row by row in,
//! then one `vkCmdCopyBufferToImage` (or out), then row by row back with the game's own strides.
//!
//! A 3D source is taken from the game's memory AT THE REPLAY into scratch, up to 4 MiB: a game that
//! writes its next upload into the same staging buffer before the GPU ran the copy would otherwise fill
//! the texture with that upload's data. When the scratch or the read fails the GPU reads the game's
//! buffer as before.
//!
//! [`strides`], [`align`] and [`Plan::bounces`] are the whole of the arithmetic; the rest records it.

use super::buffers::Span;
use super::snap::{self, SnapIo};
use crate::gfx::nvn::obj::Tex;
use crate::gfx::nvn::rec::CopyRegion;
use crate::gfx::tex_layout::TARGET_3D;
use crate::gfx::vka::{Fmt, Img};
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicI32, Ordering::*};

/// `vka_img_lv`: the game's level as the image's own. `false` is a level the image leaves out.
pub fn img_lv(im: &Img, lv: &mut u32) -> bool {
    if *lv < im.base {
        return false;
    }
    *lv -= im.base;
    if *lv >= im.levels.wrapping_sub(im.lvk) {
        return false;
    }
    *lv = lv.wrapping_add(im.lvk);
    true
}

/// `copy_aspect`: the aspect a buffer copy of this image uses. 0 = not on Vulkan yet.
pub fn copy_aspect(im: &Img, what: &str) -> VkImageAspectFlags {
    if im.f.kind <= 2 {
        return VK_IMAGE_ASPECT_COLOR_BIT;
    }
    match im.f.vk {
        VK_FORMAT_D16_UNORM | VK_FORMAT_D32_SFLOAT => VK_IMAGE_ASPECT_DEPTH_BIT,
        VK_FORMAT_S8_UINT => VK_IMAGE_ASPECT_STENCIL_BIT,
        _ => {
            crate::vred_once!(
                "{} of a packed depth-stencil texture (format {:#x}) is not on Vulkan yet: NVN's buffer layout interleaves what Vulkan copies by aspect",
                what,
                im.d.format
            );
            0
        }
    }
}

/// What a buffer ↔ texture copy asks of the host.
pub trait B2T {
    /// `vka_tex_get`: the destination texture's image.
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// `vka_tex_get_src`: as [`B2T::tex_get`] for a copy source.
    fn tex_get_src(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// `vka_tex_own`: memory of its own before the copy writes it.
    fn tex_own(&mut self, im: *mut Img, cb: VkCommandBuffer);
    /// `vka_gpu_addr`: the guest range as a buffer and an offset; `None` is "not in placed guest RAM".
    fn gpu_addr(&mut self, addr: u64, len: u64) -> Option<(VkBuffer, VkDeviceSize)>;
    /// `vka_scratch`: `None` is the failure.
    fn scratch(&mut self, n: VkDeviceSize, align: VkDeviceSize) -> Option<Span>;
    /// `vka_cpu_read_gpu`.
    fn cpu_read_gpu(&mut self, src: u64, n: u64, out: *mut u8) -> bool;
    /// `vka_barrier`.
    fn barrier(&mut self, cb: VkCommandBuffer);
    /// `vka_img_written`.
    fn img_written(&mut self, im: *mut Img);
    /// `vka_tex_slots_now`: a 3D texture a buffer copy filled gets its pool slots now.
    fn tex_slots_now(&mut self, im: *mut Img);
    /// `vka_tex_gw_opaque`: bytes the host does not know at recording.
    fn tex_gw_opaque(&mut self, dst: u64, n: u64);
    /// `vka_tex_b2t_mirror`: the copy's source packed into the level's block-linear storage.
    /// `false` = the copy stands alone and the rest of the layers are left.
    fn tex_b2t_mirror(
        &mut self,
        cb: VkCommandBuffer,
        im: *const Img,
        t: *const Tex,
        level: u32,
        layer: u32,
        r: &CopyRegion,
        sbuf: VkBuffer,
        soff: VkDeviceSize,
        row: usize,
        span: usize,
    ) -> bool;
    /// The smaller levels of our own, from the bytes that just filled level 0 (`tex/own_mips.rs`).
    fn own_mips(&mut self, _cb: VkCommandBuffer, _im: *mut Img, _src: u64, _p: &Plan) {}
    /// `g_stat_ops++`.
    fn count_op(&mut self);
    /// `vkCmdCopyBuffer`.
    fn cmd_copy_buffer(&mut self, cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize);
    /// `vkCmdCopyBufferToImage`, the layout always GENERAL.
    fn cmd_copy_buffer_to_image(&mut self, cb: VkCommandBuffer, buf: VkBuffer, img: VkImage, regions: &[VkBufferImageCopy]);
    /// `vkCmdCopyImageToBuffer`, the layout always GENERAL.
    fn cmd_copy_image_to_buffer(&mut self, cb: VkCommandBuffer, img: VkImage, buf: VkBuffer, regions: &[VkBufferImageCopy]);
    /// The DM_VK_B2T_SNAP diagnostic's host side.
    fn snap_io(&mut self) -> &mut dyn SnapIo;
}

/// The strides and the span a buffer ↔ texture copy needs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// Bytes between two rows of the buffer.
    pub row: usize,
    /// Rows in the copy's height.
    pub rows: usize,
    /// Bytes between two layers or slices.
    pub img: usize,
    /// The whole range the copy reads or writes.
    pub span: u64,
    /// The bounced row's width: the copy's width in whole blocks.
    pub wb: usize,
}

/// The bytes between two rows: `SetCopyRowStride`, or the copy's width in whole blocks.
fn row_bytes(f: &Fmt, r: &CopyRegion, copy_stride: i64) -> usize {
    if copy_stride != 0 {
        copy_stride as usize
    } else {
        ((r.width + f.bw as i32 - 1) / f.bw as i32) as usize * f.bpb as usize
    }
}

/// `copy_bt`'s strides and span. `None` is the C's `row % f->bpb` refusal.
pub fn strides(f: &Fmt, r: &CopyRegion, copy_stride: i64, copy_img_stride: i64, nz: i32) -> Option<Plan> {
    let row = row_bytes(f, r, copy_stride);
    let rows = ((r.height + f.bh as i32 - 1) / f.bh as i32) as usize;
    let img = if copy_img_stride != 0 { copy_img_stride as usize } else { row * rows };
    if row % f.bpb as usize != 0 {
        return None;
    }
    let wb = ((r.width + f.bw as i32 - 1) / f.bw as i32) as usize * f.bpb as usize;
    let span = img
        .wrapping_mul(nz.wrapping_sub(1) as usize)
        .wrapping_add(row.wrapping_mul(rows.wrapping_sub(1)))
        .wrapping_add(wb) as u64;
    Some(Plan { row, rows, img, span, wb })
}

/// `copy_bt`'s `al`: a whole block and a multiple of 4 for a colour copy, 4 for a depth or stencil one.
pub fn align(f: &Fmt, color: bool) -> VkDeviceSize {
    if !color {
        return 4;
    }
    let bpb = f.bpb as VkDeviceSize;
    if bpb % 4 == 0 {
        bpb
    } else if bpb % 2 == 0 {
        2 * bpb
    } else {
        4 * bpb
    }
}

impl Plan {
    /// Vulkan wants block-aligned offsets and layers a whole number of rows apart.
    pub fn bounces(&self, off: VkDeviceSize, al: VkDeviceSize) -> bool {
        off % al != 0 || self.img % self.row != 0
    }
}

/// `copy_bt`'s `rg`: one region per layer, at most 64, and a 3D copy's one region for the whole volume.
fn regions(row: usize, img: usize, f: &Fmt, r: &CopyRegion, lv: u32, l0: u32, asp: VkImageAspectFlags, is3d: bool, nz: i32, base: VkDeviceSize) -> Vec<VkBufferImageCopy> {
    let bw = f.bw as u32;
    let bh = f.bh as u32;
    let bpb = f.bpb as u32;
    let n = if is3d { 1 } else { nz as usize }.min(64);
    let mut out = Vec::with_capacity(n);
    for z in 0..n {
        out.push(VkBufferImageCopy {
            bufferOffset: base.wrapping_add(if is3d { 0 } else { (z as VkDeviceSize).wrapping_mul(img as VkDeviceSize) }),
            bufferRowLength: (row / bpb as usize) as u32 * bw,
            bufferImageHeight: (img / row) as u32 * bh,
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: asp,
                mipLevel: lv,
                baseArrayLayer: if is3d { 0 } else { l0.wrapping_add(r.zoffset as u32).wrapping_add(z as u32) },
                layerCount: 1,
            },
            imageOffset: VkOffset3D { x: r.xoffset, y: r.yoffset, z: if is3d { r.zoffset } else { 0 } },
            imageExtent: VkExtent3D { width: r.width as u32, height: r.height as u32, depth: if is3d { nz as u32 } else { 1 } },
        });
    }
    out
}

/// `copy_bt`: one buffer ↔ texture copy, in either direction. `copy_stride` and `copy_img_stride` are
/// the queue's `SetCopyRowStride` and `SetCopyImageStride`, 0 for neither.
pub fn copy(s: &mut dyn B2T, cb: VkCommandBuffer, c: &crate::gfx::nvn::rec::CopyB2T, to_tex: bool, copy_stride: i64, copy_img_stride: i64) {
    if c.tex.is_null() {
        return;
    }
    let im = if to_tex { s.tex_get(c.tex, cb) } else { s.tex_get_src(c.tex, cb) };
    if im.is_null() {
        return;
    }
    if to_tex {
        s.tex_own(im, cb);
    }
    // SAFETY: the caller holds the image for the length of the submission.
    let asp = copy_aspect(unsafe { &*im }, if to_tex { "buffer → texture copy" } else { "texture → buffer copy" });
    if asp == 0 {
        return;
    }
    if unsafe { (*im).samples } > 1 {
        crate::vred_once!("buffer copy of a multisampled texture");
        return;
    }
    let f = unsafe { &(*im).f };
    let lv = if c.has_view != 0 && c.view.set_levels() { c.view.base_level as u32 } else { 0 };
    let l0 = if c.has_view != 0 && c.view.set_layers() { c.view.min_layer as u32 } else { 0 };
    // The game's level, for the storage mirror below: vka_img_lv maps it to the image's own.
    let lv_game = lv;
    let mut lv = lv;
    if !img_lv(unsafe { &*im }, &mut lv) || c.r.width <= 0 || c.r.height <= 0 {
        return;
    }
    // SAFETY: the caller holds the texture.
    let is3d = unsafe { (*im).depth } > 1 || unsafe { (*c.tex).d.target } == TARGET_3D;
    let nz = if c.r.depth > 0 { c.r.depth } else { 1 };
    let p = match strides(f, &c.r, copy_stride, copy_img_stride, nz) {
        Some(p) => p,
        None => {
            crate::vred_once!(
                "buffer copy row stride {} is not a whole number of {}-byte blocks",
                row_bytes(f, &c.r, copy_stride),
                f.bpb
            );
            return;
        }
    };
    if to_tex && is3d {
        // SAFETY: the caller holds the image.
        snap::snap(
            s.snap_io(),
            &mut *snap::table_lock(),
            f.vk as i32,
            unsafe { (*im).serial },
            unsafe { (*im).w },
            unsafe { (*im).h },
            unsafe { (*im).depth },
            c.src,
            &c.r,
            p.span,
            p.row,
            p.img,
            nz,
        );
    }
    let mut b;
    let mut o;
    match s.gpu_addr(c.src, p.span) {
        Some(x) => {
            b = x.0;
            o = x.1;
        }
        None => {
            // Said at most eight times: a game that copies from or into memory that is not placed says so once.
            static N: AtomicI32 = AtomicI32::new(0);
            if N.fetch_add(1, Relaxed) < 8 {
                crate::vred!(
                    "{} at {:#x} ({} bytes) is not in placed guest RAM",
                    if to_tex { "buffer → texture copy source" } else { "texture → buffer copy destination" },
                    c.src,
                    p.span
                );
            }
            return;
        }
    }
    // A buffer → 3D texture copy takes its source bytes from the game's memory when it is replayed, into
    // scratch, and the GPU copies from there. Without it the GPU reads the game's buffer when the
    // submission runs, and a game that writes its next upload into the same staging buffer before then
    // fills the volume with that upload's data.
    if to_tex && is3d && p.span <= (4 << 20) {
        if let Some(ns) = s.scratch(p.span, 64) {
            // SAFETY: the scratch block is p.span bytes.
            if s.cpu_read_gpu(c.src, p.span, ns.ptr) {
                b = ns.buf;
                o = ns.off;
                static N: AtomicI32 = AtomicI32::new(0);
                if N.fetch_add(1, Relaxed) < 2 {
                    crate::vlog!(
                        "buffer → 3D texture copies take their source at the replay (DM_VK_B2T_NOW): {} bytes into serial {}",
                        p.span,
                        unsafe { (*im).serial }
                    );
                }
            }
        }
    }
    let al = align(f, asp == VK_IMAGE_ASPECT_COLOR_BIT);
    let bounce = p.bounces(o, al);
    let mut row = p.row;
    let mut img = p.img;
    let mut sb = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
    if bounce {
        match s.scratch((p.wb * p.rows * nz as usize) as VkDeviceSize, al * 16) {
            Some(sp) => sb = sp,
            None => return,
        }
        if to_tex {
            for z in 0..nz as usize {
                for y in 0..p.rows {
                    let src = o.wrapping_add((z as VkDeviceSize).wrapping_mul(p.img as VkDeviceSize)).wrapping_add((y as VkDeviceSize).wrapping_mul(p.row as VkDeviceSize));
                    let dst = sb.off.wrapping_add(((z * p.rows + y) as VkDeviceSize).wrapping_mul(p.wb as VkDeviceSize));
                    s.cmd_copy_buffer(cb, b, src, sb.buf, dst, p.wb as VkDeviceSize);
                }
            }
            s.barrier(cb);
        }
        row = p.wb;
        img = p.wb * p.rows;
    }
    let rg = regions(row, img, f, &c.r, lv, l0, asp, is3d, nz, if bounce { sb.off } else { o });
    if to_tex {
        let buf = if bounce { sb.buf } else { b };
        s.cmd_copy_buffer_to_image(cb, buf, unsafe { (*im).img }, &rg);
        s.img_written(im);
        // SAFETY: the caller holds the image.
        let (xl, w, h) = unsafe { ((*im).xl, (*im).w as i32, (*im).h as i32) };
        if xl != 0 && lv == 0 && (c.r.xoffset, c.r.yoffset, c.r.width, c.r.height) == (0, 0, w, h) {
            s.own_mips(cb, im, c.src, &p);
        }
        if is3d {
            // Its pool slots name it now: a pool read later in this submission sees it.
            s.tex_slots_now(im);
        } else {
            // The copy's result was only in the VkImage: the same bytes into the block-linear storage,
            // in queue order, layer by layer, ending at the first refusal.
            let mut z = 0;
            while z < nz {
                let off = (if bounce { sb.off } else { o }).wrapping_add((z as VkDeviceSize).wrapping_mul(img as VkDeviceSize));
                if !s.tex_b2t_mirror(cb, im, c.tex, lv_game, l0.wrapping_add(c.r.zoffset as u32 + z as u32), &c.r, buf, off, row, row * p.rows) {
                    break;
                }
                z += 1;
            }
        }
    } else {
        s.tex_gw_opaque(c.src, p.span);
        s.cmd_copy_image_to_buffer(cb, unsafe { (*im).img }, if bounce { sb.buf } else { b }, &rg);
        if bounce {
            s.barrier(cb);
            // Back into the game's buffer with the game's own strides, not the bounced ones.
            let wb = row;
            let srow = if copy_stride != 0 { copy_stride as usize } else { wb };
            let simg = if copy_img_stride != 0 { copy_img_stride as usize } else { srow * p.rows };
            for z in 0..nz as usize {
                for y in 0..p.rows {
                    let src = sb.off.wrapping_add(((z * p.rows + y) as VkDeviceSize).wrapping_mul(wb as VkDeviceSize));
                    let dst = o.wrapping_add((z as VkDeviceSize).wrapping_mul(simg as VkDeviceSize)).wrapping_add((y as VkDeviceSize).wrapping_mul(srow as VkDeviceSize));
                    s.cmd_copy_buffer(cb, sb.buf, src, b, dst, wb as VkDeviceSize);
                }
            }
        }
    }
    s.count_op();
    s.barrier(cb);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::View;
    use crate::gfx::nvn::rec::CopyB2T;
    use crate::gfx::vka::Fmt;

    const CB: VkCommandBuffer = VkCommandBuffer(1);

    fn fmt(bpb: u8, bw: u8, bh: u8) -> Fmt {
        Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: 0, kind: 0, srgb: 0, bpb, bw, bh }
    }

    fn reg(x: i32, y: i32, z: i32, w: i32, h: i32, d: i32) -> CopyRegion {
        CopyRegion { xoffset: x, yoffset: y, zoffset: z, width: w, height: h, depth: d }
    }

    #[test]
    fn the_strides_come_from_the_record_when_the_queue_sets_none() {
        // RGBA8, 64x32, one slice: a row is 64 bytes, a layer 2048, and the span the whole volume
        let f = fmt(4, 1, 1);
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 0), 0, 0, 1).unwrap();
        assert_eq!((p.row, p.rows, p.img, p.wb, p.span), (256, 32, 8192, 256, 8192));
        // three slices: the span reaches the last row of the last one
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 3), 0, 0, 3).unwrap();
        assert_eq!(p.span, 8192 * 2 + 256 * 31 + 256);
    }

    #[test]
    fn a_row_stride_of_the_queue_is_taken_as_it_is() {
        let f = fmt(4, 1, 1);
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 0), 128, 0, 1).unwrap();
        assert_eq!((p.row, p.rows, p.img, p.wb), (128, 32, 4096, 256));
        assert_eq!(p.span, 128 * 31 + 256);
        // and an image stride of its own leaves the rows alone
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 0), 0, 8192, 1).unwrap();
        assert_eq!((p.row, p.img, p.wb), (256, 8192, 256));
        assert_eq!(p.span, 256 * 31 + 256);
    }

    #[test]
    fn a_row_stride_that_is_not_whole_blocks_is_refused() {
        let f = fmt(4, 1, 1);
        assert!(strides(&f, &reg(0, 0, 0, 64, 32, 0), 6, 0, 1).is_none());
        // a block-compressed format rounds the width and the height up to whole blocks
        let bc = fmt(8, 4, 4);
        let p = strides(&bc, &reg(0, 0, 0, 64, 32, 0), 0, 0, 1).unwrap();
        assert_eq!((p.row, p.rows, p.img, p.wb), (128, 8, 1024, 128));
        assert_eq!(p.span, 128 * 7 + 128);
        // a region of one texel is still one block
        let p = strides(&bc, &reg(0, 0, 0, 4, 1, 0), 0, 0, 1).unwrap();
        assert_eq!((p.row, p.rows, p.wb), (8, 1, 8));
    }

    #[test]
    fn the_alignment_is_a_whole_block_and_a_multiple_of_four() {
        assert_eq!(align(&fmt(4, 1, 1), true), 4);
        assert_eq!(align(&fmt(8, 4, 4), true), 8);
        assert_eq!(align(&fmt(2, 1, 1), true), 4);
        assert_eq!(align(&fmt(3, 1, 1), true), 12);
        // a depth or stencil copy is only asked for four
        assert_eq!(align(&fmt(4, 1, 1), false), 4);
    }

    #[test]
    fn a_copy_bounces_when_the_offset_or_the_layer_stride_is_not_whole() {
        let f = fmt(4, 1, 1);
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 0), 0, 0, 1).unwrap();
        assert!(!p.bounces(0, 4));
        assert!(p.bounces(1, 4));
        assert!(!p.bounces(4, 4));
        // an image stride that is not a whole number of rows bounces too
        let p = strides(&f, &reg(0, 0, 0, 64, 32, 2), 0, 2050, 2).unwrap();
        assert!(p.bounces(0, 4));
    }

    /// A pretend host: every call is written down, and the image and the texture are made here.
    struct Rec {
        calls: Vec<String>,
        im: *mut Img,
        tex: *const Tex,
        gpu: Option<(VkBuffer, VkDeviceSize)>,
        scratch_ok: bool,
        read_ok: bool,
        mirror_ok: bool,
        fmt: Option<i32>,
    }

    impl Rec {
        fn new() -> Rec {
            let mut im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
            unsafe {
                (*im).f = fmt(4, 1, 1);
                (*im).img = VkImage(21);
                (*im).serial = 9;
                (*im).w = 64;
                (*im).h = 32;
                (*im).levels = 1;
                (*im).layers = 8;
            }
            let tex = Box::into_raw(Box::new(Tex::new()));
            Rec { calls: Vec::new(), im, tex, gpu: Some((VkBuffer(2), 0x40)), scratch_ok: true, read_ok: true, mirror_ok: true, fmt: None }
        }

        fn n(&self, s: &str) -> usize {
            self.calls.iter().filter(|c| c.starts_with(s)).count()
        }
    }

    impl Drop for Rec {
        fn drop(&mut self) {
            unsafe {
                drop(Box::from_raw(self.im));
                drop(Box::from_raw(self.tex as *mut Tex));
            }
        }
    }

    impl SnapIo for Rec {
        fn home(&self) -> Option<String> {
            None
        }
        fn snap_fmt(&self) -> Option<i32> {
            self.fmt
        }
        fn cpu_read_gpu(&mut self, _src: u64, _n: u64, _out: *mut u8) -> bool {
            true
        }
        fn write_file(&mut self, _path: &str, _bytes: &[u8]) -> bool {
            true
        }
        fn now_ms(&self) -> (i64, i64) {
            (0, 0)
        }
    }

    impl B2T for Rec {
        fn tex_get(&mut self, _t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.calls.push("tex_get".into());
            self.im
        }
        fn tex_get_src(&mut self, _t: *const Tex, _cb: VkCommandBuffer) -> *mut Img {
            self.calls.push("tex_get_src".into());
            self.im
        }
        fn tex_own(&mut self, _im: *mut Img, _cb: VkCommandBuffer) {
            self.calls.push("tex_own".into());
        }
        fn gpu_addr(&mut self, _addr: u64, len: u64) -> Option<(VkBuffer, VkDeviceSize)> {
            self.calls.push(format!("gpu_addr {}", len));
            self.gpu
        }
        fn scratch(&mut self, n: VkDeviceSize, al: VkDeviceSize) -> Option<Span> {
            self.calls.push(format!("scratch {} {}", n, al));
            self.scratch_ok.then(|| Span { buf: VkBuffer(3), ptr: std::ptr::null_mut(), off: 0x80 })
        }
        fn cpu_read_gpu(&mut self, _src: u64, _n: u64, _out: *mut u8) -> bool {
            self.calls.push("cpu_read".into());
            self.read_ok
        }
        fn barrier(&mut self, _cb: VkCommandBuffer) {
            self.calls.push("barrier".into());
        }
        fn img_written(&mut self, _im: *mut Img) {
            self.calls.push("img_written".into());
        }
        fn tex_slots_now(&mut self, _im: *mut Img) {
            self.calls.push("tex_slots_now".into());
        }
        fn tex_gw_opaque(&mut self, dst: u64, n: u64) {
            self.calls.push(format!("gw_opaque {:#x} {}", dst, n));
        }
        fn tex_b2t_mirror(&mut self, _cb: VkCommandBuffer, _im: *const Img, _t: *const Tex, level: u32, layer: u32, _r: &CopyRegion, _sbuf: VkBuffer, soff: VkDeviceSize, row: usize, span: usize) -> bool {
            self.calls.push(format!("mirror {} {} +{:#x} {} {}", level, layer, soff, row, span));
            self.mirror_ok
        }
        fn own_mips(&mut self, _cb: VkCommandBuffer, _im: *mut Img, src: u64, p: &Plan) {
            self.calls.push(format!("own_mips {:#x} {}", src, p.row));
        }
        fn count_op(&mut self) {
            self.calls.push("count_op".into());
        }
        fn cmd_copy_buffer(&mut self, _cb: VkCommandBuffer, src: VkBuffer, src_off: VkDeviceSize, dst: VkBuffer, dst_off: VkDeviceSize, n: VkDeviceSize) {
            self.calls.push(format!("copy {}+{:#x} -> {}+{:#x} {}", src.0, src_off, dst.0, dst_off, n));
        }
        fn cmd_copy_buffer_to_image(&mut self, _cb: VkCommandBuffer, buf: VkBuffer, img: VkImage, regions: &[VkBufferImageCopy]) {
            self.calls.push(format!("b2i {} {} {}", buf.0, img.0, regions.len()));
            for r in regions {
                self.calls.push(format!(
                    "  reg +{:#x} {}x{} layer {} {}x{}x{}",
                    r.bufferOffset,
                    r.bufferRowLength,
                    r.bufferImageHeight,
                    r.imageSubresource.baseArrayLayer,
                    r.imageExtent.width,
                    r.imageExtent.height,
                    r.imageExtent.depth
                ));
            }
        }
        fn cmd_copy_image_to_buffer(&mut self, _cb: VkCommandBuffer, img: VkImage, buf: VkBuffer, regions: &[VkBufferImageCopy]) {
            self.calls.push(format!("i2b {} {} {}", img.0, buf.0, regions.len()));
        }
        fn snap_io(&mut self) -> &mut dyn SnapIo {
            self
        }
    }

    fn b2t(r: &Rec, d: i32) -> CopyB2T {
        CopyB2T { src: 0x1000, tex: r.tex, view: View::new(), has_view: 0, r: reg(0, 0, 0, 64, 32, d), flags: 0 }
    }

    #[test]
    fn a_buffer_to_texture_copy_of_two_layers_takes_its_place_and_mirrors_each() {
        let mut r = Rec::new();
        let c = b2t(&r, 2);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(
            r.calls,
            vec![
                "tex_get",
                "tex_own",
                "gpu_addr 16384",
                "b2i 2 21 2",
                "  reg +0x40 64x32 layer 0 64x32x1",
                "  reg +0x2040 64x32 layer 1 64x32x1",
                "img_written",
                "mirror 0 0 +0x40 256 8192",
                "mirror 0 1 +0x2040 256 8192",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn our_smaller_levels_follow_a_copy_of_the_whole_first_one_only() {
        let mut r = Rec::new();
        let mut c = b2t(&r, 1);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.n("own_mips"), 0, "an image without any");
        unsafe { (*r.im).xl = 6 };
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.n("own_mips 0x1000 256"), 1);
        c.r.height = 16;
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.n("own_mips"), 1, "a part of it");
    }

    #[test]
    fn a_three_dimensional_copy_is_one_region_and_takes_its_source_at_the_replay() {
        let mut r = Rec::new();
        unsafe {
            (*r.im).depth = 4;
        }
        let c = b2t(&r, 3);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(
            r.calls,
            vec![
                "tex_get",
                "tex_own",
                "gpu_addr 24576",
                "scratch 24576 64",
                "cpu_read",
                "b2i 3 21 1",
                "  reg +0x80 64x32 layer 0 64x32x3",
                "img_written",
                "tex_slots_now",
                "count_op",
                "barrier",
            ]
        );
    }

    #[test]
    fn a_copy_whose_source_cannot_be_read_goes_on_with_the_games_buffer() {
        let mut r = Rec::new();
        unsafe {
            (*r.im).depth = 4;
        }
        r.read_ok = false;
        let c = b2t(&r, 3);
        copy(&mut r, CB, &c, true, 0, 0);
        // the scratch was taken and the read failed, so the GPU reads the game's buffer at 0x40
        assert_eq!(r.n("b2i"), 1);
        assert!(r.calls.contains(&"  reg +0x40 64x32 layer 0 64x32x3".to_string()));
        // and a scratch that cannot be made leaves the source alone too
        let mut r = Rec::new();
        unsafe {
            (*r.im).depth = 4;
        }
        r.scratch_ok = false;
        let c = b2t(&r, 3);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.n("cpu_read"), 0);
        assert!(r.calls.contains(&"  reg +0x40 64x32 layer 0 64x32x3".to_string()));
    }

    #[test]
    fn a_texture_to_buffer_copy_notes_the_write_and_bounces_row_by_row() {
        let mut r = Rec::new();
        // an offset that is not a multiple of the alignment bounces the copy
        r.gpu = Some((VkBuffer(2), 1));
        let c = b2t(&r, 0);
        copy(&mut r, CB, &c, false, 0, 0);
        assert_eq!(r.calls[0], "tex_get_src");
        assert_eq!(r.calls[1], "gpu_addr 8192");
        assert_eq!(r.calls[2], "scratch 8192 64");
        assert_eq!(r.calls[3], "gw_opaque 0x1000 8192");
        assert_eq!(r.calls[4], "i2b 21 3 1");
        assert_eq!(r.calls[5], "barrier");
        // 32 rows in, then 32 rows back into the game's buffer at its own stride
        assert_eq!(r.calls[6], "copy 3+0x80 -> 2+0x1 256");
        assert_eq!(r.calls[7], "copy 3+0x180 -> 2+0x101 256");
        assert_eq!(r.calls[37], "copy 3+0x1f80 -> 2+0x1f01 256");
        assert_eq!(r.calls[38], "count_op");
        assert_eq!(r.calls[39], "barrier");
        assert_eq!(r.calls.len(), 40);
        assert_eq!(r.n("mirror"), 0);
    }

    #[test]
    fn seventy_layers_leave_sixty_four_regions() {
        let mut r = Rec::new();
        unsafe {
            (*r.im).layers = 70;
        }
        let c = b2t(&r, 70);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.calls[3], "b2i 2 21 64");
        // the sixty-fifth layer is the one left out
        assert!(!r.calls.iter().any(|c| c.ends_with("layer 64 64x32x1")));
        assert!(r.calls.iter().any(|c| c.ends_with("layer 63 64x32x1")));
    }

    #[test]
    fn a_mirror_that_refuses_leaves_the_rest_of_the_layers() {
        let mut r = Rec::new();
        r.mirror_ok = false;
        let c = b2t(&r, 3);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.n("mirror"), 1);
        assert_eq!(r.calls[r.calls.len() - 3], "mirror 0 0 +0x40 256 8192");
    }

    #[test]
    fn a_copy_of_a_texture_with_no_image_or_a_bad_region_is_dropped() {
        let mut r = Rec::new();
        let c = CopyB2T { src: 0x1000, tex: std::ptr::null(), view: View::new(), has_view: 0, r: reg(0, 0, 0, 64, 32, 0), flags: 0 };
        copy(&mut r, CB, &c, true, 0, 0);
        assert!(r.calls.is_empty());
        // a width of zero
        let mut r = Rec::new();
        let c = CopyB2T { src: 0x1000, tex: r.tex, view: View::new(), has_view: 0, r: reg(0, 0, 0, 0, 32, 0), flags: 0 };
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.calls, vec!["tex_get", "tex_own"]);
        // a row stride that is not whole blocks
        let mut r = Rec::new();
        let c = b2t(&r, 0);
        copy(&mut r, CB, &c, true, 6, 0);
        assert_eq!(r.calls, vec!["tex_get", "tex_own"]);
        // memory that is not placed
        let mut r = Rec::new();
        r.gpu = None;
        let c = b2t(&r, 0);
        copy(&mut r, CB, &c, true, 0, 0);
        assert_eq!(r.calls, vec!["tex_get", "tex_own", "gpu_addr 8192"]);
    }
}
