//! `P3R_SHADER_SOURCE_ID`: a digest of the crate's sources, so that `translate::id` changes whenever the translator's output could.

use std::path::{Path, PathBuf};

fn files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).expect("src is readable") {
        let path = entry.expect("src is readable").path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("src");
    let mut paths = Vec::new();
    files(&root, &mut paths);
    paths.sort();
    // FNV-1a over every file's name and bytes.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes.iter().chain(&[0]) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for path in paths {
        feed(path.strip_prefix(&root).expect("under src").to_string_lossy().as_bytes());
        feed(&std::fs::read(&path).expect("src is readable"));
    }
    println!("cargo:rustc-env=P3R_SHADER_SOURCE_ID={hash:016x}");
    println!("cargo:rerun-if-changed=src");
}
