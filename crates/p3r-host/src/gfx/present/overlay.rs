//! The launcher's overlay, drawn into the swapchain image (`vka_present.c`, `vka_ovl.h`). The launcher
//! draws the overlay's text blocks (build tag, frame rate and the other items: Overlay.java) into
//! bitmaps and hands them over (`Ovl::nxhost_overlay_set`); each present draws them over the picture, in
//! their corners, with the rotated copy's shaders and a premultiplied blend. As Android views over the
//! SurfaceView they made the app's window draw a new buffer on the GPU at every change and the
//! compositor take a second changing layer; here the window stays still and the overlay costs one small
//! draw in the present's own submission. `DM_VK_OVERLAY=0` (live) leaves the overlay to the launcher's
//! views again.
//!
//! [`place`] is pure and has no Vulkan around it.

use super::fit::display;
use super::pass::{self, Ctx, Drv, Passes};
use super::rot::Rot;
use super::swapchain::NFRAME;
use crate::gfx::vk::*;
use crate::{vka_env, vred, vlog};
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};

/// 0 the top-left block (the build tag), 1 the top-right one (the frame rate and the other items).
pub const SLOTS: usize = 2;
/// `VKO_TOP_LEFT`, `VKO_TOP_RIGHT`: the two slots' corners, the launcher's own choice aside.
pub const CORNERS: [i32; SLOTS] = [VKO_TOP_LEFT, VKO_TOP_RIGHT];
/// `VKO_ROT90`, `VKO_ROT180`, `VKO_ROT270`: VkSurfaceTransformFlagBitsKHR's values; anything else is no
/// turn.
pub const VKO_ROT90: i32 = 2;
pub const VKO_ROT180: i32 = 4;
pub const VKO_ROT270: i32 = 8;
/// `VKO_TOP_LEFT`, `VKO_BOTTOM_LEFT`, `VKO_TOP_RIGHT`, `VKO_BOTTOM_RIGHT`.
pub const VKO_TOP_LEFT: i32 = 0;
pub const VKO_TOP_RIGHT: i32 = 1;
pub const VKO_BOTTOM_LEFT: i32 = 2;
pub const VKO_BOTTOM_RIGHT: i32 = 3;
/// `VKO_CENTER`, `VKO_TOP_CENTER`, `VKO_BOTTOM_CENTER`: the middle of the top or bottom edge; bit 2 is
/// the bottom, as for the corners.
pub const VKO_CENTER: i32 = 4;
pub const VKO_TOP_CENTER: i32 = 4;
pub const VKO_BOTTOM_CENTER: i32 = 6;

/// The draw's viewport in the swapchain image and the push constants of the rotated copy's vertex
/// shader: texture (u, v) = (m.xy . p + t.x, m.zw . p + t.y) for the viewport's own position p in 0..1.
#[derive(Clone, Copy, Default)]
pub struct Draw {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub pc: [f32; 6],
}

