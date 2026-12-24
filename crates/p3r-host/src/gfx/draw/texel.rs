//! Buffer textures bound as texel buffers: where a binding's bytes are read from (the guest memory in
//! place, a copy of the CPU's bytes kept for the submission, a copy the GPU makes before a dispatch), and
//! which image a buffer texture read through an image binding reads. All of it is the replay thread's.

use super::ubq::Ubq;
use super::unplaced::hex;
use super::watch::Watch;
use crate::gfx::bind::Res;
use crate::gfx::shader::types::Span;
use crate::gfx::tbuf::rules::{self, Memo, Path};
use crate::gfx::tbuf::shape::Shape;
use crate::gfx::vk::*;
use crate::{vlog, vred, vred_once};

/// The submission's copies: places, and the most of them used.
pub const TBC_CAP: usize = 1024;
pub const TBC_MAX: u32 = 768;
/// The views in place.
pub const TBV_CAP: usize = 2048;
pub const TBV_MAX: u32 = 1792;

// DMSH_VK_DIM_*, DMSH_VK_BF_*, VKA_RF_DYN
const DIM_MASK: u8 = 7;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;
const BF_RW_ATOMIC: u8 = 1 | 2;
const RF_DYN: u8 = 0x80;

/// What the module needs of a texel format.
#[derive(Clone, Copy)]
pub struct TexelFmt {
    pub bw: u8,
    pub bh: u8,
    pub kind: u8,
    pub bpb: u8,
}

/// The device's limits.
#[derive(Clone, Copy)]
pub struct Limits {
    pub align: u64,
    pub max_elems: u32,
    pub max_2d: u32,
}

/// The driver's and the rest of the host's part.
pub trait Api {
    /// `vka_tex_id_tbuf_rec`: address, bytes, view format and texel size.
    fn tbuf_rec(&mut self, tid: i32, want: i32, storage: bool) -> Option<(u64, u64, VkFormat, u32)>;
    /// `vka_tex_id_desc`, as much as 320 bytes hold.
    fn desc(&mut self, tid: i32) -> String;
    /// `vka_tex_id_buffer`: address, elements and NVN format.
    fn buffer(&mut self, tid: i32) -> Option<(u64, u32, i32)>;
    fn fmt(&mut self, nvn_format: i32) -> Option<TexelFmt>;
    fn limits(&mut self) -> Limits;
    /// `vka_gpu_addr_run`: (bytes in one buffer, the buffer, the offset).
    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize);
    fn tbuf_pending(&mut self, addr: u64, n: u64) -> bool;
    fn gw_seq(&mut self) -> u64;
    fn gw_since(&mut self, addr: u64, n: u64, seq: u64) -> bool;
    fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    fn gw_tbuf(&mut self, addr: u64, n: u64);
    fn mem_gen(&mut self) -> u64;
    fn fence_last(&mut self) -> u64;
    fn frame(&mut self) -> u64;
    fn scratch(&mut self, n: u64, align: u64) -> Option<Span>;
    fn create_view(&mut self, buf: VkBuffer, fmt: VkFormat, off: u64, range: u64) -> Option<VkBufferView>;
    /// The view goes once `fence` is done.
    fn destroy_view_after(&mut self, fence: u64, v: VkBufferView);
    /// `vka_barrier`.
    fn barrier(&mut self, cb: VkCommandBuffer);
    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, region: VkBufferCopy);
    /// `vka_disp_settle` (target 8): the barrier owed after the dispatches recorded before.
    fn disp_settle(&mut self, cb: VkCommandBuffer);
    fn dirty_now(&mut self) -> u64;
    fn dirty_protect(&mut self, addr: u64, n: u64);
    fn dirty_since(&mut self, addr: u64, n: u64, stamp: u64) -> bool;
    /// `vka_tbuf_pending`, `vka_tbuf_refresh`, whether `vka_tbuf_image_view` has one, and
    /// `vka_tex_id_view` (sampled).
    fn img_pending(&mut self, tid: i32, dim: u8) -> bool;
    fn img_refresh(&mut self, tid: i32, dim: u8, cb: VkCommandBuffer);
    fn img_view(&mut self, tid: i32, dim: u8) -> bool;
    fn id_view(&mut self, tid: i32, cb: VkCommandBuffer, dim: u8);
}

