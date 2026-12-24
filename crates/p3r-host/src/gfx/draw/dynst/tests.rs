//! Expected calls come from the `DY_SET` / `DY_SET1` lines, `ib_bind` and `vka_dyn_invalidate` of the C.

use super::*;

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    index2: bool,
}

impl Fake {
    fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.calls)
    }
}

macro_rules! rec {
    ($s:ident, $($a:tt)*) => { $s.calls.push(format!($($a)*)) };
}

impl DynCmd for Fake {
    fn bind_pipeline(&mut self, p: VkPipeline) {
        rec!(self, "pipe {}", p.0);
    }
    fn viewport(&mut self, v: &VkViewport) {
        rec!(self, "vp {} {}", v.x, v.width);
    }
    fn scissor(&mut self, s: &VkRect2D) {
        rec!(self, "sc {} {}", s.offset.x, s.extent.width);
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
    fn feedback_loop(&mut self, v: u32) {
        rec!(self, "fbl {v}");
    }
    fn has_bind_index2(&self) -> bool {
        self.index2
    }
    fn bind_index(&mut self, b: VkBuffer, o: u64, t: VkIndexType) {
        rec!(self, "ib {} {o} {t}", b.0);
    }
    fn bind_index2(&mut self, b: VkBuffer, o: u64, s: u64, t: VkIndexType) {
        rec!(self, "ib2 {} {o} {s} {t}", b.0);
    }
}

fn bound() -> Box<Bound> {
    // SAFETY: the state is valid as zero bytes.
    unsafe { Box::new(std::mem::zeroed()) }
}

fn vp(x: f32) -> VkViewport {
    VkViewport { x, y: 0.0, width: 8.0, height: 8.0, minDepth: 0.0, maxDepth: 1.0 }
}

/// Every setter once, all with zero values.
fn draw(b: &mut Bound, c: &mut Fake, filter: bool) {
    let mut s = b.set(c, filter);
    s.viewport(vp(0.0));
    s.scissor(VkRect2D::default());
    s.cull_mode(0);
    s.front_face(0);
    s.topology(0);
    s.depth_test(0);
    s.depth_write(0);
    s.depth_compare(0);
    s.depth_bounds_test(0);
    s.stencil_test(0);
    s.stencil_op([0; 8]);
    s.stencil_masks([0; 6]);
    s.depth_bias_enable(0);
    s.depth_bias([0.0; 3]);
    s.rasterizer_discard(0);
    s.blend_constants([0.0; 4]);
    s.line_width();
    s.primitive_restart(0);
    s.feedback_loop(0);
    s.done();
}

/// 17 state calls, 2 stencil ops, 6 masks and the line width.
const FIRST: usize = 17 + 2 + 6;

#[test]
fn the_first_draw_sets_everything_and_the_next_nothing() {
    let (mut b, mut c) = (bound(), Fake::default());
    draw(&mut b, &mut c, true);
    assert_eq!(c.take().len(), FIRST);
    draw(&mut b, &mut c, true);
    assert_eq!(c.take(), Vec::<String>::new());
    // without the filter everything but the line width
    draw(&mut b, &mut c, false);
    assert_eq!(c.take().len(), FIRST - 1);
    b.invalidate(|| {});
    draw(&mut b, &mut c, true);
    assert_eq!(c.take().len(), FIRST);
}

#[test]
fn floats_are_compared_as_bits() {
    let (mut b, mut c) = (bound(), Fake::default());
    draw(&mut b, &mut c, true);
    c.take();
    let mut s = b.set(&mut c, true);
    s.viewport(vp(-0.0));
    s.depth_bias([-0.0, 0.0, 0.0]);
    s.blend_constants([0.0, 0.0, 0.0, -0.0]);
    assert_eq!(c.take().len(), 3);
    let nan = f32::NAN;
    let mut s = b.set(&mut c, true);
    s.viewport(vp(nan));
    s.depth_bias([nan, 0.0, 0.0]);
    s.blend_constants([nan; 4]);
    assert_eq!(c.take().len(), 3);
    let mut s = b.set(&mut c, true);
    s.viewport(vp(nan));
    s.depth_bias([nan, 0.0, 0.0]);
    s.blend_constants([nan; 4]);
    assert_eq!(c.take(), Vec::<String>::new());
}

#[test]
fn front_before_back() {
    let (mut b, mut c) = (bound(), Fake::default());
    b.set(&mut c, true).stencil_op([1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(c.take(), ["sop 1 [1, 2, 3, 4]", "sop 2 [5, 6, 7, 8]"]);
    b.set(&mut c, true).stencil_masks([1, 2, 3, 4, 5, 6]);
    assert_eq!(c.take(), ["cm 1 1", "cm 2 2", "wm 1 3", "wm 2 4", "ref 1 5", "ref 2 6"]);
}

#[test]
fn a_new_pass_sets_the_depth_stencil_state_again_and_the_loop() {
    let (mut b, mut c) = (bound(), Fake::default());
    draw(&mut b, &mut c, true);
    c.take();
    b.dy.ds_forget();
    draw(&mut b, &mut c, true);
    // dt dw dc dbt stt, both stencil ops, six masks
    assert_eq!(c.take().len(), 5 + 2 + 6);
    b.dy.fbl_pass_begin();
    draw(&mut b, &mut c, true);
    assert_eq!(c.take(), ["fbl 0"]);
}

#[test]
fn a_pipeline_is_bound_when_it_changes_and_stales_the_vertex_input() {
    let (mut b, mut c) = (bound(), Fake::default());
    let p = VkPipeline(7);
    b.bind_pipeline(&mut c, true, p);
    b.dy.valid = true;
    b.vin.vb.stale = false;
    b.bind_pipeline(&mut c, true, p);
    assert!(!b.vin.vb.stale);
    assert_eq!(c.take(), ["pipe 7"]);
    b.bind_pipeline(&mut c, false, p);
    b.bind_pipeline(&mut c, true, VkPipeline(8));
    assert_eq!(c.take(), ["pipe 7", "pipe 8"]);
    assert!(b.vin.vb.stale);
    b.vin.vb.valid = true;
    b.bind_pipeline_anew(&mut c, VkPipeline(8));
    assert!(!b.vin.vb.valid);
    assert_eq!(c.take(), ["pipe 8"]);
}

#[test]
fn invalidate_forgets_the_index_buffer_and_tells_the_pushes() {
    let (mut b, mut c) = (bound(), Fake::default());
    b.ib.bind(&mut c, VkBuffer(1), 0, 8, 1);
    b.vin.vb.valid = true;
    b.dy.valid = true;
    let mut told = false;
    b.invalidate(|| told = true);
    assert!(told && !b.ib.valid && !b.dy.valid && !b.vin.vb.valid);
}

#[test]
fn the_index_buffer_is_bound_when_it_changes() {
    let (mut b, mut c) = (bound(), Fake { index2: true, ..Default::default() });
    let buf = VkBuffer(3);
    b.ib.bind(&mut c, buf, 4, 100, 1);
    b.ib.bind(&mut c, buf, 4, 100, 1);
    assert_eq!(c.take(), ["ib2 3 4 100 1"]);
    b.ib.bind(&mut c, buf, 4, 200, 1);
    b.ib.bind(&mut c, buf, 8, 200, 1);
    b.ib.bind(&mut c, buf, 8, 200, 0);
    b.ib.bind(&mut c, VkBuffer(4), 8, 200, 0);
    b.ib.bind(&mut c, VkBuffer(4), 8, VK_WHOLE_SIZE, 0);
    assert_eq!(c.take(), ["ib2 3 4 200 1", "ib2 3 8 200 1", "ib2 3 8 200 0", "ib2 4 8 200 0", "ib 4 8 0"]);
}

#[test]
fn without_the_sized_bind_the_size_does_not_count() {
    let (mut b, mut c) = (bound(), Fake::default());
    b.ib.bind(&mut c, VkBuffer(3), 0, 100, 1);
    b.ib.bind(&mut c, VkBuffer(3), 0, 200, 1);
    assert_eq!(c.take(), ["ib 3 0 1"]);
}
