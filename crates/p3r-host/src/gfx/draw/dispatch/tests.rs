use super::*;
use crate::gfx::draw::taa::{Image, Run, Upscaler};
use crate::gfx::draw::ubq::Ubq;
use crate::gfx::shader_lib::{Bind, Entry};

const CB: VkCommandBuffer = VkCommandBuffer(5);
const BASE: VkPipeline = VkPipeline(1);
const VARIANT: VkPipeline = VkPipeline(2);
const C0: VkBuffer = VkBuffer(9);
const ARGS: VkBuffer = VkBuffer(8);

/// A compute shader with a spill record of `spill` bytes (0: none). Leaked, as the real ones live on.
fn shader(key: u64, spill: u32) -> *mut Shader {
    // SAFETY: integers, valid as zero bytes.
    let mut e: Box<Entry> = Box::new(unsafe { std::mem::zeroed() });
    // SAFETY: the same.
    let b: &mut [Bind; 1] = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    b[0].kind = 22;
    b[0].bytes = spill;
    e.bind_count = u16::from(spill != 0);
    let mut s = Box::new(Shader::blank(key, std::ptr::null()));
    s.e = Box::leak(e);
    s.b = b.as_ptr();
    Box::into_raw(s)
}

struct Fake {
    log: Vec<String>,
    on: bool,
    statics: bool,
    program: Option<ProgSh>,
    layout: bool,
    pipeline: VkPipeline,
    pending: bool,
    addr: Option<(VkBuffer, u64)>,
    spill_ok: bool,
    bc: bool,
    sampled: bool,
    bind_ok: bool,
    c0: bool,
    walk: Vec<crate::gfx::bind::Res>,
    pend: usize,
    cleared: u64,
}

impl Fake {
    fn new(cs: *mut Shader) -> Fake {
        let mut sh = [std::ptr::null_mut(); 8];
        sh[5] = cs;
        Fake {
            log: vec![],
            on: true,
            statics: true,
            program: Some(ProgSh { sh, bad: 0 }),
            layout: true,
            pipeline: BASE,
            pending: false,
            addr: Some((ARGS, 0x40)),
            spill_ok: true,
            bc: false,
            sampled: false,
            bind_ok: true,
            c0: true,
            walk: vec![],
            pend: 0,
            cleared: 0,
        }
    }
    fn say(&mut self, s: impl Into<String>) {
        self.log.push(s.into());
    }
}

impl taa::Api for Fake {
    fn upscaler(&mut self) -> Option<Upscaler> {
        self.say("upscaler");
        Some(Upscaler::Gsr2)
    }
    fn fsr3_sign(&mut self) -> f32 {
        -1.0
    }
    fn rd(&mut self, _q: &Ubq, _addr: u64, out: &mut [u8]) -> bool {
        out.fill(0);
        for at in [0x20, 0x40, 0x50] {
            if out.len() == 192 {
                out[at] = 1;
            }
        }
        true
    }
    fn image(&mut self, tid: i32, _cb: VkCommandBuffer) -> Option<Image> {
        let _ = tid;
        Some(Image { img: 1, w: 8, h: 4, aspect: 3, bw: 1, samples: 1, lv: Some(0) })
    }
    fn own(&mut self, _o: &Image, _cb: VkCommandBuffer) {}
    fn fsr3(&mut self, _r: &Run, _j: [f32; 2]) -> bool {
        false
    }
    fn gsr2(&mut self, _r: &Run, _cl: u32, _dl: u32) -> bool {
        self.say("gsr2");
        true
    }
    fn written(&mut self, _o: &Image) {}
}

