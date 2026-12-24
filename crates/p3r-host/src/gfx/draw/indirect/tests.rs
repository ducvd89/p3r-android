//! Expected values from `vka_draw_range.h`, `vka_mdi_gpu` / `mdi_*` and the draw lines of `draw_body`
//! (C 2626-2675, 2718-2745, 3079-3147).

use super::*;

#[derive(Default)]
struct Fake {
    mem: std::collections::HashMap<u64, u8>,
    /// Placed ranges: guest start, length, buffer.
    placed: Vec<(u64, u64, u64)>,
    scratch: Vec<Vec<u32>>,
    no_scratch: bool,
    calls: Vec<String>,
}

impl Fake {
    fn write(&mut self, at: u64, words: &[u32]) {
        for (i, b) in words.iter().flat_map(|w| w.to_le_bytes()).enumerate() {
            self.mem.insert(at + i as u64, b);
        }
    }
    fn words(&self, n: usize) -> &[u32] {
        &self.scratch.last().unwrap()[..n]
    }
}

impl Api for Fake {
    fn cpu_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
        for (i, o) in out.iter_mut().enumerate() {
            match self.mem.get(&(addr + i as u64)) {
                Some(&b) => *o = b,
                None => return false,
            }
        }
        true
    }
    fn addr_run(&mut self, addr: u64, len: u64) -> (u64, VkBuffer, u64) {
        for &(start, n, buf) in &self.placed {
            if addr >= start && addr < start + n {
                return (len.min(start + n - addr), VkBuffer(buf), addr - start);
            }
        }
        (0, VkBuffer::NULL, 0)
    }
    fn scratch(&mut self, n: u64, _align: u64) -> Option<Span> {
        if self.no_scratch {
            return None;
        }
        self.scratch.push(vec![0; (n as usize).div_ceil(4)]);
        let ptr = self.scratch.last_mut().unwrap().as_mut_ptr().cast();
        Some(Span { buf: VkBuffer(99), ptr, off: 16 })
    }
    fn draw(&mut self, v: u32, i: u32, f: u32, b: u32) {
        self.calls.push(format!("draw {v} {i} {f} {b}"));
    }
    fn draw_indexed(&mut self, n: u32, i: u32, vo: i32, b: u32) {
        self.calls.push(format!("indexed {n} {i} {vo} {b}"));
    }
    fn draw_indirect(&mut self, b: VkBuffer, o: u64, s: u32) {
        self.calls.push(format!("indirect {} {o} {s}", b.0));
    }
    fn draw_indexed_indirect(&mut self, b: VkBuffer, o: u64, s: u32) {
        self.calls.push(format!("indexed indirect {} {o} {s}", b.0));
    }
    fn draw_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, m: u32, s: u32) {
        self.calls.push(format!("count {} {o} {} {co} {m} {s}", b.0, cb.0));
    }
    fn draw_indexed_indirect_count(&mut self, b: VkBuffer, o: u64, cb: VkBuffer, co: u64, m: u32, s: u32) {
        self.calls.push(format!("indexed count {} {o} {} {co} {m} {s}", b.0, cb.0));
    }
}

#[derive(Default)]
struct Cmd {
    binds: Vec<(u64, u64, u64, VkIndexType)>,
}

