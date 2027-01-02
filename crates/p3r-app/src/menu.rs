//! The side menu without its drawing: pages, rows, and what left / right and a press do.

use crate::facts::{Facts, Releases};
use crate::game;
use crate::launch;
use crate::pads::map::{Face, MAP_XBOX, confirm_back, face, over, with_face};
use crate::settings::store::{Change, LAUNCHER, Stored, Value};
use crate::settings::table::{self, Kind, Mark, SYSTEM_DRIVER, Setting, Step};
use crate::settings::{Ctx, Effect};
use crate::wire;

const NEXT_START: &str = " - next start";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Main,
    Graphics,
    FrameGen,
    Controls,
    Touch,
    Audio,
    Screen,
    App,
    Steam,
    Debug,
    Driver,
    DriverGet,
    Language,
}

const PAGES: [(Page, &str, &str); 13] = [
    (Page::Main, "main", ""),
    (Page::Graphics, "graphics", "Graphics"),
    (Page::FrameGen, "framegen", "Frame generation"),
    (Page::Controls, "controls", "Controls"),
    (Page::Touch, "touch", "On-screen controls"),
    (Page::Audio, "audio", "Audio"),
    (Page::Screen, "screen", "Second screen"),
    (Page::App, "app", "App & save data"),
    (Page::Steam, "steam", "Steam and PC saves"),
    (Page::Debug, "debug", "Debug"),
    (Page::Driver, "driver", "Graphics"),
    (Page::DriverGet, "driver_get", "Graphics"),
    (Page::Language, "language", "Game language"),
];

impl Page {
    pub fn from_name(name: &str) -> Option<Page> {
        PAGES.iter().find(|p| p.1 == name).map(|p| p.0)
    }