/// The binding's surroundings.
pub struct Ctx<'a> {
    pub cb: VkCommandBuffer,
    /// The submissions recorded so far ([`super::Draw::tbs_sub`]).
    pub tbs_sub: u64,
    /// The inline updates deferred in the open pass.
    pub ub: &'a Ubq,
}

#[derive(Clone, Copy)]
struct Copied {
    addr: u64,
    n: u64,
    /// The submission it was made in.
    sub: u64,
    seq: u64,
    f: VkFormat,
    v: VkBufferView,
}

#[derive(Clone, Copy)]
struct InPlace {
    b: VkBuffer,
    off: u64,
    range: u64,
    f: VkFormat,
    v: VkBufferView,
}

const NO_COPY: Copied = Copied { addr: 0, n: 0, sub: 0, seq: 0, f: 0, v: VkBufferView::NULL };
const NO_VIEW: InPlace = InPlace { b: VkBuffer::NULL, off: 0, range: 0, f: 0, v: VkBufferView::NULL };

/// The counts of the statistics line.
#[derive(Clone, Copy, Default)]
struct Counts {
    copies: u64,
    hits: u64,
    bytes: u64,
    made: u64,
    restarts: u64,
}

/// The one field of [`super::Draw`] for all of this.
pub struct Texel {
    pub watch: Watch,
    copies: Vec<Copied>,
    copy_n: u32,
    copy_gen: u64,
    views: Vec<InPlace>,
    view_n: u32,
    view_gen: u64,
    counts: Counts,
    /// The counts and the bindings in place at the last statistics line.
    last: (Counts, u64),
    /// A dispatch's bindings are being resolved: no pass is open, so a copy can be recorded.
    disp: bool,
    /// Copies were recorded for it: the barrier before the dispatch is owed.
    gcopy: bool,
    memo: Memo,
    /// What was said already.
    gw_seen: Vec<u64>,
    img_seen: Vec<u64>,
    no_tbuf: u32,
    no_view: u32,
}

impl Texel {
    pub fn new() -> Texel {
        Texel {
            watch: Watch::new(),
            copies: vec![NO_COPY; TBC_CAP],
            copy_n: 0,
            copy_gen: 1,
            views: vec![NO_VIEW; TBV_CAP],
            view_n: 0,
            view_gen: 0,
            counts: Counts::default(),
            last: (Counts::default(), 0),
            disp: false,
            gcopy: false,
            memo: Memo::new(),
            gw_seen: Vec::new(),
            img_seen: Vec::new(),
            no_tbuf: 0,
            no_view: 0,
        }
    }

    /// `tbc_reset`: the copies are forgotten (at each submission's start, and when the table is full).
    pub fn sub_begin(&mut self) {
        self.copy_gen = self.copy_gen.wrapping_add(1);
        if self.copy_gen == 0 {
            self.copies.fill(NO_COPY);
            self.copy_gen = 1;
        }
        self.copy_n = 0;
    }

    /// Whether a dispatch's bindings are being resolved.
    pub fn set_dispatch(&mut self, on: bool) {
        self.disp = on;
    }

    /// `tbuf_gcopy_end`: after a dispatch's bindings.
    pub fn gcopy_end(&mut self, api: &mut impl Api, cb: VkCommandBuffer) {
        if self.gcopy {
            self.gcopy = false;
            api.barrier(cb);
        }
    }

