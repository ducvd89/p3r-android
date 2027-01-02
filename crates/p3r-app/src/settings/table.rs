//! The table of this game's settings. A start reads `env` in the table's order (the order of the options); the
//! menu reads the rest.

use super::store::{Change, LAUNCHER, PANEL, PEANUTS, Stored, Value, float};
use super::{Ctx, Effect};
use crate::game::{self, Group, Toggle};
use crate::saves::users;

/// An environment the host gets, in order; the last line of a name wins.
pub type Env = Vec<(String, String)>;

pub fn add(env: &mut Env, name: &str, value: impl std::fmt::Display) {
    env.push((name.into(), value.to_string()));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Choice,
    Toggle,
}

/// How left / right goes through the values.
#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Wrap,
    /// As `Wrap`, but a value the list lacks goes to the first one.
    WrapFromFirst,
    Clamp,
}

/// When a change reaches the game.
#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    /// Nothing to say: the app takes it at once, or the start reads it and no row tells.
    None,
    /// Sent to the running game: "next start" while it reads no control file.
    Live,
    /// Read at the start: "next start" once this option differs from the run's.
    Start(&'static str),
    /// The same for a row of several options.
    Starts(&'static [&'static str]),
}

pub struct Setting {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    pub step: Step,
    pub mark: Mark,
    pub env: fn(&Ctx, &mut Env),
    /// What left / right goes through; empty: no row can change it.
    pub values: fn(&Ctx) -> Vec<i64>,
    pub get: fn(&Ctx) -> i64,
    pub text: fn(&Ctx, i64) -> String,
    pub set: fn(&Ctx, i64, &mut Effect),
    pub dim: fn(&Ctx) -> bool,
}

const NONE: Setting = Setting {
    id: "",
    label: "",
    help: "",
    kind: Kind::Choice,
    step: Step::Wrap,
    mark: Mark::None,
    env: |_, _| {},
    values: |_| Vec::new(),
    get: |_| 0,
    text: |_, v| v.to_string(),
    set: |_, _, _| {},
    dim: |_| false,
};

pub fn find(id: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.id == id)
}

// ---- stored values

fn key(name: &str) -> String {
    format!("{name}@{}", game::TITLE_ID)
}

fn own_int(s: &Stored, name: &str) -> Option<i32> {
    s.int(LAUNCHER, &key(name))
}

fn own_bool(s: &Stored, name: &str) -> Option<bool> {
    s.bool(LAUNCHER, &key(name))
}

fn own_str<'a>(s: &'a Stored, name: &str) -> Option<&'a str> {
    s.str(LAUNCHER, &key(name))
}

fn global_int(s: &Stored, name: &str) -> Option<i32> {
    s.int(LAUNCHER, name)
}

fn global_bool(s: &Stored, name: &str) -> Option<bool> {
    s.bool(LAUNCHER, name)
}

/// The game's own value, else the one for every game.
fn scoped_bool(s: &Stored, name: &str) -> Option<bool> {
    own_bool(s, name).or_else(|| global_bool(s, name))
}

fn put_own(fx: &mut Effect, name: &str, value: Value) {
    fx.writes.push(Change::put(LAUNCHER, key(name), value));
}

fn put_global(fx: &mut Effect, name: &str, value: Value) {
    fx.writes.push(Change::put(LAUNCHER, name, value));
}

fn on_off(v: i64) -> String {
    if v != 0 { "On" } else { "Off" }.into()
}

const BOTH: [i64; 2] = [0, 1];

fn label_of(names: &[&str], i: i64) -> String {
    usize::try_from(i).ok().and_then(|i| names.get(i)).copied().unwrap_or("").into()
}

fn indexes(n: usize) -> Vec<i64> {
    (0..n as i64).collect()
}

// ---- operation mode: handheld unless the player chose otherwise, stored as console_mode 0 docked / 1 handheld

fn handheld(s: &Stored) -> bool {
    let all = global_int(s, "console_mode").filter(|v| matches!(v, 0 | 1));
    own_int(s, "console_mode").or(all).map_or(game::DEFAULT_HANDHELD, |v| v == 1)
}

fn opmode_env(c: &Ctx, env: &mut Env) {
    let mode = if handheld(c.s) { 0 } else { 1 };
    if mode != game::HOST_OPMODE {
        add(env, "DM_OPMODE", mode);
    }
}

/// The user clock an earlier version let the player set: `YYYY-MM-DDTHH:MM`.
fn time_env(c: &Ctx, env: &mut Env) {
    if let Some(t) = c.s.str(LAUNCHER, "time_override").filter(|t| !t.is_empty()) {
        add(env, "DM_TIME", t);
    }
}

// ---- the game's own options of the graphics pages

/// A player's saved value, else the recommendation.
pub fn option_on(s: &Stored, env: &str, recommended: bool) -> bool {
    own_bool(s, &format!("opt_{env}")).unwrap_or(recommended)
}

/// The member on: the first, should several be stored on. 0: none, else its index + 1.
pub fn group_choice(s: &Stored, g: &Group) -> i64 {
    g.members.iter().position(|m| option_on(s, m.env, m.recommended)).map_or(0, |i| i as i64 + 1)
}

fn group_env(c: &Ctx, g: &Group, env: &mut Env) {
    if let Some(i) = (group_choice(c.s, g) as usize).checked_sub(1) {
        add(env, g.members[i].env, 1);
    }
}

/// Saves every member (on for the picked one), and sends the chosen one first so the game never sees none on.
fn group_set(g: &Group, v: i64, fx: &mut Effect) {
    let chosen = usize::try_from(v - 1).ok().and_then(|i| g.members.get(i)).map(|m| m.env);
    for m in g.members {
        put_own(fx, &format!("opt_{}", m.env), Value::Bool(Some(m.env) == chosen));
    }
    if let Some(env) = chosen {
        fx.env(env, 1);
    }
    for m in g.members.iter().filter(|m| Some(m.env) != chosen) {
        fx.env(m.env, 0);
    }
}

