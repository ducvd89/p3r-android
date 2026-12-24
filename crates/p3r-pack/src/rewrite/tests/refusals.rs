//! What the rewriter refuses: other modules, damaged plans, words that are not what a plan says, reaches.

use super::*;

fn refused(m: &Module, p: &Made, why: &str) {
    let plan = match parse(&p.bytes()) {
        Ok(plan) => plan,
        Err(e) => return assert!(e.0.contains(why), "{} (wanted {why})", e.0),
    };
    let dir = TempDir::new("refused");
    let e = rewrite(m, &plan, &dir.0)
        .err()
        .unwrap_or_else(|| panic!("not refused: {why}"));
    assert!(e.0.contains(why), "{} (wanted {why})", e.0);
    assert_eq!(
        std::fs::read_dir(&dir.0).unwrap().count(),
        0,
        "files left behind: {why}"
    );
}

#[test]
fn another_module_is_refused() {
    let m = module(TEXT, RO, 0x100, &[]);
    let p = Made::new(&m);
    assert!(run(&m, &p).is_ok());
    let with = |change: &dyn Fn(&mut Made), why: &str| {
        let mut q = p.clone();
        change(&mut q);
        refused(&m, &q, why);
    };
    with(&|q| q.build_id[31] = 0, "another build");
    with(&|q| q.bss += 1, "bss size");
    for i in 0..3 {
        with(&|q| q.segments[i].0 += 4, "segment layout");
        with(&|q| q.segments[i].1 += 4, "segment layout");
    }
    for (i, at) in [4, TEXT, TEXT + RO + DATA - 1].into_iter().enumerate() {
        let mut other = module(TEXT, RO, 0x100, &[]);
        other.image[at] ^= 1;
        refused(
            &other,
            &p,
            [
                "the text segment differs",
                "the ro segment differs",
                "the data segment differs",
            ][i],
        );
    }
    let mut longer = module(TEXT, RO, 0x100, &[]);
    longer.image.push(0);
    refused(&longer, &p, "not its three segments");
    let mut short = module(TEXT, RO, 0x100, &[]);
    short.image.pop();
    refused(&short, &p, "outside the image");
    // not an NSO at all is refused where the module is loaded
    let mut file = nso([&[1; 16], &[2; 16], &[3; 16]], 0, false);
    file[0] = b'X';
    assert!(crate::input::nso::load(&file, "main").is_err());
}

#[test]
fn a_layout_that_does_not_fit_is_refused() {
    let m = module(TEXT, RO, 0x100, &[(SITE, 0xD400_0001)]);
    let p = Made::site(&m, &[8]);
    for (patch_off, key_page) in [
        (0x2000, KEY_PAGE),
        (-0x10000, KEY_PAGE),
        (0x10000, 0x100),
        (0x10_0000, KEY_PAGE),
        (0x7000, KEY_PAGE),
    ] {
        let mut q = p.clone();
        (q.patch_off, q.key_page) = (patch_off, key_page);
        refused(&m, &q, "layout does not fit");
    }
    let mut far = p.clone();
    (far.far, far.patch_off, far.file_len) = (1, -0x10_0000, 0x1000);
    refused(&m, &far, "layout does not fit");
    // the area before the module is too small for the stub
    (far.patch_off, far.file_len) = (-0x4000, 0x4000);
    refused(&m, &far, "does not fit before the module");
}

#[test]
fn a_damaged_plan_is_refused() {
    let m = module(TEXT, RO, 0x100, &[]);
    let good = Made::new(&m).bytes();
    let err = |b: &[u8]| parse(b).err().map(|e| e.0).unwrap_or_default();
    let mut other = good.clone();
    other[7] = 2;
    assert!(err(&other).contains("version 1"));
    assert!(err(&[&good[..], &[0]].concat()).contains("bytes after"));
    for n in 0..good.len() {
        assert!(err(&good[..n]).contains("cut short"), "{n}");
    }
    let with = |change: &dyn Fn(&mut Made), why: &str| {
        let mut q = Made::new(&m);
        change(&mut q);
        refused(&m, &q, why);
    };
    with(&|q| q.module = 3, "unknown module");
    with(&|q| q.far = 2, "unknown layout");
    with(&|q| q.rows.push(vec![4, 0]), "unknown fixups row");
    with(&|q| q.rows.push(vec![3, 26, 0]), "unknown console variable");
    with(
        &|q| {
            q.rows
                .push(vec![1, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2])
        },
        "does not fit 64 bits",
    );
    with(
        &|q| q.edits.push((SITE, vec![NOP], vec![4])),
        "unknown edit reason",
    );
    with(
        &|q| q.edits.push((SITE, vec![], vec![2])),
        "empty or overlapping",
    );
    with(
        &|q| {
            q.edits = vec![
                (SITE, vec![NOP, NOP], vec![2]),
                (SITE + 4, vec![NOP], vec![2]),
            ]
        },
        "empty or overlapping",
    );
    with(&|q| q.sites.push((SITE, vec![11])), "unknown site op");
    with(&|q| q.sites.push((SITE, vec![0])), "unknown site op");
    with(
        &|q| q.sites.push((SITE, vec![0xA1, 0x23])),
        "unknown site op",
    );
    with(
        &|q| q.sites.push((SITE, op(1, 3, 3))),
        "both scratch registers",
    );
    with(
        &|q| q.sites.push((SITE, pads_op(0x200, 0x10001))),
        "jump table of",
    );
    with(
        &|q| q.sites = vec![(SITE, vec![5]), (SITE, vec![5])],
        "do not ascend",
    );
    with(&|q| q.obs.push((SITE, 1, 0)), "unknown gate reason");
    with(&|q| q.obs.push((SITE, 1, 7)), "unknown gate reason");
    with(&|q| q.spins.push((SITE, vec![SITE + 4])), "own head");
    with(&|q| q.spins.push((SITE, vec![SITE, SITE])), "do not ascend");
    with(
        &|q| q.sites.push((TEXT as u32, vec![8])),
        "not a word of text",
    );
    with(
        &|q| q.edits.push((TEXT as u32 - 4, vec![NOP, NOP], vec![2])),
        "not a word of text",
    );
    with(&|q| q.obs.push((TEXT as u32, 1, 2)), "not a word of text");
    with(
        &|q| q.spins.push((0x100, vec![0x100, TEXT as u32])),
        "not a word of text",
    );
}

