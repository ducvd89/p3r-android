use super::*;
use crate::gfx::draw::Draw;
use crate::gfx::shader::types::{IdTab, Span};
use crate::gfx::shader_lib::Entry;

fn buf(n: u64) -> VkDescriptorBufferInfo {
    VkDescriptorBufferInfo { buffer: VkBuffer(n), offset: n + 1, range: 0x1000 }
}

const FIXED: Fixed = Fixed { null_desc: true, zero: (VkBuffer(90), 1), sink: (VkBuffer(91), 2), support: (VkBuffer(92), 3) };
const NO_NULL: Fixed = Fixed { null_desc: false, ..FIXED };

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    lines: Vec<String>,
    fail_bufs: bool,
    fail_seg: bool,
    ssbo_range: u64,
    memo: bool,
    buffers: Vec<i32>,
    tbuf_img: bool,
    tbuf_pending: bool,
    decl_view: u64,
    view: u64,
    target: i32,
    placeholder: u64,
    peek: bool,
    rtl: bool,
    class_open: bool,
    texel_view: u64,
    record_view: u64,
    samp: u64,
}

impl Fake {
    fn new() -> Fake {
        Fake { ssbo_range: 0x1000, view: 500, class_open: true, texel_view: 700, record_view: 800, samp: 600, ..Default::default() }
    }
    fn say(&mut self, s: String) {
        self.calls.push(s);
    }
    fn maybe(&self, n: u64) -> Option<VkDescriptorBufferInfo> {
        (!self.fail_bufs).then(|| buf(n))
    }
}

impl ueview::Api for Fake {
    fn read(&mut self, addr: u64, _out: &mut [u8]) -> bool {
        self.say(format!("viewread {addr:#x}"));
        false
    }
    fn gw_read(&mut self, _addr: u64, _out: &mut [u8]) -> bool {
        false
    }
    fn view_scratch(&mut self, _n: u64) -> Option<Span> {
        None
    }
    fn log(&mut self, line: &str) {
        self.lines.push(line.into());
    }
}

