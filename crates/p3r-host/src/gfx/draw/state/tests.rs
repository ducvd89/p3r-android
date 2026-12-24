use super::*;
use crate::gfx::nvn::rec::*;

/// Memory the reads see: `[at, at + 4 * words.len())`, with the words of `holes` unreadable.
#[derive(Default)]
struct Fake {
    pool: (i32, i32),
    ps: Option<ProgSh>,
    at: u64,
    words: Vec<u32>,
    holes: Vec<usize>,
    placed: bool,
    asked: u32,
}

impl Source for Fake {
    fn pool_base(&mut self, _tex: bool, _pool: *const c_void) -> (i32, i32) {
        self.pool
    }
    fn prog_ps(&mut self, _prog: *const Prog) -> Option<ProgSh> {
        self.asked += 1;
        self.ps
    }
    fn cpu_read_gpu(&mut self, src: u64, out: &mut [u32]) -> bool {
        if !self.placed || src != self.at {
            return false;
        }
        out.copy_from_slice(&self.words[..out.len()]);
        true
    }
    fn mem_read(&mut self, src: u64, out: &mut [u32]) -> bool {
        let k = ((src - self.at) / 4) as usize;
        if (k..k + out.len()).any(|i| self.holes.contains(&i) || i >= self.words.len()) {
            return false;
        }
        out.copy_from_slice(&self.words[k..k + out.len()]);
        true
    }
}

fn state() -> Box<DState> {
    // SAFETY: every field is valid as zero bytes.
    let mut d: Box<DState> = unsafe { Box::new(std::mem::zeroed()) };
    d.reset(stamp);
    d
}

/// An 8-aligned payload.
#[repr(C, align(8))]
struct Al<T>(T);

fn run<T>(f: &mut Fake, d: &mut DState, o: u32, p: T) -> bool {
    let p = Al(p);
    // SAFETY: the payload is the operation's record.
    unsafe { op_with(f, d, o, std::ptr::addr_of!(p.0).cast()) }
}

#[test]
fn an_unmade_state_is_reset_and_only_uniform_binds_leave_the_generation() {
    let mut f = Fake::default();
    // SAFETY: valid as zero bytes.
    let mut d: Box<DState> = unsafe { Box::new(std::mem::zeroed()) };
    assert!(!run(&mut f, &mut d, op::END, 0u64));
    assert_eq!((d.inited, d.bind_gen, d.dr[1]), (1, 1, 1.0));
    assert!(run(&mut f, &mut d, op::BIND_UBO, BindBuf::default()));
    assert!(run(&mut f, &mut d, op::BIND_UBO_SMALL, BindUboSmall::default()));
    assert_eq!(d.bind_gen, 1);
    assert!(run(&mut f, &mut d, op::DEPTH_CLAMP, DepthClamp { on: 1 }));
    assert_eq!((d.bind_gen, d.depth_clamp), (2, 1));
    assert!(!run(&mut f, &mut d, op::DRAW, 0u64));
    assert_eq!(d.bind_gen, 3);
}

#[test]
fn pools_keep_their_base_and_first_apart() {
    let mut f = Fake { pool: (100, 256), ..Fake::default() };
    let mut d = state();
    run(&mut f, &mut d, op::SET_TEX_POOL, SetPool { pool: std::ptr::null() });
    f.pool = (7, 0);
    run(&mut f, &mut d, op::SET_SAMP_POOL, SetPool { pool: std::ptr::null() });
    assert_eq!((d.b.tex_base, d.b.tex_first, d.b.samp_base, d.b.samp_first), (100, 256, 7, 0));
}

fn bound(d: &DState) -> Vec<usize> {
    (0..8).filter(|&i| !d.bst[i].is_null()).collect()
}