    pub fn name(self) -> &'static str {
        PAGES.iter().find(|p| p.0 == self).map_or("", |p| p.1)
    }

    /// The heading over the page's rows.
    pub fn title(self) -> &'static str {
        PAGES.iter().find(|p| p.0 == self).map_or("", |p| p.2)
    }

    /// Where Back goes; `None` closes the menu.
    pub fn parent(self) -> Option<Page> {
        match self {
            Page::Main => None,
            Page::Driver => Some(Page::Graphics),
            Page::DriverGet => Some(Page::Driver),
            _ => Some(Page::Main),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowKind {
    Choice,
    Toggle,
    Action,
    Category,
    Back,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub kind: RowKind,
    pub label: String,
    pub value: String,
    pub help: &'static str,
    /// A toggle's state.
    pub on: bool,
    pub dim: bool,
}

fn row(id: impl Into<String>, kind: RowKind, label: impl Into<String>, value: impl Into<String>) -> Row {
    Row {
        id: id.into(),
        kind,
        label: label.into(),
        value: value.into(),
        help: "",
        on: false,
        dim: false,
    }
}

fn action(id: &str, label: &str, value: &str) -> Row {
    row(id, RowKind::Action, label, value)
}

/// One record a row: `id kind label value help on dim`, kind 0 choice, 1 toggle, 2 action, 3 category, 4 back,
/// 5 close.
pub fn encode(rows: &[Row]) -> Vec<u8> {
    let line = |r: &Row| {
        wire::record(&[
            &r.id,
            &(r.kind as u8).to_string(),
            &r.label,
            &r.value,
            r.help,
            if r.on { "1" } else { "0" },
            if r.dim { "1" } else { "0" },
        ])
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n").into_bytes()
}

struct Menu<'a> {
    c: Ctx<'a>,
    s: &'a Stored,
    f: &'a Facts,
}

impl<'a> Menu<'a> {
    fn new(s: &'a Stored, f: &'a Facts) -> Menu<'a> {
        Menu { c: Ctx { s, f }, s, f }
    }

    fn suffix(&self, setting: &Setting) -> &'static str {
        let differs = match setting.mark {
            Mark::None => false,
            Mark::Live => !self.f.live,
            Mark::Start(name) => self.start_differs(&[name]),
            Mark::Starts(names) => self.start_differs(names),
        };
        if differs { NEXT_START } else { "" }
    }

    /// The next start gives the game other values than this run has.
    fn start_differs(&self, names: &[&str]) -> bool {
        let next = || launch::plan(self.s, self.f);
        !self.f.started.is_empty() && names.iter().any(|n| next().value(n) != launch::value(&self.f.started, n))
    }

    fn setting(&self, id: &str) -> Row {
        let t = table::find(id).expect("a setting of the table");
        let v = (t.get)(&self.c);
        let mut value = (t.text)(&self.c, v) + self.suffix(t);
        // the host fell back: the dll or the driver cannot run 4.0
        if id == "fg_engine" && self.suffix(t).is_empty() && table::lsfg_engine(&self.c) == "lsfg4" && self.f.frame_gen_status.contains("LSFG 3.1 instead") {
            value = "LSFG 4.0 failed, 3.1 runs".into();
        }
        let kind = if t.kind == Kind::Toggle { RowKind::Toggle } else { RowKind::Choice };
        Row {
            help: t.help,
            on: t.kind == Kind::Toggle && v != 0,
            dim: (t.dim)(&self.c),
            ..row(id, kind, t.label, value)
        }
    }

    fn graphics(&self) -> Vec<Row> {
        let groups = [
            &game::UE_RES,
            &game::UE_UPSCALE,
            &game::UE_SHADOW,
            &game::UE_SHADOW_FEW,
            &game::UE_GLOW,
            &game::UE_TEXTURE,
            &game::UE_EFFECTS,
            &game::UE_DISTANCE,
        ];
        let mut out = vec![self.setting("fps_cap"), self.setting("output")];
        for g in groups {
            out.push(self.setting(g.id));
            if g.id == game::UE_TEXTURE.id {
                out.push(self.setting(game::TEX_BUDGET.env));
            }
        }
        out.push(self.setting("crt"));
        out.push(action(
            "driver",
            "GPU driver",
            &format!("{} ›", table::driver_label(&self.c, table::driver_choice_stored(self.s))),
        ));
        out.push(self.setting("overlay"));
        out.push(self.setting("pso_async"));
        out
    }

    fn frame_gen(&self) -> Vec<Row> {
        if !self.f.lsfg_build {
            return vec![Row {
                dim: true,
                ..row("multiplier", RowKind::Choice, "Multiplier", "Not in this build")
            }];
        }
        let mut out: Vec<Row> = ["fg_engine", "multiplier", "lsfg_target", "lsfg_flow", "bf_perf", "bf_fp16"]
            .iter()
            .map(|id| self.setting(id))
            .collect();
        let label = if self.f.lsfg_dll.is_some() {
            "Choose another Lossless.dll"
        } else {
            "Choose Lossless.dll"
        };
        out.push(action("lsfg_dll", label, "›"));
        out
    }

    fn controls(&self) -> Vec<Row> {
        let face = match face(&layout_map(&self.c)) {
            Some(Face::Xbox) => "Xbox (A bottom)",
            Some(Face::Nintendo) => "Nintendo (A right)",
            None => "Custom",
        };
        vec![
            row("button_layout", RowKind::Choice, "Button layout", face),
            self.setting("rumble"),
            self.setting("rumble_strength"),
        ]
    }

    fn touch(&self) -> Vec<Row> {
        let mut out: Vec<Row> = ["touch_mode", "touch_opacity", "touch_size"].iter().map(|id| self.setting(id)).collect();
        out.push(action("edit_layout", "Edit layout", "›"));
        out.push(action("reset_layout", "Reset layout", "›"));
        out
    }

    fn screen(&self) -> Vec<Row> {
        let mut out: Vec<Row> = ["bottom_screen", "guide_float", "guide_alpha"].iter().map(|id| self.setting(id)).collect();
        if self.f.guides.len() > 1 {
            out.push(self.setting("guide_use"));
        }
        let work = self.f.guide_work.as_deref().unwrap_or("›");
        out.push(action("prepare_guide", &format!("Prepare the guide ({})", game::GUIDE_SITE), work));
        out.push(action("import_guide", if self.f.guide_installed { "Import another guide" } else { "Import a guide" }, "›"));
        out
    }

    fn app(&self) -> Vec<Row> {
        let working = if self.f.save_busy { "Working" } else { "›" };
        let import = if self.f.save_busy {
            "Working"
        } else if self.f.import_pending {
            "Next start"
        } else {
            "›"
        };
        // the folder that was picked; the save's own in it has the title's number for a name
        vec![
            self.setting("pause_return"),
            action("save_folder", "Save folder", &format!("{} ›", self.f.save_folder.as_deref().unwrap_or("App only"))),
            action("export_save", "Export save", working),
            action("import_save", "Import save", import),
            action("quit", "Quit game", "›"),
        ]
    }

    fn steam(&self) -> Vec<Row> {
        let waiting = self.f.pc_waiting.as_ref().map_or("›".to_string(), |s| format!("Slot {s} at next start"));
        let mut out = vec![
            Row {
                help: "From your Steam Cloud, or from a SaveData file of your PC.",
                ..action("import_pc", "Import a PC save", &waiting)
            },
            Row {
                dim: !self.f.has_save,
                help: "Puts one of your saves into your Steam Cloud, for the PC version. You need the game on Steam. Not made or approved by Valve.",
                ..action("upload_pc", "Upload a save to Steam", if self.f.has_save { "›" } else { "No save yet" })
            },
            self.setting("steam_stay"),
        ];
        if self.f.steam_login {
            out.push(action("steam_out", "Sign out of Steam", "›"));
        }
        out
    }

    fn debug(&self) -> Vec<Row> {
        let shot = match self.f.shot {
            None => "›",
            Some(true) => "Saved",
            Some(false) => "Requested",
        };
        vec![
            Row {
                dim: !self.f.live,
                ..action("dump_frame", "Dump next frame", shot)
            },
            self.setting(game::SKIP_WARNINGS.env),
            self.setting(game::SKIP_MOVIE.env),
            self.setting("occlusion"),
        ]
    }

    fn driver(&self) -> Vec<Row> {
        let mut out = vec![self.setting("gpu_driver")];
        if let Some(d) = chosen_driver(&self.c) {
            out.push(action("driver_remove", &format!("Remove {}", d.name), ""));
        }
        let work = self.f.driver_work.as_deref().unwrap_or("›");
        out.push(action("driver_zip", "Install from a .zip file", work));
        out.push(action("driver_github", "Download from GitHub", work));
        out
    }

    fn driver_get(&self) -> Vec<Row> {
        match &self.f.releases {
            Releases::Listing => vec![action("none", "Reading the releases…", "")],
            Releases::Failed(why) => vec![action("retry", "Try again", why)],
            Releases::Listed(list) if list.is_empty() => vec![action("none", "No driver .zip in the releases", "")],
            Releases::Listed(list) => list
                .iter()
                .enumerate()
                .map(|(i, (name, size))| {
                    let value = self.f.driver_work.clone().unwrap_or_else(|| format!("{:.0} MB ›", *size as f64 / 1048576.0));
                    action(&format!("release:{i}"), strip_zip(name), &value)
                })
                .collect(),
        }
    }

    fn language(&self) -> Vec<Row> {
        let now = table::language(&self.c);
        let line = |(i, l): (usize, &game::Language)| action(&format!("language:{}", l.code), &l.label(), if i == now { "Chosen" } else { "" });
        game::LANGUAGES.iter().enumerate().map(line).collect()
    }

    /// The main page: the language, the categories, the app's update and Close.
    fn main(&self) -> Vec<Row> {
        let pages = [
            Page::Graphics,
            Page::FrameGen,
            Page::Controls,
            Page::Touch,
            Page::Audio,
            Page::Screen,
            Page::App,
            Page::Steam,
            Page::Debug,
        ];
        // first, so that it is found in any language; a list of its own: a step at a time would ask for a restart at every one
        let language = self.setting("language");
        let mut out = vec![Row {
            kind: RowKind::Action,
            value: format!("{} ›", language.value),
            ..language
        }];
        let shown = pages.iter().filter(|&&p| p != Page::Touch || self.f.touch.is_some());
        out.extend(shown.map(|p| row(format!("page:{}", p.name()), RowKind::Category, p.title(), "")));
        out.push(action("update", "App update", &update_text(self.f)));
        out.push(row("close", RowKind::Close, "Close menu", ""));
        out
    }
}

