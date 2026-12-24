use super::*;
use crate::gfx::draw::Draw;
use crate::gfx::shader_lib::{Bind, Entry};

const KIND_C1: u8 = 2;
const KIND_IMG: u8 = 10;

fn state() -> Box<DState> {
    // SAFETY: a state is valid as zero bytes.
    unsafe { Box::new_zeroed().assume_init() }
}

struct Sh {
    s: Box<Shader>,
    _e: Box<Entry>,
    _b: Box<[Bind]>,
}

fn shader(key: u64, binds: Vec<Bind>) -> Sh {
    let b: Box<[Bind]> = binds.into_boxed_slice();
    // SAFETY: an entry is integers only.
    let mut e: Box<Entry> = unsafe { Box::new_zeroed().assume_init() };
    e.bind_count = b.len() as u16;
    let mut s = Box::new(Shader::blank(key, std::ptr::null()));
    s.e = &*e;
    s.b = b.as_ptr();
    Sh { s, _e: e, _b: b }
}

fn bind(kind: u8, binding: u16, count: u16, flags: u8) -> Bind {
    // SAFETY: a record is integers only.
    let mut b: Bind = unsafe { std::mem::zeroed() };
    (b.kind, b.binding, b.count, b.flags, b.desc) = (kind, binding, count, flags, 3);
    b
}

fn stages(list: &mut [(usize, &mut Sh)]) -> Stages {
    let mut sh: Stages = [std::ptr::null_mut(); NSTAGE];
    for (st, s) in list {
        sh[*st] = &mut *s.s;
    }
    sh
}

fn walk(d: &mut Draw, ds: &DState, sh: &Stages) {
    // SAFETY: the shaders live, no record reads guest memory.
    unsafe { walk_with(&mut d.walk, ds, sh, |_| 0, 16, None, std::ptr::null_mut()) }
}

#[test]
fn a_walk_has_no_results_or_as_many_as_fit() {
    let mut d = Draw::boxed();
    let ds = state();
    d.walk.n = [9; NSTAGE];
    d.walk.pool = [9; NSTAGE];
    d.walk.has_rw_img = true;
    let mut none = shader(1, vec![]);
    let mut full = shader(2, vec![bind(KIND_C1, 0, 4096, 0)]);
    let sh = stages(&mut [(0, &mut none), (1, &mut full)]);
    walk(&mut d, &ds, &sh);
    assert_eq!(d.walk.n, [0, 4096, 0, 0, 0, 0, 0, 0]);
    assert_eq!(d.walk.pool, [0; NSTAGE]);
    assert!(!d.walk.has_rw_img);
    assert_eq!(d.walk.results(1).len(), 4096);
    assert_eq!(d.walk.results(1)[4095].elem, 4095);
    let mut over = shader(3, vec![bind(KIND_C1, 0, 4097, 0)]);
    walk(&mut d, &ds, &stages(&mut [(1, &mut over)]));
    assert_eq!(d.walk.n[1], -1);
    assert!(d.walk.results(1).is_empty());
    assert_ne!(d.walk.why[1][0], 0);
}

#[test]
fn a_written_image_with_an_id_is_noticed_unless_no_fragments_run() {
    let mut d = Draw::boxed();
    let mut ds = state();
    ds.b.img[1][0] = 5;
    let mut fs = shader(1, vec![bind(KIND_IMG, 0, 1, 1)]);
    let sh = stages(&mut [(1, &mut fs)]);
    walk(&mut d, &ds, &sh);
    assert_eq!((d.walk.results(1)[0].what, d.walk.results(1)[0].tid), (what::IMG, 5));
    assert!(d.walk.has_rw_img);
    ds.rast_discard = 1;
    walk(&mut d, &ds, &sh);
    assert!(!d.walk.has_rw_img);
    // only read: no
    ds.rast_discard = 0;
    let mut ro = shader(2, vec![bind(KIND_IMG, 0, 1, 0)]);
    walk(&mut d, &ds, &stages(&mut [(1, &mut ro)]));
    assert!(!d.walk.has_rw_img);
    // atomics write; another stage than the fragment's runs without rasterization
    ds.rast_discard = 1;
    ds.b.img[0][0] = 5;
    let mut at = shader(3, vec![bind(KIND_IMG, 0, 1, 2)]);
    walk(&mut d, &ds, &stages(&mut [(0, &mut at)]));
    assert!(d.walk.has_rw_img);
    // no texture
    ds.b.img[0][0] = 0;
    walk(&mut d, &ds, &stages(&mut [(0, &mut at)]));
    assert!(!d.walk.has_rw_img);
}

