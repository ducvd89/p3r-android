use super::testing::{Built, Package, RawZstd, TempDir, build};
use super::*;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::Arc;

const APP: u64 = 0x0400_91C0_232E_E000;

fn package(kind: u8, version: u32, tid: u64, files: &[(&'static str, &str, bool)]) -> Package {
    Package { tid, version, kind, files: files.iter().map(|&(p, c, z)| (p, c.as_bytes().to_vec(), z)).collect() }
}

fn sample() -> Built {
    build(&[
        package(0, 0, APP, &[("only_base.txt", "base", false)]),
        package(1, 65536, APP + 0x800, &[("v.txt", "old", false)]),
        package(1, 262144, APP + 0x800, &[("v.txt", "new", false), ("a/b/deep.bin", "deep", false), ("a/z.txt", "squeezed", true), ("B", "upper", false), ("empty", "", false)]),
        package(2, 0, APP + 0x1001, &[("dlc.txt", "one", false)]),
    ])
}

fn limits(tmp: &Path) -> Limits {
    Limits { cache: 1 << 20, disk_min: 0, tmp: tmp.into() }
}

fn open_at(dir: &Path, image: &[u8], selector: &str, limits: Limits) -> Result<Image, OpenError> {
    let p = dir.join("game.nup");
    std::fs::write(&p, image).unwrap();
    Image::open(format!("{}{selector}", p.display()).as_bytes(), Arc::new(RawZstd), limits)
}

fn read(i: &Image, path: &str) -> Vec<u8> {
    let k = i.find(path.as_bytes()).unwrap();
    match i.source(k).unwrap() {
        Source::Extent { off, len } => {
            let mut b = vec![0; len as usize];
            i.file.read_exact_at(&mut b, off).unwrap();
            b
        }
        Source::Memory(m) => m.to_vec(),
    }
}

#[test]
fn sha256_of_known_texts() {
    let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(hex(sha256::digest(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(hex(sha256::digest(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(hex(sha256::digest(&[b'a'; 1000])), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
}

#[test]
fn specs_and_selectors() {
    assert_eq!(split_spec(b"/x/g.nup"), Some((&b"/x/g.nup"[..], &b""[..])));
    assert_eq!(split_spec(b"/x/g.nup:update/262144/romfs"), Some((&b"/x/g.nup"[..], &b"update/262144"[..])));
    assert_eq!(split_spec(b"fd:7/G [a][v1].nup:aoc/100/"), Some((&b"fd:7/G [a][v1].nup"[..], &b"aoc/100"[..])));
    assert_eq!(split_spec(b"/x/romfs"), None);
    assert_eq!(parse_selector(b"addon/040091c0232ef001"), Some(Selector::AddOn(APP + 0x1001)));
    for no in [&b"update/"[..], b"update/+1", b"update/x", b"addon/12", b"program/1/base", b"aoc/"] {
        assert_eq!(parse_selector(no), None, "{}", String::from_utf8_lossy(no));
    }
}

#[test]
fn packages_and_files_read_back() {
    let t = TempDir::new("nup");
    let b = sample();
    let open = |s: &str| open_at(&t.0, &b.bytes, s, limits(&t.0));
    let newest = open("").unwrap();
    assert_eq!(read(&newest, "v.txt"), b"new");
    assert_eq!(read(&newest, "/a//./b/deep.bin"), b"deep");
    assert_eq!(read(&newest, "a/z.txt"), b"squeezed");
    assert_eq!(read(&newest, "empty"), b"");
    assert_eq!(newest.compressed(), 1);
    assert_eq!(newest.find(b""), Ok(0));
    assert_eq!(newest.find(b"nothing"), Err(libc::ENOENT));
    assert_eq!(newest.find(b"V.TXT"), Err(libc::ENOENT));
    assert_eq!(newest.find(b"v.txt/x"), Err(libc::ENOTDIR));
    let Node::Dir { first, count } = newest.node(0) else { panic!() };
    let names: Vec<_> = (first..first + count).map(|k| newest.name(k)).collect();
    assert_eq!(names, [&b"B"[..], b"a", b"empty", b"v.txt"]);
    assert_eq!(read(&open(":update/65536/romfs").unwrap(), "v.txt"), b"old");
    assert_eq!(read(&open(":base").unwrap(), "only_base.txt"), b"base");
    assert_eq!(read(&open(":aoc/1").unwrap(), "dlc.txt"), b"one");
    assert_eq!(read(&open(":addon/040091c0232ef001").unwrap(), "dlc.txt"), b"one");
    for (sel, why) in [(":aoc/2", "no package"), (":update/1", "no package"), (":thing", "unknown selector")] {
        let e = open(sel).err().unwrap();
        assert!(e.why.contains(why), "{sel}: {}", e.why);
        assert_eq!(e.errno, libc::EINVAL);
    }
    // the base when there is no update
    let only = build(&[package(0, 0, APP, &[("only_base.txt", "base", false)])]);
    assert_eq!(read(&open_at(&t.0, &only.bytes, "", limits(&t.0)).unwrap(), "only_base.txt"), b"base");
}

#[test]
fn a_descriptor_stands_in_for_the_path() {
    let t = TempDir::new("nupfd");
    let p = t.0.join("x");
    std::fs::write(&p, sample().bytes).unwrap();
    let f = File::open(&p).unwrap();
    let spec = format!("fd:{}/Game [v1].nup:update/262144/romfs", f.as_raw_fd());
    let i = Image::open(spec.as_bytes(), Arc::new(RawZstd), limits(&t.0)).unwrap();
    assert_eq!(read(&i, "v.txt"), b"new");
    drop(i);
    // the launcher's descriptor is still open, its position untouched
    let mut f = f;
    let mut head = [0u8; 4];
    f.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"NUP\x01");
    let e = Image::open(b"fd:12345/a.nup", Arc::new(RawZstd), limits(&t.0)).err().unwrap();
    assert_eq!(e.errno, libc::EBADF);
}

#[test]
fn damaged_containers_are_refused_with_a_reason() {
    let t = TempDir::new("nupbad");
    let good = sample().bytes;
    let toc = |at: usize| 0x80 + at;
    let dirs = toc(0x30 + 4 * 0x40);
    let nd = u64::from_le_bytes(good[toc(8)..toc(16)].try_into().unwrap()) as usize;
    let files = dirs + 0x18 * nd;
    let check = |why: &str, rehash: bool, change: &dyn Fn(&mut Vec<u8>)| {
        let mut b = Built { bytes: good.clone() };
        change(&mut b.bytes);
        if rehash {
            b.rehash();
        }
        let e = open_at(&t.0, &b.bytes, "", limits(&t.0)).err().unwrap_or_else(|| panic!("{why}: opened"));
        assert!(e.why.contains(why), "expected {why}, got {}", e.why);
    };
    check("magic", false, &|b| b[0] = b'X');
    check("copied in part", false, &|b| b.truncate(b.len() - 1));
    check("superblock flags", false, &|b| b[0x4c] = 1);
    check("SHA-256", false, &|b| b[toc(0x40)] ^= 1);
    check("TOC header", true, &|b| b[toc(0)] = 0);
    check("counts", true, &|b| b[toc(8)..toc(16)].fill(0xff));
    check("regions", true, &|b| b[toc(0x20)..toc(0x28)].fill(0xff));
    check("children are out of range", true, &|b| {
        for d in 0..nd {
            b[dirs + 0x18 * d + 12..dirs + 0x18 * d + 16].copy_from_slice(&9999u32.to_le_bytes());
        }
    });
    let all_files = |at: usize, v: &'static [u8]| {
        move |b: &mut Vec<u8>| {
            let nf = u64::from_le_bytes(b[0x80 + 0x10..0x80 + 0x18].try_into().unwrap()) as usize;
            for f in 0..nf {
                b[files + 0x50 * f + at..files + 0x50 * f + at + v.len()].copy_from_slice(v);
            }
        }
    };
    check("name is out of range", true, &all_files(4, &[0, 0, 0, 0]));
    check("unknown codec", true, &all_files(0x40, &[7]));
    check("out of bounds", true, &all_files(0x10, &[0, 0, 0, 0, 1]));
    check("romfs_dir", true, &|b| {
        for p in 0..4 {
            b[toc(0x30 + 0x40 * p + 0x10)..toc(0x30 + 0x40 * p + 0x14)].copy_from_slice(&500u32.to_le_bytes());
        }
    });
    // names that would leave the folder, and names out of order
    let pool = toc(u64::from_le_bytes(good[toc(0x18)..toc(0x20)].try_into().unwrap()) as usize);
    let at = |name: &[u8]| pool + good[pool..].windows(name.len()).position(|w| w == name).unwrap();
    let deep = at(b"deep.bin");
    check("plain file name", true, &|b| b[deep] = b'/');
    let v = at(b"emptyv.txt");
    check("sorted", true, &|b| b[v] = b'z');
    assert!(open_at(&t.0, &good, "", limits(&t.0)).is_ok());
}

#[test]
fn compressed_files_are_cached_within_the_budget() {
    let t = TempDir::new("nupz");
    let big = "x".repeat(300_000);
    let b = build(&[Package { tid: APP, version: 0, kind: 0, files: vec![("a", big.clone().into_bytes(), true), ("b", big.clone().into_bytes(), true)] }]);
    let i = open_at(&t.0, &b.bytes, "", Limits { cache: 400_000, disk_min: 0, tmp: t.0.clone() }).unwrap();
    let get = |p: &str| match i.source(i.find(p.as_bytes()).unwrap()).unwrap() {
        Source::Memory(m) => m,
        Source::Extent { .. } => panic!(),
    };
    let a = get("a");
    let b1 = get("b");
    // both held: over the budget, neither given up
    assert!(Arc::ptr_eq(&a, &get("a")));
    assert!(Arc::ptr_eq(&b1, &get("b")));
    let weak = Arc::downgrade(&a);
    drop(a);
    i.trim();
    assert!(weak.upgrade().is_none(), "the one nothing holds goes");
    assert!(Arc::ptr_eq(&b1, &get("b")));
    assert_eq!(&get("a")[..], big.as_bytes());

    // the large-file path: a mapped temporary file
    let i = open_at(&t.0, &b.bytes, "", Limits { cache: 0, disk_min: 1000, tmp: t.0.clone() }).unwrap();
    let k = i.find(b"a").unwrap();
    let Source::Memory(m) = i.source(k).unwrap() else { panic!() };
    assert!(matches!(*m, cache::Buf::Map { .. }));
    assert_eq!(&m[..], big.as_bytes());
    assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 1, "the temporary file is unlinked");
    // no temporary folder: memory
    let i = open_at(&t.0, &b.bytes, "", Limits { cache: 0, disk_min: 1000, tmp: t.0.join("none") }).unwrap();
    let Source::Memory(m) = i.source(k).unwrap() else { panic!() };
    assert!(matches!(*m, cache::Buf::Heap(_)));
    // a frame that is not one
    let mut broken = b.bytes.clone();
    let at = broken.windows(4).position(|w| w == [0x28, 0xb5, 0x2f, 0xfd]).unwrap();
    broken[at] = 0;
    let i = open_at(&t.0, &broken, "", limits(&t.0)).unwrap();
    assert!(i.source(i.find(b"a").unwrap()).is_err());
}
