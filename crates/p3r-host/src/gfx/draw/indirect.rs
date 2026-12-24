//! The draw itself: direct, indexed, indirect and counted, with the multi-draws made whole on the GPU
//! or one record at a time, quads and line loops made into indexed draws, and 8-bit indices widened.

use super::dynst::{DynCmd, Ib};
use super::fmt::topology;
use super::unplaced::{hex, Cause, Kind, COUNTS};
use super::vin::read_indices;
use crate::gfx::nvn::rec::{Draw, DrawIdx};
use crate::gfx::shader::types::Span;
use crate::gfx::vk::*;
use crate::{draw_skip, draw_skip_device, draw_skip_unplaced, vlog, vred_once};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// `NVNindexType`.
const INDEX_UNSIGNED_BYTE: i32 = 0;
const INDEX_UNSIGNED_SHORT: i32 = 1;
/// Bytes of the indirect records.
const ARRAYS_RECORD: u32 = 16;
const ELEMENTS_RECORD: u32 = 20;
/// The expansion of a quad's four vertices into two triangles.
const QUAD: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// `expand` of [`topology`].
const EXPAND_QUADS: i32 = 1;

/// The draw record: arrays or elements.
#[derive(Clone, Copy)]
pub enum Call {
    Arrays(Draw),
    Elements(DrawIdx),
}

impl Call {
    pub fn prim(&self) -> i32 {
        match self {
            Call::Arrays(d) => d.prim,
            Call::Elements(d) => d.prim,
        }
    }

    pub fn count(&self) -> i32 {
        match self {
            Call::Arrays(d) => d.count,
            Call::Elements(d) => d.count,
        }
    }

    /// Instances of a direct record: 0 counts as 1.
    pub fn instances(&self) -> u32 {
        let n = match self {
            Call::Arrays(d) => d.instances,
            Call::Elements(d) => d.instances,
        };
        if n > 0 {
            n as u32
        } else {
            1
        }
    }

    pub fn base_instance(&self) -> u32 {
        match self {
            Call::Arrays(d) => d.base_instance as u32,
            Call::Elements(d) => d.base_instance as u32,
        }
    }

    pub fn ind(&self) -> u64 {
        match self {
            Call::Arrays(d) => d.ind,
            Call::Elements(d) => d.ind,
        }
    }

    pub fn mdi_cnt(&self) -> u64 {
        match self {
            Call::Arrays(d) => d.mdi_cnt,
            Call::Elements(d) => d.mdi_cnt,
        }
    }

    fn mdi(&self) -> (i32, u32, u32) {
        match self {
            Call::Arrays(d) => (d.mdi_i, u32::from(d.mdi_n), u32::from(d.mdi_stride)),
            Call::Elements(d) => (d.mdi_i, u32::from(d.mdi_n), u32::from(d.mdi_stride)),
        }
    }

    pub fn indexed(&self) -> bool {
        matches!(self, Call::Elements(_))
    }

    /// The index type of an indexed draw.
    pub fn itype(&self) -> Option<i32> {
        match self {
            Call::Arrays(_) => None,
            Call::Elements(d) => Some(d.itype),
        }
    }

    /// A direct record with no vertices: nothing is drawn and nothing counted.
    pub fn empty(&self) -> bool {
        self.ind() == 0 && self.count() <= 0
    }

    /// The index type when it is none of NVN's three.
    pub fn unknown_index_type(&self) -> Option<i32> {
        self.itype().filter(|&t| t as u32 > 2)
    }
}

// ---------- The byte ranges a draw consumes (`vka_draw_range.h`) ----------

/// The bytes of the index binding: a direct draw starts at index 0 of it and needs all of its indices;
/// for an indirect one the first index and the count are the GPU's, so every whole index mapped is bound.
/// 0: not enough is mapped.
pub fn index_span(mapped: u64, width: u32, count: u32, indirect: bool) -> u64 {
    let bytes = u64::from(count) * u64::from(width);
    if indirect {
        mapped & !u64::from(width.wrapping_sub(1))
    } else if bytes <= mapped {
        bytes
    } else {
        0
    }
}

/// The bytes `n` indirect records `stride` apart are read from.
pub fn arg_span(n: u32, stride: u32, record: u32) -> u64 {
    if n != 0 {
        u64::from(n - 1) * u64::from(stride) + u64::from(record)
    } else {
        0
    }
}

