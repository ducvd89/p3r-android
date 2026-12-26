//! What only Android or the file system knows, handed over by Java.
//!
//! One record a line (`wire`): `name TAB value...`; a name that repeats (`driver`, `pad`, `guide`, `release`,
//! `started`) is a list. Unknown names are ignored, so Java may hand over more than is read.

use crate::wire;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Driver {
    /// The folder's name under gpu_drivers: what a stored choice names.
    pub dir: String,
    pub name: String,
    pub version: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pad {
    pub map: String,
    /// Index into the rumble strengths.
    pub rumble: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Touch {
    pub mode: i32,
    pub opacity: i32,
    pub size: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Releases {
    #[default]
    Listing,
    Failed(String),
    /// (asset name, bytes)
    Listed(Vec<(String, u64)>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    /// `idle`, `checking`, `none`, `found`, `paused`, `running`, `ready`, `installing`, `failed`
    pub phase: String,
    pub tag: Option<String>,
    pub done: u64,
    pub total: u64,
    /// A failed phase: the reason's title and message, and whether a new download is the fix.
    pub title: String,
    pub problem: Option<String>,
    pub again: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    // folders and files of this run
    pub build_tag: String,
    pub build_commit: String,
    pub romfs: String,
    pub save_dir: String,
    pub temp_dir: String,
    pub aoc_dir: String,
    /// The app's external files folder (HOME).
    pub home: String,
    pub cache_dir: String,
    /// The app's private files folder.
    pub files_dir: String,
    /// The translations the app carries.
    pub translations_dir: String,
    pub ctl_file: String,
    pub exit_record: String,
    pub shdump_dir: String,
    pub enemies_file: String,
    /// The shipped profile folder: the start writes the pair files there itself.
    pub profile_dir: String,
    pub profile_pairs: String,
    pub profile_programs: String,
    pub profile_manifest: String,
    pub font_dir: Option<String>,
    /// The firmware fonts of an earlier setup: standard.ttf, nintendo_ext.ttf.
    pub shared_font: bool,
    pub shared_font_ext: bool,
    pub lsfg_dll: Option<String>,
    pub bf_model: Option<String>,
    /// The players' env files, whole.
    pub env_txt: String,
    pub env_game_txt: String,
    /// The header of the pack's main.fixups.tsv, `None` without a pack.
    pub fixups: Option<String>,
    // the phone
    pub drivers: Vec<Driver>,
    /// The screen the game shows on, in its own pixels; 0 x 0 when not known.
    pub screen: (i32, i32),
    /// How far the camera reaches into the screen from one of its ends, in the same pixels.
    pub cutout: i32,
    pub phone_language: String,
    /// The game's NACP SupportedLanguageFlag, 0 when not known.
    pub guide_installed: bool,
    // the menu
    pub live: bool,
    /// The settings part of the options the running game started with.
    pub started: Vec<(String, String)>,
    pub fps_cap_live: Option<i32>,
    pub frame_gen_status: String,
    pub lsfg_build: bool,
    pub pads: Vec<Pad>,
    pub touch: Option<Touch>,
    pub volume: Option<(i32, i32)>,
    /// (file name, title)
    pub guides: Vec<(String, String)>,
    /// The guide imported last.
    pub guide_newest: Option<String>,
    pub save_busy: bool,
    pub import_pending: bool,
    /// The newest export of this game's save.
    pub export_zip: Option<String>,
    /// The slots a PC save waits for, as a list to read.
    pub pc_waiting: Option<String>,
    /// The save's folder, when it is not the app's own.
    pub save_folder: Option<String>,
    /// A Steam sign-in is kept.
    pub steam_login: bool,
    pub has_save: bool,
    /// A frame dump was asked for: whether the file is there.
    pub shot: Option<bool>,
    /// Date and time for a new file's name.
    pub stamp: String,
    pub driver_work: Option<String>,
    /// What the guide being prepared is at.
    pub guide_work: Option<String>,
    pub releases: Releases,
    pub update: Update,
    pub version: String,
    pub up_to_date: bool,
    pub updater_available: bool,
    pub can_install: bool,
}

impl Facts {
    pub fn decode(bytes: &[u8]) -> Facts {
        let mut f = Facts::default();
        for line in String::from_utf8_lossy(bytes).lines() {
            let r = wire::fields(line);
            let Some((name, rest)) = r.split_first() else { continue };
            f.set(name, rest);
        }
        f
    }

    fn set(&mut self, name: &str, v: &[String]) {
        let at = |i: usize| v.get(i).cloned().unwrap_or_default();
        let first = at(0);
        let some = || (!first.is_empty()).then(|| first.clone());
        let flag = first == "1";
        let num = |i: usize| at(i).parse::<i64>().unwrap_or(0);
        match name {
            "build_tag" => self.build_tag = first,
            "build_commit" => self.build_commit = first,
            "romfs" => self.romfs = first,
            "save_dir" => self.save_dir = first,
            "temp_dir" => self.temp_dir = first,
            "aoc_dir" => self.aoc_dir = first,
            "home" => self.home = first,
            "cache_dir" => self.cache_dir = first,
            "files_dir" => self.files_dir = first,
            "translations_dir" => self.translations_dir = first,
            "ctl_file" => self.ctl_file = first,
            "exit_record" => self.exit_record = first,
            "shdump_dir" => self.shdump_dir = first,
            "enemies_file" => self.enemies_file = first,
            "profile_dir" => self.profile_dir = first,
            "profile_pairs" => self.profile_pairs = first,
            "profile_programs" => self.profile_programs = first,
            "profile_manifest" => self.profile_manifest = first,
            "font_dir" => self.font_dir = some(),
            "shared_font" => self.shared_font = flag,
            "shared_font_ext" => self.shared_font_ext = flag,
            "lsfg_dll" => self.lsfg_dll = some(),
            "bf_model" => self.bf_model = some(),
            "env_txt" => self.env_txt = first,
            "env_game_txt" => self.env_game_txt = first,
            "fixups" => self.fixups = Some(first),
            "driver" => self.drivers.push(Driver {
                dir: first,
                name: at(1),
                version: at(2),
                path: at(3),
            }),
            "screen" => self.screen = (num(0) as i32, num(1) as i32),
            "cutout" => self.cutout = num(0) as i32,
            "phone_language" => self.phone_language = first,
            "guide_installed" => self.guide_installed = flag,
            "live" => self.live = flag,
            "started" => self.started.push((first, at(1))),
            "fps_cap_live" => self.fps_cap_live = first.parse().ok(),
            "frame_gen_status" => self.frame_gen_status = first,
            "lsfg_build" => self.lsfg_build = flag,
            "pad" => self.pads.push(Pad {
                map: first,
                rumble: num(1).max(0) as usize,
            }),
            "touch" => {
                self.touch = Some(Touch {
                    mode: num(0) as i32,
                    opacity: num(1) as i32,
                    size: num(2) as i32,
                })
            }
            "volume" => self.volume = Some((num(0) as i32, num(1) as i32)),
            "guide" => self.guides.push((first, at(1))),
            "guide_newest" => self.guide_newest = some(),
            "save_busy" => self.save_busy = flag,
            "import_pending" => self.import_pending = flag,
            "export_zip" => self.export_zip = some(),
            "pc_waiting" => self.pc_waiting = some(),
            "save_folder" => self.save_folder = some(),
            "has_save" => self.has_save = flag,
            "steam_login" => self.steam_login = flag,
            "shot" => self.shot = Some(flag),
            "stamp" => self.stamp = first,
            "driver_work" => self.driver_work = some(),
            "guide_work" => self.guide_work = some(),
            "releases_failed" => self.releases = Releases::Failed(first),
            "releases_listed" => {
                if !matches!(self.releases, Releases::Listed(_)) {
                    self.releases = Releases::Listed(Vec::new());
                }
            }
            "release" => {
                if !matches!(self.releases, Releases::Listed(_)) {
                    self.releases = Releases::Listed(Vec::new());
                }
                if let Releases::Listed(l) = &mut self.releases {
                    l.push((first, num(1).max(0) as u64));
                }
            }
            "update" => {
                self.update = Update {
                    phase: first,
                    tag: Some(at(1)).filter(|t| !t.is_empty()),
                    done: num(2).max(0) as u64,
                    total: num(3).max(0) as u64,
                    title: at(4),
                    problem: Some(at(5)).filter(|t| !t.is_empty()),
                    again: at(6) == "1",
                }
            }
            "version" => self.version = first,
            "up_to_date" => self.up_to_date = flag,
            "updater_available" => self.updater_available = flag,
            "can_install" => self.can_install = flag,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_flags_are_read() {
        let f = Facts::decode(b"romfs\ta\\nb\ndriver\td\tN\tv\t/p\nstarted\tK\tV\nrelease\tx.zip\t5\nshot\t0\nfont_dir\t\nunknown\t1\n");
        assert_eq!(f.romfs, "a\nb");
        assert_eq!(f.drivers[0].path, "/p");
        assert_eq!(f.started, [("K".to_string(), "V".to_string())]);
        assert_eq!(f.releases, Releases::Listed(vec![("x.zip".into(), 5)]));
        assert_eq!(f.shot, Some(false));
        assert_eq!(f.font_dir, None);
    }
}