impl Api for Fake {
    fn on(&mut self) -> bool {
        self.on
    }
    fn statics_ok(&mut self, _d: &mut Draw) -> bool {
        self.statics
    }
    fn rp_end(&mut self, _d: &mut Draw) {
        self.say("rp_end");
    }
    fn program(&mut self, _d: &mut Draw, _p: *const Prog) -> Option<ProgSh> {
        self.program
    }
    fn layout(&mut self, _sh: &Stages) -> Option<Layout> {
        self.layout.then_some(Layout::NULL)
    }
    fn pipeline(&mut self, _cs: *mut Shader, _lay: &Layout) -> VkPipeline {
        self.pipeline
    }
    fn last_pending(&mut self) -> bool {
        self.pending
    }
    fn gpu_addr(&mut self, addr: u64, n: u64) -> Option<(VkBuffer, VkDeviceSize)> {
        self.say(format!("gpu_addr {addr:#x} {n}"));
        self.addr
    }
    fn spill_buf(&mut self, d: &mut Draw, slice: u32) -> bool {
        struct S;
        impl spill::Api for S {
            fn static_alloc(&mut self, _n: u64, _a: u64) -> Option<crate::gfx::shader::types::Span> {
                Some(crate::gfx::shader::types::Span { buf: VkBuffer(3), ptr: std::ptr::null_mut(), off: 0 })
            }
        }
        self.spill_ok && d.guest.spill.buf(&mut S, slice, 1 << 20, 16)
    }
    fn bc_pending(&mut self) -> bool {
        self.bc
    }
    fn class(&mut self, tid: i32) -> i32 {
        i32::from(tid == 7)
    }
    fn texel(&mut self, _tid: i32) -> (i32, VkFormat) {
        (0, 0)
    }
    fn variant(&mut self, _cs: *mut Shader, _lay: &Layout, m: retype::Masks) -> VkPipeline {
        self.say(format!("variant {} {}", m.um, m.sm));
        if self.pending {
            VkPipeline::NULL
        } else {
            VARIANT
        }
    }
    fn is_buffer(&mut self, tid: i32) -> bool {
        tid >= 100
    }
    fn img_gpu(&mut self, _d: &mut Draw, tid: i32, _dim: u8) -> bool {
        tid == 100
    }
    fn img_make(&mut self, _d: &mut Draw, tid: i32, _dim: u8) {
        self.say(format!("img_make {tid}"));
    }
    fn gcopy_end(&mut self, _d: &mut Draw) {
        self.say("gcopy_end");
    }
    fn fb_loop_take(&mut self) {
        self.say("fb_take");
    }
    fn barrier(&mut self, cb: VkCommandBuffer) {
        if self.pend == cb.0 {
            self.pend = 0;
            self.cleared += 1;
        }
        self.say("barrier");
    }
    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32) {
        assert_eq!((src, src_access, dst, dst_access), (0x800, 0x40, 0x10000, 0x8000 | 0x10000));
        if self.pend == cb.0 {
            self.pend = 0;
            self.cleared += 1;
        }
        self.say("settle");
    }
    fn pend_is(&mut self, cb: VkCommandBuffer) -> bool {
        self.pend == cb.0
    }
    fn swap_pend(&mut self, cb: VkCommandBuffer) -> VkCommandBuffer {
        VkCommandBuffer(std::mem::replace(&mut self.pend, cb.0))
    }
    fn take_cleared(&mut self) -> u64 {
        std::mem::take(&mut self.cleared)
    }
    fn copy(&mut self, _cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, r: &[VkBufferCopy]) {
        let r: Vec<_> = r.iter().map(|r| (r.srcOffset, r.dstOffset, r.size)).collect();
        self.say(format!("copy {} {} {r:?}", src.0, dst.0));
    }
    fn bind_pipeline(&mut self, _cb: VkCommandBuffer, p: VkPipeline) {
        self.say(format!("pipeline {}", p.0));
    }
    fn cmd_dispatch(&mut self, _cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
        self.say(format!("dispatch {x} {y} {z}"));
    }
    fn cmd_dispatch_base(&mut self, _cb: VkCommandBuffer, p: [u32; 6]) {
        self.say(format!("base {p:?}"));
    }
    fn cmd_dispatch_indirect(&mut self, _cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize) {
        self.say(format!("indirect {} {o}", b.0));
    }
    fn mod_off(&mut self, addr: u64) -> Option<(String, u64)> {
        (addr >= 0x1000).then(|| ("main".into(), addr - 0x1000))
    }
}

impl Later for Fake {
    fn walk(&mut self, d: &mut Draw, _s: &DState, _sh: &Stages) {
        d.walk.n[5] = self.walk.len() as i32;
        d.walk.r[5][..self.walk.len()].copy_from_slice(&self.walk);
        self.say("walk");
    }
    fn make_sampled(&mut self, _d: &mut Draw, _s: &DState, _sh: &Stages, dry: bool) -> bool {
        self.say(format!("sampled dry={dry}"));
        self.sampled
    }
    fn bc_reads(&mut self, _d: &mut Draw, _sh: &Stages, keep: bool, at: &str) {
        self.say(format!("bc_reads {keep} {at}"));
    }
    fn bind(&mut self, d: &mut Draw, s: &DState, _sh: &Stages, _lay: &Layout, c0: &mut C0At) -> bool {
        if self.c0 {
            *c0 = C0At { buf: C0, off: 0x100 };
        }
        assert_eq!((s.b.dispatch, s.b.nvn2), (s.b.dispatch, 1));
        let _ = d;
        self.say("bind");
        self.bind_ok
    }
}