/// The indices of an expanded draw of `count` elements (`expand` 1: quads, else a line loop); 0: none,
/// or more than a Vulkan draw can name.
pub fn expanded_count(expand: i32, count: u32) -> u32 {
    let n = if expand == EXPAND_QUADS { u64::from(count / 4) * 6 } else { u64::from(count) + 1 };
    if count != 0 {
        u32::try_from(n).unwrap_or(0)
    } else {
        0
    }
}

// ---------- Multi-draws ----------

/// What the device offers a counted multi-draw.
#[derive(Clone, Copy)]
pub struct Caps {
    /// `drawIndirectCount`.
    pub draw_count: bool,
    /// `maxDrawIndirectCount`.
    pub max_count: u32,
    pub has_arrays: bool,
    pub has_elements: bool,
}

/// `vka_mdi_gpu`: the whole multi-draw can be one native call that reads its count on the GPU. An
/// expanded primitive reads one record a replay draw, so it cannot.
pub fn mdi_gpu(indexed: bool, prim: i32, n: u32, stride: u32, c: Caps) -> bool {
    if topology(prim).1 != 0 || !c.draw_count {
        return false;
    }
    let record = if indexed { ELEMENTS_RECORD } else { ARRAYS_RECORD };
    if n == 0 || stride < record || stride & 3 != 0 || n > c.max_count {
        return false;
    }
    if indexed {
        c.has_elements
    } else {
        c.has_arrays
    }
}

/// A multi-draw made whole: `n` records `stride` apart, its count at `count_addr`. `n` 0: the draw
/// is not one.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Multi {
    pub count_addr: u64,
    pub n: u32,
    pub stride: u32,
}

/// What a draw record of an indirect-count multi-draw does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Start {
    Go(Multi),
    /// A later record of a multi-draw made whole at its first: the draw returns, nothing is counted.
    Later,
    /// The count the CPU reads now does not reach this record: the draw returns, nothing is counted,
    /// and the caller says so in the draw log.
    PastCount,
}

/// The multi-draw step. `read` is the CPU's read of guest memory with the deferred updates over it.
pub fn mdi_start(call: &Call, caps: Caps, read: impl FnOnce(u64, &mut [u8]) -> bool) -> Start {
    let count_addr = call.mdi_cnt();
    let (i, n, stride) = call.mdi();
    if count_addr == 0 {
        return Start::Go(Multi::default());
    }
    if mdi_gpu(call.indexed(), call.prim(), n, stride, caps) {
        if i != 0 {
            return Start::Later;
        }
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            vlog!("indirect-count multi-draws: each made whole at its first record, its count read by the GPU (vkCmdDraw*IndirectCount; DM_VK_MDI_GPU=0: read on the CPU at replay)");
        }
        return Start::Go(Multi { count_addr, n, stride });
    }
    let mut count = [0u8; 4];
    if !read(count_addr, &mut count) || i as u32 >= u32::from_le_bytes(count) {
        return Start::PastCount;
    }
    vred_once!("indirect-count multi-draws read their count on the CPU at replay (no native multi-draw for the topology, device, stride or settings)");
    Start::Go(Multi::default())
}

// ---------- The calls ----------

pub trait Api {
    /// The CPU's read of guest memory, with the deferred updates over it.
    fn cpu_read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// How many bytes from `addr`, at most `len`, lie in one buffer (0: not placed).
    fn addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, VkDeviceSize);
    fn scratch(&mut self, n: u64, align: u64) -> Option<Span>;
    fn draw(&mut self, vertices: u32, instances: u32, first: u32, base_instance: u32);
    fn draw_indexed(&mut self, indices: u32, instances: u32, vertex_offset: i32, base_instance: u32);
    fn draw_indirect(&mut self, b: VkBuffer, o: u64, stride: u32);
    fn draw_indexed_indirect(&mut self, b: VkBuffer, o: u64, stride: u32);
    fn draw_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, max: u32, stride: u32);
    fn draw_indexed_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, max: u32, stride: u32);
}

/// `vka_gpu_addr`: all `len` bytes lie in one buffer.
fn placed(api: &mut impl Api, addr: u64, len: u64) -> Option<(VkBuffer, VkDeviceSize)> {
    let (run, b, o) = api.addr_run(addr, len);
    (len != 0 && run == len).then_some((b, o))
}

