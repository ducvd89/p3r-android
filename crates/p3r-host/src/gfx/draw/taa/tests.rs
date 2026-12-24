use super::*;

const TABLE_AT: u64 = 0x1000;
const C4_AT: u64 = 0x2000;

fn state() -> Box<State> {
    // SAFETY: integers, valid as zero bytes.
    Box::new(unsafe { std::mem::zeroed() })
}

fn put(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

struct Fake {
    up: Option<Upscaler>,
    table: Vec<u8>,
    c4: Vec<u8>,
    images: [Option<Image>; 3],
    fail: bool,
    ran: Vec<(Upscaler, [f32; 2], u32, u32)>,
    log: Vec<&'static str>,
}

fn image(w: u32, h: u32, aspect: u32) -> Option<Image> {
    Some(Image { img: 1, w, h, aspect, bw: 1, samples: 1, lv: Some(0) })
}

impl Fake {
    fn new(up: Upscaler) -> Fake {
        let mut table = vec![0; TABLE];
        put(&mut table, 0x20, 0x100);
        put(&mut table, 0x40, 0x101);
        put(&mut table, 0x50, 0x102);
        let mut c4 = vec![0; C4];
        put(&mut c4, 30 * 16, 0.25f32.to_bits());
        put(&mut c4, 30 * 16 + 4, 0.5f32.to_bits());
        for i in 0..16 {
            put(&mut c4, 122 * 16 + 4 * i, (i as f32).to_bits());
        }
        let images = [image(20, 10, 1), image(8, 4, 1), image(8, 4, 2)];
        Fake { up: Some(up), table, c4, images, fail: false, ran: vec![], log: vec![] }
    }
}

impl Api for Fake {
    fn upscaler(&mut self) -> Option<Upscaler> {
        self.up
    }
    fn fsr3_sign(&mut self) -> f32 {
        -1.0
    }
    fn rd(&mut self, _q: &Ubq, addr: u64, out: &mut [u8]) -> bool {
        let src = if addr == TABLE_AT { &self.table } else { &self.c4 };
        out.copy_from_slice(&src[..out.len()]);
        true
    }
    fn image(&mut self, tid: i32, _cb: VkCommandBuffer) -> Option<Image> {
        self.images[tid as usize - 0x110]
    }
    fn own(&mut self, _o: &Image, _cb: VkCommandBuffer) {
        self.log.push("own");
    }
    fn fsr3(&mut self, r: &Run, j: [f32; 2]) -> bool {
        self.ran.push((Upscaler::Fsr3, j, r.iw as u32, r.ih as u32));
        !self.fail
    }
    fn gsr2(&mut self, r: &Run, cl: u32, dl: u32) -> bool {
        assert_eq!((cl, dl, r.jc, r.m[5]), (0, 0, [0.25, 0.5], 5.0));
        self.ran.push((Upscaler::Gsr2, r.jitter, r.iw as u32, r.ih as u32));
        !self.fail
    }
    fn written(&mut self, _o: &Image) {
        self.log.push("written");
    }
}

fn buf(desc: i32, binding: u16, addr: u64, size: u64) -> Res {
    Res { what: what::BUF, desc: desc as u8, flags: 0, dim: 0, binding, elem: 0, bank: 0, tid: 0, sid: 0, addr, size }
}

fn results() -> Vec<Res> {
    vec![buf(VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2, TABLE_AT, 192), buf(VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 5, C4_AT, 0x1690)]
}

fn go(f: &mut Fake, r: &[Res]) -> bool {
    // first 0x100 in the pool, base 0x10: handles 0x100.. are IDs 0x110..
    let q = Ubq::new();
    run(f, &mut state(), &q, r, VkCommandBuffer(1), 0x100, 0x10)
}

#[test]
fn pick_takes_handles_jitter_and_matrix() {
    let f = Fake::new(Upscaler::Gsr2);
    let p = pick(&f.table, &f.c4, 0x100, 0x10);
    assert_eq!(p.handles, [0x110, 0x111, 0x112]);
    assert_eq!(p.jc, [0.25, 0.5]);
    assert_eq!(p.m[0..4], [0.0, 1.0, 2.0, 3.0]);
    assert_eq!(p.m[15], 15.0);
    // the low 20 bits only, a handle before the pool's first is none, 0 is none
    let mut t = f.table.clone();
    put(&mut t, 0x20, 0xabc0_0101);
    put(&mut t, 0x40, 0xff);
    put(&mut t, 0x50, 0xfff0_0000);
    assert_eq!(pick(&t, &f.c4, 0x100, 0x10).handles, [0x111, 0, 0]);
    // x positive, y negative, half the size
    assert_eq!(jitter_px([0.25, 0.5], 8, 4), [1.0, -1.0]);
}

#[test]
fn the_switches_off_mean_the_game_s_taa() {
    let mut f = Fake::new(Upscaler::Gsr2);
    f.up = None;
    assert!(!go(&mut f, &results()));
    assert!(f.ran.is_empty());
}

#[test]
fn gsr2_and_fsr3_run() {
    let mut f = Fake::new(Upscaler::Gsr2);
    assert!(go(&mut f, &results()));
    assert_eq!(f.ran, [(Upscaler::Gsr2, [1.0, -1.0], 8, 4)]);
    assert_eq!(f.log, ["own", "written"]);
    let mut f = Fake::new(Upscaler::Fsr3);
    assert!(go(&mut f, &results()));
    assert_eq!(f.ran, [(Upscaler::Fsr3, [-1.0, 1.0], 8, 4)]);
    // a failed run leaves the output as it was
    let mut f = Fake::new(Upscaler::Gsr2);
    f.fail = true;
    assert!(!go(&mut f, &results()));
    assert_eq!(f.log, ["own"]);
}

#[test]
fn fsr3_takes_level_0_only() {
    let mut f = Fake::new(Upscaler::Fsr3);
    f.images[0].as_mut().unwrap().lv = Some(1);
    assert!(!go(&mut f, &results()));
    assert!(f.ran.is_empty());
}

#[test]
fn the_last_buffer_of_each_binding_counts_and_small_or_other_ones_do_not() {
    let mut r = results();
    r.insert(0, buf(VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2, 0x9000, 192));
    r.push(buf(VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 2, 0x9000, 192));
    r.push(buf(VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2, 0x9000, 0xbf));
    r.push(buf(VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 5, 0x9000, 0x168f));
    r.push(buf(VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 5, 0, 0x1690));
    assert_eq!(buffers(&r), (Some(TABLE_AT), Some(C4_AT)));
    assert!(!go(&mut Fake::new(Upscaler::Gsr2), &results()[..1]));
    assert!(!go(&mut Fake::new(Upscaler::Gsr2), &results()[1..]));
}

#[test]
fn images_that_do_not_fit_leave_the_game_s_taa() {
    let bad: [fn(&mut Fake); 9] = [
        |f| f.images[0] = None,
        |f| f.images[2].as_mut().unwrap().w = 9,
        |f| f.images[2].as_mut().unwrap().h = 5,
        |f| f.images[2].as_mut().unwrap().aspect = 1,
        |f| f.images[1].as_mut().unwrap().aspect = 2,
        |f| f.images[0].as_mut().unwrap().aspect = 2,
        |f| f.images[0].as_mut().unwrap().bw = 4,
        |f| f.images[0].as_mut().unwrap().samples = 4,
        |f| f.images[1].as_mut().unwrap().lv = None,
    ];
    for (i, b) in bad.iter().enumerate() {
        let mut f = Fake::new(Upscaler::Gsr2);
        b(&mut f);
        assert!(!go(&mut f, &results()), "{i}");
        assert!(f.ran.is_empty() && f.log.is_empty(), "{i}");
    }
    // no depth handle
    let mut f = Fake::new(Upscaler::Gsr2);
    put(&mut f.table, 0x50, 0);
    assert!(!go(&mut f, &results()));
}