impl Api for Fake {
    fn gw_tbuf_pending_any(&mut self) -> bool {
        self.tbuf_pending
    }
    fn ubo(&mut self, addr: u64, size: u64) -> Option<VkDescriptorBufferInfo> {
        self.say(format!("ubo {addr:#x} {size:#x}"));
        self.maybe(10)
    }
    fn ssbo(&mut self, addr: u64) -> Option<VkDescriptorBufferInfo> {
        self.say(format!("ssbo {addr:#x}"));
        let r = self.ssbo_range;
        self.maybe(11).map(|mut b| {
            b.range = r;
            b
        })
    }
    fn gw_tbuf(&mut self, addr: u64, n: u64) {
        self.say(format!("gwtbuf {addr:#x} {n:#x}"));
    }
    fn gw_opaque(&mut self, addr: u64, n: u64) {
        self.say(format!("gwopaque {addr:#x} {n:#x}"));
    }
    fn alpha_support(&mut self, alpha_ref: f32) -> Option<VkDescriptorBufferInfo> {
        self.say(format!("alpha {alpha_ref}"));
        (!self.fail_seg).then(|| buf(12))
    }
    fn drv_seg(&mut self, _d: &DState, st: usize, bank: i32, pool: i32, c0: Option<&mut C0At>) -> Option<VkDescriptorBufferInfo> {
        self.say(format!("drv {st} {bank} {pool}"));
        if let Some(c) = c0 {
            c.off = 77;
        }
        (!self.fail_seg).then(|| buf(13))
    }
    fn gmem_map(&mut self) -> Option<VkDescriptorBufferInfo> {
        self.maybe(14)
    }
    fn gmem_log(&mut self) -> Option<VkDescriptorBufferInfo> {
        self.maybe(15)
    }
    fn spill(&mut self, st: usize) -> Option<VkDescriptorBufferInfo> {
        (st == 5).then(|| buf(16))
    }
    fn sample_memo(&mut self, tid: i32, sid: i32, dim: u8) -> Option<(VkImageView, VkSampler)> {
        self.say(format!("memo {tid} {sid} {dim}"));
        self.memo.then(|| (VkImageView(100), VkSampler(101)))
    }
    fn is_buffer(&mut self, tid: i32) -> bool {
        self.buffers.contains(&tid)
    }
    fn tbuf_img_gpu(&mut self, tid: i32, _dim: u8) -> bool {
        self.say(format!("imggpu {tid}"));
        true
    }
    fn tbuf_img_bound(&mut self, _tid: i32, _dim: u8) -> bool {
        true
    }
    fn tbuf_image_view(&mut self, tid: i32, _dim: u8, actual: &mut VkFormat) -> VkImageView {
        self.say(format!("tbufimg {tid}"));
        if self.tbuf_img {
            *actual = 41;
            VkImageView(300)
        } else {
            VkImageView::NULL
        }
    }
    fn view_decl(&mut self, tid: i32, _dim: u8, view: i32, decl: VkFormat, actual: &mut VkFormat) -> VkImageView {
        self.say(format!("decl {tid} view {view} format {decl}"));
        if self.decl_view != 0 {
            *actual = decl;
        }
        VkImageView(self.decl_view)
    }
    fn view_samp(&mut self, tid: i32, sid: i32, _dim: u8, view: i32, actual: &mut VkFormat) -> VkImageView {
        self.say(format!("view {tid} {sid} {view}"));
        if self.view != 0 {
            *actual = 37;
        }
        VkImageView(self.view)
    }
    fn target(&mut self, tid: i32) -> i32 {
        self.say(format!("target {tid}"));
        self.target
    }
    fn desc(&mut self, tid: i32) -> String {
        self.say(format!("desc {tid}"));
        "d".into()
    }
    fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView {
        self.say(format!("placeholder {dim} {storage}"));
        VkImageView(self.placeholder)
    }
    fn samp_rec(&mut self, sid: i32, fmt: VkFormat) -> VkSampler {
        self.say(format!("samp {sid} {fmt}"));
        VkSampler(self.samp)
    }
    fn samp_default(&mut self) -> VkSampler {
        VkSampler(999)
    }
    fn peek_any(&mut self) -> bool {
        self.peek
    }
    fn class_open(&mut self) -> bool {
        self.class_open
    }
    fn class_note(&mut self, _key: u64, st: i32, _r: &Res, tid: i32, storage: bool) {
        self.say(format!("class {st} {tid} {storage}"));
    }
    fn tex_peek(&mut self, _key: u64, st: i32, r: &Res, view: VkImageView, _storage: bool) {
        self.say(format!("peek {st} {} {}", r.tid, view.0));
    }
    fn rtl_pass(&mut self) -> bool {
        self.rtl
    }
    fn rtl_room(&mut self) -> bool {
        self.say("room".into());
        true
    }
    fn rtl_draw(&mut self) -> u32 {
        3
    }
    fn id_peek(&mut self, tid: i32) -> String {
        self.say(format!("idpeek {tid}"));
        "t".into()
    }
    fn samp_peek(&mut self, sid: i32) -> String {
        self.say(format!("samppeek {sid}"));
        "s".into()
    }
    fn tbuf_view(&mut self, _key: u64, tid: i32, _r: &Res, storage: bool) -> VkBufferView {
        self.say(format!("tbufview {tid} {storage}"));
        VkBufferView(self.texel_view)
    }
    fn record_view(&mut self, tid: i32, storage: bool) -> VkBufferView {
        self.say(format!("recordview {tid} {storage}"));
        VkBufferView(self.record_view)
    }
}

struct Sh {
    s: Box<Shader>,
    e: Box<Entry>,
}

fn shader() -> Sh {
    // SAFETY: an entry is integers only.
    let e: Box<Entry> = unsafe { Box::new_zeroed().assume_init() };
    let mut s = Box::new(Shader::blank(0xabc, std::ptr::null()));
    s.e = &*e;
    Sh { s, e }
}

