//! Vertex input (`vin_build`, `vin_bind` and their kept forms) and the guest indices of an indexed draw.
//!
//! An attribute per input location the vertex shader reads (location = NVN attribute index), each from
//! its stream; an input no attribute feeds reads the default attribute (0, 0, 0, 1) through a stride-0
//! binding. With vertex input dynamic state the descriptions are set per draw, else they go into the
//! pipeline key.

use super::fmt::{vin_format, VinFormat, TYPE_FLOAT, TYPE_SINT, TYPE_UINT};
use super::unplaced::{hex, Kind, COUNTS};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::pso::key::GKey;
use crate::gfx::shader::types::{Shader, Span};
use crate::gfx::vk::*;
use crate::{vlog, vred, vred_once};

/// `VKA_VIN_CVT`: bit `16 + n` of a retype mask converts location `n` to float.
const VIN_CVT: u32 = 16;
/// The streams an attribute can name.
const STREAMS: u32 = 16;
/// Binding slots: the 16 streams and the default attribute's binding.
const SLOTS: usize = 33;
/// What a stream that is not bound reads of the zero buffer.
const ZERO_BOUND: u64 = 65536;
/// The default attribute's bytes.
const VDEF_SIZE: u64 = 16;

pub type Binding = VkVertexInputBindingDescription2EXT;
pub type Attribute = VkVertexInputAttributeDescription2EXT;

/// What of the device the vertex input depends on.
#[derive(Clone, Copy)]
pub struct Caps {
    pub max_bindings: u32,
    /// `vertexAttributeInstanceRateDivisor`.
    pub divisor: bool,
    pub scaled_cvt: bool,
    /// `VK_EXT_vertex_input_dynamic_state`.
    pub dynamic: bool,
}

/// The device's vertex input calls and the address lookups.
pub trait Api {
    fn set_vertex_input(&mut self, b: &[Binding], a: &[Attribute]);
    fn bind_vertex_buffers(&mut self, first: u32, buffers: &[VkBuffer], offsets: &[u64], sizes: &[u64]);
    /// `vka_gpu_addr_run`: the bytes (0: none), their buffer and offset.
    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, u64);
    /// `vka_gmem_gen`: it moves when a segment or a sparse pair comes or goes.
    fn gmem_gen(&mut self) -> (u64, u64);
}

/// The descriptions of the last build. Valid as zero bytes.
pub struct Vi {
    pub b: [Binding; SLOTS],
    pub a: [Attribute; 32],
    pub nb: u32,
    pub na: u32,
    /// Streams the attributes name, a bit each.
    pub used: u32,
    /// The default attribute's binding.
    pub zb: u32,
    pub zero: bool,
    pub instance_stream: bool,
    /// Raised at each build.
    pub ser: u32,
    /// Formats already said, a bit each.
    said_cvt: [u64; 4],
    said_changed: [u64; 4],
    unmapped: u32,
}

/// Whether `fmt` was not said yet; it counts as said from now.
fn first_of(said: &mut [u64; 4], fmt: u32) -> bool {
    let b = fmt & 255;
    let (w, m) = ((b >> 6) as usize, 1u64 << (b & 63));
    let new = said[w] & m == 0;
    said[w] |= m;
    new
}