fn strip_zip(name: &str) -> &str {
    let cut = name.len().saturating_sub(4);
    if name.get(cut..).is_some_and(|e| e.eq_ignore_ascii_case(".zip")) {
        &name[..cut]
    } else {
        name
    }
}

pub fn rows(page: Page, s: &Stored, f: &Facts) -> Vec<Row> {
    let s = upgraded(s);
    let m = Menu::new(&s, f);
    let mut out = match page {
        Page::Main => return m.main(),
        Page::Graphics => m.graphics(),
        Page::FrameGen => m.frame_gen(),
        Page::Controls => m.controls(),
        Page::Touch => m.touch(),
        Page::Audio => vec![m.setting("volume"), m.setting("mix_audio")],
        Page::Screen => m.screen(),
        Page::App => m.app(),
        Page::Steam => m.steam(),
        Page::Debug => m.debug(),
        Page::Driver => m.driver(),
        Page::DriverGet => m.driver_get(),
        Page::Language => m.language(),
    };
    out.push(row("back", RowKind::Back, "Back", ""));
    out
}

/// The status block's last lines: the scene's size and the bottom screen.
pub fn status(s: &Stored, f: &Facts) -> [String; 2] {
    let s = upgraded(s);
    let res = (table::group_choice(&s, &game::UE_RES) as usize)
        .checked_sub(1)
        .map_or("100 %".into(), |i| game::UE_RES.members[i].label.replace('%', " %"));
    let guide = if table::bottom_guide(&Ctx { s: &s, f }) { "guide" } else { "off" };
    [format!("Scene resolution {res}"), format!("Bottom screen: {guide}")]
}

