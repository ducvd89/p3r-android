use super::*;
use crate::gfx::tex_layout::{TARGET_2D, TARGET_3D};

const RGBA8: i32 = 1;
const D32: i32 = 2;
const BC1: i32 = 3;
const RGBA16UI: i32 = 4;

fn fmt(n: i32) -> Fmt {
    let f = |vk, kind, bpb, block| Fmt { vk, view: vk, kind, srgb: 0, bpb, bw: block, bh: block };
    match n {
        RGBA8 => f(VK_FORMAT_R8G8B8A8_UNORM, 0, 4, 1),
        D32 => f(VK_FORMAT_D32_SFLOAT, 3, 4, 1),
        BC1 => f(VK_FORMAT_BC1_RGB_UNORM_BLOCK, 0, 8, 4),
        RGBA16UI => f(VK_FORMAT_R16G16B16A16_UINT, 1, 8, 1),
        // R32F, the colour view of a D32
        _ => f(VK_FORMAT_R32_SFLOAT, 0, 4, 1),
    }
}

/// An image and the texture object bound to it.
struct Bound {
    im: Box<Img>,
    tex: Box<Tex>,
}

fn bound(format: i32, w: u32, h: u32, serial: u64) -> Bound {
    // SAFETY: integers, raw pointers and arrays of those.
    let mut im: Box<Img> = unsafe { Box::new(std::mem::zeroed()) };
    im.f = fmt(format);
    (im.w, im.h, im.depth, im.layers, im.levels, im.samples) = (w, h, 1, 1, 8, 1);
    im.d.target = TARGET_2D;
    im.d.format = format;
    im.serial = serial;
    im.img = VkImage(serial as _);
    let depth = im.f.kind >= 3;
    im.usage = if depth { VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT } else if format == BC1 { 0 } else { VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT };
    im.aspect = if depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT };
    let mut tex = Box::new(Tex::new());
    tex.d.format = format;
    (tex.d.width, tex.d.height) = (w, h);
    tex.serial = serial;
    Bound { im, tex }
}

#[derive(Default)]
struct Fake {
    log: Vec<String>,
    images: Vec<(*const Tex, *mut Img)>,
    shadows: Vec<(u64, Box<Img>)>,
    views: usize,
    serial: u64,
    rt_log: Option<String>,
}

impl Fake {
    fn bind(&mut self, b: &mut Bound) -> *const Tex {
        let t: *const Tex = &*b.tex;
        self.images.push((t, &mut *b.im));
        t
    }
    fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
}