/// The multi-draw's records and its count, each in one buffer and 4-byte aligned.
#[allow(clippy::type_complexity)]
fn mdi_ranges(api: &mut impl Api, ind: u64, m: Multi, record: u32) -> Option<((VkBuffer, u64), (VkBuffer, u64))> {
    let rec = placed(api, ind, arg_span(m.n, m.stride, record)).filter(|r| r.1 & 3 == 0)?;
    let cnt = placed(api, m.count_addr, 4).filter(|r| r.1 & 3 == 0)?;
    Some((rec, cnt))
}

/// The records or the count are not in one buffer: the count as the CPU reads it now, a draw a record.
fn mdi_cpu(api: &mut impl Api, indexed: bool, ind: u64, m: Multi) {
    let mut c = [0u8; 4];
    if !api.cpu_read(m.count_addr, &mut c) {
        return;
    }
    vred_once!("indirect-count multi-draw whose records or count are not one buffer range each: its count read on the CPU at replay");
    let record = if indexed { ELEMENTS_RECORD } else { ARRAYS_RECORD };
    for i in 0..u32::from_le_bytes(c).min(m.n) {
        let at = ind.wrapping_add(u64::from(i) * u64::from(m.stride));
        let Some((b, o)) = placed(api, at, u64::from(record)).filter(|r| r.1 & 3 == 0) else { continue };
        if indexed {
            api.draw_indexed_indirect(b, o, record);
        } else {
            api.draw_indirect(b, o, record);
        }
    }
}

/// Quads and line loops drawn indirectly: their indices are made on the CPU, so the record is read
/// there too (one the GPU writes in this submission reads stale). `call` becomes the direct draw of that
/// record; the answer is its instance count. `None`: the draw returns (a record that cannot be read or
/// overflows is counted here; one that draws nothing is not).
pub fn expand_indirect(api: &mut impl Api, call: &mut Call) -> Option<u32> {
    let ind = call.ind();
    let mut raw = [0u8; 20];
    let n = if call.indexed() { ELEMENTS_RECORD } else { ARRAYS_RECORD } as usize;
    if !api.cpu_read(ind, &mut raw[..n]) {
        draw_skip!("indirect draw of quads or a line loop: its record at {} is not readable: skipped", hex(ind));
        return None;
    }
    let r: [u32; 5] = std::array::from_fn(|i| u32::from_le_bytes([raw[4 * i], raw[4 * i + 1], raw[4 * i + 2], raw[4 * i + 3]]));
    if r[0] == 0 || r[1] == 0 {
        return None; // indirect arguments have no implicit instance
    }
    vred_once!("indirect draws of quads or a line loop read their record on the CPU at replay (first: {} vertices, {} instances)", r[0], r[1]);
    match call {
        Call::Arrays(d) => {
            d.count = r[0] as i32;
            d.instances = r[1] as i32;
            d.first = r[2] as i32;
            d.base_instance = r[3] as i32;
            d.ind = 0;
        }
        Call::Elements(d) => {
            let first_byte = u64::from(r[2]) << d.itype;
            let Some(ibuf) = d.ibuf.checked_add(first_byte) else {
                draw_skip!("expanded indirect draw's first index overflows its guest address");
                return None;
            };
            d.count = r[0] as i32;
            d.instances = r[1] as i32;
            d.ibuf = ibuf;
            d.base_vertex = r[3] as i32;
            d.base_instance = r[4] as i32;
            d.ind = 0;
        }
    }
    Some(r[1])
}

/// What the draw step takes beside the record.
pub struct Issue {
    /// `expand` of the topology.
    pub expand: i32,
    pub instances: u32,
    pub base_instance: u32,
    pub multi: Multi,
    /// Primitive restart is on.
    pub restart: bool,
    /// The device has 8-bit indices.
    pub idx8: bool,
}

fn scratch_u32<'a>(s: &Span, n: usize) -> &'a mut [u32] {
    // SAFETY: a scratch block of at least 4 * n mapped bytes, 4-aligned, that nothing else holds.
    unsafe { std::slice::from_raw_parts_mut(s.ptr.cast::<u32>(), n) }
}

/// Records the draw and counts it. False: nothing was recorded (a skip is counted here; a draw with
/// nothing to draw is not).
pub fn issue(api: &mut impl Api, ib: &mut Ib, cmd: &mut impl DynCmd, call: &Call, s: &Issue) -> bool {
    let done = if s.expand != 0 { expanded(api, ib, cmd, call, s) } else { plain(api, ib, cmd, call, s) };
    if done {
        COUNTS.draw();
    }
    done
}

