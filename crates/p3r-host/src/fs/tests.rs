use super::*;
use crate::nup::testing::{Package, RawZstd, TempDir, build};
use crate::save::{Commit, SwapError};

/// Tree operations without a journal: the transaction itself is tested in `save`.
struct Plain;

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            copy(&e.path(), &to.join(e.file_name()))?;
        } else {
            // APFS copies the attributes too
            fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

impl Trees for Plain {
    fn clone_tree(&self, from: &Path, to: &Path) -> Result<(), Errno> {
        copy(from, to).map_err(|e| errno_of(&e))
    }
    fn clone_changed(&self, from: &Path, _base: &Path, to: &Path) -> Result<(), Errno> {
        self.clone_tree(from, to)
    }
    fn update_tree(&self, _from: &Path, _to: &Path) -> Result<(), Errno> {
        Err(libc::ENOSYS)
    }
    fn rename_swap(&self, a: &Path, b: &Path) -> Result<(), SwapError> {
        fs::remove_dir_all(b).and_then(|()| fs::rename(a, b)).map_err(|e| SwapError { errno: errno_of(&e), keep: false })
    }
    fn swap_recover(&self, _b: &Path) {}
}

const APP: u64 = 0x0400_91C0_232E_E000;

fn game(dir: &Path) -> PathBuf {
    let files = vec![
        ("UE4CommandLine.txt", b"../../xrd777/xrd777.uproject".to_vec(), false),
        ("Content/Paks/a.pak", (0..100_000u32).map(|i| (i % 251) as u8).collect(), false),
        ("Content/Paks/b.utoc", b"toc".to_vec(), false),
        ("Content/z.bin", b"compressed bytes".to_vec(), true),
        ("Content/empty", Vec::new(), false),
    ];
    let dlc = Package { tid: APP + 0x1006, version: 0, kind: 2, files: vec![("dlc_6", Vec::new(), false), ("data/x", b"xyz".to_vec(), false)] };
    let p = dir.join("game.nup");
    fs::write(&p, build(&[Package { tid: APP + 0x800, version: 262144, kind: 1, files }, dlc]).bytes).unwrap();
    p
}

struct World {
    fs: Fs,
    t: TempDir,
}

fn world() -> World {
    let t = TempDir::new("fs");
    let nup = game(&t.0);
    fs::create_dir(t.0.join("aoc")).unwrap();
    std::os::unix::fs::symlink(&nup, t.0.join("aoc/6.nup")).unwrap();
    std::os::unix::fs::symlink(&nup, t.0.join("aoc/9.nup")).unwrap();
    let mut spec = nup.into_os_string();
    spec.push(":update/262144/romfs");
    let mut added = OsString::from("/Content/Paks=");
    added.push(t.0.join("added"));
    let config = Config { romfs: Some(spec), temp: Some(t.0.join("temp").into()), aoc: Some(t.0.join("aoc").into()), added: Some(added) };
    World { fs: Fs::new(&Plain, Arc::new(RawZstd), config), t }
}

fn read(fs: &Fs, h: u64, off: i64, len: usize) -> Res<Vec<u8>> {
    let mut b = vec![0; len];
    // SAFETY: `b` has `len` writable bytes.
    let n = unsafe { fs.read(h, off, b.as_mut_ptr(), len, &|_, _| {}) }?;
    b.truncate(n);
    Ok(b)
}

fn read_path(fs: &Fs, path: &str) -> Vec<u8> {
    let h = fs.open(path.as_bytes(), MODE_READ).unwrap();
    let size = fs.file_size(h).unwrap() as usize;
    let b = read(fs, h, 0, size + 10).unwrap();
    assert_eq!(b.len(), size);
    fs.close(h);
    b
}

fn list(fs: &Fs, path: &str, mode: u32) -> Vec<(String, u8, i64)> {
    let d = fs.open_dir(path.as_bytes(), mode).unwrap();
    let mut out = Vec::new();
    loop {
        let mut e = [const { std::mem::MaybeUninit::<DirectoryEntry>::uninit() }; 2];
        let n = fs.read_dir(d, &mut e).unwrap();
        if n == 0 {
            break;
        }
        for e in &e[..n] {
            // SAFETY: the first `n` entries are written.
            let e = unsafe { e.assume_init_ref() };
            let len = e.name.iter().position(|&c| c == 0).unwrap();
            out.push((String::from_utf8_lossy(&e.name[..len]).into_owned(), e.kind, e.size));
        }
    }
    assert_eq!(fs.dir_count(d).unwrap(), out.len() as i64);
    fs.close_dir(d);
    out.sort();
    out
}

fn names_of(v: &[(String, u8, i64)]) -> Vec<&str> {
    v.iter().map(|e| e.0.as_str()).collect()
}

#[test]
fn rom_files_read_back() {
    let w = world();
    let fs = &w.fs;
    fs.mount_rom(b"rom").unwrap();
    assert!(fs.is_mounted(b"rom:/anything") && !fs.is_mounted(b"save:/") && !fs.is_mounted(b"rom"));
    assert_eq!(read_path(fs, "rom:/UE4CommandLine.txt"), b"../../xrd777/xrd777.uproject");
    assert_eq!(read_path(fs, "rom:\\Content\\Paks\\b.utoc"), b"toc");
    assert_eq!(read_path(fs, "rom:/Content/./Paks/../z.bin"), b"compressed bytes");
    assert_eq!(read_path(fs, "rom:/Content/empty"), b"");
    let h = fs.open(b"rom:/Content/Paks/a.pak", MODE_READ).unwrap();
    assert_eq!(fs.file_size(h), Ok(100_000));
    assert_eq!(read(fs, h, 251, 3), Ok(vec![0, 1, 2]));
    // clamped to the file: the next one follows in the container
    assert_eq!(read(fs, h, 99_999, 50).unwrap().len(), 1);
    assert_eq!(read(fs, h, 100_000, 50), Ok(vec![]));
    assert_eq!(read(fs, h, -1, 50), Ok(vec![]));
    std::thread::scope(|s| {
        for t in 0..8 {
            s.spawn(move || {
                for i in 0..200 {
                    let off = (t * 1000 + i * 37) % 99_000;
                    assert_eq!(read(fs, h, off, 64).unwrap(), (off..off + 64).map(|i| (i % 251) as u8).collect::<Vec<_>>());
                }
            });
        }
    });
    assert_eq!(fs.write(h, 0, b"x", 0), Err(FAILED));
    assert_eq!(fs.set_file_size(h, 0), Err(FAILED));
    fs.close(h);
    fs.close(h);
    assert_eq!(read(fs, h, 0, 1), Err(FAILED), "a closed handle");
    assert_eq!(fs.file_size(h), Err(FAILED));
    assert_eq!(read(fs, 0, 0, 1), Err(FAILED), "the null handle is not stdin");
    fs.close(0);
    assert!(fs.stats.read_bytes.load(Relaxed) > 0);
}

#[test]
fn rom_result_codes_and_directories() {
    let w = world();
    let fs = &w.fs;
    fs.mount_rom(b"rom").unwrap();
    assert_eq!(fs.open(b"rom:/nothing", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"rom:/content/z.bin", MODE_READ), Err(PATH_NOT_FOUND), "names are case-sensitive");
    assert_eq!(fs.open(b"rom:/Content", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"rom:/Content/empty/x", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"rom:/../game.nup", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"other:/x", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"noroot", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open(b"rom:/UE4CommandLine.txt", MODE_WRITE), Err(FAILED));
    assert_eq!(fs.create_file(b"rom:/UE4CommandLine.txt", 1), Err(PATH_ALREADY_EXISTS));
    assert_eq!(fs.create_file(b"rom:/new", 1), Err(FAILED));
    assert_eq!(fs.create_dir(b"rom:/Content"), Err(PATH_ALREADY_EXISTS));
    assert_eq!(fs.create_dir(b"rom:/new"), Err(FAILED));
    assert_eq!(fs.delete_file(b"rom:/UE4CommandLine.txt"), Err(FAILED));
    assert_eq!(fs.rename(b"rom:/UE4CommandLine.txt", b"rom:/x"), Err(FAILED));
    assert_eq!(fs.entry_type(b"rom:/"), Ok(ENTRY_DIR));
    assert_eq!(fs.entry_type(b"rom:/Content/empty"), Ok(ENTRY_FILE));
    assert_eq!(fs.entry_type(b"rom:/x"), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open_dir(b"rom:/x", 3), Err(PATH_NOT_FOUND));
    assert_eq!(fs.open_dir(b"rom:/UE4CommandLine.txt", 3), Err(PATH_NOT_FOUND));
    assert_eq!(list(fs, "rom:/Content", 3), [("Paks".into(), ENTRY_DIR, 0), ("empty".into(), ENTRY_FILE, 0), ("z.bin".into(), ENTRY_FILE, 16)]);
    assert_eq!(names_of(&list(fs, "rom:/Content", 1)), ["Paks"]);
    assert_eq!(names_of(&list(fs, "rom:/Content", 2)), ["empty", "z.bin"]);
    assert_eq!(fs.read_dir(0, &mut []), Err(FAILED));
    fs.close_dir(0);
}

#[test]
fn added_files_show_in_their_folder_of_the_rom_only() {
    let w = world();
    let fs = &w.fs;
    let dir = w.t.0.join("added");
    fs::create_dir_all(dir.join("folder")).unwrap();
    for (name, data) in [("x_P.pak", &b"extra"[..]), ("b.utoc", b"not the game's")] {
        fs::write(dir.join(name), data).unwrap();
    }
    fs.mount_rom(b"rom").unwrap();
    let want = [("a.pak", 100_000), ("b.utoc", 3), ("x_P.pak", 5)].map(|(n, s)| (n.to_string(), ENTRY_FILE, s));
    assert_eq!(list(fs, "rom:/Content/Paks", 3), want);
    assert_eq!(list(fs, "rom:/Content/Paks/", 3), want);
    assert_eq!(names_of(&list(fs, "rom:/Content", 3)), ["Paks", "empty", "z.bin"]);
    assert_eq!(read_path(fs, "rom:/Content/Paks/x_P.pak"), b"extra");
    assert_eq!(read_path(fs, "rom:/Content/Paks/b.utoc"), b"toc", "the game's own file stays");
    assert_eq!(fs.entry_type(b"rom:/Content/Paks/x_P.pak"), Ok(ENTRY_FILE));
    for no in [&b"rom:/Content/x_P.pak"[..], b"rom:/x_P.pak", b"rom:/Content/Paks/folder", b"rom:/Content/Paks/../../game.nup"] {
        assert_eq!(fs.entry_type(no), Err(PATH_NOT_FOUND));
    }
    assert!(fs.open(b"rom:/Content/Paks/x_P.pak", MODE_WRITE).is_err());
    assert!(fs.delete_file(b"rom:/Content/Paks/x_P.pak").is_err());
    assert_eq!(fs::read(dir.join("x_P.pak")).unwrap(), b"extra");
}

#[test]
fn mount_names_and_add_on_content() {
    let w = world();
    let fs = &w.fs;
    fs.mount_rom(b"rom").unwrap();
    fs.mount_rom(b"rom").unwrap();
    assert_eq!(fs.mount_aoc(b"rom", 6), Err(MOUNT_NAME_ALREADY_EXISTS));
    let h = fs.open(b"rom:/UE4CommandLine.txt", MODE_READ).unwrap();
    fs.unmount(b"rom", false);
    assert!(fs.is_mounted(b"rom:"), "one mount of two is left");
    fs.unmount(b"rom", false);
    assert!(!fs.is_mounted(b"rom:"));
    assert_eq!(read(fs, h, 0, 2), Ok(b"..".to_vec()), "open files outlive the mount");
    fs.close(h);

    assert!(fs.aoc_usable(6));
    assert!(!fs.aoc_usable(9), "the file holds no add-on 9");
    assert!(!fs.aoc_usable(7));
    assert_eq!(fs.mount_aoc(b"aoc", 7), Err(TARGET_NOT_FOUND));
    assert_eq!(fs.mount_aoc(b"aoc", 9), Err(TARGET_NOT_FOUND));
    fs.mount_aoc(b"aoc", 6).unwrap();
    assert_eq!(read_path(fs, "aoc:/data/x"), b"xyz");
    assert_eq!(names_of(&list(fs, "aoc:/", 3)), ["data", "dlc_6"]);
    // 3 buckets and 2 directories (0x18, 0x18 + "data"), 3 buckets and 2 files (0x20 + "dlc_6" as 8, 0x20 + "x" as 4)
    assert_eq!(fs.aoc_cache_size(6), 12 + 0x18 + 0x1c + 12 + 0x28 + 0x24);
    assert_eq!(fs.aoc_cache_size(7), 0x1000);
    assert_eq!([0, 2, 3, 4, 18, 19, 20, 24, 289].map(buckets), [3, 3, 3, 5, 19, 19, 23, 29, 293]);
}

#[test]
fn plain_folders() {
    let w = world();
    let fs = &w.fs;
    fs.mount_folder(b"temp", &fs.temp_dir()).unwrap();
    fs.create_dir(b"temp:/d").unwrap();
    assert_eq!(fs.create_dir(b"temp:/d"), Err(PATH_ALREADY_EXISTS));
    assert_eq!(fs.create_dir(b"temp:/no/d"), Err(PATH_NOT_FOUND));
    fs.create_file(b"temp:/d/f", 4).unwrap();
    assert_eq!(fs.create_file(b"temp:/d/f", 4), Err(PATH_ALREADY_EXISTS));
    let h = fs.open(b"temp:/d/f", MODE_READ | MODE_WRITE).unwrap();
    assert_eq!(read(fs, h, 0, 9), Ok(vec![0; 4]));
    fs.write(h, 6, b"ab", 0).unwrap();
    assert_eq!(fs.file_size(h), Ok(8));
    fs.set_file_size(h, 7).unwrap();
    assert_eq!(read(fs, h, 5, 9), Ok(b"\0a".to_vec()));
    assert_eq!(fs.set_file_size(h, -1), Err(FAILED));
    fs.close(h);
    assert_eq!(fs.write(h, 0, b"x", 0), Err(FAILED));
    let only_read = fs.open(b"temp:/d/f", MODE_READ).unwrap();
    assert_eq!(fs.write(only_read, 0, b"x", 0), Err(FAILED));
    fs.close(only_read);
    assert_eq!(fs.open(b"temp:/d", MODE_READ), Err(PATH_NOT_FOUND));
    assert_eq!(fs.delete_dir(b"temp:/d"), Err(FAILED), "not empty");
    fs.create_file(b"temp:/g", 0).unwrap();
    assert_eq!(fs.rename(b"temp:/d/f", b"temp:/g"), Err(PATH_ALREADY_EXISTS));
    assert_eq!(fs.rename(b"temp:/none", b"temp:/h"), Err(PATH_NOT_FOUND));
    fs.rename(b"temp:/d/f", b"temp:/d/e").unwrap();
    fs.rename(b"temp:/d", b"temp:/dir").unwrap();
    assert_eq!(list(fs, "temp:/dir", 3), [("e".into(), ENTRY_FILE, 7)]);
    fs.delete_file(b"temp:/g").unwrap();
    assert_eq!(fs.delete_file(b"temp:/g"), Err(PATH_NOT_FOUND));
    assert_eq!(fs.delete_dir_recursively(b"temp:/dir/e"), Err(PATH_NOT_FOUND), "a file is no tree");
    fs.delete_dir_recursively(b"temp:/dir").unwrap();
    assert!(list(fs, "temp:/", 3).is_empty());
    // cache storage
    fs.mount_folder(b"cache", &fs.cache_dir(1)).unwrap();
    assert!(w.t.0.join("temp_cache1").is_dir());
    fs.delete_cache(1);
    assert!(!w.t.0.join("temp_cache1").exists());
}

#[test]
fn names_differing_only_by_case_are_two_entries() {
    let w = world();
    let fs = &w.fs;
    fs.mount_folder(b"temp", &fs.temp_dir()).unwrap();
    fs.create_dir(b"temp:/Data").unwrap();
    fs.create_dir(b"temp:/data").unwrap();
    fs.create_file(b"temp:/data/A", 1).unwrap();
    fs.create_file(b"temp:/data/a", 2).unwrap();
    assert_eq!(list(fs, "temp:/", 3), [("Data".into(), ENTRY_DIR, 0), ("data".into(), ENTRY_DIR, 0)]);
    assert_eq!(list(fs, "temp:/data", 3), [("A".into(), ENTRY_FILE, 1), ("a".into(), ENTRY_FILE, 2)]);
    assert_eq!(list(fs, "temp:/Data", 3), []);
    assert_eq!(fs.entry_type(b"temp:/DATA"), Err(PATH_NOT_FOUND));
    fs.rename(b"temp:/data/a", b"temp:/data/b").unwrap();
    assert_eq!(names_of(&list(fs, "temp:/data", 3)), ["A", "b"]);
}

#[test]
fn a_save_is_written_and_committed() {
    let w = world();
    let fs = &w.fs;
    let dir = w.t.0.join("save");
    assert_eq!(fs.mount_save(b"save", &dir), Ok(true));
    assert!(fs.is_save(b"save:/x") && !fs.is_save(b"temp:/x"));
    fs.create_file(b"save:/s.dat", 0).unwrap();
    let h = fs.open(b"save:/s.dat", MODE_WRITE).unwrap();
    assert!(fs.handle_is_save(h));
    fs.write(h, 0, b"progress", 1).unwrap();
    assert!(!dir.join("s.dat").exists(), "nothing before a commit");
    // a second name for the same save sees the uncommitted files
    assert_eq!(fs.mount_save(b"device", &dir), Ok(true));
    assert_eq!(read_path(fs, "device:/s.dat"), b"progress");
    assert_eq!(fs.commit(b"device", 2), Commit::Done);
    assert_eq!(fs::read(dir.join("s.dat")).unwrap(), b"progress");
    // a failed write: the commit is refused and the work folder made again
    fs.write(h, 0, b"PROGRESS", 3).unwrap();
    assert_eq!(fs.set_file_size(h, -1), Err(FAILED));
    assert_eq!(fs.commit(b"save", 4), Commit::Refused(libc::EINVAL));
    fs.close(h);
    assert_eq!(read_path(fs, "save:/s.dat"), b"progress");
    assert_eq!(fs.commit(b"nothing", 5), Commit::Done);
    // a name keeps its save, and a save cannot take another mount's name
    assert_eq!(fs.mount_folder(b"save", &fs.temp_dir()), Ok(()));
    assert_eq!(read_path(fs, "save:/s.dat"), b"progress");
    fs.mount_folder(b"temp", &fs.temp_dir()).unwrap();
    assert_eq!(fs.mount_save(b"temp", &dir), Err(MOUNT_NAME_ALREADY_EXISTS));
    // one user: the save stays mounted
    fs.unmount(b"save", false);
    assert!(fs.is_mounted(b"save:"));
    fs.unmount(b"save", true);
    assert!(!fs.is_mounted(b"save:"));
    assert_eq!(fs.mount_save(b"save", &dir), Ok(true));
    assert_eq!(read_path(fs, "save:/s.dat"), b"progress");
}

#[test]
fn a_save_without_a_work_folder_is_read_only() {
    let w = world();
    let fs = &w.fs;
    let dir = w.t.0.join("save");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("s.dat"), b"kept").unwrap();
    // a file where the work folder would be
    fs::write(w.t.0.join("save.work"), b"").unwrap();
    assert_eq!(fs.mount_save(b"save", &dir), Ok(false));
    assert_eq!(read_path(fs, "save:/s.dat"), b"kept");
    assert_eq!(fs.open(b"save:/s.dat", MODE_WRITE), Err(FAILED));
    assert_eq!(fs.create_file(b"save:/s.dat", 0), Err(PATH_ALREADY_EXISTS));
    assert_eq!(fs.create_file(b"save:/new", 0), Err(FAILED));
    assert_eq!(fs.delete_file(b"save:/s.dat"), Err(FAILED));
    assert_eq!(fs.commit(b"save", 0), Commit::Done);
    assert!(fs.is_save(b"save:/"));
}

#[test]
fn a_destination_protected_during_a_read_is_prepared_again() {
    let w = world();
    let fs = &w.fs;
    fs.mount_rom(b"rom").unwrap();
    let h = fs.open(b"rom:/Content/Paks/a.pak", MODE_READ).unwrap();
    // SAFETY: a fresh anonymous page, unmapped below.
    let page = unsafe { libc::mmap(std::ptr::null_mut(), 16384, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
    assert_ne!(page, libc::MAP_FAILED);
    let calls = std::cell::Cell::new(0);
    let prepare = |_: *mut u8, _: usize| {
        calls.set(calls.get() + 1);
        if calls.get() == 3 {
            // SAFETY: the page mapped above.
            unsafe { libc::mprotect(page, 16384, libc::PROT_READ | libc::PROT_WRITE) };
        }
    };
    // SAFETY: the page has 16384 bytes, writable from the third call.
    assert_eq!(unsafe { fs.read(h, 0, page.cast(), 100, &prepare) }, Ok(100));
    assert_eq!(calls.get(), 3);
    // never writable: it gives up
    // SAFETY: the page mapped above.
    unsafe { libc::mprotect(page, 16384, libc::PROT_READ) };
    // SAFETY: as above; the read fails.
    assert_eq!(unsafe { fs.read(h, 0, page.cast(), 100, &|_, _| {}) }, Err(FAILED));
    // SAFETY: unmapped once.
    unsafe { libc::munmap(page, 16384) };
}
