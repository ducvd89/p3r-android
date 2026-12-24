//! Expected values come from `vin_build`, `vb_set`, `vin_bind` and `read_indices` of the C.

use super::*;
use crate::gfx::draw::state::stamp;
use crate::gfx::shader_lib::Entry;

const CAPS: Caps = Caps { max_bindings: 32, divisor: true, scaled_cvt: false, dynamic: true };
// NVN formats
const RGBA32F: u32 = 0x2E;
const RGBA8UI: u32 = 0x27;
const UNMAPPED: u32 = 0x40;

struct Vs {
    e: Box<Entry>,
    s: Box<Shader>,
}

fn vs(mask: u32, types: u64) -> Vs {
    // SAFETY: the entry is integers and arrays of integers.
    let mut e: Box<Entry> = unsafe { Box::new(std::mem::zeroed()) };
    e.vin_mask = mask;
    e.vin_types = types;
    let mut s = Box::new(Shader::blank(0x77, std::ptr::null()));
    s.e = &*e;
    Vs { e, s }
}

fn state() -> Box<DState> {
    // SAFETY: every field is valid as zero bytes.
    let mut d: Box<DState> = unsafe { Box::new(std::mem::zeroed()) };
    d.reset(stamp);
    d
}

fn attr(d: &mut DState, loc: usize, fmt: u32, offset: u32, stream: u32) {
    d.attr[loc].set_fmt(fmt);
    d.attr[loc].set_offset(offset);
    d.attr[loc].set_stream(stream);
    d.nattr = d.nattr.max(loc as i32 + 1);
}

fn stream(d: &mut DState, st: usize, stride: u32, divisor: u32) {
    d.stream[st].stride = stride;
    d.stream[st].divisor = divisor;
}

fn vin() -> Box<Vin> {
    // SAFETY: the state is valid as zero bytes.
    unsafe { Box::new(std::mem::zeroed()) }
}

fn build(v: &mut Vin, caps: Caps, d: &DState, s: &Vs) -> Box<GKey> {
    let mut k = Box::new(GKey::ZERO);
    assert!(std::ptr::eq(s.s.e, &*s.e));
    // SAFETY: the shader's entry lives in `s`.
    unsafe { v.vi.build(caps, d, &s.s, &mut k) };
    k
}

fn attrs(v: &Vin) -> Vec<(u32, u32, VkFormat, u32)> {
    v.vi.a[..v.vi.na as usize].iter().map(|a| (a.location, a.binding, a.format, a.offset)).collect()
}

fn binds(v: &Vin) -> Vec<(u32, u32, i32, u32)> {
    v.vi.b[..v.vi.nb as usize].iter().map(|b| (b.binding, b.stride, b.inputRate, b.divisor)).collect()
}

#[test]
fn no_input_and_an_input_no_attribute_feeds() {
    let mut v = vin();
    let d = state();
    build(&mut v, CAPS, &d, &vs(0, 0));
    assert_eq!((v.vi.na, v.vi.nb, v.vi.zero, v.vi.ser), (0, 0, false, 1));
    // locations 0 (float), 1 (sint), 2 (uint): all read the default, one binding for them
    let k = build(&mut v, CAPS, &d, &vs(0b111, 0b10_01_00));
    assert_eq!(
        attrs(&v),
        [(0, 31, VK_FORMAT_R32G32B32A32_SFLOAT, 0), (1, 31, VK_FORMAT_R32G32B32A32_SINT, 0), (2, 31, VK_FORMAT_R32G32B32A32_UINT, 0)]
    );
    assert_eq!(binds(&v), [(31, 0, VK_VERTEX_INPUT_RATE_VERTEX, 1)]);
    assert!(v.vi.zero && v.vi.used == 0 && v.vi.ser == 2);
    assert_eq!((k.vin_static, k.vin_u, k.vin_s), (0, 0, 0));
    assert_eq!(v.vi.a[0].sType, VK_STRUCTURE_TYPE_VERTEX_INPUT_ATTRIBUTE_DESCRIPTION_2_EXT);
    assert_eq!(v.vi.b[0].sType, VK_STRUCTURE_TYPE_VERTEX_INPUT_BINDING_DESCRIPTION_2_EXT);
}

#[test]
fn the_default_attribute_s_binding_follows_the_device() {
    let mut v = vin();
    let d = state();
    for (max, zb) in [(64, 31), (33, 31), (32, 31), (20, 19), (17, 16), (16, 15), (4, 15)] {
        build(&mut v, Caps { max_bindings: max, ..CAPS }, &d, &vs(1, 0));
        assert_eq!(v.vi.zb, zb, "max {max}");
    }
}

