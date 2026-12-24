//! Set 0's descriptor writes, made from one stage's walked results. A write's structure points into the
//! arrays beside it in [`Writes`], which never moves.

use super::segs::C0At;
use super::statics::{SUPPORT_SIZE, ZERO_SIZE};
use super::table::{Writes, DESC_MAX};
use super::ueview;
use super::unplaced::{hex, Cause, COUNTS};
use crate::gfx::bind::{what, Res};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::shader::types::Shader;
use crate::gfx::tbuf::rules::sb_tb;
use crate::gfx::tex::rules::view_of_binding;
use crate::gfx::vk::*;
use crate::{vlog, vred, vred_once};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const BF_RW: u8 = 1;
const DIM_MASK: u8 = 7;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;
const F_ALPHA_TEST: u16 = 2048;
const ALPHA_ALWAYS: u32 = 8;
const TARGET_2D: i32 = 1;
const TARGET_2D_ARRAY: i32 = 4;
/// Storage buffers bound short of what the game bound: the distinct ones logged.
const SHORT_SEEN: usize = 64;

/// Declared-format image views that could not be made (`ctl stats`, read by another thread).
static IDECL_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// `vka_draw_imgdecl_fallbacks`.
pub fn imgdecl_fallbacks() -> u32 {
    IDECL_FALLBACKS.load(Relaxed) as u32
}

#[derive(Clone, Copy)]
struct Short {
    key: u64,
    addr: u64,
    size: u64,
    binding: u16,
}

/// What the writes of all draws share: the things said already. Valid as zero bytes.
pub struct Binds {
    short: [Short; SHORT_SEEN],
    nshort: usize,
    /// A 2D texture in a 3D or cube slot was noted.
    noted_2d: bool,
    no_view: u32,
    /// Lines of [`ueview::fix`].
    view_fix: u32,
}

/// What the device and the buffers made once give.
#[derive(Clone, Copy)]
pub struct Fixed {
    /// `V.null_desc`.
    pub null_desc: bool,
    pub zero: (VkBuffer, VkDeviceSize),
    pub sink: (VkBuffer, VkDeviceSize),
    pub support: (VkBuffer, VkDeviceSize),
}

/// The rest of the host, for the writes. The methods are named after the C they stand for.
pub trait Api: ueview::Api {
    /// The counter of a timed draw before an image descriptor, and the ticks taken (`g_ps[4]`, `g_ps[5]`).
    fn image_begin(&mut self) -> u64 {
        0
    }
    fn image_end(&mut self, _since: u64) {}

    /// `vka_tex_gw_tbuf_pending(0, UINT64_MAX)`.
    fn gw_tbuf_pending_any(&mut self) -> bool;
    /// `ubo_desc`; None: it could not be bound.
    fn ubo(&mut self, addr: u64, size: u64) -> Option<VkDescriptorBufferInfo>;
    /// `ssbo_desc`.
    fn ssbo(&mut self, addr: u64) -> Option<VkDescriptorBufferInfo>;
    fn gw_tbuf(&mut self, addr: u64, n: u64);
    fn gw_opaque(&mut self, addr: u64, n: u64);
    /// The support buffer with the alpha test's reference in word 0.
    fn alpha_support(&mut self, alpha_ref: f32) -> Option<VkDescriptorBufferInfo>;
    /// `drv_seg`; None: the draw cannot go on.
    fn drv_seg(&mut self, d: &DState, st: usize, bank: i32, pool: i32, c0: Option<&mut C0At>) -> Option<VkDescriptorBufferInfo>;
    fn gmem_map(&mut self) -> Option<VkDescriptorBufferInfo>;
    fn gmem_log(&mut self) -> Option<VkDescriptorBufferInfo>;
    fn spill(&mut self, st: usize) -> Option<VkDescriptorBufferInfo>;