fn draw() -> Box<Draw> {
    let mut d = Draw::boxed();
    d.cb = CB;
    d
}

fn dstate() -> Box<DState> {
    // SAFETY: integers, floats and raw pointers, valid as zero bytes.
    Box::new(unsafe { std::mem::zeroed() })
}

fn dp(x: i32, y: i32, z: i32, ind: u64) -> Dispatch {
    Dispatch { x, y, z, caller: 0x1234, ind }
}

fn run(f: &mut Fake, d: &mut Draw, s: &mut DState, p: Dispatch) -> Vec<String> {
    // the state records' program
    s.cprog = std::ptr::NonNull::<Prog>::dangling().as_ptr();
    s.inited = 1;
    // SAFETY: the test's shaders are leaked.
    unsafe { dispatch(f, d, s, &p) };
    std::mem::take(&mut f.log)
}

fn once(f: &mut Fake, p: Dispatch) -> Vec<String> {
    run(f, &mut draw(), &mut dstate(), p)
}

#[test]
fn a_direct_dispatch() {
    let mut f = Fake::new(shader(0x11, 0));
    let (mut d, mut s) = (draw(), dstate());
    let log = run(&mut f, &mut d, &mut s, dp(2, 3, 4, 0));
    assert_eq!(log, ["rp_end", "walk", "sampled dry=true", "bind", "gcopy_end", "fb_take", "pipeline 1", "dispatch 2 3 4"]);
    assert_eq!((s.b.dispatch, s.b.nvn2, f.pend), ([2, 3, 4], 1, 5));
}

#[test]
fn no_groups_binds_and_leaves_the_barrier_but_dispatches_nothing() {
    let mut f = Fake::new(shader(0x11, 0));
    let log = once(&mut f, dp(0, 3, 4, 0));
    assert_eq!(log.last().unwrap(), "pipeline 1");
    assert_eq!(f.pend, 5);
}

#[test]
fn sampled_images_and_bc_copies_come_before_the_retype() {
    let mut f = Fake::new(shader(0x11, 0));
    f.sampled = true;
    let mut img = crate::gfx::bind::Res { what: what::IMG, desc: 3, flags: 0, dim: 1, binding: 0, elem: 0, bank: 0, tid: 7, sid: 0, addr: 0, size: 0 };
    f.walk = vec![img];
    let log = once(&mut f, dp(1, 1, 1, 0));
    assert_eq!(
        log,
        ["rp_end", "walk", "sampled dry=true", "sampled dry=false", "bc_reads false dispatch sampled texture", "variant 1 0", "bind", "gcopy_end", "fb_take", "pipeline 2", "dispatch 1 1 1"]
    );
    // a pending BC copy: no dry run
    f.bc = true;
    f.sampled = false;
    img.tid = 1;
    f.walk = vec![img];
    let log = once(&mut f, dp(1, 1, 1, 0));
    assert_eq!(log[2..4], ["sampled dry=false", "bc_reads false dispatch sampled texture"]);
    // the variant is being made
    f.walk[0].tid = 7;
    f.pending = true;
    let warm = COUNTS.warm_skips();
    assert_eq!(once(&mut f, dp(1, 1, 1, 0)).last().unwrap(), "variant 1 0");
    assert!(COUNTS.warm_skips() > warm);
}

#[test]
fn buffer_textures_read_as_images_are_made_and_storage_ones_are_not() {
    let mut f = Fake::new(shader(0x11, 0));
    let tex = |desc, tid| crate::gfx::bind::Res { what: what::TEX, desc, flags: 0, dim: 5, binding: 0, elem: 0, bank: 0, tid, sid: 0, addr: 0, size: 0 };
    f.walk = vec![tex(1, 100), tex(3, 100), tex(1, 101), tex(1, 7), tex(1, 0)];
    let log = once(&mut f, dp(1, 1, 1, 0));
    assert_eq!(log.iter().filter(|l| l.starts_with("img_make")).collect::<Vec<_>>(), ["img_make 100"]);
}