impl Vi {
    /// Builds from the attribute and stream state for vertex shader `vs`, and puts what the pipeline
    /// needs of it into `k`.
    ///
    /// # Safety
    /// `vs.e` points at the shader's library entry.
    pub unsafe fn build(&mut self, caps: Caps, d: &DState, vs: &Shader, k: &mut GKey) {
        self.nb = 0;
        self.na = 0;
        self.used = 0;
        self.zero = false;
        self.instance_stream = false;
        self.ser = self.ser.wrapping_add(1);
        // past the 16 streams when the device has room
        self.zb = if caps.max_bindings > 32 {
            31
        } else if caps.max_bindings > 16 {
            caps.max_bindings - 1
        } else {
            15
        };
        // SAFETY: the caller's contract.
        let (mask, types) = unsafe { ((*vs.e).vin_mask, (*vs.e).vin_types) };
        for loc in 0..32u32 {
            if mask >> loc & 1 == 0 {
                continue;
            }
            let want = (types >> (2 * loc) & 3) as u32;
            let a = (loc < 16 && (loc as i32) < d.nattr).then(|| d.attr[loc as usize]);
            let nvn = a.map_or(0, |a| a.fmt());
            let v = if nvn != 0 {
                vin_format(nvn as i32, want, caps.scaled_cvt)
            } else {
                VinFormat { fmt: VK_FORMAT_UNDEFINED, changed: false, retype: 0, cvt: false }
            };
            let mut f = v.fmt;
            // attributes feed locations 0-15 only, so the high half is free for the conversion bit
            let rb = 1u32 << loc | if v.cvt { 1u32 << (loc + VIN_CVT) } else { 0 };
            if v.retype == TYPE_UINT {
                k.vin_u |= rb;
            } else if v.retype == TYPE_SINT {
                k.vin_s |= rb;
            }
            if v.cvt && first_of(&mut self.said_cvt, nvn) {
                vlog!(
                    "vertex attribute format {nvn:#x} (integers read as floats) at location {loc} of vertex shader {:016x}: fetched as VkFormat {f} and converted in the shader (DM_VK_VIN_SCALED_CVT)",
                    vs.key
                );
            }
            if nvn != 0 && f == VK_FORMAT_UNDEFINED {
                if self.unmapped < 4 {
                    self.unmapped += 1;
                    vred!("vertex attribute format {nvn:#x} is not mapped: the input reads (0, 0, 0, 1)");
                }
            }
            if v.changed && first_of(&mut self.said_changed, nvn) {
                let class = if want == TYPE_FLOAT {
                    "float"
                } else if want == TYPE_SINT {
                    "sint"
                } else {
                    "uint"
                };
                vred!("vertex attribute format {nvn:#x} feeds a {class} input: bound as VkFormat {f} of that class (values may differ from Maxwell's fetch)");
            }
            let (binding, offset);
            match a {
                Some(a) if f != VK_FORMAT_UNDEFINED => {
                    binding = a.stream() & 15;
                    offset = a.offset();
                    self.used |= 1 << binding;
                }
                _ => {
                    f = if want == TYPE_UINT {
                        VK_FORMAT_R32G32B32A32_UINT
                    } else if want == TYPE_SINT {
                        VK_FORMAT_R32G32B32A32_SINT
                    } else {
                        VK_FORMAT_R32G32B32A32_SFLOAT
                    };
                    binding = self.zb;
                    offset = 0;
                    self.zero = true;
                }
            }
            self.a[self.na as usize] = Attribute { location: loc, binding, format: f, offset, ..Default::default() };
            self.na += 1;
        }
        for st in 0..STREAMS {
            if self.used >> st & 1 == 0 {
                continue;
            }
            let s = d.stream[st as usize];
            // with zero stride every fetch addresses the same element, whatever the instance or divisor
            let mut div = if s.stride != 0 { s.divisor } else { 0 };
            if div != 0 {
                self.instance_stream = true;
            }
            if div > 1 && !caps.divisor {
                vred_once!("instance divisor {div} and no vertexAttributeInstanceRateDivisor: drawn with divisor 1");
                div = 1;
            }
            let rate = if div != 0 { VK_VERTEX_INPUT_RATE_INSTANCE } else { VK_VERTEX_INPUT_RATE_VERTEX };
            self.push_binding(st, s.stride, rate, if div != 0 { div } else { 1 });
        }
        if self.zero {
            self.push_binding(self.zb, 0, VK_VERTEX_INPUT_RATE_VERTEX, 1);
        }
        if !caps.dynamic {
            k.vin_static = 1;
            for a in &self.a[..self.na as usize] {
                let va = &mut k.va[a.location as usize];
                va.fmt = a.format as u32;
                va.offset = a.offset;
                va.binding = a.binding as u8;
                va.used = 1;
            }
            for b in &self.b[..self.nb as usize] {
                let vb = &mut k.vb[b.binding as usize];
                vb.stride = b.stride;
                vb.divisor = if b.inputRate != VK_VERTEX_INPUT_RATE_VERTEX { b.divisor } else { 0 };
                vb.used = 1;
            }
        }
    }

    fn push_binding(&mut self, binding: u32, stride: u32, rate: VkVertexInputRate, divisor: u32) {
        self.b[self.nb as usize] = Binding { binding, stride, inputRate: rate, divisor, ..Default::default() };
        self.nb += 1;
    }
}

fn same_binding(a: &Binding, b: &Binding) -> bool {
    a.sType == b.sType && a.pNext == b.pNext && a.binding == b.binding && a.stride == b.stride && a.inputRate == b.inputRate && a.divisor == b.divisor
}

fn same_attribute(a: &Attribute, b: &Attribute) -> bool {
    a.sType == b.sType && a.pNext == b.pNext && a.location == b.location && a.binding == b.binding && a.format == b.format && a.offset == b.offset
}

/// The vertex buffers and vertex input the command buffer holds: a draw binds only the slots that
/// changed, consecutive ones in one call. Vulkan keeps the bindings across pipeline binds and passes for
/// the life of the command buffer. Valid as zero bytes.
pub struct Vb {
    /// False: the command buffer holds none of this (a new one, or bound past this record).
    pub valid: bool,
    /// A pipeline was bound since the input was set: drivers have lost dynamic vertex input there.
    pub stale: bool,
    b: [VkBuffer; SLOTS],
    o: [u64; SLOTS],
    sz: [u64; SLOTS],
    vnb: u32,
    vna: u32,
    vb: [Binding; SLOTS],
    va: [Attribute; 32],
}