impl Api for Fake {
    fn tex_get(&mut self, t: *const Tex, _: VkCommandBuffer) -> *mut Img {
        self.images.iter().find(|e| e.0 == t).map_or(std::ptr::null_mut(), |e| e.1)
    }
    fn tex_get_obj(&mut self, t: &TexObj, _: VkCommandBuffer) -> *mut Img {
        if let Some(e) = self.shadows.iter_mut().find(|e| e.0 == t.serial) {
            return &mut *e.1;
        }
        let mut b = bound(t.d.format, t.d.width, t.d.height, t.serial);
        b.im.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
        let p: *mut Img = &mut *b.im;
        self.shadows.push((t.serial, b.im));
        p
    }
    fn fmt_of(&mut self, n: i32) -> Option<Fmt> {
        Some(fmt(n))
    }
    fn own(&mut self, _: *mut Img, _: VkCommandBuffer) {}
    fn view(&mut self, _: *mut Img, _: VkFormat, _: VkImageViewType, _: VkImageAspectFlags, _: u32, _: u32, _: u32, _: u32) -> VkImageView {
        self.views += 1;
        VkImageView(self.views as _)
    }
    fn written(&mut self, im: *mut Img, level: i32, deferred: bool) {
        // SAFETY: a test's image.
        let s = unsafe { (*im).serial };
        self.log.push(format!("written {s} {level} {deferred}"));
    }
    fn queue_full(&mut self, im: *mut Img) {
        // SAFETY: a test's image.
        let s = unsafe { (*im).serial };
        self.log.push(format!("full {s}"));
    }
    fn queue_rect(&mut self, _: *mut Img, lv: u32, l0: u32, nl: u32, x: u32, y: u32, w: u32, h: u32) {
        self.log.push(format!("rect {lv} {l0} {nl} {x} {y} {w} {h}"));
    }
    fn feedback(&mut self, ims: &[*mut Img], _: &[u32]) {
        self.log.push(format!("feedback {}", ims.len()));
    }
    fn new_serial(&mut self) -> u64 {
        self.serial += 1;
        1000 + self.serial
    }
    fn static_buf(&mut self, n: u64, align: u64) -> Option<Span> {
        self.log.push(format!("static {n} {align}"));
        Some(Span { buf: VkBuffer(9), ptr: std::ptr::null_mut(), off: 64 })
    }
    fn tex_id_of_serial(&mut self, _: u64) -> i32 {
        7
    }
    fn barrier(&mut self, _: VkCommandBuffer) {
        self.log.push("barrier".into());
    }
    fn barrier_stages(&mut self, _: VkCommandBuffer, a: u32, b: u32, c: u32, d: u32) {
        self.log.push(format!("stages {a:#x} {b:#x} {c:#x} {d:#x}"));
    }
    fn copy_image(&mut self, _: VkCommandBuffer, _: VkImage, _: VkImage, rc: &VkImageCopy) {
        self.log.push(format!("copy {}x{}x{}", rc.extent.width, rc.extent.height, rc.extent.depth));
    }
    fn copy_image_to_buffer(&mut self, _: VkCommandBuffer, _: VkImage, _: VkBuffer, rc: &VkBufferImageCopy) {
        self.log.push(format!("i2b {} {}", rc.imageSubresource.aspectMask, rc.bufferOffset));
    }
    fn copy_buffer_to_image(&mut self, _: VkCommandBuffer, _: VkBuffer, _: VkImage, rc: &VkBufferImageCopy) {
        self.log.push(format!("b2i {} {}", rc.imageSubresource.aspectMask, rc.bufferOffset));
    }
    fn begin_rendering(&mut self, _: VkCommandBuffer, ri: &VkRenderingInfo) {
        let n = ri.colorAttachmentCount as usize;
        // SAFETY: the pass's arrays.
        let ca = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(ri.pColorAttachments, n) } };
        let mut s = format!("begin {}x{} l{}", ri.renderArea.extent.width, ri.renderArea.extent.height, ri.layerCount);
        for c in ca {
            s += &format!(" c{}{}", c.loadOp, c.storeOp);
        }
        for (name, p) in [("d", ri.pDepthAttachment), ("s", ri.pStencilAttachment)] {
            if !p.is_null() {
                // SAFETY: the pass's attachment.
                s += &format!(" {name}{}", unsafe { (*p).loadOp });
            }
        }
        self.log.push(s);
    }
    fn end_rendering(&mut self, _: VkCommandBuffer) {
        self.log.push("end".into());
    }
    fn clear_attachment(&mut self, _: VkCommandBuffer, ca: &VkClearAttachment, cr: &VkClearRect) {
        self.log.push(format!("clear_att {} {}x{}+{}", ca.colorAttachment, cr.rect.extent.width, cr.rect.extent.height, cr.rect.offset.x));
    }
    fn clear_outside(&mut self, c: &PClear) {
        self.log.push(format!("outside {}", c.rc.extent.width));
    }
    fn oq_pass_end(&mut self) {
        self.log.push("oq".into());
    }
    fn ub_flush(&mut self, _: VkCommandBuffer) {
        self.log.push("ub".into());
    }
    fn frame(&mut self) -> u64 {
        5
    }
    fn draws_on(&mut self) -> bool {
        true
    }
    fn env_gen(&mut self) -> u32 {
        1
    }
    fn env_rt_log(&mut self) -> Option<String> {
        self.rt_log.clone()
    }
}

#[derive(Default)]
struct Draws {
    rw: bool,
    rast: u8,
    img: u8,
    calls: Vec<&'static str>,
}

