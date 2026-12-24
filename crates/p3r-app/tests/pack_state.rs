//! `pack_state` against a pack a real Prepare made, then copies of it damaged one way each. The game's files
//! are not in the repository, so it runs only when told where they are:
//! `P3R_PACK=<pack> P3R_NUP=<game.nup> P3R_PLANS=<plans> cargo test --release -p p3r-app --test pack_state -- --nocapture`

use p3rapp::game_file;
use p3rapp::pack_state::{Why, state};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The pack again: the big files linked, the rest copied.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (path, target) = (e.path(), to.join(e.file_name()));
        if path.is_dir() {
            copy(&path, &target);
        } else if e.metadata().unwrap().len() > 100 << 20 {
            std::os::unix::fs::symlink(&path, &target).unwrap();
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

fn change(file: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains(from), "{} has no {from}", file.display());
    std::fs::write(file, text.replacen(from, to, 1)).unwrap();
}

fn patch(file: &Path, at: u64, bytes: &[u8]) {
    use std::os::unix::fs::FileExt;
    std::fs::File::options().write(true).open(file).unwrap().write_all_at(bytes, at).unwrap();
}

#[test]
fn a_prepared_pack_is_ready_and_a_damaged_one_says_why() {
    let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
    let (Some(pack), Some(nup), Some(plans)) = (var("P3R_PACK"), var("P3R_NUP"), var("P3R_PLANS")) else {
        eprintln!("no P3R_PACK, P3R_NUP, P3R_PLANS: not run");
        return;
    };
    let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../legacy/dm/games/040091C0232EE000");
    let name = nup.to_str().unwrap();
    let ask = |dir: &Path, name: &str, fd: i32, plans: &Path| state(dir, name, fd, plans, &profile);
    let why = |dir: &Path| {
        let got = ask(dir, name, -1, &plans);
        println!("    {got:?}");
        got.map(|g| g.0)
    };

    let t = Instant::now();
    assert_eq!(why(&pack), None);
    println!("ready in {:?}", t.elapsed());
    let t = Instant::now();
    assert_eq!(why(&pack), None);
    println!("again in {:?}", t.elapsed());
    // by a descriptor, as the app asks
    let file = std::fs::File::open(&nup).unwrap();
    let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
    assert_eq!(ask(&pack, "content/game.nup", fd, &plans), None);
    let (version, build) = game_file::check("game.nup", fd).unwrap();
    println!("game file: version {version}, build {build}");

    let top = std::env::temp_dir().join(format!("p3r-pack-state-{}", std::process::id()));
    let damaged = |tag: &str| {
        let dir = top.join(tag);
        let _ = std::fs::remove_dir_all(&dir);
        copy(&pack, &dir);
        println!("{tag}:");
        dir
    };
    let lib = "shaders/v-b0bfb3a2e3ba/dmsh_vk.lib";

    assert_eq!(why(&top.join("none")), Some(Why::NoPack));
    let d = damaged("no pack.tsv");
    std::fs::remove_file(d.join("pack.tsv")).unwrap();
    assert_eq!(why(&d), Some(Why::NoPack));
    let d = damaged("another title");
    change(&d.join("pack.tsv"), "040091C0232EE000", "0100000000010000");
    assert_eq!(why(&d), Some(Why::NoPack));
    let d = damaged("a module missing");
    std::fs::remove_file(d.join("subsdk0.patched.bin")).unwrap();
    assert_eq!(why(&d), Some(Why::NoPack));
    let d = damaged("an old key");
    std::fs::write(d.join("main.android.key"), "0\n").unwrap();
    assert_eq!(why(&d), Some(Why::OldCode));
    let d = damaged("another build");
    change(&d.join("pack.tsv"), "main=d6c4", "main=0000");
    assert_eq!(why(&d), Some(Why::OtherBuild));
    let d = damaged("no library");
    std::fs::remove_file(d.join(lib)).unwrap();
    assert_eq!(why(&d), Some(Why::Shaders));
    let d = damaged("another profile's library");
    patch(&d.join(lib), 56, b"000000000000");
    assert_eq!(why(&d), Some(Why::Shaders));
    let d = damaged("a library short of shaders");
    // the entry count: the last hundred entries are gone
    let head = std::fs::read(d.join(lib)).unwrap();
    let count = u32::from_le_bytes(head[72..76].try_into().unwrap());
    patch(&d.join(lib), 72, &(count - 100).to_le_bytes());
    assert_eq!(why(&d), Some(Why::Shaders));
    assert_eq!(why(&d), Some(Why::Shaders), "asked until the library is made again");
    // made again and still short of the same set: taken as it is
    std::thread::sleep(std::time::Duration::from_millis(20));
    patch(&d.join(lib), 72, &(count - 100).to_le_bytes());
    assert_eq!(why(&d), None);
    assert_eq!(why(&d), None);

    println!("the game file:");
    let got = ask(&pack, "/nonexistent/game.nup", -1, &plans).map(|g| g.0);
    assert_eq!(got, Some(Why::BadGame));
    assert_eq!(ask(&pack, "game.zip", -1, &plans).map(|g| g.0), Some(Why::BadGame));
    let not_a_nup = top.join("broken.nup");
    std::fs::write(&not_a_nup, vec![7; 4096]).unwrap();
    assert_eq!(ask(&pack, not_a_nup.to_str().unwrap(), -1, &plans).map(|g| g.0), Some(Why::BadGame));
    // other plans than the pack's
    let other = top.join("plans");
    copy(&plans, &other);
    patch(&other.join("main.plan"), 0, b"#");
    assert_eq!(ask(&pack, name, -1, &other).map(|g| g.0), Some(Why::OldCode));
    std::fs::remove_dir_all(&top).unwrap();
}
