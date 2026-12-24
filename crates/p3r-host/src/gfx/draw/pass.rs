//! The render pass of the draws (`vka_draw.c`: `rp_begin`, `vka_rp_end`, the clears that wait for a pass
//! and the questions the replay asks about the open one). A pass stays open across draws of the same
//! targets and closes at anything else, followed by a barrier.

use super::area::{self, Attached, Place};
use super::rtlog::{fmt_g, RtLog};
use super::shadow::{self, Attach, Copies, Shadows};
use super::unplaced::COUNTS;
use crate::gfx::nvn::draw_state::{DState, PClear};
use crate::gfx::nvn::obj::{Prog, Tex};
use crate::gfx::nvn::rec::{Scissor, SetRt};
use crate::gfx::replay::clears::rt_range;
use crate::gfx::shader::types::Span;
use crate::gfx::tex::registry::TexObj;
use crate::gfx::vka::{Fmt, Img};
use crate::gfx::vk::*;
use crate::{vlog, vred_once};
use std::ptr::addr_of_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Clears that can wait for their pass.
pub const NPC: usize = 16;

/// Whether a pass is open, for those who ask while the draw path holds the state (the texture cache, the
/// G-buffer remaster): the replay's [`State`], written where it opens and ends one.
static OPEN: AtomicBool = AtomicBool::new(false);

/// `vka_rp_is_open`.
pub fn is_open_now() -> bool {
    OPEN.load(Relaxed)
}

/// What the pass asks of the host and the driver.
pub trait Api {
    // ---- textures ----
    /// `vka_tex_get`: the image of a bound texture, made (and filled) in `cb`; null = none.
    fn tex_get(&mut self, t: *const Tex, cb: VkCommandBuffer) -> *mut Img;
    /// The same for a texture object of the replay's own, which stays where it is.
    fn tex_get_obj(&mut self, t: &TexObj, cb: VkCommandBuffer) -> *mut Img;
    fn fmt_of(&mut self, nvn_format: i32) -> Option<Fmt>;
    fn own(&mut self, im: *mut Img, cb: VkCommandBuffer);
    #[allow(clippy::too_many_arguments)]
    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, asp: VkImageAspectFlags, l0: u32, nl: u32, a0: u32, na: u32) -> VkImageView;
    /// `vka_img_written` (`deferred` false) or `vka_img_color_written_nobc` (true: the alias copy is queued
    /// at the pass's end).
    fn written(&mut self, im: *mut Img, level: i32, deferred: bool);
    fn queue_full(&mut self, im: *mut Img);
    #[allow(clippy::too_many_arguments)]
    fn queue_rect(&mut self, im: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32);
    /// The open pass's attachments and their levels.
    fn feedback(&mut self, ims: &[*mut Img], levels: &[u32]);
    fn new_serial(&mut self) -> u64;
    /// Memory that lives as long as the process.
    fn static_buf(&mut self, n: u64, align: u64) -> Option<Span>;
    fn tex_id_of_serial(&mut self, serial: u64) -> i32;
    // ---- commands ----
    fn barrier(&mut self, cb: VkCommandBuffer);
    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32);
    fn copy_image(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkImage, rc: &VkImageCopy);
    fn copy_image_to_buffer(&mut self, cb: VkCommandBuffer, src: VkImage, dst: VkBuffer, rc: &VkBufferImageCopy);
    fn copy_buffer_to_image(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkImage, rc: &VkBufferImageCopy);
    fn begin_rendering(&mut self, cb: VkCommandBuffer, ri: &VkRenderingInfo);
    fn end_rendering(&mut self, cb: VkCommandBuffer);
    fn clear_attachment(&mut self, cb: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect);
    // ---- the rest of the replay ----
    /// `vka_clear_outside`: the clear on the image, outside any pass.
    fn clear_outside(&mut self, c: &PClear);
    /// An occlusion query active in the pass ends inside it.
    fn oq_pass_end(&mut self);
    /// The deferred uniform updates go to guest memory.
    fn ub_flush(&mut self, cb: VkCommandBuffer);
    fn frame(&mut self) -> u64;
    /// Whether draws and dispatches run.
    fn draws_on(&mut self) -> bool;
    fn env_gen(&mut self) -> u32;
    fn env_rt_log(&mut self) -> Option<String>;
}

/// What opening a pass asks of the draw and of the dynamic state.
pub trait Later {
    // target 5: the draw's walked bindings
    fn has_rw_img(&mut self) -> bool;
    fn rast_colors(&mut self) -> u8;
    fn img_alias_colors(&mut self, catt: &[*mut Img; 8], n: usize) -> u8;
    // target 7: feedback loop state and depth / stencil state are set again in each pass
    fn fbl_pass_begin(&mut self);
    fn ds_forget(&mut self);
}

