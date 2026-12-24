//! A save as a zip: Export writes the running game's save as one, Import unpacks one into a new folder
//! of the app and restores from it at the next start.
//!
//! The zip holds a backup as it lies in its folder: `<name>.manifest.tsv`, `<name>/main/…` and
//! `<name>/device/…`. Import also takes a zip of a plain save folder.

use super::backup::{Backup, backup_running_retrying};
use super::fsx::{self, Context};
use super::manifest::{self, Entry, Manifest};
use super::zip::{Reader, Writer};
use super::{DEVICE, DEVICE_SUFFIX, MAIN, MANIFEST, Result, device, journal, restore};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const MAX_FILES: u64 = 100_000;
pub const MAX_BYTES: u64 = 4 << 30;

/// `save-<title ID>-<backup name>.zip`
pub fn zip_name(id: &str, backup: &str) -> String {
    let safe: String = backup.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    format!("save-{id}-{safe}.zip")
}

/// The backup at `dir` as a zip.
pub fn write_zip(dir: &Path, out: impl Write) -> Result<()> {
    let file = manifest::file_of(dir);
    if !file.is_file() {
        return Err(format!("the backup {} has no manifest", dir.display()));
    }
    let name = dir.file_name().and_then(|n| n.to_str()).ok_or("the backup has no name")?;
    let scanned = manifest::scan(dir)?;
    let mut zip = Writer::new(out);
    let failed = |e: std::io::Error| format!("cannot write the zip: {e}");
    zip.entry(&format!("{name}{MANIFEST}"), &mut fsx::open_file(&file)?).map_err(failed)?;
    zip.entry(&format!("{name}/"), &mut std::io::empty()).map_err(failed)?;
    for (rel, entry) in &scanned.entries {
        if *entry != Entry::Dir {
            zip.entry(&format!("{name}/{rel}"), &mut fsx::open_file(&dir.join(rel))?).map_err(failed)?;
        }
    }
    // the folders too, so an empty folder of the save comes back
    for (rel, entry) in &scanned.entries {
        if *entry == Entry::Dir {
            zip.entry(&format!("{name}/{rel}/"), &mut std::io::empty()).map_err(failed)?;
        }
    }
    zip.finish().map_err(failed)?;
    Ok(())
}

/// A written zip read back: it holds the manifest and every file it lists, and nothing else.
pub fn check_zip(zip: impl Read, dir: &Path) -> Result<()> {
    let want = manifest::read(&manifest::file_of(dir))?;
    let name = dir.file_name().and_then(|n| n.to_str()).ok_or("the backup has no name")?;
    let (manifest_name, prefix) = (format!("{name}{MANIFEST}"), format!("{name}/"));
    let mut got = Manifest::default();
    let mut has_manifest = false;
    let mut zip = Reader::new(zip);
    let failed = |e: std::io::Error| format!("the zip cannot be read back: {e}");
    while let Some(entry) = zip.next().map_err(failed)? {
        if entry == manifest_name {
            has_manifest = true;
            continue;
        }
        let Some(rel) = entry.strip_prefix(&prefix).filter(|r| !r.is_empty()) else { continue };
        if let Some(folder) = rel.strip_suffix('/') {
            got.entries.insert(folder.into(), Entry::Dir);
            continue;
        }
        let mut sha = HashSink::default();
        let size = zip.data(&mut sha).map_err(failed)?;
        got.entries.insert(rel.into(), Entry::File { sha: sha.hex(), size });
    }
    if !has_manifest {
        return Err("the manifest is missing".into());
    }
    want.diff(&got).map_or(Ok(()), Err)
}

#[derive(Default)]
struct HashSink(p3r_pack::sha256::Sha256);

