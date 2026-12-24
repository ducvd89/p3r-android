//! A whole Prepare as the app runs it, on the player's own game file: `P3R_GAME=<.nup> P3R_PLANS=<folder>`.
//! Does nothing without them.

use p3rapp::tools;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};

/// Runs a command and returns its exit code and lines.
fn run(args: &[&str]) -> (i32, Vec<String>) {
    let mut ends = [0; 2];
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
    let (read, write) = unsafe { (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1])) };
    let lines = std::thread::spawn(move || BufReader::new(read).lines().map(Result::unwrap).collect());
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = tools::run(&args, write);
    (code, lines.join().unwrap())
}

#[test]
fn the_app_prepares_the_game_from_a_descriptor() {
    let (Ok(game), Ok(plans)) = (std::env::var("P3R_GAME"), std::env::var("P3R_PLANS")) else {
        return;
    };
    let file = File::open(&game).unwrap();
    let fd = file.as_raw_fd().to_string();
    let top = std::env::temp_dir().join(format!("p3r-app-{}", std::process::id()));
    let (pack, work) = (top.join("pack"), top.join("work"));
    std::fs::create_dir_all(&work).unwrap();
    let profile = concat!(env!("CARGO_MANIFEST_DIR"), "/../../legacy/dm/games/040091C0232EE000");
    // the path is only a name here: the file is read through the descriptor
    let name = "/not/there/game.nup";
    let (code, lines) = run(&[
        "prepare",
        name,
        "--fd",
        &fd,
        "--profile",
        profile,
        "--plans",
        &plans,
        "--out",
        pack.to_str().unwrap(),
        "--cache",
        work.to_str().unwrap(),
        "--made-by",
        "app test",
    ]);
    assert_eq!(code, 0, "{:?}", lines.last());
    assert!(lines.iter().any(|l| l.starts_with("progress ")));
    for row in tools::pack_keys(Path::new(&plans)).unwrap().lines() {
        let (module, key) = row.split_once('\t').unwrap();
        assert_eq!(std::fs::read_to_string(pack.join(format!("{module}.android.key"))).unwrap().trim(), key);
        assert!(pack.join(format!("{module}.patched.bin")).is_file());
    }
    let library: Vec<PathBuf> = std::fs::read_dir(pack.join("shaders")).unwrap().map(|e| e.unwrap().path().join("dmsh_vk.lib")).collect();
    assert!(library.len() == 1 && library[0].metadata().unwrap().len() > 20 << 20);
    let (code, lines) = run(&["enemies", pack.to_str().unwrap(), name, "en", "--fd", &fd]);
    assert_eq!((code, lines.last().unwrap().starts_with("enemy table: ")), (0, true), "{lines:?}");
    let (code, lines) = run(&["prepare", "/not/there/game.nup", "--profile", profile, "--plans", &plans, "--out", pack.to_str().unwrap()]);
    assert!(code == 1 && lines.last().unwrap().starts_with("[RED] "));
    std::fs::remove_dir_all(&top).unwrap();
}
