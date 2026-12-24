//! The rewriter on made-up modules. The stubs' expected words were assembled from AArch64 assembly
//! text by the NDK's assembler, not taken from this code.

use super::*;
use crate::input::testing::{TempDir, nso};

const TEXT: usize = 0x1000;
const RO: usize = 0x1000;
const DATA: usize = 0x100;
/// Image offset of the site in the tests of one stub.
const SITE: u32 = 0x100;
const PATCH: i64 = 0x1_0000;
const KEY_PAGE: u32 = 0x4000;
const NOP: u32 = 0xD503_201F;

fn module(text: usize, ro: usize, bss: u32, words: &[(u32, u32)]) -> Module {
    let text_len = text.next_multiple_of(0x1000);
    let ro_len = ro.next_multiple_of(0x1000);
    let mut image = vec![0u8; text_len + ro_len + DATA];
    for at in (0..text).step_by(4) {
        image[at..at + 4].copy_from_slice(&NOP.to_le_bytes());
    }
    for &(at, w) in words {
        image[at as usize..at as usize + 4].copy_from_slice(&w.to_le_bytes());
    }
    let segments = [
        (0, text as u32),
        (text_len as u32, ro as u32),
        ((text_len + ro_len) as u32, DATA as u32),
    ];
    Module {
        image,
        segments,
        bss,
        build_id: [0xab; 32],
    }
}

// ---- a plan's bytes ----

fn uv(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        out.push(if v != 0 { b | 0x80 } else { b });
        if v == 0 {
            break;
        }
    }
}

fn sv(v: i64) -> u64 {
    if v < 0 {
        (-v * 2 - 1) as u64
    } else {
        v as u64 * 2
    }
}

/// The bytes of a plan, section by section; each entry of a list is its bytes after the address.
#[derive(Clone)]
struct Made {
    module: u8,
    build_id: [u8; 32],
    segments: Vec<(u32, u32, [u8; 32])>,
    bss: u32,
    far: u8,
    patch_off: i32,
    key_page: u32,
    image_size: u32,
    file_len: u32,
    /// (address, new words, reason bytes)
    edits: Vec<(u32, Vec<u32>, Vec<u8>)>,
    rows: Vec<Vec<u8>>,
    sites: Vec<(u32, Vec<u8>)>,
    /// (address, number, reason)
    obs: Vec<(u32, u32, u8)>,
    /// (head, nodes)
    spins: Vec<(u32, Vec<u32>)>,
}

impl Made {
    fn new(m: &Module) -> Made {
        let segments = m
            .segments
            .iter()
            .map(|&(o, s)| {
                (
                    o,
                    s,
                    crate::sha::digest(&m.image[o as usize..(o + s) as usize]),
                )
            })
            .collect();
        Made {
            module: 0,
            build_id: m.build_id,
            segments,
            bss: m.bss,
            far: 0,
            patch_off: PATCH as i32,
            key_page: KEY_PAGE,
            image_size: 0,
            file_len: 0,
            edits: vec![],
            rows: vec![],
            sites: vec![],
            obs: vec![],
            spins: vec![],
        }
    }

    fn site(m: &Module, rest: &[u8]) -> Made {
        let mut p = Made::new(m);
        p.sites.push((SITE, rest.to_vec()));
        p
    }

