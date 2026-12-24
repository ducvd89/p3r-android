use super::*;
use std::ffi::CStr;

/// The value of `#define name <number>` in a header.
fn define(header: &str, name: &str) -> u64 {
    let v = header
        .lines()
        .filter_map(|l| l.strip_prefix("#define "))
        .filter_map(|l| l.split_once(char::is_whitespace))
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no {name}"))
        .1;
    let v = v.split("//").next().unwrap().trim();
    match v.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16),
        None => v.parse(),
    }
    .unwrap_or_else(|_| panic!("{name} = {v}"))
}

#[test]
fn numbers_are_the_headers() {
    let abi = include_str!("../../../../../legacy/dm/gfx/nvn/dmsh_abi.h");
    let vk = include_str!("../../../../../legacy/dm/gfx/nvn/dmsh_abi_vk.h");
    macro_rules! same {
        ($header:ident, $prefix:literal, $($c:ident)*) => {
            $(assert_eq!(define($header, concat!($prefix, stringify!($c))), $c as u64, stringify!($c));)*
        };
    }
    same!(abi, "DMSH_", DRV_SIZE PUSH_BANK PUSH_SIZE SEPTEX_SLOT0 C2_ROW C2_TEX C2_TEX_SLOTS C2_IMG C2_IMG_SLOTS
        C2_SEPTEX C2_SAMP C2_SEP_SLOTS C0_ROW C0_SSBO_SLOTS C0_SSBO_VS C0_SSBO_CS C0_SSBO_GS C0_SSBO_PS C0_SSBO_TS
        C0_SSBO_MS C0_DISPATCH C0_DISPATCH_NVN2 C0_CS_UBO C0_CS_UBO_SLOTS C0_POINT_SIZE C0_SAMPLE_TABLE
        C0_SAMPLE_INFO C0_BASE_INSTANCE);
    same!(vk, "DMSH_VK_", KIND_CBUF KIND_C1 KIND_DRVCB KIND_SUPPORT KIND_SBUF KIND_SBUF_UBO KIND_UBO_PTR KIND_TEX
        KIND_TBUF KIND_IMG KIND_SAMP KIND_SAMP_TEX KIND_SAMP_ID KIND_TEX_UBO KIND_SAMP_UBO KIND_TEX_C2A
        KIND_SAMP_C2A KIND_TEX_POOL KIND_SAMP_POOL KIND_GMEM_MAP KIND_GMEM_LOG KIND_SHARED_SPILL KIND_TEX_DYN
        KIND_SAMP_DYN KIND_IMG_UBO KIND_UNKNOWN BF_NOSLOT BF_SAMP_RAW SET_POOL);
}

/// Guest memory at 0x1000.
unsafe extern "C" fn rd(ctx: *mut c_void, addr: u64, out: *mut c_void, n: usize) -> c_int {
    let mem = &*ctx.cast::<Vec<u8>>();
    let Some(at) = addr.checked_sub(0x1000).map(|a| a as usize).filter(|a| a + n <= mem.len()) else { return 0 };
    std::ptr::copy_nonoverlapping(mem[at..].as_ptr(), out.cast(), n);
    1
}

fn state() -> Box<BindState> {
    // SAFETY: plain integers.
    unsafe { Box::new(std::mem::zeroed()) }
}

fn bind(kind: u8) -> Bind {
    Bind { kind, desc: 1, binding: 3, set: 0, flags: 0, count: 1, reg: 2, off: 0, skind: 0, dim: 1, sreg: 0, soff: 0, step: 0, bytes: 0 }
}

fn entry(binds: usize) -> Entry {
    // SAFETY: plain integers.
    let mut e: Entry = unsafe { std::mem::zeroed() };
    e.bind_count = binds as u16;
    e
}

/// The walk of `binds` in stage `st`: the answers or the refusal, and `uses_pool`.
fn walk(s: &BindState, st: c_int, binds: &[Bind], mem: &mut Vec<u8>, align: (u32, u64), max: c_int) -> (Result<Vec<Res>, String>, c_int) {
    let e = entry(binds.len());
    let mut out = [MaybeUninit::<Res>::uninit(); 64];
    let (mut pool, mut why) = (0, [0 as c_char; 200]);
    // SAFETY: the buffers are as long as said.
    let n = unsafe {
        vka_walk(s, st, &e, binds.as_ptr(), align.0, align.1, Some(rd), (mem as *mut Vec<u8>).cast(), out.as_mut_ptr().cast(), max, &mut pool, why.as_mut_ptr(), why.len())
    };
    if n < 0 {
        // SAFETY: a refusal ends the text with a NUL.
        return (Err(unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap().into()), pool);
    }
    // SAFETY: the walk wrote n records.
    (Ok(out[..n as usize].iter().map(|r| unsafe { r.assume_init() }).collect()), pool)
}