/// The code of the language chosen for the game, which the menu is shown in.
pub fn shown_in(s: &Stored, f: &Facts) -> &'static str {
    game::LANGUAGES[table::language(&Ctx { s, f })].code
}

/// The preferences as they read after the upgrades a first access makes.
fn upgraded(s: &Stored) -> Stored {
    let mut out = s.clone();
    out.apply(&launch::upgrades(s));
    out
}

// ---- left / right

/// `dir` is -1 or 1. A row that is no setting, or has nothing to choose, does nothing but say why.
pub fn change(id: &str, dir: i32, s: &Stored, f: &Facts) -> Effect {
    let writes = launch::upgrades(s);
    let s = upgraded(s);
    let c = Ctx { s: &s, f };
    let mut fx = if id == "button_layout" { button_layout(&c) } else { step(id, dir, &c) };
    // the upgrades go first: the change is written over them
    fx.writes.splice(0..0, writes);
    fx
}

fn step(id: &str, dir: i32, c: &Ctx) -> Effect {
    let mut fx = Effect::default();
    let Some(t) = table::find(id) else { return fx };
    let values = (t.values)(c);
    if values.is_empty() {
        if id == "rumble_strength" {
            fx.note("Connect a controller first. The phone's own vibration has no strength setting.");
        }
        return fx;
    }
    let cur = (t.get)(c);
    let next = next_value(t.step, &values, cur, dir);
    (t.set)(c, next, &mut fx);
    fx
}

fn next_value(step: Step, values: &[i64], cur: i64, dir: i32) -> i64 {
    let n = values.len() as i64;
    let at = values.iter().position(|&v| v == cur).map(|i| i as i64);
    let index = match step {
        Step::Wrap => (at.unwrap_or(0) + i64::from(dir)).rem_euclid(n),
        Step::WrapFromFirst => at.map_or(0, |i| (i + i64::from(dir)).rem_euclid(n)),
        Step::Clamp => {
            let nearest = values.iter().enumerate().min_by_key(|&(_, &v)| (v - cur).abs()).map_or(0, |(i, _)| i as i64);
            (nearest + i64::from(dir)).clamp(0, n - 1)
        }
    };
    values[index as usize]
}

// ---- a controller's face buttons

/// The map in force, as the host joins it: the first controller's own entries over the game's.
fn layout_map(c: &Ctx) -> String {
    over(&table::pad_map(c.s), c.f.pads.first().map_or("", |p| &p.map))
}

/// The keys that press A and B in the game, for the app's screens before it runs.
pub fn confirm_back_keys(s: &Stored, f: &Facts) -> [i32; 2] {
    confirm_back(&layout_map(&Ctx { s, f }))
}

/// Java keeps `face` for controllers that connect later and puts `pad_map <index> <map>` on each.
fn button_layout(c: &Ctx) -> Effect {
    let next = if face(&layout_map(c)) == Some(Face::Xbox) { Face::Nintendo } else { Face::Xbox };
    let mut fx = Effect::default();
    // "" is the positional map, the Nintendo one
    let stored = if next == Face::Xbox { MAP_XBOX.into() } else { String::new() };
    fx.writes.push(Change::put(LAUNCHER, format!("pad_map@{}", game::TITLE_ID), Value::Str(stored)));
    fx.call(format!("pad_face {}", next.map()));
    for (i, p) in c.f.pads.iter().enumerate() {
        fx.call(format!("pad_map {i} {}", with_face(&p.map, next)));
    }
    fx
}

// ---- A, or a tap on a row's label: never changes a value