impl HashSink {
    fn hex(self) -> String {
        self.0.finish().iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl Write for HashSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub struct Exported {
    pub zip: PathBuf,
    pub files: u64,
    pub bytes: u64,
}

fn zip_backup(backup: &Backup, zip: &Path) -> Result<()> {
    let part = super::sibling(zip, ".part");
    let done = (|| {
        let file = File::create(&part).at("cannot write", &part)?;
        write_zip(&backup.dir, fsx::Sink(&file))?;
        file.sync_all().at("cannot save", &part)?;
        check_zip(fsx::open_file(&part)?, &backup.dir).map_err(|e| format!("the zip does not match the save ({e})"))?;
        fsx::rename(&part, zip)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

/// The running game's save backed up into `backups`, then that backup zipped into `into`.
pub fn export(save: &Path, backups: &Path, into: &Path, id: &str, stamp: &str) -> Result<Exported> {
    let backup = backup_running_retrying(save, backups, stamp)?;
    fsx::make_dirs(into)?;
    let zip = into.join(zip_name(id, stamp));
    zip_backup(&backup, &zip)?;
    Ok(Exported {
        zip,
        files: backup.manifest.files(),
        bytes: backup.manifest.bytes(),
    })
}

/// The newest export of the game in `dirs`.
pub fn newest_zip(id: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let prefix = format!("save-{id}-").to_lowercase();
    dirs.iter()
        .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&prefix) && name.ends_with(".zip")
        })
        .filter_map(|e| {
            let m = fs::metadata(e.path()).ok().filter(|m| m.is_file())?;
            Some((m.modified().ok()?, e.path()))
        })
        .max()
        .map(|(_, p)| p)
}

/// An entry's name as a path inside the folder, a folder's `/` removed.
pub fn safe_name(name: &str) -> Result<&str> {
    let bad = || format!("the zip has an entry outside its folder ({name}), so nothing of it is imported");
    let drive = name.len() >= 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':';
    if name.is_empty() || name.contains(['\\', '\0']) || name.starts_with('/') || drive {
        return Err(bad());
    }
    let n = name.strip_suffix('/').unwrap_or(name);
    if n.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err(bad());
    }
    Ok(n)
}

/// Unpacks into `stage`, which must be new or empty. Returns the number of files.
pub fn unpack(zip: impl Read, stage: &Path) -> Result<u64> {
    unpack_within(zip, stage, MAX_FILES, MAX_BYTES)
}

/// A file that stops at the size limit of the whole zip.
struct Limited<'a> {
    to: fsx::Sink<'a>,
    left: &'a mut u64,
}

impl Write for Limited<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let Some(left) = self.left.checked_sub(data.len() as u64) else {
            return Err(std::io::Error::other("the zip unpacks to more than 4 GiB: it is not a save"));
        };
        self.to.write_all(data)?;
        *self.left = left;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn unpack_within(zip: impl Read, stage: &Path, max_files: u64, max_bytes: u64) -> Result<u64> {
    fsx::make_dirs(stage)?;
    if !fsx::is_empty(stage) {
        return Err(format!("{} is not empty", stage.display()));
    }
    let mut zip = Reader::new(zip);
    let failed = |e: std::io::Error| format!("cannot unpack the zip: {e}");
    let (mut files, mut left) = (0, max_bytes);
    while let Some(name) = zip.next().map_err(failed)? {
        let rel = safe_name(&name)?;
        let to = stage.join(rel);
        if !fsx::inside(&to, stage) {
            return Err(format!("the zip has an entry outside its folder ({name}), so nothing of it is imported"));
        }
        if name.ends_with('/') {
            fsx::make_dirs(&to)?;
            continue;
        }
        files += 1;
        if files > max_files {
            return Err(format!("the zip has more than {max_files} files: it is not a save"));
        }
        if let Some(dir) = to.parent() {
            fsx::make_dirs(dir)?;
        }
        if fsx::exists(&to) {
            return Err(format!("the zip has {rel} twice"));
        }
        fsx::step();
        let out = OpenOptions::new().write(true).create_new(true).open(&to).at("cannot write", &to)?;
        zip.data(&mut Limited {
            to: fsx::Sink(&out),
            left: &mut left,
        })
        .map_err(failed)?;
        out.sync_all().at("cannot save", &to)?;
    }
    if files == 0 && fsx::is_empty(stage) {
        return Err("the zip is empty".into());
    }
    Ok(files)
}

/// What an unpacked zip is restored from: a backup beside its manifest, else the one save folder at the
/// top (with `<folder>_device`), else the whole. A backup copied without its manifest is laid out as a
/// save and its device save.
pub fn import_root(stage: &Path) -> Result<PathBuf> {
    let top = fsx::names(stage)?;
    let dirs: Vec<&String> = top.iter().filter(|n| stage.join(n).is_dir()).collect();
    let manifests: Vec<&String> = top.iter().filter(|n| stage.join(n).is_file() && n.ends_with(MANIFEST)).collect();
    if let [one] = manifests[..] {
        let name = one.strip_suffix(MANIFEST).unwrap_or_default();
        // "..": a manifest named to point outside the folder
        if !matches!(name, "" | "." | "..") && stage.join(name).is_dir() {
            return Ok(stage.join(name));
        }
    }
    let one_folder = top.len() == 1 && dirs.len() == 1;
    let with_device = top.len() == 2 && dirs.len() == 2 && *dirs[1] == format!("{}{DEVICE_SUFFIX}", dirs[0]);
    let from = if one_folder || with_device { stage.join(dirs[0]) } else { stage.to_path_buf() };
    lay_out(from)
}

