//! Render-written mips of storage-backed 2D textures (`vka_tex.c` 3067-3258). Packing on the GPU keeps the
//! pool bytes in queue order and makes them visible to guest CPU fence waiters: a compute shader packs the
//! tightly laid-out Vulkan image readback into NVN's 2D block-linear storage, recorded at the write's place
//! in the queue.
//!
//! [`record`] packs the mips a queued image marks; [`mirror`] packs a buffer -> texture copy's source into
//! the level it copies into, at the copy's place. Both share one pipeline, made once under [`PIPE`].

use super::cache::{self, Cache};
use super::gwlog;
use super::sys;
use super::tiled_spv::SPV_BLOCK_LINEAR;
use super::whole::Img;
use crate::gfx::deswizzle::{self, nvn_gob_switch2};
use crate::gfx::nvn::rec::CopyRegion;
use crate::gfx::tex::registry::TexObj;
use crate::gfx::tex_layout::{level_gobs, TARGET_2D, TARGET_2D_ARRAY, TARGET_CUBEMAP, TARGET_CUBEMAP_ARRAY};
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

// NVN flag values (legacy/dm/gfx/nvn/include/nvn.h), written as constants with the header's names.
/// `NVN_TEXTURE_FLAGS_IMAGE`.
const TEX_IMAGE: u32 = 0x4;
/// `NVN_TEXTURE_FLAGS_COMPRESSIBLE`.
const TEX_COMPRESSIBLE: u32 = 0x8;
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: u32 = 0x10;
/// `NVN_TEXTURE_FLAGS_SPARSE`.
const TEX_SPARSE: u32 = 0x20;
/// `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const TEX_LINEAR_RT: u32 = 0x40;
/// `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS`.
const POOL_CPU_NO_ACCESS: u32 = 0x1;
/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const POOL_VIRTUAL: u32 = 0x200;

/// `g_tiled_wb_pipe` / `g_tiled_wb_layout`: the write-back pipeline and its layout, made once.
struct Pipe {
    pipe: VkPipeline,
    layout: VkPipelineLayout,
    /// `attempted`: the pipeline was tried, so it is not tried again whatever it answered.
    attempted: bool,
}

/// The pipeline's mutex, taken after the cache's lock and held only while the pipeline is made.
static PIPE: Mutex<Pipe> = Mutex::new(Pipe { pipe: VkPipeline::NULL, layout: VkPipelineLayout::NULL, attempted: false });

/// Reset the pipeline so a test starts as the C's statics do.
#[cfg(test)]
pub(crate) fn reset_pipe() {
    *PIPE.lock().unwrap_or_else(|e| e.into_inner()) = Pipe { pipe: VkPipeline::NULL, layout: VkPipelineLayout::NULL, attempted: false };
}

/// The record pass's log counter (`tiled_wb_record`'s `logs`).
static TILE_LOGS: AtomicU32 = AtomicU32::new(0);
/// The record pass's "no placed storage" counter (`tiled_wb_record`'s `misses`).
static TILE_MISS: AtomicU32 = AtomicU32::new(0);
/// The mirror's log counter (`vka_tex_b2t_mirror`'s `logs`).
static MIRROR_LOGS: AtomicU32 = AtomicU32::new(0);
/// The mirror's skip counter (`vka_tex_b2t_mirror`'s `skip_log`).
static SKIP_LOG: AtomicU32 = AtomicU32::new(0);
/// The mirror's partial-line counter (`vka_tex_b2t_mirror`'s `partial_log`).
static PARTIAL_LOG: AtomicU32 = AtomicU32::new(0);