    /// `vka_tex_img_samp_rec`, with the frame and fence of this binding of the sets.
    fn sample_memo(&mut self, tid: i32, sid: i32, dim: u8) -> Option<(VkImageView, VkSampler)>;
    fn is_buffer(&mut self, tid: i32) -> bool;
    /// `tbuf_img_gpu`, then `vktb_memo_bind_gpu`, then `vka_tbuf_image_view`.
    fn tbuf_img_gpu(&mut self, tid: i32, dim: u8) -> bool;
    fn tbuf_img_bound(&mut self, tid: i32, dim: u8) -> bool;
    fn tbuf_image_view(&mut self, tid: i32, dim: u8, actual: &mut VkFormat) -> VkImageView;
    /// `vka_tex_id_view_decl`.
    fn view_decl(&mut self, tid: i32, dim: u8, view: i32, decl: VkFormat, actual: &mut VkFormat) -> VkImageView;
    /// `vka_tex_id_view_samp_rec`.
    fn view_samp(&mut self, tid: i32, sid: i32, dim: u8, view: i32, actual: &mut VkFormat) -> VkImageView;
    fn target(&mut self, tid: i32) -> i32;
    /// `vka_tex_id_desc`.
    fn desc(&mut self, tid: i32) -> String;
    fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView;
    /// `vka_samp_id_rec`.
    fn samp_rec(&mut self, sid: i32, fmt: VkFormat) -> VkSampler;
    fn samp_default(&mut self) -> VkSampler;

    /// `tex_peek_any`.
    fn peek_any(&mut self) -> bool;
    /// Whether `class_note` still logs.
    fn class_open(&mut self) -> bool;
    fn class_note(&mut self, key: u64, st: i32, r: &Res, tid: i32, storage: bool);
    fn tex_peek(&mut self, key: u64, st: i32, r: &Res, view: VkImageView, storage: bool);
    /// `g_rtl_pass`: the open pass is logged.
    fn rtl_pass(&mut self) -> bool;
    fn rtl_room(&mut self) -> bool;
    fn rtl_draw(&mut self) -> u32;
    fn id_peek(&mut self, tid: i32) -> String;
    fn samp_peek(&mut self, sid: i32) -> String;

    /// `tbuf_view`.
    fn tbuf_view(&mut self, key: u64, tid: i32, r: &Res, storage: bool) -> VkBufferView;
    /// `vka_tbuf_view`.
    fn record_view(&mut self, tid: i32, storage: bool) -> VkBufferView;
}

/// The text a C buffer of `n` bytes holds of `s`.
fn cut(s: &mut String, n: usize) {
    let mut n = (n - 1).min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
}

/// The format the shader declares for the image at `binding`; 0: none.
fn declared(sh: &Shader, binding: u16) -> u32 {
    let t = &sh.idecl;
    let n = usize::from(t.n).min(t.b.len());
    t.b[..n].iter().position(|&b| b == binding).map_or(0, |i| t.f[i])
}

/// An integer image the pipeline's module reads as a float image in the texture's own format (its class
/// cleared): not viewed in its declared format. The formats are the 32-bit integer ones.
fn floatized(r: &Res, decl: u32) -> bool {
    matches!(decl, 98 | 99 | 101 | 102 | 107 | 108) && r.dim & (DIM_SINT | DIM_UINT) == 0
}

fn info(b: (VkBuffer, VkDeviceSize), range: VkDeviceSize) -> VkDescriptorBufferInfo {
    VkDescriptorBufferInfo { buffer: b.0, offset: b.1, range }
}

