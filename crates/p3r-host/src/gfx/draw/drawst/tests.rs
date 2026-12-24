//! Expected values from the viewport, scissor and state lines of `draw_body` (C 2929-3035).

use super::*;
use crate::gfx::draw::dynst::Dy;
use crate::gfx::draw::pass::State;

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
}

macro_rules! rec {
    ($s:ident, $($a:tt)*) => { $s.calls.push(format!($($a)*)) };
}

impl DynCmd for Fake {
    fn bind_pipeline(&mut self, p: VkPipeline) {
        rec!(self, "pipe {}", p.0);
    }
    fn viewport(&mut self, v: &VkViewport) {
        rec!(self, "vp {} {} {} {} {} {}", v.x, v.y, v.width, v.height, v.minDepth, v.maxDepth);
    }
    fn scissor(&mut self, s: &VkRect2D) {
        rec!(self, "sc {} {} {} {}", s.offset.x, s.offset.y, s.extent.width, s.extent.height);
    }
    fn cull_mode(&mut self, v: u32) {
        rec!(self, "cull {v}");
    }
    fn front_face(&mut self, v: u32) {
        rec!(self, "ff {v}");
    }
    fn topology(&mut self, v: u32) {
        rec!(self, "topo {v}");
    }
    fn depth_test(&mut self, v: u32) {
        rec!(self, "dt {v}");
    }
    fn depth_write(&mut self, v: u32) {
        rec!(self, "dw {v}");
    }
    fn depth_compare(&mut self, v: u32) {
        rec!(self, "dc {v}");
    }
    fn depth_bounds_test(&mut self, v: u32) {
        rec!(self, "dbt {v}");
    }
    fn stencil_test(&mut self, v: u32) {
        rec!(self, "stt {v}");
    }
    fn stencil_op(&mut self, f: u32, o: [u32; 4]) {
        rec!(self, "sop {f} {o:?}");
    }
    fn stencil_compare_mask(&mut self, f: u32, v: u32) {
        rec!(self, "cm {f} {v}");
    }
    fn stencil_write_mask(&mut self, f: u32, v: u32) {
        rec!(self, "wm {f} {v}");
    }
    fn stencil_reference(&mut self, f: u32, v: u32) {
        rec!(self, "ref {f} {v}");
    }
    fn depth_bias_enable(&mut self, v: u32) {
        rec!(self, "dbe {v}");
    }
    fn depth_bias(&mut self, a: f32, b: f32, c: f32) {
        rec!(self, "db {a} {b} {c}");
    }
    fn rasterizer_discard(&mut self, v: u32) {
        rec!(self, "rd {v}");
    }
    fn blend_constants(&mut self, c: &[f32; 4]) {
        rec!(self, "bc {c:?}");
    }
    fn line_width(&mut self, w: f32) {
        rec!(self, "lw {w}");
    }
    fn primitive_restart(&mut self, v: u32) {
        rec!(self, "pr {v}");
    }
    fn feedback_loop(&mut self, a: u32) {
        rec!(self, "fbl {a}");
    }
    fn has_bind_index2(&self) -> bool {
        true
    }
    fn bind_index(&mut self, _: VkBuffer, _: u64, _: VkIndexType) {}
    fn bind_index2(&mut self, _: VkBuffer, _: u64, _: u64, _: VkIndexType) {}
}

fn state() -> Box<DState> {
    // SAFETY: a zeroed state is valid; reset writes the NVN defaults.
    let mut d: Box<DState> = unsafe { Box::new_zeroed().assume_init() };
    d.reset(|| 1);
    d
}

fn rect(x: i32, y: i32, w: u32, h: u32) -> VkRect2D {
    VkRect2D { offset: VkOffset2D { x, y }, extent: VkExtent2D { width: w, height: h } }
}

fn parts(v: VkViewport) -> [f32; 6] {
    [v.x, v.y, v.width, v.height, v.minDepth, v.maxDepth]
}