/// `vko_place`: a block of `bw` x `bh` pixels in a corner of the display (`ew` x `eh`, as the user sees
/// it), taken from rows `ty`.. of the overlay image (`tw` x `th`), drawn into a swapchain image of
/// `W` x `H` turned by its preTransform `pre`. 1 = something to draw (`o` filled), 0 = an empty block or
/// display. A block larger than the display is cut to it (its top-left part stays).
pub fn place(pre: i32, iw: i32, ih: i32, ew: i32, eh: i32, corner: i32, bw: i32, bh: i32, tw: i32, th: i32, ty: i32, o: &mut Draw) -> bool {
    let mut bw = bw;
    let mut bh = bh;
    if bw > ew {
        bw = ew;
    }
    if bh > eh {
        bh = eh;
    }
    if bw <= 0 || bh <= 0 || tw <= 0 || th <= 0 {
        return false;
    }
    let dx = if corner & 1 != 0 { ew - bw } else { 0 };
    let dy = if corner & 2 != 0 { eh - bh } else { 0 };
    // a centred block
    let dx = if corner & VKO_CENTER != 0 { (ew - bw) / 2 } else { dx };
    let (a, b, c, d, e, f) = match pre {
        VKO_ROT90 => (0, 1, -1, 0, 0, 1),
        VKO_ROT270 => (0, -1, 1, 0, 1, 0),
        VKO_ROT180 => (-1, 0, 0, -1, 1, 1),
        _ => (1, 0, 0, 1, 0, 0),
    };
    let (x, y, w, h) = match pre {
        VKO_ROT90 => (iw - (dy + bh), dx, bh, bw),
        VKO_ROT270 => (dy, ih - (dx + bw), bh, bw),
        VKO_ROT180 => (iw - (dx + bw), ih - (dy + bh), bw, bh),
        _ => (dx, dy, bw, bh),
    };
    let su = bw as f32 / tw as f32;
    let sv = bh as f32 / th as f32;
    let ov = ty as f32 / th as f32;
    *o = Draw {
        x,
        y,
        w,
        h,
        pc: [su * a as f32, su * b as f32, sv * c as f32, sv * d as f32, su * e as f32, ov + sv * f as f32],
    };
    true
}

/// One block as set by the launcher: tightly packed RGBA8, premultiplied.
struct Slot {
    px: Vec<u8>,
    w: i32,
    h: i32,
}

/// What the launcher's threads write and the present thread draws with: the blocks and their pixels,
/// the generation every set raised, and the state. It has its own lock, taken by the present thread
/// only as long as the C holds `ovl`'s mutex; the image, the uploads and the descriptor set stay in
/// [`Ovl`], which the present thread alone owns.
struct Shared {
    slots: [Slot; SLOTS],
    ogen: u64,
    /// 1 = drawn into an image, 0 = not yet, -1 = cannot (a resource or the pipeline failed).
    state: i32,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    slots: [Slot { px: Vec::new(), w: 0, h: 0 }, Slot { px: Vec::new(), w: 0, h: 0 }],
    ogen: 0,
    state: 0,
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The overlay image and its uploads, one per frame in flight.
struct Img3 {
    img: VkImage,
    mem: VkDeviceMemory,
    view: VkImageView,
    w: u32,
    h: u32,
    /// The image has never been copied into: its first barrier is from UNDEFINED.
    fresh: bool,
    buf: [VkBuffer; NFRAME as usize],
    bmem: [VkDeviceMemory; NFRAME as usize],
    map: [*mut c_void; NFRAME as usize],
    bcap: u64,
}

impl Default for Img3 {
    fn default() -> Self {
        Img3 {
            img: VkImage::NULL,
            mem: VkDeviceMemory::NULL,
            view: VkImageView::NULL,
            w: 0,
            h: 0,
            fresh: false,
            buf: [VkBuffer::NULL; NFRAME as usize],
            bmem: [VkDeviceMemory::NULL; NFRAME as usize],
            map: [std::ptr::null_mut(); NFRAME as usize],
            bcap: 0,
        }
    }
}

/// The overlay's state. What the present thread alone owns: the image, its uploads, the pipeline and
/// the descriptor set. The blocks and the state are in [`SHARED`].
pub struct Ovl {
    img: Img3,
    pipe: VkPipeline,
    fmt: VkFormat,
    pool: VkDescriptorPool,
    set: VkDescriptorSet,
    /// The generation the image holds.
    drawn_gen: u64,
    /// What the image holds, per slot.
    sw: [i32; SLOTS],
    sh: [i32; SLOTS],
    sy: [i32; SLOTS],
}

impl Default for Ovl {
    fn default() -> Self {
        Ovl {
            img: Img3::default(),
            pipe: VkPipeline::NULL,
            fmt: 0,
            pool: VkDescriptorPool::NULL,
            set: VkDescriptorSet::NULL,
            drawn_gen: 0,
            sw: [0; SLOTS],
            sh: [0; SLOTS],
            sy: [0; SLOTS],
        }
    }
}

impl Ovl {
    /// From the app's threads. The pixels are copied row by row (`stride` can be
    /// larger than `w * 4`) under the lock, and the generation raised under it too. A bad size clears
    /// the slot.
    pub fn nxhost_overlay_set(slot: i32, px: *const u8, w: i32, h: i32, stride: i32) -> bool {
        if slot < 0 || slot as usize >= SLOTS {
            return false;
        }
        let slot = slot as usize;
        let mut w = w;
        let mut h = h;
        if px.is_null() || w <= 0 || h <= 0 || stride < w * 4 || w > 4096 || h > 4096 {
            w = 0;
            h = 0;
        }
        let mut ok = true;
        let mut g = shared();
        {
            let s = &mut g.slots[slot];
            if w != 0 {
                let need = (w as usize) * (h as usize) * 4;
                if need > s.px.len() && s.px.try_reserve_exact(need - s.px.len()).is_err() {
                    w = 0;
                    h = 0;
                    ok = false;
                }
            }
            for y in 0..h {
                let dst = (y as usize) * (w as usize) * 4;
                // SAFETY: `px` points at `h` rows of `stride` bytes and the slot holds `w * h * 4`.
                unsafe {
                    std::ptr::copy_nonoverlapping(px.add((y as usize) * stride as usize), s.px.as_mut_ptr().add(dst), (w as usize) * 4);
                }
            }
            s.w = w;
            s.h = h;
            g.ogen += 1;
        }
        ok && Self::nxhost_overlay_state_with(&g) >= 0
    }