/// `tiled_wb_pipeline`: the pipeline, made once; Some(its handles) when it is there, None when any of its
/// steps failed. The cache's lock is held by [`record`]'s caller when it runs there, so [`PIPE`] is taken
/// after it; [`mirror`] runs without it.
fn pipeline() -> Option<(VkPipeline, VkPipelineLayout)> {
    let mut p = PIPE.lock().unwrap_or_else(|e| e.into_inner());
    if p.attempted {
        return if p.pipe.is_null() { None } else { Some((p.pipe, p.layout)) };
    }
    p.attempted = true;
    let bindings = [
        VkDescriptorSetLayoutBinding { binding: 0, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 1, stageFlags: VK_SHADER_STAGE_COMPUTE_BIT, pImmutableSamplers: std::ptr::null() },
        VkDescriptorSetLayoutBinding { binding: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 1, stageFlags: VK_SHADER_STAGE_COMPUTE_BIT, pImmutableSamplers: std::ptr::null() },
    ];
    let di = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
        bindingCount: 2,
        pBindings: bindings.as_ptr(),
        ..Default::default()
    };
    let (r, set) = sys::desc_layout(&di);
    if r != VK_SUCCESS {
        return None;
    }
    let push = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_COMPUTE_BIT, offset: 0, size: 9 * std::mem::size_of::<u32>() as u32 };
    let li = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        setLayoutCount: 1,
        pSetLayouts: &set,
        pushConstantRangeCount: 1,
        pPushConstantRanges: &push,
        ..Default::default()
    };
    let (rc, layout) = sys::pipe_layout(&li);
    // the set layout is destroyed right after the layout was asked for, before the result is read
    sys::destroy_set_layout(set);
    if rc != VK_SUCCESS {
        return None;
    }
    p.layout = layout;
    let si = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        codeSize: SPV_BLOCK_LINEAR.len() * std::mem::size_of::<u32>(),
        pCode: SPV_BLOCK_LINEAR.as_ptr(),
        ..Default::default()
    };
    let (rc, module) = sys::shader_module(&si);
    if rc != VK_SUCCESS {
        sys::destroy_pipe_layout(p.layout);
        p.layout = VkPipelineLayout::NULL;
        return None;
    }
    let name = c"main";
    let ci = VkComputePipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        stage: VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module,
            pName: name.as_ptr().cast(),
            ..Default::default()
        },
        layout: p.layout,
        ..Default::default()
    };
    let (rc, pipe) = sys::compute_pipelines(&ci);
    sys::destroy_shader_module(module);
    if rc != VK_SUCCESS {
        p.pipe = VkPipeline::NULL;
        sys::destroy_pipe_layout(p.layout);
        p.layout = VkPipelineLayout::NULL;
        return None;
    }
    p.pipe = pipe;
    Some((pipe, p.layout))
}

/// `tiled_wb_kind`: a storage-backed 2D texture whose render-written mips can be packed. The pool is asked last:
/// its flags mean something only while it is alive.
pub fn kind(im: &Img) -> bool {
    let flags = im.d.flags as u32;
    super::rules::wb_tracked(im.track != 0, im.tf != 0, im.tf_key != 0)
        && !im.mem.is_null()
        && im.samples == 1
        && im.layers == 1
        && im.d.target == TARGET_2D
        && im.w == im.d.width
        && im.h == im.d.height
        && im.f.kind < 3
        && im.f.bw == 1
        && im.f.bh == 1
        && im.f.bpb != 0
        && im.f.bpb & im.f.bpb.wrapping_sub(1) == 0
        && flags & (TEX_LINEAR | TEX_LINEAR_RT | TEX_SPARSE | TEX_COMPRESSIBLE | TEX_IMAGE) == 0
        && im.pgen != 0
        && {
            let mut pf = 0u32;
            let mut sparse = 0i32;
            let live = sys::pool_live(im.pool, &mut pf, &mut sparse);
            live == im.pgen && sparse == 0 && pf & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) == 0
        }
}

/// The device limits [`plan`] and [`record`] read (`V.props.limits`).
pub struct Limits {
    /// `minStorageBufferOffsetAlignment`.
    pub align: u64,
    /// `maxStorageBufferRange`.
    pub sb_range: u32,
    /// `maxComputeWorkGroupCount[0]`.
    pub wg_x: u32,
}

/// Read the limits the write-back reads.
pub fn limits() -> Limits {
    Limits { align: sys::sb_offset_align(), sb_range: sys::sb_range(), wg_x: sys::max_workgroups_x() }
}