/// Consecutive slots waiting for one call.
struct Run {
    n0: u32,
    nn: usize,
    b: [VkBuffer; SLOTS],
    o: [u64; SLOTS],
    sz: [u64; SLOTS],
}

impl Run {
    fn flush(&mut self, api: &mut impl Api) {
        if self.nn != 0 {
            api.bind_vertex_buffers(self.n0, &self.b[..self.nn], &self.o[..self.nn], &self.sz[..self.nn]);
            self.nn = 0;
        }
    }
}

impl Vb {
    fn set_slot(&mut self, api: &mut impl Api, run: &mut Run, slot: u32, b: VkBuffer, o: u64, sz: u64) {
        let i = slot as usize;
        if i >= SLOTS {
            return;
        }
        if self.valid && self.b[i] == b && self.o[i] == o && self.sz[i] == sz {
            return;
        }
        self.b[i] = b;
        self.o[i] = o;
        self.sz[i] = sz;
        if run.nn != 0 && run.n0 + run.nn as u32 != slot {
            run.flush(api);
        }
        if run.nn == 0 {
            run.n0 = slot;
        }
        run.b[run.nn] = b;
        run.o[run.nn] = o;
        run.sz[run.nn] = sz;
        run.nn += 1;
    }

    fn forget_all(&mut self) {
        // SAFETY: handles, integers, bools, null pointers and arrays of those are all valid as zero bytes.
        unsafe { std::ptr::write_bytes(self, 0, 1) };
    }

    /// Sets the input (when the device takes it dynamically) and binds the streams of `vi` as far as each
    /// is bound and placed.
    fn bind(&mut self, api: &mut impl Api, dynamic: bool, vi: &Vi, d: &DState, zero: &Span, vdef: &Span) {
        if !self.valid {
            self.forget_all();
        }
        if dynamic {
            let (nb, na) = (vi.nb as usize, vi.na as usize);
            let same = self.valid
                && !self.stale
                && self.vnb == vi.nb
                && self.vna == vi.na
                && self.vb[..nb].iter().zip(&vi.b[..nb]).all(|(a, b)| same_binding(a, b))
                && self.va[..na].iter().zip(&vi.a[..na]).all(|(a, b)| same_attribute(a, b));
            if !same {
                api.set_vertex_input(&vi.b[..nb], &vi.a[..na]);
                self.vnb = vi.nb;
                self.vna = vi.na;
                self.vb[..nb].copy_from_slice(&vi.b[..nb]);
                self.va[..na].copy_from_slice(&vi.a[..na]);
            }
            self.stale = false;
        }
        let mut run = Run { n0: 0, nn: 0, b: [VkBuffer::NULL; SLOTS], o: [0; SLOTS], sz: [0; SLOTS] };
        for st in 0..STREAMS {
            if vi.used >> st & 1 == 0 {
                continue;
            }
            let (mut b, mut o, mut sz) = (zero.buf, zero.off, ZERO_BOUND);
            let r = d.vbuf[st as usize];
            // a zero-size binding reads zeros, as on the hardware
            if r.addr != 0 && r.size != 0 {
                let (n, cb, co) = api.addr_run(r.addr, r.size);
                if n != 0 {
                    (b, o, sz) = (cb, co, n);
                } else {
                    COUNTS.unplaced(Kind::Vertex, r.addr);
                    vred_once!("vertex stream at {} is not in placed guest RAM: it reads zeros", hex(r.addr));
                }
            }
            self.set_slot(api, &mut run, st, b, o, sz);
        }
        if vi.zero {
            self.set_slot(api, &mut run, vi.zb, vdef.buf, vdef.off, VDEF_SIZE);
        }
        run.flush(api);
        self.valid = true;
    }
}

/// The last build: with the same vertex shader and no attribute or stream record since, it stands.
struct BuildMemo {
    valid: bool,
    vs: *const Shader,
    s_vfmt: u64,
    vin_u: u32,
    vin_s: u32,
}

/// The last bind: with the same build, no vertex buffer record and no segment change, nothing is bound.
struct BindMemo {
    valid: bool,
    ser: u32,
    s_vbuf: u64,
    mg: (u64, u64),
}

/// The vertex input's state. Valid as zero bytes.
pub struct Vin {
    pub vi: Vi,
    pub vb: Vb,
    build_memo: BuildMemo,
    bind_memo: BindMemo,
    /// Builds kept and made, binds kept and made (the statistics).
    pub kept: u64,
    pub built: u64,
    pub vb_kept: u64,
    pub vb_bound: u64,
}