#[test]
fn a_program_without_a_vertex_shader_leaves_the_vertex_stage() {
    let prog = Prog { magic: 0, nstage: 0, sd: [Default::default(); 6], serial: 1 };
    let p = std::ptr::addr_of!(prog);
    let ps = |vs: bool, bad: u32| {
        let mut x = ProgSh { sh: [std::ptr::null_mut(); 8], bad };
        if vs {
            x.sh[0] = std::ptr::dangling_mut();
        }
        Some(x)
    };
    let cases: [(Option<ProgSh>, &[usize]); 5] = [
        (ps(false, 0), &[1, 2, 3, 4]),
        (ps(true, 0), &[0, 1, 2, 3, 4]),
        (ps(false, 1), &[0, 1, 2, 3, 4]), // a refused one counts
        (ps(false, BAD_MISSING), &[0, 1, 2, 3, 4]),
        (None, &[0, 1, 2, 3, 4]),
    ];
    for (answer, want) in cases {
        let mut f = Fake { ps: answer, ..Fake::default() };
        let mut d = state();
        run(&mut f, &mut d, op::BIND_PROGRAM, BindProgram { prog: p, stages: 0x1f });
        assert_eq!(bound(&d), want);
        assert!(d.cprog.is_null());
    }
    // compute and task / mesh bits; stage 5 never through the loop; no lookup without the vertex bit
    let mut f = Fake::default();
    let mut d = state();
    run(&mut f, &mut d, op::BIND_PROGRAM, BindProgram { prog: p, stages: 0xe2 });
    assert_eq!(d.cprog, p);
    assert_eq!(bound(&d), [1, 6, 7]);
    assert_eq!(f.asked, 0);
    // a null program unbinds, without asking
    run(&mut f, &mut d, op::BIND_PROGRAM, BindProgram { prog: std::ptr::null(), stages: 0x1f });
    assert_eq!(bound(&d), [6, 7]);
    assert_eq!(f.asked, 0);
    assert_eq!(bindprog_mask(0x3f, true, true, false), 0x1e);
    assert_eq!(bindprog_mask(0x3f, false, true, false), 0x1f);
}

#[test]
fn each_state_kind_lands_in_its_field() {
    let mut f = Fake::default();
    let mut d = state();
    let bytes = |b: &[u8]| {
        let mut x = [0u8; 0x18];
        x[..b.len()].copy_from_slice(b);
        x
    };
    let kind = |k: i32, b: &[u8]| BindState { kind: k, bytes: bytes(b) };
    let w: u64 = 5 | 9 << 3;
    run(&mut f, &mut d, op::BIND_STATE, kind(0, &w.to_le_bytes()));
    assert_eq!(d.blend[5].w, w);
    assert_eq!((d.blend[0].target(), d.blend[5].src_rgb()), (0, 9));
    run(&mut f, &mut d, op::BIND_STATE, kind(1, &[1, 2, 3, 4]));
    run(&mut f, &mut d, op::BIND_STATE, kind(2, &[5, 6, 7, 8]));
    run(&mut f, &mut d, op::BIND_STATE, kind(3, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]));
    run(&mut f, &mut d, op::BIND_STATE, kind(4, &[9, 9, 9, 9]));
    run(&mut f, &mut d, op::BIND_STATE, kind(5, &[3; 8]));
    // SAFETY: plain state structs read back as their bytes.
    unsafe {
        let b = |p: *const u8, n: usize| std::slice::from_raw_parts(p, n).to_vec();
        assert_eq!(b(std::ptr::addr_of!(d.color).cast(), 4), [1, 2, 3, 4]);
        assert_eq!(b(std::ptr::addr_of!(d.chmask).cast(), 4), [5, 6, 7, 8]);
        assert_eq!(b(std::ptr::addr_of!(d.ms).cast(), 10), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(b(std::ptr::addr_of!(d.poly).cast(), 4), [9; 4]);
        assert_eq!(b(std::ptr::addr_of!(d.ds).cast(), 8), [3; 8]);
    }
    assert!(run(&mut f, &mut d, op::BIND_STATE, kind(6, &[0xff; 8])));
}

