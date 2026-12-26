//! Which folder holds the save, and why it can be out of reach.

use super::journal::pending;
use super::{fsx, migrate, users};
use std::ffi::CString;
use std::path::{Path, PathBuf};

/// Ends the sentence of a refused start.
pub const NOT_STARTED: &str = "The game was not started, so it does not start on an older save or a new empty one.";

/// The app's folders and the stored values that name a save.
pub struct Places {
    /// The app's external files folder.
    pub app_root: PathBuf,
    /// The path on the game's card.
    pub game: PathBuf,
    /// The title ID the save belongs to, as the game's card writes it.
    pub id: String,
    /// `folder_save_<id>`: a folder picked for this game by an older version.
    pub chosen: Option<PathBuf>,
    /// `save_dir`: an older version's folder for every game's save.
    pub saves_root: Option<String>,
    /// `save_migrated@<id>`.
    pub migrated_from: Option<String>,
    /// The app has All files access.
    pub all_files: bool,
}

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// The picked save folder; holds its name.
    ChosenGone(String),
    /// The saves folder cannot be read.
    FolderUnreachable(String),
    /// The saves folder is there, this game's folder in it is not.
    GameGone(String),
}

impl Problem {
    pub fn text(&self) -> String {
        match self {
            Problem::ChosenGone(name) => chosen_gone_text(name),
            Problem::FolderUnreachable(why) | Problem::GameGone(why) => why.clone(),
        }
    }
}

pub fn chosen_gone_text(name: &str) -> String {
    format!("The save folder {name} cannot be found: an SD card that is out, or a folder that was moved or renamed? Put it back where it was.")
}

/// Strictly inside the app's own storage, by the paths as written.
pub fn in_app(app_root: &Path, p: &Path) -> bool {
    let absolute = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let (root, p) = (absolute(app_root), absolute(p));
    p != root && p.starts_with(root)
}

/// Whether the app may write `dir`, or make it.
pub fn writable(dir: &Path) -> bool {
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let Some(there) = absolute.ancestors().find(|d| d.exists()) else { return false };
    let Ok(c) = CString::new(there.as_os_str().as_encoded_bytes()) else { return false };
    // SAFETY: a NUL-terminated path.
    there.is_dir() && unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0
}

fn trimmed_root(root: &str) -> &str {
    let mut s = root.trim();
    while s.len() > 1 && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    s
}

/// A save holds anything: a main or device save, another user's, or an unfinished swap.
pub fn holds(save: &Path) -> bool {
    migrate::has_save(save) || pending(save) || users::others(save).iter().any(|u| fsx::has_files(u))
}

impl Places {
    fn saves_root(&self) -> Option<&str> {
        self.saves_root.as_deref().filter(|s| !s.is_empty())
    }

    /// The save in app storage.
    pub fn app_save(&self) -> PathBuf {
        self.app_root.join("saves").join(&self.id)
    }

    /// `<saves folder>/<TITLE ID>`.
    pub fn in_saves_root(&self) -> Option<PathBuf> {
        let valid = self.id.len() == 16 && self.id.bytes().all(|c| c.is_ascii_hexdigit());
        self.saves_root().filter(|_| valid).map(|r| Path::new(r).join(self.id.to_ascii_uppercase()))
    }

    /// The file that says which saves folder this game lives in, so a folder gone there is told from one
    /// that never held the game.
    pub fn record(&self) -> PathBuf {
        self.app_root.join("saves-folder").join(self.id.to_ascii_uppercase())
    }

    /// Whether the game played from this saves folder, or was copied into it.
    pub fn lives_in_saves_root(&self) -> bool {
        let Some(root) = self.saves_root() else { return false };
        fsx::read_text(&self.record()).is_ok_and(|r| trimmed_root(&r) == trimmed_root(root))
    }

    /// A start played `dir`: noted when it is the game's folder in the saves folder.
    pub fn note_played(&self, dir: &Path) {
        let Some(root) = self.saves_root() else { return };
        if !self.in_saves_root().is_some_and(|own| fsx::same(dir, &own)) {
            return;
        }
        let file = self.record();
        let tmp = file.with_file_name(format!(".{}.tmp", self.id.to_ascii_uppercase()));
        let done = file
            .parent()
            .map_or(Ok(()), fsx::make_dirs)
            .and_then(|()| fsx::write_synced(&tmp, trimmed_root(root).as_bytes()))
            .and_then(|()| fsx::rename(&tmp, &file));
        if let Err(e) = done {
            log!("{}: cannot note that its save lives in {root}: {e}", self.id);
        }
    }

