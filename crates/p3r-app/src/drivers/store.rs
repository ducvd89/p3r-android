//! The folder of installed drivers: listing them, installing a zip into it, removing one.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::json::{self, Value};
use crate::saves::zip;

const MAX_FILES: usize = 256;
const MAX_META: u64 = 64 * 1024;
const MAX_BYTES: u64 = 512 << 20;
const INSTALLING: &str = ".installing";
const REPLACED: &str = ".replaced-";
const NAME_LEN: usize = 64;

/// One install at a time in the process: the picker, a download and adb may overlap.
static LOCK: Mutex<()> = Mutex::new(());

/// An installed driver: its folder's name, the name its meta.json gives and its version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Driver {
    pub dir: String,
    pub name: String,
    pub version: String,
}

/// Why an install was refused, in words a player can read.
#[derive(Debug)]
pub enum Refused {
    NoMeta,
    NoLibrary,
    BadLibrary(String),
    NoLibraryFile(String),
    TooManyFiles,
    TwoNames(String),
    TooBig,
    NoSpace,
    Damaged,
    Other(io::Error),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoMeta => write!(f, "This zip is not a graphics driver: it has no meta.json."),
            Refused::NoLibrary => write!(f, "The meta.json of this zip names no library."),
            Refused::BadLibrary(n) => write!(f, "The meta.json names {n}, which is not a file name."),
            Refused::NoLibraryFile(n) => write!(f, "The library {n} is not in the zip."),
            Refused::TooManyFiles => write!(f, "The zip has more than 256 files: it is not a driver."),
            Refused::TwoNames(n) => write!(f, "Two files named {n}."),
            Refused::TooBig => write!(f, "The zip holds more than 512 MB: it is not a driver."),
            Refused::NoSpace => write!(f, "Not enough space to unpack the driver."),
            Refused::Damaged => write!(f, "The zip is damaged or cut off."),
            Refused::Other(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Self {
        if e.raw_os_error() == Some(libc::ENOSPC) { Refused::NoSpace } else { Refused::Other(e) }
    }
}

impl std::error::Error for Refused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Refused::Other(e) => Some(e),
            _ => None,
        }
    }
}

/// The installed drivers by folder name, in byte order of the names.
pub fn list(root: &Path) -> Vec<Driver> {
    let mut dirs = match folders(root) {
        Some(d) => d,
        None => return Vec::new(),
    };
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (_, dir) in dirs {
        let Some(meta) = read_meta(&dir.join("meta.json")) else { continue };
        let folder = match dir.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        let lib = meta.text_or("libraryName", "");
        if !plain_name(lib) {
            continue;
        }
        if !dir.join(lib).is_file() {
            continue;
        }
        let name = meta.text_or("name", &folder).to_string();
        out.push(Driver {
            dir: folder,
            name,
            version: meta.text_or("driverVersion", "").to_string(),
        });
    }
    out
}

/// The folders of `root` that are not hidden, with their names' bytes for sorting.
fn folders(root: &Path) -> Option<Vec<(Vec<u8>, PathBuf)>> {
    use std::os::unix::ffi::OsStrExt;
    let entries = fs::read_dir(root).ok()?;
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(text) = name.to_str() else { continue };
        if text.starts_with('.') || !e.path().is_dir() {
            continue;
        }
        out.push((name.as_bytes().to_vec(), e.path()));
    }
    Some(out)
}

/// meta.json of a driver folder: a regular file of at most 64 KiB, UTF-8 and a JSON object.
fn read_meta(path: &Path) -> Option<Value> {
    let md = fs::metadata(path).ok()?;
    if !md.is_file() || md.len() > MAX_META {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    match json::parse(text) {
        Ok(v) if v.as_map().is_some() => Some(v),
        _ => None,
    }
}

/// A library name that stays inside its folder.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\\') && name != "." && name != ".."
}

