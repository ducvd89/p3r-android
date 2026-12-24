//! The wrapper against a real JVM: `examples/jnitest.rs` loaded by `JniTest.java`.

use std::path::PathBuf;
use std::process::Command;

fn run(command: &mut Command) -> String {
    let out = command.output().expect("cannot start it");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{command:?} failed:\n{text}");
    text
}

#[test]
fn every_method_in_a_jvm() {
    let Some(java_home) = std::env::var_os("JAVA_HOME").map(PathBuf::from) else {
        eprintln!("no JAVA_HOME: not run in a JVM");
        return;
    };
    // CARGO_TARGET_TMPDIR is target/tmp; examples are built into the profile's folder beside it
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let name = format!("{}jnitest{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    let library = tmp.parent().unwrap().join(profile).join("examples").join(name);
    let classes = tmp.join("jnitest-classes");
    run(Command::new(java_home.join("bin/javac"))
        .arg("-d")
        .arg(&classes)
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/JniTest.java")));
    let said = run(Command::new(java_home.join("bin/java"))
        .arg("-Xcheck:jni")
        .arg("-cp")
        .arg(&classes)
        .arg("JniTest")
        .arg(&library));
    assert!(said.contains("JniTest: OK"), "{said}");
    assert!(said.contains("thrown on purpose"), "the exception was not described: {said}");
    assert!(!said.contains("WARNING"), "CheckJNI complained:\n{said}");
}
