//! `compare_b`: dump B of this crate's emitters against the oracle's, for one shader (`P3R_ORACLE`).
//!
//! A shader that stops at an emitter that is not ported (or at any other error) is compared up to that instruction's comment: what
//! the C# inserts in front of it afterwards (the shadow copies of a deferred write) is not there yet.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use p3r_shader::accessor::{Accessor, translation_flags};
use p3r_shader::ast::ShaderProperties;
use p3r_shader::decode::{DecodedProgram, InstEmitter, decode_shader};
use p3r_shader::dump::Dump;
use p3r_shader::emit::{TranslatorContext, emit_shader};
use p3r_shader::ir::Ir;
use p3r_shader::ir::dump::{Code, save};
use p3r_shader::job::Job;
use p3r_shader::resources::ResourceManager;
use p3r_shader::types::{FeatureFlags, ShaderStage};

pub fn oracle() -> Option<PathBuf> {
    let root = std::env::var_os("P3R_ORACLE").map(PathBuf::from);
    if root.is_none() {
        eprintln!("P3R_ORACLE is unset: skipped");
    }
    root
}

pub fn load(job_file: &Path, code_dir: &Path) -> (Job, Vec<u8>) {
    let text = std::fs::read_to_string(job_file).unwrap();
    let job = Job::parse_file(&text).unwrap().remove(0);
    let code = std::fs::read(code_dir.join(&job.code)).unwrap();
    (job, code)
}

pub struct Emitted {
    pub text: String,
    /// The error that ended the emission.
    pub error: Option<String>,
    pub program: DecodedProgram,
    /// The addresses of the instructions left out (`skip_unsupported`).
    pub skipped: Vec<u64>,
}

pub fn emit_b(job: &Job, code: &[u8], skip: bool) -> std::result::Result<Emitted, String> {
    let accessor = Accessor::new(job, code);
    let flags = translation_flags(job);
    let shader = decode_shader(&accessor, flags).map_err(|e| e.0)?;
    let mut program = shader.program;
    let stage = shader.definitions.stage;
    let used = program.used_features;
    // `TranslatorContext.CreateResourceManager`: the sizes do not change a memory's id.
    let mut resources = ResourceManager::new(stage, &accessor, None);
    resources.set_current_local_memory(0, used.has_flag(FeatureFlags::LocalMemory));
    if stage == ShaderStage::Compute {
        resources.set_current_shared_memory(0, used.has_flag(FeatureFlags::SharedMemory));
    }
    let mut tc = TranslatorContext::new(&accessor, flags, shader.definitions);
    tc.skip_unsupported = skip;
    let mut ir = Ir::default();
    let mut functions = Vec::new();
    let result = emit_shader(
        &mut tc,
        &mut ir,
        &mut resources,
        &mut program,
        true,
        &mut functions,
    );
    let dump = save(
        &ir,
        &Code::Linear(functions),
        program.used_features,
        program.clip_distances_written,
        &ShaderProperties::default(),
    );
    Ok(Emitted {
        text: Dump::Emitted(dump).write(),
        error: result.err().map(|e| e.0),
        program,
        skipped: tc.skipped,
    })
}

#[derive(Debug)]
#[allow(dead_code)] // `ours` and `theirs` are read through `Debug`.
pub struct Difference {
    /// 1-based, among the compared records.
    pub record: usize,
    /// The emitter of the instruction the record belongs to; `None` before the first instruction.
    pub emitter: Option<InstEmitter>,
    pub ours: String,
    pub theirs: String,
}

#[derive(Debug)]
pub struct Outcome {
    pub error: Option<String>,
    pub records: usize,
    pub difference: Option<Difference>,
}

fn records(text: &str, locals: bool) -> Vec<&str> {
    text.lines()
        .filter(|l| {
            let kind = l.split(' ').next().unwrap_or("");
            matches!(kind, "feat" | "func" | "op" | "tex" | "comment")
                || (locals && kind == "local")
        })
        .collect()
}

fn address_of(comment: &str) -> Option<u64> {
    let at = comment.find("\"0x")? + 3;
    u64::from_str_radix(comment.get(at..)?.split(':').next()?, 16).ok()
}

fn emitter_at(program: &DecodedProgram, comment: &str) -> Option<InstEmitter> {
    let address = address_of(comment)?;
    program
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.op_codes)
        .find(|op| op.address == address)?
        .emitter
}