/// One level's copy and its nine geometry words, as [`record`] hands them to the shader.
pub struct Level {
    pub copy: VkBufferImageCopy,
    pub geom: [u32; 9],
}

/// What [`record`] plans for the levels `levels` marks: one copy and geometry per level, the staging
/// block's size, and the storage's aligned base and the bytes the pass writes.
pub struct Plan {
    pub levels: Vec<Level>,
    pub size: u64,
    pub dst_base: u64,
    pub dst_bytes: u64,
}

/// `tiled_wb_record`'s plan, pure: the copies and geometry of the levels `levels` marks, or None when one
/// level refuses the whole pass (`td != 0`, `slices != 1`, another `bpb`, `base % 4`, no GOBs, past the
/// storage, too many groups).
pub fn plan(im: &Img, levels: u32, lim: &Limits, dst_off: u64) -> Option<Plan> {
    let dst_base = dst_off / lim.align * lim.align;
    let dst_bytes = dst_off - dst_base + im.L.size;
    let switch2 = nvn_gob_switch2.load(Ordering::Relaxed) as u32;
    let mut out: Vec<Level> = Vec::new();
    let mut size = 0u64;
    for lv in 0..im.levels.min(32) {
        if levels & (1 << lv) == 0 {
            continue;
        }
        let g = deswizzle::geom(&im.d, lv, 0)?;
        if g.tile_d != 0 || g.slices != 1 || g.bpb != u32::from(im.f.bpb) || g.base % 4 != 0 {
            return None;
        }
        let gobs = level_gobs(&im.d, lv);
        let bytes = u64::from(gobs) * u64::from((g.rows + (8u32 << g.tile_h) - 1) >> (3 + g.tile_h)) * u64::from(512u32 << g.tile_h);
        if gobs == 0 || g.base + bytes > im.L.size {
            return None;
        }
        if (bytes / 4 + 63) / 64 > u64::from(lim.wg_x) {
            return None;
        }
        let pitch = (g.row_bytes + 3) & !3u32;
        size = (size + 15) & !15u64;
        let copy = VkBufferImageCopy {
            bufferOffset: size,
            bufferRowLength: pitch / g.bpb,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: lv, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: g.row_bytes / g.bpb, height: g.rows, depth: 1 },
        };
        let geom = [(size / 4) as u32, ((dst_off - dst_base + g.base) / 4) as u32, g.row_bytes, pitch / 4, g.rows, gobs, g.tile_h, (bytes / 4) as u32, switch2];
        out.push(Level { copy, geom });
        size += u64::from(pitch) * u64::from(g.rows);
    }
    Some(Plan { levels: out, size, dst_base, dst_bytes })
}

