//! The driver's and the rest of the host's part of the render pass.

use super::live::{on, Live};
use super::pass::{Api, Later};
use super::{ubdefer, Draw};
use crate::gfx::nvn::draw_state::{DState, PClear};
use crate::gfx::nvn::obj::{Prog, Tex};
use crate::gfx::nvn::rec::{Scissor, SetRt};
use crate::gfx::shader::types::{ProgSh, Span};
use crate::gfx::tex::registry::TexObj;
use crate::gfx::tex::wback::Bc;
use crate::gfx::vka::{self, Fmt, Img};
use crate::gfx::vk::*;
use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

unsafe extern "C" {
    // gfx/ctl/live.rs
    static vka_env_gen: AtomicU32;
    fn vka_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int;
}

/// The real calls, with the pending uniform updates the pass's end flushes.
pub struct PassLive<'a> {
    pub ub: &'a mut ubdefer::Pending,
}

impl Api for PassLive<'_> {
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img {
        // SAFETY: the record's texture snapshot; `tex_t` and `TexObj` are one layout.
        crate::gfx::tex::get::get(unsafe { &*t.cast::<TexObj>() }, cb)
    }

    fn tex_get_obj(&mut self, t: &TexObj, cb: VkCommandBuffer) -> *mut Img {
        crate::gfx::tex::get::get(t, cb)
    }

    fn fmt_of(&mut self, nvn_format: i32) -> Option<Fmt> {
        let mut f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 0, bw: 0, bh: 0 };
        // SAFETY: the out parameter is a local.
        (unsafe { crate::gfx::tex::capi::vka_fmt_of(nvn_format, &mut f) } != 0).then_some(f)
    }

    fn own(&mut self, im: *mut Img, cb: VkCommandBuffer) {
        crate::gfx::tex::own::tex_own(im, cb);
    }

    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, asp: VkImageAspectFlags, l0: u32, nl: u32, a0: u32, na: u32) -> VkImageView {
        crate::gfx::tex::views::view(im, fmt, ty, asp, l0, nl, a0, na, None)
    }

    fn written(&mut self, im: *mut Img, level: i32, deferred: bool) {
        let bc = if deferred { Bc::Deferred } else { Bc::Full };
        crate::gfx::tex::wback::written(im, level, bc, "gfx/draw/pass_live.rs", line!() as i32);
    }

    fn queue_full(&mut self, im: *mut Img) {
        crate::gfx::tex::sync::queue_full(im);
    }

    fn queue_rect(&mut self, im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
        crate::gfx::tex::sync::queue_rect(im, lv, l0, nl, x, y, w, h);
    }

    fn feedback(&mut self, ims: &[*mut Img], levels: &[u32]) {
        crate::gfx::tex::viewof::feedback(ims, levels);
    }

    fn new_serial(&mut self) -> u64 {
        crate::gfx::nvn::sys::new_serial()
    }

    fn static_buf(&mut self, n: u64, align: u64) -> Option<Span> {
        let mut s = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        // SAFETY: the caller's out parameter.
        (unsafe { crate::gfx::shader::capi::vka_static(n, align, &mut s) } != 0).then_some(s)
    }

    fn tex_id_of_serial(&mut self, serial: u64) -> i32 {
        // SAFETY: no pointers.
        unsafe { crate::gfx::tex::capi::vka_tex_id_of_serial(serial) }
    }

    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Pass);
    }

    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32) {
        crate::gfx::tex::barrier::stages(cb, src, src_access, dst, dst_access);
    }

    fn copy_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, rc: &VkImageCopy) {
        // SAFETY: recording, outside a pass; both images in the general layout.
        unsafe { vka::vkCmdCopyImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_GENERAL, 1, rc) };
    }

    fn copy_image_to_buffer(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkBuffer, rc: &VkBufferImageCopy) {
        // SAFETY: as above.
        unsafe { vka::vkCmdCopyImageToBuffer(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, 1, rc) };
    }

    fn copy_buffer_to_image(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkImage, rc: &VkBufferImageCopy) {
        // SAFETY: as above.
        unsafe { vka::vkCmdCopyBufferToImage(cb, src, dst, VK_IMAGE_LAYOUT_GENERAL, 1, rc) };
    }

    fn begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo) {
        crate::gfx::tex::refresh::flush(cb);
        // its draws may store
        crate::gfx::tex::refresh::barrier();
        // SAFETY: recording; the attachment structs outlive the call.
        unsafe { vka::vkCmdBeginRendering(cb, ri) };
    }

    fn end_rendering(&mut self, cb: VkCommandBuffer) {
        // SAFETY: a pass is open in `cb`.
        unsafe { vka::vkCmdEndRendering(cb) };
    }

    fn clear_attachment(&mut self, cb: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect) {
        // SAFETY: a pass is open in `cb`.
        unsafe { vka::vkCmdClearAttachments(cb, 1, ca, 1, cr) };
    }

    fn clear_outside(&mut self, c: &PClear) {
        // SAFETY: a whole clear the draw path was given.
        unsafe { crate::gfx::replay::capi::vka_clear_outside(c) };
    }

    fn oq_pass_end(&mut self) {
        // SAFETY: no arguments.
        unsafe { crate::gfx::replay::capi::vka_oq_pass_end() };
    }

    fn ub_flush(&mut self, cb: VkCommandBuffer) {
        self.ub.flush(&mut Live, cb);
    }

    fn frame(&mut self) -> u64 {
        // SAFETY: no arguments.
        unsafe { crate::gfx::replay::capi::vka_frame() }
    }

    fn draws_on(&mut self) -> bool {
        on()
    }

    fn env_gen(&mut self) -> u32 {
        // SAFETY: an atomic there too.
        unsafe { vka_env_gen.load(Relaxed) }
    }

    fn env_rt_log(&mut self) -> Option<String> {
        let mut b = [0u8; 64];
        // SAFETY: the buffer holds its length.
        let set = unsafe { vka_env_str(c"DM_VK_RT_LOG".as_ptr(), b.as_mut_ptr().cast(), b.len()) };
        (set != 0).then(|| String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned())
    }
}