/// A folder name made of [A-Za-z0-9._-], never starting with "." or "_", at most 64 characters.
pub fn safe(s: &str) -> String {
    let mut t = String::with_capacity(s.len());
    let mut run = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            t.push(c);
            run = false;
        } else if !run {
            t.push('_');
            run = true;
        }
    }
    let t = t.trim_start_matches(['.', '_']);
    t.chars().take(NAME_LEN).collect()
}

/// The name of a zip file: without its folder and without `.zip` or `.adpkg.zip` at the end.
pub fn fallback_name(file: &str) -> &str {
    let base = match file.rfind(['/', ':']) {
        Some(i) => &file[i + 1..],
        None => file,
    };
    let lower = base.to_ascii_lowercase();
    if lower.ends_with(".adpkg.zip") {
        &base[..base.len() - ".adpkg.zip".len()]
    } else if lower.ends_with(".zip") {
        &base[..base.len() - ".zip".len()]
    } else {
        base
    }
}

/// Unpacks a driver zip into `root/<name>/`, replacing an earlier one of that name only once the new
/// one is checked. A refused install leaves the installed drivers as they were.
pub fn install(root: &Path, zip: &mut dyn Read, fallback: &str) -> Result<Driver, Refused> {
    install_limited(root, zip, fallback, MAX_BYTES)
}

fn install_limited(root: &Path, zip: &mut dyn Read, fallback: &str, limit: u64) -> Result<Driver, Refused> {
    // A panicked install must not block the next one.
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(root).map_err(Refused::from)?;
    recover(root);
    let tmp = root.join(INSTALLING);
    fs::create_dir(&tmp).map_err(Refused::from)?;
    let out = unpack(root, &tmp, zip, fallback, limit);
    // Every exit leaves no .installing behind; after a good unpack it is already gone.
    let _ = delete_tree(&tmp);
    out
}

/// What a killed install left: .installing goes; a .replaced-<name> comes back when <name> is
/// missing, else goes.
fn recover(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for e in entries.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
        let path = e.path();
        if name == INSTALLING {
            let _ = delete_tree(&path);
        } else if let Some(rest) = name.strip_prefix(REPLACED) {
            let dir = root.join(rest);
            if dir.exists() || fs::rename(&path, &dir).is_err() {
                let _ = delete_tree(&path);
            }
        }
    }
}

fn unpack(root: &Path, tmp: &Path, zip: &mut dyn Read, fallback: &str, limit: u64) -> Result<Driver, Refused> {
    let mut reader = zip::Reader::new(zip);
    let mut seen: Vec<String> = Vec::new();
    let (mut files, mut left) = (0, limit);
    while let Some(name) = reader.next().map_err(|_| Refused::Damaged)? {
        // Drivers are flat: a folder in the zip is dropped, and no entry can leave the target folder.
        let flat = match name.rfind(['/', '\\']) {
            Some(i) => &name[i + 1..],
            None => &name[..],
        };
        if flat.is_empty() || flat.starts_with('.') {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            return Err(Refused::TooManyFiles);
        }
        let lower = flat.to_lowercase();
        if seen.contains(&lower) {
            return Err(Refused::TwoNames(flat.to_string()));
        }
        seen.push(lower);
        let file = fs::File::create(tmp.join(flat)).map_err(Refused::from)?;
        let mut counted = Counted { out: file, left, refused: None };
        // the reader's own errors are all "damaged or cut off"; the writer remembers its own
        if reader.data(&mut counted).is_err() {
            return Err(counted.refused.unwrap_or(Refused::Damaged));
        }
        left = counted.left;
    }

    let meta_path = tmp.join("meta.json");
    let Some(meta) = read_meta(&meta_path) else {
        return Err(Refused::NoMeta);
    };
    let lib = meta.text_or("libraryName", "");
    if lib.is_empty() {
        return Err(Refused::NoLibrary);
    }
    if !plain_name(lib) {
        return Err(Refused::BadLibrary(lib.to_string()));
    }
    if !tmp.join(lib).is_file() {
        return Err(Refused::NoLibraryFile(lib.to_string()));
    }
    let mut name = safe(meta.text_or("name", ""));
    if name.is_empty() {
        name = safe(fallback);
    }
    if name.is_empty() {
        name = "driver".to_string();
    }
    let dir = root.join(&name);
    let old = root.join(format!("{REPLACED}{name}"));
    let _ = delete_tree(&old);
    if dir.exists() && fs::rename(&dir, &old).is_err() {
        return Err(Refused::Other(io::Error::other(format!("cannot replace the installed {name}"))));
    }
    if fs::rename(tmp, &dir).is_err() {
        if old.exists() && fs::rename(&old, &dir).is_err() {
            return Err(Refused::Other(io::Error::other(format!(
                "cannot move the driver to {name} (the earlier one is kept as {old:?})"
            ))));
        }
        return Err(Refused::Other(io::Error::other(format!("cannot move the driver to {name}"))));
    }
    let _ = delete_tree(&old);
    let display = meta.text_or("name", &name).to_string();
    Ok(Driver {
        dir: name,
        name: display,
        version: meta.text_or("driverVersion", "").to_string(),
    })
}