    fn bytes(&self) -> Vec<u8> {
        let mut b = b"P3RPLAN\x01".to_vec();
        b.push(self.module);
        b.extend_from_slice(&self.build_id);
        for (o, s, h) in &self.segments {
            b.extend_from_slice(&o.to_le_bytes());
            b.extend_from_slice(&s.to_le_bytes());
            b.extend_from_slice(h);
        }
        b.extend_from_slice(&self.bss.to_le_bytes());
        b.push(self.far);
        b.extend_from_slice(&self.patch_off.to_le_bytes());
        for v in [self.key_page, self.image_size, self.file_len] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        uv(&mut b, self.edits.len() as u64);
        let mut last = 0;
        for (at, words, reason) in &self.edits {
            uv(&mut b, u64::from((at - last) / 4));
            last = *at;
            uv(&mut b, words.len() as u64);
            words
                .iter()
                .for_each(|w| b.extend_from_slice(&w.to_le_bytes()));
            b.extend_from_slice(reason);
        }
        uv(&mut b, self.rows.len() as u64);
        self.rows.iter().for_each(|r| b.extend_from_slice(r));
        uv(&mut b, self.sites.len() as u64);
        last = 0;
        for (at, rest) in &self.sites {
            uv(&mut b, u64::from((at - last) / 4));
            last = *at;
            b.extend_from_slice(rest);
        }
        uv(&mut b, self.obs.len() as u64);
        for &(at, number, reason) in &self.obs {
            uv(&mut b, u64::from(at / 4));
            uv(&mut b, number.into());
            uv(&mut b, reason.into());
        }
        uv(&mut b, self.spins.len() as u64);
        last = 0;
        for (head, nodes) in &self.spins {
            uv(&mut b, u64::from((head - last) / 4));
            last = *head;
            uv(&mut b, nodes.len() as u64);
            let mut at = *head;
            for &n in nodes {
                uv(&mut b, u64::from((n - at) / 4));
                at = n;
            }
        }
        b
    }
}

/// A site's op with the two scratch registers.
fn op(op: u8, s: u8, t: u8) -> Vec<u8> {
    vec![op, s << 4 | t]
}

/// A `br x18` through pads at `base` (op 3), from a site at `SITE`.
fn pads_op(base: i64, count: u64) -> Vec<u8> {
    let mut v = vec![3];
    uv(&mut v, sv((base - i64::from(SITE)) / 4));
    uv(&mut v, count);
    v
}

fn table_op(table: i64, anchor: i64, count: u64) -> Vec<u8> {
    let mut v = vec![4];
    uv(&mut v, sv((table - i64::from(SITE)) / 4));
    uv(&mut v, sv((anchor - i64::from(SITE)) / 4));
    uv(&mut v, count);
    v
}

struct Out {
    dir: TempDir,
    summary: Summary,
}

impl Out {
    fn bytes(&self, ext: &str) -> Vec<u8> {
        std::fs::read(self.dir.0.join(format!("{}.{ext}", self.summary.module))).unwrap()
    }

    fn text(&self, ext: &str) -> String {
        String::from_utf8(self.bytes(ext)).unwrap()
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes("patched.bin")[at..at + 4].try_into().unwrap())
    }

    /// The patch area of a near layout.
    fn patch(&self) -> Vec<u32> {
        self.bytes("patched.bin")[PATCH as usize..]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }
}

fn run(m: &Module, p: &Made) -> Result<Out> {
    let plan = parse(&p.bytes())?;
    let dir = TempDir::new("rewrite");
    let summary = rewrite(m, &plan, &dir.0)?;
    Ok(Out { dir, summary })
}

/// One site with the word `w`: the stub, with the site's word checked to be a branch to it.
fn stub(w: u32, rest: &[u8]) -> Out {
    let m = module(TEXT, RO, 0x100, &[(SITE, w)]);
    let out = run(&m, &Made::site(&m, rest)).unwrap();
    assert_eq!(
        out.word(SITE as usize),
        0x1400_3FC0,
        "b 0x10000 at the site"
    );
    assert_eq!(
        &out.bytes("patched.bin")[m.image.len()..PATCH as usize],
        &vec![0; PATCH as usize - m.image.len()][..]
    );
    out
}

/// The words of `b 0x10000` to `b 0x104`, the plain stub with scratch 0 and 1.
fn plain(moved: u32, save: u32, restore: u32) -> Vec<u32> {
    vec![
        save,
        0xD53B_D041,
        0xF940_0821,
        0x90FF_FFA0,
        0xF940_0000,
        0x8B00_0021,
        0xF940_0020,
        moved,
        0xF900_0020,
        restore,
        0x17FF_C037,
    ]
}

#[test]
fn x18_in_two_fields_with_given_scratch_registers() {
    // add x3, x18, x18, lsl #1 with scratch x4 and x5, x18 in the fields at bits 5 and 16
    let out = stub(0x8B12_0643, &op(0x8A, 4, 5));
    let want = [
        0xA93F_17E4,
        0xD53B_D045,
        0xF940_08A5,
        0x90FF_FFA4,
        0xF940_0084,
        0x8B04_00A5,
        0xF940_00A4,
        0x8B04_0483,
        0xF900_00A4,
        0xA97F_17E4,
        0x17FF_C037,
    ];
    assert_eq!(out.patch(), want);
    assert_eq!(out.text("sites.tsv"), "0x100\tx18\n");
    assert_eq!(
        out.text("changed.tsv"),
        format!("# BUILD_ID\t{}\n0x100\t0x4\n", "ab".repeat(16))
    );
    assert_eq!(out.bytes("orig.bin"), 0x8B12_0643u32.to_le_bytes());
    assert_eq!(out.text("gates.tsv"), "");
}