impl DynCmd for Cmd {
    fn bind_pipeline(&mut self, _: VkPipeline) {}
    fn viewport(&mut self, _: &VkViewport) {}
    fn scissor(&mut self, _: &VkRect2D) {}
    fn cull_mode(&mut self, _: u32) {}
    fn front_face(&mut self, _: u32) {}
    fn topology(&mut self, _: u32) {}
    fn depth_test(&mut self, _: u32) {}
    fn depth_write(&mut self, _: u32) {}
    fn depth_compare(&mut self, _: u32) {}
    fn depth_bounds_test(&mut self, _: u32) {}
    fn stencil_test(&mut self, _: u32) {}
    fn stencil_op(&mut self, _: u32, _: [u32; 4]) {}
    fn stencil_compare_mask(&mut self, _: u32, _: u32) {}
    fn stencil_write_mask(&mut self, _: u32, _: u32) {}
    fn stencil_reference(&mut self, _: u32, _: u32) {}
    fn depth_bias_enable(&mut self, _: u32) {}
    fn depth_bias(&mut self, _: f32, _: f32, _: f32) {}
    fn rasterizer_discard(&mut self, _: u32) {}
    fn blend_constants(&mut self, _: &[f32; 4]) {}
    fn line_width(&mut self, _: f32) {}
    fn primitive_restart(&mut self, _: u32) {}
    fn feedback_loop(&mut self, _: u32) {}
    fn has_bind_index2(&self) -> bool {
        true
    }
    fn bind_index(&mut self, _: VkBuffer, _: u64, _: VkIndexType) {
        panic!("the sized bind is used");
    }
    fn bind_index2(&mut self, b: VkBuffer, o: u64, size: u64, t: VkIndexType) {
        self.binds.push((b.0, o, size, t));
    }
}

fn arrays(count: i32) -> Draw {
    Draw { prim: 4, count, first: 10, ..Draw::default() }
}

fn elements(itype: i32, count: i32) -> DrawIdx {
    DrawIdx { prim: 4, itype, count, ibuf: 0x1000, base_vertex: -2, ..DrawIdx::default() }
}

fn params(expand: i32) -> Issue {
    Issue { expand, instances: 3, base_instance: 5, multi: Multi::default(), restart: false, idx8: true }
}

fn run(f: &mut Fake, call: &Call, s: &Issue) -> (bool, Cmd) {
    // SAFETY: valid as zero bytes.
    let mut ib: Ib = unsafe { std::mem::zeroed() };
    let mut cmd = Cmd::default();
    let ok = issue(f, &mut ib, &mut cmd, call, s);
    (ok, cmd)
}

#[test]
fn ranges() {
    assert_eq!(index_span(100, 2, 50, false), 100);
    assert_eq!(index_span(99, 2, 50, false), 0);
    assert_eq!(index_span(7, 4, 0, false), 0);
    assert_eq!(index_span(11, 4, 1, true), 8);
    assert_eq!(index_span(3, 2, 100, true), 2);
    assert_eq!(index_span(5, 1, 100, true), 5);
    assert_eq!(arg_span(0, 16, 16), 0);
    assert_eq!(arg_span(1, 32, 16), 16);
    assert_eq!(arg_span(3, 32, 20), 84);
    assert_eq!(expanded_count(1, 0), 0);
    assert_eq!(expanded_count(1, 3), 0);
    assert_eq!(expanded_count(1, 4), 6);
    assert_eq!(expanded_count(1, 5), 6);
    assert_eq!(expanded_count(1, 8), 12);
    assert_eq!(expanded_count(2, 0), 0);
    assert_eq!(expanded_count(2, 1), 2);
    assert_eq!(expanded_count(2, 3), 4);
    assert_eq!(expanded_count(2, u32::MAX), 0);
    assert_eq!(expanded_count(1, u32::MAX), 0);
}

#[test]
fn which_calls_are_empty_or_unknown() {
    assert!(Call::Arrays(arrays(0)).empty());
    assert!(Call::Arrays(arrays(-1)).empty());
    assert!(!Call::Arrays(arrays(1)).empty());
    assert!(!Call::Arrays(Draw { ind: 4, ..arrays(0) }).empty());
    assert_eq!(Call::Elements(elements(2, 1)).unknown_index_type(), None);
    assert_eq!(Call::Elements(elements(3, 1)).unknown_index_type(), Some(3));
    assert_eq!(Call::Elements(elements(-1, 1)).unknown_index_type(), Some(-1));
    assert_eq!(Call::Arrays(arrays(1)).unknown_index_type(), None);
    assert_eq!(Call::Arrays(arrays(1)).instances(), 1);
    assert_eq!(Call::Arrays(Draw { instances: -4, ..arrays(1) }).instances(), 1);
    assert_eq!(Call::Arrays(Draw { instances: 4, ..arrays(1) }).instances(), 4);
}