fn expanded(api: &mut impl Api, ib: &mut Ib, cmd: &mut impl DynCmd, call: &Call, s: &Issue) -> bool {
    let count = call.count() as u32;
    let nout = expanded_count(s.expand, count);
    if nout == 0 {
        if s.expand != EXPAND_QUADS || count >= 4 {
            draw_skip!("expanded draw of {count} elements exceeds the Vulkan index count");
        }
        return false;
    }
    let mut src = None;
    if let Call::Elements(di) = call {
        src = read_indices(di.ibuf, di.itype, count, |a, out| api.cpu_read(a, out));
        if src.is_none() {
            draw_skip!("indices at {} are not readable: the draw is skipped", hex(di.ibuf));
            return false;
        }
    }
    let Some(span) = api.scratch(4 * u64::from(nout), 4) else { return false };
    let (base, vertex_offset) = match call {
        Call::Arrays(dw) => (dw.first as u32, 0),
        Call::Elements(di) => (0, di.base_vertex),
    };
    let ix = |i: u32| src.as_ref().map_or_else(|| base.wrapping_add(i), |v| v[i as usize]);
    let out = scratch_u32(&span, nout as usize);
    if s.expand == EXPAND_QUADS {
        for q in 0..count / 4 {
            for (j, t) in QUAD.iter().enumerate() {
                out[6 * q as usize + j] = ix(4 * q + t);
            }
        }
    } else {
        for i in 0..count {
            out[i as usize] = ix(i);
        }
        out[count as usize] = ix(0);
    }
    ib.bind(cmd, span.buf, span.off, 4 * u64::from(nout), VK_INDEX_TYPE_UINT32);
    api.draw_indexed(nout, s.instances, vertex_offset, s.base_instance);
    true
}

fn plain(api: &mut impl Api, ib: &mut Ib, cmd: &mut impl DynCmd, call: &Call, s: &Issue) -> bool {
    let ind = call.ind();
    let m = s.multi;
    let di = match call {
        Call::Arrays(dw) => {
            if ind == 0 {
                api.draw(dw.count as u32, s.instances, dw.first as u32, s.base_instance);
                return true;
            }
            vred_once!("indirect draws: outside vertex shaders, the driver segment's base instance (c0 + 0x644) reads the record's, not the GPU's");
            if m.n != 0 {
                match mdi_ranges(api, ind, m, ARRAYS_RECORD) {
                    Some((r, c)) => api.draw_indirect_count(r.0, r.1, c.0, c.1, m.n, m.stride),
                    None => mdi_cpu(api, false, ind, m),
                }
            } else {
                let Some((b, o)) = placed(api, ind, u64::from(ARRAYS_RECORD)).filter(|r| r.1 & 3 == 0) else {
                    draw_skip_unplaced!(Kind::Indirect, ind, "indirect draw arguments at {} are not in placed guest RAM: skipped", hex(ind));
                    return false;
                };
                api.draw_indirect(b, o, ARRAYS_RECORD);
            }
            return true;
        }
        Call::Elements(di) => di,
    };
    let mut itype = match di.itype {
        INDEX_UNSIGNED_BYTE => VK_INDEX_TYPE_UINT8,
        INDEX_UNSIGNED_SHORT => VK_INDEX_TYPE_UINT16,
        _ => VK_INDEX_TYPE_UINT32,
    };
    let width: u32 = match di.itype {
        INDEX_UNSIGNED_BYTE => 1,
        INDEX_UNSIGNED_SHORT => 2,
        _ => 4,
    };
    let count = di.count as u32;
    let buf;
    let off;
    let mut bytes = u64::from(width) * u64::from(count);
    if itype == VK_INDEX_TYPE_UINT8 && !s.idx8 {
        // widened on the CPU
        if ind != 0 {
            draw_skip_device!(Cause::Feature, "an indirect draw of 8-bit indices on a device without them: skipped");
            return false;
        }
        let src = read_indices(di.ibuf, INDEX_UNSIGNED_BYTE, count, |a, out| api.cpu_read(a, out));
        let made = src.and_then(|src| api.scratch(2 * u64::from(count) + 4, 4).map(|span| (src, span)));
        let Some((src, span)) = made else {
            draw_skip!("8-bit indices at {} not readable: skipped", hex(di.ibuf));
            return false;
        };
        for (i, v) in src.iter().enumerate() {
            // SAFETY: the block holds 2 * count bytes and more.
            unsafe { span.ptr.cast::<u16>().add(i).write_unaligned(*v as u16) };
        }
        buf = span.buf;
        off = span.off;
        itype = VK_INDEX_TYPE_UINT16;
        bytes = 2 * u64::from(count);
        if s.restart {
            vred_once!("primitive restart with widened 8-bit indices");
        }
    } else {
        let (run, b, o) = api.addr_run(di.ibuf, if ind != 0 { u64::MAX } else { bytes });
        buf = b;
        off = o;
        bytes = index_span(run, width, count, ind != 0);
        if bytes == 0 || off % u64::from(width) != 0 {
            draw_skip_unplaced!(Kind::Index, di.ibuf, "index buffer at {} has no aligned, fully placed index range: skipped", hex(di.ibuf));
            return false;
        }
    }
    ib.bind(cmd, buf, off, bytes, itype);
    if ind == 0 {
        api.draw_indexed(count, s.instances, di.base_vertex, s.base_instance);
    } else if m.n != 0 {
        match mdi_ranges(api, ind, m, ELEMENTS_RECORD) {
            Some((r, c)) => api.draw_indexed_indirect_count(r.0, r.1, c.0, c.1, m.n, m.stride),
            None => mdi_cpu(api, true, ind, m),
        }
    } else {
        let Some((b, o)) = placed(api, ind, u64::from(ELEMENTS_RECORD)).filter(|r| r.1 & 3 == 0) else {
            draw_skip_unplaced!(Kind::Indirect, ind, "indirect draw arguments at {} are not in placed guest RAM: skipped", hex(ind));
            return false;
        };
        api.draw_indexed_indirect(b, o, ELEMENTS_RECORD);
    }
    true
}