impl Draw {
    /// `vka_rp_end`.
    pub fn rp_end(&mut self) {
        self.pass.end(&mut PassLive { ub: &mut self.ub }, self.cb);
    }

    /// `rp_begin`.
    #[allow(clippy::too_many_arguments)]
    pub fn rp_begin(&mut self, l: &mut impl Later, rt: &SetRt, has_rt: bool, sc: &Scissor, has_sc: bool, d: &DState, same_targets: bool) -> bool {
        self.pass.begin(&mut PassLive { ub: &mut self.ub }, l, self.cb, rt, has_rt, sc, has_sc, d, same_targets)
    }

    /// `vka_rp_clear`.
    pub fn rp_clear(&mut self, rt: &SetRt, has_rt: bool, c: &PClear) -> bool {
        self.pass.clear(&mut PassLive { ub: &mut self.ub }, self.cb, rt, has_rt, c)
    }

    /// `vka_rp_prep_clear`.
    pub fn rp_prep_clear(&mut self, rt: &SetRt, has_rt: bool) {
        self.pass.prep_clear(&mut PassLive { ub: &mut self.ub }, self.cb, rt, has_rt);
    }

    /// `vka_draw_cb_switch`: the submission goes on in another command buffer, whose state is not set.
    /// `dyn_invalidate`: target 7's.
    pub fn cb_switch(&mut self, cb: VkCommandBuffer, dyn_invalidate: impl FnOnce()) {
        self.cb = cb;
        dyn_invalidate();
    }

    /// `vka_rtlog_skip`.
    pub fn rtlog_skip(&mut self, rt: &SetRt, has_rt: bool, d: &DState, why: &str) {
        self.pass.rtlog_skip(&mut PassLive { ub: &mut self.ub }, rt, has_rt, d, why, key_of);
    }
}

/// The key of a program's shader at a stage, 0 when there is none.
fn key_of(p: *const Prog, st: usize) -> u64 {
    let mut ps = ProgSh { sh: [std::ptr::null_mut(); 8], bad: 0 };
    if p.is_null() || crate::gfx::shader::programs::prog_shaders(p.cast(), &mut ps) == 0 || ps.sh[st].is_null() {
        return 0;
    }
    // SAFETY: shaders live as long as the process.
    unsafe { (*ps.sh[st]).key }
}