fn state() -> Box<DState> {
    // SAFETY: a state is valid as zero bytes.
    unsafe { Box::new_zeroed().assume_init() }
}

fn binds() -> Box<Binds> {
    // SAFETY: valid as zero bytes.
    unsafe { Box::new_zeroed().assume_init() }
}

fn res(what: u8, desc: u8, binding: u16) -> Res {
    Res { what, desc, flags: 0, dim: 1, binding, elem: 0, bank: 0, tid: 0, sid: 0, addr: 0, size: 0 }
}

fn tex(what: u8, desc: u8, tid: i32, sid: i32) -> Res {
    Res { tid, sid, ..res(what, desc, 0) }
}

struct Run {
    d: Box<Draw>,
    said: Box<Binds>,
    ds: Box<DState>,
    sh: Sh,
    fix: Fixed,
}

impl Run {
    fn new() -> Run {
        Run { d: Draw::boxed(), said: binds(), ds: state(), sh: shader(), fix: FIXED }
    }
    fn go(&mut self, f: &mut Fake, st: usize, r: &[Res]) -> bool {
        // SAFETY: the shader and its entry live.
        unsafe { stage_writes(f, &mut self.said, &mut self.d.writes, &self.fix, &self.ds, st, &self.sh.s, r, 2, None) }
    }
    fn bi(&self, k: usize) -> (u64, u64, u64) {
        let b = &self.d.writes.bi[k];
        (b.buffer.0, b.offset, b.range)
    }
    fn ii(&self, k: usize) -> (u64, u64, VkImageLayout) {
        let i = &self.d.writes.ii[k];
        (i.imageView.0, i.sampler.0, i.imageLayout)
    }
    /// Every counted write's pointer is its own entry of the arrays.
    fn pointers_hold(&self) {
        let w = &self.d.writes;
        for k in 0..w.n {
            let x = &w.w[k];
            match x.descriptorType {
                6 | 7 => assert_eq!(x.pBufferInfo, std::ptr::addr_of!(w.bi[k])),
                4 | 5 => assert_eq!(x.pTexelBufferView, std::ptr::addr_of!(w.bv[k])),
                _ => assert_eq!(x.pImageInfo, std::ptr::addr_of!(w.ii[k])),
            }
            let others = usize::from(!x.pBufferInfo.is_null()) + usize::from(!x.pImageInfo.is_null()) + usize::from(!x.pTexelBufferView.is_null());
            assert_eq!(others, 1);
        }
    }
}

