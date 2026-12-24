//! What a folder holds: every file (SHA-256, size) and folder by relative path; the file beside a backup.

use super::fsx::{self, Context};
use super::{Result, users};
use p3r_pack::sha256::Sha256;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const HEAD: &str = "# nxnative save backup 1";

#[derive(Clone, PartialEq, Debug)]
pub enum Entry {
    Dir,
    File { sha: String, size: u64 },
}

#[derive(Clone, Default, Debug)]
pub struct Manifest {
    pub entries: BTreeMap<String, Entry>,
    /// The folder the backup was made from.
    pub source: String,
    /// 2: `main/` and `device/` inside. 1, the first backups: the main save's files themselves.
    pub layout: u32,
    /// Whose save it is, and the name recorded then.
    pub user: String,
    pub who: String,
}

impl Manifest {
    pub fn files(&self) -> u64 {
        self.entries.values().filter(|e| matches!(e, Entry::File { .. })).count() as u64
    }

    pub fn bytes(&self) -> u64 {
        self.entries.values().map(|e| if let Entry::File { size, .. } = e { *size } else { 0 }).sum()
    }

    /// The first difference in paths, kinds, sizes and hashes; `None` when there is none.
    pub fn diff(&self, other: &Manifest) -> Option<String> {
        difference(&self.entries, &other.entries)
    }

    /// Shared storage ignores case: a rename onto another case may keep the old name.
    pub fn diff_ignoring_case(&self, other: &Manifest) -> Option<String> {
        let fold = |m: &Manifest| m.entries.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
        difference(&fold(self), &fold(other))
    }

    /// The entries under `prefix/`, the prefix removed.
    pub fn sub(&self, prefix: &str) -> Manifest {
        let head = format!("{prefix}/");
        let entries = self
            .entries
            .iter()
            .filter_map(|(k, v)| k.strip_prefix(&head).filter(|r| !r.is_empty()).map(|r| (r.to_string(), v.clone())))
            .collect();
        Manifest { entries, ..Manifest::default() }
    }

    pub fn add(&mut self, prefix: &str, part: Manifest) {
        self.entries.insert(prefix.into(), Entry::Dir);
        for (k, v) in part.entries {
            self.entries.insert(format!("{prefix}/{k}"), v);
        }
    }

    pub fn text(&self) -> String {
        let mut s = format!(
            "{HEAD}\nlayout\t{}\nsource\t{}\nfiles\t{}\nbytes\t{}\n",
            self.layout,
            self.source,
            self.files(),
            self.bytes()
        );
        if !self.user.is_empty() {
            let who: String = self.who.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            s += &format!("user\t{}\t{who}\n", self.user);
        }
        for (path, entry) in &self.entries {
            match entry {
                Entry::Dir => s += &format!("d\t{path}\n"),
                Entry::File { sha, size } => s += &format!("f\t{sha}\t{size}\t{path}\n"),
            }
        }
        s
    }

    pub fn parse(text: &str) -> Result<Manifest> {
        let mut lines = text.lines();
        if lines.next() != Some(HEAD) {
            return Err("not a save backup manifest".into());
        }
        let number = |s: &str| s.parse::<u64>().map_err(|_| format!("the manifest has a bad number: {s}"));
        let mut m = Manifest { layout: 1, ..Manifest::default() };
        for line in lines {
            match line.split('\t').collect::<Vec<_>>()[..] {
                ["source", source] => m.source = source.into(),
                ["layout", layout] => m.layout = number(layout)? as u32,
                ["user", user, who] => (m.user, m.who) = (user.into(), who.into()),
                ["f", sha, size, path] => {
                    m.entries.insert(
                        path.into(),
                        Entry::File {
                            sha: sha.into(),
                            size: number(size)?,
                        },
                    );
                }
                ["d", path] => {
                    m.entries.insert(path.into(), Entry::Dir);
                }
                _ => {}
            }
        }
        Ok(m)
    }

    /// The manifest's user line, else the folder it was made from, else the first user.
    pub fn owner(&self) -> String {
        if users::is_uid(&self.user) {
            self.user.clone()
        } else if self.source.is_empty() {
            users::FIRST.into()
        } else {
            users::user_of(Path::new(&self.source))
        }
    }
}

fn difference(a: &BTreeMap<String, Entry>, b: &BTreeMap<String, Entry>) -> Option<String> {
    for (k, v) in a {
        match b.get(k) {
            None => return Some(format!("{k} is missing")),
            Some(w) if w != v => return Some(format!("{k} differs")),
            Some(_) => {}
        }
    }
    b.keys().find(|k| !a.contains_key(*k)).map(|k| format!("{k} is extra"))
}

/// `<backup>.manifest.tsv`, beside the folder.
pub fn file_of(backup: &Path) -> PathBuf {
    super::sibling(backup, super::MANIFEST)
}

pub fn read(file: &Path) -> Result<Manifest> {
    Manifest::parse(&fsx::read_text(file)?).map_err(|e| format!("{}: {e}", file.display()))
}

pub fn write(m: &Manifest, file: &Path) -> Result<()> {
    fsx::write_whole(file, ".tmp", m.text().as_bytes())
}

/// The SHA-256 in hex and the size of what `from` gives.
pub fn hash(from: &mut dyn Read) -> io::Result<(String, u64)> {
    let mut sha = Sha256::default();
    let mut buf = vec![0; 1 << 16];
    let mut size = 0;
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                sha.update(&buf[..n]);
                size += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok((sha.finish().iter().map(|b| format!("{b:02x}")).collect(), size))
}

/// Refuses links and special files: a save holds files and folders only.
pub fn scan(root: &Path) -> Result<Manifest> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    let mut m = Manifest::default();
    scan_into(root, "", &mut m)?;
    Ok(m)
}

fn scan_into(dir: &Path, rel: &str, m: &mut Manifest) -> Result<()> {
    for name in fsx::names(dir)? {
        let p = dir.join(&name);
        let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let kind = fs::symlink_metadata(&p).at("cannot read", &p)?;
        if kind.is_symlink() {
            return Err(format!("{r} is a link: a save folder holds files and folders only"));
        }
        if kind.is_dir() {
            m.entries.insert(r.clone(), Entry::Dir);
            scan_into(&p, &r, m)?;
        } else if kind.is_file() {
            let (sha, size) = hash(&mut fsx::open_file(&p)?).at("cannot read", &p)?;
            m.entries.insert(r, Entry::File { sha, size });
        } else {
            return Err(format!("{r} is neither a file nor a folder"));
        }
    }
    Ok(())
}

/// A save's parts as one manifest: `main/…` and `device/…`.
pub fn scan_parts(parts: &[(&str, PathBuf)]) -> Result<Manifest> {
    let mut m = Manifest::default();
    for (name, dir) in parts {
        m.add(name, if dir.is_dir() { scan(dir)? } else { Manifest::default() });
    }
    Ok(m)
}