/// The real calls, into the command buffer being recorded.
#[cfg(all(target_os = "android", not(test)))]
pub struct Live<'a> {
    pub cb: VkCommandBuffer,
    /// The deferred updates of the open pass (`Draw::ub`).
    pub q: &'a super::ubq::Ubq,
}

#[cfg(all(target_os = "android", not(test)))]
mod live {
    use super::{Api, Live};
    use crate::gfx::draw::guest;
    use crate::gfx::shader::types::Span;
    use crate::gfx::vka;
    use crate::gfx::vk::*;

    impl Api for Live<'_> {
        fn cpu_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            guest::cpu_read(&mut guest::live::Host { cb: self.cb }, self.q, addr, out)
        }

        fn addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, VkDeviceSize) {
            let (mut b, mut o) = (VkBuffer::NULL, 0);
            // SAFETY: both out parameters are locals.
            let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, len, &mut b, &mut o) };
            (k, b, o)
        }

        fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
            crate::gfx::tex::sys::scratch(n, align)
        }

        fn draw(&mut self, vertices: u32, instances: u32, first: u32, base_instance: u32) {
            // SAFETY (all calls below): the command buffer is being recorded, inside the pass, with the
            // draw's pipeline, sets and buffers bound.
            unsafe { vka::vkCmdDraw(self.cb, vertices, instances, first, base_instance) };
        }

        fn draw_indexed(&mut self, indices: u32, instances: u32, vertex_offset: i32, base_instance: u32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdDrawIndexed(self.cb, indices, instances, 0, vertex_offset, base_instance) };
        }

        fn draw_indirect(&mut self, b: VkBuffer, o: u64, stride: u32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdDrawIndirect(self.cb, b, o, 1, stride) };
        }

        fn draw_indexed_indirect(&mut self, b: VkBuffer, o: u64, stride: u32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdDrawIndexedIndirect(self.cb, b, o, 1, stride) };
        }

        fn draw_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, max: u32, stride: u32) {
            // SAFETY: as above; the caller saw the function loaded.
            unsafe { vka::vkCmdDrawIndirectCount(self.cb, b, o, cb, co, max, stride) };
        }

        fn draw_indexed_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, max: u32, stride: u32) {
            // SAFETY: as above.
            unsafe { vka::vkCmdDrawIndexedIndirectCount(self.cb, b, o, cb, co, max, stride) };
        }
    }
}

#[cfg(test)]
mod tests;