#[test]
fn one_draw_with_every_kind_of_binding() {
    let mut run = Run::new();
    run.sh.s.c1_len = 20;
    run.sh.s.c1 = Span { buf: VkBuffer(50), ptr: std::ptr::null_mut(), off: 8 };
    let mut f = Fake::new();
    let at = |mut r: Res, addr, size| {
        (r.addr, r.size) = (addr, size);
        r
    };
    let mut drv = res(what::DRV, 6, 4);
    drv.bank = 24;
    let r = [
        at(res(what::BUF, 6, 0), 0x100, 64),
        at(res(what::BUF, 7, 1), 0x200, 0x10),
        res(what::C1, 6, 2),
        res(what::SUPPORT, 6, 3),
        drv,
        res(what::GMEM_MAP, 7, 5),
        res(what::GMEM_LOG, 7, 6),
        res(what::SHARED_SPILL, 7, 7),
        res(what::NULL, 6, 8),
        tex(what::TEX, 1, 4, 5),
        tex(what::TEX, 2, 4, 0),
        tex(what::TEX, 0, 0, 6),
        tex(what::IMG, 3, 8, 0),
        tex(what::TBUF, 4, 9, 0),
        tex(what::TEX, 5, 9, 0),
    ];
    let mut r = r;
    for (i, x) in r.iter_mut().enumerate() {
        x.binding = i as u16;
        x.elem = 2 * i as u16;
    }
    assert!(run.go(&mut f, 0, &r));
    let w = &run.d.writes;
    assert_eq!(w.n, 15);
    for (k, x) in r.iter().enumerate() {
        let s = &w.w[k];
        assert_eq!((s.sType, s.dstBinding, s.dstArrayElement, s.descriptorCount, s.descriptorType), (VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, k as u32, 2 * k as u32, 1, i32::from(x.desc)));
        assert!(s.pNext.is_null() && s.dstSet.is_null());
        assert_eq!(w.dim[k], 1);
        assert_eq!(w.ad[k], [0x100, 0x200].get(k).copied().unwrap_or(0));
    }
    assert_eq!(run.bi(0), (10, 11, 0x1000));
    assert_eq!(run.bi(1), (11, 12, 0x1000));
    assert_eq!(run.bi(2), (50, 8, 32));
    assert_eq!(run.bi(3), (92, 3, 2048));
    assert_eq!(run.bi(4), (13, 14, 0x1000));
    assert_eq!(run.bi(5), (14, 15, 0x1000));
    assert_eq!(run.bi(6), (15, 16, 0x1000));
    // the spill is a compute stage's only; a null descriptor otherwise
    assert_eq!(run.bi(7), (0, 0, VK_WHOLE_SIZE));
    assert_eq!(run.bi(8), (0, 0, VK_WHOLE_SIZE));
    assert_eq!(run.ii(9), (500, 600, 1));
    assert_eq!(run.ii(10), (500, 0, 1));
    assert_eq!(run.ii(11), (0, 600, 1));
    assert_eq!(run.ii(12), (500, 0, 1));
    assert_eq!((w.bv[13].0, w.bv[14].0), (700, 800));
    assert_eq!(
        f.calls,
        [
            "ubo 0x100 0x40",
            "ssbo 0x200",
            "drv 0 24 2",
            "memo 4 5 1",
            "view 4 5 0",
            "class 0 4 false",
            "peek 0 4 500",
            "samp 5 37",
            "view 4 0 0",
            "class 0 4 false",
            "peek 0 4 500",
            "samp 6 0",
            "view 8 0 3",
            "class 0 8 true",
            "peek 0 8 500",
            "tbufview 9 false",
            // a texture record bound to a texel buffer is not this fork's to view
            "recordview 9 true",
        ]
        .map(String::from)
    );
    run.pointers_hold();
    // the next stage appends: the earlier entries stay
    assert!(run.go(&mut f, 1, &r[..2]));
    assert_eq!(run.d.writes.n, 17);
    run.pointers_hold();
}

#[test]
fn buffers_that_cannot_be_bound() {
    let mut run = Run::new();
    let mut f = Fake::new();
    f.fail_bufs = true;
    let r = [res(what::BUF, 6, 0), res(what::BUF, 7, 1), res(what::C1, 6, 2), res(what::GMEM_MAP, 7, 3)];
    assert!(run.go(&mut f, 0, &r));
    for k in 0..4 {
        assert_eq!(run.bi(k), (0, 0, VK_WHOLE_SIZE));
    }
    let mut run = Run::new();
    run.fix = NO_NULL;
    assert!(run.go(&mut f, 0, &r));
    assert_eq!(run.bi(0), (90, 1, 65536));
    assert_eq!(run.bi(1), (91, 2, 65536));
    assert_eq!(run.bi(3), (91, 2, 65536));
    run.pointers_hold();
    // a segment or the alpha copy that cannot be made skips the draw, and the entry is not counted
    f.fail_seg = true;
    let mut run = Run::new();
    assert!(!run.go(&mut f, 0, &[res(what::NULL, 6, 0), res(what::DRV, 6, 1)]));
    assert_eq!(run.d.writes.n, 1);
    run.sh.e.flags = 2048;
    run.ds.color.set_alpha_func(5);
    assert!(!run.go(&mut f, 1, &[res(what::SUPPORT, 6, 0)]));
    assert_eq!(run.d.writes.n, 1);
}