    /// `tbuf_view`: the view of buffer texture `tid` bound at `r` of the shader `key`; null when it
    /// reads as an empty texel buffer. `read` is `cpu_read` (target 3): the guest bytes as the CPU sees
    /// them now, with the deferred inline updates over them.
    #[allow(clippy::too_many_arguments)]
    pub fn view(
        &mut self,
        api: &mut impl Api,
        ctx: &Ctx,
        key: u64,
        tid: i32,
        r: &Res,
        storage: bool,
        read: impl FnOnce(u64, &mut [u8]) -> bool,
    ) -> VkBufferView {
        let want = if r.dim & DIM_SINT != 0 {
            2
        } else if r.dim & DIM_UINT != 0 {
            1
        } else {
            0
        };
        let Some((addr, mut bytes, f, texel)) = api.tbuf_rec(tid, want, storage) else {
            if r.flags & RF_DYN == 0 {
                let said = self.no_tbuf;
                self.no_tbuf = said.saturating_add(1);
                if said < 8 {
                    let why = api.desc(tid);
                    let kind = if storage { "storage" } else { "uniform" };
                    vred!("shader {key:016x} binding {}: texture ID {tid} is not a buffer texture this device can bind as a {kind} texel buffer: it reads as an empty one ({why})", r.binding);
                }
            }
            return VkBufferView::NULL;
        };
        let (run, b, o) = api.addr_run(addr, bytes);
        let lim = api.limits();
        let al = match lim.align as u32 {
            0 => 1,
            a => u64::from(a),
        };
        let aligned = o % al == 0;
        let viewable = run >= bytes && aligned;
        // A store through a storage texel buffer over the range that is not done: the CPU does not have
        // those bytes.
        let gw = !storage && bytes != 0 && bytes <= rules::COPY_MAX && api.tbuf_pending(addr, bytes);
        let mut path = rules::path(storage, bytes, run >= bytes, aligned, true, gw, !self.disp);
        if path == Path::Cpu && !gw && viewable && self.watch.is_static(api, ctx.ub, ctx.tbs_sub, addr, bytes) {
            path = Path::Place;
        }
        if gw {
            self.gw_note(api, key, r.binding, addr, bytes, path, o % al, al);
        }
        // A dispatch reading what a dispatch before it stored.
        if gw && path == Path::Place && self.disp {
            api.disp_settle(ctx.cb);
        }
        let cut = |bytes: u64| {
            let mx = u64::from(lim.max_elems);
            if texel != 0 && bytes / u64::from(texel) > mx {
                mx * u64::from(texel)
            } else {
                bytes
            }
        };
        let salign = al.max(16);
        if path == Path::Gpu {
            let n = cut(bytes);
            if let Some(sp) = api.scratch(n, salign) {
                if let Some(v) = api.create_view(sp.buf, f, sp.off, n) {
                    // One barrier before the dispatch's first copy.
                    if !self.gcopy {
                        api.barrier(ctx.cb);
                    }
                    api.copy(ctx.cb, b, sp.buf, VkBufferCopy { srcOffset: o, dstOffset: sp.off, size: n });
                    self.gcopy = true;
                    let fence = api.fence_last().wrapping_add(1);
                    api.destroy_view_after(fence, v);
                    return v;
                }
            }
            path = Path::Cpu;
        }
        if path == Path::Cpu {
            if let Some(v) = self.copy_view(api, addr, cut(bytes), f, salign, read) {
                return v;
            }
        }
        if run < bytes || !aligned {
            let said = self.no_view;
            self.no_view = said.saturating_add(1);
            if said < 8 {
                let why = if run < bytes { "not in placed guest memory" } else { "not aligned to the device's texel buffer offset" };
                vred!("shader {key:016x} binding {}: the buffer texture at {} ({bytes} bytes) is {why}: it reads as an empty texel buffer", r.binding, hex(addr));
            }
            return VkBufferView::NULL;
        }
        bytes = cut(bytes);
        // The shader may store into it.
        if storage && r.flags & BF_RW_ATOMIC != 0 {
            api.gw_tbuf(addr, bytes);
        }
        self.in_place(api, key, r.binding, b, o, bytes, f)
    }

    /// The view of the CPU's bytes: one copy per submission, made again when a GPU write recorded since
    /// overlaps the range. None: no scratch memory, unreadable bytes or no view.
    fn copy_view(
        &mut self,
        api: &mut impl Api,
        addr: u64,
        n: u64,
        f: VkFormat,
        align: u64,
        read: impl FnOnce(u64, &mut [u8]) -> bool,
    ) -> Option<VkBufferView> {
        let fence = api.fence_last().wrapping_add(1);
        let h = (addr ^ n.wrapping_shl(20) ^ (f as u64).wrapping_shl(44)).wrapping_mul(0x9e3779b97f4a7c15);
        let ch = (h >> 54) as u32 as usize & (TBC_CAP - 1);
        let mut slot = None;
        let mut replace = false;
        for step in 0..TBC_CAP {
            let i = (ch + step) & (TBC_CAP - 1);
            let c = self.copies[i];
            if c.v.is_null() || !rules::copy_live(c.sub, self.copy_gen) {
                slot = Some(i);
                break;
            }
            if c.addr == addr && c.n == n && c.f == f {
                if !api.gw_since(addr, n, c.seq) {
                    self.counts.hits += 1;
                    return Some(c.v);
                }
                slot = Some(i);
                replace = true;
                break;
            }
        }
        let seq = api.gw_seq();
        let sp = api.scratch(n, align)?;
        // SAFETY: the scratch block holds n bytes, and nothing else uses it.
        let out = unsafe { std::slice::from_raw_parts_mut(sp.ptr, n as usize) };
        // (the bytes as the GPU will have them at this point: with the copies, fills and updates recorded)
        if !api.gw_read(addr, out) && !read(addr, out) {
            return None;
        }
        let v = api.create_view(sp.buf, f, sp.off, n)?;
        api.destroy_view_after(fence, v);
        if !replace && (slot.is_none() || self.copy_n >= TBC_MAX) {
            self.sub_begin();
            slot = Some(ch);
        }
        // (a replaced entry always has its slot)
        let i = slot.unwrap_or(ch);
        self.copies[i] = Copied { addr, n, sub: self.copy_gen, seq, f, v };
        if !replace {
            self.copy_n += 1;
        }
        self.counts.copies += 1;
        self.counts.bytes = self.counts.bytes.wrapping_add(n);
        Some(v)
    }

