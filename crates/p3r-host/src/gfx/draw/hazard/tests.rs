use super::*;
use crate::gfx::draw::push::kit::*;
use crate::gfx::draw::Draw;

const UBO: VkDescriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
const SBO: VkDescriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
const CIS: VkDescriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
/// Where the one queued update of 16 bytes lies.
const AT: u64 = 0x1000_0000;

#[derive(Default)]
struct Fake {
    known: bool,
    run: u64,
    asked: Vec<(u64, u64)>,
    runs: Vec<(u64, u64)>,
}

impl Addr for Fake {
    fn sb_range(&mut self) -> u64 {
        1 << 20
    }
    fn ub_range(&mut self) -> u64 {
        1000
    }
    fn gw_known(&mut self, addr: u64, n: u64) -> bool {
        self.asked.push((addr, n));
        self.known
    }
    fn addr_run(&mut self, addr: u64, n: u64) -> u64 {
        self.runs.push((addr, n));
        if n == u64::MAX { self.run } else { n }
    }
}

fn queue() -> Box<Draw> {
    let mut d = Draw::boxed();
    struct Host;
    impl crate::gfx::draw::ubdefer::Api for Host {
        fn barrier(&mut self, _: VkCommandBuffer, _: u32, _: u32, _: u32, _: u32) {}
        fn scratch(&mut self, _: u64, _: u64) -> Option<crate::gfx::shader::types::Span> {
            None
        }
        fn addr_run(&mut self, _: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize) {
            (n, VkBuffer(1), 0)
        }
        fn copy(&mut self, _: VkCommandBuffer, _: VkBuffer, _: VkBuffer, _: VkBufferCopy) {}
        fn gw_update(&mut self, _: u64, _: &[u8]) {}
        fn unplaced_update(&mut self, _: u64) {}
    }
    assert!(d.ub.defer(&mut Host, VkCommandBuffer(7), AT, &[1; 16]));
    d
}

fn hz(d: &Draw, st: &DState, sh: &[*mut Shader; NSTAGE], f: &mut Fake, args: Args, mdi_n: u32) -> bool {
    ub_hazard(f, &d.ub.q, st, &d.walk, sh, args, mdi_n, 32)
}

fn state() -> Box<DState> {
    // SAFETY: the state is plain data, valid as zero bytes.
    unsafe { Box::new(std::mem::zeroed()) }
}

fn buf(desc: VkDescriptorType, addr: u64, size: u64) -> crate::gfx::bind::Res {
    let mut r = res(what::BUF, desc, 0);
    (r.addr, r.size) = (addr, size);
    r
}

#[test]
fn each_reason_alone() {
    let (mut d, st, sh) = (queue(), state(), stages(&[0, 1]));
    let f = &mut Fake::default();
    assert!(!hz(&d, &st, &sh, f, Args::None, 0));
    walked(&mut d.walk, 0, &[buf(SBO, AT - 0x1000, 16), buf(UBO, AT + 16, 16)]);
    assert!(!hz(&d, &st, &sh, f, Args::None, 0));
    // a failed walk
    d.walk.n[0] = -1;
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    // raw global memory
    walked(&mut d.walk, 0, &[res(what::GMEM_MAP, SBO, 0)]);
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    // a storage buffer of size 0 is the whole range
    walked(&mut d.walk, 0, &[buf(SBO, AT - 0x1000, 0)]);
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    walked(&mut d.walk, 0, &[buf(SBO, AT, 1)]);
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    assert!(f.asked.is_empty());
    // a uniform buffer: only when the GPU's writes do not leave it known; size 0 and past the range are
    // the range here
    walked(&mut d.walk, 0, &[buf(UBO, AT - 999, 0)]);
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    walked(&mut d.walk, 0, &[buf(UBO, AT - 1000, 0)]);
    assert!(!hz(&d, &st, &sh, f, Args::None, 0));
    walked(&mut d.walk, 0, &[buf(UBO, AT - 999, 5000)]);
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    f.known = true;
    assert!(!hz(&d, &st, &sh, f, Args::None, 0));
    assert_eq!(f.asked, [(AT - 999, 1000), (AT - 999, 1000), (AT - 999, 1000)]);
    // the fragment stage with discard is left out
    d.walk.n[0] = 0;
    walked(&mut d.walk, 1, &[res(what::GMEM_MAP, SBO, 0)]);
    let mut off = state();
    assert!(hz(&d, &off, &sh, f, Args::None, 0));
    off.rast_discard = 1;
    assert!(!hz(&d, &off, &sh, f, Args::None, 0));
}

#[test]
fn the_draw_s_own_buffers() {
    let (d, mut st, sh) = (queue(), state(), stages(&[]));
    let f = &mut Fake::default();
    st.vbuf[15].addr = AT - 8;
    st.vbuf[15].size = 8;
    assert!(!hz(&d, &st, &sh, f, Args::None, 0));
    st.vbuf[15].size = 9;
    assert!(hz(&d, &st, &sh, f, Args::None, 0));
    st.vbuf[15].size = 0;
    // 3 indices of 2 bytes end at the update; 4 reach it; 4-byte indices too
    let mut di = rec::DrawIdx { itype: 1, count: 3, ibuf: AT - 6, ..Default::default() };
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    di.count = 4;
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    di.itype = 0;
    di.count = 6;
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    di.itype = 2;
    di.count = 2;
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    assert!(f.runs.is_empty());
    // indirect: the run of the buffer
    di.ind = 0x10;
    f.run = 6;
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    f.run = 7;
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    // no run: as far as the queued update
    f.run = 0;
    f.runs.clear();
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    assert_eq!(f.runs, [(AT - 6, u64::MAX), (AT - 6, 22)]);
    di.ibuf = AT + 16;
    f.runs.clear();
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    assert_eq!(f.runs, [(AT + 16, u64::MAX)]);
    di.ibuf = AT - (100 << 20);
    f.runs.clear();
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    assert_eq!(f.runs[1].1, 64 << 20);
}

