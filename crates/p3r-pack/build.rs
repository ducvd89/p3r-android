//! Compiles the zstd decoder in `legacy/dm/third_party/zstd` and links it and the system zlib.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(cmd: &mut Command) {
    let done = cmd.status().unwrap_or_else(|e| panic!("cannot run {cmd:?}: {e}"));
    assert!(done.success(), "{cmd:?} failed");
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let source = manifest.join("../../legacy/dm/third_party/zstd/zstddeclib.c");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let android = env::var("CARGO_CFG_TARGET_OS").unwrap() == "android";
    // a cross build names the target's clang as its linker; llvm-ar lies beside it
    let linker = env::var("RUSTC_LINKER").ok().filter(|_| android);
    let cc = linker.clone().unwrap_or_else(|| "cc".into());
    let ar = linker.as_deref().and_then(|l| Path::new(l).parent()).map_or_else(|| PathBuf::from("ar"), |d| d.join("llvm-ar"));
    let object = out.join("zstddec.o");
    let library = out.join("libp3rzstd.a");
    run(Command::new(&cc).args(["-c", "-O2", "-w", "-fPIC", "-fvisibility=hidden"]).arg(&source).arg("-o").arg(&object));
    let _ = std::fs::remove_file(&library);
    run(Command::new(&ar).arg("rcs").arg(&library).arg(&object));
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=p3rzstd");
    println!("cargo:rustc-link-lib=z");
}