fn words<const N: usize>(a: &[crate::gfx::nvn::obj::VaSt; N]) -> [u32; N] {
    // SAFETY: a VaSt is one word.
    unsafe { std::mem::transmute_copy(a) }
}

#[test]
fn a_vertex_attribute_bind_replaces_the_state_and_streams_merge() {
    let mut f = Fake::default();
    let mut d = state();
    let va = |first, n| BindVattr { first, n, st: std::array::from_fn(|i| 100 + i as u32) };
    run(&mut f, &mut d, op::BIND_VATTR, va(2, 3));
    assert_eq!(d.nattr, 5);
    assert_eq!(words(&d.attr)[..6], [0, 0, 100, 101, 102, 0]);
    run(&mut f, &mut d, op::BIND_VATTR, va(0, 1));
    assert_eq!((d.nattr, words(&d.attr)[2]), (1, 0));
    run(&mut f, &mut d, op::BIND_VATTR, va(16, 0));
    assert_eq!(d.nattr, 16);
    for (first, n) in [(17, 0), (16, 1), (1, 16), (-1, 1), (0, -1)] {
        let (was, s) = (d.nattr, d.s_vfmt);
        run(&mut f, &mut d, op::BIND_VATTR, va(first, n));
        assert_eq!(d.nattr, was);
        assert_ne!(d.s_vfmt, s); // stamped even when refused
    }
    let vs = |first, n| BindVstream { first, n, st: [crate::gfx::nvn::obj::VsSt::default(); 16] };
    run(&mut f, &mut d, op::BIND_VSTREAM, vs(4, 2));
    let s = d.s_vfmt;
    run(&mut f, &mut d, op::BIND_VSTREAM, vs(0, 1));
    assert_eq!(d.nstream, 6);
    assert_ne!(d.s_vfmt, s);
    run(&mut f, &mut d, op::BIND_VSTREAM, vs(15, 2));
    assert_eq!(d.nstream, 6);
}

#[test]
fn buffer_binds_take_their_ranges() {
    let mut f = Fake::default();
    let mut d = state();
    let mut v = BindVbuf { first: 1, n: 2, ..Default::default() };
    v.r[0] = BufRange { address: 10, size: 11 };
    v.r[1] = BufRange { address: 20, size: 21 };
    let s = d.s_vbuf;
    run(&mut f, &mut d, op::BIND_VBUF, v);
    assert_eq!((d.vbuf[1].addr, d.vbuf[2].size), (10, 21));
    assert_ne!(d.s_vbuf, s);
    run(&mut f, &mut d, op::BIND_VBUF1, BindVbuf1 { index: 15, size: 5, addr: 30 });
    assert_eq!((d.vbuf[15].addr, d.vbuf[15].size), (30, 5));
    run(&mut f, &mut d, op::BIND_VBUF1, BindVbuf1 { index: 16, size: 5, addr: 30 }); // refused
    let bb = |stage, index| BindBuf { stage, index, addr: 7, size: 8 };
    run(&mut f, &mut d, op::BIND_UBO, bb(7, 15));
    run(&mut f, &mut d, op::BIND_UBO_SMALL, BindUboSmall { stage: 1, index: 3, size: 4, addr: 9 });
    assert_eq!((d.ubo_dirty[7], d.ubo_dirty[1]), (1 << 15, 8));
    assert_eq!((d.b.ubo[7][15].addr, d.b.ubo[1][3].addr, d.b.ubo[1][3].size), (7, 9, 4));
    for (st, i) in [(8, 0), (-1, 0), (0, 16), (0, -1)] {
        let s = d.s_ssbo;
        run(&mut f, &mut d, op::BIND_UBO, bb(st, i));
        run(&mut f, &mut d, op::BIND_SSBO, bb(st, i));
        assert_eq!(d.s_ssbo, s);
    }
    assert_eq!(d.ubo_dirty[0], 0);
    let s = d.s_ssbo;
    run(&mut f, &mut d, op::BIND_SSBO, bb(2, 15));
    assert_eq!(d.b.ssbo[2][15].size, 8);
    assert!(d.s_ssbo[2] != s[2] && d.s_ssbo[1] == s[1]);
}