#[test]
fn the_indirect_record_and_count() {
    let (d, st, sh) = (queue(), state(), stages(&[]));
    let f = &mut Fake::default();
    let mut dw = rec::Draw { ind: AT - 16, ..Default::default() };
    assert!(!hz(&d, &st, &sh, f, Args::Arrays(&dw), 0));
    dw.ind = AT - 15;
    assert!(hz(&d, &st, &sh, f, Args::Arrays(&dw), 0));
    let mut di = rec::DrawIdx { ind: AT - 20, ..Default::default() };
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    di.ind = AT - 19;
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 0));
    // two records 32 apart: 48 bytes of arrays, 52 of indexed
    dw.ind = AT - 48;
    assert!(!hz(&d, &st, &sh, f, Args::Arrays(&dw), 2));
    dw.ind = AT - 47;
    assert!(hz(&d, &st, &sh, f, Args::Arrays(&dw), 2));
    di.ind = AT - 52;
    assert!(!hz(&d, &st, &sh, f, Args::Indexed(&di), 2));
    di.ind = AT - 51;
    assert!(hz(&d, &st, &sh, f, Args::Indexed(&di), 2));
    // the count's 4 bytes, only for a multi-draw
    dw.ind = 0;
    dw.mdi_cnt = AT - 3;
    assert!(!hz(&d, &st, &sh, f, Args::Arrays(&dw), 0));
    assert!(hz(&d, &st, &sh, f, Args::Arrays(&dw), 1));
    dw.mdi_cnt = AT - 4;
    assert!(!hz(&d, &st, &sh, f, Args::Arrays(&dw), 1));
}

#[test]
fn hazards_after_a_game_barrier() {
    let mut d = Draw::boxed();
    let sh = stages(&[0, 1]);
    let pass = |t: i32, _: u8| t - 1; // ID 1: not in the pass, 2: colour, 3: depth
    let bar = |d: &Draw, discard| bar_hazard(&d.walk, &sh, discard, || false, pass);
    assert!(!bar(&d, false));
    assert!(bar_hazard(&d.walk, &sh, false, || true, pass));
    walked(&mut d.walk, 1, &[res(what::TEX, CIS, 1), res(what::IMG, CIS, 2), res(what::TEX, CIS, 0)]);
    assert!(!bar(&d, false));
    assert!(!depth_sampled(&d.walk, &sh, false, pass));
    walked(&mut d.walk, 1, &[res(what::TBUF, CIS, 2)]);
    assert!(bar(&d, false) && !bar(&d, true));
    assert!(!depth_sampled(&d.walk, &sh, false, pass));
    walked(&mut d.walk, 1, &[res(what::TEX, CIS, 3)]);
    assert!(depth_sampled(&d.walk, &sh, false, pass));
    assert!(!depth_sampled(&d.walk, &sh, true, pass));
    d.walk.n[1] = 0;
    d.walk.pool[1] = 2;
    assert!(!bar(&d, false));
    d.walk.pool[1] = 1;
    assert!(bar(&d, false) && !bar(&d, true));
    d.walk.pool[1] = 0;
    d.walk.n[1] = -1;
    assert!(bar(&d, false) && !bar(&d, true));
}

#[test]
fn depth_writes_of_a_draw() {
    let mut st = state();
    st.ds.set_dt(1);
    st.ds.set_dw(1);
    assert!(depth_writes_d(&st, 1) && !depth_writes_d(&st, 0));
    st.rast_discard = 1;
    assert!(!depth_writes_d(&st, 1));
    st.rast_discard = 0;
    st.ds.set_dw(0);
    assert!(!depth_writes_d(&st, 1) && !depth_writes(&st, 1, 1));
    st.ds.set_st(1);
    assert!(!depth_writes(&st, 1, 1));
    st.st_wmask[1] = 1;
    assert!(depth_writes(&st, 1, 1) && !depth_writes(&st, 1, 0));
    st.rast_discard = 1;
    assert!(!depth_writes(&st, 1, 1));
}

#[test]
fn the_depth_loop_is_said_once_a_shader_and_for_16() {
    let mut seen = DloopSeen::default();
    assert_eq!(
        dloop_line(&mut seen, 0xab, 1280, 720, true).unwrap(),
        "depth feedback loop keep-pass: fragment 00000000000000ab samples and writes depth (1280 x 720): pass kept open without R.dread (1 shaders so far)"
    );
    assert!(dloop_line(&mut seen, 0xab, 1, 1, true).is_none());
    assert!(dloop_line(&mut seen, 0, 1, 2, false).unwrap().ends_with("(1 x 2): pass kept open without R.dread (DM_VK_DLOOP_KEEP=1, no fb_loop ext) (2 shaders so far)"));
    for k in 1..15 {
        assert!(dloop_line(&mut seen, k, 1, 1, true).is_some());
    }
    assert!(dloop_line(&mut seen, 100, 1, 1, true).is_none());
}