impl Later for Draws {
    fn has_rw_img(&mut self) -> bool {
        self.rw
    }
    fn rast_colors(&mut self) -> u8 {
        self.rast
    }
    fn img_alias_colors(&mut self, _: &[*mut Img; 8], _: usize) -> u8 {
        self.img
    }
    fn fbl_pass_begin(&mut self) {
        self.calls.push("fbl");
    }
    fn ds_forget(&mut self) {
        self.calls.push("ds");
    }
}

fn cb() -> VkCommandBuffer {
    VkCommandBuffer(1)
}

fn targets(colors: &[*const Tex], depth: *const Tex) -> SetRt {
    // SAFETY: integers and raw pointers.
    let mut rt: SetRt = unsafe { std::mem::zeroed() };
    rt.n = colors.len() as i32;
    rt.color[..colors.len()].copy_from_slice(colors);
    rt.depth = depth;
    rt
}

fn dstate() -> Box<DState> {
    // SAFETY: integers, floats, arrays and raw pointers.
    unsafe { Box::new(std::mem::zeroed()) }
}

fn sc(x: i32, y: i32, w: i32, h: i32) -> Scissor {
    Scissor { x, y, w, h }
}

struct T {
    s: Box<State>,
    a: Fake,
    l: Draws,
    d: Box<DState>,
}

impl T {
    fn new() -> T {
        T { s: State::boxed(), a: Fake::default(), l: Draws::default(), d: dstate() }
    }
    fn begin(&mut self, rt: &SetRt, scissor: Scissor, same: bool) -> bool {
        self.s.begin(&mut self.a, &mut self.l, cb(), rt, true, &scissor, true, &self.d, same)
    }
}

fn clear(ci: i32, x: i32, w: u32, h: u32) -> PClear {
    // SAFETY: integers, pointers and unions of numbers.
    let mut c: PClear = unsafe { std::mem::zeroed() };
    (c.ci, c.nl) = (ci, 1);
    c.asp = if ci >= 0 { VK_IMAGE_ASPECT_COLOR_BIT } else { VK_IMAGE_ASPECT_DEPTH_BIT };
    c.rc = VkRect2D { offset: VkOffset2D { x, y: 0 }, extent: VkExtent2D { width: w, height: h } };
    c
}

#[test]
fn three_waiting_clears_in_every_order() {
    // whole (load op), partial (inside), too large (before the pass)
    let kinds = [clear(0, 0, 64, 64), clear(0, 8, 16, 16), clear(0, 0, 100, 64)];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let mut t = T::new();
        let mut c0 = bound(RGBA8, 64, 64, 1);
        let p = t.a.bind(&mut c0);
        let rt = targets(&[p], std::ptr::null());
        for k in order {
            assert!(t.s.clear(&mut t.a, cb(), &rt, true, &kinds[k]));
        }
        assert!(t.a.take().is_empty());
        assert!(t.begin(&rt, sc(0, 0, 64, 64), false));
        let log: Vec<String> = t.a.take().into_iter().filter(|l| !l.starts_with("written") && !l.starts_with("feedback")).collect();
        let whole_first = order.iter().position(|&k| k == 0) < order.iter().position(|&k| k == 1);
        let mut want = vec!["outside 100".to_string()];
        want.push(if whole_first { "begin 64x64 l1 c10".into() } else { "begin 64x64 l1 c00".into() });
        for k in order {
            if k == 1 {
                want.push("clear_att 0 16x16+8".into());
            }
            if k == 0 && !whole_first {
                want.push("clear_att 0 64x64+0".into());
            }
        }
        assert_eq!(log, want, "{order:?}");
        assert_eq!(t.s.pc.n, 0);
        // a loaded colour is one neither cleared at the begin nor inside
        assert_eq!(t.s.r.c_load, 0);
        assert!(t.s.r.bc_full);
    }
}