    /// The view of guest memory where it is, kept while the segments stand.
    #[allow(clippy::too_many_arguments)]
    fn in_place(&mut self, api: &mut impl Api, key: u64, binding: u16, b: VkBuffer, o: u64, bytes: u64, f: VkFormat) -> VkBufferView {
        let generation = api.mem_gen();
        // Started again at a new generation or when 7/8 full; every old view goes after this submission.
        if generation != self.view_gen || self.view_n >= TBV_MAX {
            self.counts.restarts += u64::from(generation == self.view_gen);
            for i in 0..TBV_CAP {
                let v = self.views[i].v;
                if !v.is_null() {
                    let fence = api.fence_last().wrapping_add(1);
                    api.destroy_view_after(fence, v);
                }
            }
            self.views.fill(NO_VIEW);
            self.view_gen = generation;
            self.view_n = 0;
        }
        const K: u64 = 0x9e3779b97f4a7c15;
        let x = b.0 ^ o.wrapping_mul(K) ^ bytes.wrapping_shl(7) ^ (f as u64).wrapping_shl(40);
        let mut h = (x.wrapping_mul(K) >> 53) as usize & (TBV_CAP - 1);
        for _ in 0..TBV_CAP {
            let e = self.views[h];
            if !e.v.is_null() {
                if e.b == b && e.off == o && e.range == bytes && e.f == f {
                    return e.v;
                }
                h = (h + 1) & (TBV_CAP - 1);
                continue;
            }
            let Some(v) = api.create_view(b, f, o, bytes) else {
                vred_once!("vkCreateBufferView failed (shader {key:016x} binding {binding})");
                return VkBufferView::NULL;
            };
            self.views[h] = InPlace { b, off: o, range: bytes, f, v };
            self.view_n += 1;
            self.counts.made += 1;
            return v;
        }
        vred_once!("more than {TBV_CAP} texel buffer views at once");
        VkBufferView::NULL
    }

    /// The first use of each (shader, binding, path) with stores pending, 32 lines at most.
    #[allow(clippy::too_many_arguments)]
    fn gw_note(&mut self, api: &mut impl Api, key: u64, binding: u16, addr: u64, bytes: u64, path: Path, off: u64, al: u64) {
        let h = key ^ (u64::from(binding) << 8) ^ ((path as u64) << 4);
        if self.gw_seen.contains(&h) || self.gw_seen.len() == 32 {
            return;
        }
        self.gw_seen.push(h);
        let how = match path {
            Path::Place => "in place",
            Path::Gpu => "through a copy made on the GPU before the dispatch",
            _ => "through the CPU's copy all the same, which may be stale: it cannot be viewed in place and is bound to a draw or is not in placed memory",
        };
        vlog!(
            "tbuf gw: frame {} shader {key:016x} binding {binding}: the texel buffer at {} ({bytes} bytes, offset % {al} = {off}) holds stores of work that is not done: read {how} (DM_VK_TBUF_GW=0: the CPU's copy)",
            api.frame(),
            hex(addr)
        );
    }