/// `stage_writes`: appends the writes of stage `st`'s results `r` to `w`. `pool`: the walk's pool bits;
/// `c0`: for a compute stage, where its c0 went. False: the draw or dispatch is skipped; the entry that
/// failed is not counted.
///
/// # Safety
/// `sh` is made and alive: its entry is readable.
#[allow(clippy::too_many_arguments)]
pub unsafe fn stage_writes(
    api: &mut impl Api,
    said: &mut Binds,
    w: &mut Writes,
    fix: &Fixed,
    d: &DState,
    st: usize,
    sh: &Shader,
    r: &[Res],
    pool: i32,
    mut c0: Option<&mut C0At>,
) -> bool {
    let tbuf_gw = api.gw_tbuf_pending_any();
    for r in r {
        if w.n == DESC_MAX {
            vred_once!("more than {DESC_MAX} descriptors in one draw");
            return false;
        }
        let k = w.n;
        w.ad[k] = if r.what == what::BUF { r.addr } else { 0 };
        w.dim[k] = r.dim;
        let desc = VkDescriptorType::from(r.desc);
        w.w[k] = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstBinding: u32::from(r.binding),
            dstArrayElement: u32::from(r.elem),
            descriptorCount: 1,
            descriptorType: desc,
            ..Default::default()
        };
        match desc {
            VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER => {
                let storage = desc == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
                let mut bound = match r.what {
                    what::BUF => {
                        let bound = if storage { api.ssbo(r.addr) } else { api.ubo(r.addr, r.size) };
                        // a range of a virtual pool cut at the first run of physical memory: reads past it
                        // are undefined
                        if let Some(bi) = &bound {
                            if storage && r.size != 0 && bi.range < r.size {
                                short_note(said, sh.key, r, bi.range);
                            }
                            // the shader may store into it: kept as a storage texel buffer's stores, so
                            // a buffer texture over it is not read through the CPU's bytes meanwhile
                            if storage && r.flags & BF_RW != 0 {
                                if sb_tb(r.size, true) {
                                    api.gw_tbuf(r.addr, bi.range);
                                } else {
                                    api.gw_opaque(r.addr, bi.range);
                                }
                            }
                        }
                        bound
                    }
                    what::C1 => (sh.c1_len != 0).then(|| info((sh.c1.buf, sh.c1.off), sh.c1_len.wrapping_add(15) & !15)),
                    what::SUPPORT => {
                        // SAFETY: a made shader's entry is readable.
                        let flags = unsafe { (*sh.e).flags };
                        let func = d.color.alpha_func();
                        if st == 1 && flags & F_ALPHA_TEST != 0 && func != 0 && func != ALPHA_ALWAYS {
                            // word 0: the alpha test's reference
                            let Some(bi) = api.alpha_support(d.alpha_ref) else { return false };
                            Some(bi)
                        } else {
                            Some(info(fix.support, SUPPORT_SIZE))
                        }
                    }
                    what::DRV => {
                        let Some(bi) = api.drv_seg(d, st, i32::from(r.bank), pool, c0.as_deref_mut()) else { return false };
                        Some(bi)
                    }
                    what::GMEM_MAP => api.gmem_map(),
                    what::GMEM_LOG => api.gmem_log(),
                    what::SHARED_SPILL => api.spill(st),
                    _ => None,
                };
                if let Some(bi) = &mut bound {
                    // Unreal's view sizes for a material after temporal upsampling
                    if r.what == what::BUF && !storage && st == 1 {
                        ueview::fix(api, &mut said.view_fix, d, sh.key, r.addr, bi);
                    }
                }
                w.bi[k] = bound.unwrap_or_else(|| {
                    if fix.null_desc {
                        info((VkBuffer::NULL, 0), VK_WHOLE_SIZE)
                    } else {
                        info(if storage { fix.sink } else { fix.zero }, ZERO_SIZE)
                    }
                });
                w.w[k].pBufferInfo = std::ptr::addr_of!(w.bi[k]);
            }
            VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER | VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE | VK_DESCRIPTOR_TYPE_SAMPLER | VK_DESCRIPTOR_TYPE_STORAGE_IMAGE => {
                let since = api.image_begin();
                let Some(ii) = image(api, said, fix, st, sh, r, desc, tbuf_gw) else { return false };
                api.image_end(since);
                w.ii[k] = ii;
                w.w[k].pImageInfo = std::ptr::addr_of!(w.ii[k]);
            }
            VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER | VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER => {
                let storage = desc == VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER;
                // a view of the elements in guest memory; else the view in place (a texture record too).
                // No texture or no view reads as a null texel buffer (zeros)
                let mut bv = if (r.what == what::TBUF || r.what == what::IMG) && r.tid != 0 {
                    api.tbuf_view(sh.key, r.tid, r, storage)
                } else {
                    VkBufferView::NULL
                };
                if bv.is_null() && (r.what == what::TBUF || r.what == what::TEX || r.what == what::IMG) && r.tid != 0 {
                    bv = api.record_view(r.tid, storage);
                }
                if bv.is_null() && !fix.null_desc {
                    vred_once!("an unbound texel buffer and no null descriptors: the draw is skipped");
                    COUNTS.skip_device(Cause::Feature);
                    return false;
                }
                w.bv[k] = bv;
                w.w[k].pTexelBufferView = std::ptr::addr_of!(w.bv[k]);
            }
            _ => {
                vred_once!("descriptor type {desc} in a binding record");
                return false;
            }
        }
        w.n += 1;
    }
    true
}

