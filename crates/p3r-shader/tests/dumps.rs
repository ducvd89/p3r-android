//! Round trips over the oracle's corpus (`P3R_ORACLE` = the oracle's work folder). The corpus is game content and stays outside the
//! repository, so the tests pass without doing anything when the variable is unset.

use p3r_shader::dump::Dump;
use p3r_shader::job::{Job, Resources};
use std::path::PathBuf;

fn shaders() -> Vec<PathBuf> {
    let Some(root) = std::env::var_os("P3R_ORACLE") else {
        eprintln!("P3R_ORACLE is unset: skipped");
        return Vec::new();
    };
    let corpus = PathBuf::from(root).join("corpus");
    let Ok(entries) = std::fs::read_dir(&corpus) else {
        eprintln!("no corpus folder: skipped");
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "the corpus folder is empty");
    dirs
}

/// The first line that differs, instead of two whole files.
fn same(written: &str, read: &str, file: &std::path::Path) {
    if written != read {
        let line = written.lines().zip(read.lines()).position(|(a, b)| a != b);
        let at = line.unwrap_or_else(|| written.lines().count().min(read.lines().count()));
        panic!("{}: differs at line {}", file.display(), at + 1);
    }
}

#[test]
fn jobs_round_trip() {
    for dir in shaders() {
        let file = dir.join("job.json");
        let text = std::fs::read_to_string(&file).unwrap();
        let jobs = Job::parse_file(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        same(&Job::write_file(&jobs), &text, &file);
    }
}

#[test]
fn resources_round_trip() {
    for dir in shaders() {
        let file = dir.join("res.json");
        // A shader that fails to translate has none.
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let res = Resources::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        same(&res.write(), &text, &file);
    }
}

#[test]
fn dumps_round_trip() {
    let mut seen = [0usize; 4];
    let dirs = shaders();
    for dir in &dirs {
        for (i, which) in ['a', 'b', 'c', 'd'].into_iter().enumerate() {
            let file = dir.join(format!("dump-{which}.txt"));
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let dump = Dump::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            same(&dump.write(), &text, &file);
            seen[i] += 1;
        }
    }
    if !dirs.is_empty() {
        assert!(
            seen.iter().all(|&n| n > dirs.len() / 2),
            "dumps missing: {seen:?} of {}",
            dirs.len()
        );
        eprintln!("round trip: {seen:?} dumps of {} shaders", dirs.len());
    }
}