#[test]
fn a_site_whose_word_is_not_what_the_plan_says_is_refused() {
    let site = |w: u32, rest: &[u8], why: &str| {
        let m = module(TEXT, RO, 0x100, &[(SITE, w)]);
        refused(&m, &Made::site(&m, rest), why);
    };
    site(0x8B12_0643, &[0x91], "no x18 in a register field");
    // str x18, [sp, #-112]!
    site(0xF819_0FF2, &[0x91], "moves sp too far");
    // cbz x17; b 0x104 whose low bits read 18; b.eq
    site(0xB400_0211, &op(1, 2, 3), "no conditional branch on x18");
    site(0x1400_0012, &op(1, 2, 3), "no conditional branch on x18");
    site(0x5400_0040, &op(1, 2, 3), "no conditional branch on x18");
    site(NOP, &[2], "no adr / adrp");
    site(0x3000_1231, &[2], "does not go to x18");
    site(NOP, &[5], "no read of the thread pointer");
    site(0xD53B_D052, &[5], "no read of the thread pointer"); // into x18
    site(0xD53B_D045, &[6], "no read of the thread pointer"); // the other register
    site(0xD51B_D052, &[7], "no write of the thread pointer"); // from x18
    site(NOP, &[7], "no write of the thread pointer");
    site(NOP, &[8], "no svc");
    site(NOP, &[9], "no read of cntpct_el0");
    site(NOP, &[10], "no read of ctr_el0");
    site(0xD53B_0032, &[10], "no read of ctr_el0"); // into x18
}

#[test]
fn a_word_that_cannot_be_moved_is_not_gated_or_copied() {
    // adr, adrp, bl, ldr literal; then for a gate alone b, cbz, br, ret
    let bound = [0x1000_0000, 0x9000_0000, 0x9400_0001, 0x5800_0040];
    for w in bound
        .into_iter()
        .chain([0x1400_0001, 0xB400_0040, 0xD61F_0200, 0xD65F_03C0])
    {
        let m = module(TEXT, RO, 0x100, &[(SITE, w)]);
        let mut p = Made::new(&m);
        p.obs.push((SITE, 1, 2));
        refused(&m, &p, "cannot be moved");
    }
    for w in bound {
        let m = module(TEXT, RO, 0x100, &[(SITE, w)]);
        let mut p = Made::new(&m);
        p.spins.push((SITE, vec![SITE]));
        refused(&m, &p, "cannot be copied");
    }
}

#[test]
fn a_jump_table_that_does_not_fit_is_refused() {
    let br = 0xD61F_0240;
    let m = module(
        TEXT,
        RO,
        0x100,
        &[(SITE, br), (0x1000, 2), (0x1004, 0x2000)],
    );
    let site = |rest: Vec<u8>, why: &str| refused(&m, &Made::site(&m, &rest), why);
    site(pads_op(0xFF8, 3), "not in text");
    site(pads_op(-4, 1), "not in text");
    site(table_op(0x10_0000, 0x200, 1), "no word at");
    site(table_op(0x1000, 0x200, 1), "does not point into text"); // unaligned
    site(table_op(0x1004, 0x200, 1), "does not point into text"); // beyond text
    // the pads so far from the table's code that the way there takes more instructions than there is room for
    let far = module(TEXT, RO, 0x0D00_0000, &[(SITE, br)]);
    let mut p = Made::site(&far, &pads_op(0x200, 1));
    (p.key_page, p.patch_off) = (0x0D00_8000, 0x0D01_0000);
    refused(&far, &p, "too far from the table's code");
}