#[test]
fn viewport_of_both_origins() {
    let mut d = state();
    // none set: the whole pass; lower left: vy = 0 + 720, vh = -720; Vulkan's y = vy + vh = 0, height 720
    assert_eq!(parts(viewport(&d, 1280, 720, true)), [0.0, 0.0, 1280.0, 720.0, 0.0, 1.0]);
    // upper left: y = 720, height -720
    assert_eq!(parts(viewport(&d, 1280, 720, false)), [0.0, 720.0, 1280.0, -720.0, 0.0, 1.0]);
    d.has_vp = 1;
    d.vp[0] = [10.0, 20.0, 100.0, 50.0];
    assert_eq!(parts(viewport(&d, 1280, 720, false)), [10.0, 70.0, 100.0, -50.0, 0.0, 1.0]);
    assert_eq!(parts(viewport(&d, 1280, 720, true)), [10.0, 20.0, 100.0, 50.0, 0.0, 1.0]);
    // the y-flip swizzle flips once more; another swizzle leaves it
    d.vp_sw[0] = [0, 1, 0, 0];
    assert_eq!(parts(viewport(&d, 1280, 720, false)), [10.0, 20.0, 100.0, 50.0, 0.0, 1.0]);
    d.vp_sw[0] = [1, 0, 0, 0];
    assert_eq!(parts(viewport(&d, 1280, 720, false)), [10.0, 70.0, 100.0, -50.0, 0.0, 1.0]);
}

#[test]
fn viewport_sizes_of_0_and_the_depth_range() {
    let mut d = state();
    d.has_vp = 1;
    d.vp[0] = [4.0, 8.0, 0.0, 0.0];
    // vh = 1, vw = 1; y = 8 + 1
    assert_eq!(parts(viewport(&d, 1, 1, false)), [4.0, 9.0, 1.0, -1.0, 0.0, 1.0]);
    // lower left: vy = 8, vh = -0.0, which is 0: 1
    assert_eq!(parts(viewport(&d, 1, 1, true)), [4.0, 9.0, 1.0, -1.0, 0.0, 1.0]);
    d.dr = [-0.5, 2.0];
    assert_eq!(parts(viewport(&d, 1, 1, false))[4..], [0.0, 1.0]);
    d.dr = [0.25, 0.75];
    assert_eq!(parts(viewport(&d, 1, 1, false))[4..], [0.25, 0.75]);
    d.dr = [2.0, -1.0];
    assert_eq!(parts(viewport(&d, 1, 1, false))[4..], [1.0, 0.0]);
}

#[test]
fn scissor_inside_outside_and_empty() {
    let d = state();
    let area = rect(0, 0, 100, 50);
    let sc = |x, y, w, h| Scissor { x, y, w, h };
    let got = |s: Scissor| scissor(&d, Some(&s), area).map(|r| (r.offset.x, r.offset.y, r.extent.width, r.extent.height));
    assert_eq!(got(sc(10, 5, 20, 10)), Some((10, 5, 20, 10)));
    // partly outside: the low side clamps to 0 and the high side is not moved by it
    assert_eq!(got(sc(-10, -5, 30, 10)), Some((0, 0, 20, 5)));
    assert_eq!(got(sc(90, 40, 30, 30)), Some((90, 40, 10, 10)));
    assert_eq!(got(sc(100, 0, 10, 10)), None);
    assert_eq!(got(sc(0, 50, 10, 10)), None);
    assert_eq!(got(sc(5, 5, 0, 10)), None);
    assert_eq!(got(sc(-20, 0, 20, 10)), None);
    assert_eq!(got(sc(i32::MAX, 0, i32::MAX, 10)), None);
    // none set, or rasterizer discard: the render area
    assert_eq!(scissor(&d, None, area).map(|r| r.extent.width), Some(100));
    let mut d = state();
    d.rast_discard = 1;
    assert_eq!(scissor(&d, Some(&sc(0, 0, 0, 0)), area).map(|r| r.extent.width), Some(100));
}

#[test]
fn the_box_of_the_draws() {
    let mut s = State::boxed();
    let p = &mut s.r;
    (p.nci, p.full_w, p.full_h) = (1, 100, 100);
    (p.bc_x0, p.bc_y0, p.bc_x1, p.bc_y1) = (u32::MAX, u32::MAX, 0, 0);
    let vp = VkViewport { x: 10.5, y: 60.0, width: 20.0, height: -40.25, minDepth: 0.0, maxDepth: 1.0 };
    track_box(p, false, false, &vp, &rect(0, 0, 100, 100));
    // x 10..31, y floor(19.75) .. 60
    assert_eq!((p.bc_x0, p.bc_y0, p.bc_x1, p.bc_y1), (10, 19, 31, 60));
    let vp = VkViewport { x: -5.0, y: 0.0, width: 200.0, height: 200.0, minDepth: 0.0, maxDepth: 1.0 };
    track_box(p, false, false, &vp, &rect(2, 3, 300, 300));
    assert_eq!((p.bc_x0, p.bc_y0, p.bc_x1, p.bc_y1), (2, 3, 100, 100));
    // empty after the cut: unchanged
    (p.bc_x0, p.bc_y0, p.bc_x1, p.bc_y1) = (50, 50, 60, 60);
    track_box(p, false, false, &vp, &rect(0, 0, 0, 10));
    track_box(p, false, true, &vp, &rect(0, 0, 100, 100));
    assert_eq!((p.bc_x0, p.bc_y1), (50, 60));
    track_box(p, true, false, &vp, &rect(0, 0, 100, 100));
    assert!(p.bc_full);
    assert_eq!(p.bc_x0, 50);
    p.bc_full = false;
    p.nci = 0;
    track_box(p, true, false, &vp, &rect(0, 0, 100, 100));
    assert!(!p.bc_full);
}

