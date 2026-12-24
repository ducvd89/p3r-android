//! The one-time copy of a save from the old default beside the game into the app's own storage. The old
//! folder is only read. Never over a save; a failure leaves no half save to play from.

use super::fsx::{self, Context};
use super::journal::{self, pending};
use super::lock::lock;
use super::manifest::{self, Manifest};
use super::{DEVICE, MAIN, Result, device, existing_parts};
use std::path::{Path, PathBuf};

pub enum Migration {
    /// Play the new save.
    Copied {
        files: u64,
        bytes: u64,
    },
    /// Nothing copied, play the new save.
    AlreadyThere,
    NoOldSave,
    /// Play the old folder for this start.
    Failed(String),
}

/// Whether a save folder (main or its device save) holds any file.
pub fn has_save(save: &Path) -> bool {
    fsx::has_files(save) || fsx::has_files(&device(save))
}

/// Whether the next start would copy the old save.
pub fn needed(old: &Path, app: &Path) -> bool {
    !fsx::same(old, app) && !fsx::has_files(app) && !pending(app) && has_save(old)
}

/// `<parent>/.<name>.migrate`
pub fn staging(app: &Path) -> PathBuf {
    let app = std::path::absolute(app).unwrap_or_else(|_| app.to_path_buf());
    let name = app.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    app.with_file_name(format!(".{name}.migrate"))
}

/// The state that needs no copy, if any.
fn nothing_to_do(old: &Path, app: &Path) -> Option<Migration> {
    if fsx::has_files(app) || pending(app) {
        return Some(Migration::AlreadyThere);
    }
    (!has_save(old)).then_some(Migration::NoOldSave)
}

pub fn migrate(old: &Path, app: &Path) -> Migration {
    if fsx::same(old, app) {
        return Migration::AlreadyThere;
    }
    if let Some(state) = nothing_to_do(old, app) {
        return state;
    }
    copy_locked(old, app).unwrap_or_else(Migration::Failed)
}

fn copy_locked(old: &Path, app: &Path) -> Result<Migration> {
    let _app_lock = lock(app)?;
    let _old_lock = lock(old)?;
    if let Some(state) = nothing_to_do(old, app) {
        return Ok(state);
    }
    if journal::unfinished(old) {
        return Err(format!(
            "the save in {} has an unfinished commit or restore: it is finished at this start, and copied at the next",
            old.display()
        ));
    }
    // it is replaced below, so it has to be readable and without a file
    if fsx::exists(app) && manifest::scan(app)?.files() > 0 {
        return Ok(Migration::AlreadyThere);
    }
    let parts = existing_parts(old)?;
    let want = manifest::scan_parts(&parts)?;
    let app_device = device(app);
    if fsx::exists(&app_device) {
        manifest::scan(&app_device)?;
    }
    // left by a copy that stopped between its two renames: the old device save's exact copy
    if fsx::has_files(&app_device) {
        let diff = if parts.iter().any(|(p, _)| *p == DEVICE) {
            want.sub(DEVICE).diff(&manifest::scan(&app_device)?)
        } else {
            Some("the old save has none".into())
        };
        if let Some(d) = diff {
            return Err(format!(
                "{} holds a device save but {} has no save, and it is not a copy of {} ({d})",
                app_device.display(),
                app.display(),
                device(old).display()
            ));
        }
    }
    let stage = staging(app);
    let moved = move_in(&parts, &want, &stage, app);
    if fsx::exists(&stage) {
        fsx::delete_tree(&stage);
    }
    moved?;
    Ok(Migration::Copied {
        files: want.files(),
        bytes: want.bytes(),
    })
}

fn move_in(parts: &[(&'static str, PathBuf)], want: &Manifest, stage: &Path, app: &Path) -> Result<()> {
    if fsx::exists(stage) {
        fsx::delete_tree(stage);
    }
    if fsx::exists(stage) {
        return Err(format!("cannot clear {}", stage.display()));
    }
    fsx::make_dirs(stage)?;
    for (part, from) in parts {
        fsx::copy_tree(from, &stage.join(part), false)?;
    }
    if let Some(d) = want.diff(&manifest::scan(stage)?) {
        return Err(format!("the copy does not match the save ({d})"));
    }
    if let Some(d) = want.diff(&manifest::scan_parts(parts)?) {
        return Err(format!("the save changed while it was copied ({d})"));
    }
    // device first, main last: the main save appearing is the commit
    let (app_device, staged_device, staged_main) = (device(app), stage.join(DEVICE), stage.join(MAIN));
    if fsx::exists(&app_device) {
        fsx::delete_tree(&app_device);
    }
    if staged_device.is_dir() {
        fsx::rename(&staged_device, &app_device)?;
    }
    if fsx::exists(app) {
        fsx::delete_tree(app);
    }
    if fsx::exists(app) {
        return Err(format!("cannot clear the empty {}", app.display()));
    }
    if staged_main.is_dir() {
        fsx::rename(&staged_main, app)?;
    } else {
        std::fs::create_dir_all(app).at("cannot create", app)?;
    }
    app.parent().inspect(|d| fsx::sync_dir(d));
    let now: Vec<_> = parts.iter().map(|(p, _)| (*p, if *p == MAIN { app.to_path_buf() } else { app_device.clone() })).collect();
    if let Some(d) = want.diff(&manifest::scan_parts(&now)?) {
        fsx::delete_tree(app);
        fsx::delete_tree(&app_device);
        return Err(format!("the app's copy does not match the save after the move ({d})"));
    }
    Ok(())
}