#[test]
fn a_pass_is_kept_and_ended() {
    let mut t = T::new();
    let (mut a, mut b) = (bound(RGBA8, 64, 64, 1), bound(RGBA8, 64, 64, 2));
    let (pa, pb) = (t.a.bind(&mut a), t.a.bind(&mut b));
    let (ra, rb) = (targets(&[pa], std::ptr::null()), targets(&[pb], std::ptr::null()));
    assert!(t.begin(&ra, sc(0, 0, 64, 64), false));
    assert_eq!(t.a.take(), ["written 1 0 true", "feedback 1", "begin 64x64 l1 c00"]);
    assert_eq!(t.l.calls, ["fbl", "ds"]);
    assert!(t.s.is_open() && t.s.open_for(&ra, true) && !t.s.open_for(&rb, true));
    assert!(!t.s.split_ok(&ra, true) && t.s.split_ok(&rb, true));
    assert!(t.begin(&ra, sc(0, 0, 64, 64), true));
    assert!(t.a.take().is_empty());
    assert!(t.begin(&rb, sc(0, 0, 64, 64), false));
    let log = t.a.take();
    // nothing was written in the box, so nothing is queued for the alias copies
    assert_eq!(
        &log[..5],
        ["oq", "end", "stages 0x400 0x100 0x10000 0x18000", "ub", "feedback 0"]
    );
    assert_eq!(log[7], "begin 64x64 l1 c00");
}

#[test]
fn the_barrier_covers_depth_and_stores_and_the_queue_takes_the_write_box() {
    let mut t = T::new();
    let (mut c, mut z) = (bound(RGBA8, 64, 64, 1), bound(D32, 64, 64, 2));
    let (pc, pz) = (t.a.bind(&mut c), t.a.bind(&mut z));
    let rt = targets(&[pc], pz);
    assert!(t.begin(&rt, sc(0, 0, 64, 64), false));
    assert_eq!(t.a.take()[..3], ["written 1 0 true", "written 2 -1 false", "feedback 2"]);
    assert_eq!(t.s.depth(), (true, 64, 64));
    assert!(t.s.game_barrier() && t.s.r.bar_pending);
    t.s.r.swrite = true;
    assert!(!t.s.game_barrier());
    (t.s.r.bc_x0, t.s.r.bc_y0, t.s.r.bc_x1, t.s.r.bc_y1) = (1, 2, 11, 22);
    t.s.end(&mut t.a, cb());
    assert_eq!(t.a.take(), ["oq", "end", "stages 0x8700 0x540 0x10000 0x18000", "rect 0 0 1 1 2 10 20", "ub", "feedback 0"]);
    assert!(!t.s.is_open() && !t.s.depth().0);
    assert!(!t.s.game_barrier());
    let line = t.s.bar_stats(2.0);
    assert!(line.contains("per frame: 1.0, 0.5 taken") && line.contains("0.0 of those"), "{line}");
    assert_eq!(t.s.bar_stats(2.0), "");
    // a second end with nothing open does nothing
    t.s.end(&mut t.a, cb());
    assert!(t.a.take().is_empty());
}

#[test]
fn waiting_clears_are_done_for_other_targets_and_by_end() {
    let mut t = T::new();
    let (mut a, mut b) = (bound(RGBA8, 64, 64, 1), bound(RGBA8, 64, 64, 2));
    let (pa, pb) = (t.a.bind(&mut a), t.a.bind(&mut b));
    let (ra, rb) = (targets(&[pa], std::ptr::null()), targets(&[pb], std::ptr::null()));
    for _ in 0..NPC {
        t.s.clear(&mut t.a, cb(), &ra, true, &clear(0, 0, 64, 64));
    }
    assert!(t.a.take().is_empty() && !t.s.split_ok(&ra, true) && t.s.split_ok(&rb, true) && !t.s.split_ok(&rb, false));
    // the seventeenth does the sixteen first
    t.s.clear(&mut t.a, cb(), &ra, true, &clear(0, 0, 64, 64));
    assert_eq!((t.a.take().len(), t.s.pc.n), (NPC, 1));
    t.s.prep_clear(&mut t.a, cb(), &ra, true);
    assert!(t.a.take().is_empty());
    t.s.prep_clear(&mut t.a, cb(), &rb, true);
    assert_eq!(t.a.take(), ["outside 64"]);
    t.s.clear(&mut t.a, cb(), &ra, true, &clear(0, 0, 64, 64));
    t.s.end(&mut t.a, cb());
    assert_eq!(t.a.take(), ["outside 64"]);
}