/// The open pass (the C's `R`). Valid as zero bytes; a new pass zeroes it in place.
pub struct Pass {
    pub on: bool,
    pub area: VkRect2D,
    pub full_w: u32,
    pub full_h: u32,
    pub layers: u32,
    pub samples: u32,
    /// The area is narrower than the targets: a draw outside it ends the pass.
    pub area_cut: bool,
    pub ncolor: u32,
    pub cf: [VkFormat; 8],
    pub ckind: [u8; 8],
    pub df: VkFormat,
    pub sf: VkFormat,
    /// Colour targets loaded, and those whose store is DONT_CARE.
    pub c_load: u8,
    pub c_dc: u8,
    pub catt: [*mut Img; 8],
    /// The colour attachments, for the alias copies at the end.
    pub cim: [*mut Img; 8],
    pub clv: [u32; 8],
    pub cl0: [u32; 8],
    pub cnl_ci: [u32; 8],
    pub nci: usize,
    /// The union of the draws' write rectangles (`bc_full`: the whole targets).
    pub bc_full: bool,
    pub bc_x0: u32,
    pub bc_y0: u32,
    pub bc_x1: u32,
    pub bc_y1: u32,
    /// The targets it was opened for.
    pub rt: SetRt,
    pub has_rt: bool,
    /// Each attachment's layers and level size.
    pub cnl: [u32; 8],
    pub dnl: u32,
    pub cext: [VkExtent2D; 8],
    pub dext: VkExtent2D,
    /// A draw of the pass wrote memory.
    pub swrite: bool,
    /// A game barrier was taken inside the pass.
    pub bar_pending: bool,
    /// SET_RT continued the pass; a draw sampled its depth; a draw entered a depth feedback loop.
    pub rt_cont: bool,
    pub dread: bool,
    pub dloop: bool,
    /// The pass wrote its depth / stencil attachment.
    pub dwrote: bool,
    pub bc: Copies,
}

/// Clears waiting for the pass of their targets.
pub struct Clears {
    pub n: usize,
    pub rt: SetRt,
    pub c: [PClear; NPC],
}

/// The pass and what outlives it. Valid as zero bytes but for [`State::init`].
pub struct State {
    pub r: Pass,
    pub pc: Clears,
    /// Draws that did not fit a narrowed area over the same targets: from the second, those keep the
    /// full area for the rest of the submission.
    miss_rt: SetRt,
    miss_n: u32,
    /// Game barriers that came with a pass open: all, taken inside it, ended it later.
    bar_in: u64,
    bar_kept: u64,
    pub bar_late: u64,
    bar_said: (u64, u64, u64),
    dfeed_split: u64,
    dfeed_said: u64,
    dfeed_seen: [u64; 16],
    dfeed_ns: usize,
    dc_logged: u32,
    pub shadows: Shadows,
    pub rtl: RtLog,
}

impl State {
    /// Writes the fields that are not valid as zero bytes into zeroed memory.
    ///
    /// # Safety
    /// `p` points to a zeroed, not yet initialized `State`.
    pub unsafe fn init(p: *mut State) {
        // SAFETY: the caller's contract.
        unsafe {
            addr_of_mut!((*p).shadows).write(Shadows::default());
            addr_of_mut!((*p).rtl).write(RtLog::new());
        }
    }

    pub fn boxed() -> Box<State> {
        let mut b = Box::<State>::new_zeroed();
        // SAFETY: zeroed, and every field but those `init` writes is valid as zero bytes.
        unsafe {
            State::init(b.as_mut_ptr());
            b.assume_init()
        }
    }

    /// A new submission starts the render-area miss count again.
    pub fn miss_reset(&mut self) {
        self.miss_n = 0;
    }

    /// Whether a draw's scissor fits the narrowed area. With targets a miss is counted.
    pub fn area_fits(&mut self, sc: &Scissor, has_sc: bool, d: &DState, rt: Option<&SetRt>) -> bool {
        let r = &self.r;
        if !r.area_cut || d.rast_discard != 0 {
            return true;
        }
        if !has_sc {
            return false;
        }
        let (_, _, x1, y1) = area::scissor(sc);
        let x1 = x1.min(i64::from(r.full_w));
        let y1 = y1.min(i64::from(r.full_h));
        if x1 <= i64::from(r.area.extent.width) && y1 <= i64::from(r.area.extent.height) {
            return true;
        }
        if let Some(rt) = rt {
            if self.miss_n != 0 && area::rt_same(rt, true, &self.miss_rt, true) {
                self.miss_n = self.miss_n.wrapping_add(1);
            } else {
                self.miss_rt = *rt;
                self.miss_n = 1;
            }
        }
        false
    }