#[test]
fn an_unmapped_format_reads_the_default_and_is_said_four_times() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, UNMAPPED, 12, 3);
    for _ in 0..6 {
        build(&mut v, CAPS, &d, &vs(1, 0));
    }
    assert_eq!(attrs(&v), [(0, 31, VK_FORMAT_R32G32B32A32_SFLOAT, 0)]);
    assert!(v.vi.zero && v.vi.used == 0);
    assert_eq!(v.vi.unmapped, 4);
}

#[test]
fn an_attribute_past_the_bound_count_is_not_read() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 1, RGBA32F, 0, 0);
    d.nattr = 1;
    build(&mut v, CAPS, &d, &vs(0b10, 0));
    assert_eq!(attrs(&v), [(1, 31, VK_FORMAT_R32G32B32A32_SFLOAT, 0)]);
    assert_eq!(v.vi.used, 0);
}

#[test]
fn a_stride_of_0_forces_the_divisor_to_0_and_the_divisor_written_is_never_0() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, RGBA32F, 16, 2);
    stream(&mut d, 2, 0, 3);
    build(&mut v, CAPS, &d, &vs(1, 0));
    assert_eq!(attrs(&v), [(0, 2, VK_FORMAT_R32G32B32A32_SFLOAT, 16)]);
    assert_eq!(binds(&v), [(2, 0, VK_VERTEX_INPUT_RATE_VERTEX, 1)]);
    assert!(!v.vi.instance_stream && !v.vi.zero);
    assert_eq!(v.vi.used, 1 << 2);
}

#[test]
fn a_divisor_of_3_with_and_without_the_feature() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, RGBA32F, 0, 1);
    stream(&mut d, 1, 8, 3);
    build(&mut v, CAPS, &d, &vs(1, 0));
    assert_eq!(binds(&v), [(1, 8, VK_VERTEX_INPUT_RATE_INSTANCE, 3)]);
    assert!(v.vi.instance_stream);
    build(&mut v, Caps { divisor: false, ..CAPS }, &d, &vs(1, 0));
    assert_eq!(binds(&v), [(1, 8, VK_VERTEX_INPUT_RATE_INSTANCE, 1)]);
    assert!(v.vi.instance_stream);
}

#[test]
fn the_stream_number_is_masked_to_16() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, RGBA32F, 0, 16 + 5);
    build(&mut v, CAPS, &d, &vs(1, 0));
    assert_eq!(attrs(&v)[0].1, 5);
    assert_eq!(v.vi.used, 1 << 5);
}

#[test]
fn thirty_two_inputs() {
    let mut v = vin();
    let mut d = state();
    for loc in 0..16 {
        attr(&mut d, loc, RGBA32F, loc as u32, loc as u32);
        stream(&mut d, loc, 16, 0);
    }
    build(&mut v, CAPS, &d, &vs(u32::MAX, 0));
    assert_eq!((v.vi.na, v.vi.nb, v.vi.used), (32, 17, 0xffff));
    assert_eq!(attrs(&v)[15], (15, 15, VK_FORMAT_R32G32B32A32_SFLOAT, 15));
    assert_eq!(attrs(&v)[31], (31, 31, VK_FORMAT_R32G32B32A32_SFLOAT, 0));
    assert_eq!(binds(&v)[16], (31, 0, VK_VERTEX_INPUT_RATE_VERTEX, 1));
}

#[test]
fn an_integer_into_a_float_input_and_a_converted_one_mark_the_masks() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 2, RGBA8UI, 0, 0);
    let k = build(&mut v, CAPS, &d, &vs(1 << 2, 0));
    assert_eq!((k.vin_u, k.vin_s), (1 << 2, 0));
    assert_eq!(attrs(&v)[0].2, VK_FORMAT_R8G8B8A8_UINT);
    // 0x52: one signed byte read as float, fetched as integer and converted: bit 16 + location too
    attr(&mut d, 3, 0x52, 0, 0);
    let k = build(&mut v, Caps { scaled_cvt: true, ..CAPS }, &d, &vs(1 << 3, 0));
    assert_eq!((k.vin_u, k.vin_s), (0, 1 << 3 | 1 << 19));
    assert_eq!(attrs(&v)[0].2, VK_FORMAT_R8_SINT);
}

#[test]
fn without_dynamic_input_the_key_is_filled() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, RGBA32F, 4, 1);
    stream(&mut d, 1, 32, 2);
    let k = build(&mut v, Caps { dynamic: false, ..CAPS }, &d, &vs(0b11, 0));
    assert_eq!(k.vin_static, 1);
    let va = k.va[0];
    assert_eq!((va.fmt, va.offset, va.binding, va.used), (VK_FORMAT_R32G32B32A32_SFLOAT as u32, 4, 1, 1));
    assert_eq!((k.va[1].binding, k.va[1].used, k.va[2].used), (31, 1, 0));
    assert_eq!((k.vb[1].stride, k.vb[1].divisor, k.vb[1].used), (32, 2, 1));
    // a per-vertex binding is written with divisor 0, though the description says 1
    assert_eq!((k.vb[31].stride, k.vb[31].divisor, k.vb[31].used), (0, 0, 1));
}