#[test]
fn a_clear_in_the_open_pass() {
    let mut t = T::new();
    let (mut c, mut z) = (bound(RGBA8, 64, 64, 1), bound(D32, 64, 64, 2));
    let (pc, pz) = (t.a.bind(&mut c), t.a.bind(&mut z));
    let rt = targets(&[pc], pz);
    t.begin(&rt, sc(0, 0, 64, 64), false);
    t.a.take();
    assert!(t.s.clear(&mut t.a, cb(), &rt, true, &clear(0, 4, 16, 16)));
    assert_eq!(t.a.take(), ["oq", "clear_att 0 16x16+4"]);
    assert!(t.s.r.bc_full && !t.s.r.dwrote);
    assert!(t.s.clear(&mut t.a, cb(), &rt, true, &clear(-1, 0, 64, 64)));
    assert!(t.s.r.dwrote);
    let mut stencil = clear(-1, 0, 64, 64);
    stencil.asp = VK_IMAGE_ASPECT_STENCIL_BIT;
    let mut layers = clear(0, 0, 64, 64);
    layers.nl = 2;
    for c in [clear(0, 1, 64, 64), clear(1, 0, 8, 8), clear(8, 0, 8, 8), stencil, layers] {
        assert!(!t.s.clear(&mut t.a, cb(), &rt, true, &c));
    }
    t.s.r.c_dc = 1;
    assert!(!t.s.clear(&mut t.a, cb(), &rt, true, &clear(0, 0, 8, 8)));
    assert!(!t.s.clear(&mut t.a, cb(), &rt, false, &clear(-1, 0, 8, 8)));
    assert!(!t.s.clear(&mut t.a, VkCommandBuffer::NULL, &rt, true, &clear(-1, 0, 8, 8)));
}

#[test]
fn depth_clear_is_a_write_of_the_pass_and_stencil_takes_its_own_load() {
    let mut t = T::new();
    let mut z = bound(D32, 64, 64, 2);
    z.im.aspect = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT;
    let pz = t.a.bind(&mut z);
    let rt = targets(&[], pz);
    t.s.clear(&mut t.a, cb(), &rt, true, &clear(-1, 0, 64, 64));
    assert!(t.begin(&rt, sc(0, 0, 64, 64), false));
    assert!(t.a.take().contains(&"begin 64x64 l1 d1 s0".to_string()));
    assert!(t.s.r.dwrote);
}

#[test]
fn the_smallest_of_three_colours_and_a_depth_of_other_samples() {
    let mut t = T::new();
    let (mut a, mut b, mut c) = (bound(RGBA8, 128, 64, 1), bound(RGBA8, 64, 128, 2), bound(RGBA8, 256, 256, 3));
    let mut z = bound(D32, 32, 32, 4);
    z.im.samples = 4;
    let p = [t.a.bind(&mut a), t.a.bind(&mut b), t.a.bind(&mut c)];
    let pz = t.a.bind(&mut z);
    assert!(t.begin(&targets(&p, pz), sc(0, 0, 64, 64), false));
    assert!(t.a.take().contains(&"begin 64x64 l1 c00 c00 c00".to_string()));
    assert_eq!((t.s.r.ncolor, t.s.r.nci, t.s.r.df, t.s.r.samples, t.s.r.dnl), (3, 3, 0, 1, 0));
    // a colour that is not bound leaves its slot empty
    let mut t2 = T::new();
    let mut a = bound(RGBA8, 16, 16, 1);
    let pa = t2.a.bind(&mut a);
    assert!(t2.begin(&targets(&[std::ptr::null(), pa], std::ptr::null()), sc(0, 0, 1, 1), false));
    assert_eq!((t2.s.r.cf[0], t2.s.r.nci), (0, 1));
    assert!(t2.s.r.cf[1] != 0);
}

