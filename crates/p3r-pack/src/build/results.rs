//! One shader's result on disk, `<key>.r`: "DMVKRES1", the head's length, a JSON head, the stored modules.
//! A killed build goes on from these. The app reads the head's "st", "key" and "err" (`ShaderResults`).

use crate::input::{Error, Result};
use p3r_shader::library::json::{self, Value};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"DMVKRES1";
const HEAD_MAX: usize = 16 << 20;
pub const OK: &str = "ok";

/// What a result was made by and from. A result of another one is made again.
#[derive(Clone, Debug, PartialEq)]
pub struct Stamp {
    pub vk: String,
    pub inputs: String,
    pub translator: String,
    pub raw: bool,
    pub validator: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoredModule {
    pub variant: u32,
    pub size: u32,
    pub stored: u32,
    pub codec: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub key: String,
    pub stage: String,
    /// `OK`, "translation failed", "reflection failed" or "spirv-val failed".
    pub st: String,
    pub err: String,
    /// The manifest's hash of the entry (of the modules before compression).
    pub hash: String,
    /// A pixel shader: the input locations it reads, for its vertex shaders.
    pub ps_inputs: Option<BTreeSet<u32>>,
    pub entry: Vec<u8>,
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    pub modules: Vec<StoredModule>,
}

impl Record {
    pub fn ok(&self) -> bool {
        self.st == OK
    }
}

fn text(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn head(r: &Record, s: &Stamp) -> String {
    let mut j = String::from("{");
    for (name, value) in [
        ("st", &r.st),
        ("key", &r.key),
        ("err", &r.err),
        ("stage", &r.stage),
        ("vk", &s.vk),
        ("inputs", &s.inputs),
        ("xl", &s.translator),
        ("val", &s.validator),
        ("hash", &r.hash),
    ] {
        let _ = write!(j, "\"{name}\":");
        text(&mut j, value);
        j.push(',');
    }
    let _ = write!(j, "\"raw\":{},\"ps_inputs\":", s.raw);
    match &r.ps_inputs {
        None => j.push_str("null"),
        Some(p) => {
            let list: Vec<String> = p.iter().map(u32::to_string).collect();
            let _ = write!(j, "[{}]", list.join(","));
        }
    }
    let _ = write!(j, ",\"entry\":\"{}\",\"binds\":\"{}\",\"c1\":\"{}\",\"modules\":[", hex(&r.entry), hex(&r.binds), hex(&r.c1));
    for (i, m) in r.modules.iter().enumerate() {
        let _ = write!(j, "{}[{},{},{},{}]", if i == 0 { "" } else { "," }, m.variant, m.size, m.stored, m.codec);
    }
    j.push_str("]}");
    j
}

pub fn path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.r"))
}

/// Writes the result under a temporary name, which `commit` gives its own. `data` are the modules' bytes.
pub fn write_tmp(dir: &Path, r: &Record, stamp: &Stamp, data: &[Vec<u8>]) -> Result<PathBuf> {
    let tmp = dir.join(format!("{}.r.{}.tmp", r.key, std::process::id()));
    let fail = |e: std::io::Error| Error(format!("cannot write the result of shader {}: {e}", r.key));
    let j = head(r, stamp);
    let mut f = std::fs::File::create(&tmp).map_err(fail)?;
    f.write_all(MAGIC).map_err(fail)?;
    f.write_all(&(j.len() as u32).to_le_bytes()).map_err(fail)?;
    f.write_all(j.as_bytes()).map_err(fail)?;
    for d in data {
        f.write_all(d).map_err(fail)?;
    }
    Ok(tmp)
}

/// Brings the written files to storage with one flush for all of them, then renames them: a build that is
/// killed leaves a whole file or none, and a file the storage cut short is seen by its length.
pub fn commit(dir: &Path, written: &[(PathBuf, String)]) -> Result<()> {
    if written.is_empty() {
        return Ok(());
    }
    // SAFETY: sync takes nothing and cannot fail.
    unsafe { libc::sync() };
    for (tmp, key) in written {
        std::fs::rename(tmp, path(dir, key)).map_err(|e| Error(format!("cannot rename the result of shader {key}: {e}")))?;
    }
    Ok(())
}

/// Removes the unfinished files a killed build left.
pub fn drop_unfinished(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn parse(v: &Value) -> Option<(Record, Stamp)> {
    let s = |k: &str| v.get(k).and_then(Value::str).map(str::to_string);
    let n = |x: &Value| x.int().and_then(|n| u32::try_from(n).ok());
    let ps_inputs = match v.get("ps_inputs")? {
        Value::Null => None,
        a => Some(a.arr().iter().map(n).collect::<Option<_>>()?),
    };
    let modules = v
        .get("modules")?
        .arr()
        .iter()
        .map(|m| match m.arr() {
            [a, b, c, d] => Some(StoredModule { variant: n(a)?, size: n(b)?, stored: n(c)?, codec: n(d)? as u8 }),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let record = Record {
        key: s("key")?,
        stage: s("stage")?,
        st: s("st")?,
        err: s("err")?,
        hash: s("hash")?,
        ps_inputs,
        entry: unhex(&s("entry")?)?,
        binds: unhex(&s("binds")?)?,
        c1: unhex(&s("c1")?)?,
        modules,
    };
    let stamp = Stamp { vk: s("vk")?, inputs: s("inputs")?, translator: s("xl")?, raw: v.get("raw")?.truthy(), validator: s("val")? };
    Some((record, stamp))
}

/// The record of a whole result of this stamp, and where its module bytes start. `None` for no file, a
/// damaged or cut one, or one of another build: the shader is translated again.
pub fn read(dir: &Path, key: &str, stamp: &Stamp) -> Option<(Record, u64)> {
    let mut f = std::fs::File::open(path(dir, key)).ok()?;
    let mut start = [0u8; 12];
    f.read_exact(&mut start).ok()?;
    let n = u32::from_le_bytes([start[8], start[9], start[10], start[11]]) as usize;
    if start[..8] != *MAGIC || n > HEAD_MAX {
        return None;
    }
    let mut j = vec![0; n];
    f.read_exact(&mut j).ok()?;
    let (record, built) = parse(&json::parse(&j).ok()?)?;
    let data: u64 = record.modules.iter().map(|m| u64::from(m.stored)).sum();
    let at = 12 + n as u64;
    (record.key == key && built == *stamp && f.metadata().ok()?.len() == at + data).then_some((record, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_comes_back_and_a_cut_or_stale_one_does_not() {
        let dir = std::env::temp_dir().join(format!("p3r-results-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stamp = Stamp { vk: "v".into(), inputs: "i".into(), translator: "t".into(), raw: true, validator: "".into() };
        let r = Record {
            key: "aa".into(),
            stage: "ps".into(),
            st: OK.into(),
            err: "say \"x\"\n".into(),
            hash: "h".into(),
            ps_inputs: Some(BTreeSet::from([1, 3])),
            entry: vec![1, 2],
            binds: vec![],
            c1: vec![255],
            modules: vec![StoredModule { variant: 0, size: 4, stored: 4, codec: 0 }],
        };
        let tmp = write_tmp(&dir, &r, &stamp, &[vec![9; 4]]).unwrap();
        assert!(read(&dir, "aa", &stamp).is_none());
        commit(&dir, &[(tmp, "aa".into())]).unwrap();
        let (back, at) = read(&dir, "aa", &stamp).unwrap();
        assert_eq!(back, r);
        let whole = std::fs::read(path(&dir, "aa")).unwrap();
        assert_eq!(&whole[at as usize..], [9; 4]);
        assert!(whole.windows(9).any(|w| w == b"\"st\":\"ok\""));
        assert!(read(&dir, "aa", &Stamp { inputs: "j".into(), ..stamp.clone() }).is_none());
        for cut in [3, 20, whole.len() - 1] {
            std::fs::write(path(&dir, "aa"), &whole[..cut]).unwrap();
            assert!(read(&dir, "aa", &stamp).is_none());
        }
        std::fs::write(dir.join("bb.r.1.tmp"), b"x").unwrap();
        drop_unfinished(&dir);
        assert!(!dir.join("bb.r.1.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