    /// The clears that waited, done on their images.
    fn pc_flush(&mut self, a: &mut impl Api) {
        let n = std::mem::replace(&mut self.pc.n, 0);
        for c in &self.pc.c[..n.min(NPC)] {
            a.clear_outside(c);
        }
    }

    fn pc_other(&self, rt: &SetRt, has_rt: bool) -> bool {
        self.pc.n != 0 && !area::rt_same(rt, has_rt, &self.pc.rt, true)
    }

    fn other(&self, rt: &SetRt, has_rt: bool) -> bool {
        !area::rt_same(rt, has_rt, &self.r.rt, self.r.has_rt)
    }

    /// `vka_rp_end`: pending clears first, also when no pass is open; then the open pass ends.
    pub fn end(&mut self, a: &mut impl Api, cb: VkCommandBuffer) {
        if self.pc.n != 0 {
            self.pc_flush(a);
        }
        if !self.r.on {
            return;
        }
        a.oq_pass_end();
        a.end_rendering(cb);
        // the barrier's source: the stages that wrote in this pass
        let mut src = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
        let mut acc = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        if self.r.df != 0 || self.r.sf != 0 {
            src |= VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
            acc |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        }
        if self.r.swrite {
            src |= VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT;
            acc |= VK_ACCESS_SHADER_WRITE_BIT;
        }
        a.barrier_stages(cb, src, acc, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT);
        shadow::flush(a, cb, &mut self.r.bc);
        let r = &self.r;
        for i in 0..r.nci {
            if r.bc_full {
                a.queue_full(r.cim[i]);
            } else if r.bc_x1 > r.bc_x0 && r.bc_y1 > r.bc_y0 {
                a.queue_rect(r.cim[i], r.clv[i], r.cl0[i], r.cnl_ci[i], r.bc_x0, r.bc_y0, r.bc_x1 - r.bc_x0, r.bc_y1 - r.bc_y0);
            }
        }
        a.ub_flush(cb);
        self.r.on = false;
        OPEN.store(false, Relaxed);
        self.r.dloop = false;
        a.feedback(&[], &[]);
    }