#[test]
fn culled_faces() {
    let mut d = state();
    assert!(!all_culled(&d));
    d.poly.set_cull(3);
    assert!(all_culled(&d));
    d.rast_discard = 1;
    assert!(!all_culled(&d));
}

struct Rig {
    d: Box<DState>,
    s: Box<State>,
    dy: Dy,
    cmd: Fake,
    said: Box<Feedback>,
    env: Env,
}

fn rig() -> Rig {
    let mut s = State::boxed();
    (s.r.full_w, s.r.full_h, s.r.area) = (100, 50, rect(0, 0, 100, 50));
    (s.r.df, s.r.sf) = (VK_FORMAT_D32_SFLOAT, VK_FORMAT_S8_UINT);
    // SAFETY: all valid as zero bytes.
    let (dy, said) = unsafe { (std::mem::zeroed(), Box::<Feedback>::new_zeroed().assume_init()) };
    Rig { d: state(), s, dy, cmd: Fake::default(), said, env: Env { origin_ll: true, queue_origin_ll: true, depth_bias_clamp: true, fb_loop: false } }
}

impl Rig {
    fn apply(&mut self, call: &Call) -> (Applied, Vec<String>) {
        let set = Set { dy: &mut self.dy, cmd: &mut self.cmd, filter: true };
        let r = apply(set, &self.d, &mut self.s.r, self.env, &mut self.said, call);
        (r, std::mem::take(&mut self.cmd.calls))
    }
}

fn call<'a>(sc: Option<&'a Scissor>) -> Call<'a> {
    Call { scissor: sc, topo: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, itype: None, has_gs: false, fbl_seen: 0, fs_key: 7 }
}

#[test]
fn a_whole_draw_then_only_what_changed() {
    let mut r = rig();
    let (a, got) = r.apply(&call(None));
    assert_eq!(a, Applied::Done { restart: false });
    // cull NONE; NVN CCW != lower-left queue (both 1) -> clockwise (1); depth off, LESS (1); stencil KEEP (0), ALWAYS (7)
    let want = [
        "vp 0 0 100 50 0 1", "sc 0 0 100 50", "cull 0", "ff 1", "topo 3", "dt 0", "dw 0", "dc 1", "dbt 0", "stt 0",
        "sop 1 [0, 0, 0, 7]", "sop 2 [0, 0, 0, 7]", "cm 1 255", "cm 2 255", "wm 1 255", "wm 2 255", "ref 1 0", "ref 2 0",
        "dbe 0", "db 0 0 0", "rd 0", "bc [0.0, 0.0, 0.0, 0.0]", "lw 1", "pr 0",
    ];
    assert_eq!(got, want);
    // the same again: nothing
    assert_eq!(r.apply(&call(None)).1, Vec::<String>::new());
    // another target: viewport and scissor
    (r.s.r.full_w, r.s.r.full_h, r.s.r.area) = (20, 10, rect(0, 0, 20, 10));
    assert_eq!(r.apply(&call(None)).1, ["vp 0 0 20 10 0 1", "sc 0 0 20 10"]);
}

#[test]
fn an_empty_scissor_stops_after_the_viewport() {
    let mut r = rig();
    let sc = Scissor { x: 0, y: 0, w: 0, h: 5 };
    let (a, got) = r.apply(&call(Some(&sc)));
    assert_eq!(a, Applied::Empty);
    assert_eq!(got, ["vp 0 0 100 50 0 1"]);
    assert!(!r.dy.valid);
}

