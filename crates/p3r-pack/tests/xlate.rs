//! The pack's translator against the original's saved output, on corpus shaders. Skipped without `P3R_ORACLE`.

#![cfg(not(target_os = "android"))]

use p3r_pack::build::library::Translator;
use p3r_pack::build::oracle::Oracle;
use p3r_pack::build::xlate::Xlate;
use p3r_shader::job::Job;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[test]
fn the_translator_gives_what_the_oracle_gives() {
    let Some(root) = std::env::var_os("P3R_ORACLE").map(PathBuf::from) else { return };
    let oracle = Oracle::new(root.clone(), "");
    let mut keys: Vec<_> = std::fs::read_dir(root.join("corpus")).unwrap().map(|e| e.unwrap().path()).collect();
    keys.sort();
    // a few of every stage
    let mut done = BTreeMap::new();
    for dir in keys {
        let Ok(text) = std::fs::read_to_string(dir.join("job.json")) else { continue };
        let text = if text.trim_start().starts_with('[') { text } else { format!("[{text}]") };
        let job = Job::parse_file(&text).unwrap().remove(0);
        // the oracle looks for a job with attributes elsewhere, and two corpus shaders fail in the original
        let count = done.get(&job.stage).copied().unwrap_or(0);
        if count >= 8 || !job.attr.is_empty() || !dir.join("out.spv").is_file() {
            continue;
        }
        let code = std::fs::read(dir.join("code.bin")).unwrap();
        assert!(Xlate.translate(&job, &code) == oracle.translate(&job, &code), "{} differs", job.key);
        done.insert(job.stage, count + 1);
    }
    assert!(done.len() == 4, "stages covered: {done:?}");
}

#[test]
fn a_bad_job_is_an_error() {
    let Some(root) = std::env::var_os("P3R_ORACLE").map(PathBuf::from) else { return };
    let dir = std::fs::read_dir(root.join("corpus")).unwrap().map(|e| e.unwrap().path()).find(|d| d.join("job.json").is_file()).unwrap();
    let text = std::fs::read_to_string(dir.join("job.json")).unwrap();
    let text = if text.trim_start().starts_with('[') { text } else { format!("[{text}]") };
    let job = Job::parse_file(&text).unwrap().remove(0);
    assert!(Xlate.translate(&job, &[1, 2, 3]).is_err());
}