#[test]
fn the_alpha_test_takes_a_copy_of_the_support_buffer() {
    let mut run = Run::new();
    let mut f = Fake::new();
    run.sh.e.flags = 2048;
    run.ds.alpha_ref = 0.5;
    let r = [res(what::SUPPORT, 6, 0)];
    for (st, func, copy) in [(1, 5, true), (1, 8, false), (1, 0, false), (0, 5, false)] {
        run.ds.color.set_alpha_func(func);
        let k = run.d.writes.n;
        assert!(run.go(&mut f, st, &r));
        assert_eq!(run.bi(k).0, if copy { 12 } else { 92 });
    }
    assert_eq!(f.calls, ["alpha 0.5"]);
}

#[test]
fn storage_buffers_the_shader_writes_and_short_ranges() {
    let mut run = Run::new();
    let mut f = Fake::new();
    f.ssbo_range = 0x800;
    let r = |addr, size, flags| Res { addr, size, flags, ..res(what::BUF, 7, 3) };
    assert!(run.go(&mut f, 0, &[r(0x10, 0x900, 1), r(0x20, 0, 1), r(0x30, 0x40, 2), r(0x40, 0x40, 0)]));
    assert_eq!(f.calls, ["ssbo 0x10", "gwtbuf 0x10 0x800", "ssbo 0x20", "gwopaque 0x20 0x800", "ssbo 0x30", "ssbo 0x40"]);
    // only the one bound short is remembered, once
    assert_eq!(run.said.nshort, 1);
    assert!(run.go(&mut f, 0, &[r(0x10, 0x900, 1), r(0x10, 0x901, 0)]));
    assert_eq!(run.said.nshort, 2);
    for i in 0..100 {
        assert!(run.go(&mut f, 0, &[r(0x1000 + i, 0x900, 0)]));
    }
    assert_eq!(run.said.nshort, 64);
    // a uniform buffer is not marked, and only the fragment stage's is looked at for the view sizes
    f.calls.clear();
    run.ds.has_vp = 1;
    let u = Res { addr: 0x10, flags: 1, ..res(what::BUF, 6, 0) };
    run.sh.s.key = 0x33ee_9bcf_486c_6486;
    assert!(run.go(&mut f, 0, &[u]));
    assert_eq!(f.calls, ["ubo 0x10 0x0"]);
    f.calls.clear();
    assert!(run.go(&mut f, 1, &[u]));
    assert_eq!(f.calls, ["ubo 0x10 0x0", "viewread 0x820"]);
}

#[test]
fn the_combined_memo_is_taken_only_when_nothing_looks() {
    let r = [tex(what::TEX, 1, 4, 5)];
    let mut f = Fake::new();
    f.memo = true;
    let mut run = Run::new();
    assert!(run.go(&mut f, 0, &r));
    assert_eq!(run.ii(0), (100, 101, 1));
    assert_eq!(run.d.writes.n, 1);
    assert_eq!(f.calls, ["memo 4 5 1", "class 0 4 false"]);
    run.pointers_hold();
    f.calls.clear();
    f.class_open = false;
    assert!(run.go(&mut f, 0, &r));
    assert_eq!(f.calls, ["memo 4 5 1"]);
    // a logged pass, a peek, a zero ID and a plain image go the whole way
    for (rtl, peek, r) in [(true, false, r), (false, true, r), (false, false, [tex(what::TEX, 2, 4, 5)]), (false, false, [tex(what::TEX, 1, 0, 5)])] {
        f.calls.clear();
        (f.rtl, f.peek) = (rtl, peek);
        assert!(run.go(&mut f, 0, &r));
        assert!(!f.calls.iter().any(|c| c.starts_with("memo")), "{:?}", f.calls);
    }
}