#[test]
fn depth_stencil_bias_and_faces() {
    let mut r = rig();
    r.d.ds.set_dt(1);
    r.d.ds.set_dw(1);
    r.d.ds.set_df(8);
    r.d.ds.set_st(1);
    r.d.ds.set_fail_f(3);
    r.d.ds.set_zpass_f(4);
    r.d.ds.set_zfail_f(8);
    r.d.ds.set_sf_f(3);
    r.d.ds.set_fail_b(9);
    r.d.ds.set_zpass_b(0);
    r.d.ds.set_zfail_b(2);
    r.d.ds.set_sf_b(12);
    r.d.poly.set_cull(2);
    r.d.poly.set_offset_en(4);
    r.d.po.factor = 1.5;
    r.d.po.units = 2.0;
    r.d.po.clamp = 0.5;
    r.env.queue_origin_ll = false;
    let got = r.apply(&call(None)).1;
    for w in ["cull 2", "ff 0", "dt 1", "dw 1", "dc 7", "stt 1", "sop 1 [2, 3, 7, 2]", "sop 2 [0, 0, 1, 7]", "dbe 1", "db 2 0.5 1.5"] {
        assert!(got.iter().any(|g| g == w), "{w} in {got:?}");
    }
    // the offset is per polygon mode, the clamp per device
    let mut r2 = rig();
    r2.d.poly.set_offset_en(4);
    r2.d.poly.set_mode(1);
    r2.d.po.units = 2.0;
    assert!(r2.apply(&call(None)).1.contains(&"dbe 0".to_string()));
    let mut r3 = rig();
    r3.d.poly.set_offset_en(1);
    r3.d.poly.set_mode(0);
    r3.d.po.clamp = 0.5;
    r3.d.po.units = 2.0;
    r3.env.depth_bias_clamp = false;
    let got = r3.apply(&call(None)).1;
    assert!(got.contains(&"dbe 1".to_string()) && got.contains(&"db 2 0 0".to_string()), "{got:?}");
    // no depth or stencil attachment: tests off
    let mut r4 = rig();
    (r4.s.r.df, r4.s.r.sf) = (VK_FORMAT_UNDEFINED, VK_FORMAT_UNDEFINED);
    r4.d.ds.set_dt(1);
    r4.d.ds.set_st(1);
    let got = r4.apply(&call(None)).1;
    assert!(got.contains(&"dt 0".to_string()) && got.contains(&"stt 0".to_string()) && got.contains(&"dw 0".to_string()));
}

#[test]
fn restart_only_for_indexed_strips_and_fans() {
    let mut r = rig();
    r.d.restart.on = 1;
    r.d.restart.index = 0xffff;
    let mut c = call(None);
    c.topo = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP;
    assert_eq!(r.apply(&c).0, Applied::Done { restart: false });
    c.itype = Some(1);
    let (a, got) = r.apply(&c);
    assert_eq!((a, got), (Applied::Done { restart: true }, vec!["pr 1".to_string()]));
    c.topo = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    assert_eq!(r.apply(&c).0, Applied::Done { restart: false });
    c.topo = VK_PRIMITIVE_TOPOLOGY_LINE_STRIP;
    r.d.restart.on = 0;
    assert_eq!(r.apply(&c).0, Applied::Done { restart: false });
}

#[test]
fn feedback_loop_aspects_and_the_pass_keeping_depth() {
    let mut r = rig();
    r.env.fb_loop = true;
    let mut c = call(None);
    // nothing sampled: 0
    assert_eq!(r.apply(&c).1.last().unwrap(), "fbl 0");
    // colour and depth sampled, depth not written: colour only
    c.fbl_seen = 1 | 2;
    assert_eq!(r.apply(&c).1, ["fbl 1"]);
    assert!(!r.s.r.dloop);
    r.d.ds.set_dt(1);
    let got = r.apply(&c).1;
    assert_eq!(got, ["dt 1", "dw 1", "fbl 3"]);
    assert!(r.s.r.dloop);
    // the depth aspect stays for a later depth-writing draw that samples nothing
    c.fbl_seen = 0;
    assert_eq!(r.apply(&c).1, ["fbl 2"]);
    r.d.ds.set_dw(0);
    assert_eq!(r.apply(&c).1, ["dw 0", "fbl 0"]);
    // a shader is remembered once
    assert_eq!(r.said.n, 1);
    c.fbl_seen = 1;
    c.fs_key = 8;
    r.apply(&c);
    r.apply(&c);
    assert_eq!(r.said.n, 2);
}