fn group_text(g: &Group, v: i64) -> String {
    match usize::try_from(v - 1).ok().and_then(|i| g.members.get(i)) {
        Some(m) => m.label.into(),
        None => g.default_label.into(),
    }
}

macro_rules! group {
    ($g:expr) => {
        Setting {
            id: $g.id,
            label: $g.label,
            help: $g.help,
            mark: Mark::Live,
            env: |c, env| group_env(c, $g, env),
            values: |_| indexes($g.members.len() + 1),
            get: |c| group_choice(c.s, $g),
            text: |_, v| group_text($g, v),
            set: |_, v, fx| group_set($g, v, fx),
            ..NONE
        }
    };
}

macro_rules! option_toggle {
    ($t:expr) => {
        Setting {
            id: $t.env,
            label: $t.label,
            help: $t.help,
            kind: Kind::Toggle,
            env: |c, env| toggle_env(c, &$t, env),
            ..NONE
        }
    };
}

/// A toggle with a row: the game is told both ways, and a change reaches it at once.
macro_rules! live_toggle {
    ($t:expr) => {
        Setting {
            id: $t.env,
            label: $t.label,
            help: $t.help,
            kind: Kind::Toggle,
            mark: Mark::Live,
            env: |c, env| add(env, $t.env, option_on(c.s, $t.env, true) as i32),
            values: |_| BOTH.to_vec(),
            get: |c| bool_row(option_on(c.s, $t.env, true)),
            text: |_, v| on_off(v),
            set: |_, v, fx| {
                put_own(fx, &format!("opt_{}", $t.env), Value::Bool(v != 0));
                fx.env($t.env, v);
            },
            ..NONE
        }
    };
}

/// A toggle with a row, on or off until the player chooses; the start reads it.
macro_rules! start_toggle {
    ($t:expr, $on:expr) => {
        Setting {
            id: $t.env,
            label: $t.label,
            help: $t.help,
            kind: Kind::Toggle,
            mark: Mark::Start($t.env),
            env: |c, env| {
                if option_on(c.s, $t.env, $on) {
                    add(env, $t.env, 1);
                }
            },
            values: |_| BOTH.to_vec(),
            get: |c| bool_row(option_on(c.s, $t.env, $on)),
            text: |_, v| on_off(v),
            set: |_, v, fx| put_own(fx, &format!("opt_{}", $t.env), Value::Bool(v != 0)),
            ..NONE
        }
    };
}

fn toggle_env(c: &Ctx, t: &Toggle, env: &mut Env) {
    if option_on(c.s, t.env, true) {
        add(env, t.env, 1);
    }
}

// ---- frame generation

const LSFG_ENGINES: [&str; 3] = ["lsfg", "lsfg4", "mako"];
const LSFG_TARGETS: [i64; 4] = [0, 60, 90, 120];
const LSFG_FLOWS: [i64; 4] = [25, 50, 75, 100];

pub fn lsfg_on(s: &Stored) -> bool {
    own_bool(s, "lsfg").unwrap_or_else(|| global_bool(s, "lsfg").unwrap_or(false))
}

fn lsfg_mult(s: &Stored) -> i32 {
    global_int(s, "lsfg_mult").unwrap_or(2)
}

fn lsfg_target(s: &Stored) -> i32 {
    global_int(s, "lsfg_target").unwrap_or(0)
}

/// The old Auto (0) was the full size.
fn lsfg_flow(s: &Stored) -> i32 {
    let v = global_int(s, "lsfg_flow").unwrap_or(50);
    if v <= 0 { 100 } else { v }
}

fn bf_perf(s: &Stored) -> bool {
    global_bool(s, "bf_perf").unwrap_or(false)
}

fn bf_fp16(s: &Stored) -> bool {
    global_bool(s, "bf_fp16").unwrap_or(true)
}

/// The player's engine, else LSFG with a Lossless.dll, else MAKO-FG.
pub fn lsfg_engine(c: &Ctx) -> String {
    match c.s.str(LAUNCHER, "fg_engine") {
        Some(e) if !e.is_empty() => e.into(),
        _ if c.f.lsfg_dll.is_some() => "lsfg".into(),
        _ => "mako".into(),
    }
}

fn engine_name(e: &str) -> &'static str {
    match e {
        "mako" => "MAKO-FG",
        "lsfg4" => "LSFG 4.0",
        _ => "LSFG 3.1",
    }
}

fn lsfg_env(c: &Ctx, env: &mut Env) {
    if let Some(dll) = &c.f.lsfg_dll {
        add(env, "DM_LSFG_DLL", dll);
    }
    add(env, "DM_LSFG", lsfg_on(c.s) as i32);
    add(env, "DM_LSFG_MULT", lsfg_mult(c.s));
    add(env, "DM_LSFG_TARGET", lsfg_target(c.s));
    add(env, "DM_LSFG_FLOW", lsfg_flow(c.s));
    add(env, "DM_FG_ENGINE", lsfg_engine(c));
    if bf_perf(c.s) {
        add(env, "DM_BF_PERF", 1);
    }
    if !bf_fp16(c.s) {
        add(env, "DM_BF_FP16", 0);
    }
    if let Some(model) = &c.f.bf_model {
        add(env, "DM_BF_MODEL", model);
    }
}

/// The running game takes the four values from its next frame.
fn frame_gen_push(c: &Ctx, fx: &mut Effect) {
    let mut s = c.s.clone();
    s.apply(&fx.writes);
    fx.call(format!("framegen {} {} {} {}", lsfg_on(&s) as i32, lsfg_mult(&s), lsfg_target(&s), lsfg_flow(&s)));
}

fn multiplier_get(c: &Ctx) -> i64 {
    if lsfg_on(c.s) { lsfg_mult(c.s).into() } else { 0 }
}