#[derive(Debug, PartialEq)]
enum Call {
    Input(u32, u32),
    /// first slot, then (buffer, offset, size) each
    Bind(u32, Vec<(u64, u64, u64)>),
}

#[derive(Default)]
struct Fake {
    calls: Vec<Call>,
    generation: u64,
}

const ZERO: (u64, u64) = (900, 90);
const VDEF: (u64, u64) = (901, 91);
const UNREADABLE: u64 = 0xdead_0000;

impl Api for Fake {
    fn set_vertex_input(&mut self, b: &[Binding], a: &[Attribute]) {
        self.calls.push(Call::Input(b.len() as u32, a.len() as u32));
    }
    fn bind_vertex_buffers(&mut self, first: u32, buffers: &[VkBuffer], offsets: &[u64], sizes: &[u64]) {
        assert!(buffers.len() == offsets.len() && buffers.len() == sizes.len());
        self.calls.push(Call::Bind(first, (0..buffers.len()).map(|i| (buffers[i].0, offsets[i], sizes[i])).collect()));
    }
    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, u64) {
        if addr == UNREADABLE {
            (0, VkBuffer::NULL, 0)
        } else {
            (n, VkBuffer(addr >> 12), addr & 0xfff)
        }
    }
    fn gmem_gen(&mut self) -> (u64, u64) {
        (self.generation, 0)
    }
}

fn span(v: (u64, u64)) -> Span {
    Span { buf: VkBuffer(v.0), ptr: std::ptr::null_mut(), off: v.1 }
}

fn bind(v: &mut Vin, f: &mut Fake, d: &DState) -> Vec<Call> {
    v.bind(f, true, d, &span(ZERO), &span(VDEF));
    std::mem::take(&mut f.calls)
}

/// Attributes 0..3 from streams 0..3, each bound.
fn three_streams() -> (Box<Vin>, Box<DState>) {
    let (mut v, mut d) = (vin(), state());
    for st in 0..3 {
        attr(&mut d, st, RGBA32F, 0, st as u32);
        d.vbuf[st] = crate::gfx::bind::Range { addr: 0x1000 * (st as u64 + 1) + 8, size: 64 + st as u64 };
    }
    build(&mut v, CAPS, &d, &vs(0b111, 0));
    (v, d)
}

#[test]
fn a_bind_sets_only_what_changed() {
    let (mut v, mut d) = three_streams();
    let mut f = Fake::default();
    let all = vec![Call::Input(3, 3), Call::Bind(0, vec![(1, 8, 64), (2, 8, 65), (3, 8, 66)])];
    assert_eq!(bind(&mut v, &mut f, &d), all);
    assert_eq!(bind(&mut v, &mut f, &d), []);
    d.vbuf[1].addr = 0x5000;
    assert_eq!(bind(&mut v, &mut f, &d), [Call::Bind(1, vec![(5, 0, 65)])]);
    // two changes with an unchanged slot between them are two calls
    d.vbuf[0].size = 32;
    d.vbuf[2].size = 16;
    assert_eq!(bind(&mut v, &mut f, &d), [Call::Bind(0, vec![(1, 8, 32)]), Call::Bind(2, vec![(3, 8, 16)])]);
    // after a forget everything is set again, from zeros
    v.invalidate();
    assert_eq!(bind(&mut v, &mut f, &d).len(), 2);
    // a pipeline bind: the input again, the buffers stay
    v.vb.stale = true;
    assert_eq!(bind(&mut v, &mut f, &d), [Call::Input(3, 3)]);
    assert!(!v.vb.stale);
}

#[test]
fn a_changed_description_sets_the_input_again() {
    let (mut v, mut d) = three_streams();
    let mut f = Fake::default();
    bind(&mut v, &mut f, &d);
    attr(&mut d, 2, RGBA32F, 4, 2);
    build(&mut v, CAPS, &d, &vs(0b111, 0));
    assert_eq!(bind(&mut v, &mut f, &d), [Call::Input(3, 3)]);
    stream(&mut d, 0, 12, 0);
    build(&mut v, CAPS, &d, &vs(0b111, 0));
    assert_eq!(bind(&mut v, &mut f, &d), [Call::Input(3, 3)]);
}

