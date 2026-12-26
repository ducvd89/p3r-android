//! `dev.p3r.Core` against the library in a real JVM.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn run(command: &mut Command) -> String {
    let out = command.output().expect("cannot start it");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{command:?} failed:\n{text}");
    text
}

/// The newest build of the library under this test's profile folder.
fn library(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let profile = exe
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == if cfg!(debug_assertions) { "debug" } else { "release" }))?;
    let mut folders = vec![profile.to_path_buf()];
    let mut found: Option<(SystemTime, PathBuf)> = None;
    while let Some(dir) = folders.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                folders.push(e.path());
            } else if e.file_name() == *name
                && let Ok(time) = e.metadata().and_then(|m| m.modified())
                && found.as_ref().is_none_or(|f| time > f.0)
            {
                found = Some((time, e.path()));
            }
        }
    }
    found.map(|f| f.1)
}

#[test]
fn every_native_of_core_in_a_jvm() {
    let Some(java_home) = std::env::var_os("JAVA_HOME").map(PathBuf::from) else {
        eprintln!("no JAVA_HOME: not run in a JVM");
        return;
    };
    let name = format!("{}p3rapp{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let library = library(&name).expect("the built library");
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let java = crate_dir.join("../../legacy/android/app/src/main/java/dev/p3r");
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("core-jvm");
    let _ = std::fs::remove_dir_all(&tmp);
    let (classes, work, profile) = (tmp.join("classes"), tmp.join("work"), tmp.join("profile"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&profile).unwrap();
    for table in ["shader_pairs.tsv", "pso_pairs.tsv", "pso_manifest.tsv"] {
        std::fs::copy(crate_dir.join("../../legacy/dm/games/040091C0232EE000").join(table), profile.join(table)).unwrap();
    }
    run(Command::new(java_home.join("bin/javac"))
        .arg("-d")
        .arg(&classes)
        .args([java.join("Core.java"), java.join("Net.java"), java.join("SteamWire.java"), java.join("FolderWire.java"), crate_dir.join("tests/CoreTest.java")]));
    let said = run(Command::new(java_home.join("bin/java"))
        .args(["-Xcheck:jni", "--add-opens", "java.base/java.io=ALL-UNNAMED", "--enable-native-access=ALL-UNNAMED"])
        .arg(format!("-Djava.library.path={}", library.parent().unwrap().display()))
        .arg("-cp")
        .arg(&classes)
        .arg("CoreTest")
        .args([&work, &profile]));
    assert!(said.contains("CoreTest: OK"), "{said}");
    assert!(
        !said.contains("WARNING in native method") && !said.contains("JNI local refs"),
        "CheckJNI complained:\n{said}"
    );
}