fn multiplier_text(c: &Ctx, m: i64) -> String {
    if m == 0 {
        return "Off".into();
    }
    // the host's status: "<code> <why>", a negative code when it cannot run
    let (code, why) = c.f.frame_gen_status.split_once(' ').unwrap_or((&c.f.frame_gen_status, ""));
    if code.parse::<i32>().unwrap_or(0) < 0 {
        return if why.contains("no Lossless.dll") && lsfg_engine(c) != "mako" {
            "No Lossless.dll".into()
        } else {
            format!("{m}x: failed")
        };
    }
    match lsfg_target(c.s) {
        0 => format!("{m}x"),
        t => format!("On, to {t} fps"),
    }
}

fn multiplier_set(c: &Ctx, v: i64, fx: &mut Effect) {
    if v > 0 {
        put_global(fx, "lsfg_mult", Value::Int(v as i32));
    }
    put_own(fx, "lsfg", Value::Bool(v > 0));
    frame_gen_push(c, fx);
}

fn lsfg_off(c: &Ctx) -> bool {
    !lsfg_on(c.s)
}

/// LSFG 4.0 has one model and runs in full precision only.
fn bloodframe_only(c: &Ctx) -> bool {
    lsfg_off(c) || lsfg_engine(c) == "lsfg4"
}

fn engine_text(c: &Ctx, v: i64) -> String {
    let e = usize::try_from(v).ok().and_then(|i| LSFG_ENGINES.get(i)).map_or_else(|| lsfg_engine(c), |e| e.to_string());
    engine_name(&e).into()
}

// ---- present: the upscaler of the window (stored by earlier versions; no row), CRT filter

/// Nearest neighbor, bilinear, FSR 1, the game's network, SGSR 1: each one's DM_VK_NDSR.
const NDSR: [i32; 5] = [3, 1, 2, 0, 4];
const NDSR_DEFAULT: i32 = 4;

fn ndsr_mode(s: &Stored) -> usize {
    let valid = |v: &i32| (0..NDSR.len() as i32).contains(v);
    let all = global_int(s, "ndsr_choice2").filter(valid).unwrap_or(NDSR_DEFAULT);
    own_int(s, "ndsr_choice2").filter(valid).unwrap_or(all) as usize
}

fn upscaler_env(c: &Ctx, env: &mut Env) {
    let mode = ndsr_mode(c.s);
    let all = c.s.float(LAUNCHER, "ndsr_sharp").unwrap_or(0.25);
    let sharp = float(c.s.float(LAUNCHER, &key("ndsr_sharp")).unwrap_or(all));
    let ndsr = NDSR[mode];
    add(env, "DM_VK_NDSR", ndsr);
    add(env, "DM_VK_NDSR_SHARP", &sharp);
    add(env, "DM_VK_FSR", (mode == 2) as i32);
    add(env, "DM_VK_FSR_SHARP", &sharp);
    add(env, "DM_VK_PRESENT_NEAREST", (ndsr == 3) as i32);
    add(env, "DM_VK_PRESENT_SGSR", (ndsr == 4) as i32);
}

const CRT_MODES: [&str; 6] = ["Off", "Scanlines", "CRT", "Curved CRT", "Dot matrix", "LCD3x"];

fn crt_mode(s: &Stored) -> i64 {
    let clamp = |v: i32| if (0..CRT_MODES.len() as i32).contains(&v) { v } else { 0 };
    let all = clamp(global_int(s, "crt_mode").unwrap_or(0));
    clamp(own_int(s, "crt_mode").unwrap_or(all)).into()
}

fn crt_set(_: &Ctx, v: i64, fx: &mut Effect) {
    put_own(fx, "crt_mode", Value::Int(v as i32));
    fx.env("DM_VK_CRT", v);
}

// ---- frame rate cap: -1 the host's own, 0 game owned, else frames a second

pub const CAP_MENU: [i64; 9] = [0, 120, 90, 60, 45, 40, 30, 20, 15];

/// The host's mask of the rates it holds: bit 0 15, 1 20, 2 30, 3 40, 4 45, 5 60.
fn rate_bit(fps: i64) -> Option<u32> {
    [15, 20, 30, 40, 45, 60].iter().position(|&r| r == fps).map(|i| i as u32)
}

const VSYNC_RATES: i64 = 1 | 2 | 4 | 32;

/// Before a first run: what the host will hold by the pack's main.fixups.tsv header.
pub fn start_rates(fixups: &str) -> i64 {
    let mut mask = 0;
    for line in fixups.lines() {
        let Some(row) = line.strip_prefix('#') else { continue };
        let mut words = row.split_whitespace();
        let (Some(name), Some(_)) = (words.next(), words.next()) else { continue };
        match name.to_ascii_uppercase().as_str() {
            "FPS_TARGET_PTR" => mask |= 63,
            "UE_CVAR:T.MAXFPS" | "UE_CVAR:PROJECT.FRAMERATELIMIT" | "UE_CVAR:RHI.SYNCINTERVAL" | "UE_CVAR:NVN.SYNCINTERVAL" => mask |= VSYNC_RATES,
            _ => {}
        }
    }
    if mask > 0 { mask } else { -1 }
}

/// The caps offered: the rates the host holds (its last answer, else the pack's), always with game owned.
pub fn offered_caps(c: &Ctx) -> Vec<i64> {
    let own_rate = own_bool(c.s, "own_rate") == Some(true);
    let known = if own_rate { 0 } else { own_int(c.s, "host_rates").map_or(-1, i64::from) };
    caps_of(if known >= 0 { known } else { c.f.fixups.as_deref().map_or(-1, start_rates) })
}

/// The caps for a mask of held rates, -1: not known.
pub fn caps_of(rates: i64) -> Vec<i64> {
    CAP_MENU
        .iter()
        .copied()
        .filter(|&v| v == 0 || (v <= 60 && rates >= 0 && rate_bit(v).is_some_and(|b| rates & (1 << b) != 0)))
        .collect()
}