fn handles(stage: i32, first: i32, n: i32, defer: i32, src: u64) -> BindHandles {
    BindHandles { stage, first, n, defer, src, h: std::array::from_fn(|i| 1000 + i as u64) }
}

#[test]
fn deferred_handles_are_read_three_ways() {
    let mem = vec![1, 2, 3, 4];
    let got = |placed: bool, holes: Vec<usize>, defer: i32, src: u64| {
        let mut f = Fake { at: 0x40, words: mem.clone(), holes, placed, ..Fake::default() };
        let mut d = state();
        run(&mut f, &mut d, op::BIND_TEX, handles(1, 0, 4, defer, src));
        d.b.tex[1][..5].to_vec()
    };
    assert_eq!(got(true, vec![0, 1, 2, 3], 1, 0x40), [1, 2, 3, 4, 0]); // placed: direct
    assert_eq!(got(false, vec![], 1, 0x40), [1, 2, 3, 4, 0]); // one read for the run
    assert_eq!(got(false, vec![2], 1, 0x40), [1, 2, 1002, 4, 0]); // word by word
    assert_eq!(got(true, vec![], 0, 0x40), [1000, 1001, 1002, 1003, 0]);
    assert_eq!(got(true, vec![], 1, 0), [1000, 1001, 1002, 1003, 0]);
}

#[test]
fn handle_binds_keep_their_limits() {
    let mut f = Fake::default();
    let mut d = state();
    for (o, first, n, ok) in [
        (op::BIND_TEX, 224, 32, true),
        (op::BIND_TEX, 225, 32, false),
        (op::BIND_TEX, -1, 1, false),
        (op::BIND_TEX, 0, 33, false),
        (op::BIND_TEX, 0, -1, false),
        (op::BIND_TEX, 256, 0, true),
        (op::BIND_SAMP, 96, 32, true),
        (op::BIND_SAMP, 97, 32, false),
        (op::BIND_SAMP, 0, -1, false),
        (op::BIND_IMG, 0, 32, true),
        (op::BIND_IMG, 1, 32, false),
        (op::BIND_IMG, -1, 1, false),
    ] {
        let s = d.s_tex[0];
        assert!(run(&mut f, &mut d, o, handles(0, first, n, 0, 0)));
        assert_eq!(d.s_tex[0] != s, ok, "op {o} first {first} n {n}");
    }
    assert_eq!((NTEX, d.b.tex[0][224], d.b.tex[0][255]), (256, 1000, 1031));
    assert_eq!((d.b.samp[0][96], d.b.samp[0][127], d.b.img[0][31]), (1000, 1031, 1031));
    for o in [op::BIND_TEX, op::BIND_SAMP, op::BIND_IMG] {
        let s = d.s_tex;
        run(&mut f, &mut d, o, handles(8, 0, 1, 0, 0));
        assert_eq!(d.s_tex, s);
    }
    // the combined bind: one handle with the pool bases
    run(&mut f, &mut d, op::BIND_TEX1, BindTex1 { stage: 1, slot: 4, h: 5 | 3 << 20, tbase: 100, sbase: 200 });
    assert_eq!(d.b.tex[1][4], 105 | 203 << 20);
}