/// `tiled_wb_record`: pack the render-written mips `levels` marks into the storage. true = written. The
/// cache's lock is held by the caller ([`wback::writeback`]); `_c` is that lock, unused here but the order
/// [`PIPE`] is taken under.
pub fn record(_c: &mut Cache, cb: VkCommandBuffer, im: *mut Img, levels: u32) -> bool {
    // SAFETY: im is a live image.
    let im = unsafe { &*im };
    if !kind(im) || pipeline().is_none() {
        return false;
    }
    let lim = limits();
    let mut dst = VkBuffer::NULL;
    let mut dst_off = 0u64;
    if sys::addr(im.mem as usize, im.L.size, &mut dst, &mut dst_off, std::ptr::null_mut()) == 0 || dst_off % 4 != 0 {
        if TILE_MISS.fetch_add(1, Ordering::Relaxed) < 8 {
            sys::log(&format!("block-linear texture {}x{} format {:#x}: no placed storage at {:p}", im.w, im.h, im.d.format, im.mem));
        }
        return false;
    }
    let Some(plan) = plan(im, levels, &lim, dst_off) else {
        return false;
    };
    if plan.dst_bytes > u64::from(lim.sb_range) {
        return false;
    }
    if plan.levels.is_empty() || plan.size > u64::from(lim.sb_range) {
        return false;
    }
    let Some(staging) = sys::scratch(plan.size, lim.align.max(16)) else {
        return false;
    };
    let copies: Vec<VkBufferImageCopy> = plan.levels.iter().map(|l| { let mut cp = l.copy; cp.bufferOffset += staging.off; cp }).collect();
    sys::full_barrier(cb);
    sys::cmd_copy_to_buffer(cb, im.img, staging.buf, &copies);
    let barrier = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT, dstAccessMask: VK_ACCESS_SHADER_READ_BIT, ..Default::default() };
    sys::cmd_barrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, &barrier);
    let buffers = [
        VkDescriptorBufferInfo { buffer: staging.buf, offset: staging.off, range: plan.size },
        VkDescriptorBufferInfo { buffer: dst, offset: plan.dst_base, range: plan.dst_bytes },
    ];
    let writes = [
        VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: 0, descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, pBufferInfo: &buffers[0], ..Default::default() },
        VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: 1, descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, pBufferInfo: &buffers[1], ..Default::default() },
    ];
    let (pipe, layout) = pipeline().unwrap();
    sys::bind_pipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    sys::push_descriptor_set(cb, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, &writes);
    for l in &plan.levels {
        sys::push_constants(cb, layout, 0, &l.geom);
        sys::dispatch(cb, (l.geom[7] + 63) / 64, 1, 1);
    }
    let n = TILE_LOGS.fetch_add(1, Ordering::Relaxed);
    if n < 16 || n & 255 == 0 {
        sys::log(&format!("block-linear write-back #{} serial {} {}x{} format {:#x} mips {:#x} at {:p}", n + 1, im.serial, im.w, im.h, im.d.format, levels, im.mem));
    }
    true
}

/// `vka_tex_b2t_mirror`'s skip: the first sixteen, each with its reason. false = the copy stands alone.
fn skip(im: *const Img, t: *const TexObj, level: u32, layer: u32, why: &str) -> bool {
    if SKIP_LOG.fetch_add(1, Ordering::Relaxed) < 16 {
        let serial = if im.is_null() { 0 } else { unsafe { (*im).serial } };
        let w = if im.is_null() { 0 } else { unsafe { (*im).w } };
        let h = if im.is_null() { 0 } else { unsafe { (*im).h } };
        let format = if t.is_null() { 0 } else { unsafe { (*t).d.format } };
        sys::log(&format!(
            "buffer -> texture copy into serial {serial} {w}x{h} format {format:#x} level {level} layer {layer}: not mirrored into its storage: {why}"
        ));
    }
    false
}

