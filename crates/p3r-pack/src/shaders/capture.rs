//! The shaders the running game saved because its libraries lack them: `<key>.ctl` (the control section)
//! and `<key>.code` (the code area) in one folder. Their facts come from the control section
//! (`facts::of_control`); they have no pairs.

use super::record::{self, is_nvn2};
use super::{Shader, Stage};
use crate::input::{Error, Result};
use crate::report;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// What the host saves of an NVN2 control section; an older host saved less, without the stage byte.
const CTL: usize = 0xd8;
const FILE_MAX: u64 = 16 << 20;

fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut b = Vec::new();
    std::fs::File::open(path)?.take(FILE_MAX + 1).read_to_end(&mut b)?;
    if b.len() as u64 > FILE_MAX {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(b)
}

/// Compute, task and mesh by the control section's stage byte, else by the SPH at the code area's start.
fn stage_of(ctl: &[u8], code: &[u8]) -> std::result::Result<Stage, &'static str> {
    match ctl[0x56] {
        5 => return Ok(Stage::Compute),
        6 | 7 => return Err("a task or mesh shader, which this game does not have"),
        _ => {}
    }
    let word = record::u32_at(code, 0).ok_or("no stage")?;
    match (word >> 10 & 0xf, word & 0x1f) {
        (0, 1) | (1, _) => Ok(Stage::Vertex),
        (2, _) => Ok(Stage::Hull),
        (3, _) => Ok(Stage::Domain),
        (4, _) => Ok(Stage::Geometry),
        (5, _) => Ok(Stage::Pixel),
        _ => Err("no stage"),
    }
}

/// One saved shader, or why it is left out.
fn take(key: &str, mut ctl: Vec<u8>, code: Vec<u8>) -> std::result::Result<Shader, &'static str> {
    if !is_nvn2(&ctl) {
        return Err("no NVN2 control section");
    }
    ctl.truncate(CTL);
    if ctl.len() < CTL {
        return Err("an NVN2 control section of less than 0xd8 bytes");
    }
    let stage = stage_of(&ctl, &code)?;
    if record::check(&ctl, &code).is_err() {
        return Err("control +0x44 does not match the code area length");
    }
    if record::key(&ctl, &code).ok().as_deref() != Some(key) {
        return Err("bytes that do not hash to the file name");
    }
    Ok(Shader { key: key.to_string(), stage, ctl, code })
}

/// Every usable saved shader of `dir`, in the order of their keys; none when the folder is not there.
pub fn load_captures(dir: &Path) -> Result<Vec<Shader>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(Error(format!("cannot list {}: {e}", dir.display()))),
    };
    let mut names = Vec::new();
    for entry in entries {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if let Some(key) = name.strip_suffix(".code")
            && dir.join(format!("{key}.ctl")).is_file()
        {
            names.push(key.to_string());
        }
    }
    names.sort();
    let mut out = Vec::new();
    let mut left_out: BTreeMap<&str, usize> = BTreeMap::new();
    for key in &names {
        let file = |ext: &str| read(&dir.join(format!("{key}.{ext}")));
        let shader = match (file("ctl"), file("code")) {
            (Ok(ctl), Ok(code)) => take(key, ctl, code),
            _ => Err("a file that could not be read"),
        };
        match shader {
            Ok(s) => out.push(s),
            Err(why) => *left_out.entry(why).or_default() += 1,
        }
    }
    if !names.is_empty() {
        report::line(&format!("/nvn_shdump: {} of {} saved shaders taken", out.len(), names.len()));
        for (why, n) in left_out {
            report::line(&format!("[RED] /nvn_shdump: {n} with {why}, left out"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::TempDir;
    use crate::shaders::record::testing::ctl;

    #[test]
    fn saved_shaders_are_taken_or_left_out() {
        let dir = TempDir::new("capture");
        let save = |name: &str, c: &[u8], code: &[u8]| {
            std::fs::write(dir.0.join(format!("{name}.ctl")), c).unwrap();
            std::fs::write(dir.0.join(format!("{name}.code")), code).unwrap();
        };
        let mut code = vec![0; 64];
        code[..4].copy_from_slice(&(5u32 << 10).to_le_bytes());
        let c = ctl(0x200, 64);
        let good = record::key(&c, &code).unwrap();
        save(&good, &c, &code);
        save("0000000000000000", &c, &code);
        save("short", &c[..0x60], &code);
        std::fs::write(dir.0.join("alone.code"), &code).unwrap();
        let got = load_captures(&dir.0).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].stage, got[0].ctl.len(), &got[0].key), (Stage::Pixel, CTL, &good));
        assert!(load_captures(&dir.0.join("none")).unwrap().is_empty());
    }
}
