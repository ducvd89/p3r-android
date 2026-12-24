//! A start's options, from what the player saved and what Java knows: the app's paths, the settings (in the
//! table's order), then the player's own lines. The last line of a name wins.

use crate::facts::Facts;
use crate::game;
use crate::settings::Ctx;
use crate::settings::store::{Change, LAUNCHER, Stored, Value};
use crate::settings::table::{self, Env, add};
use crate::wire;

/// Raised for a release that changes a recommended option: the saved ones are then dropped once.
const RESET_EPOCH: i32 = 2;
const RESET_KEY: &str = "option_reset_epoch";

/// Keys only the app sets.
const PROTECTED: [&str; 7] = ["DM_SAVE", "DM_ROMFS", "DM_TEMP", "DM_ROOT", "DM_AOC_DIR", "DM_GUEST_VULKAN", "HOME"];

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub env: Env,
    /// Lines for the run log.
    pub notes: Vec<String>,
    /// Preferences to write first: the reset above.
    pub writes: Vec<Change>,
    /// The save folder `env-<title>.txt` names (test runs): the one to lock.
    pub save_override: Option<String>,
    /// Keys of the player's lines that were not taken.
    pub refused: Vec<String>,
    pub rumble: bool,
    pub pin_threads: bool,
}

impl Plan {
    /// Records: `E` name value, `N` note, `W` change, `S` save folder, `R` refused key, `U` rumble, `T` fast
    /// cores.
    pub fn encode(&self) -> Vec<u8> {
        let mut out: Vec<String> = self.writes.iter().map(|w| format!("W\t{}", w.encode())).collect();
        out.extend(self.env.iter().map(|(k, v)| wire::record(&["E", k, v])));
        out.extend(self.notes.iter().map(|n| wire::record(&["N", n])));
        out.extend(self.save_override.iter().map(|s| wire::record(&["S", s])));
        out.extend(self.refused.iter().map(|r| wire::record(&["R", r])));
        out.push(format!("U\t{}", self.rumble as i32));
        out.push(format!("T\t{}", self.pin_threads as i32));
        out.join("\n").into_bytes()
    }

    /// The value in force.
    pub fn value(&self, name: &str) -> Option<&str> {
        value(&self.env, name)
    }
}

pub fn value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter().rev().find(|e| e.0 == name).map(|e| e.1.as_str())
}

/// What to write before the preferences are read: the once-a-release reset of the saved options, and the old
/// Xbox button swap turned into the button mapping it meant.
pub fn upgrades(s: &Stored) -> Vec<Change> {
    let mut out = Vec::new();
    if s.int(LAUNCHER, RESET_KEY).unwrap_or(0) < RESET_EPOCH {
        out.extend(s.keys(LAUNCHER).filter(|k| k.starts_with("opt_")).map(|k| Change::remove(LAUNCHER, k)));
        out.push(Change::put(LAUNCHER, RESET_KEY, Value::Int(RESET_EPOCH)));
    }
    let swaps: Vec<&String> = s.keys(LAUNCHER).filter(|k| *k == "xbox_buttons" || k.starts_with("xbox_buttons@")).collect();
    for k in swaps {
        let map_key = k.replacen("xbox_buttons", "pad_map", 1);
        let game_map = |key: &str| s.str(LAUNCHER, key).or_else(|| s.str(LAUNCHER, "pad_map")).unwrap_or(game::DEFAULT_PAD_MAP);
        if s.int(LAUNCHER, k) == Some(2) && game_map(&map_key).is_empty() {
            out.push(Change::put(LAUNCHER, map_key, Value::Str("BUTTON_A=A,BUTTON_B=B".into())));
        }
        out.push(Change::remove(LAUNCHER, k));
    }
    out
}

/// `KEY=VALUE` lines; blank lines and `#` comments skipped.
pub fn env_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && l.find('=').is_some_and(|i| i > 0))
        .map(String::from)
        .collect()
}

fn split(line: &str) -> (&str, &str) {
    line.split_once('=').unwrap_or((line, ""))
}

/// The advanced rows an earlier version stored: `adv:NAME` for every game, `adv:NAME@<title>` for this one,
/// which wins.
fn advanced(s: &Stored) -> Vec<String> {
    let mut rows: Vec<(String, String, bool)> = Vec::new();
    for k in s.keys(LAUNCHER) {
        let Some(rest) = k.strip_prefix("adv:") else { continue };
        let Some(value) = s.str(LAUNCHER, k) else { continue };
        let (name, own) = match rest.split_once('@') {
            Some((name, id)) if id == game::TITLE_ID => (name, true),
            Some(_) => continue,
            None => (rest, false),
        };
        if PROTECTED.contains(&name) {
            continue;
        }
        match rows.iter_mut().find(|r| r.0 == name) {
            Some(r) if own => (r.1, r.2) = (value.into(), true),
            Some(_) => {}
            None => rows.push((name.into(), value.into(), own)),
        }
    }
    rows.into_iter().map(|(n, v, _)| format!("{n}={v}")).collect()
}