/// Each distinct shader, binding and buffer is said once, the first 64.
fn short_note(said: &mut Binds, key: u64, r: &Res, range: u64) {
    let dup = said.short[..said.nshort].iter().any(|s| s.key == key && s.addr == r.addr && s.size == r.size && s.binding == r.binding);
    if dup || said.nshort >= SHORT_SEEN {
        return;
    }
    said.short[said.nshort] = Short { key, addr: r.addr, size: r.size, binding: r.binding };
    said.nshort += 1;
    vred!(
        "shader {key:016x} binding {}: storage buffer {} size {} is bound with {range} bytes only (the shader may read past them)",
        r.binding,
        hex(r.addr),
        hex(r.size)
    );
}

/// An image, sampler or combined descriptor. None: the draw is skipped.
#[allow(clippy::too_many_arguments)]
fn image(api: &mut impl Api, said: &mut Binds, fix: &Fixed, st: usize, sh: &Shader, r: &Res, desc: VkDescriptorType, tbuf_gw: bool) -> Option<VkDescriptorImageInfo> {
    let storage = desc == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
    let stage = st as i32;
    let mut v = VkImageView::NULL;
    let lay = VK_IMAGE_LAYOUT_GENERAL;
    // the combined image and sampler memo, when nothing wants to see the binding
    if desc == VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER && (r.what == what::TEX || r.what == what::IMG) && r.tid > 0 && !api.rtl_pass() && !api.peek_any() {
        if let Some((v, s)) = api.sample_memo(r.tid, r.sid, r.dim) {
            if api.class_open() {
                api.class_note(sh.key, stage, r, r.tid, false);
            }
            return Some(VkDescriptorImageInfo { sampler: s, imageView: v, imageLayout: lay });
        }
    }
    // the sampler is chosen for the final view's format (a class retype too), not the texture's
    let mut format = VK_FORMAT_UNDEFINED;
    let mut sid = r.sid;
    if desc != VK_DESCRIPTOR_TYPE_SAMPLER {
        let mut tid = if r.what == what::TEX || r.what == what::IMG { r.tid } else { 0 };
        // a buffer texture read as an image is its row image; as a storage image its stores stay in that
        // image and do not reach the texture's memory
        if tid != 0 && storage && api.is_buffer(tid) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vred!(
                    "shader {:016x} binding {}: buffer texture ID {tid} bound as a storage image: its stores go into its image of rows, not into the texture's memory (a read of that memory, or through a texel buffer, does not see them)",
                    sh.key,
                    r.binding
                );
            }
        }
        // the GPU's copy, made before the draw
        if tid != 0 && !storage && tbuf_gw && api.is_buffer(tid) && api.tbuf_img_gpu(tid, r.dim) && api.tbuf_img_bound(tid, r.dim) {
            v = api.tbuf_image_view(tid, r.dim, &mut format);
            if !v.is_null() {
                tid = 0;
            }
        }
        // the format the shader declares; no such view: the texture's own view
        let mut made = false;
        if tid != 0 && v.is_null() && storage && sh.idecl_views != 0 {
            let decl = declared(sh, r.binding);
            if decl != 0 && !floatized(r, decl) {
                v = api.view_decl(tid, r.dim, view_of_binding(storage, u32::from(r.flags), u32::from(BF_RW)), decl as VkFormat, &mut format);
                made = !v.is_null();
                if !made && IDECL_FALLBACKS.fetch_add(1, Relaxed) < 8 {
                    vred!(
                        "shader {:016x} binding {}: texture ID {tid} has no view in the declared VkFormat {}: bound in its own format instead (DM_VK_IMG_DECL)",
                        sh.key,
                        r.binding,
                        decl as i32
                    );
                }
            }
        }
        // a shader image only read is not a GPU write
        if tid != 0 && !made {
            let sampler = if storage { 0 } else { r.sid };
            v = api.view_samp(tid, sampler, r.dim, view_of_binding(storage, u32::from(r.flags), u32::from(BF_RW)), &mut format);
        }
        if tid != 0 {
            if !v.is_null() {
                api.class_note(sh.key, stage, r, tid, storage);
            }
            api.tex_peek(sh.key, stage, r, v, storage);
            if api.rtl_pass() && api.rtl_room() {
                let mut why = api.id_peek(r.tid);
                cut(&mut why, 400);
                let mut sw = api.samp_peek(r.sid);
                cut(&mut sw, 300);
                let draw = api.rtl_draw();
                vlog!(
                    "rt log draw {draw} texture (logged at descriptor update; the draw line that follows is this draw unless it was cut): shader {:016x} stage {st} binding {} texture ID {} sampler ID {} ({sw}) view {}: {why}",
                    sh.key,
                    r.binding,
                    r.tid,
                    r.sid,
                    if v.is_null() { "none" } else { "made" }
                );
            }
        }
        // a 2D texture in a 3D or cube slot is what the game leaves bound where a branch does not sample:
        // it reads as zeros
        if tid != 0 && v.is_null() {
            let dd = r.dim & DIM_MASK;
            let tt = api.target(tid);
            if (dd == 2 || dd == 3) && (tt == TARGET_2D || tt == TARGET_2D_ARRAY) {
                if !said.noted_2d {
                    said.noted_2d = true;
                    let mut why = api.desc(tid);
                    cut(&mut why, 320);
                    vlog!(
                        "{} binding fallback: shader {:016x} binding {}, texture ID {tid} is a 2D texture ({why}): it reads as zeros (the shader may leave it unused)",
                        if dd == 2 { "3D" } else { "cube" },
                        sh.key,
                        r.binding
                    );
                }
            } else if said.no_view < 8 {
                said.no_view += 1;
                let mut why = api.desc(tid);
                cut(&mut why, 320);
                vred!(
                    "shader {:016x} binding {}: texture ID {tid} has no view of shape {}{}: it reads as unbound ({why})",
                    sh.key,
                    r.binding,
                    hex(u64::from(r.dim)),
                    if storage { " (storage)" } else { "" }
                );
            }
        }
        // a zero placeholder is sampled nearest and clamped, not with the guest's filters
        if v.is_null() {
            sid = 0;
            if !fix.null_desc {
                v = api.placeholder(r.dim, storage);
                if v.is_null() {
                    vred_once!("an unbound image of shape {} and no null descriptors: the draw is skipped", hex(u64::from(r.dim)));
                    COUNTS.skip_device(Cause::Feature);
                    return None;
                }
            }
        }
    }
    let mut s = VkSampler::NULL;
    if desc == VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER || desc == VK_DESCRIPTOR_TYPE_SAMPLER {
        // a separate sampler has no view: the format stays undefined
        if sid != 0 {
            s = api.samp_rec(sid, format);
        }
        if s.is_null() {
            s = api.samp_default();
        }
    }
    Some(VkDescriptorImageInfo { sampler: s, imageView: v, imageLayout: lay })
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    //! The real calls.

    use super::*;
    use crate::gfx::draw::body::cntvct;
    use crate::gfx::draw::guest::{self, live::Host, Guest};
    use crate::gfx::draw::stats::Times;
    use crate::gfx::draw::live::Live as Common;
    use crate::gfx::draw::rtlog::RtLog;
    use crate::gfx::draw::segs;
    use crate::gfx::draw::statics::Statics;
    use crate::gfx::draw::texel::{self, Texel};
    use crate::gfx::draw::ubdefer::Pending;
    use crate::gfx::shader::types::Span;
    use crate::gfx::tex::{self, capi, id, memo};
    use crate::gfx::{tbuf, vka};
    use std::ffi::c_int;

    /// The fields of `Draw` the writes use, for one binding of the sets.
    pub struct Writer<'a> {
        pub cb: VkCommandBuffer,
        pub tbs_sub: u64,
        /// Read once for all the stages (`g_bs_frame`, `g_bs_fence`).
        pub frame: u64,
        pub fence: u64,
        pub ub: &'a mut Pending,
        pub guest: &'a mut Guest,
        pub texel: &'a mut Texel,
        pub rtl: &'a mut RtLog,
        pub statics: &'a Statics,
        /// Of a timed draw.
        pub times: Option<&'a mut Times>,
    }

    impl Writer<'_> {
        pub fn fixed(&self) -> Fixed {
            // SAFETY: the device is up.
            let v = unsafe { vka::v() };
            let at = |s: &Span| (s.buf, s.off);
            Fixed { null_desc: v.null_desc != 0, zero: at(&self.statics.zero), sink: at(&self.statics.sink), support: at(&self.statics.support) }
        }

        fn host(&self) -> Host {
            Host { cb: self.cb }
        }
    }

    impl ueview::Api for Writer<'_> {
        fn read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            guest::read_word(&mut self.host(), &self.ub.q, addr, out)
        }

        fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            guest::Api::gw_read(&mut self.host(), addr, out)
        }

        fn view_scratch(&mut self, n: u64) -> Option<Span> {
            // SAFETY: the device is up.
            tex::sys::scratch(n, unsafe { vka::v() }.ub_align)
        }

        fn log(&mut self, line: &str) {
            vlog!("{line}");
        }
    }

    impl Api for Writer<'_> {
        fn image_begin(&mut self) -> u64 {
            if self.times.is_some() {
                cntvct()
            } else {
                0
            }
        }

        fn image_end(&mut self, since: u64) {
            if let Some(t) = &mut self.times {
                t.ps[4] = t.ps[4].wrapping_add(cntvct().wrapping_sub(since));
                t.ps[5] = t.ps[5].wrapping_add(1);
            }
        }

        fn gw_tbuf_pending_any(&mut self) -> bool {
            // SAFETY: no pointers.
            unsafe { capi::vka_tex_gw_tbuf_pending(0, u64::MAX) != 0 }
        }

        fn ubo(&mut self, addr: u64, size: u64) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            let v = unsafe { vka::v() };
            guest::ubo(&mut self.host(), self.ub, v.ub_align, v.ub_range, addr, size)
        }

        fn ssbo(&mut self, addr: u64) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            guest::ssbo(&mut self.host(), unsafe { vka::v() }.sb_range, addr)
        }

        fn gw_tbuf(&mut self, addr: u64, n: u64) {
            // SAFETY: no pointers.
            unsafe { capi::vka_tex_gw_tbuf(addr, n) };
        }

        fn gw_opaque(&mut self, addr: u64, n: u64) {
            // SAFETY: no pointers.
            unsafe { capi::vka_tex_gw_opaque(addr, n) };
        }

        fn alpha_support(&mut self, alpha_ref: f32) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            let align = unsafe { vka::v() }.ub_align;
            let mut host = self.host();
            self.guest.segs.alpha_support(&mut host, align, self.statics.support.ptr, alpha_ref)
        }

        fn drv_seg(&mut self, d: &DState, st: usize, bank: i32, pool: i32, c0: Option<&mut C0At>) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            let align = unsafe { vka::v() }.ub_align;
            let mut host = self.host();
            let since = self.times.is_some().then(cntvct);
            let r = self.guest.segs.seg(&mut host, align, d, st, bank, pool, c0);
            if let (Some(t), Some(since)) = (&mut self.times, since) {
                t.ps[3] = t.ps[3].wrapping_add(cntvct().wrapping_sub(since));
            }
            r
        }

        fn gmem_map(&mut self) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            let align = unsafe { vka::v() }.sb_align;
            let mut host = self.host();
            self.guest.segs.gmem_map(&mut host, align)
        }

        fn gmem_log(&mut self) -> Option<VkDescriptorBufferInfo> {
            // SAFETY: the device is up.
            segs::gmem_log(&mut self.host(), unsafe { vka::v() }.sb_align)
        }

        fn spill(&mut self, st: usize) -> Option<VkDescriptorBufferInfo> {
            self.guest.spill.desc(st)
        }

        fn sample_memo(&mut self, tid: i32, sid: i32, dim: u8) -> Option<(VkImageView, VkSampler)> {
            memo::img_samp_rec(tid, sid, self.cb, dim, self.frame, self.fence)
        }

        fn is_buffer(&mut self, tid: i32) -> bool {
            tex::registry::is_buffer(tid)
        }

        fn tbuf_img_gpu(&mut self, tid: i32, dim: u8) -> bool {
            self.texel.img_gpu(&mut Common, tid, dim)
        }

        fn tbuf_img_bound(&mut self, tid: i32, dim: u8) -> bool {
            self.texel.img_bound(tid, dim)
        }

        fn tbuf_image_view(&mut self, tid: i32, dim: u8, actual: &mut VkFormat) -> VkImageView {
            // SAFETY: the out parameter is the caller's.
            unsafe { tbuf::live::vka_tbuf_image_view(tid, dim, actual) }
        }

        fn view_decl(&mut self, tid: i32, dim: u8, view: i32, decl: VkFormat, actual: &mut VkFormat) -> VkImageView {
            id::view_decl(tid, self.cb, dim, view, decl, actual)
        }

        fn view_samp(&mut self, tid: i32, sid: i32, dim: u8, view: i32, actual: &mut VkFormat) -> VkImageView {
            memo::view_samp_rec(tid, sid, self.cb, dim, view, actual)
        }

        fn target(&mut self, tid: i32) -> i32 {
            id::target(tid)
        }

        fn desc(&mut self, tid: i32) -> String {
            id::desc(tid)
        }

        fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView {
            let mut host = self.host();
            self.guest.blank.view(&mut host, dim, storage)
        }

        fn samp_rec(&mut self, sid: i32, fmt: VkFormat) -> VkSampler {
            memo::samp_rec(sid, fmt)
        }

        fn samp_default(&mut self) -> VkSampler {
            // SAFETY: no arguments.
            unsafe { capi::vka_samp_default() }
        }

        fn peek_any(&mut self) -> bool {
            let mut host = self.host();
            self.guest.peek.any(&mut host)
        }

        fn class_open(&mut self) -> bool {
            self.guest.peek.class_open()
        }

        fn class_note(&mut self, key: u64, st: i32, r: &Res, tid: i32, storage: bool) {
            let mut host = self.host();
            self.guest.peek.class_note(&mut host, key, st, r, tid, storage);
        }

        fn tex_peek(&mut self, key: u64, st: i32, r: &Res, view: VkImageView, storage: bool) {
            let mut host = self.host();
            self.guest.peek.tex_peek(&mut host, key, st, r, view, storage);
        }

        fn rtl_pass(&mut self) -> bool {
            self.rtl.pass
        }

        fn rtl_room(&mut self) -> bool {
            self.rtl.room()
        }

        fn rtl_draw(&mut self) -> u32 {
            self.rtl.draw
        }

        fn id_peek(&mut self, tid: i32) -> String {
            id::peek(tid)
        }

        fn samp_peek(&mut self, sid: i32) -> String {
            id::samp_peek(sid)
        }

        fn tbuf_view(&mut self, key: u64, tid: i32, r: &Res, storage: bool) -> VkBufferView {
            let mut host = self.host();
            let q = &self.ub.q;
            let ctx = texel::Ctx { cb: self.cb, tbs_sub: self.tbs_sub, ub: q };
            self.texel.view(&mut Common, &ctx, key, tid, r, storage, |addr, out| guest::cpu_read(&mut host, q, addr, out))
        }

        fn record_view(&mut self, tid: i32, storage: bool) -> VkBufferView {
            // SAFETY: no pointers.
            unsafe { tbuf::live::vka_tbuf_view(tid, c_int::from(storage)) }
        }
    }

}

#[cfg(test)]
mod tests;