const CAPS: Caps = Caps { draw_count: true, max_count: 100, has_arrays: true, has_elements: true };

#[test]
fn native_multi_draws() {
    assert!(mdi_gpu(false, 4, 1, 16, CAPS));
    assert!(mdi_gpu(true, 4, 100, 20, CAPS));
    assert!(!mdi_gpu(false, 4, 0, 16, CAPS));
    assert!(!mdi_gpu(false, 4, 101, 16, CAPS));
    assert!(!mdi_gpu(false, 4, 1, 12, CAPS));
    assert!(!mdi_gpu(true, 4, 1, 16, CAPS));
    assert!(!mdi_gpu(false, 4, 1, 18, CAPS));
    assert!(!mdi_gpu(false, 7, 1, 16, CAPS)); // quads
    assert!(!mdi_gpu(false, 2, 1, 16, CAPS)); // line loop
    assert!(!mdi_gpu(false, 99, 1, 16, CAPS));
    assert!(!mdi_gpu(false, 4, 1, 16, Caps { draw_count: false, ..CAPS }));
    assert!(!mdi_gpu(false, 4, 1, 16, Caps { has_arrays: false, ..CAPS }));
    assert!(!mdi_gpu(true, 4, 1, 20, Caps { has_elements: false, ..CAPS }));
}

#[test]
fn the_multi_draw_step() {
    let no_read = |_: u64, _: &mut [u8]| -> bool { panic!("not read") };
    let c = Call::Arrays(arrays(1));
    assert_eq!(mdi_start(&c, CAPS, no_read), Start::Go(Multi::default()));
    let mut m = Draw { mdi_cnt: 0x50, mdi_n: 3, mdi_stride: 16, ..arrays(1) };
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, no_read), Start::Go(Multi { count_addr: 0x50, n: 3, stride: 16 }));
    m.mdi_i = 1;
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, no_read), Start::Later);
    // not native: the count is read
    m.mdi_stride = 0;
    let count = |n: u32| {
        move |a: u64, out: &mut [u8]| {
            assert_eq!(a, 0x50);
            out.copy_from_slice(&n.to_le_bytes());
            true
        }
    };
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, count(2)), Start::Go(Multi::default()));
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, count(1)), Start::PastCount);
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, |_, _| false), Start::PastCount);
    m.mdi_i = -1;
    assert_eq!(mdi_start(&Call::Arrays(m), CAPS, count(100)), Start::PastCount);
}

#[test]
fn direct_draws() {
    let mut f = Fake::default();
    assert!(run(&mut f, &Call::Arrays(arrays(6)), &params(0)).0);
    assert_eq!(f.calls, ["draw 6 3 10 5"]);
}

#[test]
fn indexed_direct_draws_bind_their_range() {
    let mut f = Fake { placed: vec![(0x1000, 100, 7)], ..Fake::default() };
    let (ok, cmd) = run(&mut f, &Call::Elements(elements(1, 6)), &params(0));
    assert!(ok);
    assert_eq!(cmd.binds, [(7, 0, 12, VK_INDEX_TYPE_UINT16)]);
    assert_eq!(f.calls, ["indexed 6 3 -2 5"]);
    let (_, cmd) = run(&mut f, &Call::Elements(elements(2, 6)), &params(0));
    assert_eq!(cmd.binds, [(7, 0, 24, VK_INDEX_TYPE_UINT32)]);
    let (_, cmd) = run(&mut f, &Call::Elements(elements(0, 6)), &params(0));
    assert_eq!(cmd.binds, [(7, 0, 6, VK_INDEX_TYPE_UINT8)]);
    // not all placed, or unaligned: skipped
    f.calls.clear();
    assert!(!run(&mut f, &Call::Elements(elements(1, 51)), &params(0)).0);
    let mut d = elements(1, 2);
    d.ibuf = 0x1001;
    assert!(!run(&mut f, &Call::Elements(d), &params(0)).0);
    assert!(f.calls.is_empty());
}