pub fn compare(job: &Job, code: &[u8], expected: &str) -> std::result::Result<Outcome, String> {
    let emitted = emit_b(job, code, false)?;
    let complete = emitted.error.is_none();
    let mut ours = records(&emitted.text, complete);
    let theirs = records(expected, complete);
    if !complete {
        let end = ours
            .iter()
            .rposition(|l| l.starts_with("comment "))
            .map_or(0, |i| i + 1);
        ours.truncate(end);
    }
    let first = (0..ours.len())
        .find(|&i| theirs.get(i) != Some(&ours[i]))
        .or_else(|| (complete && theirs.len() != ours.len()).then_some(ours.len()));
    let difference = first.map(|i| Difference {
        record: i + 1,
        emitter: ours[..i.min(ours.len())]
            .iter()
            .rev()
            .find(|l| l.starts_with("comment "))
            .and_then(|c| emitter_at(&emitted.program, c)),
        ours: ours.get(i).copied().unwrap_or("<end>").to_string(),
        theirs: theirs.get(i).copied().unwrap_or("<end>").to_string(),
    });
    Ok(Outcome {
        error: emitted.error,
        records: ours.len(),
        difference,
    })
}

/// The shader `corpus/<key>`.
pub fn compare_b(root: &Path, key: &str) -> std::result::Result<Outcome, String> {
    let dir = root.join("corpus").join(key);
    let (job, code) = load(&dir.join("job.json"), &dir);
    let expected = std::fs::read_to_string(dir.join("dump-b.txt")).map_err(|e| e.to_string())?;
    compare(&job, &code, &expected)
}

/// The module of `emit/` an emitter's function is in.
pub fn module_of(emitter: InstEmitter) -> &'static str {
    use InstEmitter as E;
    match emitter {
        E::ANop | E::ARedux | E::AStageMemory => "common",
        E::ABra | E::ABrx | E::ACall | E::AExit | E::AKill | E::ARet => "ampere_flow",
        E::AF2fp
        | E::AF2i
        | E::AFadd
        | E::AFfma
        | E::AFmnmx
        | E::AFmul
        | E::AFrnd
        | E::AFsel
        | E::AFset
        | E::AFsetp
        | E::AHadd2
        | E::AHsetp2
        | E::AI2f
        | E::AI2fp
        | E::AMufu => "float",
        E::AAld
        | E::AAst
        | E::AAtomg
        | E::AAtoms
        | E::AIpa
        | E::ALdLocalShared
        | E::ALdg
        | E::ALepc
        | E::AOut
        | E::AStLocalShared
        | E::AStg => "mem",
        E::ABar | E::ASuatom | E::ASured | E::ASurface | E::ATex | E::ATxq => "tex",
        E::ABrev
        | E::ACs2r
        | E::AFlo
        | E::AFswzadd
        | E::AIabs
        | E::AIadd3
        | E::AImad
        | E::AImadHi
        | E::AImadWide
        | E::AImnmx
        | E::AIsetp
        | E::ALdc
        | E::ALea
        | E::ALop3
        | E::AMov
        | E::AP2r
        | E::APixelCovered
        | E::APlop3
        | E::APopc
        | E::APrmt
        | E::AR2p
        | E::AR2ur
        | E::AS2r
        | E::ASel
        | E::AShf
        | E::AShfl
        | E::AUMov
        | E::AUldc
        | E::AVote => "int",
        _ => "unused",
    }
}

/// One instruction's operations: its comment (empty before the first one) and the op records up to the next.
fn segments(text: &str) -> Vec<(&str, Vec<&str>)> {
    let mut all = vec![("", Vec::new())];
    for line in text.lines() {
        if line.starts_with("comment ") {
            all.push((line.splitn(3, ' ').nth(2).unwrap_or(""), Vec::new()));
        } else if line.starts_with("op ") || line.starts_with("tex ") {
            all.last_mut().unwrap().1.push(line);
        }
    }
    all
}

/// Without operation numbers, and with locals, labels and shadow registers numbered within the lines.
fn normalized(lines: &[&str]) -> Vec<String> {
    let mut numbers: HashMap<String, usize> = HashMap::new();
    lines
        .iter()
        .map(|line| {
            let mut out = String::new();
            for (i, word) in line.split(' ').enumerate() {
                if i == 1 {
                    continue;
                }
                for part in word.split_inclusive(['[', ']', ',', ':']) {
                    let core = part.trim_end_matches(['[', ']', ',', ':']);
                    let numbered = core.len() > 1
                        && core.starts_with(['L', 'B', 's'])
                        && core[1..].bytes().all(|b| b.is_ascii_digit());
                    if numbered {
                        let next = numbers.len();
                        let n = *numbers.entry(core.to_string()).or_insert(next);
                        out += &format!("{}{n}{}", &core[..1], &part[core.len()..]);
                    } else {
                        out += part;
                    }
                }
                out.push(' ');
            }
            out
        })
        .collect()
}