impl Vin {
    /// `vin_build_kept`.
    ///
    /// # Safety
    /// As [`Vi::build`].
    pub unsafe fn build_kept(&mut self, caps: Caps, d: &DState, vs: &Shader, k: &mut GKey) {
        let m = &self.build_memo;
        if caps.dynamic && m.valid && std::ptr::eq(m.vs, vs) && m.s_vfmt == d.s_vfmt {
            k.vin_u = m.vin_u;
            k.vin_s = m.vin_s;
            self.kept = self.kept.wrapping_add(1);
            return;
        }
        // SAFETY: the caller's contract.
        unsafe { self.vi.build(caps, d, vs, k) };
        self.built = self.built.wrapping_add(1);
        self.build_memo = BuildMemo { valid: true, vs, s_vfmt: d.s_vfmt, vin_u: k.vin_u, vin_s: k.vin_s };
    }

    /// `vin_bind`: always binds what changed.
    pub fn bind(&mut self, api: &mut impl Api, dynamic: bool, d: &DState, zero: &Span, vdef: &Span) {
        self.vb.bind(api, dynamic, &self.vi, d, zero, vdef);
    }

    /// `vin_bind_kept`.
    pub fn bind_kept(&mut self, api: &mut impl Api, dynamic: bool, d: &DState, zero: &Span, vdef: &Span) {
        let mg = api.gmem_gen();
        let m = &self.bind_memo;
        if dynamic && self.vb.valid && !self.vb.stale && m.valid && m.ser == self.vi.ser && m.s_vbuf == d.s_vbuf && m.mg == mg {
            self.vb_kept = self.vb_kept.wrapping_add(1);
            return;
        }
        self.bind(api, dynamic, d, zero, vdef);
        self.vb_bound = self.vb_bound.wrapping_add(1);
        self.bind_memo = BindMemo { valid: true, ser: self.vi.ser, s_vbuf: d.s_vbuf, mg };
    }

    /// The next [`Vin::bind_kept`] binds: after a [`Vin::bind`] of descriptions that are not a build's.
    pub fn forget_kept(&mut self) {
        self.bind_memo.valid = false;
    }

    /// Nothing of the command buffer's vertex state is known.
    pub fn invalidate(&mut self) {
        self.vb.valid = false;
        self.bind_memo.valid = false;
    }
}

/// More than any draw holds: a count this large is a record read as garbage.
const MAX_INDEX_BYTES: usize = 1 << 30;

/// The guest indices of an indexed draw as 32-bit values (the CPU's view): for primitives Vulkan has no
/// topology for and 8-bit indices on a device without them. `read` is the CPU's read of guest memory with
/// the deferred updates over it (target 3's `cpu_read`). `None`: not readable.
pub fn read_indices(addr: u64, itype: i32, count: u32, read: impl FnOnce(u64, &mut [u8]) -> bool) -> Option<Vec<u32>> {
    let isz: usize = match itype {
        0 => 1,
        1 => 2,
        _ => 4,
    };
    let n = isz * count as usize;
    if n > MAX_INDEX_BYTES {
        return None;
    }
    // zero pages of the system, none touched before the read says the range is there
    let mut raw = vec![0u8; n];
    let mut out = Vec::new();
    out.try_reserve_exact(count as usize).ok()?;
    if !read(addr, &mut raw) {
        return None;
    }
    out.extend(raw.chunks_exact(isz).map(|c| match *c {
        [a] => u32::from(a),
        [a, b] => u32::from(u16::from_le_bytes([a, b])),
        _ => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
    }));
    Some(out)
}

/// The command buffer's calls.
#[cfg(all(target_os = "android", not(test)))]
impl Api for super::dynst::Cmd {
    fn set_vertex_input(&mut self, b: &[Binding], a: &[Attribute]) {
        // SAFETY: the command buffer is being recorded; the slices hold their lengths.
        unsafe { crate::gfx::vka::vkCmdSetVertexInputEXT(self.0, b.len() as u32, b.as_ptr(), a.len() as u32, a.as_ptr()) };
    }

    fn bind_vertex_buffers(&mut self, first: u32, buffers: &[VkBuffer], offsets: &[u64], sizes: &[u64]) {
        // SAFETY: as above; the three slices have one length.
        unsafe { crate::gfx::vka::vkCmdBindVertexBuffers2(self.0, first, buffers.len() as u32, buffers.as_ptr(), offsets.as_ptr(), sizes.as_ptr(), std::ptr::null()) };
    }

    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, u64) {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, n, &mut b, &mut o) };
        (k, b, o)
    }

    fn gmem_gen(&mut self) -> (u64, u64) {
        let g = crate::gfx::mem::capi::vka_gmem_gen();
        (g.seg, g.sparse)
    }
}

#[cfg(test)]
pub(super) mod tests;
