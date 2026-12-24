//! The files a start needs made from the shipped profile and the game file: the shader pair lists the host
//! reads and the links to the game file's add-ons.

use crate::facts::Facts;
use crate::game;
use p3r_pack::nup;
use std::collections::HashSet;
use std::path::Path;

const ADDON: u8 = 2;
const ID_NUMBER: u64 = 0x00ff_ffff_ffff_ffff;

fn hex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16);
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_bytes().chunks(2).map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8)).collect()
}

/// 16 bytes a pair of shader keys, each pair once.
pub fn pairs(tables: &[String]) -> Vec<u8> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for line in tables.iter().flat_map(|t| t.lines()).filter(|l| !l.starts_with('#')) {
        let mut cells = line.split_whitespace();
        let (Some(a), Some(b)) = (cells.next(), cells.next()) else { continue };
        let key = |s: &str| (s.len() == 16).then(|| hex(s)).flatten();
        let (Some(x), Some(y)) = (key(a), key(b)) else { continue };
        if seen.insert((a.to_string(), b.to_string())) {
            out.extend(x);
            out.extend(y);
        }
    }
    out
}

/// The host's pipeline key (`pso_skey`) as the 64-bit build lays it out; a row written before its last two
/// fields is 8 bytes shorter.
const SKEY: usize = 440;
const NAME: usize = 24;
const FS: usize = 24;
const VS_STAGE: usize = 48;
const FS_STAGE: usize = 49;
const FZ: usize = 51;
const SAMPLES: usize = 88 + 56;
const A2C: usize = 88 + 68;

/// A shader's name in a pipeline key: 16 hex digits and `_b`, zeros after.
fn shader(field: &[u8]) -> Option<Vec<u8>> {
    let ok = &field[16..18] == b"_b" && field[18..].iter().all(|&b| b == 0);
    ok.then(|| hex(std::str::from_utf8(&field[..16]).ok()?)).flatten()
}

/// 64 bytes a pipeline to make early, each once.
pub fn manifest(table: &str) -> Vec<u8> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for line in table.lines() {
        let mut cells = line.split_whitespace();
        let (Some("R"), Some(key)) = (cells.next(), cells.next()) else { continue };
        let Some(k) = hex(key).filter(|k| k.len() == SKEY || k.len() == SKEY - 8) else {
            continue;
        };
        if k[FZ] != 0 || k[VS_STAGE] != 0 {
            continue;
        }
        let Some(vs) = shader(&k[..NAME]) else { continue };
        let fs = if k[FS] == 0 { None } else { shader(&k[FS..FS + NAME]).filter(|_| k[FS_STAGE] == 1) };
        if k[FS] != 0 && fs.is_none() {
            continue;
        }
        let word = |at: usize| u32::from_le_bytes([k[at], k[at + 1], k[at + 2], k[at + 3]]);
        let mut record = [0u8; 64];
        record[..8].copy_from_slice(&vs);
        if let Some(fs) = &fs {
            record[8..16].copy_from_slice(fs);
        }
        record[48] = 1 + u8::from(fs.is_some());
        record[51] = u8::from(word(A2C) != 0);
        record[52] = match word(SAMPLES) {
            0 | 256.. => 1,
            n => n as u8,
        };
        if seen.insert(record) {
            out.extend(record);
        }
    }
    out
}

/// Written whole and only when it differs. None when there is nothing to write or it cannot be.
fn keep(file: &Path, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if !std::fs::read(file).is_ok_and(|old| old == bytes) {
        let part = file.with_extension(format!("part{}", std::process::id()));
        if let Err(e) = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, file)) {
            log!("cannot write {}: {e}", file.display());
            return None;
        }
    }
    Some(file.to_string_lossy().into_owned())
}

/// An add-on's index for the host: related to the game's ID without its program index.
fn addon_index(title: u64) -> Option<u64> {
    let app = u64::from_str_radix(game::TITLE_ID, 16).ok()? & ID_NUMBER & !0xff;
    (title & ID_NUMBER).checked_sub(app + 0x1000).filter(|i| (1..=2000).contains(i))
}

/// `<index>.nup` links in `dir` to the game file, one for each add-on it holds; old links are removed.
fn link_addons(dir: &Path, spec: &str) -> Result<usize, String> {
    let fail = |e: std::io::Error| format!("add-ons: {}: {e}", dir.display());
    std::fs::create_dir_all(dir).map_err(fail)?;
    for entry in std::fs::read_dir(dir).map_err(fail)?.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_symlink()) {
            std::fs::remove_file(entry.path()).map_err(fail)?;
        }
    }
    let (file, _) = nup::split_spec(spec.as_bytes()).ok_or("add-ons: the game file is no .nup")?;
    let mut indexes: Vec<u64> = nup::packages(file)
        .map_err(|e| format!("add-ons: {}", e.why))?
        .iter()
        .filter(|p| p.kind == ADDON && p.romfs)
        .filter_map(|p| addon_index(p.title_id))
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    let target = String::from_utf8_lossy(file).into_owned();
    for i in &indexes {
        std::os::unix::fs::symlink(&target, dir.join(format!("{i}.nup"))).map_err(fail)?;
    }
    Ok(indexes.len())
}

/// Fills the facts the profile folder gives and links the add-ons. The lines are for the run log.
pub fn prepare(f: &mut Facts) -> Vec<String> {
    let mut notes = Vec::new();
    if !f.profile_dir.is_empty() {
        let dir = Path::new(&f.profile_dir);
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        if f.profile_pairs.is_empty() {
            f.profile_pairs = keep(&dir.join("start_pairs.bin"), &pairs(&[read("shader_pairs.tsv"), read("pso_pairs.tsv")])).unwrap_or_default();
        }
        if f.profile_manifest.is_empty() {
            f.profile_manifest = keep(&dir.join("start_manifest.bin"), &manifest(&read("pso_manifest.tsv"))).unwrap_or_default();
        }
    }
    if !f.aoc_dir.is_empty() && !f.romfs.is_empty() {
        match link_addons(Path::new(&f.aoc_dir), &f.romfs) {
            Ok(n) => notes.push(format!("add-ons of the game file: {n}")),
            Err(why) => notes.push(why),
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_is_kept_once_and_a_bad_line_not_at_all() {
        let a = "0011223344556677".to_string();
        let t = format!("# x\n{a} {a} more\n{a}\t{a}\nshort {a}\n");
        assert_eq!(pairs(&[t, format!("{a} {a}\n")]).len(), 16);
    }

    #[test]
    fn a_pipeline_row_becomes_its_record() {
        let mut k = vec![0u8; SKEY];
        k[..18].copy_from_slice(b"00000000000000aa_b");
        k[FS..FS + 18].copy_from_slice(b"00000000000000bb_b");
        k[FS_STAGE] = 1;
        k[SAMPLES] = 4;
        k[A2C] = 1;
        let row = |k: &[u8]| format!("R {}\n", k.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let m = manifest(&(row(&k) + &row(&k) + &row(&k[..SKEY - 8])));
        assert_eq!(m.len(), 64);
        assert_eq!((m[7], m[15], m[48], m[51], m[52]), (0xaa, 0xbb, 2, 1, 4));
        k[FZ] = 1;
        assert!(manifest(&row(&k)).is_empty());
    }

    #[test]
    fn addon_indexes_count_from_the_game() {
        assert_eq!(addon_index(0x0400_91C0_232E_F001), Some(1));
        assert_eq!(addon_index(0x0400_91C0_232E_E000), None);
    }
}