#[test]
fn a_logged_pass_asks_the_texture_then_the_sampler() {
    let mut run = Run::new();
    let mut f = Fake::new();
    f.rtl = true;
    assert!(run.go(&mut f, 0, &[tex(what::TEX, 1, 4, 5)]));
    assert_eq!(f.calls, ["view 4 5 0", "class 0 4 false", "peek 0 4 500", "room", "idpeek 4", "samppeek 5", "samp 5 37"]);
}

#[test]
fn a_buffer_texture_read_as_an_image_takes_the_gpu_s_copy() {
    let r = [tex(what::TEX, 1, 4, 5)];
    let mut f = Fake::new();
    f.buffers = vec![4];
    f.tbuf_pending = true;
    f.tbuf_img = true;
    f.peek = true;
    let mut run = Run::new();
    assert!(run.go(&mut f, 0, &r));
    // no class note, peek or view: the copy stands for the texture
    assert_eq!(f.calls, ["imggpu 4", "tbufimg 4", "samp 5 41"]);
    assert_eq!(run.ii(0), (300, 600, 1));
    // no view of the copy: the texture's own
    f.tbuf_img = false;
    f.calls.clear();
    assert!(run.go(&mut f, 0, &r));
    assert_eq!(f.calls, ["imggpu 4", "tbufimg 4", "view 4 5 0", "class 0 4 false", "peek 0 4 500", "samp 5 37"]);
    // nothing pending
    f.tbuf_pending = false;
    f.calls.clear();
    assert!(run.go(&mut f, 0, &r));
    assert_eq!(f.calls[0], "view 4 5 0");
    // as a storage image it is never the copy
    f.tbuf_pending = true;
    f.calls.clear();
    assert!(run.go(&mut f, 0, &[tex(what::IMG, 3, 4, 0)]));
    assert_eq!(f.calls[0], "view 4 0 3");
}

#[test]
fn a_declared_format_and_its_fallback() {
    let mut run = Run::new();
    let mut t = IdTab { b: [0; 16], f: [0; 16], n: 1 };
    (t.b[0], t.f[0]) = (0, 98);
    run.sh.s.idecl = t;
    run.sh.s.idecl_views = 1;
    let uint = Res { dim: 1 | 128, flags: 1, ..tex(what::IMG, 3, 8, 0) };
    let mut f = Fake::new();
    f.decl_view = 400;
    assert!(run.go(&mut f, 0, &[uint]));
    assert_eq!(run.ii(0).0, 400);
    assert_eq!(f.calls, ["decl 8 view 1 format 98", "class 0 8 true", "peek 0 8 400"]);
    // no such view: the texture's own, and counted
    f.decl_view = 0;
    f.calls.clear();
    let before = imgdecl_fallbacks();
    assert!(run.go(&mut f, 0, &[uint]));
    assert_eq!(imgdecl_fallbacks(), before + 1);
    assert_eq!(run.ii(1).0, 500);
    assert_eq!(f.calls, ["decl 8 view 1 format 98", "view 8 0 1", "class 0 8 true", "peek 0 8 500"]);
    // floatized (its class cleared), another binding, or no declared views: not asked
    f.decl_view = 400;
    for (r, views) in [(Res { dim: 1, ..uint }, 1), (Res { binding: 1, ..uint }, 1), (uint, 0)] {
        run.sh.s.idecl_views = views;
        f.calls.clear();
        assert!(run.go(&mut f, 0, &[r]));
        assert_eq!(f.calls[0], "view 8 0 1");
    }
    // a float declaration is viewed in it whatever the class
    run.sh.s.idecl_views = 1;
    run.sh.s.idecl.f[0] = 97;
    f.calls.clear();
    assert!(run.go(&mut f, 0, &[Res { dim: 1, ..uint }]));
    assert_eq!(f.calls[0], "decl 8 view 1 format 97");
}