/// A stored cap the list lacks reads as the highest offered one below it, else the lowest.
pub fn target_cap(stored: i64, offered: &[i64]) -> i64 {
    if stored <= 0 {
        return stored;
    }
    let real = offered.iter().copied().filter(|&v| v > 0);
    let below = real.clone().filter(|&v| v <= stored).max();
    below.or_else(|| real.min()).unwrap_or(stored)
}

pub fn fps_cap(c: &Ctx) -> i64 {
    let stored = own_int(c.s, "fps_cap").map_or(i64::from(game::RECOMMENDED_FPS_CAP), i64::from);
    target_cap(stored, &offered_caps(c))
}

fn cap_env(c: &Ctx, env: &mut Env) {
    let cap = fps_cap(c);
    if cap >= 0 {
        add(env, "DM_FPS_TARGET", cap);
    }
}

fn cap_get(c: &Ctx) -> i64 {
    if own_bool(c.s, "own_rate") == Some(true) {
        return 0;
    }
    match c.f.fps_cap_live {
        Some(v) if v >= 0 => v.into(),
        _ => fps_cap(c),
    }
}

fn cap_set(_: &Ctx, v: i64, fx: &mut Effect) {
    put_own(fx, "fps_cap", Value::Int(v as i32));
    // the list this value belongs to, so an earlier version reads it as it was meant
    fx.writes.push(Change::put(LAUNCHER, key("fps_cap_list"), Value::Str("target".into())));
    fx.call(format!("fps_cap {v}"));
}

// ---- GPU driver: 0 the default, 1 the system's, then the installed ones

/// A stored choice of the phone's own driver.
pub const SYSTEM_DRIVER: &str = ":system";

fn facts_of<'a>(s: &'a Stored, choice: &str) -> std::collections::BTreeMap<&'a str, &'a str> {
    let text = s.str(LAUNCHER, &format!("vk_facts@{choice}")).unwrap_or("");
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

/// The driver id of a readiness answer; an answer without gpu.vendor is none.
fn driver_id<'a>(s: &'a Stored, choice: &str) -> Option<&'a str> {
    let f = facts_of(s, choice);
    f.get("gpu.vendor")?;
    f.get("driver.id").copied()
}

/// The recommended driver among those the phone has: the system's when it reports the wanted id, else an
/// installed one that does (the player's pick for every game first).
pub fn recommended_driver(c: &Ctx) -> Option<String> {
    let want = game::RECOMMENDED_DRIVER_ID;
    if driver_id(c.s, SYSTEM_DRIVER) == Some(want) {
        return Some(SYSTEM_DRIVER.into());
    }
    let has = |dir: &str| driver_id(c.s, dir) == Some(want);
    let prefer = c.s.str(LAUNCHER, "gpu_driver").unwrap_or("");
    let found =
        c.f.drivers
            .iter()
            .find(|d| d.dir == prefer && has(&d.dir))
            .or_else(|| c.f.drivers.iter().find(|d| has(&d.dir)));
    found.map(|d| d.dir.clone())
}

pub fn driver_choice_stored(s: &Stored) -> Option<&str> {
    own_str(s, "gpu_driver")
}

/// The driver a start takes: its own pick, else the recommended one, else the one for every game; `None` is the
/// system's, also when the picked one is gone.
pub fn selected_driver<'a>(c: &Ctx<'a>) -> Option<&'a crate::facts::Driver> {
    let installed = |name: &str| c.f.drivers.iter().find(|d| d.dir == name);
    let pick = own_str(c.s, "gpu_driver").map(String::from).or_else(|| recommended_driver(c));
    match pick {
        Some(p) if p == SYSTEM_DRIVER => None,
        Some(p) => installed(&p),
        None => c.s.str(LAUNCHER, "gpu_driver").and_then(installed),
    }
}

fn driver_env(c: &Ctx, env: &mut Env) {
    if let Some(d) = selected_driver(c) {
        add(env, "DM_VK_DRIVER", &d.path);
    }
}

pub fn driver_label(c: &Ctx, choice: Option<&str>) -> String {
    match choice {
        None => format!("Default ({})", selected_driver(c).map_or("System", |d| &d.name)),
        Some(SYSTEM_DRIVER) => "System".into(),
        Some(dir) => c.f.drivers.iter().find(|d| d.dir == dir).map_or_else(|| format!("{dir} (removed)"), |d| d.name.clone()),
    }
}

/// The choices of the driver row: no own pick, the system's, the installed ones.
fn driver_picks(c: &Ctx) -> Vec<Option<String>> {
    [None, Some(SYSTEM_DRIVER.into())]
        .into_iter()
        .chain(c.f.drivers.iter().map(|d| Some(d.dir.clone())))
        .collect()
}

fn driver_get(c: &Ctx) -> i64 {
    let chosen = own_str(c.s, "gpu_driver");
    driver_picks(c).iter().position(|p| p.as_deref() == chosen).map_or(0, |i| i as i64)
}

fn driver_set(c: &Ctx, v: i64, fx: &mut Effect) {
    match driver_picks(c).into_iter().nth(v as usize).flatten() {
        Some(dir) => put_own(fx, "gpu_driver", Value::Str(dir)),
        None => fx.writes.push(Change::remove(LAUNCHER, key("gpu_driver"))),
    }
}

fn gpu_ts_env(c: &Ctx, env: &mut Env) {
    if let Some(mode) = own_str(c.s, "gpu_ts") {
        add(env, "DM_NVN_GPU_TS", mode);
    }
}

// ---- background pipelines

fn pso_async(s: &Stored) -> bool {
    own_bool(s, "vk_pso_async").unwrap_or(true)
}

fn pso_threads(on: bool) -> i32 {
    if on { 2 } else { 0 }
}

