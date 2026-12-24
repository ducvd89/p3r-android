use super::*;

const BASE: u64 = 0x4000;

struct Fake {
    mem: Vec<u8>,
    block: Vec<u8>,
    gw_ok: bool,
    read_ok: bool,
    scratch_ok: bool,
    reads: Vec<(u64, usize)>,
    lines: Vec<String>,
}

fn put(b: &mut [u8], at: usize, v: &[f32]) {
    for (i, x) in v.iter().enumerate() {
        b[at + 4 * i..at + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
}

fn get(b: &[u8], at: usize) -> [f32; 4] {
    std::array::from_fn(|i| f32::from_le_bytes(b[at + 4 * i..at + 4 * i + 4].try_into().unwrap()))
}

/// A view uniform buffer of a `w` x `h` view in a buffer of the same size, its rectangle at `x`, 0.
fn buffer(x: f32, w: f32, h: f32) -> Vec<u8> {
    let mut b = vec![7u8; 0x900];
    put(&mut b, 0x810, &[x, 0.0, 0.0, 0.0]);
    put(&mut b, 0x820, &[w, h, 1.0 / w, 1.0 / h]);
    put(&mut b, 0x840, &[w, h, 1.0 / w, 1.0 / h]);
    b
}

fn fake(mem: Vec<u8>) -> Fake {
    Fake { mem, block: vec![0; 0x900], gw_ok: false, read_ok: true, scratch_ok: true, reads: Vec::new(), lines: Vec::new() }
}

impl Api for Fake {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> bool {
        self.reads.push((addr, out.len()));
        let at = (addr - BASE) as usize;
        out.copy_from_slice(&self.mem[at..at + out.len()]);
        self.read_ok
    }
    fn gw_read(&mut self, _addr: u64, out: &mut [u8]) -> bool {
        if self.gw_ok {
            out.copy_from_slice(&self.mem[..out.len()]);
        }
        self.gw_ok
    }
    fn view_scratch(&mut self, n: u64) -> Option<Span> {
        assert!(n as usize <= self.block.len());
        self.scratch_ok.then(|| Span { buf: crate::gfx::vk::VkBuffer(9), ptr: self.block.as_mut_ptr(), off: 0x100 })
    }
    fn log(&mut self, line: &str) {
        self.lines.push(line.into());
    }
}

fn state(w: f32, h: f32) -> Box<DState> {
    // SAFETY: a state is valid as zero bytes.
    let mut d: Box<DState> = unsafe { Box::new_zeroed().assume_init() };
    d.has_vp = 1;
    d.vp[0] = [0.0, 0.0, w, -h];
    d
}

const KEY: u64 = 0x33ee_9bcf_486c_6486;

fn run(f: &mut Fake, d: &DState, key: u64, range: u64, said: &mut u32) -> VkDescriptorBufferInfo {
    let mut bi = VkDescriptorBufferInfo { buffer: crate::gfx::vk::VkBuffer(1), offset: 2, range };
    fix(f, said, d, key, BASE, &mut bi);
    bi
}

#[test]
fn a_larger_viewport_gets_a_copy_with_its_sizes() {
    let mut f = fake(buffer(0.0, 1288.0, 724.0));
    let mut said = 0;
    let bi = run(&mut f, &state(1920.0, 1080.0), KEY, 0x880, &mut said);
    assert_eq!((bi.buffer.0, bi.offset, bi.range), (9, 0x100, 0x880));
    assert_eq!(f.reads[0], (BASE + 0x810, 80));
    // the CPU's bytes of the whole range, the pending writes not being readable
    assert_eq!(f.reads[1], (BASE, 0x880));
    let want = [1920.0, 1080.0, 1.0 / 1920.0, 1.0 / 1080.0];
    assert_eq!(get(&f.block, 0x820), want);
    assert_eq!(get(&f.block, 0x840), want);
    assert_eq!(get(&f.block, 0x850), [0.5 / 1920.0, 0.5 / 1080.0, 1919.5 / 1920.0, 1079.5 / 1080.0]);
    assert_eq!(f.block[0x80f], 7);
    assert_eq!(f.block[0x830], 7);
    assert_eq!(f.block[0x860], 7);
    assert_eq!(f.lines, ["Unreal view sizes for a post-upsampling material: pixel shader 33ee9bcf486c6486, view 1288x724 buffer 1288x724 -> 1920x1080 (DM_VK_UE_VIEW_FIX)"]);
    for _ in 0..6 {
        run(&mut f, &state(1920.0, 1080.0), KEY, 0x880, &mut said);
    }
    assert_eq!(f.lines.len(), 4);
}

#[test]
fn left_alone() {
    let mut said = 0;
    let same = |f: &mut Fake, d: &DState, key, range, said: &mut u32| {
        let bi = run(f, d, key, range, said);
        assert_eq!((bi.buffer.0, bi.offset, bi.range), (1, 2, range));
    };
    let good = || fake(buffer(0.0, 1288.0, 724.0));
    let big = state(1920.0, 1080.0);
    // the view's own size, within half a pixel
    same(&mut good(), &state(1288.0, 724.0), KEY, 0x880, &mut said);
    same(&mut good(), &state(1288.4, 724.4), KEY, 0x880, &mut said);
    // a rectangle that does not start at 0
    same(&mut fake(buffer(8.0, 1288.0, 724.0)), &big, KEY, 0x880, &mut said);
    // a size that is none
    for bad in [(0x820, [0.5, 724.0, 2.0, 1.0 / 724.0]), (0x840, [1288.0, 724.0, 1.0, 1.0 / 724.0]), (0x820, [16384.0, 724.0, 1.0 / 16384.0, 1.0 / 724.0])] {
        let mut b = buffer(0.0, 1288.0, 724.0);
        put(&mut b, bad.0, &bad.1);
        same(&mut fake(b), &big, KEY, 0x880, &mut said);
    }
    // another shader, a short buffer, no viewport
    let mut f = good();
    same(&mut f, &big, KEY ^ 1, 0x880, &mut said);
    same(&mut f, &big, KEY, 0x85f, &mut said);
    let mut d = state(1920.0, 1080.0);
    d.has_vp = 0;
    same(&mut f, &d, KEY, 0x880, &mut said);
    assert!(f.reads.is_empty());
    // no scratch; the buffer cannot be read
    let mut f = good();
    f.scratch_ok = false;
    same(&mut f, &big, KEY, 0x880, &mut said);
    let mut f = good();
    f.read_ok = false;
    same(&mut f, &big, KEY, 0x880, &mut said);
    assert_eq!(said, 0);
}

#[test]
fn one_side_larger_is_enough_and_the_pending_writes_come_first() {
    let mut f = fake(buffer(0.0, 1288.0, 724.0));
    f.gw_ok = true;
    let bi = run(&mut f, &state(1288.0, 725.0), KEY, 0x860, &mut 0);
    assert_eq!(bi.buffer.0, 9);
    assert_eq!(f.reads.len(), 1);
    assert_eq!(get(&f.block, 0x820)[1], 725.0);
}