#[test]
fn the_encoders_stop_at_their_reach() {
    let mib = 1 << 20;
    assert_eq!(asm::b(0, 128 * mib - 4).unwrap(), 0x15FF_FFFF);
    assert_eq!(asm::b(0, -128 * mib).unwrap(), 0x1600_0000);
    assert!(
        asm::b(0, 128 * mib).is_err()
            && asm::b(0, -128 * mib - 4).is_err()
            && asm::b(0, 2).is_err()
    );
    assert_eq!(asm::beq(0, mib - 4).unwrap(), 0x547F_FFE0);
    assert!(asm::beq(0, mib).is_err() && asm::beq(0, -mib - 4).is_err());
    assert_eq!(asm::adrp(1, 0, (mib - 1) << 12).unwrap(), 0xF07F_FFE1);
    assert!(asm::adrp(1, 0, mib << 12).is_err() && asm::adrp(1, mib << 12, -0x1000).is_err());
    // tbz w0, #0 reaches 32 KiB, cbz x0 reaches 1 MiB
    assert!(
        asm::rebranch(0x3600_0000, 0, 0x7FFC).is_ok()
            && asm::rebranch(0x3600_0000, 0, 0x8000).is_err()
    );
    assert!(
        asm::rebranch(0xB400_0000, 0, mib - 4).is_ok()
            && asm::rebranch(0xB400_0000, 0, mib).is_err()
    );
    assert_eq!(
        asm::rebranch(0x3607_FFE0, 0x100, 0x104).unwrap(),
        0x3600_0020
    );
}

#[test]
fn every_reach_is_checked() {
    // b: bss puts the patch area beyond 128 MiB
    let m = module(TEXT, RO, 0x900_0000, &[(SITE, 0xD400_0001)]);
    let mut p = Made::site(&m, &[8]);
    (p.patch_off, p.key_page) = (0x901_0000, 0x900_8000);
    refused(&m, &p, "b at");
    // adrp: adrp x18 to 4 GiB below page 0, from a stub above it
    let low = module(TEXT, RO, 0x100, &[(SITE, 0x9080_0012)]);
    refused(&low, &Made::site(&low, &[2]), "adrp at");
    // a conditional branch: tbz back to the head of a loop longer than tbz reaches
    let nodes: Vec<u32> = (0..9000).map(|i| 0x100 + 4 * i).collect();
    let long = module(0x1_0000, RO, 0x100, &[(0x104, 0x3607_FFE0)]); // tbz w0, #0, 0x100
    let mut p = Made::new(&long);
    (p.key_page, p.patch_off) = (0x1_4000, 0x2_0000);
    p.spins.push((0x100, nodes));
    refused(&long, &p, "conditional branch at");
}

#[test]
fn a_damaged_byte_anywhere_in_a_plan_never_panics() {
    let words = [
        (0x100, 0xB940_0020),
        (0x104, 0x35FF_FFE0),
        (0x200, 0xD61F_0240),
        (0x204, 0xF940_0452),
        (0x208, 0xD400_0001),
        (0x1000, 0),
    ];
    let m = module(TEXT, RO, 0x100, &words);
    let mut p = Made::new(&m);
    p.edits.push((0x300, vec![NOP], vec![2]));
    p.rows = vec![vec![3, 1, 5]];
    p.sites = vec![
        (0x200, {
            let mut v = vec![4];
            uv(&mut v, sv((0x1000 - 0x200) / 4));
            uv(&mut v, sv(-64));
            uv(&mut v, 1);
            v
        }),
        (0x204, vec![0x91]),
        (0x208, vec![8]),
    ];
    p.obs.push((0x300, 1, 2));
    p.spins.push((0x100, vec![0x100, 0x104]));
    assert!(run(&m, &p).is_ok());
    let good = p.bytes();
    let dir = TempDir::new("fuzz");
    for at in 0..good.len() {
        for v in [0, 1, 0x7F, 0x80, 0xFF, good[at] ^ 0x10] {
            let mut bad = good.clone();
            bad[at] = v;
            if let Ok(plan) = parse(&bad) {
                let _ = rewrite(&m, &plan, &dir.0);
            }
        }
    }
}

#[test]
fn a_failed_write_is_an_error_and_leaves_nothing() {
    let m = module(TEXT, RO, 0x100, &[]);
    let plan = parse(&Made::new(&m).bytes()).unwrap();
    let dir = TempDir::new("blocked");
    let file = dir.0.join("a-file");
    std::fs::write(&file, "x").unwrap();
    assert!(rewrite(&m, &plan, &file).is_err());
    // one output's place is taken by a folder that is not empty
    std::fs::create_dir_all(dir.0.join("out/main.patched.bin/x")).unwrap();
    assert!(rewrite(&m, &plan, &dir.0.join("out")).is_err());
    let left: Vec<_> = std::fs::read_dir(dir.0.join("out"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["main.patched.bin"]);
}