#[test]
fn the_taa_replaces_the_dispatch() {
    let mut f = Fake::new(shader(taa::KEYS[1], 0));
    let buf = |desc, binding, size| crate::gfx::bind::Res { what: what::BUF, desc, flags: 0, dim: 0, binding, elem: 0, bank: 0, tid: 0, sid: 0, addr: 0x40, size };
    f.walk = vec![buf(7, 2, 192), buf(6, 5, 0x1690)];
    let n = COUNTS.stats().2;
    let log = once(&mut f, dp(1, 1, 1, 0));
    assert_eq!(log, ["rp_end", "walk", "sampled dry=true", "upscaler", "gsr2"]);
    assert!(COUNTS.stats().2 > n);
    assert_eq!(f.pend, 0);
}

#[test]
fn an_indirect_dispatch_copies_the_counts_twice_and_barriers_after_the_copy() {
    let mut f = Fake::new(shader(0x11, 0));
    f.pend = 5;
    let mut d = draw();
    let log = run(&mut f, &mut d, &mut dstate(), dp(0, 0, 0, 0x7000));
    assert_eq!(
        log,
        [
            "rp_end",
            "gpu_addr 0x7000 12",
            "walk",
            "sampled dry=true",
            "bind",
            "gcopy_end",
            "fb_take",
            "settle",
            "copy 8 9 [(64, 768, 12), (64, 260, 12)]",
            "barrier",
            "pipeline 1",
            "indirect 8 64"
        ]
    );
    assert_eq!(f.pend, 5);
    // no c0: nothing copied
    let mut f = Fake::new(shader(0x11, 0));
    f.c0 = false;
    let log = once(&mut f, dp(0, 0, 0, 0x7000));
    assert!(!log.iter().any(|l| l.starts_with("copy")));
}

#[test]
fn skips() {
    let other = |f: &mut Fake, p: Dispatch| {
        let (_, s0, _) = COUNTS.stats();
        let log = once(f, p);
        assert!(COUNTS.stats().1 > s0);
        log
    };
    let cs = shader(0x11, 0);
    let mut f = Fake::new(cs);
    f.on = false;
    assert!(other(&mut f, dp(1, 1, 1, 0)).is_empty());
    let mut f = Fake::new(cs);
    f.statics = false;
    assert!(other(&mut f, dp(1, 1, 1, 0)).is_empty());
    let mut f = Fake::new(cs);
    f.program = None;
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    let mut f = Fake::new(cs);
    f.program.as_mut().unwrap().bad = 1 << 5;
    let dev = COUNTS.skips().0[Cause::Shader as usize];
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    assert!(COUNTS.skips().0[Cause::Shader as usize] > dev);
    let mut f = Fake::new(std::ptr::null_mut());
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    let mut f = Fake::new(cs);
    f.layout = false;
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    let mut f = Fake::new(cs);
    f.pipeline = VkPipeline::NULL;
    let dev = COUNTS.skips().0[Cause::Pipeline as usize];
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    assert!(COUNTS.skips().0[Cause::Pipeline as usize] > dev);
    let mut f = Fake::new(cs);
    f.pipeline = VkPipeline::NULL;
    f.pending = true;
    let warm = COUNTS.warm_skips();
    other(&mut f, dp(1, 1, 1, 0));
    assert!(COUNTS.warm_skips() > warm);
    for addr in [None, Some((ARGS, 2))] {
        let mut f = Fake::new(cs);
        f.addr = addr;
        assert_eq!(other(&mut f, dp(1, 1, 1, 0x7000)), ["rp_end", "gpu_addr 0x7000 12"]);
    }
    let mut f = Fake::new(shader(0x11, 4096));
    f.spill_ok = false;
    assert_eq!(other(&mut f, dp(1, 1, 1, 0)), ["rp_end"]);
    // a failed bind: after the copies' barrier and the feedback's take
    let mut f = Fake::new(cs);
    f.bind_ok = false;
    assert_eq!(other(&mut f, dp(1, 1, 1, 0))[3..], ["bind", "gcopy_end", "fb_take"]);
    // no command buffer
    let mut f = Fake::new(cs);
    let mut d = Draw::boxed();
    assert!(run(&mut f, &mut d, &mut dstate(), dp(1, 1, 1, 0)).is_empty());
}