/// A copy of a shadow to a register: what a commit of a deferred write is made of.
fn is_commit(line: &str) -> bool {
    let mut words = line.split(' ').rev();
    let (source, dest) = (words.next(), words.next());
    line.contains(" Copy ")
        && source.is_some_and(|w| w.starts_with("[s"))
        && dest.is_some_and(|w| !w.starts_with("[s"))
}

/// Without the commits of deferred writes (a left out instruction's are missing) and without constant buffer binding numbers past the
/// support buffer's (a left out instruction takes none).
fn loosened<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut kept = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if i + 3 < lines.len()
            && lines[i].contains("CompareNotEqual")
            && lines[i + 1].contains("BranchIfFalse")
            && is_commit(lines[i + 2])
            && lines[i + 3].contains("MarkLabel")
        {
            i += 4;
            continue;
        }
        if !is_commit(lines[i]) {
            kept.push(lines[i]);
        }
        i += 1;
    }
    kept
}

fn without_bindings(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|mut line| {
            if line.contains("Load ConstantBuffer")
                && let Some(at) = line.rfind("[#")
                && !line[at..].starts_with("[#0,")
                && let Some(comma) = line[at..].find(',')
            {
                line.replace_range(at..at + comma, "[#b");
            }
            line
        })
        .collect()
}

/// A texture operation's binding (the fourth word from the end): left out instructions take none, and all resources share one
/// counter.
fn without_texture_bindings(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| {
            if !line.starts_with("tex ") {
                return line;
            }
            let mut words: Vec<&str> = line.split_whitespace().collect();
            if let Some(at) = words.len().checked_sub(3) {
                words[at] = "#b";
            }
            words.join(" ")
        })
        .collect()
}

pub struct Segment {
    /// The emitter's name; `<start>` for what comes before the first instruction.
    pub emitter: String,
    /// The first differing line, ours and theirs.
    pub difference: Option<(String, String)>,
}

/// Every ported instruction of one shader by itself, the instructions that are not ported left out: use this to prove an emitter
/// while others are missing. Not compared: the locals' lines, constant buffer bindings, and, where lines differ, deferred commits.
pub fn compare_segments(
    job: &Job,
    code: &[u8],
    expected: &str,
) -> std::result::Result<Vec<Segment>, String> {
    let emitted = emit_b(job, code, true)?;
    let ours = segments(&emitted.text);
    let theirs = segments(expected);
    if emitted.error.is_none() && ours.len() != theirs.len() {
        return Err("another number of instructions".to_string());
    }
    let mut all = Vec::new();
    for (i, ((comment, a), (their_comment, b))) in ours.iter().zip(&theirs).enumerate() {
        if comment != their_comment {
            return Err(format!("instruction {i}: the comments differ"));
        }
        // The last instruction of an emission that failed is incomplete.
        if emitted.error.is_some() && i + 1 == ours.len() {
            break;
        }
        let emitter = if i == 0 {
            "<start>".to_string()
        } else {
            let line = format!("\"{comment}");
            if address_of(&line).is_some_and(|at| emitted.skipped.contains(&at)) {
                continue;
            }
            emitter_at(&emitted.program, &line).map_or("none".into(), |e| e.name().to_string())
        };
        let strict = |lines: &[&str]| {
            let lines = without_bindings(normalized(lines));
            if emitted.skipped.is_empty() {
                lines
            } else {
                without_texture_bindings(lines)
            }
        };
        let mut difference = None;
        if strict(a) != strict(b) {
            let (a, b) = (strict(&loosened(a)), strict(&loosened(b)));
            difference = (0..a.len().max(b.len()))
                .find(|&k| a.get(k) != b.get(k))
                .map(|k| {
                    let at = |v: &[String]| v.get(k).cloned().unwrap_or_else(|| "<end>".into());
                    (at(&a), at(&b))
                });
        }
        all.push(Segment {
            emitter,
            difference,
        });
    }
    Ok(all)
}