    /// `vka_tbuf_stats`: since the last line.
    pub fn stats(&mut self, frames: f64) -> String {
        let (c, w, (l, p0)) = (self.counts, &self.watch, self.last);
        let per = |now: u64, then: u64| now.wrapping_sub(then) as f64 / frames;
        let mut s = format!(
            "texel buffers per frame: {:.1} views made in place (table started again {:.2} times), {:.1} copies of the CPU's bytes ({:.2} MB), {:.1} bindings of a copy made earlier in the submission",
            per(c.made, l.made),
            per(c.restarts, l.restarts),
            per(c.copies, l.copies),
            per(c.bytes, l.bytes) / 1e6,
            per(c.hits, l.hits)
        );
        if w.table.len() != 0 || w.table.rebuilds() != 0 {
            s.push_str(&format!(
                "; tbuf static: {:.1} bindings in place, {} ranges watched, {} static, {} back to copies after a CPU or GPU write, {} refilled (copied), {} GPU writes seen, {} not watched (table full), table rebuilt {} times ({} ranges dropped)",
                per(w.placed, p0),
                w.table.len(),
                w.found_static,
                w.back,
                w.refilled,
                w.gpu_writes,
                w.table.full(),
                w.table.rebuilds(),
                w.table.dropped()
            ));
        }
        self.last = (c, w.placed);
        s
    }

    /// The draw's or dispatch's answers start again (`vktb_memo_reset`).
    pub fn img_reset(&mut self) {
        self.memo.reset();
    }

    /// `tbuf_img_ask`: whether texture `tid` read as an image of shape `dim` reads the GPU's copy.
    fn img_ask(&mut self, api: &mut impl Api, tid: i32, dim: u8) -> bool {
        if !api.tbuf_pending(0, u64::MAX) {
            return false;
        }
        if Shape::of(dim) == Shape::None {
            return false;
        }
        let Some((addr, elems, format)) = api.buffer(tid) else { return false };
        if elems == 0 {
            return false;
        }
        let Some(f) = api.fmt(format) else { return false };
        if f.bw != 1 || f.bh != 1 || f.kind >= 3 || f.bpb == 0 {
            return false;
        }
        let want = if dim & DIM_SINT != 0 {
            2
        } else if dim & DIM_UINT != 0 {
            1
        } else {
            0
        };
        let have = match f.kind {
            1 => 1,
            2 => 2,
            _ => 0,
        };
        let fits = dim & DIM_MASK != 1 || elems.wrapping_add(16383) / 16384 <= api.limits().max_2d;
        let bytes = u64::from(elems) * u64::from(f.bpb);
        let (run, _, o) = api.addr_run(addr, bytes);
        let placed = run >= bytes;
        let gw = api.tbuf_pending(addr, bytes);
        let ch = rules::img_choice(true, true, want == have, fits, gw, placed, placed && o % u64::from(f.bpb) == 0);
        // The first time for each of 16 storage addresses (texture IDs over the same storage come and go).
        if gw && !self.img_seen.contains(&addr) && self.img_seen.len() < 16 {
            self.img_seen.push(addr);
            let how = if ch { "through a copy the GPU makes" } else { "through the CPU's bytes all the same (the copy cannot be made or read)" };
            vlog!("tbuf gw: texture ID {tid} ({}, {bytes} bytes) read as an image while GPU stores into it are not done: {how}", hex(addr));
        }
        ch
    }

    /// `tbuf_img_gpu`: the first answer holds for the draw.
    pub fn img_gpu(&mut self, api: &mut impl Api, tid: i32, dim: u8) -> bool {
        let k = match self.memo.find(tid, dim) {
            Some(k) => Some(k),
            None => {
                let gpu = self.img_ask(api, tid, dim);
                self.memo.put(tid, dim, gpu)
            }
        };
        k.is_some_and(|k| self.memo.gpu(k))
    }

    /// `vktb_memo_bind_gpu`: the GPU's copy is to be bound.
    pub fn img_bound(&self, tid: i32, dim: u8) -> bool {
        self.memo.bind_gpu(tid, dim)
    }

    /// `tbuf_img_make`: the copy made when it is not this frame's or was written over; true = a copy was
    /// recorded (outside a pass only: `dry` asks whether one is needed and records nothing).
    pub fn img_make(&mut self, api: &mut impl Api, cb: VkCommandBuffer, tid: i32, dim: u8, dry: bool) -> bool {
        if api.img_pending(tid, dim) {
            if dry {
                return true;
            }
            api.img_refresh(tid, dim, cb);
            // No current copy: the row image is made here, outside the pass.
            if api.img_pending(tid, dim) || !api.img_view(tid, dim) {
                api.id_view(tid, cb, dim);
                return true;
            }
            self.memo.fresh(tid, dim);
            return true;
        }
        self.memo.fresh(tid, dim);
        false
    }
}

#[cfg(test)]
mod tests;