#[test]
fn x18_plain_default_registers_and_sp_write_back() {
    // ldr x18, [x2, #8]
    assert_eq!(
        stub(0xF940_0452, &[0x91]).patch(),
        plain(0xF940_0440, 0xA93F_07E0, 0xA97F_07E0)
    );
    // str x18, [sp, #-32]!
    assert_eq!(
        stub(0xF81E_0FF2, &[0x91]).patch(),
        plain(0xF81E_0FE0, 0xA939_07E0, 0xA97B_07E0)
    );
    // stp x29, x18, [sp, #-48]!
    assert_eq!(
        stub(0xA9BD_4BFD, &[0x94]).patch(),
        plain(0xA9BD_03FD, 0xA939_07E0, 0xA97C_07E0)
    );
    // ldp x18, x19, [sp], #32
    assert_eq!(
        stub(0xA8C2_4FF2, &[0x91]).patch(),
        plain(0xA8C2_4FE0, 0xA939_07E0, 0xA977_07E0)
    );
}

#[test]
fn what_sp_write_back_reads() {
    for (w, d) in [
        (0xF81E_0FF2, -32),
        (0xA9BD_4BFD, -48),
        (0xA8C2_4FF2, 32),
        (0x3CC2_07E0, 32),
        (0xF940_0452, 0),
        (0x8B12_0643, 0),
    ] {
        assert_eq!(asm::sp_writeback(w), d, "{w:#x}");
    }
}

#[test]
fn a_conditional_branch_on_x18() {
    // cbz x18, 0x140 and tbnz w18, #7, 0x140, with scratch x2 and x3
    for (w, moved) in [(0xB400_0212, 0xB400_0062), (0x3738_0212, 0x3738_0062)] {
        let out = stub(w, &op(1, 2, 3));
        let want = [
            0xA93F_0FE2,
            0xD53B_D043,
            0xF940_0863,
            0x90FF_FFA2,
            0xF940_0042,
            0x8B02_0063,
            0xF940_0062,
            moved,
            0xA97F_0FE2,
            0x17FF_C038,
            0xA97F_0FE2,
            0x17FF_C045,
        ];
        assert_eq!(out.patch(), want);
    }
}

#[test]
fn adr_and_adrp_into_x18() {
    let head = [
        0xA93F_07E0,
        0xD53B_D041,
        0xF940_0821,
        0x90FF_FFA0,
        0xF940_0000,
        0x8B00_0021,
    ];
    // adr x18, 0x345
    let want = [
        &head[..],
        &[
            0x90FF_FF80,
            0x910D_1400,
            0xF900_0020,
            0xA97F_07E0,
            0x17FF_C037,
        ],
    ]
    .concat();
    assert_eq!(stub(0x3000_1232, &[2]).patch(), want);
    // adrp x18, 0x1000
    let want = [
        &head[..],
        &[0xB0FF_FF80, 0xF900_0020, 0xA97F_07E0, 0x17FF_C038],
    ]
    .concat();
    assert_eq!(stub(0xB000_0012, &[2]).patch(), want);
}

/// The words of a `br x18` pad stub between its loading of x18 and the branch to the pads.
fn pad_stub(page: u32, to_pads: [u32; 2], back: [u32; 3]) -> Vec<u32> {
    let mut v = vec![
        0xF81F_03F0,
        0xF81E_83F1,
        0xD53B_D050,
        0xF940_0A10,
        page,
        0xF940_0231,
        0x8B11_0210,
        0xF940_0210,
        0xF85E_83F1,
        to_pads[0],
        to_pads[1],
        0xD61F_0200,
    ];
    v.extend([NOP; 12]);
    v.extend([0x1400_0003, 0x1400_0004, 0x1400_0005]);
    for b in back {
        v.extend([0xF85F_03F0, b]);
    }
    v
}