#[test]
fn eight_bit_indices_widened() {
    let mut f = Fake::default();
    f.write(0x1000, &[0x04_03_02_01, 0x0605]);
    let s = Issue { idx8: false, ..params(0) };
    let (ok, cmd) = run(&mut f, &Call::Elements(elements(0, 5)), &s);
    assert!(ok);
    assert_eq!(cmd.binds, [(99, 16, 10, VK_INDEX_TYPE_UINT16)]);
    assert_eq!(f.words(3), [0x0002_0001, 0x0004_0003, 0x0000_0005]);
    assert_eq!(f.calls, ["indexed 5 3 -2 5"]);
    // indirect: not possible
    f.calls.clear();
    let d = DrawIdx { ind: 0x2000, ..elements(0, 5) };
    assert!(!run(&mut f, &Call::Elements(d), &s).0);
    // unreadable, and no scratch
    assert!(!run(&mut f, &Call::Elements(elements(0, 100)), &s).0);
    f.no_scratch = true;
    assert!(!run(&mut f, &Call::Elements(elements(0, 5)), &s).0);
    assert!(f.calls.is_empty());
}

#[test]
fn quads_and_line_loops() {
    for (count, want) in [(0, None), (3, None), (4, Some(6)), (5, Some(6)), (8, Some(12))] {
        let mut f = Fake::default();
        let c = Call::Arrays(Draw { prim: 7, ..arrays(count) });
        let (ok, cmd) = run(&mut f, &c, &params(1));
        assert_eq!(ok, want.is_some(), "{count}");
        if let Some(n) = want {
            assert_eq!(cmd.binds, [(99, 16, 4 * n as u64, VK_INDEX_TYPE_UINT32)]);
            assert_eq!(f.calls, [format!("indexed {n} 3 0 5")]);
            assert_eq!(f.words(6), [10, 11, 12, 10, 12, 13]);
            if n == 12 {
                assert_eq!(f.words(12)[6..], [14, 15, 16, 14, 16, 17]);
            }
        }
    }
    for (count, want) in [(1, vec![10, 10]), (2, vec![10, 11, 10]), (3, vec![10, 11, 12, 10])] {
        let mut f = Fake::default();
        let (ok, _) = run(&mut f, &Call::Arrays(Draw { prim: 2, ..arrays(count) }), &params(2));
        assert!(ok);
        assert_eq!(f.words(want.len()), want);
        assert_eq!(f.calls, [format!("indexed {} 3 0 5", want.len())]);
    }
}

#[test]
fn expanded_indexed_quads_read_their_indices() {
    let mut f = Fake::default();
    f.write(0x1000, &[0x0021_0020, 0x0023_0022]);
    let (ok, _) = run(&mut f, &Call::Elements(elements(1, 4)), &params(1));
    assert!(ok);
    assert_eq!(f.words(6), [0x20, 0x21, 0x22, 0x20, 0x22, 0x23]);
    assert_eq!(f.calls, ["indexed 6 3 -2 5"]);
    // unreadable, and a scratch failure: nothing
    f.calls.clear();
    assert!(!run(&mut f, &Call::Elements(elements(1, 8)), &params(1)).0);
    f.no_scratch = true;
    assert!(!run(&mut f, &Call::Elements(elements(1, 4)), &params(1)).0);
    assert!(f.calls.is_empty());
}

#[test]
fn indirect_arrays_and_elements() {
    let mut f = Fake { placed: vec![(0x2000, 0x100, 8), (0x1000, 100, 7)], ..Fake::default() };
    let c = Call::Arrays(Draw { ind: 0x2004, ..arrays(0) });
    assert!(run(&mut f, &c, &params(0)).0);
    assert_eq!(f.calls, ["indirect 8 4 16"]);
    f.calls.clear();
    let c = Call::Elements(DrawIdx { ind: 0x2008, ..elements(1, 1) });
    let (ok, cmd) = run(&mut f, &c, &params(0));
    assert!(ok);
    // every whole index mapped is bound, whatever the count
    assert_eq!(cmd.binds, [(7, 0, 100, VK_INDEX_TYPE_UINT16)]);
    assert_eq!(f.calls, ["indexed indirect 8 8 20"]);
    // unaligned or short arguments
    f.calls.clear();
    for ind in [0x2002, 0x20f4, 0x9000] {
        assert!(!run(&mut f, &Call::Arrays(Draw { ind, ..arrays(0) }), &params(0)).0, "{ind:#x}");
    }
    assert!(!run(&mut f, &Call::Elements(DrawIdx { ind: 0x20f0, ..elements(1, 1) }), &params(0)).0);
    assert!(f.calls.is_empty());
}