    /// `nxhost_overlay_state`: -1 while the overlay is off, else the state.
    pub fn nxhost_overlay_state() -> i32 {
        Self::nxhost_overlay_state_with(&shared())
    }

    fn nxhost_overlay_state_with(g: &Shared) -> i32 {
        if !wanted() {
            -1
        } else {
            g.state
        }
    }

    /// `ovl_fail`: a red line and the state -1 for good; the launcher draws the overlay itself.
    fn fail(&self, what: &str, r: VkResult) {
        vred!("overlay: {}: {}; the launcher draws it", what, r);
        shared().state = -1;
    }

    /// The image and the uploads freed.
    fn free_image(&mut self, d: &mut dyn Drv) {
        let i = &mut self.img;
        if !i.view.is_null() {
            d.destroy_image_view(i.view);
        }
        if !i.img.is_null() {
            d.destroy_image(i.img);
        }
        if !i.mem.is_null() {
            d.free_memory(i.mem);
        }
        for k in 0..NFRAME as usize {
            if !i.buf[k].is_null() {
                d.destroy_buffer(i.buf[k]);
            }
            if !i.bmem[k].is_null() {
                d.free_memory(i.bmem[k]); // unmapped with it
            }
            i.buf[k] = VkBuffer::NULL;
            i.bmem[k] = VkDeviceMemory::NULL;
            i.map[k] = std::ptr::null_mut();
        }
        i.view = VkImageView::NULL;
        i.img = VkImage::NULL;
        i.mem = VkDeviceMemory::NULL;
        i.w = 0;
        i.h = 0;
        i.bcap = 0;
    }