fn pso_env(c: &Ctx, env: &mut Env) {
    add(env, "DM_VK_PSO_ASYNC", pso_threads(pso_async(c.s)));
}

// ---- controls, picture, language (stored by earlier versions; the button layout has a row of its own)

/// The game's own mapping, else every game's, else a new player's. "" is the positional one.
pub fn pad_map(s: &Stored) -> String {
    own_str(s, "pad_map").or_else(|| s.str(LAUNCHER, "pad_map")).unwrap_or(game::DEFAULT_PAD_MAP).into()
}

fn pad_map_env(c: &Ctx, env: &mut Env) {
    let map = pad_map(c.s);
    if !map.is_empty() {
        add(env, "DM_PAD_MAP", map);
    }
}

const MOTION_PCT: [i32; 10] = [10, 20, 30, 40, 50, 60, 75, 100, 125, 150];

/// The stored percentage as the nearest of the steps, as a factor.
fn motion_env(c: &Ctx, env: &mut Env) {
    let stored = own_int(c.s, "motion_pct").unwrap_or(50);
    let pct = MOTION_PCT.iter().copied().min_by_key(|&p| (i64::from(p) - i64::from(stored)).abs()).unwrap_or(50);
    add(env, "DM_MOTION_SENS", float(pct as f32 / 100.0));
}

fn picture_env(c: &Ctx, env: &mut Env) {
    if own_bool(c.s, "stretch") == Some(true) {
        add(env, "DM_VK_STRETCH", 1);
    }
    // 0 and above 100 are unset, below 50 is 50
    let size = match own_int(c.s, "picture_size").unwrap_or(100) {
        v if v <= 0 || v >= 100 => return,
        v => v.max(50),
    };
    add(env, "DM_VK_PICTURE_SIZE", size);
}

/// The heights a picture is drawn at; 0 is the screen's own size.
const OUTPUTS: [i64; 4] = [0, 1080, 720, 480];

/// The size the game draws at. Native is the whole screen, whatever its shape, with at most the 1080 lines the game is made for; the
/// others are 16:9. `None` leaves the game its own 1920 x 1080.
pub fn output_size(screen: (i32, i32), lines: i64) -> Option<(i32, i32)> {
    let size = match lines {
        0 => {
            let (w, h) = (screen.0.max(screen.1), screen.0.min(screen.1));
            if h <= 0 {
                return None;
            }
            let lines = h.min(1080);
            ((i64::from(w) * i64::from(lines) / i64::from(h)) as i32 & !1, lines & !1)
        }
        720 => (1280, 720),
        480 => (854, 480),
        _ => (1920, 1080),
    };
    (size != (1920, 1080)).then_some(size)
}

fn output_get(c: &Ctx) -> i64 {
    own_int(c.s, "output_lines").map(i64::from).filter(|v| OUTPUTS.contains(v)).unwrap_or(0)
}

fn output_env(c: &Ctx, env: &mut Env) {
    if let Some((w, h)) = output_size(c.f.screen, output_get(c)) {
        add(env, "DM_UE_OUTPUT", format!("{w}x{h}"));
        // the other sizes are 16:9 and have nothing beside the game's own area
        let (long, cut) = (i64::from(c.f.screen.0.max(c.f.screen.1)), i64::from(c.f.cutout));
        if output_get(c) == 0 && cut > 0 {
            add(env, "DM_UE_OUTPUT_CUTOUT", (cut * i64::from(w) + long - 1) / long);
        }
    }
}

fn output_text(c: &Ctx, v: i64) -> String {
    match v {
        0 => {
            let (w, h) = output_size(c.f.screen, 0).unwrap_or((1920, 1080));
            format!("Native ({w}x{h})")
        }
        v => format!("{v}p"),
    }
}

/// The player's own choice, never a default.
pub fn steam_stay(s: &Stored) -> bool {
    own_bool(s, "steam_stay").unwrap_or(false)
}

/// The place in `game::LANGUAGES` of the game's language.
pub fn language(c: &Ctx) -> usize {
    crate::language::pick(own_str(c.s, "lang"), &c.f.phone_language)
}

pub fn set_language(code: &str, fx: &mut Effect) {
    put_own(fx, "lang", Value::Str(code.into()));
}

fn language_env(c: &Ctx, env: &mut Env) {
    for (name, value) in crate::language::env(&game::LANGUAGES[language(c)], &c.f.files_dir) {
        add(env, name, value);
    }
}

fn users_env(c: &Ctx, env: &mut Env) {
    env.extend(users::env(c.s.str(LAUNCHER, "users").unwrap_or(""), c.s.str(LAUNCHER, "user_default")));
}

// ---- the rows that change something beside the options

fn bool_row(v: bool) -> i64 {
    v.into()
}

pub fn rumble(s: &Stored) -> bool {
    scoped_bool(s, "rumble").unwrap_or(true)
}

pub fn pin_threads(s: &Stored) -> bool {
    scoped_bool(s, "pin_threads").unwrap_or(false)
}

pub fn pause_on_return(s: &Stored) -> bool {
    own_bool(s, "pause_return").unwrap_or(true)
}

pub fn mix_audio(s: &Stored) -> bool {
    s.bool(PEANUTS, "mix_audio").unwrap_or(true)
}

fn guide_float(s: &Stored) -> bool {
    s.bool(PANEL, &format!("guide_float_{}", game::TITLE_ID)).unwrap_or(false)
}

fn guide_alpha(s: &Stored) -> i64 {
    s.int(PANEL, &format!("guide_alpha_{}", game::TITLE_ID)).unwrap_or(80).into()
}

/// The bottom screen shows the guide as the player chose; before a choice, once there is a guide.
pub fn bottom_guide(c: &Ctx) -> bool {
    match c.s.str(PANEL, &format!("page_{}", game::TITLE_ID)) {
        Some("off") => false,
        Some("guide") => true,
        _ => c.f.guide_installed,
    }
}

