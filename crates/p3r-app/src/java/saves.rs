//! The save. Its lock is held here, from `saveStart` until `saveRelease` or the end of the process.

use super::{optional, text};
use crate::saves::guard;
use crate::saves::location::{Places, Problem};
use crate::saves::lock::{self, Lock};
use crate::saves::{archive, journal, migrate, pc, start};
use crate::{game, wire};
use p3r_jni::Object;
use std::fs::File;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

static HELD: Mutex<Option<Lock>> = Mutex::new(None);

/// Every call that reads or changes the running save goes through this one mutex, so no two do at once.
fn held() -> MutexGuard<'static, Option<Lock>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn places(records: &str) -> Places {
    let rows: Vec<Vec<String>> = records.lines().map(wire::fields).collect();
    // the last one counts
    let get = |name: &str| rows.iter().rfind(|r| r[0] == name).and_then(|r| r.get(1)).filter(|v| !v.is_empty()).cloned();
    Places {
        game: get("game").unwrap_or_default().into(),
        id: game::TITLE_ID.into(),
        chosen: get("folder_save").map(PathBuf::from),
        app_root: get("root").unwrap_or_default().into(),
        saves_root: get("save_dir"),
        migrated_from: get("migrated"),
        all_files: get("all_files").as_deref() == Some("1"),
    }
}

/// Nothing is read or made relative to the process's folder.
fn whole(p: &Places) -> Result<(), String> {
    if p.app_root.is_absolute() {
        Ok(())
    } else {
        Err("The app's folder is not known.".into())
    }
}

fn answer(result: Result<Vec<String>, String>) -> String {
    let (word, fields) = match result {
        Ok(fields) => ("ok", fields),
        Err(why) => ("error", vec![why]),
    };
    let all: Vec<&str> = std::iter::once(word).chain(fields.iter().map(String::as_str)).collect();
    wire::record(&all)
}

fn save_start(records: &str, test_save: &str, name: &str, stamp: &str) -> String {
    answer((|| {
        let places = places(records);
        whole(&places)?;
        let test = (!test_save.is_empty()).then(|| Path::new(test_save));
        let mut held = held();
        let s = start::start(&places, &mut held, test, name, stamp)?;
        let mut out = vec![
            s.save.to_string_lossy().into_owned(),
            s.how.to_string(),
            s.note.unwrap_or_default(),
            s.migrated_from.unwrap_or_default(),
        ];
        out.extend(s.tell);
        Ok(out)
    })())
}

fn save_problem(records: &str, name: &str) -> Option<String> {
    let problem = places(records).problem(name)?;
    let kind = match problem {
        Problem::ChosenGone(_) => "chosen",
        Problem::FolderUnreachable(_) => "folder",
        Problem::GameGone(_) => "game",
    };
    Some(wire::record(&[kind, &problem.text()]))
}

/// The folder the game saves in: the running game's, else the one the next start picks.
pub fn current(places: &Places) -> PathBuf {
    held().as_ref().map_or_else(|| places.current(), |l| l.save().to_path_buf())
}

fn has_save(records: &str) -> bool {
    migrate::has_save(&current(&places(records)))
}

fn export(records: &str, into: &str, stamp: &str) -> String {
    answer((|| {
        let places = places(records);
        whole(&places)?;
        let held = held();
        // without a running game the save is locked for the export alone
        let own = match held.as_ref() {
            Some(_) => None,
            None => {
                let lock = lock::lock(&places.current())?;
                journal::recover(&lock)?;
                Some(lock)
            }
        };
        let save = held.as_ref().or(own.as_ref()).ok_or("no save")?.save();
        let out = archive::export(save, &places.backups(), Path::new(into), &places.id, stamp)?;
        Ok(vec![out.zip.to_string_lossy().into_owned(), out.files.to_string(), out.bytes.to_string()])
    })())
}

fn newest_export(dirs: &[String]) -> Option<String> {
    let dirs: Vec<PathBuf> = dirs.iter().filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    archive::newest_zip(game::TITLE_ID, &dirs).map(|p| p.to_string_lossy().into_owned())
}

/// None when the zip is staged. `fd` stays the caller's.
fn stage_import(root: &str, fd: i32, stamp: &str) -> Option<String> {
    let staged = (|| {
        if fd < 0 || !Path::new(root).is_absolute() {
            return Err("The file cannot be read.".to_string());
        }
        // SAFETY: the caller's descriptor stays open for the call; it is only duplicated here.
        let own = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
        let held = held();
        archive::stage_import(Path::new(root), File::from(own), held.as_ref().map(Lock::save), stamp)
    })();
    staged.err()
}