/// Deletes a file, a link (never followed) or a folder with everything in it.
fn delete_tree(path: &Path) -> io::Result<()> {
    let md = match fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if md.is_dir() {
        for e in fs::read_dir(path)?.flatten() {
            delete_tree(&e.path())?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// Deletes one installed driver. A folder that is not there is no error.
pub fn remove(root: &Path, dir: &str) -> io::Result<()> {
    if dir.is_empty() || safe(dir) != dir {
        return Err(io::Error::new(ErrorKind::InvalidInput, "not a driver's folder name"));
    }
    delete_tree(&root.join(dir))
}

/// Writes at most `left` bytes and remembers why it stopped: the zip reader hands on only that it failed.
struct Counted<W: Write> {
    out: W,
    left: u64,
    refused: Option<Refused>,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.left {
            self.refused = Some(Refused::TooBig);
            return Err(ErrorKind::FileTooLarge.into());
        }
        let n = self.out.write(buf).inspect_err(|e| {
            if e.kind() != ErrorKind::Interrupted {
                self.refused = Some(io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(libc::EIO)).into());
            }
        })?;
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("p3r-drivers-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn drop_dir(p: &Path) {
        let _ = fs::remove_dir_all(p);
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::Writer::new(Vec::new());
        for (name, data) in entries {
            w.entry(name, &mut Cursor::new(*data)).unwrap();
        }
        w.finish().unwrap()
    }

    fn meta(name: &str, lib: &str) -> Vec<u8> {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{{\"name\":\"{}\",\"libraryName\":\"{}\",\"driverVersion\":\"1.2\"}}", esc(name), esc(lib)).into_bytes()
    }

    fn good() -> Vec<u8> {
        zip_of(&[("meta.json", &meta("Turnip", "libvk.so")), ("libvk.so", b"driver")])
    }

    #[test]
    fn safe_and_fallback() {
        assert_eq!(safe("My Driver!"), "My_Driver_");
        assert_eq!(safe("...x"), "x");
        assert_eq!(safe("__y"), "y");
        assert_eq!(safe("a..b"), "a..b");
        assert_eq!(safe("a b  c"), "a_b_c");
        let long = "z".repeat(80);
        assert_eq!(safe(&long).len(), NAME_LEN);
        assert_eq!(fallback_name("/a/b/c.zip"), "c");
        assert_eq!(fallback_name("C:\\x\\y.adpkg.zip"), "\\x\\y");
        assert_eq!(fallback_name("a:b/c.zip"), "c");
        assert_eq!(fallback_name("D.ZIP"), "D");
        assert_eq!(fallback_name("a:b.zip"), "b");
        assert_eq!(fallback_name("plain"), "plain");
        assert_eq!(fallback_name("x.adpkg.ZIP"), "x");
    }

    #[test]
    fn installs_a_flat_zip() {
        let root = tmp("flat");
        let d = install(&root, &mut Cursor::new(&mut good().as_slice()), "f.zip").unwrap();
        assert_eq!(
            d,
            Driver {
                dir: "Turnip".into(),
                name: "Turnip".into(),
                version: "1.2".into()
            }
        );
        assert_eq!(fs::read_to_string(root.join("Turnip/libvk.so")).unwrap(), "driver");
        assert!(!root.join(INSTALLING).exists());
        drop_dir(&root);
    }

    #[test]
    fn installs_a_zip_with_folders() {
        let root = tmp("folders");
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("dir/a.so", b"1"), ("dir/deep/b.so", b"2"), ("dir/", b"")]);
        let d = install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap();
        assert_eq!(d.dir, "T");
        assert_eq!(fs::read(root.join("T/a.so")).unwrap(), b"1");
        assert!(!root.join("T/deep").exists());
        drop_dir(&root);
    }

    #[test]
    fn name_needs_safe_and_falls_back() {
        let root = tmp("safename");
        let z = zip_of(&[("meta.json", &meta("My Driver!", "a.so")), ("a.so", b"1")]);
        assert_eq!(install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap().dir, "My_Driver_");
        let z = zip_of(&[("meta.json", &meta("", "a.so")), ("a.so", b"1")]);
        assert_eq!(install(&root, &mut Cursor::new(&mut z.as_slice()), fallback_name("fb.zip")).unwrap().dir, "fb");
        let z = zip_of(&[("meta.json", &meta("", "a.so")), ("a.so", b"1")]);
        assert_eq!(install(&root, &mut Cursor::new(&mut z.as_slice()), "").unwrap().dir, "driver");
        drop_dir(&root);
    }

    #[test]
    fn bad_meta() {
        let root = tmp("badmeta");
        let cases: Vec<(Vec<u8>, Refused)> = vec![
            (zip_of(&[("a.so", b"1")]), Refused::NoMeta),
            (zip_of(&[("meta.json", b"not json"), ("a.so", b"1")]), Refused::NoMeta),
            (zip_of(&[("meta.json", &[b' '; MAX_META as usize + 1]), ("a.so", b"1")]), Refused::NoMeta),
            (zip_of(&[("meta.json", &meta("T", "")), ("a.so", b"1")]), Refused::NoLibrary),
            (zip_of(&[("meta.json", &meta("T", "gone.so")), ("a.so", b"1")]), Refused::NoLibraryFile("gone.so".into())),
            (zip_of(&[("meta.json", &meta("T", "../x.so")), ("a.so", b"1")]), Refused::BadLibrary("../x.so".into())),
            (zip_of(&[("meta.json", &meta("T", "a\\b.so")), ("a.so", b"1")]), Refused::BadLibrary("a\\b.so".into())),
        ];
        for (z, want) in cases {
            let err = install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap_err();
            assert_eq!(format!("{err}"), format!("{}", want), "{err} vs {want}");
            assert!(!root.join(INSTALLING).exists());
        }
        drop_dir(&root);
    }

    #[test]
    fn too_many_files() {
        let root = tmp("manyfiles");
        let m = meta("T", "a.so");
        let mut entries: Vec<(&str, &[u8])> = vec![("meta.json", m.as_slice())];
        for i in 0..256 {
            let name: &'static str = Box::leak(format!("f{i}.so").into_boxed_str());
            entries.push((name, b"1"));
        }
        let z = zip_of(&entries);
        let err = install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap_err();
        assert!(matches!(err, Refused::TooManyFiles), "{err}");
        assert!(!root.join(INSTALLING).exists());
        drop_dir(&root);
    }

    #[test]
    fn cut_off_and_damaged() {
        let root = tmp("cut");
        let z = good();
        for i in (0..z.len()).step_by(10) {
            let cut = z[..i].to_vec();
            let err = install(&root, &mut Cursor::new(&mut cut.as_slice()), "f.zip").unwrap_err();
            assert!(matches!(err, Refused::Damaged), "{i}: {err}");
            assert!(!root.join(INSTALLING).exists());
        }
        let mut flipped = good();
        let at = flipped.len() / 2;
        flipped[at] ^= 0xff;
        let err = install(&root, &mut Cursor::new(&mut flipped.as_slice()), "f.zip").unwrap_err();
        assert!(matches!(err, Refused::Damaged), "{err}");
        drop_dir(&root);
    }

    #[test]
    fn two_equal_names() {
        let root = tmp("twonames");
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"1"), ("A.SO", b"2")]);
        let err = install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap_err();
        assert_eq!(err.to_string(), "Two files named A.SO.");
        assert!(!root.join(INSTALLING).exists());
        drop_dir(&root);
    }

    #[test]
    fn size_limit() {
        let root = tmp("limit");
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", &[7u8; 10])]);
        let err = install_limited(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip", 4).unwrap_err();
        assert!(matches!(err, Refused::TooBig), "{err}");
        assert!(!root.join(INSTALLING).exists());
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", &[7u8; 4])]);
        install_limited(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip", 100).unwrap();
        drop_dir(&root);
    }

    #[test]
    fn counted_writes_nothing_beyond() {
        let mut out = Vec::new();
        let written = {
            let mut c = Counted {
                out: &mut out,
                left: 3,
                refused: None,
            };
            assert_eq!(c.write(&[1, 2, 3, 4, 5]).unwrap_err().kind(), ErrorKind::FileTooLarge);
            c.write_all(&[9, 8, 7]).unwrap();
            assert!(c.write(&[6]).is_err());
            out.clone()
        };
        assert_eq!(written, vec![9, 8, 7]);
    }

    #[test]
    fn replaces_and_leaves_a_refusal_untouched() {
        let root = tmp("replace");
        let z1 = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"old")]);
        install(&root, &mut Cursor::new(&mut z1.as_slice()), "f.zip").unwrap();
        let z2 = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"new")]);
        let d = install(&root, &mut Cursor::new(&mut z2.as_slice()), "f.zip").unwrap();
        assert_eq!(d.dir, "T");
        assert_eq!(fs::read(root.join("T/a.so")).unwrap(), b"new");
        assert!(!root.join(format!("{REPLACED}T")).exists());

        let bad = zip_of(&[("meta.json", &meta("T", "gone.so")), ("a.so", b"XXX"), ("b.so", b"1")]);
        let err = install(&root, &mut Cursor::new(&mut bad.as_slice()), "f.zip").unwrap_err();
        assert!(matches!(err, Refused::NoLibraryFile(_)), "{err}");
        assert_eq!(fs::read(root.join("T/a.so")).unwrap(), b"new");
        assert!(!root.join(format!("{REPLACED}T")).exists());
        assert!(!root.join(INSTALLING).exists());
        drop_dir(&root);
    }

    #[test]
    fn recovers_leftovers() {
        let root = tmp("leftovers");
        fs::create_dir_all(root.join(INSTALLING)).unwrap();
        fs::write(root.join(INSTALLING).join("x.so"), b"1").unwrap();
        fs::create_dir_all(root.join(format!("{REPLACED}old"))).unwrap();
        fs::write(root.join(format!("{REPLACED}old")).join("x.so"), b"2").unwrap();
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"1")]);
        install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap();
        assert!(!root.join(INSTALLING).exists());
        assert_eq!(fs::read(root.join("old/x.so")).unwrap(), b"2");

        // A .replaced- whose name is there goes.
        fs::create_dir_all(root.join(format!("{REPLACED}T"))).unwrap();
        fs::write(root.join(format!("{REPLACED}T")).join("x.so"), b"3").unwrap();
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"1")]);
        install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap();
        assert!(!root.join(format!("{REPLACED}T")).exists());
        drop_dir(&root);
    }

    #[test]
    fn lists_installed() {
        let root = tmp("list");
        let z = zip_of(&[("meta.json", &meta("B", "a.so")), ("a.so", b"1")]);
        install(&root, &mut Cursor::new(&mut z.as_slice()), "f.zip").unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        fs::create_dir(root.join("noMeta")).unwrap();
        fs::write(root.join("noMeta/meta.json"), &meta("N", "gone.so")).unwrap();
        fs::create_dir(root.join("noLib")).unwrap();
        fs::write(root.join("noLib/meta.json"), &meta("N", "a.so")).unwrap();
        fs::write(root.join("noLib/a.so"), b"1").unwrap();
        let got = list(&root);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].dir, "B");
        assert_eq!(got[1].dir, "noLib");
        assert_eq!(got[0].name, "B");
        assert_eq!(got[0].version, "1.2");
        drop_dir(&root);
    }

    #[test]
    fn removes() {
        let root = tmp("remove");
        let outside = tmp("remove-outside");
        fs::write(outside.join("keep.so"), b"keep").unwrap();
        fs::create_dir(root.join("d")).unwrap();
        fs::write(root.join("d/a.so"), b"1").unwrap();
        std::os::unix::fs::symlink(outside.join("keep.so"), root.join("d/link")).unwrap();
        assert!(remove(&root, "..").is_err());
        assert!(remove(&root, "a/b").is_err());
        assert!(remove(&root, "").is_err());
        remove(&root, "d").unwrap();
        assert!(!root.join("d").exists());
        assert_eq!(fs::read(outside.join("keep.so")).unwrap(), b"keep");
        assert!(remove(&root, "d").is_ok());
        drop_dir(&root);
        drop_dir(&outside);
    }

    #[test]
    fn a_full_disk_is_not_a_damaged_zip() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(libc::ENOSPC))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut w = Counted {
            out: Full,
            left: 10,
            refused: None,
        };
        assert!(w.write_all(b"abc").is_err());
        assert!(matches!(w.refused, Some(Refused::NoSpace)));
        assert!(w.write_all(b"more than ten bytes").is_err());
        assert!(matches!(w.refused, Some(Refused::TooBig)));
    }

    #[test]
    fn the_limit_is_for_the_whole_zip() {
        let root = tmp("whole-limit");
        let meta = br#"{"name":"A","libraryName":"a.so"}"#;
        let mut z = zip::Writer::new(Vec::new());
        z.entry("meta.json", &mut &meta[..]).unwrap();
        z.entry("a.so", &mut &[1u8; 40][..]).unwrap();
        z.entry("b.so", &mut &[2u8; 40][..]).unwrap();
        let z = z.finish().unwrap();
        let all = meta.len() as u64 + 80;
        assert!(matches!(install_limited(&root, &mut &z[..], "f", all - 1), Err(Refused::TooBig)));
        assert!(install_limited(&root, &mut &z[..], "f", all).is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn deleting_never_follows_a_link() {
        let (root, outside) = (tmp("links"), tmp("links-outside"));
        fs::write(outside.join("keep"), b"mine").unwrap();
        fs::create_dir_all(root.join("T/deep")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("T/deep/link")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("L")).unwrap();
        remove(&root, "T").unwrap();
        remove(&root, "L").unwrap();
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        drop_dir(&root);
        drop_dir(&outside);
    }

    #[test]
    fn hidden_files_of_a_zip_are_left_out() {
        let root = tmp("hidden");
        let z = zip_of(&[("meta.json", &meta("T", "a.so")), ("a.so", b"1"), ("x/.junk", b"2"), ("..", b"3")]);
        install(&root, &mut z.as_slice(), "f").unwrap();
        assert_eq!(fs::read_dir(root.join("T")).unwrap().count(), 2);
        drop_dir(&root);
    }
}