fn res(what: u8, desc: u8, flags: u8, binding: u16, tid: i32) -> Res {
    Res { what, desc, flags, dim: 1, binding, elem: 0, bank: 0, tid, sid: 0, addr: 0, size: 0 }
}

fn set(d: &mut Draw, st: usize, r: &[Res]) {
    d.walk.n[st] = r.len() as i32;
    d.walk.r[st][..r.len()].copy_from_slice(r);
}

#[test]
fn colours_written_by_image_stores() {
    let mut d = Draw::boxed();
    let mut ds = state();
    let mut a = shader(1, vec![]);
    let sh = stages(&mut [(1, &mut a)]);
    set(&mut d, 1, &[res(what::IMG, 3, 1, 0, 7), res(what::IMG, 3, 0, 1, 8), res(what::TEX, 1, 1, 2, 8), res(what::IMG, 3, 2, 3, 9), res(what::IMG, 3, 1, 4, 10)]);
    let im = |id: i32| if id == 10 { std::ptr::null_mut() } else { id as usize as *mut Img };
    let mut catt = [std::ptr::null_mut(); 8];
    catt[0] = 9usize as *mut Img;
    catt[1] = 8usize as *mut Img;
    catt[2] = 7usize as *mut Img;
    catt[3] = 7usize as *mut Img;
    assert_eq!(img_alias_colors(&d.walk, &sh, &ds, &catt, 8, im), 0b1101);
    assert_eq!(img_alias_colors(&d.walk, &sh, &ds, &catt, 3, im), 0b101);
    assert_eq!(img_alias_colors(&d.walk, &sh, &ds, &catt, 0, im), 0);
    ds.rast_discard = 1;
    assert_eq!(img_alias_colors(&d.walk, &sh, &ds, &catt, 8, im), 0);
}

#[test]
fn what_writes_memory() {
    let mut d = Draw::boxed();
    let mut ds = state();
    let mut v = shader(1, vec![]);
    let mut f = shader(2, vec![]);
    let mut g = shader(3, vec![]);
    let sh = stages(&mut [(0, &mut v), (1, &mut f)]);
    let writes = |d: &Draw, sh: &Stages, ds: &DState| {
        // SAFETY: the shaders live.
        unsafe { draw_writes(&d.walk, sh, ds) }
    };
    set(&mut d, 0, &[res(what::TEX, 1, 0, 0, 1)]);
    set(&mut d, 1, &[res(what::BUF, 7, 0, 0, 0)]);
    assert!(!writes(&d, &sh, &ds));
    for r in [res(what::BUF, 7, 1, 0, 0), res(what::IMG, 3, 2, 0, 0), res(what::GMEM_LOG, 7, 0, 0, 0)] {
        set(&mut d, 1, &[r]);
        assert!(writes(&d, &sh, &ds));
        ds.rast_discard = 1;
        assert!(!writes(&d, &sh, &ds));
        ds.rast_discard = 0;
    }
    d.walk.n[1] = -1;
    assert!(writes(&d, &sh, &ds));
    d.walk.n[1] = 0;
    assert!(!writes(&d, &sh, &ds));
    g.s.gs_fx = 1;
    assert!(writes(&d, &stages(&mut [(2, &mut g)]), &ds));
    g.s.gs_fx = 0;
    d.walk.n[2] = 0;
    assert!(!writes(&d, &stages(&mut [(2, &mut g)]), &ds));
}

#[test]
fn rasterized_colours_of_the_fragment_shader() {
    let mut ds = state();
    ds.chmask.mask = 0x0f0f;
    let mut f = shader(1, vec![]);
    f._e.fout_mask = 0b0111;
    f.s.fcomp = [15, 15, 0, 0, 0, 0, 0, 0];
    let sh = stages(&mut [(1, &mut f)]);
    // SAFETY: the shader lives.
    unsafe {
        assert_eq!(rast_colors(&sh, &ds), 0b0001);
        ds.chmask.mask = 0xffff;
        assert_eq!(rast_colors(&sh, &ds), 0b0011);
        ds.rast_discard = 1;
        assert_eq!(rast_colors(&sh, &ds), 0);
        assert_eq!(rast_colors(&stages(&mut []), &ds), 0);
    }
}

struct Fake {
    classes: Vec<(i32, i32)>,
    refuse: u64,
    keys: Vec<(u64, u64)>,
}