#[test]
fn counted_draws_on_the_gpu_and_on_the_cpu() {
    let multi = Multi { count_addr: 0x3000, n: 3, stride: 32 };
    let s = Issue { multi, ..params(0) };
    let mut f = Fake { placed: vec![(0x2000, 0x100, 8), (0x3000, 4, 9), (0x1000, 100, 7)], ..Fake::default() };
    let a = Call::Arrays(Draw { ind: 0x2000, ..arrays(0) });
    let e = Call::Elements(DrawIdx { ind: 0x2000, ..elements(1, 1) });
    assert!(run(&mut f, &a, &s).0);
    assert!(run(&mut f, &e, &s).0);
    assert_eq!(f.calls, ["count 8 0 9 0 3 32", "indexed count 8 0 9 0 3 32"]);
    // records past the buffer: the CPU's count, a draw each for those placed; still counted as a draw
    f.calls.clear();
    f.placed = vec![(0x2000, 40, 8), (0x3000, 4, 9), (0x1000, 100, 7)];
    f.write(0x3000, &[5]);
    assert!(run(&mut f, &a, &s).0);
    assert_eq!(f.calls, ["indirect 8 0 16"]);
    f.calls.clear();
    assert!(run(&mut f, &e, &s).0);
    assert_eq!(f.calls, ["indexed indirect 8 0 20"]);
    // the count unreadable: no draw recorded
    f.calls.clear();
    f.mem.clear();
    assert!(run(&mut f, &a, &s).0);
    assert!(f.calls.is_empty());
}

#[test]
fn expanded_indirect_records() {
    let mut f = Fake::default();
    f.write(0x2000, &[8, 2, 7, 9]);
    let mut c = Call::Arrays(Draw { ind: 0x2000, ..arrays(0) });
    assert_eq!(expand_indirect(&mut f, &mut c), Some(2));
    let Call::Arrays(d) = c else { panic!() };
    assert_eq!((d.count, d.instances, d.first, d.base_instance, d.ind), (8, 2, 7, 9, 0));
    f.write(0x2000, &[4, 3, 5, 0xffff_ffff, 11]);
    let mut c = Call::Elements(DrawIdx { ind: 0x2000, ..elements(2, 0) });
    assert_eq!(expand_indirect(&mut f, &mut c), Some(3));
    let Call::Elements(d) = c else { panic!() };
    assert_eq!((d.count, d.instances, d.ibuf, d.base_vertex, d.base_instance, d.ind), (4, 3, 0x1000 + 20, -1, 11, 0));
    // unreadable (the record of an indexed draw is 20 bytes), nothing to draw, overflow
    f.mem.clear();
    f.write(0x2000, &[4, 3, 5, 0]);
    let start = Call::Elements(DrawIdx { ind: 0x2000, ..elements(2, 0) });
    let mut c = start;
    assert_eq!(expand_indirect(&mut f, &mut c), None);
    assert_eq!(c.ind(), 0x2000);
    for r in [[0, 3, 0, 0, 0], [3, 0, 0, 0, 0]] {
        f.write(0x2000, &r);
        assert_eq!(expand_indirect(&mut f, &mut { start }), None);
    }
    f.write(0x2000, &[4, 1, 1, 0, 0]);
    let mut c = Call::Elements(DrawIdx { ind: 0x2000, ibuf: u64::MAX - 1, ..elements(2, 0) });
    assert_eq!(expand_indirect(&mut f, &mut c), None);
}