#[test]
fn storage_buffers_are_aligned_down_or_refused() {
    let mut s = state();
    s.ssbo[1][2] = Range { addr: 0x5010, size: 0x100 };
    let b = [Bind { desc: DESC_STORAGE_BUFFER, ..bind(KIND_SBUF) }];
    let mut mem = Vec::new();
    let r = walk(&s, 1, &b, &mut mem, (64, 16), 8).0.unwrap();
    assert_eq!((r[0].what, r[0].addr, r[0].size), (what::BUF, 0x5000, 0x110));
    assert_eq!(
        walk(&s, 1, &b, &mut mem, (0, 64), 8).0.err().unwrap(),
        "storage buffer (binding 3, slot 2) at 0x5010 is not 64-byte aligned (a library built before ssbo_align)"
    );
}

#[test]
fn a_texture_word_without_a_texture_field_is_ored_with_the_sampler_word() {
    let mut s = state();
    (s.tex_base, s.samp_base) = (1000, 2000);
    s.ubo[0][2] = Range { addr: 0x1000, size: 16 };
    s.ubo[0][3] = Range { addr: 0x1008, size: 8 };
    let mut mem = vec![0; 16];
    mem[0..4].copy_from_slice(&0x0070_0000u32.to_le_bytes()); // sampler 7 only
    mem[8..12].copy_from_slice(&5u32.to_le_bytes()); // texture 5 only
    let b = Bind { skind: KIND_SAMP_UBO, sreg: 3, ..bind(KIND_TEX_UBO) };
    let r = walk(&s, 0, &[b], &mut mem, (64, 64), 8).0.unwrap();
    assert_eq!((r[0].what, r[0].tid, r[0].sid), (what::TEX, 1005, 2007));
}

#[test]
fn refusals_and_pool_bits() {
    let s = state();
    let mut mem = Vec::new();
    assert_eq!(walk(&s, 8, &[], &mut mem, (0, 0), 8).0.err().unwrap(), "NVN stage 8");
    assert_eq!(walk(&s, 0, &[bind(KIND_UNKNOWN)], &mut mem, (0, 0), 8).0.err().unwrap(), "binding 3 has no placed kind");
    assert_eq!(walk(&s, 0, &[bind(KIND_C1); 2], &mut mem, (0, 0), 1).0.err().unwrap(), "more than 1 descriptors");
    assert_eq!(walk(&s, 0, &[bind(99)], &mut mem, (0, 0), 8).0.err().unwrap(), "binding 3: kind 99");
    let (r, pool) = walk(&s, 0, &[bind(KIND_TEX_POOL), Bind { count: 2, ..bind(KIND_SAMP_DYN) }], &mut mem, (0, 0), 8);
    assert_eq!((r.unwrap().len(), pool), (2, POOL_READS | POOL_DYN));
}

#[test]
fn a_table_read_through_the_pool_is_read_once() {
    let mut s = state();
    s.ubo[1][4] = Range { addr: 0x1000, size: 0x1000 };
    let mut mem = vec![0; 0x1000];
    for k in 0..100 {
        mem[16 + 8 * k..20 + 8 * k].copy_from_slice(&(k as u32 + 1).to_le_bytes());
    }
    // The record as the library's tabpool left it: an array over a table of handles turned into its one
    // sampler, the table kept in the fields a sampler record leaves unused.
    let b = Bind {
        kind: KIND_SAMP_ID,
        reg: 0,
        off: 0,
        step: 5,
        bytes: 16 | 100 << 16,
        skind: 0,
        count: 1,
        flags: BF_TABPOOL,
        ..bind(KIND_TEX_UBO)
    };
    assert_eq!((b.kind, b.reg, b.step, b.count, b.flags), (KIND_SAMP_ID, 0, 5, 1, BF_TABPOOL));
    let binds = [b, b];
    let e = entry(2);
    let (mut ids, mut dim) = ([0; 128], 0);
    let n = unsafe { vka_tabpool_ids(&*s, 1, &e, binds.as_ptr(), Some(rd), (&raw mut mem).cast(), ids.as_mut_ptr(), 128, &mut dim) };
    assert_eq!((n, dim, ids[0], ids[99]), (100, 1, 1, 100));
}

#[test]
fn driver_segments() {
    let mut s = state();
    (s.samples, s.nvn2, s.dispatch) = (4, 1, [1, 2, 3]);
    s.tex[5][0] = 0x0010_0002;
    let mut d = [0xAAu8; DRV_SIZE];
    unsafe { vka_drv_fill(&*s, 5, 0, 0, d.as_mut_ptr()) };
    assert_eq!((d[C0_DISPATCH_NVN2 + 8], d[C0_DISPATCH + 4], d[C0_POINT_SIZE]), (3, 2, 0));
    unsafe { vka_drv_fill(&*s, 1, 0, 0, d.as_mut_ptr()) };
    assert_eq!(&d[C0_SAMPLE_TABLE..C0_SAMPLE_TABLE + 4], &[0x26, 0x6E, 0xA2, 0xEA]);
    assert_eq!(d[C0_SAMPLE_INFO], 3);
    unsafe { vka_drv_fill(&*s, 5, 2, POOL_DYN, d.as_mut_ptr()) };
    assert_eq!(u32::from_le_bytes(d[C2_TEX..C2_TEX + 4].try_into().unwrap()), 0);
    unsafe { vka_drv_fill(&*s, 5, 2, 0, d.as_mut_ptr()) };
    assert_eq!(u32::from_le_bytes(d[C2_TEX..C2_TEX + 4].try_into().unwrap()), 0x0010_0002);
}