/// `vka_tex_b2t_mirror`: a buffer -> texture copy's source packed into the level's block-linear storage,
/// recorded at the copy's place in the queue. true = the storage was written, false = it was left (the copy
/// stands alone). `sbuf` / `soff`: the copy's source in the placed memory, `row`: its row stride in bytes,
/// `span`: the bytes it reads. The cache's lock is not held here; [`mirror`]'s opaque write takes it.
pub fn mirror(cb: VkCommandBuffer, im: *const Img, t: *const TexObj, level: u32, layer: u32, r: &CopyRegion, sbuf: VkBuffer, soff: u64, row: usize, span: usize) -> bool {
    if !sys::push_desc() {
        return skip(im, t, level, layer, "no push descriptors");
    }
    let (im_raw, t_raw) = (im, t);
    if im.is_null() || t.is_null() {
        return skip(im_raw, t_raw, level, layer, "no image or texture");
    }
    // SAFETY: im and t are non-null from here on.
    let im = unsafe { &*im_raw };
    let t = unsafe { &*t_raw };
    if !im.par.is_null() {
        return skip(im_raw, t_raw, level, layer, "a level child image");
    }
    if t.mem.is_null() || t.pool.is_null() {
        return skip(im_raw, t_raw, level, layer, &format!("no storage (mem {:p} pool {:p})", t.mem, t.pool));
    }
    if im.samples > 1 || im.f.kind >= 3 {
        return skip(im_raw, t_raw, level, layer, &format!("samples {}, format kind {}", im.samples, im.f.kind as i32));
    }
    let flags = t.d.flags as u32;
    if flags & (TEX_LINEAR | TEX_LINEAR_RT | TEX_SPARSE | TEX_COMPRESSIBLE | TEX_IMAGE) != 0 {
        return skip(im_raw, t_raw, level, layer, &format!("texture flags {flags:#x}"));
    }
    if t.d.target != TARGET_2D && t.d.target != TARGET_2D_ARRAY && t.d.target != TARGET_CUBEMAP && t.d.target != TARGET_CUBEMAP_ARRAY {
        return skip(im_raw, t_raw, level, layer, &format!("target {}", t.d.target));
    }
    if level >= t.d.levels {
        return skip(im_raw, t_raw, level, layer, &format!("level {} of {}", level, t.d.levels));
    }
    let mut pf = 0u32;
    let mut sparse = 0i32;
    let live = if im.pgen != 0 { sys::pool_live(im.pool, &mut pf, &mut sparse) } else { 0 };
    if im.pgen == 0 || live != im.pgen || sparse != 0 || pf & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) != 0 {
        return skip(im_raw, t_raw, level, layer, &format!("pool: image pgen {} live {} sparse {} pool flags {:#x}", im.pgen, live, sparse, pf));
    }
    let geom = deswizzle::geom(&t.d, level, layer);
    let (row_bytes, rows, slices, base, th, td, bpb) = match geom {
        Some(g) => (g.row_bytes, g.rows, g.slices, g.base, g.tile_h, g.tile_d, g.bpb),
        None => (0, 0, 0, 0, 0, 0, 0),
    };
    if geom.is_none() || td != 0 || slices != 1 || bpb != u32::from(im.f.bpb) || base % 4 != 0 || bpb == 0 {
        return skip(im_raw, t_raw, level, layer, &format!("geometry: rc {} td {} slices {} bpb {} (image {}) base {:#x}", if geom.is_none() { -1 } else { 0 }, td, slices, bpb, im.f.bpb, base));
    }
    let bw = i32::from(if im.f.bw != 0 { im.f.bw } else { 1 });
    let bh = i32::from(if im.f.bh != 0 { im.f.bh } else { 1 });
    let wb = ((r.width.wrapping_add(bw - 1) / bw) as u32) * bpb;
    let hb = (r.height.wrapping_add(bh - 1) / bh) as u32;
    if r.xoffset != 0 || r.yoffset != 0 || wb != row_bytes || hb != rows {
        // a part of the level: the shader packs whole levels only
        if PARTIAL_LOG.fetch_add(1, Ordering::Relaxed) < 16 {
            sys::log(&format!(
                "buffer -> texture copy into serial {} {}x{} format {:#x} level {} layer {}: a part of the level, not mirrored: region {},{} {}x{} ({} x {} blocks bytes/rows), the level {} bytes x {} rows, block {}x{}",
                im.serial, im.w, im.h, t.d.format, level, layer, r.xoffset, r.yoffset, r.width, r.height, wb, hb, row_bytes, rows, bw, bh
            ));
        }
        return false;
    }
    let gobs = level_gobs(&t.d, level);
    let bytes = u64::from(gobs) * u64::from((rows + (8u32 << th) - 1) >> (3 + th)) * u64::from(512u32 << th);
    let groups = (bytes / 4 + 63) / 64;
    if gobs == 0 {
        return skip(im_raw, t_raw, level, layer, "no GOBs");
    }
    if row % 4 != 0 || (row as u64) < u64::from(row_bytes) || row_bytes % 4 != 0 || soff % 4 != 0 {
        return skip(im_raw, t_raw, level, layer, &format!("source: row {} (level row {}), source offset {:#x}", row, row_bytes, soff));
    }
    if base + bytes > t.l.size {
        return skip(im_raw, t_raw, level, layer, &format!("level storage {:#x} + {:#x} beyond the texture's {:#x}", base, bytes, t.l.size));
    }
    if groups > u64::from(sys::max_workgroups_x()) {
        return skip(im_raw, t_raw, level, layer, &format!("{} workgroups, limit {}", groups, sys::max_workgroups_x()));
    }
    let Some((pipe, layout)) = pipeline() else {
        return skip(im_raw, t_raw, level, layer, "the block-linear pipeline was not made");
    };
    let align = sys::sb_offset_align();
    let mut dst = VkBuffer::NULL;
    let mut dst_off = 0u64;
    if sys::addr((t.mem as usize).wrapping_add(base as usize), bytes, &mut dst, &mut dst_off, std::ptr::null_mut()) == 0 {
        return skip(im_raw, t_raw, level, layer, &format!("the level storage {:p} + {:#x} ({:#x} bytes) is not in placed guest RAM", t.mem, base, bytes));
    }
    if dst_off % 4 != 0 {
        return skip(im_raw, t_raw, level, layer, &format!("storage offset {:#x} not 4-byte aligned", dst_off));
    }
    let dst_base = dst_off / align * align;
    let dst_bytes = dst_off - dst_base + bytes;
    let src_base = soff / align * align;
    let src_bytes = soff - src_base + span as u64;
    if dst_bytes > u64::from(sys::sb_range()) || src_bytes > u64::from(sys::sb_range()) {
        return skip(im_raw, t_raw, level, layer, &format!("storage range {:#x} / source range {:#x} over the limit {:#x}", dst_bytes, src_bytes, sys::sb_range()));
    }
    sys::full_barrier(cb); // the source: written by the transfers before it; the storage: read by the copies before it
    let buffers = [
        VkDescriptorBufferInfo { buffer: sbuf, offset: src_base, range: src_bytes },
        VkDescriptorBufferInfo { buffer: dst, offset: dst_base, range: dst_bytes },
    ];
    let writes = [
        VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: 0, descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, pBufferInfo: &buffers[0], ..Default::default() },
        VkWriteDescriptorSet { sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, dstBinding: 1, descriptorCount: 1, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, pBufferInfo: &buffers[1], ..Default::default() },
    ];
    let switch2 = nvn_gob_switch2.load(Ordering::Relaxed) as u32;
    let g = [((soff - src_base) / 4) as u32, ((dst_off - dst_base) / 4) as u32, row_bytes, (row / 4) as u32, rows, gobs, th, (bytes / 4) as u32, switch2];
    sys::bind_pipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    sys::push_descriptor_set(cb, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, &writes);
    sys::push_constants(cb, layout, 0, &g);
    sys::dispatch(cb, groups as u32, 1, 1);
    // recorded between the game's dispatches, so their last compute push is no longer what is bound
    sys::dyn_invalidate();
    sys::full_barrier(cb); // later copies and reads of the storage see it
    // other images over the range are uploaded again once the write is done
    let dst_gw = (t.mem as u64).wrapping_add(base);
    sys::tbuf_wrote(dst_gw, bytes);
    {
        let mut c = cache::lock();
        c.gw.add(gwlog::Kind::Opaque, dst_gw, bytes, 0, 0, None);
    }
    let n = MIRROR_LOGS.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n & 1023 == 0 {
        sys::log(&format!(
            "buffer -> texture copy #{} into serial {} {}x{} format {:#x} level {} layer {}: mirrored into its block-linear storage {:p}+{:#x} ({:#x} bytes)",
            n + 1, im.serial, im.w, im.h, im.d.format, level, layer, t.mem, base, bytes
        ));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::{layout, TexDesc, TARGET_3D};
    use crate::gfx::vka::tex::Fmt;

    /// One test at a time: the pipeline, the stand-ins and the log are process-wide.
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    /// Reset the pipeline so a test starts as the C's statics do.
    pub(crate) fn reset_pipe() {
        *PIPE.lock().unwrap_or_else(|e| e.into_inner()) = Pipe { pipe: VkPipeline::NULL, layout: VkPipelineLayout::NULL, attempted: false };
    }

    /// A 256x128 RGBA8 with 3 mips: the texture the plan test works out by hand.
    fn rgba8() -> Img {
        let mut im: Img = unsafe { std::mem::zeroed() };
        im.d = TexDesc { target: TARGET_2D, format: 0x25, flags: 0, samples: 0, width: 256, height: 128, depth: 1, levels: 3, stride: 0, pkg_block_h: 0 };
        im.L = layout(&im.d);
        im.f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        im.w = 256;
        im.h = 128;
        im.levels = 3;
        im.layers = 1;
        im.samples = 1;
        im
    }

    fn lim() -> Limits {
        Limits { align: 256, sb_range: u32::MAX, wg_x: 1 << 16 }
    }

    /// The plan for all three mips, worked out by hand from `nvn_deswizzle_geom`: level 0 at base 0 with
    /// 16 GOB columns, level 1 at 131072 with 8, level 2 at 163840 with 4; the staging block 172032 bytes.
    #[test]
    fn the_plan_is_the_hand_worked_one() {
        let im = rgba8();
        let p = plan(&im, 0b111, &lim(), 0).unwrap();
        assert_eq!(p.size, 172032);
        assert_eq!(p.dst_base, 0);
        assert_eq!(p.dst_bytes, 172032);
        assert_eq!(p.levels.len(), 3);
        // level 0: 1024-byte rows, 128 rows, 16 GOBs, 32768 words
        assert_eq!(p.levels[0].geom, [0, 0, 1024, 256, 128, 16, 4, 32768, 1]);
        assert_eq!(p.levels[0].copy.bufferOffset, 0);
        assert_eq!(p.levels[0].copy.bufferRowLength, 256);
        assert_eq!(p.levels[0].copy.imageExtent.width, 256);
        assert_eq!(p.levels[0].copy.imageExtent.height, 128);
        // level 1: at 131072, 512-byte rows, 64 rows, 8 GOBs
        assert_eq!(p.levels[1].geom, [32768, 32768, 512, 128, 64, 8, 3, 8192, 1]);
        assert_eq!(p.levels[1].copy.bufferOffset, 131072);
        // level 2: at 163840, 256-byte rows, 32 rows, 4 GOBs
        assert_eq!(p.levels[2].geom, [40960, 40960, 256, 64, 32, 4, 2, 2048, 1]);
        assert_eq!(p.levels[2].copy.bufferOffset, 163840);
    }

    /// Only the marked levels are planned, and one refused level refuses the whole pass.
    #[test]
    fn one_level_refuses_the_whole_pass() {
        let im = rgba8();
        // only level 1: one copy, at the staging block's start
        let p = plan(&im, 0b010, &lim(), 0).unwrap();
        assert_eq!(p.levels.len(), 1);
        assert_eq!(p.levels[0].copy.bufferOffset, 0);
        // a level past the texture's mips is skipped, not refused
        assert!(plan(&im, 0b1000, &lim(), 0).unwrap().levels.is_empty());
    }

    /// Each refusal of the level loop.
    #[test]
    fn the_refusals() {
        let l = lim();
        // past the storage: the level's bytes run past L.size
        let mut im = rgba8();
        im.L.size = 1000;
        assert!(plan(&im, 0b111, &l, 0).is_none());
        // too many groups: the workgroup limit is zero
        let im = rgba8();
        assert!(plan(&im, 0b111, &Limits { wg_x: 0, ..l }, 0).is_none());
        // another bpb: the image's bytes per block is not the format's
        let mut im = rgba8();
        im.f.bpb = 8;
        assert!(plan(&im, 0b111, &l, 0).is_none());
        // a 3D level: slices and tile depth are not one and zero
        let mut im: Img = unsafe { std::mem::zeroed() };
        im.d = TexDesc { target: TARGET_3D, format: 0x25, flags: 0, samples: 0, width: 32, height: 32, depth: 32, levels: 1, stride: 0, pkg_block_h: 0 };
        im.L = layout(&im.d);
        im.f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        im.w = 32;
        im.h = 32;
        im.levels = 1;
        im.layers = 1;
        im.samples = 1;
        assert!(plan(&im, 0b1, &l, 0).is_none());
    }

    /// The kind question: the pool's answer comes before the flags', and a tracked image counts.
    #[test]
    fn the_kind_question() {
        let _g = guard();
        let mut im = rgba8();
        im.mem = 0x1000 as *const u8;
        im.track = 1;
        im.pgen = 7;
        sys::set_make(|m| {
            m.pool = 7;
            m.pool_flags = 0;
            m.pool_sparse = false;
        });
        assert!(kind(&im));
        // the pool is another generation now
        sys::set_make(|m| m.pool = 8);
        assert!(!kind(&im));
        // a sparse pool
        sys::set_make(|m| {
            m.pool = 7;
            m.pool_sparse = true;
        });
        assert!(!kind(&im));
        // a CPU-no-access pool
        sys::set_make(|m| {
            m.pool = 7;
            m.pool_sparse = false;
            m.pool_flags = 0x1;
        });
        assert!(!kind(&im));
        // not tracked, not the rule's
        sys::set_make(|m| {
            m.pool = 7;
            m.pool_flags = 0;
        });
        im.track = 0;
        assert!(!kind(&im));
        im.tf_key = 1;
        assert!(kind(&im));
    }

    /// The pipeline is made once. Each of its four failure steps destroys what it made and is not retried.
    #[test]
    fn the_pipeline_fails_at_each_step_and_is_not_tried_again() {
        let _g = guard();
        // the set layout fails: nothing was made to destroy
        reset_pipe();
        sys::set_make(|m| {
            m.desc_r = vec![VK_ERROR_INITIALIZATION_FAILED];
            m.create_r.clear();
        });
        assert!(pipeline().is_none());
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["dsl"]);
        assert!(pipeline().is_none()); // not tried again
        assert!(sys::take().0.is_empty());

        // the pipeline layout fails: the set layout is destroyed after it was asked for
        reset_pipe();
        sys::set_make(|m| {
            m.desc_r = vec![VK_SUCCESS];
            m.create_r = vec![VK_ERROR_INITIALIZATION_FAILED];
        });
        assert!(pipeline().is_none());
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["dsl", "play", "dslfree"]);
        assert!(pipeline().is_none());
        assert!(sys::take().0.is_empty());

        // the shader module fails: the layout is destroyed and nulled
        reset_pipe();
        sys::set_make(|m| {
            m.desc_r = vec![VK_SUCCESS];
            m.create_r = vec![VK_SUCCESS, VK_ERROR_INITIALIZATION_FAILED];
        });
        assert!(pipeline().is_none());
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["dsl", "play", "dslfree", "smod", "playfree"]);
        assert!(pipeline().is_none());
        assert!(sys::take().0.is_empty());

        // the compute pipelines fail: the module and the layout are destroyed
        reset_pipe();
        sys::set_make(|m| {
            m.desc_r = vec![VK_SUCCESS];
            m.create_r = vec![VK_SUCCESS, VK_SUCCESS, VK_ERROR_INITIALIZATION_FAILED];
        });
        assert!(pipeline().is_none());
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["dsl", "play", "dslfree", "smod", "cpipe", "smodfree", "playfree"]);
        assert!(pipeline().is_none());
        assert!(sys::take().0.is_empty());

        // it succeeds: the handles are there, and the second call does not remake it
        reset_pipe();
        sys::set_make(|m| {
            m.desc_r = vec![VK_SUCCESS];
            m.create_r = vec![VK_SUCCESS, VK_SUCCESS, VK_SUCCESS];
        });
        let (pipe, layout) = pipeline().unwrap();
        assert!(!pipe.is_null() && !layout.is_null());
        let ev = sys::take().0;
        // the module is destroyed after the pipelines were asked for, whether they succeeded or not
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), vec!["dsl", "play", "dslfree", "smod", "cpipe", "smodfree"]);
        let again = pipeline().unwrap();
        assert_eq!(again, (pipe, layout));
        assert!(sys::take().0.is_empty());
    }
}