#[test]
fn br_x18_into_landing_pads() {
    // br x18 = d61f0240; three instructions from 0x200
    let out = stub(0xD61F_0240, &pads_op(0x200, 3));
    assert_eq!(
        out.patch(),
        pad_stub(
            0x90FF_FFB1,
            [0x9140_3E10, 0x9139_8210],
            [0x17FF_C064, 0x17FF_C063, 0x17FF_C062]
        )
    );
    assert_eq!(out.text("sites.tsv"), "0x100\tx18\n0x100\tJ\t0x200\t3\n");
}

/// A patch area 1 MiB before the base, as main has it: the pads lie below the code they jump to.
#[test]
fn a_far_layout_with_the_patch_area_before_the_module() {
    let m = module(TEXT, RO, 0x100, &[(SITE, 0xD61F_0240)]);
    let mut p = Made::site(&m, &pads_op(0x200, 3));
    p.far = 1;
    p.patch_off = -0x10_0000;
    p.image_size = 0x8000;
    p.file_len = 0x4000;
    let out = run(&m, &p).unwrap();
    let file = out.bytes("patched.bin");
    assert_eq!(file.len(), 0x4000 + 33 * 4);
    assert!(file[m.image.len()..0x4000].iter().all(|&b| b == 0));
    let patch: Vec<u32> = file[0x4000..]
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    assert_eq!(
        patch,
        pad_stub(
            0x9000_0831,
            [0xD144_0210, 0xD106_8210],
            [0x1404_0064, 0x1404_0063, 0x1404_0062]
        )
    );
    // b -0x100000 at 0x100
    assert_eq!(
        u32::from_le_bytes(file[0x100..0x104].try_into().unwrap()),
        0x17FB_FFC0
    );
    let build = "ab".repeat(16);
    assert_eq!(
        out.text("fixups.tsv"),
        format!(
            "# PATCH_OFF\t-0x100000\n# KEY_PAGE_OFF\t0x4000\n# KEY_PAGE_SIZE\t0x4000\n# TEXT_END\t0x1000\n# RO_OFF\t0x1000\n# DATA_OFF\t0x2000\n# IMAGE_SIZE\t0x8000\n# FILE_IMAGE_LEN\t0x4000\n\
             # KEY_K18_IDX\t0\n# KEY_KTLS_IDX\t1\n# KEY_KTLR_IDX\t2\n# KEY_KGATE_IDX\t3\n# TARGET_ANDROID\t1\n# BUILD_ID\t{build}\n"
        )
    );
}

#[test]
fn br_x18_through_a_table_of_offsets() {
    // entries from the anchor 0x200: 0x208, 0x200, 0x208, 0x210
    let table = [
        (0x1000, 8u32),
        (0x1004, 0),
        (0x1008, 8),
        (0x100c, 16),
        (SITE, 0xD61F_0240),
    ];
    let m = module(TEXT, RO, 0x100, &table);
    let out = run(&m, &Made::site(&m, &table_op(0x1000, 0x200, 4))).unwrap();
    let want = [
        0xF81F_03F0,
        0xF81E_83F1,
        0xD53B_D050,
        0xF940_0A10,
        0x90FF_FFB1,
        0xF940_0231,
        0x8B11_0210,
        0xF940_0210,
        0x90FF_FF91,
        0x9108_0231,
        0xEB11_021F,
        0x5400_0140,
        0x90FF_FF91,
        0x9108_2231,
        0xEB11_021F,
        0x5400_0120,
        0x90FF_FF91,
        0x9108_4231,
        0xEB11_021F,
        0x5400_0100,
        0xD420_0300,
        0xF85F_03F0,
        0xF85E_83F1,
        0x17FF_C069,
        0xF85F_03F0,
        0xF85E_83F1,
        0x17FF_C068,
        0xF85F_03F0,
        0xF85E_83F1,
        0x17FF_C067,
    ];
    assert_eq!(out.patch(), want);
    assert_eq!(
        out.text("sites.tsv"),
        "0x100\tx18\n0x100\tT\t0x208 0x200 0x208 0x210\n"
    );
}