#[test]
fn a_spill_in_one_part_gets_a_full_barrier_at_once() {
    // 16 MiB capped to 1 MiB of 256 KiB slices: 4
    let mut f = Fake::new(shader(0x11, 256 << 10));
    f.pend = 77;
    let mut d = draw();
    let log = run(&mut f, &mut d, &mut dstate(), dp(2, 1, 1, 0));
    assert_eq!(log[log.len() - 3..], ["pipeline 1", "dispatch 2 1 1", "barrier"]);
    assert_eq!((d.guest.spill.range, f.pend), (2 * (256 << 10), 77));
    // as many groups as slices, none, and an indirect one
    let log = run(&mut f, &mut d, &mut dstate(), dp(4, 1, 1, 0));
    assert_eq!(log[log.len() - 2..], ["dispatch 4 1 1", "barrier"]);
    run(&mut f, &mut d, &mut dstate(), dp(0, 1, 1, 0));
    assert_eq!(d.guest.spill.range, 256 << 10);
    run(&mut f, &mut d, &mut dstate(), dp(1, 1, 1, 0x7000));
    assert_eq!(d.guest.spill.range, 4 * (256 << 10));
}

#[test]
fn a_spill_in_three_parts_has_barriers_between_and_none_before_the_first() {
    let mut f = Fake::new(shader(0x11, 256 << 10));
    let log = once(&mut f, dp(2, 2, 3, 0));
    assert_eq!(
        log[log.iter().position(|l| l == "pipeline 1").unwrap()..],
        ["pipeline 1", "base [0, 0, 0, 2, 2, 1]", "barrier", "base [0, 0, 1, 2, 2, 1]", "barrier", "base [0, 0, 2, 2, 2, 1]", "barrier"]
    );
}

#[test]
fn two_in_a_row_save_a_barrier_and_one_before_a_draw_settles() {
    let mut f = Fake::new(shader(0xab, 0));
    let (mut d, mut s) = (draw(), dstate());
    run(&mut f, &mut d, &mut s, dp(1, 1, 1, 0));
    run(&mut f, &mut d, &mut s, dp(1, 1, 1, 0));
    assert_eq!((d.disp.saved, d.disp.settled), (1, 0));
    settle(&mut f, &mut d.disp, VkCommandBuffer(6));
    settle(&mut f, &mut d.disp, VkCommandBuffer::NULL);
    assert_eq!((d.disp.settled, f.log.len()), (0, 0));
    settle(&mut f, &mut d.disp, CB);
    settle(&mut f, &mut d.disp, CB);
    assert_eq!((d.disp.settled, f.log.as_slice()), (1, &["settle".to_string()][..]));
    // the census takes the counts: 2 dispatches over 2 frames
    let cleared = f.take_cleared();
    assert_eq!(cleared, 1);
    let line = d.disp.census_line(2, cleared, |a| f.mod_off(a)).unwrap();
    assert_eq!(
        line,
        "dispatches up to frame 2: 1.0 a frame; barriers after them recorded 0.5 a frame, not needed 0.5 (DM_VK_DISPATCH_ORDER); most: 00000000000000ab from main+0x234 1.0 a frame (1 groups each)"
    );
    assert_eq!(d.disp.census_line(3, 0, |_| None), None);
}

#[test]
fn the_census_keeps_the_six_most_and_the_first_of_ties() {
    let mut d = draw();
    let st = &mut d.disp;
    // keys 1..=7 counted: 1, 3, 2, 3, 1, 5, 1 times; 100 groups each, one indirect (0 groups)
    for (k, times) in [1u64, 3, 2, 3, 1, 5, 1].iter().enumerate() {
        for t in 0..*times {
            st.census.count(k as u64 + 1, 0, if k == 5 && t == 0 { 0 } else { 100 });
        }
    }
    let line = st.census_line(1, 0, |_| None).unwrap();
    let keys: Vec<u64> = line.split("most: ").nth(1).unwrap().split(", ").map(|p| u64::from_str_radix(&p[..16], 16).unwrap()).collect();
    // by hand from the hash: the table holds keys 4, 7 at 0, 1 and 6, 5, 3, 2, 1 at 251..255, so 4 is
    // ahead of 2 and 7 of 5, and key 1, the last one, does not take the sixth place from 5
    assert_eq!(keys, [6, 4, 2, 3, 7, 5]);
    assert!(line.contains("0000000000000006 from ?+0 5.0 a frame (80 groups each)"));
    assert!(line.starts_with("dispatches up to frame 1: 16.0 a frame;"));
}

#[test]
fn a_full_census_drops_and_the_line_fits_the_c_s_buffer() {
    let mut d = draw();
    for k in 0..300u64 {
        d.disp.census.count(k + 1, 0xffff_ffff_ffff_ffff, 1);
    }
    assert_eq!(d.disp.census.dropped, 44);
    let line = d.disp.census_line(1, 0, |_| Some(("a".repeat(200), 1))).unwrap();
    assert_eq!(line.len(), 899);
    assert!(line.starts_with("dispatches up to frame 1: 300.0 a frame;"));
}