    /// Why the saves folder cannot be used now; `None` when it can, or none is set.
    pub fn saves_root_unreachable(&self) -> Option<String> {
        let root = self.saves_root()?;
        if !self.all_files && !fsx::inside(Path::new(root), &self.app_root) {
            return Some(format!(
                "The saves folder {root} needs All files access, which the app does not have now. Allow it again in Android's settings."
            ));
        }
        (!Path::new(root).is_dir()).then(|| format!("The saves folder {root} cannot be reached: an SD card that is out, or a folder renamed or moved? Put it back where it was."))
    }

    /// Why this game's default save cannot be used. `name`: the game's, for the sentence.
    fn saves_folder_problem(&self, name: &str) -> Option<Problem> {
        if let Some(why) = self.saves_root_unreachable() {
            return Some(Problem::FolderUnreachable(why));
        }
        let root = self.saves_root()?;
        if self.chosen.is_some() || !self.lives_in_saves_root() {
            return None;
        }
        let folder = self.id.to_ascii_uppercase();
        (!Path::new(root).join(&folder).is_dir()).then(|| {
            Problem::GameGone(format!(
                "The folder {folder} in the saves folder {root} is gone, and {name} played its save from there. Was it moved, deleted, or removed by a sync app? Put it back."
            ))
        })
    }

    /// The picked folder, when it is gone or out of the app's reach. It is never made again by itself.
    fn chosen_gone(&self) -> Option<Problem> {
        let dir = self.chosen.as_deref()?;
        if !self.all_files && !in_app(&self.app_root, dir) {
            return Some(Problem::FolderUnreachable(format!(
                "The save folder {} needs All files access, which the app does not have now. Allow it again in Android's settings.",
                dir.display()
            )));
        }
        (!dir.is_dir()).then(|| Problem::ChosenGone(dir.display().to_string()))
    }

    /// What stands between the player and a start, as far as the save goes.
    pub fn problem(&self, name: &str) -> Option<Problem> {
        if let Some(p) = self.chosen_gone() {
            return Some(p);
        }
        if self.chosen.is_some() {
            return None;
        }
        self.saves_folder_problem(name)
    }

    /// The default save (no folder picked): the saves folder's, unless the app's holds a save and the
    /// saves folder's holds none, so a save is never hidden. Out of reach, it stays the saves folder's.
    pub fn default_save(&self) -> PathBuf {
        let app = self.app_save();
        let Some(folder) = self.in_saves_root() else { return app };
        if self.saves_root_unreachable().is_some() {
            return folder;
        }
        if fsx::same(&folder, &app) {
            return app;
        }
        if self.lives_in_saves_root() || holds(&folder) || !holds(&app) { folder } else { app }
    }

    fn beside_game(&self, folder: &str) -> PathBuf {
        let game = std::path::absolute(&self.game).unwrap_or_else(|_| self.game.clone());
        game.parent().unwrap_or(Path::new("/")).join(folder).join(&self.id)
    }

    /// Where version 0.1.0 kept the save.
    pub fn old_default(&self) -> PathBuf {
        self.beside_game("saves-test")
    }

    pub fn seed(&self) -> PathBuf {
        self.beside_game("save-seed")
    }

    /// The first versions' private save.
    pub fn private_save(&self) -> PathBuf {
        self.app_root.join("save").join(&self.id)
    }

    /// The save the next start uses, while the game is not running.
    pub fn current(&self) -> PathBuf {
        if let Some(dir) = &self.chosen {
            return dir.clone();
        }
        let (app, old) = (self.default_save(), self.old_default());
        if self.migrated_from.is_none() && migrate::needed(&old, &app) { old } else { app }
    }

    /// Where backups go: beside the game, so they outlive an uninstall, when the app may write there,
    /// else the app's own folder.
    pub fn backups(&self) -> PathBuf {
        let shared = self.beside_game("save-backups");
        if self.all_files && writable(&shared) && !in_app(&self.app_root, &shared) {
            shared
        } else {
            self.app_root.join("save-backups").join(&self.id)
        }
    }
}
