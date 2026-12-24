//! The code step with a made-up rewriter, on the player's own game file when `P3R_GAME` names it (skipped
//! without it). Only dummy files are written.

use p3r_pack::input::dump::Game;
use p3r_pack::pack;
use p3r_pack::profile::Profile;
use std::cell::Cell;
use std::path::Path;

#[test]
fn the_code_step_keeps_whole_modules_and_leaves_no_key_after_a_failure() {
    let Some(path) = std::env::var_os("P3R_GAME") else {
        return;
    };
    let game = Game::open(path.as_encoded_bytes()).unwrap();
    let profile = Profile::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../legacy/dm/games/040091C0232EE000")).unwrap();
    let dir = std::env::temp_dir().join(format!("p3r-code-{}", std::process::id()));
    let (out, plans) = (dir.join("pack"), dir.join("plans"));
    std::fs::create_dir_all(&plans).unwrap();
    for m in ["main", "subsdk0", "sdk"] {
        std::fs::write(plans.join(format!("{m}.plan")), m).unwrap();
    }
    let calls = Cell::new(0);
    let fail_at = Cell::new("subsdk0");
    let rewrite = |name: &str, _: &p3r_pack::input::nso::Module, _: &Path, folder: &Path| {
        calls.set(calls.get() + 1);
        std::fs::write(folder.join(format!("{name}.patched.bin")), b"made up")?;
        if name == fail_at.get() { Err("told to fail".into()) } else { Ok(()) }
    };
    assert!(pack::code(&game, &profile, &out, &plans, &rewrite).is_err());
    assert!(out.join("main.android.key").is_file() && !out.join("subsdk0.android.key").exists());
    assert!(!out.join("subsdk0.patched.bin").exists());
    fail_at.set("");
    calls.set(0);
    pack::code(&game, &profile, &out, &plans, &rewrite).unwrap();
    assert_eq!(calls.get(), 2, "main was kept");
    assert_eq!(std::fs::read_to_string(out.join("sdk.android.key")).unwrap().trim(), pack::module_key("sdk", b"sdk"));
    std::fs::write(plans.join("sdk.plan"), "changed").unwrap();
    calls.set(0);
    pack::code(&game, &profile, &out, &plans, &rewrite).unwrap();
    assert_eq!(calls.get(), 1, "a changed plan");
    std::fs::remove_dir_all(&dir).unwrap();
}
