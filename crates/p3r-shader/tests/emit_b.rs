//! Dump B of the emitters against the oracle (`P3R_ORACLE`, skipped without it).
//!
//! `P3R_KEY=<key> cargo test --offline --release --test emit_b one -- --nocapture` shows one shader.
//! `cargo test --offline --release --test emit_b blocked -- --ignored --nocapture` counts what each module blocks over all shaders.

mod emit_support;

use std::collections::{BTreeMap, BTreeSet};

use emit_support::{compare_b, compare_segments, emit_b, load, module_of, oracle};
use p3r_shader::accessor::{Accessor, translation_flags};
use p3r_shader::decode::decode_shader;

#[test]
fn one() {
    let (Some(root), Ok(key)) = (oracle(), std::env::var("P3R_KEY")) else {
        return;
    };
    let outcome = compare_b(&root, &key).unwrap();
    eprintln!("{outcome:#?}");
    assert!(outcome.difference.is_none());
}

/// All corpus shaders: each is equal up to the end, or up to the first emitter that is not ported.
#[test]
fn corpus_dump_b() {
    let Some(root) = oracle() else { return };
    let mut keys: Vec<String> = std::fs::read_dir(root.join("corpus"))
        .unwrap()
        .filter_map(|e| {
            let path = e.unwrap().path();
            path.join("dump-b.txt")
                .is_file()
                .then(|| path.file_name().unwrap().to_string_lossy().into_owned())
        })
        .collect();
    keys.sort();
    assert!(!keys.is_empty());

    let (mut complete, mut records, mut bad) = (0, 0, Vec::new());
    let mut stops: BTreeMap<String, usize> = BTreeMap::new();
    for key in &keys {
        match compare_b(&root, key) {
            Ok(outcome) => {
                records += outcome.records;
                match &outcome.error {
                    None => complete += 1,
                    Some(e) => *stops.entry(e.clone()).or_default() += 1,
                }
                if let Some(d) = outcome.difference {
                    bad.push(format!("{key}: record {} at {:?}", d.record, d.emitter));
                }
            }
            Err(e) => bad.push(format!("{key}: {e}")),
        }
    }
    eprintln!(
        "dump B: {} shaders, {complete} complete, {records} records compared, {} differ",
        keys.len(),
        bad.len()
    );
    eprintln!("stopped at: {stops:?}");
    assert!(bad.is_empty(), "{}", bad[..bad.len().min(20)].join("\n"));
}

/// Each ported instruction of every corpus shader on its own, whatever else is missing. `P3R_EMITTER=AExit` for one emitter.
#[test]
fn corpus_dump_b_by_instruction() {
    let Some(root) = oracle() else { return };
    let only = std::env::var("P3R_EMITTER").ok();
    let mut tally: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut bad: BTreeMap<String, String> = BTreeMap::new();
    for entry in std::fs::read_dir(root.join("corpus")).unwrap() {
        let dir = entry.unwrap().path();
        let Ok(expected) = std::fs::read_to_string(dir.join("dump-b.txt")) else {
            continue;
        };
        let (job, code) = load(&dir.join("job.json"), &dir);
        let segments =
            compare_segments(&job, &code, &expected).unwrap_or_else(|e| panic!("{}: {e}", job.key));
        for segment in segments {
            if only.as_ref().is_some_and(|o| *o != segment.emitter) {
                continue;
            }
            let count = tally.entry(segment.emitter.clone()).or_default();
            count.0 += 1;
            if let Some((ours, theirs)) = segment.difference {
                count.1 += 1;
                bad.entry(segment.emitter)
                    .or_insert_with(|| format!("{}: ours `{ours}` theirs `{theirs}`", job.key));
            }
        }
    }
    eprintln!("(instructions compared, different): {tally:?}");
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Static counts: the shaders with an instruction of each module, those that need no other stub, and the instructions.
#[test]
#[ignore]
fn blocked() {
    let Some(root) = oracle() else { return };
    let mut paths: Vec<_> = std::fs::read_dir(root.join("all/jobs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let mut shaders: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    let mut failed = 0;
    let mut by_emitter: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for path in &paths {
        let (job, code) = load(path, &root.join("all/code"));
        let accessor = Accessor::new(&job, &code);
        let Ok(shader) = decode_shader(&accessor, translation_flags(&job)) else {
            failed += 1;
            continue;
        };
        let mut used = BTreeSet::new();
        for function in &shader.program.functions {
            if function.is_compiler_generated() {
                continue;
            }
            for op in function.blocks.iter().flat_map(|b| &b.op_codes) {
                let Some(emitter) = op.emitter else { continue };
                let module = module_of(emitter);
                shaders.entry(module).or_default().2 += 1;
                used.insert(module);
            }
        }
        let mut names = BTreeMap::new();
        for function in shader
            .program
            .functions
            .iter()
            .filter(|f| !f.is_compiler_generated())
        {
            for emitter in function
                .blocks
                .iter()
                .flat_map(|b| &b.op_codes)
                .filter_map(|o| o.emitter)
            {
                *names.entry(emitter.name()).or_insert(0) += 1;
            }
        }
        for (name, instructions) in names {
            let entry = by_emitter.entry(name).or_default();
            entry.0 += 1;
            entry.1 += instructions;
        }
        used.remove("common");
        for &module in &used {
            let entry = shaders.entry(module).or_default();
            entry.0 += 1;
            entry.1 += usize::from(used.len() == 1);
        }
    }
    eprintln!("{} jobs, {failed} not decoded", paths.len());
    eprintln!("per emitter (shaders, instructions): {by_emitter:?}");
    for (module, (with, only, instructions)) in shaders {
        eprintln!(
            "{module}: {with} shaders ({only} need no other module), {instructions} instructions"
        );
    }
}

/// Every shader's walk, with the instructions that are not ported left out: no panic and no other error.
#[test]
#[ignore]
fn all_walk() {
    let Some(root) = oracle() else { return };
    // Per error: how many shaders, and one of them.
    let mut errors: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut count = 0;
    for entry in std::fs::read_dir(root.join("all/jobs")).unwrap() {
        let (job, code) = load(&entry.unwrap().path(), &root.join("all/code"));
        count += 1;
        if let Some(e) = emit_b(&job, &code, true).map_or_else(Some, |e| e.error) {
            let kind = e.split(" at 0x").next().unwrap_or("").to_string();
            let entry = errors.entry(kind).or_default();
            entry.0 += 1;
            entry.1 = job.key.clone();
        }
    }
    eprintln!("{count} jobs walked; errors: {errors:?}");
}