fn chosen_driver<'a>(c: &Ctx<'a>) -> Option<&'a crate::facts::Driver> {
    let chosen = table::driver_choice_stored(c.s).filter(|d| *d != SYSTEM_DRIVER)?;
    c.f.drivers.iter().find(|d| d.dir == chosen)
}

/// `armed`: this row is waiting for its second press.
pub fn activate(id: &str, armed: bool, s: &Stored, f: &Facts) -> Effect {
    let s = upgraded(s);
    let c = Ctx { s: &s, f };
    let mut fx = Effect::default();
    if let Some(page) = id.strip_prefix("page:").and_then(Page::from_name) {
        fx.page = Some(page.name());
        return fx;
    }
    if let Some(i) = id.strip_prefix("release:") {
        if f.driver_work.is_none() {
            fx.call(format!("driver_fetch {i}"));
        }
        return fx;
    }
    if let Some(code) = id.strip_prefix("language:") {
        language(code, f, &mut fx);
        return fx;
    }
    match id {
        "close" => fx.close = true,
        "language" => fx.page = Some(Page::Language.name()),
        "language_restart" => leave(&mut fx, "restart"),
        "driver" => fx.page = Some(Page::Driver.name()),
        "driver_github" => {
            fx.page = Some(Page::DriverGet.name());
            fx.call("driver_list");
        }
        "retry" => fx.call("driver_list"),
        "driver_zip" if f.driver_work.is_none() => fx.call("driver_pick_zip"),
        "driver_remove" => remove_driver(&c, armed, &mut fx),
        "lsfg_dll" => leave(&mut fx, "lsfg_pick"),
        // Java, after it took a picked file in: the running game uses it from here
        "lsfg_dll_new" => {
            if let Some(dll) = &f.lsfg_dll {
                fx.env("DM_LSFG_DLL", dll);
                fx.env("DM_FG_ENGINE", table::lsfg_engine(&c));
            }
        }
        "edit_layout" => leave(&mut fx, "touch_edit"),
        "prepare_guide" if f.guide_work.is_none() => {
            fx.call("guide_prepare");
            fx.note(format!("Getting the day-by-day guide from {}.", game::GUIDE_SITE));
        }
        "import_guide" => leave(&mut fx, "guide_pick"),
        "reset_layout" if !armed => fx.arm = Some("Press again to reset".into()),
        "reset_layout" => {
            fx.call("touch_reset");
            fx.note("The on-screen controls are back where they start.");
        }
        "export_save" if f.save_busy => {}
        "export_save" if !f.has_save => fx.note("This game has no save yet."),
        "export_save" => {
            fx.call("export_save");
            fx.note("Exporting the save.");
        }
        "import_save" => import_save(f, armed, &mut fx),
        "import_pc" => leave(&mut fx, "import_pc"),
        "upload_pc" if f.has_save => leave(&mut fx, "upload_pc"),
        "save_folder" => leave(&mut fx, "save_folder"),
        "steam_out" => leave(&mut fx, "steam_out"),
        "quit" if !armed => fx.arm = Some("Press again to quit".into()),
        "quit" => leave(&mut fx, "quit"),
        "dump_frame" if !f.live => fx.note("This run takes no live commands."),
        "dump_frame" => dump_frame(f, &mut fx),
        "update" => update(f, &mut fx),
        "update_yes" => fx.call("update_install"),
        "update_again_yes" => {
            fx.call("update_download");
            fx.note(format!("Downloading {} again.", f.update.tag.as_deref().unwrap_or("the update")));
        }
        _ => {}
    }
    fx
}

/// The game reads its language when it starts, so another one than it runs in asks for a restart. It is kept either way.
fn language(code: &str, f: &Facts, fx: &mut Effect) {
    let Some(l) = game::LANGUAGES.iter().find(|l| l.code == code) else { return };
    table::set_language(code, fx);
    let runs = crate::language::env(l, &f.files_dir);
    if ["DM_LANG", "DM_ROMFS_ADD"].iter().all(|n| launch::value(&f.started, n) == runs.iter().find(|r| r.0 == *n).map(|r| &*r.1)) {
        fx.note(format!("The game stays in {}.", l.name));
        return;
    }
    fx.ask = Some((
        format!("Restart the game in {}?", l.name),
        "Save first: anything you have not saved is lost. With No, the new language comes at the next start.".into(),
        "language_restart",
    ));
}

fn leave(fx: &mut Effect, call: &str) {
    fx.close = true;
    fx.call(call);
}