impl Masks for Fake {
    fn range(&mut self, s: *mut Shader) -> i32 {
        // SAFETY: a shader of the test.
        unsafe { (*s).key as i32 }
    }
    fn class(&mut self, tid: i32) -> i32 {
        self.classes.iter().find(|c| c.0 == tid).map_or(0, |c| c.1)
    }
    fn module(&mut self, s: *mut Shader, k: &TexKey) -> bool {
        assert_eq!((k.variant, k.vin_u, k.vin_s, k.fout_u, k.fout_s), (0, 0, 0, 0, 0));
        self.keys.push((k.tex_u, k.tex_s));
        // SAFETY: a shader of the test.
        unsafe { (*s).key != self.refuse }
    }
}

#[test]
fn integer_views_retype_the_bindings_of_a_stage() {
    let mut d = Draw::boxed();
    // the shader's key is its module range
    let mut a = shader(0, vec![]);
    let mut b = shader(1, vec![]);
    let mut c = shader(2, vec![]);
    let mut cs = shader(3, vec![]);
    let mut t = shader(5, vec![]);
    let sh = stages(&mut [(0, &mut a), (1, &mut b), (4, &mut c), (5, &mut cs), (6, &mut t)]);
    let elem = |mut r: Res, e: u16| {
        r.elem = e;
        r
    };
    let dim = |mut r: Res, v: u8| {
        r.dim = v;
        r
    };
    set(&mut d, 0, &[
        res(what::TEX, 1, 0, 0, 1),   // uint
        res(what::IMG, 3, 0, 1, 2),   // sint
        res(what::TBUF, 4, 0, 2, 1),  // uint
        res(what::TEX, 1, 0, 3, 3),   // float
        res(what::TEX, 2, 0, 4, 1),   // uint and ...
        res(what::TEX, 2, 0, 4, 2),   // ... sint: mixed
        res(what::TEX, 2, 0, 5, 1),   // uint and ...
        res(what::TEX, 2, 0, 5, 3),   // ... float: mixed
        elem(res(what::TEX, 1, 0, 6, 1), 1), // an array
        dim(res(what::TEX, 1, 0, 7, 1), 1 | 64), // declared integer already
        res(what::TEX, 0, 0, 8, 1),   // a sampler
        res(what::TEX, 1, 0, 9, 0),   // no texture
        res(what::BUF, 1, 0, 10, 1),
        res(what::TEX, 1, 0, 64, 1),  // another range
    ]);
    // the second stage's range is bindings 64 to 127
    set(&mut d, 1, &[res(what::TEX, 5, 0, 127, 2), res(what::TEX, 1, 0, 63, 2)]);
    set(&mut d, 4, &[res(what::TEX, 1, 0, 128, 1)]);
    set(&mut d, 5, &[res(what::TEX, 1, 0, 192, 1)]);
    set(&mut d, 6, &[res(what::TEX, 1, 0, 320, 1)]);
    let (mut tu, mut ts) = ([0; 5], [0; 5]);
    let mut f = Fake { classes: vec![(1, 1), (2, 2)], refuse: 2, keys: Vec::new() };
    tex_masks(&mut d.walk, &sh, &mut tu, &mut ts, &mut f);
    assert_eq!(f.keys, [(0b101, 0b10), (0, 1 << 63), (1, 0)]);
    assert_eq!(tu, [0b101, 0, 0, 0, 0]);
    assert_eq!(ts, [0b10, 1 << 63, 0, 0, 0]);
    let dims: Vec<u8> = d.walk.results(0).iter().map(|r| r.dim).collect();
    assert_eq!(dims, [1 | 128, 1 | 64, 1 | 128, 1, 1, 1, 1, 1, 1, 1 | 64, 1, 1, 1, 1]);
    assert_eq!(d.walk.results(1)[0].dim, 1 | 64);
    assert_eq!(d.walk.results(1)[1].dim, 1);
    assert_eq!(d.walk.results(4)[0].dim, 1);
    assert_eq!(d.walk.results(6)[0].dim, 1);
}

#[test]
fn a_pass_asks_the_draw() {
    let mut d = Draw::boxed();
    let ds = state();
    let sh = stages(&mut []);
    d.walk.has_rw_img = true;
    let mut l = PassLater { walk: &d.walk, sh: &sh, d: &ds, dy: &mut d.bound.dy, img: |_| std::ptr::null_mut() };
    assert!(l.has_rw_img());
    assert_eq!(l.rast_colors(), 0);
    assert_eq!(l.img_alias_colors(&[std::ptr::null_mut(); 8], 8), 0);
    l.fbl_pass_begin();
    l.ds_forget();
}