/// What there is to see without a guide.
fn no_guide_note(c: &Ctx, on: i64, fx: &mut Effect) {
    if on != 0 && !c.f.guide_installed {
        fx.note("The map shows here, and enemy details in fights. For the day-by-day part, prepare the guide (below).");
    }
}

/// The guide in use: the chosen one, else the one imported last.
fn guide_index(c: &Ctx) -> i64 {
    let chosen = c.s.str(PANEL, &format!("guide_use_{}", game::TITLE_ID));
    let pick = c.f.guides.iter().position(|g| Some(g.0.as_str()) == chosen);
    let newest = || c.f.guides.iter().position(|g| Some(&g.0) == c.f.guide_newest.as_ref());
    pick.or_else(newest).map_or(0, |i| i as i64)
}

/// The settings of the save folder's game, read by an earlier version's Smoother next start.
fn shader_watch_env(c: &Ctx, env: &mut Env) {
    if c.s.bool(PANEL, &format!("learn_{}", game::TITLE_ID)) == Some(true) {
        add(env, "PN_SHADERWATCH", 1);
    }
}

fn guide_env(c: &Ctx, env: &mut Env) {
    // the battle page waits for the date too
    if c.f.guide_installed || bottom_guide(c) || guide_float(c.s) {
        add(env, "DM_PN_GUIDE", 1);
    }
    add(env, "DM_PN_ENEMIES", &c.f.enemies_file);
}

fn shdump_env(c: &Ctx, env: &mut Env) {
    add(env, "DM_NVN_SHDUMP", &c.f.shdump_dir);
}

const OCCLUSION: &str = "DM_VK_OCCLUSION";
const OCCLUSION_VALUES: [Option<&str>; 3] = [None, Some("1"), Some("0")];

/// Set through the advanced rows' keys: the game's own value, else every game's.
fn occlusion_get(c: &Ctx) -> i64 {
    let name = format!("adv:{OCCLUSION}");
    let value = own_str(c.s, &name).or_else(|| c.s.str(LAUNCHER, &name));
    OCCLUSION_VALUES.iter().position(|v| v.is_some() && *v == value).map_or(0, |i| i as i64)
}

fn occlusion_set(_: &Ctx, v: i64, fx: &mut Effect) {
    let name = format!("adv:{OCCLUSION}");
    match OCCLUSION_VALUES.get(v as usize).copied().flatten() {
        Some(value) => put_own(fx, &name, Value::Str(value.into())),
        None => fx.writes.push(Change::remove(LAUNCHER, key(&name))),
    }
}

fn volume_percent(c: &Ctx, v: i64) -> String {
    let Some((_, max)) = c.f.volume else { return "-".into() };
    let max = i64::from(max.max(1));
    format!("{} %", (200 * v + max) / (2 * max))
}

/// The values a step left or right reaches from `v`: ten below `low` and ten above it.
fn around(v: i64, low: i64, min: i64, max: i64) -> Vec<i64> {
    let mut out = vec![(low - 10).clamp(min, max), v, (low + 10).clamp(min, max)];
    out.sort_unstable();
    out.dedup();
    out
}

fn tens(v: i64, min: i64, max: i64) -> Vec<i64> {
    around(v, (v + 5) / 10 * 10, min, max)
}

fn touch_get(c: &Ctx, f: fn(&crate::facts::Touch) -> i32) -> i64 {
    c.f.touch.as_ref().map_or(0, |t| f(t).into())
}

fn touch_hidden(c: &Ctx) -> bool {
    c.f.touch.is_some_and(|t| t.mode == 2)
}

const BF_PERF: Setting = Setting {
    id: "bf_perf",
    label: "Performance model",
    help: "A lighter frame generation model.",
    kind: Kind::Toggle,
    mark: Mark::Live,
    values: |_| BOTH.to_vec(),
    get: |c| bool_row(bf_perf(c.s)),
    text: |_, v| on_off(v),
    set: |_, v, fx| {
        put_global(fx, "bf_perf", Value::Bool(v != 0));
        fx.env("DM_BF_PERF", v);
    },
    dim: bloodframe_only,
    ..NONE
};