#[test]
fn reads_and_writes_of_the_thread_pointer() {
    let out = stub(0xD53B_D045, &[5]); // mrs x5, tpidr_el0
    assert_eq!(
        out.patch(),
        [
            0xF81F_03F0,
            0xD53B_D045,
            0xF940_08A5,
            0x90FF_FFB0,
            0xF940_0610,
            0x8B10_00A5,
            0xF940_00A5,
            0xF85F_03F0,
            0x17FF_C039
        ]
    );
    assert_eq!(out.text("sites.tsv"), "0x100\ttpidr_r\n");
    let out = stub(0xD53B_D070, &[6]); // mrs x16, tpidrro_el0
    assert_eq!(
        out.patch(),
        [
            0xF81F_03F1,
            0xD53B_D050,
            0xF940_0A10,
            0x90FF_FFB1,
            0xF940_0A31,
            0x8B11_0210,
            0xF940_0210,
            0xF85F_03F1,
            0x17FF_C039
        ]
    );
    assert_eq!(out.text("sites.tsv"), "0x100\ttpidrro_r\n");
    let out = stub(0xD53B_D051, &[5]); // mrs x17, tpidr_el0
    assert_eq!(
        out.patch(),
        [
            0xF81F_03F0,
            0xD53B_D051,
            0xF940_0A31,
            0x90FF_FFB0,
            0xF940_0610,
            0x8B10_0231,
            0xF940_0231,
            0xF85F_03F0,
            0x17FF_C039
        ]
    );
    for (w, want) in [
        // msr tpidr_el0, x0 / x16 / x1
        (
            0xD51B_D040,
            [
                0xF81F_03E1,
                0xF81E_83F0,
                0xD53B_D041,
                0xF940_0821,
                0x90FF_FFB0,
                0xF940_0610,
                0x8B10_0021,
                0xF900_0020,
                0xF85E_83F0,
                0xF85F_03E1,
                0x17FF_C037,
            ],
        ),
        (
            0xD51B_D050,
            [
                0xF81F_03E0,
                0xF81E_83F1,
                0xD53B_D040,
                0xF940_0800,
                0x90FF_FFB1,
                0xF940_0631,
                0x8B11_0000,
                0xF900_0010,
                0xF85E_83F1,
                0xF85F_03E0,
                0x17FF_C037,
            ],
        ),
        (
            0xD51B_D041,
            [
                0xF81F_03E0,
                0xF81E_83F0,
                0xD53B_D040,
                0xF940_0800,
                0x90FF_FFB0,
                0xF940_0610,
                0x8B10_0000,
                0xF900_0001,
                0xF85E_83F0,
                0xF85F_03E0,
                0x17FF_C037,
            ],
        ),
    ] {
        let out = stub(w, &[7]);
        assert_eq!(out.patch(), want, "{w:#x}");
        assert_eq!(out.text("sites.tsv"), "0x100\ttpidr_w\n");
    }
}

const GATE: [u32; 10] = [
    0xA9BF_7BFD,
    0xD53B_D05E,
    0xF940_0BDE,
    0x90FF_FFBD,
    0xF940_0FBD,
    0x8B1D_03DE,
    0xF940_03DE,
    0xF940_03FD,
    0xD63F_03C0,
    0xA8C1_7BFD,
];

#[test]
fn supervisor_calls_and_the_counter_go_through_the_gate() {
    let out = stub(0xD400_04C1, &[8]); // svc #0x26
    assert_eq!(out.patch(), [&GATE[..], &[0x17FF_C037]].concat());
    assert_eq!(out.text("gates.tsv"), "0x10024\tsvc\t38\t0x100\n");
    assert_eq!(out.text("sites.tsv"), "0x100\tsvc\n");
    let out = stub(0xD53B_E027, &[9]); // mrs x7, cntpct_el0
    assert_eq!(out.patch(), [&GATE[..], &[0x17FF_C037]].concat());
    assert_eq!(out.text("gates.tsv"), "0x10024\tcntpct\t7\t0x100\n");
}

#[test]
fn ctr_el0_is_replaced_where_it_is() {
    let m = module(TEXT, RO, 0, &[(SITE, 0xD53B_0029)]); // mrs x9, ctr_el0
    let out = run(&m, &Made::site(&m, &[10])).unwrap();
    assert_eq!(out.word(SITE as usize), 0xD2A0_0089); // movz x9, #4, lsl #16
    assert_eq!(out.bytes("patched.bin").len(), PATCH as usize);
    assert_eq!(out.text("sites.tsv"), "0x100\tctr\n");
}