    /// The image (and the uploads) at least `w` x `h`, rounded up so a block a few pixels wider does not
    /// make them again (which waits for the queue): 1 = ready.
    fn image(&mut self, d: &mut dyn Drv, rot: &Rot, w: u32, h: u32) -> bool {
        let kit = rot.kit();
        let i = &self.img;
        if !i.img.is_null() && i.w >= w && i.h >= h {
            return true;
        }
        let mut w = (w + 63) & !63;
        let mut h = (h + 63) & !63;
        if i.w > w {
            w = i.w;
        }
        if i.h > h {
            h = i.h;
        }
        if !i.img.is_null() {
            // earlier presents still read the old image
            d.queue_idle();
        }
        self.free_image(d);
        let i = &mut self.img;
        let ci = VkImageCreateInfo {
            imageType: VK_IMAGE_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            extent: VkExtent3D { width: w, height: h, depth: 1 },
            mipLevels: 1,
            arrayLayers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            ..Default::default()
        };
        let mut r = d.create_image(&ci, &mut i.img);
        let mut mr = VkMemoryRequirements::default();
        if r == 0 {
            d.image_memory_requirements(i.img, &mut mr);
        }
        let ty = d.mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
        let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: ty, ..Default::default() };
        if r == 0 && ty == u32::MAX {
            r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
        }
        if r == 0 {
            r = d.allocate_memory(&ai, &mut i.mem);
        }
        if r == 0 {
            r = d.bind_image_memory(i.img, i.mem);
        }
        let vi = VkImageViewCreateInfo {
            image: i.img,
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            subresourceRange: VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 },
            ..Default::default()
        };
        if r == 0 {
            r = d.create_image_view(&vi, &mut i.view);
        }
        let bsz = (w as u64) * (h as u64) * 4;
        for k in 0..NFRAME as usize {
            if r != 0 {
                break;
            }
            let bi = VkBufferCreateInfo { size: bsz, usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT, sharingMode: VK_SHARING_MODE_EXCLUSIVE, ..Default::default() };
            r = d.create_buffer(&bi, &mut i.buf[k]);
            let mut br = VkMemoryRequirements::default();
            if r == 0 {
                d.buffer_memory_requirements(i.buf[k], &mut br);
            }
            let ba = VkMemoryAllocateInfo {
                allocationSize: br.size,
                memoryTypeIndex: d.mem_type(br.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0),
                ..Default::default()
            };
            if r == 0 && ba.memoryTypeIndex == u32::MAX {
                r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
            }
            if r == 0 {
                r = d.allocate_memory(&ba, &mut i.bmem[k]);
            }
            if r == 0 {
                r = d.bind_buffer_memory(i.buf[k], i.bmem[k]);
            }
            if r == 0 {
                r = d.map_memory(i.bmem[k], &mut i.map[k]);
            }
        }
        if r == 0 && self.pool.is_null() {
            let ps = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, descriptorCount: 1 };
            let pi = VkDescriptorPoolCreateInfo { maxSets: 1, poolSizeCount: 1, pPoolSizes: &ps, ..Default::default() };
            r = d.create_descriptor_pool(&pi, &mut self.pool);
            let sa = VkDescriptorSetAllocateInfo { descriptorPool: self.pool, descriptorSetCount: 1, pSetLayouts: &kit.dsl, ..Default::default() };
            if r == 0 {
                r = d.allocate_descriptor_sets(&sa, std::slice::from_mut(&mut self.set));
            }
        }
        if r != 0 {
            self.free_image(d);
            self.fail("image or upload buffer", r);
            return false;
        }
        // nearest: the blocks are drawn pixel for pixel
        kit.write(d, self.set, kit.samp[0], i.view, VK_IMAGE_LAYOUT_GENERAL);
        i.w = w;
        i.h = h;
        i.bcap = bsz;
        i.fresh = true;
        self.drawn_gen = 0;
        true
    }

    /// Frame k: the blocks set since the last upload into the overlay image (frame k's upload buffer is
    /// free: its fence was waited for), then each block drawn over swapchain image `idx` (in PRESENT_SRC,
    /// the picture in it) in its corner of the display. Nothing at all while no block is set.
    pub fn draw(&mut self, d: &mut dyn Drv, p: &mut Passes, rot: &mut Rot, cb: VkCommandBuffer, k: u32, idx: u32, ctx: &Ctx) {
        let (ogen, need_w, need_h, any) = {
            let g = shared();
            if !wanted() || g.state < 0 {
                return;
            }
            let (mut need_w, mut need_h, mut any) = (0, 0, false);
            for s in 0..SLOTS {
                if g.slots[s].w > need_w {
                    need_w = g.slots[s].w;
                }
                need_h += g.slots[s].h;
                any |= g.slots[s].w > 0;
            }
            (g.ogen, need_w, need_h, any)
        };
        if !any {
            // the overlay off: no pass at all
            self.drawn_gen = ogen;
            self.sw = [0; SLOTS];
            return;
        }
        if ctx.view(idx).is_null() {
            self.fail("no attachment view of the swapchain image", VK_ERROR_INITIALIZATION_FAILED);
            return;
        }
        if !rot.ready(d, p, ctx.fmt) {
            self.fail("the rotated copy's layout", VK_ERROR_INITIALIZATION_FAILED);
            return;
        }
        let lay = rot.kit().lay;
        if self.pipe.is_null() || self.fmt != ctx.fmt {
            if !self.pipe.is_null() {
                d.queue_idle();
                d.destroy_pipeline(self.pipe);
                self.pipe = VkPipeline::NULL;
            }
            let mut pipe = VkPipeline::NULL;
            let fns = *p.fns(d).unwrap();
            let r = pass::pipeline(d, &fns, &super::rot_spv::ROT_VERT, &super::rot_spv::ROT_FRAG, ctx.fmt, lay, true, &mut pipe);
            if r != 0 {
                self.pipe = VkPipeline::NULL;
                self.fail("pipeline", r);
                return;
            }
            self.pipe = pipe;
            self.fmt = ctx.fmt;
        }
        let mut ogen = ogen;
        if ogen != self.drawn_gen {
            // the new blocks: packed one below the other into frame k's buffer, copied into the image
            if !self.image(d, rot, need_w as u32, need_h as u32) {
                return;
            }
            let mut y = 0;
            let mut fits = true;
            let mut rg = [VkBufferImageCopy::default(); SLOTS];
            let mut nrg = 0;
            let mut off = 0u64;
            {
                let g = shared();
                for s in 0..SLOTS {
                    let (w, h) = (g.slots[s].w, g.slots[s].h);
                    if w > self.img.w as i32 || y + h > self.img.h as i32 {
                        // set again, larger, since: the next present
                        fits = false;
                        break;
                    }
                    self.sw[s] = w;
                    self.sh[s] = h;
                    self.sy[s] = y;
                    if w > 0 {
                        // SAFETY: the upload buffer holds `bcap` bytes and `off + w * h * 4` is within them.
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                g.slots[s].px.as_ptr(),
                                self.img.map[k as usize].cast::<u8>().add(off as usize),
                                (w as usize) * (h as usize) * 4,
                            );
                        }
                        rg[nrg] = VkBufferImageCopy {
                            bufferOffset: off,
                            bufferRowLength: w as u32,
                            bufferImageHeight: h as u32,
                            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
                            imageOffset: VkOffset3D { x: 0, y, z: 0 },
                            imageExtent: VkExtent3D { width: w as u32, height: h as u32, depth: 1 },
                        };
                        nrg += 1;
                        off += (w as u64) * (h as u64) * 4;
                    }
                    y += h;
                }
                if fits {
                    ogen = g.ogen;
                }
            }
            if !fits {
                self.sw = [0; SLOTS];
                return;
            }
            // earlier presents' reads
            d.img_barrier(
                cb,
                self.img.img,
                if self.img.fresh { VK_IMAGE_LAYOUT_UNDEFINED } else { VK_IMAGE_LAYOUT_GENERAL },
                VK_IMAGE_LAYOUT_GENERAL,
            );
            self.img.fresh = false;
            d.cmd_copy_buffer_to_image(cb, self.img.buf[k as usize], self.img.img, &rg[..nrg]);
            d.barrier(cb);
            self.drawn_gen = ogen;
        }
        if self.img.img.is_null() {
            return;
        }
        let (ew, eh) = display(ctx.pre, ctx.ext);
        let mut ds = [Draw::default(); SLOTS];
        let mut nd = 0;
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, 0, 0);
        for s in 0..SLOTS {
            if place(ctx.pre as i32, ctx.ext.width as i32, ctx.ext.height as i32, ew, eh, CORNERS[s], self.sw[s], self.sh[s], self.img.w as i32, self.img.h as i32, self.sy[s], &mut ds[nd]) {
                if ds[nd].x < x0 {
                    x0 = ds[nd].x;
                }
                if ds[nd].y < y0 {
                    y0 = ds[nd].y;
                }
                if ds[nd].x + ds[nd].w > x1 {
                    x1 = ds[nd].x + ds[nd].w;
                }
                if ds[nd].y + ds[nd].h > y1 {
                    y1 = ds[nd].y + ds[nd].h;
                }
                nd += 1;
            }
        }
        if nd == 0 {
            return;
        }
        let img = ctx.img(idx);
        d.img_barrier(cb, img, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        let ca = VkRenderingAttachmentInfo {
            imageView: ctx.view(idx),
            imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            ..Default::default()
        };
        let ri = VkRenderingInfo {
            renderArea: VkRect2D { offset: VkOffset2D { x: x0, y: y0 }, extent: VkExtent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } },
            layerCount: 1,
            colorAttachmentCount: 1,
            pColorAttachments: &ca,
            ..Default::default()
        };
        d.cmd_begin_rendering(cb, &ri);
        d.cmd_bind_pipeline(cb, self.pipe);
        d.cmd_bind_descriptor_sets(cb, lay, 0, &[self.set]);
        for i in 0..nd {
            let v = VkViewport { x: ds[i].x as f32, y: ds[i].y as f32, width: ds[i].w as f32, height: ds[i].h as f32, minDepth: 0.0, maxDepth: 1.0 };
            let sc = VkRect2D { offset: VkOffset2D { x: ds[i].x, y: ds[i].y }, extent: VkExtent2D { width: ds[i].w as u32, height: ds[i].h as u32 } };
            d.cmd_push_constants(cb, lay, VK_SHADER_STAGE_VERTEX_BIT, &ds[i].pc.map(|x| x.to_bits()));
            d.cmd_set_viewport(cb, &v);
            d.cmd_set_scissor(cb, &sc);
            d.cmd_draw(cb);
        }
        d.cmd_end_rendering(cb);
        d.img_barrier(cb, img, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
        let mut g = shared();
        if g.state == 0 {
            g.state = 1;
            vlog!("overlay: drawn by the present (DM_VK_OVERLAY=0: the launcher's views)");
        }
    }
}