fn remove_driver(c: &Ctx, armed: bool, fx: &mut Effect) {
    let Some(d) = chosen_driver(c) else { return };
    if c.f.driver_work.is_some() {
        return;
    }
    if !armed {
        fx.arm = Some("Press again to remove it from this phone".into());
        return;
    }
    fx.writes.push(Change::remove(LAUNCHER, format!("gpu_driver@{}", game::TITLE_ID)));
    fx.call(format!("driver_delete {}", d.dir));
    fx.note(format!("{} is removed. The game uses the default driver from its next start.", d.name));
}

fn import_save(f: &Facts, armed: bool, fx: &mut Effect) {
    if f.save_busy {
        return;
    }
    if f.import_pending {
        if !armed {
            fx.arm = Some("Press again to cancel".into());
            return;
        }
        fx.call("import_cancel");
        fx.note("The import is cancelled. The save stays as it is.");
        return;
    }
    let Some(zip) = &f.export_zip else {
        fx.note(format!("No save-{}-*.zip found in Download or in the app's exports folder.", game::TITLE_ID));
        return;
    };
    if !armed {
        fx.note(format!("{zip} replaces your save at the next start. Your save is backed up first."));
        fx.arm = Some("Press again to import".into());
        return;
    }
    fx.call(format!("import_save {zip}"));
}

/// The call tells Java which file to watch for.
fn dump_frame(f: &Facts, fx: &mut Effect) {
    let name = format!("{}-{}.png", game::TITLE_ID, f.stamp);
    let path = format!("{}/shots/{name}", f.home);
    fx.live.push(format!("shot {path}"));
    fx.call(format!("shot {path}"));
    let shown = path.find("Android/data/").map_or(path.as_str(), |i| &path[i..]);
    fx.note(format!("The next frame goes to {shown}."));
}

// ---- the app's update, all in one row

fn update_text(f: &Facts) -> String {
    let u = &f.update;
    let tag = u.tag.as_deref();
    match u.phase.as_str() {
        "checking" => "Checking…".into(),
        "found" | "paused" => tag.map_or("Check ›".into(), |t| format!("{t} available: download ›")),
        "running" if u.total > 0 => format!("Downloading {} %", 100 * u.done / u.total),
        "running" => "Downloading …".into(),
        "ready" => format!("{}ready: install ›", tag.map_or(String::new(), |t| format!("{t} "))),
        "installing" => "Installing…".into(),
        "failed" if u.again => format!("{}: download again ›", u.title),
        "failed" => format!("Failed{} ›", u.problem.as_ref().map_or(String::new(), |p| format!(": {p}"))),
        _ => format!("v{}{}", f.version, if f.up_to_date { ": latest ›" } else { ": check ›" }),
    }
}

fn update(f: &Facts, fx: &mut Effect) {
    if !f.updater_available {
        fx.note("This build has no update source.");
        return;
    }
    let u = &f.update;
    let tag = u.tag.as_deref().unwrap_or("the update");
    match u.phase.as_str() {
        "found" | "paused" => {
            fx.call("update_download");
            fx.note(format!("Downloading {tag}."));
        }
        "ready" | "installing" if !f.can_install => {
            fx.call("update_allow_installs");
            fx.note("Allow installs from this app in Android's settings, then press again.");
        }
        "installing" => fx.call("update_install"),
        "ready" => {
            fx.ask = Some((
                "Update and restart the game?".into(),
                "Save first: the game closes, Android installs the update, then the game starts again.".into(),
                "update_yes",
            ));
        }
        "checking" | "running" => {}
        "failed" if u.again && u.tag.is_some() => {
            fx.ask = Some((
                "Download the update again?".into(),
                "The downloaded file does not match the release's checksum, so it was deleted and not installed.".into(),
                "update_again_yes",
            ));
        }
        _ => fx.call("update_check"),
    }
}

/// What to say once a check the player asked for has its answer, and whether it found nothing newer.
pub fn check_note(f: &Facts) -> Option<(String, bool)> {
    let u = &f.update;
    match u.phase.as_str() {
        "none" => Some((format!("You have the latest version, v{}.", f.version), true)),
        "found" => u.tag.as_ref().map(|t| (format!("{t} is available. Press again to download it."), false)),
        "failed" => Some((format!("The check failed{}", u.problem.as_ref().map_or(".".into(), |p| format!(": {p}"))), false)),
        _ => None,
    }
}