/// The lines earlier versions wrote into the game's own settings for the app itself.
fn app_lines(files: &str) -> Vec<String> {
    vec![
        format!("DM_MII_DB={files}/mii/database.bin"),
        format!("DM_USER_IMAGES={files}/users/images"),
        format!("DM_SHARED_FONT={files}/firmware/fonts/standard.ttf"),
        format!("DM_SHARED_FONT_EXT={files}/firmware/fonts/nintendo_ext.ttf"),
        format!("DM_MII_MODEL={files}/firmware/miimodel"),
    ]
}

struct Lines<'a> {
    plan: &'a mut Plan,
}

impl Lines<'_> {
    fn take(&mut self, lines: Vec<String>, from: &str, save_allowed: bool) {
        for line in lines {
            let (key, value) = split(&line);
            let key = key.trim();
            if key == "DM_SAVE" && save_allowed {
                self.plan.save_override = Some(value.trim().into());
                continue;
            }
            if PROTECTED.contains(&key) || key.starts_with("PN_ONLINE") || key.starts_with("PN_NEXTENDO_") {
                self.plan.refused.push(format!("{key} ({from})"));
                continue;
            }
            // the line keeps its spelling: the host reads it as the launcher did
            let (k, v) = split(&line);
            add(&mut self.plan.env, k, v);
        }
    }
}

fn paths(f: &Facts, env: &mut Env) {
    add(env, "NX_BUILD_TAG", &f.build_tag);
    add(env, "DM_ROMFS", &f.romfs);
    add(env, "DM_SAVE", &f.save_dir);
    add(env, "DM_TEMP", &f.temp_dir);
    add(env, "DM_AOC_DIR", &f.aoc_dir);
    add(env, "HOME", &f.home);
    add(env, "TMPDIR", &f.cache_dir);
    add(env, "DM_BUILD_COMMIT", &f.build_commit);
    add(env, "DM_CTL", &f.ctl_file);
    add(env, "NX_EXIT_RECORD", &f.exit_record);
    add(env, "DM_PROFILE_PAIRS", &f.profile_pairs);
    add(env, "DM_PROFILE_PROGRAMS", &f.profile_programs);
    add(env, "DM_PROFILE_MANIFEST", &f.profile_manifest);
    if let Some(dir) = &f.font_dir {
        add(env, "DM_FONT_DIR", dir);
    }
    if f.shared_font {
        add(env, "DM_SHARED_FONT", format!("{}/firmware/fonts/standard.ttf", f.files_dir));
        if f.shared_font_ext {
            add(env, "DM_SHARED_FONT_EXT", format!("{}/firmware/fonts/nintendo_ext.ttf", f.files_dir));
        }
    }
}

pub fn plan(stored: &Stored, facts: &Facts) -> Plan {
    let writes = upgrades(stored);
    let mut s = stored.clone();
    s.apply(&writes);
    let c = Ctx { s: &s, f: facts };
    let mut plan = Plan {
        writes,
        rumble: table::rumble(&s),
        pin_threads: table::pin_threads(&s),
        ..Plan::default()
    };
    paths(facts, &mut plan.env);
    for setting in table::SETTINGS {
        (setting.env)(&c, &mut plan.env);
    }
    let own = app_lines(&facts.files_dir);
    let mut game_lines = env_lines(s.str(LAUNCHER, &format!("env@{}", game::TITLE_ID)).unwrap_or(""));
    game_lines.retain(|l| !own.contains(l));
    let game_file = format!("env-{}.txt", game::TITLE_ID);
    let mut lines = Lines { plan: &mut plan };
    lines.take(advanced(&s), "Advanced", false);
    lines.take(env_lines(&facts.env_txt), "env.txt", false);
    lines.take(game_lines, "the game's settings", false);
    lines.take(env_lines(&facts.env_game_txt), &game_file, true);
    if let Some(save) = plan.save_override.clone() {
        plan.env.iter_mut().filter(|e| e.0 == "DM_SAVE").for_each(|e| e.1 = save.clone());
    }
    plan.notes = notes(&c, &plan);
    plan
}

fn notes(c: &Ctx, plan: &Plan) -> Vec<String> {
    let mut out = Vec::new();
    out.push(match table::selected_driver(c) {
        Some(d) if d.version.is_empty() => format!("GPU driver: {} ({})", d.name, d.path),
        Some(d) => format!("GPU driver: {} ({}) ({})", d.name, d.version, d.path),
        None => "GPU driver: system".into(),
    });
    out.push(format!("frame generation: {}", if table::lsfg_on(c.s) { "on" } else { "off" }));
    if !plan.refused.is_empty() {
        out.push(format!("[RED] env: not taken: {}: the app sets the game's paths and online keys", plan.refused.join(", ")));
    }
    if let Some(save) = &plan.save_override {
        out.push(format!("[nxlaunch] test run: DM_SAVE from env-{}.txt: {save}", game::TITLE_ID));
    }
    out
}