#[test]
fn an_image_with_no_view() {
    let mut run = Run::new();
    let mut f = Fake::new();
    f.view = 0;
    // a 2D texture in a volume slot: noted once, not counted against the no-view lines
    f.target = 1;
    let volume = Res { dim: 2, ..tex(what::TEX, 1, 4, 5) };
    assert!(run.go(&mut f, 0, &[volume]));
    assert_eq!(f.calls, ["memo 4 5 2", "view 4 5 0", "peek 0 4 0", "target 4", "desc 4"]);
    // no view: no sampler of the texture, the default one, and a null view
    assert_eq!(run.ii(0), (0, 999, 1));
    assert!(run.said.noted_2d);
    f.calls.clear();
    assert!(run.go(&mut f, 0, &[volume]));
    assert_eq!(f.calls.last().unwrap(), "target 4");
    assert_eq!(run.said.no_view, 0);
    // another mismatch: the first 8
    f.target = 2;
    for _ in 0..10 {
        assert!(run.go(&mut f, 0, &[volume]));
    }
    assert_eq!(run.said.no_view, 8);
    // without null descriptors, the placeholder
    run.fix = NO_NULL;
    f.placeholder = 55;
    f.calls.clear();
    let k = run.d.writes.n;
    assert!(run.go(&mut f, 0, &[tex(what::TEX, 1, 0, 5)]));
    assert_eq!(run.ii(k), (55, 999, 1));
    assert_eq!(f.calls, ["placeholder 1 false"]);
    // none for the shape: the draw is skipped
    f.placeholder = 0;
    assert!(!run.go(&mut f, 0, &[tex(what::IMG, 3, 0, 0)]));
    assert_eq!(run.d.writes.n, k + 1);
    // a sampler alone never takes a placeholder
    f.calls.clear();
    assert!(run.go(&mut f, 0, &[tex(what::TEX, 0, 0, 0)]));
    assert!(f.calls.is_empty());
}

#[test]
fn texel_buffers_and_their_fallbacks() {
    let mut run = Run::new();
    let mut f = Fake::new();
    f.texel_view = 0;
    assert!(run.go(&mut f, 0, &[tex(what::IMG, 5, 3, 0)]));
    assert_eq!(f.calls, ["tbufview 3 true", "recordview 3 true"]);
    assert_eq!(run.d.writes.bv[0].0, 800);
    // nothing bound: a null view
    f.calls.clear();
    assert!(run.go(&mut f, 0, &[tex(what::TBUF, 4, 0, 0), tex(what::NULL, 4, 3, 0)]));
    assert!(f.calls.is_empty());
    assert_eq!((run.d.writes.bv[1].0, run.d.writes.bv[2].0), (0, 0));
    run.pointers_hold();
    run.fix = NO_NULL;
    assert!(!run.go(&mut f, 0, &[tex(what::TBUF, 4, 0, 0)]));
    assert_eq!(run.d.writes.n, 3);
}

#[test]
fn an_unknown_type_and_a_full_set_stop() {
    let mut run = Run::new();
    let mut f = Fake::new();
    assert!(!run.go(&mut f, 0, &[res(what::NULL, 6, 0), res(what::NULL, 9, 1)]));
    assert_eq!(run.d.writes.n, 1);
    let mut run = Run::new();
    let many = vec![res(what::NULL, 6, 0); DESC_MAX];
    assert!(run.go(&mut f, 0, &many));
    assert_eq!(run.d.writes.n, DESC_MAX);
    run.pointers_hold();
    assert!(!run.go(&mut f, 1, &[res(what::NULL, 6, 0)]));
    assert_eq!(run.d.writes.n, DESC_MAX);
}

#[test]
fn a_compute_stage_gets_where_c0_went() {
    let mut run = Run::new();
    let mut f = Fake::new();
    let mut c0 = C0At::default();
    let r = [res(what::DRV, 6, 0), res(what::SHARED_SPILL, 7, 1)];
    // SAFETY: the shader and its entry live.
    assert!(unsafe { stage_writes(&mut f, &mut run.said, &mut run.d.writes, &run.fix, &run.ds, 5, &run.sh.s, &r, 0, Some(&mut c0)) });
    assert_eq!(c0.off, 77);
    assert_eq!(run.bi(1), (16, 17, 0x1000));
}