#[test]
fn no_attachment_takes_the_viewport_or_is_skipped() {
    let mut t = T::new();
    let rt = targets(&[], std::ptr::null());
    assert!(!t.begin(&rt, sc(0, 0, 1, 1), false));
    assert!(!t.s.is_open() && t.a.take().is_empty());
    t.d.has_vp = 1;
    t.d.vp[0] = [0.0, 0.0, -100.5, 0.25];
    assert!(t.begin(&rt, sc(0, 0, 1, 1), false));
    assert!(t.a.take().contains(&"begin 100x1 l1".to_string()));
}

#[test]
fn the_area_ends_a_pass_and_the_second_miss_keeps_the_full_one() {
    let mut t = T::new();
    let mut a = bound(RGBA8, 4096, 4096, 1);
    let pa = t.a.bind(&mut a);
    let rt = targets(&[pa], std::ptr::null());
    let small = sc(0, 0, 100, 100);
    assert!(t.begin(&rt, small, false));
    assert!(t.s.r.area_cut && t.s.r.area.extent.width == 100);
    // inside the area: kept
    assert!(t.begin(&rt, sc(10, 10, 90, 90), true));
    assert!(!t.a.take().contains(&"end".to_string()));
    // the first miss ends the pass, the next one narrows again
    assert!(t.begin(&rt, sc(0, 0, 200, 200), true));
    assert!(t.a.take().contains(&"end".to_string()));
    assert_eq!(t.s.r.area.extent.width, 200);
    // the second keeps the full area
    assert!(t.begin(&rt, sc(0, 0, 300, 300), true));
    assert!(t.a.take().contains(&"begin 4096x4096 l1 c00".to_string()));
    assert!(!t.s.r.area_cut);
    t.s.end(&mut t.a, cb());
    assert!(t.begin(&rt, small, false));
    assert!(!t.s.r.area_cut);
    t.s.end(&mut t.a, cb());
    t.s.miss_reset();
    assert!(t.begin(&rt, small, false));
    assert!(t.s.r.area_cut);
}

#[test]
fn an_image_only_colour_is_not_stored_and_a_raster_write_ends_that_pass() {
    let mut t = T::new();
    let mut a = bound(RGBA8, 64, 64, 1);
    let pa = t.a.bind(&mut a);
    let rt = targets(&[pa], std::ptr::null());
    (t.l.rw, t.l.img, t.l.rast) = (true, 1, 0);
    assert!(t.begin(&rt, sc(0, 0, 64, 64), false));
    assert!(t.a.take().contains(&"begin 64x64 l1 c01".to_string()));
    assert_eq!((t.s.r.c_load, t.s.r.c_dc), (1, 1));
    // the same draw again: kept
    assert!(t.begin(&rt, sc(0, 0, 64, 64), true));
    assert!(t.a.take().is_empty());
    (t.l.rw, t.l.img, t.l.rast) = (false, 0, 1);
    assert!(t.begin(&rt, sc(0, 0, 64, 64), true));
    let log = t.a.take();
    assert!(log.contains(&"end".to_string()) && log.contains(&"begin 64x64 l1 c00".to_string()), "{log:?}");
    assert_eq!(t.s.r.c_dc, 0);
    // a loaded, stored colour now written as an image only
    (t.l.rw, t.l.img, t.l.rast) = (true, 1, 0);
    assert!(t.begin(&rt, sc(0, 0, 64, 64), true));
    assert!(t.a.take().contains(&"begin 64x64 l1 c01".to_string()));
}

#[test]
fn a_block_compressed_target_is_drawn_through_a_shadow() {
    let mut t = T::new();
    let mut a = bound(BC1, 320, 320, 1);
    let pa = t.a.bind(&mut a);
    let mut rt = targets(&[pa], std::ptr::null());
    rt.has_cview[0] = 1;
    // set_levels | set_format
    rt.cview[0].flags = 1 | 4;
    rt.cview[0].base_level = 3;
    rt.cview[0].format = RGBA16UI as u16;
    for pass in 0..2 {
        assert!(t.begin(&rt, sc(0, 0, 10, 10), false));
        assert_eq!(t.a.take(), ["barrier", "copy 40x40x1", "barrier", "feedback 1", "begin 10x10 l1 c00"], "{pass}");
        assert_eq!((t.s.r.nci, t.s.r.bc.n, t.s.r.samples), (0, 1, 1));
        t.s.end(&mut t.a, cb());
        assert_eq!(t.a.take(), ["oq", "end", "stages 0x400 0x100 0x10000 0x18000", "copy 10x10x1", "written 1 -1 false", "barrier", "ub", "feedback 0"]);
    }
    // one shadow for the shape
    assert_eq!(t.a.shadows.len(), 1);
    // a level the image does not have, or a view of another block size, is refused
    rt.cview[0].base_level = 9;
    t.d.has_vp = 0;
    assert!(!t.begin(&rt, sc(0, 0, 10, 10), false));
    rt.cview[0].base_level = 0;
    rt.cview[0].format = RGBA8 as u16;
    assert!(!t.begin(&rt, sc(0, 0, 10, 10), false));
}