    /// `rp_begin`: opens the pass over the bound targets, or keeps the open one. False: it cannot (no
    /// target can be an attachment), logged. `same_targets`: the open pass was opened over these.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        a: &mut impl Api,
        l: &mut impl Later,
        cb: VkCommandBuffer,
        rt: &SetRt,
        has_rt: bool,
        sc: &Scissor,
        has_sc: bool,
        d: &DState,
        same_targets: bool,
    ) -> bool {
        let rw_img = l.has_rw_img();
        if self.r.on {
            if same_targets && self.area_fits(sc, has_sc, d, has_rt.then_some(rt)) {
                if self.r.c_dc == 0 && !rw_img {
                    return true;
                }
                let rmask = l.rast_colors();
                let img = if rw_img { l.img_alias_colors(&self.r.catt, self.r.ncolor as usize) } else { 0 };
                if area::keeps_color_store(self.r.c_load, self.r.c_dc, rmask, img) {
                    return true;
                }
            }
            // different targets, or an image-only store-operation boundary, end the pass at its draw
            self.end(a, cb);
        }
        if self.pc_other(rt, has_rt) {
            self.pc_flush(a);
        }
        // SAFETY: every field of `Pass` is valid as zero bytes; in place, it is large.
        unsafe { std::ptr::write_bytes(&mut self.r, 0, 1) };
        if has_rt {
            self.r.rt = *rt;
        }
        self.r.has_rt = has_rt;

        let mut ca = [VkRenderingAttachmentInfo::default(); 8];
        let (mut w, mut h, mut layers, mut samples) = (u32::MAX, u32::MAX, u32::MAX, 0u32);
        // the attachments' images and levels, for the feedback list
        let mut fb_im = [std::ptr::null_mut::<Img>(); 9];
        let mut fb_lv = [0u32; 9];
        let mut nfb = 0;
        let n = if has_rt { rt.n.clamp(0, 8) as usize } else { 0 };
        for i in 0..n {
            ca[i] = attachment(VkImageView::NULL);
            let t = rt.color[i];
            if t.is_null() {
                continue;
            }
            let im = a.tex_get(t, cb);
            if im.is_null() {
                continue;
            }
            let has_cview = rt.has_cview[i] != 0;
            let cview = &rt.cview[i];
            // SAFETY: the record's texture snapshot.
            let t_format = unsafe { (*t).d.format };
            let Some(f) = a.fmt_of(if has_cview && cview.set_format() { i32::from(cview.format) } else { t_format }) else { continue };
            // SAFETY: the cache's image.
            let kind = unsafe { (*im).f.kind };
            let mut shadowed: Option<Attach> = None;
            if kind >= 3 && f.kind < 3 {
                // a depth texture drawn through a colour view uses its colour shadow
                shadowed = self.shadows.z_attach(a, cb, &mut self.r.bc, cview, has_cview, i as u32, im, &f);
            }
            if shadowed.is_none() {
                // SAFETY: the cache's image.
                let usage = unsafe { (*im).usage };
                if usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT == 0 || f.kind >= 3 {
                    if f.kind < 3 {
                        shadowed = self.shadows.bc_attach(a, cb, &mut self.r.bc, cview, has_cview, im, &f);
                    }
                    if shadowed.is_none() {
                        vred_once!("colour target {} (format {:#x}) cannot be a Vulkan colour attachment: not drawn into", i, t_format as u32);
                        continue;
                    }
                }
            }
            if let Some(s) = shadowed {
                ca[i].imageView = s.view;
                self.r.cf[i] = f.view;
                self.r.ckind[i] = f.kind;
                samples = 1;
                fb_im[nfb] = s.sh;
                fb_lv[nfb] = 0;
                nfb += 1;
                self.r.cnl[i] = s.nl;
                self.r.cext[i] = VkExtent2D { width: s.w, height: s.h };
                w = w.min(s.w);
                h = h.min(s.h);
                layers = layers.min(s.nl);
                continue;
            }
            // (a 3D image without the attachment usage was refused above)
            // SAFETY: the cache's image.
            let (lv, l0, nl) = rt_range(unsafe { &*im }, cview, has_cview);
            // SAFETY: the cache's image.
            let (levels, im_samples) = unsafe { ((*im).levels, (*im).samples) };
            if lv >= levels || nl == 0 {
                continue;
            }
            if samples != 0 && im_samples != samples {
                vred_once!("colour targets of different sample counts");
                continue;
            }
            // a zero-shared image gets memory of its own before it is drawn into: no pass is open here
            a.own(im, cb);
            let ty = if nl > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D };
            let v = a.view(im, f.view, ty, VK_IMAGE_ASPECT_COLOR_BIT, lv, 1, l0, nl);
            if v == VkImageView::NULL {
                continue;
            }
            ca[i].imageView = v;
            self.r.cf[i] = f.view;
            self.r.ckind[i] = f.kind;
            self.r.catt[i] = im;
            samples = im_samples;
            fb_im[nfb] = im;
            fb_lv[nfb] = lv;
            nfb += 1;
            let k = self.r.nci;
            self.r.cim[k] = im;
            self.r.clv[k] = lv;
            self.r.cl0[k] = l0;
            self.r.cnl_ci[k] = nl;
            self.r.nci = k + 1;
            let (lw, lh) = level_size(im, lv);
            self.r.cnl[i] = nl;
            self.r.cext[i] = VkExtent2D { width: lw, height: lh };
            w = w.min(lw);
            h = h.min(lh);
            layers = layers.min(nl);
            a.written(im, lv as i32, true);
        }
        self.r.ncolor = n as u32;

        let mut da = VkRenderingAttachmentInfo::default();
        let (mut has_d, mut has_s) = (false, false);
        if has_rt && !rt.depth.is_null() {
            let t = rt.depth;
            // SAFETY: the record's texture snapshot.
            let t_format = unsafe { (*t).d.format };
            let im = a.tex_get(t, cb);
            if !im.is_null() {
                // SAFETY: the cache's image.
                let (kind, usage, im_samples) = unsafe { ((*im).f.kind, (*im).usage, (*im).samples) };
                if kind >= 3 && usage & VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT != 0 && (samples == 0 || im_samples == samples) {
                    // SAFETY: the cache's image.
                    let (lv, l0, nl) = rt_range(unsafe { &*im }, &rt.dview, rt.has_dview != 0);
                    // SAFETY: the cache's image.
                    let (levels, vk, aspect) = unsafe { ((*im).levels, (*im).f.vk, (*im).aspect) };
                    let mut v = VkImageView::NULL;
                    if lv < levels && nl != 0 {
                        a.own(im, cb);
                        let ty = if nl > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D };
                        v = a.view(im, vk, ty, aspect, lv, 1, l0, nl);
                    }
                    if v != VkImageView::NULL {
                        da = attachment(v);
                        if aspect & VK_IMAGE_ASPECT_DEPTH_BIT != 0 {
                            has_d = true;
                            self.r.df = vk;
                        }
                        if aspect & VK_IMAGE_ASPECT_STENCIL_BIT != 0 {
                            has_s = true;
                            self.r.sf = vk;
                        }
                        // SAFETY: the cache's image.
                        samples = unsafe { (*im).samples };
                        fb_im[nfb] = im;
                        fb_lv[nfb] = lv;
                        nfb += 1;
                        let (lw, lh) = level_size(im, lv);
                        self.r.dnl = nl;
                        self.r.dext = VkExtent2D { width: lw, height: lh };
                        w = w.min(lw);
                        h = h.min(lh);
                        layers = layers.min(nl);
                        a.written(im, -1, false);
                    }
                } else {
                    vred_once!("depth target (format {:#x}) cannot be a Vulkan depth attachment: drawn without depth", t_format as u32);
                }
            }
        }
        if w == u32::MAX {
            // no attachment at all (rasterizer discard, or targets Vulkan cannot take): the viewport's size,
            // for side effects
            if d.has_vp == 0 {
                vred_once!("a draw with no render target and no viewport: skipped");
                return false;
            }
            w = (d.vp[0][2].abs() as u32).max(1);
            h = (d.vp[0][3].abs() as u32).max(1);
            layers = 1;
        }
        self.r.full_w = w;
        self.r.full_h = h;
        self.r.area_cut = false;
        let second_miss = self.miss_n >= 2 && has_rt && area::rt_same(rt, true, &self.miss_rt, true);
        let (mut aw, mut ah) = (w, h);
        if let Some(c) = area::cut(w, h, has_sc.then_some(sc), d.rast_discard != 0, self.pc.n != 0, second_miss) {
            (aw, ah) = c;
            self.r.area_cut = true;
        }
        self.r.area = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: aw, height: ah } };
        self.r.layers = layers;
        self.r.samples = if samples != 0 { samples } else { 1 };
        (self.r.bc_full, self.r.bc_x0, self.r.bc_y0, self.r.bc_x1, self.r.bc_y1) = (false, w, h, 0, 0);

        // The pending clears of these targets: the load operation when one covers its attachment and the
        // attachment is the render area, else inside the pass when the rectangle fits, else before it.
        let mut late = [0usize; NPC];
        let (mut nlate, mut late_c) = (0, 0u8);
        let mut sa = da;
        let mut color = 0u8;
        for (i, c) in ca.iter().enumerate().take(n) {
            color |= u8::from(c.imageView != VkImageView::NULL) << i;
        }
        for k in 0..self.pc.n.min(NPC) {
            let at = Attached {
                ncolor: n,
                color,
                layers,
                cnl: &self.r.cnl,
                cext: &self.r.cext,
                dnl: self.r.dnl,
                dext: self.r.dext,
                depth: has_d,
                stencil: has_s,
            };
            let c = &self.pc.c[k];
            match area::place(c, &at, w, h, nlate != 0) {
                Place::Load => {
                    if c.ci >= 0 {
                        let i = c.ci as usize;
                        ca[i].loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
                        ca[i].clearValue = c.r#in;
                        self.r.bc_full = true;
                    } else {
                        // SAFETY: a depth / stencil clear holds that alternative.
                        let v = unsafe { c.r#in.depthStencil };
                        if c.asp & VK_IMAGE_ASPECT_DEPTH_BIT != 0 {
                            da.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
                            da.clearValue.depthStencil.depth = v.depth;
                        }
                        if c.asp & VK_IMAGE_ASPECT_STENCIL_BIT != 0 {
                            sa.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
                            sa.clearValue.depthStencil.stencil = v.stencil;
                        }
                    }
                }
                Place::Inside => {
                    if c.ci >= 0 {
                        self.r.bc_full = true;
                        late_c |= 1 << c.ci;
                    }
                    late[nlate] = k;
                    nlate += 1;
                }
                Place::Outside => a.clear_outside(c),
            }
        }

        // A loaded colour written only by shader image stores must not be stored over them.
        let img_mask = if rw_img { l.img_alias_colors(&self.r.catt, n) } else { 0 };
        let rmask = if img_mask != 0 { l.rast_colors() } else { 0 };
        for i in 0..n {
            if ca[i].imageView == VkImageView::NULL {
                continue;
            }
            let loaded = ca[i].loadOp == VK_ATTACHMENT_LOAD_OP_LOAD && late_c >> i & 1 == 0;
            if loaded {
                self.r.c_load |= 1 << i;
            }
            if loaded && img_mask >> i & 1 != 0 && rmask >> i & 1 == 0 {
                ca[i].storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
                self.r.c_dc |= 1 << i;
                let seen = self.dc_logged;
                self.dc_logged = seen.wrapping_add(1);
                if seen < 4 {
                    vlog!("image-only color attachment {} ({}x{} format {}): storeOp DONT_CARE", i, w, h, self.r.cf[i]);
                }
            }
        }

        a.feedback(&fb_im[..nfb], &fb_lv[..nfb]);
        l.fbl_pass_begin();
        let ri = VkRenderingInfo {
            renderArea: self.r.area,
            layerCount: layers,
            colorAttachmentCount: n as u32,
            pColorAttachments: ca.as_ptr(),
            pDepthAttachment: if has_d { &da } else { std::ptr::null() },
            pStencilAttachment: if has_s { &sa } else { std::ptr::null() },
            ..Default::default()
        };
        a.begin_rendering(cb, &ri);
        self.r.on = true;
        OPEN.store(true, Relaxed);
        COUNTS.render_pass();
        l.ds_forget();
        // a depth or stencil clear at the pass's begin is a write of the pass
        let ds = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
        self.r.dwrote = (has_d && da.loadOp == VK_ATTACHMENT_LOAD_OP_CLEAR)
            || (has_s && sa.loadOp == VK_ATTACHMENT_LOAD_OP_CLEAR)
            || late[..nlate].iter().any(|&k| self.pc.c[k].asp & ds != 0);
        let generation = a.env_gen();
        self.rtl.pass = self.rtl.size(generation, || a.env_rt_log(), w, h);
        self.rtl.draw = 0;
        if self.rtl.pass && self.rtl.room() {
            let zs = (has_d.then_some(&da), has_s.then_some(&sa));
            self.log_pass(a, rt, has_rt, &ca[..n], zs, (w, h, layers), nlate);
        }
        for &k in &late[..nlate] {
            let c = &self.pc.c[k];
            let att = VkClearAttachment { aspectMask: c.asp, colorAttachment: if c.ci >= 0 { c.ci as u32 } else { 0 }, clearValue: c.r#in };
            let cr = VkClearRect { rect: c.rc, baseArrayLayer: 0, layerCount: layers };
            a.clear_attachment(cb, &att, &cr);
        }
        self.pc.n = 0;
        true
    }

    /// The pass's targets, for `DM_VK_RT_LOG`.
    #[allow(clippy::too_many_arguments)]
    fn log_pass(
        &mut self,
        a: &mut impl Api,
        rt: &SetRt,
        has_rt: bool,
        ca: &[VkRenderingAttachmentInfo],
        (dp, sp): (Option<&VkRenderingAttachmentInfo>, Option<&VkRenderingAttachmentInfo>),
        (w, h, layers): (u32, u32, u32),
        nlate: usize,
    ) {
        // the C's buffer holds 599 characters
        const ROOM: usize = 600;
        let load = |x: &VkRenderingAttachmentInfo| if x.loadOp == VK_ATTACHMENT_LOAD_OP_CLEAR { "CLEAR" } else { "LOAD" };
        let mut b = String::new();
        for (i, att) in ca.iter().enumerate() {
            if b.len() >= ROOM || att.imageView == VkImageView::NULL {
                continue;
            }
            let t = if has_rt { rt.color[i] } else { std::ptr::null() };
            // SAFETY: the record's texture snapshot when not null.
            let serial = if t.is_null() { 0 } else { unsafe { (*t).serial } };
            let id = if t.is_null() { 0 } else { a.tex_id_of_serial(serial) };
            b.push_str(&format!(" c{i} serial {serial} id {id} VkFormat {} {}", self.r.cf[i], load(att)));
            if att.loadOp == VK_ATTACHMENT_LOAD_OP_CLEAR && b.len() < ROOM {
                // SAFETY: both alternatives are four 32-bit words.
                let (f, u) = unsafe { (att.clearValue.color.float32, att.clearValue.color.uint32) };
                b.push_str(&format!(
                    " ({} {} {} {} / {:08x} {:08x} {:08x} {:08x})",
                    fmt_g(f[0]), fmt_g(f[1]), fmt_g(f[2]), fmt_g(f[3]), u[0], u[1], u[2], u[3]
                ));
            }
        }
        if let Some(x) = dp.filter(|_| b.len() < ROOM) {
            // SAFETY: the record's texture snapshot when not null.
            let serial = if rt.depth.is_null() { 0 } else { unsafe { (*rt.depth).serial } };
            // SAFETY: the depth attachment holds that alternative.
            let z = unsafe { x.clearValue.depthStencil.depth };
            b.push_str(&format!(" depth serial {serial} VkFormat {} {} {}", self.r.df, load(x), fmt_g(z)));
        }
        if let Some(x) = sp.filter(|_| b.len() < ROOM) {
            // SAFETY: the stencil attachment holds that alternative.
            let s = unsafe { x.clearValue.depthStencil.stencil };
            b.push_str(&format!(" stencil {} {s}", load(x)));
        }
        b.truncate(ROOM - 1);
        vlog!(
            "rt log pass {} begin: frame {} {}x{}x{}, {} late clears:{}",
            COUNTS.render_passes().wrapping_add(1),
            a.frame(),
            w,
            h,
            layers,
            nlate,
            b
        );
    }

    /// `vka_rtlog_skip`: a draw the replay does not record into a logged pass: why, with the bound programs'
    /// keys. `key_of(prog, stage)`: the shader's key, 0 when there is none.
    pub fn rtlog_skip(&mut self, a: &mut impl Api, rt: &SetRt, has_rt: bool, d: &DState, why: &str, mut key_of: impl FnMut(*const Prog, usize) -> u64) {
        if !has_rt {
            return;
        }
        let t = if rt.n > 0 && !rt.color[0].is_null() { rt.color[0] } else { rt.depth };
        if t.is_null() {
            return;
        }
        // SAFETY: the record's texture snapshot.
        let (w, h, serial) = unsafe { ((*t).d.width, (*t).d.height, (*t).serial) };
        let generation = a.env_gen();
        if !self.rtl.size(generation, || a.env_rt_log(), w, h) || !self.rtl.room() {
            return;
        }
        vlog!(
            "rt log draw: frame {} into {}x{} (colour 0 serial {}): vertex {:016x} mesh {:016x} fragment {:016x} {}",
            a.frame(),
            w,
            h,
            serial,
            key_of(d.bst[0], 0),
            key_of(d.bst[7], 7),
            key_of(d.bst[1], 1),
            why
        );
    }

    /// `vka_rp_set_rt`: a SET_RT while the pass stays open notes a continuation of the same targets.
    pub fn set_rt(&mut self, rt: &SetRt) {
        if self.r.on && area::rt_same(rt, true, &self.r.rt, self.r.has_rt) {
            self.r.rt_cont = true;
        }
    }

    /// `vka_rp_game_barrier`: true = taken inside the open pass. A pass with shader writes ends instead.
    pub fn game_barrier(&mut self) -> bool {
        if !self.r.on {
            return false;
        }
        self.bar_in = self.bar_in.wrapping_add(1);
        if self.r.swrite {
            return false;
        }
        self.r.bar_pending = true;
        self.bar_kept = self.bar_kept.wrapping_add(1);
        true
    }

    pub fn is_open(&self) -> bool {
        self.r.on
    }

    pub fn open_for(&self, rt: &SetRt, has_rt: bool) -> bool {
        self.r.on && !self.other(rt, has_rt)
    }

    /// `vka_rp_depth`: whether the open pass has a depth or stencil attachment, and its render area.
    pub fn depth(&self) -> (bool, u32, u32) {
        (self.r.on && (self.r.df != 0 || self.r.sf != 0), self.r.area.extent.width, self.r.area.extent.height)
    }

    /// The draw about to come may start a new part of the submission.
    pub fn split_ok(&self, rt: &SetRt, has_rt: bool) -> bool {
        if self.r.on {
            self.other(rt, has_rt)
        } else if self.pc.n != 0 {
            has_rt && self.pc_other(rt, true)
        } else {
            true
        }
    }

    /// Before a clear of these targets records anything: a pass over other targets ends, pending clears of
    /// other targets are done.
    pub fn prep_clear(&mut self, a: &mut impl Api, cb: VkCommandBuffer, rt: &SetRt, has_rt: bool) {
        if self.r.on {
            if self.other(rt, has_rt) {
                self.end(a, cb);
            }
        } else if self.pc_other(rt, has_rt) {
            self.pc_flush(a);
        }
    }

    /// `vka_rp_clear`: a clear of a bound target inside the pass over those targets, or waiting for it.
    /// False: not here, the caller ends the pass and clears outside.
    pub fn clear(&mut self, a: &mut impl Api, cb: VkCommandBuffer, rt: &SetRt, has_rt: bool, c: &PClear) -> bool {
        if cb.is_null() || !has_rt || !a.draws_on() {
            return false;
        }
        if self.r.on && self.other(rt, has_rt) {
            return false;
        }
        if !self.r.on {
            if self.pc.n != 0 && (self.pc_other(rt, has_rt) || self.pc.n >= NPC) {
                self.pc_flush(a);
            }
            if self.pc.n == 0 {
                self.pc.rt = *rt;
            }
            self.pc.c[self.pc.n] = *c;
            self.pc.n += 1;
            return true;
        }
        let r = &self.r;
        let (ci, nl, rc) = (c.ci, c.nl, c.rc);
        let refused = if ci >= 0 {
            let i = ci as usize;
            i >= 8 || r.cf[i] == 0 || r.c_dc >> i & 1 != 0 || r.cnl[i] != nl || nl != r.layers
        } else {
            (c.asp & VK_IMAGE_ASPECT_DEPTH_BIT != 0 && r.df == 0)
                || (c.asp & VK_IMAGE_ASPECT_STENCIL_BIT != 0 && r.sf == 0)
                || r.dnl != nl
                || nl != r.layers
        };
        if refused {
            return false;
        }
        if (rc.offset.x as u32).wrapping_add(rc.extent.width) > r.area.extent.width
            || (rc.offset.y as u32).wrapping_add(rc.extent.height) > r.area.extent.height
        {
            return false;
        }
        let att = VkClearAttachment { aspectMask: c.asp, colorAttachment: if ci >= 0 { ci as u32 } else { 0 }, clearValue: c.r#in };
        let cr = VkClearRect { rect: rc, baseArrayLayer: 0, layerCount: nl };
        // a clear adds no samples on NVN: outside any occlusion query
        a.oq_pass_end();
        if ci >= 0 {
            self.r.bc_full = true;
        }
        a.clear_attachment(cb, &att, &cr);
        if c.asp & (VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT) != 0 {
            self.r.dwrote = true;
        }
        true
    }

    /// A pass is ended before a draw that samples the depth it wrote. `key`: the fragment shader's, 0 when
    /// there is none.
    pub fn dfeed_note(&mut self, key: u64) {
        self.dfeed_split = self.dfeed_split.wrapping_add(1);
        if !self.dfeed_seen[..self.dfeed_ns].contains(&key) && self.dfeed_ns < 16 {
            self.dfeed_seen[self.dfeed_ns] = key;
            self.dfeed_ns += 1;
            vlog!(
                "depth feedback split: fragment {:016x} samples the depth its pass wrote ({} x {}): the pass ends before it ({} shaders so far; DM_VK_DEPTH_FEEDBACK_SPLIT=0: as before)",
                key,
                self.r.area.extent.width,
                self.r.area.extent.height,
                self.dfeed_ns
            );
        }
    }

    /// `vka_rp_dfeed_stats`.
    pub fn dfeed_stats(&mut self, frames: f64) -> String {
        let mut s = String::new();
        if frames > 0.0 && self.dfeed_split != self.dfeed_said {
            s = format!(
                "depth feedback splits per frame: {:.1} (a pass ended before a draw sampling the depth / stencil it wrote)",
                self.dfeed_split.wrapping_sub(self.dfeed_said) as f64 / frames
            );
        }
        self.dfeed_said = self.dfeed_split;
        s
    }

    /// `vka_rp_bar_stats`.
    pub fn bar_stats(&mut self, frames: f64) -> String {
        let (i0, k0, l0) = self.bar_said;
        let mut s = String::new();
        if frames > 0.0 && self.bar_in != i0 {
            s = format!(
                "game barriers inside a draw pass per frame: {:.1}, {:.1} taken inside it (DM_VK_BAR_KEEP), {:.1} of those ended it later at a draw sampling its targets or writing memory",
                self.bar_in.wrapping_sub(i0) as f64 / frames,
                self.bar_kept.wrapping_sub(k0) as f64 / frames,
                self.bar_late.wrapping_sub(l0) as f64 / frames
            );
        }
        self.bar_said = (self.bar_in, self.bar_kept, self.bar_late);
        s
    }
}

fn attachment(view: VkImageView) -> VkRenderingAttachmentInfo {
    VkRenderingAttachmentInfo {
        imageView: view,
        imageLayout: VK_IMAGE_LAYOUT_GENERAL,
        loadOp: VK_ATTACHMENT_LOAD_OP_LOAD,
        storeOp: VK_ATTACHMENT_STORE_OP_STORE,
        ..Default::default()
    }
}

fn level_size(im: *const Img, lv: u32) -> (u32, u32) {
    // SAFETY: the cache's image.
    let (w, h) = unsafe { ((*im).w, (*im).h) };
    (if w >> lv != 0 { w >> lv } else { 1 }, if h >> lv != 0 { h >> lv } else { 1 })
}

#[cfg(test)]
mod tests;