/// Backs the running save up; only the process that holds its lock may.
fn guard_run(records: &str, stamp: &str) -> String {
    answer((|| {
        let places = places(records);
        whole(&places)?;
        let held = held();
        let save = held.as_ref().ok_or("The game's save is not open.")?.save();
        let backup = guard::run(save, &places.backups(), stamp)?;
        Ok(vec![backup.manifest.files().to_string(), backup.manifest.bytes().to_string()])
    })())
}

fn guard_is_save(name: &str) -> bool {
    held().as_ref().is_some_and(|l| guard::is_save_change(l.save(), name))
}

fn pc_list(dir: &str) -> String {
    let line = |(name, info): (String, Result<pc::Info, String>)| match info {
        Ok(i) => {
            let slot = i.slot.or_else(|| pc::slot_of(&name)).unwrap_or(0);
            wire::record(&[
                &name,
                "ok",
                &slot.to_string(),
                &i.month.to_string(),
                &i.day.to_string(),
                &i.level.to_string(),
            ])
        }
        Err(why) => wire::record(&[&name, "bad", &why]),
    };
    pc::list(Path::new(dir))
        .into_iter()
        .map(line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// None when the save waits for the next start.
fn pc_stage(root: &str, file: &str, slot: i32) -> Option<String> {
    if !Path::new(root).is_absolute() {
        return Some("The app's folder is not known.".into());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    pc::stage(
        Path::new(root),
        Path::new(file),
        u32::try_from(slot).unwrap_or(0),
        now,
    )
    .err()
}

fn pc_waiting(root: &str) -> Option<String> {
    let slots = pc::waiting(Path::new(root));
    (!slots.is_empty()).then(|| {
        slots
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    })
}

core!(Java_dev_p3r_Core_saveStart(env, records: Object, test: Object, name: Object, stamp: Object) -> Object {
    env.new_string(&save_start(&text(env, records), &text(env, test), &text(env, name), &text(env, stamp)))
});
core!(Java_dev_p3r_Core_saveRelease(_env) -> () { *held() = None; });
core!(Java_dev_p3r_Core_saveProblem(env, records: Object, name: Object) -> Object { optional(env, save_problem(&text(env, records), &text(env, name))) });
core!(Java_dev_p3r_Core_hasSave(env, records: Object) -> u8 { has_save(&text(env, records)).into() });
core!(Java_dev_p3r_Core_saveExport(env, records: Object, into: Object, stamp: Object) -> Object {
    env.new_string(&export(&text(env, records), &text(env, into), &text(env, stamp)))
});
core!(Java_dev_p3r_Core_newestExport(env, dirs: Object) -> Object { optional(env, newest_export(&env.strings(dirs))) });
core!(Java_dev_p3r_Core_stageImport(env, root: Object, fd: i32, stamp: Object) -> Object { optional(env, stage_import(&text(env, root), fd, &text(env, stamp))) });
core!(Java_dev_p3r_Core_importWaits(env, root: Object) -> u8 { archive::import_waits(Path::new(&text(env, root))).into() });
core!(Java_dev_p3r_Core_cancelImport(env, root: Object) -> () { archive::cancel_import(Path::new(&text(env, root))); });
core!(Java_dev_p3r_Core_takeImportFailed(env, root: Object) -> Object { optional(env, archive::take_import_failed(Path::new(&text(env, root)))) });
core!(Java_dev_p3r_Core_guardWaitMs(_env, since: i64) -> i64 { guard::wait_ms(u64::try_from(since).ok()) as i64 });
core!(Java_dev_p3r_Core_guardIsSave(env, name: Object) -> u8 { guard_is_save(&text(env, name)).into() });
core!(Java_dev_p3r_Core_guardRun(env, records: Object, stamp: Object) -> Object { env.new_string(&guard_run(&text(env, records), &text(env, stamp))) });
core!(Java_dev_p3r_Core_pcList(env, dir: Object) -> Object { env.new_string(&pc_list(&text(env, dir))) });
core!(Java_dev_p3r_Core_pcStage(env, root: Object, file: Object, slot: i32) -> Object { optional(env, pc_stage(&text(env, root), &text(env, file), slot)) });
core!(Java_dev_p3r_Core_pcWaiting(env, root: Object) -> Object { optional(env, pc_waiting(&text(env, root))) });
core!(Java_dev_p3r_Core_pcCancel(env, root: Object) -> () { pc::cancel(Path::new(&text(env, root))); });