#[test]
fn unbound_and_unplaced_streams_read_zeros_and_the_default_has_its_slot() {
    let (mut v, mut d) = (vin(), state());
    attr(&mut d, 0, RGBA32F, 0, 0);
    attr(&mut d, 1, RGBA32F, 0, 1);
    attr(&mut d, 2, RGBA32F, 0, 3);
    d.vbuf[0] = crate::gfx::bind::Range { addr: 0x1000, size: 0 };
    d.vbuf[1] = crate::gfx::bind::Range { addr: UNREADABLE, size: 4 };
    d.vbuf[3] = crate::gfx::bind::Range { addr: 0, size: 4 };
    build(&mut v, CAPS, &d, &vs(0b1111, 0));
    let mut f = Fake::default();
    let z = (ZERO.0, ZERO.1, 65536);
    assert_eq!(
        bind(&mut v, &mut f, &d),
        [Call::Input(4, 4), Call::Bind(0, vec![z, z]), Call::Bind(3, vec![z]), Call::Bind(31, vec![(VDEF.0, VDEF.1, 16)])]
    );
}

#[test]
fn without_dynamic_input_only_buffers_are_bound() {
    let (mut v, d) = three_streams();
    let mut f = Fake::default();
    v.bind(&mut f, false, &d, &span(ZERO), &span(VDEF));
    assert_eq!(f.calls.len(), 1);
}

#[test]
fn a_kept_bind_runs_only_when_something_moved() {
    let (mut v, mut d) = three_streams();
    let mut f = Fake::default();
    let go = |v: &mut Vin, f: &mut Fake, d: &DState, dynamic| v.bind_kept(f, dynamic, d, &span(ZERO), &span(VDEF));
    go(&mut v, &mut f, &d, true);
    go(&mut v, &mut f, &d, true);
    assert_eq!((v.vb_bound, v.vb_kept), (1, 1));
    d.s_vbuf = stamp();
    go(&mut v, &mut f, &d, true);
    f.generation += 1;
    go(&mut v, &mut f, &d, true);
    v.vb.stale = true;
    go(&mut v, &mut f, &d, true);
    build(&mut v, CAPS, &d, &vs(0b111, 0));
    go(&mut v, &mut f, &d, true);
    v.forget_kept();
    go(&mut v, &mut f, &d, true);
    v.invalidate();
    go(&mut v, &mut f, &d, true);
    assert_eq!((v.vb_bound, v.vb_kept), (7, 1));
    go(&mut v, &mut f, &d, false);
    assert_eq!((v.vb_bound, v.vb_kept), (8, 1));
}

#[test]
fn a_kept_build_answers_the_masks_it_made() {
    let mut v = vin();
    let mut d = state();
    attr(&mut d, 0, RGBA8UI, 0, 0);
    let (a, b) = (vs(1, 0), vs(1, 0));
    let go = |v: &mut Vin, d: &DState, s: &Vs, caps| {
        let mut k = Box::new(GKey::ZERO);
        // SAFETY: the shader's entry lives in `s`.
        unsafe { v.build_kept(caps, d, &s.s, &mut k) };
        k.vin_u
    };
    assert_eq!(go(&mut v, &d, &a, CAPS), 1);
    assert_eq!(go(&mut v, &d, &a, CAPS), 1);
    assert_eq!((v.built, v.kept), (1, 1));
    go(&mut v, &d, &b, CAPS);
    d.s_vfmt = stamp();
    go(&mut v, &d, &b, CAPS);
    go(&mut v, &d, &b, Caps { dynamic: false, ..CAPS });
    assert_eq!((v.built, v.kept), (4, 1));
    // the build stays through a forgotten command buffer
    go(&mut v, &d, &b, CAPS);
    v.invalidate();
    go(&mut v, &d, &b, CAPS);
    assert_eq!((v.built, v.kept), (4, 3));
}

#[test]
fn indices_of_each_width() {
    let mem: [u8; 9] = [0xff, 1, 2, 3, 4, 5, 6, 7, 8];
    let read = |at: u64, out: &mut [u8]| {
        out.copy_from_slice(&mem[at as usize..at as usize + out.len()]);
        true
    };
    assert_eq!(read_indices(1, 0, 3, read), Some(vec![1, 2, 3]));
    assert_eq!(read_indices(0, 0, 1, read), Some(vec![255]));
    assert_eq!(read_indices(1, 1, 2, read), Some(vec![0x0201, 0x0403]));
    assert_eq!(read_indices(1, 2, 2, read), Some(vec![0x04030201, 0x08070605]));
    assert_eq!(read_indices(1, 7, 1, read), Some(vec![0x04030201]));
    // a garbage count is refused without the memory for it
    assert_eq!(read_indices(1, 2, u32::MAX, |_, _| panic!("read")), None);
    assert_eq!(read_indices(0, 2, 0, read), Some(vec![]));
    assert_eq!(read_indices(0, 2, 1, |_, _| false), None);
}