#[test]
fn stencil_writes_the_named_value_of_the_named_faces() {
    let mut f = Fake::default();
    let mut d = state();
    let st = |face, which| Stencil { face, value_mask: 11, mask: 22, ref_: 33, which };
    run(&mut f, &mut d, op::STENCIL, st(1, 0));
    assert_eq!(d.st_vmask, [11, 0xff]);
    run(&mut f, &mut d, op::STENCIL, st(2, 1));
    assert_eq!(d.st_wmask, [0xff, 22]);
    run(&mut f, &mut d, op::STENCIL, st(3, 2));
    assert_eq!(d.st_ref, [33, 33]);
    run(&mut f, &mut d, op::STENCIL, st(1, 7));
    assert_eq!(d.st_wmask, [0xff, 22]);
}

#[test]
fn viewports_are_cut_and_swizzles_refused() {
    let mut f = Fake::default();
    let mut d = state();
    let v = |first, n| Viewports { first, n, v: std::array::from_fn(|i| [i as f32 + 1.0; 6]) };
    run(&mut f, &mut d, op::VIEWPORTS, v(14, 5));
    assert_eq!((d.vp[14], d.vp[15], d.has_vp), ([1.0; 4], [2.0; 4], 1));
    run(&mut f, &mut d, op::VIEWPORTS, v(16, 1));
    assert_eq!(d.vp[15], [2.0; 4]);
    let sw = |first, n| VpSwizzle { first, n, sw: [[7; 4]; 16] };
    run(&mut f, &mut d, op::VP_SWIZZLE, sw(15, 2));
    assert_eq!(d.vp_sw[15], [0; 4]);
    run(&mut f, &mut d, op::VP_SWIZZLE, sw(14, 2));
    assert_eq!((d.vp_sw[13], d.vp_sw[14], d.vp_sw[15]), ([0; 4], [7; 4], [7; 4]));
}

#[test]
fn push_constants_keep_to_their_block() {
    #[repr(C)]
    struct Push {
        compute: u16,
        offset: u16,
        size: u32,
        data: [u8; 8],
    }
    let mut f = Fake::default();
    let mut d = state();
    let p = |compute, offset, size| Push { compute, offset, size, data: [9; 8] };
    run(&mut f, &mut d, op::PUSH_CONST, p(0, 248, 8));
    run(&mut f, &mut d, op::PUSH_CONST, p(3, 0, 2));
    assert_eq!(d.b.push[0][248..], [9; 8]);
    assert_eq!(d.b.push[1][..3], [9, 9, 0]);
    let s = d.s_push;
    run(&mut f, &mut d, op::PUSH_CONST, p(0, 249, 8));
    run(&mut f, &mut d, op::PUSH_CONST, p(0, 8, u32::MAX - 3)); // wraps in the C's sum
    assert_eq!(d.s_push, s);
}

#[test]
fn the_plain_values_are_copied() {
    let mut f = Fake::default();
    let mut d = state();
    run(&mut f, &mut d, op::POLY_OFFSET, PolyOffset { factor: 1.0, units: 2.0, clamp: 3.0 });
    run(&mut f, &mut d, op::DEPTH_RANGE, DepthRange { n: 0.25, f: 0.75 });
    run(&mut f, &mut d, op::BLEND_COLOR, BlendColor { rgba: [1.0, 2.0, 3.0, 4.0] });
    run(&mut f, &mut d, op::ALPHA_REF, AlphaRef { ref_: 0.5 });
    run(&mut f, &mut d, op::PRIM_RESTART, PrimRestart { on: 1, index: 0xffff });
    run(&mut f, &mut d, op::RAST_DISCARD, RastDiscard { on: 1 });
    assert_eq!((d.po.factor, d.po.units, d.po.clamp), (1.0, 2.0, 3.0));
    assert_eq!((d.dr, d.blend_color, d.alpha_ref), ([0.25, 0.75], [1.0, 2.0, 3.0, 4.0], 0.5));
    assert_eq!((d.restart.on, d.restart.index, d.rast_discard), (1, 0xffff, 1));
}

#[test]
fn stamps_never_repeat() {
    let a = stamp();
    let b = stamp();
    assert!(a != 0 && b > a);
}