/// `ovl_wanted`.
pub fn wanted() -> bool {
    vka_env!("DM_VK_OVERLAY", 1) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::present::pass::tests::{ctx, Fake};
    use crate::gfx::present::rot::Rot;

    /// The blocks are in a static, so the tests that set one run one at a time.
    static LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn clear() {
        let mut g = shared();
        for s in g.slots.iter_mut() {
            s.px.clear();
            s.w = 0;
            s.h = 0;
        }
        g.ogen = 0;
        g.state = 0;
    }

    /// A block of 100 x 50 in a 200 x 100 image, taken from row 10, on a 1920 x 1080 display.
    fn put(pre: i32, corner: i32) -> Draw {
        let mut o = Draw::default();
        assert!(place(pre, 1080, 1920, 1920, 1080, corner, 100, 50, 200, 100, 10, &mut o));
        o
    }

    #[test]
    fn place_per_corner_and_turn() {
        // no turn: the block sits in its corner of the display, and the constants map the viewport's
        // own (0..1) onto the block's rows of the image
        let o = put(0, VKO_TOP_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (0, 0, 100, 50));
        assert_eq!(o.pc, [0.5, 0.0, 0.0, 0.5, 0.0, 0.1]);
        let o = put(0, VKO_TOP_RIGHT);
        assert_eq!((o.x, o.y, o.w, o.h), (1820, 0, 100, 50));
        let o = put(0, VKO_BOTTOM_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (0, 1030, 100, 50));
        let o = put(0, VKO_BOTTOM_RIGHT);
        assert_eq!((o.x, o.y, o.w, o.h), (1820, 1030, 100, 50));
        // a centred block: the middle of the top edge
        let o = put(0, VKO_TOP_CENTER);
        assert_eq!((o.x, o.y, o.w, o.h), ((1920 - 100) / 2, 0, 100, 50));
        // ROTATE_90: the display's (u, v) lands on the image's (1 - v, u), so the block is turned and
        // its width and height swap
        let o = put(VKO_ROT90, VKO_TOP_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (1080 - 50, 0, 50, 100));
        assert_eq!(o.pc, [0.0, 0.5, -0.5, 0.0, 0.0, 0.6]);
        let o = put(VKO_ROT90, VKO_TOP_RIGHT);
        assert_eq!((o.x, o.y, o.w, o.h), (1080 - 50, 1820, 50, 100));
        // ROTATE_270: (v, 1 - u)
        let o = put(VKO_ROT270, VKO_TOP_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (0, 1920 - 100, 50, 100));
        assert_eq!(o.pc, [0.0, -0.5, 0.5, 0.0, 0.5, 0.1]);
        // ROTATE_180: (1 - u, 1 - v)
        let o = put(VKO_ROT180, VKO_TOP_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (1080 - 100, 1920 - 50, 100, 50));
        assert_eq!(o.pc, [-0.5, 0.0, 0.0, -0.5, 0.5, 0.6]);
        // an unknown transform is no turn
        let o = put(7, VKO_TOP_LEFT);
        assert_eq!((o.x, o.y, o.w, o.h), (0, 0, 100, 50));
    }

    #[test]
    fn place_cuts_a_block_larger_than_the_display() {
        let mut o = Draw::default();
        assert!(place(0, 1080, 1920, 1920, 1080, VKO_TOP_RIGHT, 5000, 5000, 200, 100, 0, &mut o));
        assert_eq!((o.x, o.y, o.w, o.h), (0, 0, 1920, 1080), "cut to the display, its top-left part stays");
        // and an empty block or image is nothing to draw
        let mut o = Draw::default();
        assert!(!place(0, 1080, 1920, 1920, 1080, 0, 0, 50, 200, 100, 0, &mut o));
        assert!(!place(0, 1080, 1920, 1920, 1080, 0, 100, 0, 200, 100, 0, &mut o));
        assert!(!place(0, 1080, 1920, 1920, 1080, 0, 100, 50, 0, 100, 0, &mut o));
        assert!(!place(0, 1080, 1920, 1920, 1080, 0, 100, 50, 200, 0, 0, &mut o));
    }

    /// A run of the overlay: set a block, draw it, set it again larger.
    #[test]
    fn set_draw_and_set_again_larger() {
        let _g = lock();
        clear();
        let mut d = Fake::new();
        let mut p = Passes::default();
        let mut rot = Rot::default();
        assert!(rot.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM));
        let mut o = Ovl::default();
        let c = ctx();
        // nothing set: no pass at all
        d.log.clear();
        o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 0, 0, &c);
        assert!(d.log.is_empty(), "{:?}", d.log);
        // a block of 4 x 2 pixels, handed over with a stride of 32 bytes a row
        let mut px = [0u8; 64];
        for i in 0..64 {
            px[i] = (i + 1) as u8;
        }
        assert!(Ovl::nxhost_overlay_set(0, px.as_ptr(), 4, 2, 32));
        assert_eq!(Ovl::nxhost_overlay_state(), 0, "not drawn yet");
        d.log.clear();
        o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 0, 0, &c);
        // the image is made at 64 x 64 (rounded up), the block copied into it, and one draw recorded
        assert_eq!(d.copies, 1);
        assert_eq!(d.draws, 1);
        assert_eq!(Ovl::nxhost_overlay_state(), 1, "drawn by the present");
        // the rotation's kit, the overlay's pipeline, then the image, its memory and view, three upload
        // buffers with their memory, the pool and the set
        assert_eq!(d.leaked().len(), 9 + 1 + 1 + 1 + 1 + 3 * 2 + 1 + 1, "everything the image made is live");
        // the pixels went in row by row, packed
        let map = d.map_of(0);
        assert_eq!(&map[..16], &px[..16]);
        assert_eq!(&map[16..32], &px[32..48], "the second row from the stride, not from w * 4");
        // set again larger: the image is made again and the block redrawn
        d.log.clear();
        assert!(Ovl::nxhost_overlay_set(1, px.as_ptr(), 8, 4, 32));
        o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 1, 0, &c);
        // the image is already big enough, so it is not made again; the new blocks are copied into it
        assert_eq!(d.copies, 2, "copied again");
        assert_eq!(d.draws, 3, "one block the first time, both the second");
        // a bad size clears the slot
        assert!(Ovl::nxhost_overlay_set(1, std::ptr::null(), 8, 4, 32));
        let g = shared();
        assert_eq!(g.slots[1].w, 0);
        assert_eq!(g.slots[1].h, 0);
        // a slot out of range is refused and nothing is raised
        let before = g.ogen;
        drop(g);
        assert!(!Ovl::nxhost_overlay_set(2, px.as_ptr(), 4, 2, 16));
        assert!(!Ovl::nxhost_overlay_set(-1, px.as_ptr(), 4, 2, 16));
        assert_eq!(shared().ogen, before);
        clear();
    }

    /// The image fails at the n-th call for every n: nothing is destroyed twice, the state is -1 and
    /// nothing of the image is left.
    #[test]
    fn the_image_fails_at_every_call() {
        let _g = lock();
        clear();
        // how many calls the draw makes when nothing fails, the rotation already ready
        let total = {
            let mut d = Fake::new();
            let mut p = Passes::default();
            let mut rot = Rot::default();
            assert!(rot.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM));
            let mut o = Ovl::default();
            let px = [0u8; 64];
            assert!(Ovl::nxhost_overlay_set(0, px.as_ptr(), 4, 2, 32));
            d.n = 0;
            o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 0, 0, &ctx());
            d.n
        };
        for n in 1..=total {
            clear();
            let mut d = Fake::new();
            let mut p = Passes::default();
            let mut rot = Rot::default();
            assert!(rot.ready(&mut d, &mut p, VK_FORMAT_R8G8B8A8_UNORM));
            let mut o = Ovl::default();
            let px = [0u8; 64];
            assert!(Ovl::nxhost_overlay_set(0, px.as_ptr(), 4, 2, 32));
            // the rotation's kit is already made and stays: only the overlay's own objects are counted
            let base = d.leaked().len();
            d.n = 0;
            d.fail_at = Some(n);
            o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 0, 0, &ctx());
            assert_eq!(d.double_destroys(), 0, "at {}: a second destroy", n);
            assert_eq!(Ovl::nxhost_overlay_state(), -1, "at {}", n);
            // what the C leaves: the overlay's pipeline, and a descriptor pool when the set after it
            // failed. Nothing of the image itself is left.
            assert!(d.leaked().len() <= base + 2, "at {}: {} left", n, d.leaked().len());
            // and nothing more is drawn: the state is -1 for good
            let before = d.log.len();
            o.draw(&mut d, &mut p, &mut rot, VkCommandBuffer(1), 0, 0, &ctx());
            assert_eq!(d.log.len(), before);
        }
        clear();
    }
}