fn lay_out(from: PathBuf) -> Result<PathBuf> {
    let names = fsx::names(&from)?;
    let part = |n: &str, want: &str| n == want && from.join(n).is_dir();
    if !names.iter().any(|n| part(n, MAIN)) || !names.iter().all(|n| part(n, MAIN) || part(n, DEVICE)) {
        return Ok(from);
    }
    let save = super::sibling(&from, ".save");
    let device = device(&save);
    if fsx::exists(&save) || fsx::exists(&device) {
        return Err(format!("cannot lay out {}", from.display()));
    }
    fsx::rename(&from.join(MAIN), &save)?;
    if from.join(DEVICE).is_dir() {
        fsx::rename(&from.join(DEVICE), &device)?;
    }
    Ok(save)
}

pub fn import_base(app_root: &Path) -> PathBuf {
    app_root.join("save-import-menu")
}

fn waiting_file(app_root: &Path) -> PathBuf {
    import_base(app_root).join("pending")
}

fn failed_file(app_root: &Path) -> PathBuf {
    app_root.join("save-import-failed.txt")
}

/// Whether an imported save waits for the next start.
pub fn import_waits(app_root: &Path) -> bool {
    waiting_file(app_root).is_file()
}

pub fn cancel_import(app_root: &Path) {
    let _ = fs::remove_file(waiting_file(app_root));
    fsx::delete_tree(&import_base(app_root));
}

/// Unpacks the zip into a new folder of the app and checks it; the restore is the next start's, since
/// the running game holds its save.
pub fn stage_import(app_root: &Path, zip: impl Read, running_save: Option<&Path>, stamp: &str) -> Result<()> {
    cancel_import(app_root);
    let done = (|| {
        let stage = import_base(app_root).join(stamp);
        unpack(zip, &stage)?;
        let root = import_root(&stage)?;
        restore::source(&root)?;
        if let Some(why) = running_save.and_then(|save| restore::refuse(&root, save)) {
            return Err(why);
        }
        let root = std::path::absolute(&root).at("cannot find", &root)?;
        fsx::write_whole(&waiting_file(app_root), ".tmp", root.as_os_str().as_encoded_bytes())
    })();
    if done.is_err() {
        cancel_import(app_root);
    }
    done
}

pub fn failed_text(why: &str) -> String {
    format!("The save you imported was not used: {why}. Your own save is as it was. Import it again from App & save data.")
}

/// Kept for the side menu, which tells it once.
pub(super) fn note_failed(app_root: &Path, why: &str) {
    let _ = fs::write(failed_file(app_root), why);
}

/// Why the last import was not used, once.
pub fn take_import_failed(app_root: &Path) -> Option<String> {
    let file = failed_file(app_root);
    if !file.is_file() {
        return None;
    }
    let why = fsx::read_text(&file).unwrap_or_else(|_| "the reason was not read".into());
    let _ = fs::remove_file(&file);
    Some(failed_text(why.trim()))
}

pub struct Applied {
    pub note: String,
    pub tell: Option<String>,
}

fn staged_source(app_root: &Path) -> Result<PathBuf> {
    let from = PathBuf::from(fsx::read_text(&waiting_file(app_root))?.trim());
    if !fsx::inside(&from, &import_base(app_root)) {
        return Err("the import is not in the app's import folder".into());
    }
    Ok(from)
}

/// At a start, before the game's lock: the staged save replaces the save (which is backed up first).
pub fn apply_import(app_root: &Path, save: &Path, backups: &Path, stamp: &str) -> Applied {
    let done = staged_source(app_root).and_then(|from| restore::restore(&from, save, backups, stamp));
    let applied = match done {
        Ok(r) => {
            let _ = fs::remove_file(failed_file(app_root));
            let old = r.before.map(|b| format!("; the old one is in {}", b.dir.display())).unwrap_or_default();
            Applied {
                note: format!("the save imported in the side menu replaced the save ({} files{old})", r.now.files()),
                tell: None,
            }
        }
        // past its set file the restore is finished by this start's recovery, so the save does change
        Err(e) if journal::pending(save) => Applied {
            note: format!("[RED] the imported save is moved in as the stopped restore is finished ({e})"),
            tell: None,
        },
        Err(e) => {
            note_failed(app_root, &e);
            Applied {
                note: format!("[RED] the save imported in the side menu was not restored ({e})"),
                tell: Some(failed_text(&e)),
            }
        }
    };
    // the staged copy goes either way: one that cannot be read would fail at every start
    cancel_import(app_root);
    applied
}