#[test]
fn an_observation_gate_runs_the_edited_word_after_it() {
    let m = module(TEXT, RO, 0x100, &[(SITE, 0x9400_0040)]); // bl 0x200
    let mut p = Made::new(&m);
    p.edits
        .push((SITE, vec![NOP], vec![1, 0x90, 3, 0x80, 0x0A, 19]));
    p.rows = vec![vec![1, 0x80, 1], vec![2, 19], vec![3, 0, 0x10]];
    p.obs.push((SITE, 21, 1));
    let out = run(&m, &p).unwrap();
    assert_eq!(out.patch(), [&GATE[..], &[NOP, 0x17FF_C036]].concat());
    assert_eq!(out.word(SITE as usize), 0x1400_3FC0);
    assert_eq!(out.text("gates.tsv"), "0x10024\tobs\t21\t0x100\n");
    let build = "ab".repeat(16);
    assert_eq!(
        out.text("obs.tsv"),
        format!(
            "# BUILD_ID\t{build}\n0x100\t21\td503201f\t{}\n",
            gate_text(1, 21)
        )
    );
    assert_eq!(
        out.text("cuts.tsv"),
        format!(
            "# BUILD_ID\t{build}\n0x100\t40000094\t1f2003d5\t{}\n",
            cut_text(
                SITE,
                CutReason::Malloc {
                    ctor: 0x190,
                    vtable: 0x500,
                    slot: 19
                }
            )
        )
    );
    assert!(out.text("cuts.tsv").contains(
        "its constructor at 0x190, called at 0x100; its vtable 0x500, the name getter slot 19:"
    ));
    let fixups = out.text("fixups.tsv");
    assert!(fixups.ends_with(&format!("# TARGET_ANDROID\t1\n# UE_MALLOC_VT\t0x80\n# UE_MALLOC_SLOT\t0x13\n# UE_CVAR:t.MaxFPS\t0x10\n# BUILD_ID\t{build}\n")), "{fixups}");
    assert!(!fixups.contains("IMAGE_SIZE"));
}

#[test]
fn a_spin_wait_is_copied_with_a_gate_on_its_way_round() {
    // 0x100 ldr w0,[x1]; cbnz w0,0x200; cbz w2,0x100; (0x10c stays); cbnz w3,0x200; b 0x100
    let words = [
        (0x100, 0xB940_0020),
        (0x104, 0x3500_07E0),
        (0x108, 0x34FF_FFC2),
        (0x110, 0x3500_0783),
        (0x114, 0x17FF_FFFB),
    ];
    let m = module(TEXT, RO, 0x100, &words);
    let mut p = Made::new(&m);
    p.spins
        .push((0x100, vec![0x100, 0x104, 0x108, 0x110, 0x114]));
    let out = run(&m, &p).unwrap();
    let copy = [
        0xB940_0020,
        0x3500_0200,
        0x3400_0082,
        0x17FF_C040,
        0x3500_01A3,
        0x1400_0001,
    ];
    // the gate, `b copy`, the one exit `b 0x200`, then the conditional back-edge's way in
    let tail = [0x17FF_FFF0, 0x17FF_C06F, 0x34FF_FDC2, 0x17FF_C030];
    assert_eq!(out.patch(), [&copy[..], &GATE[..], &tail[..]].concat());
    assert_eq!(out.word(0x108), 0x1400_3FD0);
    assert_eq!(out.word(0x114), 0x1400_3FBB);
    assert_eq!(out.word(0x100), 0xB940_0020);
    assert_eq!(out.text("gates.tsv"), "0x1003c\tspin\t0\t0x100\n");
    assert_eq!(out.text("sites.tsv"), "0x100\tS\t0x108 0x114\n");
    assert_eq!(
        out.text("changed.tsv"),
        format!("# BUILD_ID\t{}\n0x100\t0xc\n0x110\t0x8\n", "ab".repeat(16))
    );
    let want: Vec<u8> = words.iter().flat_map(|w| w.1.to_le_bytes()).collect();
    assert_eq!(out.bytes("orig.bin"), want);
}

mod refusals;