/// In the order a start adds their options; rows come after.
pub const SETTINGS: &[Setting] = &[
    Setting {
        id: "output",
        label: "Output resolution",
        help: "Native fills the whole screen. The others are 16:9 and faster.",
        mark: Mark::Start("DM_UE_OUTPUT"),
        env: output_env,
        values: |_| OUTPUTS.to_vec(),
        get: output_get,
        text: output_text,
        set: |_, v, fx| put_own(fx, "output_lines", Value::Int(v as i32)),
        ..NONE
    },
    Setting {
        id: "console_mode",
        label: "Handheld mode",
        env: opmode_env,
        ..NONE
    },
    Setting {
        id: "shader_watch",
        label: "Smoother next start",
        env: shader_watch_env,
        ..NONE
    },
    Setting {
        id: "time",
        label: "Time of day",
        env: time_env,
        ..NONE
    },
    option_toggle!(game::WAIT_LIGHTING),
    option_toggle!(game::FREE_BUFFERS),
    group!(&game::UE_SHADOW),
    group!(&game::UE_SHADOW_FEW),
    group!(&game::UE_GLOW),
    group!(&game::UE_TEXTURE),
    live_toggle!(game::TEX_BUDGET),
    group!(&game::UE_EFFECTS),
    group!(&game::UE_DISTANCE),
    group!(&game::UE_RES),
    group!(&game::UE_UPSCALE),
    Setting {
        id: "multiplier",
        label: "Multiplier",
        help: "Frames drawn for each frame of the game.",
        env: lsfg_env,
        values: |_| vec![0, 2, 3, 4],
        get: multiplier_get,
        text: multiplier_text,
        set: multiplier_set,
        dim: |c| !c.f.lsfg_build,
        ..NONE
    },
    Setting {
        id: "lsfg_target",
        label: "Target frame rate",
        values: |_| LSFG_TARGETS.to_vec(),
        get: |c| lsfg_target(c.s).into(),
        text: |_, v| if v == 0 { "Fixed multiplier".into() } else { format!("{v} fps") },
        set: |c, v, fx| {
            put_global(fx, "lsfg_target", Value::Int(v as i32));
            frame_gen_push(c, fx);
        },
        dim: lsfg_off,
        ..NONE
    },
    Setting {
        id: "lsfg_flow",
        label: "Flow scale",
        help: "Motion estimation resolution. Lower is faster.",
        step: Step::Clamp,
        values: |_| LSFG_FLOWS.to_vec(),
        get: |c| lsfg_flow(c.s).into(),
        text: |_, v| format!("{v} %"),
        set: |c, v, fx| {
            put_global(fx, "lsfg_flow", Value::Int(v as i32));
            frame_gen_push(c, fx);
        },
        dim: lsfg_off,
        ..NONE
    },
    BF_PERF,
    Setting {
        id: "bf_fp16",
        label: "Half precision (FP16)",
        kind: Kind::Toggle,
        mark: Mark::Live,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(bf_fp16(c.s)),
        text: |_, v| on_off(v),
        set: |_, v, fx| {
            put_global(fx, "bf_fp16", Value::Bool(v != 0));
            fx.env("DM_BF_FP16", v);
        },
        dim: bloodframe_only,
        ..NONE
    },
    Setting {
        id: "fg_engine",
        label: "Engine",
        mark: Mark::Live,
        values: |_| indexes(LSFG_ENGINES.len()),
        get: |c| LSFG_ENGINES.iter().position(|e| *e == lsfg_engine(c)).map_or(-1, |i| i as i64),
        text: engine_text,
        set: |_, v, fx| {
            put_global(fx, "fg_engine", Value::Str(LSFG_ENGINES[v as usize].into()));
            fx.env("DM_FG_ENGINE", LSFG_ENGINES[v as usize]);
        },
        dim: lsfg_off,
        ..NONE
    },
    Setting {
        id: "upscaler_present",
        label: "Screen scaling",
        env: upscaler_env,
        ..NONE
    },
    Setting {
        id: "guide_options",
        label: "Guide",
        env: guide_env,
        ..NONE
    },
    Setting {
        id: "crt",
        label: "CRT filter",
        mark: Mark::Live,
        env: |c, env| add(env, "DM_VK_CRT", crt_mode(c.s)),
        values: |_| indexes(CRT_MODES.len()),
        get: |c| crt_mode(c.s),
        text: |_, v| label_of(&CRT_MODES, v),
        set: crt_set,
        ..NONE
    },
    Setting {
        id: "fps_cap",
        label: "Frame rate cap",
        step: Step::WrapFromFirst,
        env: cap_env,
        values: offered_caps,
        get: cap_get,
        text: |_, v| if v <= 0 { "Game owned".into() } else { format!("{v} fps") },
        set: cap_set,
        ..NONE
    },
    Setting {
        id: "gpu_driver",
        label: "Driver",
        help: "Used from the next start.",
        mark: Mark::Start("DM_VK_DRIVER"),
        env: driver_env,
        values: |c| indexes(driver_picks(c).len()),
        get: driver_get,
        text: |c, _| driver_label(c, own_str(c.s, "gpu_driver")),
        set: driver_set,
        ..NONE
    },
    Setting {
        id: "gpu_ts",
        label: "GPU timing",
        env: gpu_ts_env,
        ..NONE
    },
    Setting {
        id: "pso_async",
        label: "Async shaders",
        help: "New shaders are built in the background: a short pop-in instead of a freeze.",
        kind: Kind::Toggle,
        mark: Mark::Live,
        env: pso_env,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(pso_async(c.s)),
        text: |_, v| on_off(v),
        set: |_, v, fx| {
            put_own(fx, "vk_pso_async", Value::Bool(v != 0));
            fx.env("DM_VK_PSO_ASYNC", pso_threads(v != 0));
        },
        ..NONE
    },
    Setting {
        id: "shdump",
        label: "Shader captures",
        env: shdump_env,
        ..NONE
    },
    Setting {
        id: "pad_map",
        label: "Button mapping",
        env: pad_map_env,
        ..NONE
    },
    Setting {
        id: "motion",
        label: "Motion sensitivity",
        env: motion_env,
        ..NONE
    },
    Setting {
        id: "picture",
        label: "Picture",
        env: picture_env,
        ..NONE
    },
    Setting {
        id: "language",
        label: "Game language",
        help: "The game's texts. Used from the next start.",
        mark: Mark::Starts(&["DM_LANG", "DM_ROMFS_ADD"]),
        env: language_env,
        get: |c| language(c) as i64,
        text: |_, v| game::LANGUAGES[v as usize].label(),
        ..NONE
    },
    Setting {
        id: "users",
        label: "Users",
        env: users_env,
        ..NONE
    },
    // rows without options
    Setting {
        id: "overlay",
        label: "Show FPS overlay",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(global_bool(c.s, "overlay").unwrap_or(true)),
        text: |_, v| on_off(v),
        set: |_, v, fx| put_global(fx, "overlay", Value::Bool(v != 0)),
        ..NONE
    },
    Setting {
        id: "rumble",
        label: "Vibration",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(rumble(c.s)),
        text: |_, v| on_off(v),
        set: |_, v, fx| {
            put_own(fx, "rumble", Value::Bool(v != 0));
            fx.call(format!("rumble {v}"));
        },
        ..NONE
    },
    Setting {
        id: "rumble_strength",
        label: "Vibration strength",
        step: Step::Clamp,
        values: |c| if c.f.pads.is_empty() { Vec::new() } else { indexes(4) },
        get: |c| c.f.pads.first().map_or(0, |p| p.rumble.min(3) as i64),
        text: |c, v| {
            if c.f.pads.is_empty() {
                "No controller".into()
            } else {
                label_of(&["Off", "Weak", "Normal", "Strong"], v)
            }
        },
        set: |_, v, fx| fx.call(format!("pad_rumble {v}")),
        dim: |c| !rumble(c.s) || c.f.pads.is_empty(),
        ..NONE
    },
    Setting {
        id: "touch_mode",
        label: "Show on-screen controls",
        values: |_| indexes(3),
        get: |c| touch_get(c, |t| t.mode),
        text: |_, v| label_of(&["Auto (no controller)", "On", "Off"], v),
        set: |_, v, fx| fx.call(format!("touch_mode {v}")),
        ..NONE
    },
    Setting {
        id: "touch_opacity",
        label: "Opacity",
        step: Step::Clamp,
        values: |c| tens(touch_get(c, |t| t.opacity), 10, 100),
        get: |c| touch_get(c, |t| t.opacity),
        text: |_, v| format!("{v} %"),
        set: |_, v, fx| fx.call(format!("touch_opacity {v}")),
        dim: touch_hidden,
        ..NONE
    },
    Setting {
        id: "touch_size",
        label: "Size",
        step: Step::Clamp,
        values: |c| tens(touch_get(c, |t| t.size), 60, 150),
        get: |c| touch_get(c, |t| t.size),
        text: |_, v| format!("{v} %"),
        set: |_, v, fx| fx.call(format!("touch_size {v}")),
        dim: touch_hidden,
        ..NONE
    },
    Setting {
        id: "volume",
        label: "Volume",
        step: Step::Clamp,
        values: |c| c.f.volume.map_or_else(Vec::new, |(_, max)| indexes(max.max(0) as usize + 1)),
        get: |c| c.f.volume.map_or(0, |v| v.0.into()),
        text: volume_percent,
        set: |_, v, fx| fx.call(format!("volume {v}")),
        ..NONE
    },
    Setting {
        id: "mix_audio",
        label: "Other apps' sound",
        help: "Music or a video of another app plays beside the game.",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(mix_audio(c.s)),
        text: |_, v| if v != 0 { "Play beside the game".into() } else { "Pause while playing".into() },
        set: |_, v, fx| {
            fx.writes.push(Change::put(PEANUTS, "mix_audio", Value::Bool(v != 0)));
            fx.call(format!("audio_share {v}"));
            fx.note(if v != 0 {
                "Music and videos of other apps keep playing with the game."
            } else {
                "The game pauses other apps' music and videos."
            });
        },
        ..NONE
    },
    Setting {
        id: "bottom_screen",
        label: "Bottom screen",
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(bottom_guide(c)),
        text: |_, v| if v != 0 { "Guide and map".into() } else { "Off".into() },
        set: |c, v, fx| {
            no_guide_note(c, v, fx);
            fx.call(if v != 0 { "bottom_screen guide" } else { "bottom_screen off" });
        },
        ..NONE
    },
    Setting {
        id: "steam_stay",
        label: "Stay signed in to Steam",
        help: "For import and upload. The sign-in is kept encrypted on this device. When off, you scan a code each time and are signed out afterwards.",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(steam_stay(c.s)),
        text: |_, v| on_off(v),
        set: |c, v, fx| {
            put_own(fx, "steam_stay", Value::Bool(v != 0));
            if v == 0 && c.f.steam_login {
                fx.call("steam_out");
            }
        },
        ..NONE
    },
    Setting {
        id: "guide_float",
        label: "On-screen guide",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(guide_float(c.s)),
        text: |_, v| on_off(v),
        set: |c, v, fx| {
            no_guide_note(c, v, fx);
            fx.writes.push(Change::put(PANEL, format!("guide_float_{}", game::TITLE_ID), Value::Bool(v != 0)));
            fx.call("guide_refresh");
        },
        ..NONE
    },
    Setting {
        id: "guide_alpha",
        label: "Guide opacity",
        step: Step::Clamp,
        values: |c| around(guide_alpha(c.s), guide_alpha(c.s), 20, 100),
        get: |c| guide_alpha(c.s),
        text: |_, v| format!("{v} %"),
        set: |_, v, fx| {
            fx.writes.push(Change::put(PANEL, format!("guide_alpha_{}", game::TITLE_ID), Value::Int(v as i32)));
            fx.call("guide_refresh");
        },
        dim: |c| !guide_float(c.s),
        ..NONE
    },
    Setting {
        id: "guide_use",
        label: "Guide",
        values: |c| indexes(c.f.guides.len()),
        get: guide_index,
        text: |c, v| c.f.guides.get(v as usize).map_or_else(String::new, |g| g.1.clone()),
        set: |c, v, fx| {
            let Some(g) = c.f.guides.get(v as usize) else { return };
            fx.writes.push(Change::put(PANEL, format!("guide_use_{}", game::TITLE_ID), Value::Str(g.0.clone())));
            fx.call("guide_changed");
        },
        ..NONE
    },
    Setting {
        id: "pause_return",
        label: "Pause in background",
        kind: Kind::Toggle,
        values: |_| BOTH.to_vec(),
        get: |c| bool_row(pause_on_return(c.s)),
        text: |_, v| on_off(v),
        set: |_, v, fx| put_own(fx, "pause_return", Value::Bool(v != 0)),
        ..NONE
    },
    start_toggle!(game::SKIP_WARNINGS, true),
    start_toggle!(game::SKIP_MOVIE, false),
    Setting {
        id: "occlusion",
        label: "Occlusion culling",
        mark: Mark::Start(OCCLUSION),
        values: |_| indexes(3),
        get: occlusion_get,
        text: |_, v| label_of(&["Auto", "GPU queries", "Always visible"], v),
        set: occlusion_set,
        ..NONE
    },
];