#[test]
fn a_depth_texture_is_drawn_through_a_colour_shadow() {
    let mut t = T::new();
    let mut z = bound(D32, 32, 16, 3);
    let pz = t.a.bind(&mut z);
    let mut rt = targets(&[pz], std::ptr::null());
    rt.has_cview[0] = 1;
    rt.cview[0].flags = 4;
    rt.cview[0].format = 9;
    assert!(t.begin(&rt, sc(0, 0, 32, 16), false));
    let depth = VK_IMAGE_ASPECT_DEPTH_BIT;
    assert_eq!(
        t.a.take(),
        ["static 2048 256", "barrier", &format!("i2b {depth} 64"), "barrier", "b2i 1 64", "barrier", "feedback 1", "begin 32x16 l1 c00"]
    );
    t.s.end(&mut t.a, cb());
    let log = t.a.take();
    assert_eq!(&log[3..8], ["i2b 1 64".to_string(), "barrier".into(), format!("b2i {depth} 64"), "barrier".into(), "written 3 -1 false".into()]);
    assert_eq!(log[8], "barrier");
    // a 3D depth image keeps the old view: it has no colour usage, so it is not drawn into
    z.im.d.target = TARGET_3D;
    assert!(!t.begin(&rt, sc(0, 0, 32, 16), false));
}

#[test]
fn set_rt_and_dfeed_counts() {
    let mut t = T::new();
    let mut a = bound(RGBA8, 8, 8, 1);
    let pa = t.a.bind(&mut a);
    let rt = targets(&[pa], std::ptr::null());
    t.s.set_rt(&rt);
    assert!(!t.s.r.rt_cont);
    t.begin(&rt, sc(0, 0, 8, 8), false);
    t.s.set_rt(&targets(&[], std::ptr::null()));
    assert!(!t.s.r.rt_cont);
    t.s.set_rt(&rt);
    assert!(t.s.r.rt_cont);
    assert_eq!(t.s.dfeed_stats(1.0), "");
    t.s.dfeed_note(4);
    t.s.dfeed_note(4);
    assert_eq!(t.s.dfeed_ns, 1);
    assert!(t.s.dfeed_stats(4.0).starts_with("depth feedback splits per frame: 0.5 "));
    assert_eq!(t.s.dfeed_stats(4.0), "");
    // no frames: nothing is said, and the count starts again
    t.s.dfeed_note(5);
    assert_eq!(t.s.dfeed_stats(0.0), "");
    assert_eq!(t.s.dfeed_stats(1.0), "");
}

#[test]
fn the_rt_log_takes_a_line_for_a_pass_of_its_size() {
    let mut t = T::new();
    t.a.rt_log = Some("8x8".into());
    let mut a = bound(RGBA8, 8, 8, 1);
    let pa = t.a.bind(&mut a);
    let rt = targets(&[pa], std::ptr::null());
    t.s.clear(&mut t.a, cb(), &rt, true, &clear(0, 0, 8, 8));
    t.begin(&rt, sc(0, 0, 8, 8), false);
    assert!(t.s.rtl.pass);
    let d = dstate();
    let mut asked = Vec::new();
    t.s.rtlog_skip(&mut t.a, &rt, true, &d, "why", |_, st| {
        asked.push(st);
        0
    });
    assert_eq!(asked, [0, 7, 1]);
}
