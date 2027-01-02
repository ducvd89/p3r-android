//! The side menu's rows and what left / right and a press do.

use p3rapp::facts::{Driver, Facts, Pad, Releases, Touch, Update};
use p3rapp::menu::{Page, Row, activate, change, check_note, confirm_back_keys, encode, rows, status};
use p3rapp::settings::Effect;
use p3rapp::settings::store::{Change, LAUNCHER, PANEL, PEANUTS, Stored, Value};

const ID: &str = "040091C0232EE000";

fn key(name: &str) -> String {
    format!("{name}@{ID}")
}

fn fresh() -> Stored {
    let mut s = Stored::default();
    s.put(LAUNCHER, "option_reset_epoch", Value::Int(2));
    s
}

fn facts() -> Facts {
    Facts {
        live: true,
        lsfg_build: true,
        lsfg_dll: Some("/dll".into()),
        home: "/storage/emulated/0/Android/data/p.q/files".into(),
        stamp: "now".into(),
        version: "1.2.0".into(),
        fixups: Some("# FPS_TARGET_PTR x\n".into()),
        drivers: vec![Driver {
            dir: "T".into(),
            name: "Turnip".into(),
            version: "27".into(),
            path: "/d/T".into(),
        }],
        touch: Some(Touch { mode: 0, opacity: 55, size: 100 }),
        volume: Some((7, 15)),
        updater_available: true,
        ..Facts::default()
    }
}

fn find(rows: Vec<Row>, id: &str) -> Row {
    rows.into_iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no row {id}"))
}

/// The row's values as `dir` steps through them, the writes kept.
fn walk(page: Page, id: &str, dir: i32, steps: usize, s: &mut Stored, f: &Facts) -> Vec<String> {
    (0..steps)
        .map(|_| {
            let fx = change(id, dir, s, f);
            s.apply(&fx.writes);
            find(rows(page, s, f), id).value
        })
        .collect()
}

#[test]
fn every_page_has_its_rows() {
    let ids = |p| rows(p, &fresh(), &facts()).into_iter().map(|r| r.id).collect::<Vec<_>>().join(" ");
    assert_eq!(
        ids(Page::Main),
        "language page:graphics page:framegen page:controls page:touch page:audio page:screen page:app page:steam page:debug update close"
    );
    assert_eq!(
        ids(Page::Graphics),
        "fps_cap output ue_res ue_upscale ue_shadow ue_shadow_few ue_glow ue_texture DM_UE_TEX_BUDGET ue_effects ue_distance crt driver overlay pso_async back"
    );
    assert_eq!(ids(Page::FrameGen), "fg_engine multiplier lsfg_target lsfg_flow bf_perf bf_fp16 lsfg_dll back");
    assert_eq!(ids(Page::Controls), "button_layout rumble rumble_strength back");
    assert_eq!(ids(Page::Touch), "touch_mode touch_opacity touch_size edit_layout reset_layout back");
    assert_eq!(ids(Page::Audio), "volume mix_audio back");
    assert_eq!(ids(Page::Screen), "bottom_screen guide_float guide_alpha prepare_guide import_guide back");
    assert_eq!(ids(Page::App), "pause_return save_folder export_save import_save quit back");
    assert_eq!(ids(Page::Debug), "dump_frame DM_UE_SKIP_WARNINGS DM_UE_SKIP_MOVIE occlusion back");
    assert_eq!(ids(Page::Driver), "gpu_driver driver_zip driver_github back");
    let none = Facts {
        touch: None,
        lsfg_build: false,
        ..facts()
    };
    assert!(rows(Page::Main, &fresh(), &none).iter().all(|r| r.id != "page:touch"));
    assert_eq!(rows(Page::FrameGen, &fresh(), &none)[0].value, "Not in this build");
}

#[test]
fn graphics_choices_step_and_save() {
    let (mut s, f) = (fresh(), facts());
    assert_eq!(
        walk(Page::Graphics, "fps_cap", 1, 8, &mut s, &f),
        ["45 fps", "40 fps", "30 fps", "20 fps", "15 fps", "Game owned", "60 fps", "45 fps"]
    );
}

#[test]
fn a_group_goes_through_default_and_its_members() {
    let (mut s, f) = (fresh(), facts());
    assert_eq!(walk(Page::Graphics, "ue_res", 1, 5, &mut s, &f), ["50%", "100%", "85%", "75%", "67%"]);
    assert_eq!(walk(Page::Graphics, "ue_upscale", 1, 4, &mut s, &f), ["GSR 2", "FSR 3.1", "TAA", "TAA upscaling"]);
    assert_eq!(walk(Page::Graphics, "ue_shadow", -1, 3, &mut s, &f), ["Medium", "Default", "Low"]);
    assert_eq!(walk(Page::Graphics, "ue_shadow_few", 1, 3, &mut s, &f), ["Reduced", "Low", "Default"]);
    let fx = change("ue_res", 1, &s, &f);
    assert_eq!(fx.live, ["env DM_UE_RES_LOWEST=1", "env DM_UE_RES_HIGH=0", "env DM_UE_RES_MED=0", "env DM_UE_RES_LOW=0"]);
    assert_eq!(fx.writes.len(), 4);
    assert_eq!(find(rows(Page::Graphics, &s, &Facts { live: false, ..f }), "ue_res").value, "67% - next start");
    assert_eq!(status(&s, &facts())[0], "Scene resolution 67 %");
}

#[test]
fn crt_overlay_and_async_shaders() {
    let (mut s, f) = (fresh(), facts());
    assert_eq!(
        walk(Page::Graphics, "crt", 1, 6, &mut s, &f),
        ["Scanlines", "CRT", "Curved CRT", "Dot matrix", "LCD3x", "Off"]
    );
    assert_eq!(change("crt", -1, &s, &f).live, ["env DM_VK_CRT=5"]);
    assert_eq!(walk(Page::Graphics, "overlay", 1, 2, &mut s, &f), ["Off", "On"]);
    assert_eq!(walk(Page::Graphics, "pso_async", 1, 1, &mut s, &f), ["Off"]);
    assert_eq!(find(rows(Page::Graphics, &s, &f), "pso_async").value, "Off");
    assert_eq!(change("pso_async", 1, &s, &f).live, ["env DM_VK_PSO_ASYNC=2"]);
    assert_eq!(change("DM_UE_TEX_BUDGET", 1, &s, &f).live, ["env DM_UE_TEX_BUDGET=0"]);
    assert_eq!(find(rows(Page::Graphics, &s, &Facts { live: false, ..f }), "pso_async").value, "Off - next start");
}

#[test]
fn the_cap_is_sent_to_the_host() {
    let (s, f) = (fresh(), facts());
    let fx = change("fps_cap", -1, &s, &f);
    assert_eq!(fx.calls, ["fps_cap 0"]);
    assert_eq!(
        fx.writes,
        [
            Change::put(LAUNCHER, key("fps_cap"), Value::Int(0)),
            Change::put(LAUNCHER, key("fps_cap_list"), Value::Str("target".into()))
        ]
    );
    let owned = Facts { fps_cap_live: Some(30), ..f };
    assert_eq!(find(rows(Page::Graphics, &s, &owned), "fps_cap").value, "30 fps");
}

#[test]
fn frame_generation_rows() {
    let (mut s, f) = (fresh(), facts());
    assert_eq!(walk(Page::FrameGen, "multiplier", 1, 4, &mut s, &f), ["2x", "3x", "4x", "Off"]);
    let fx = change("multiplier", -1, &s, &f);
    assert_eq!(fx.calls, ["framegen 1 4 0 50"]);
    s.apply(&fx.writes);
    assert_eq!(walk(Page::FrameGen, "lsfg_target", 1, 4, &mut s, &f), ["60 fps", "90 fps", "120 fps", "Fixed multiplier"]);
    assert_eq!(walk(Page::FrameGen, "lsfg_flow", 1, 3, &mut s, &f), ["75 %", "100 %", "100 %"]);
    assert_eq!(walk(Page::FrameGen, "fg_engine", 1, 3, &mut s, &f), ["LSFG 4.0", "MAKO-FG", "LSFG 3.1"]);
    assert_eq!(change("fg_engine", 1, &s, &f).live, ["env DM_FG_ENGINE=lsfg4"]);
    let picked = Facts { lsfg_dll: Some("/d/Lossless.dll".into()), ..f.clone() };
    assert_eq!(activate("lsfg_dll_new", false, &s, &picked).live, ["env DM_LSFG_DLL=/d/Lossless.dll", "env DM_FG_ENGINE=lsfg"]);
    assert_eq!(walk(Page::FrameGen, "bf_perf", 1, 1, &mut s, &f), ["On"]);
    assert_eq!(change("bf_fp16", 1, &s, &f).live, ["env DM_BF_FP16=0"]);
    let failed = Facts {
        frame_gen_status: "-1 no Lossless.dll".into(),
        ..f.clone()
    };
    assert_eq!(find(rows(Page::FrameGen, &s, &failed), "multiplier").value, "No Lossless.dll");
    s.put(LAUNCHER, "fg_engine", Value::Str("lsfg4".into()));
    let fell = Facts {
        frame_gen_status: "0 LSFG 3.1 instead".into(),
        ..f
    };
    let r = rows(Page::FrameGen, &s, &fell);
    assert_eq!(find(r.clone(), "fg_engine").value, "LSFG 4.0 failed, 3.1 runs");
    assert!(find(r, "bf_fp16").dim);
}

/// A controller without face buttons of its own plays with the game's layout, a new player's is Xbox: the menu must say and use the same.
#[test]
fn a_controller_without_a_layout_follows_the_games() {
    for own in ["", "BUTTON_L1=ZL"] {
        let f = Facts {
            pads: vec![Pad {
                map: own.into(),
                rumble: 2,
            }],
            ..facts()
        };
        let mut s = Stored::default();
        assert_eq!(find(rows(Page::Controls, &s, &f), "button_layout").value, "Xbox (A bottom)", "{own}");
        assert_eq!(confirm_back_keys(&s, &f), [96, 97], "{own}");
        // the first press goes to the other one, in the game's setting and on the controller
        let fx = change("button_layout", 1, &s, &f);
        assert!(format!("{fx:?}").contains("BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X"), "{fx:?}");
        s.apply(&fx.writes);
        assert_eq!(find(rows(Page::Controls, &s, &f), "button_layout").value, "Nintendo (A right)", "{own}");
        assert_eq!(confirm_back_keys(&s, &f), [97, 96], "{own}");
    }
}

#[test]
fn the_button_layout_swaps_the_faces_and_keeps_the_rest() {
    let mut s = fresh();
    let f = Facts {
        pads: vec![Pad {
            map: "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y,BUTTON_L1=ZL".into(),
            rumble: 2,
        }],
        ..facts()
    };
    assert_eq!(find(rows(Page::Controls, &s, &f), "button_layout").value, "Xbox (A bottom)");
    let fx = change("button_layout", 1, &s, &f);
    assert_eq!(fx.writes, [Change::put(LAUNCHER, key("pad_map"), Value::Str(String::new()))]);
    assert_eq!(fx.calls[1], "pad_map 0 BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X,BUTTON_L1=ZL");
    s.apply(&fx.writes);
    assert_eq!(find(rows(Page::Controls, &s, &facts()), "button_layout").value, "Nintendo (A right)");
    assert_eq!(find(rows(Page::Controls, &s, &f), "rumble_strength").value, "Normal");
    assert_eq!(change("rumble_strength", 1, &s, &f).calls, ["pad_rumble 3"]);
    assert!(change("rumble_strength", 1, &s, &facts()).note.unwrap().starts_with("Connect a controller"));
}

#[test]
fn touch_volume_and_sound_of_other_apps() {
    let (s, f) = (fresh(), facts());
    assert_eq!(change("touch_opacity", 1, &s, &f).calls, ["touch_opacity 70"]);
    assert_eq!(change("touch_opacity", -1, &s, &f).calls, ["touch_opacity 50"]);
    assert_eq!(change("touch_size", -1, &s, &f).calls, ["touch_size 90"]);
    assert_eq!(change("touch_mode", -1, &s, &f).calls, ["touch_mode 2"]);
    assert_eq!(find(rows(Page::Audio, &s, &f), "volume").value, "47 %");
    assert_eq!(change("volume", 1, &s, &f).calls, ["volume 8"]);
    let fx = change("mix_audio", 1, &s, &f);
    assert_eq!(fx.writes, [Change::put(PEANUTS, "mix_audio", Value::Bool(false))]);
    assert_eq!(fx.note.as_deref(), Some("The game pauses other apps' music and videos."));
}

#[test]
fn the_second_screen_and_guides() {
    let mut s = fresh();
    let f = facts();
    // without a guide both can be on, for the enemy details; the bottom screen is only so by choice
    assert_eq!(find(rows(Page::Screen, &s, &f), "bottom_screen").value, "Off");
    let on = change("bottom_screen", 1, &s, &f);
    assert_eq!(on.calls, ["bottom_screen guide"]);
    assert!(on.note.unwrap().starts_with("The map shows here, and enemy details in fights."));
    s.put(PANEL, &format!("page_{ID}"), Value::Str("guide".into()));
    assert_eq!(find(rows(Page::Screen, &s, &f), "bottom_screen").value, "Guide and map");
    assert_eq!(change("bottom_screen", 1, &s, &f).note, None);
    assert_eq!(walk(Page::Screen, "guide_float", 1, 2, &mut s, &f), ["On", "Off"]);
    let mut s = fresh();
    let f = Facts {
        guide_installed: true,
        guides: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
        guide_newest: Some("b".into()),
        ..f
    };
    assert_eq!(find(rows(Page::Screen, &s, &f), "guide_use").value, "B");
    assert_eq!(walk(Page::Screen, "guide_use", 1, 1, &mut s, &f), ["A"]);
    assert_eq!(change("bottom_screen", 1, &s, &f).calls, ["bottom_screen off"]);
    s.put(PANEL, &format!("page_{ID}"), Value::Str("off".into()));
    assert_eq!(status(&s, &f)[1], "Bottom screen: off");
    assert!(find(rows(Page::Screen, &s, &f), "guide_alpha").dim);
    assert_eq!(walk(Page::Screen, "guide_alpha", 1, 3, &mut s, &f), ["90 %", "100 %", "100 %"]);
}

#[test]
fn the_guide_is_prepared_once_at_a_time() {
    let (s, f) = (fresh(), facts());
    assert_eq!(find(rows(Page::Screen, &s, &f), "prepare_guide").label, "Prepare the guide (PowerPyx)");
    let fx = activate("prepare_guide", false, &s, &f);
    assert_eq!(fx.calls, ["guide_prepare"]);
    assert!(!fx.close);
    let f = Facts { guide_work: Some("Downloading 40 KB".into()), ..f };
    assert_eq!(find(rows(Page::Screen, &s, &f), "prepare_guide").value, "Downloading 40 KB");
    assert_eq!(activate("prepare_guide", false, &s, &f), Effect::default());
}

#[test]
fn confirm_rows_need_two_presses() {
    let (s, f) = (fresh(), facts());
    let first = activate("quit", false, &s, &f);
    assert_eq!(
        first,
        Effect {
            arm: Some("Press again to quit".into()),
            ..Effect::default()
        }
    );
    let second = activate("quit", true, &s, &f);
    assert!(second.close && second.calls == ["quit"]);
    assert!(activate("import_save", false, &s, &f).note.unwrap().starts_with("No save-040091C0232EE000-*.zip"));
    let zip = Facts {
        export_zip: Some("save.zip".into()),
        ..f.clone()
    };
    assert_eq!(activate("import_save", false, &s, &zip).arm.as_deref(), Some("Press again to import"));
    assert_eq!(activate("import_save", true, &s, &zip).calls, ["import_save save.zip"]);
    let pending = Facts {
        import_pending: true,
        ..f.clone()
    };
    assert_eq!(activate("import_save", true, &s, &pending).calls, ["import_cancel"]);
    let pc = activate("import_pc", false, &s, &f);
    assert!(pc.close && pc.calls == ["import_pc"]);
    let mut s = fresh();
    s.put(LAUNCHER, &key("gpu_driver"), Value::Str("T".into()));
    assert!(activate("driver_remove", false, &s, &f).arm.is_some());
    let gone = activate("driver_remove", true, &s, &f);
    assert_eq!(gone.calls, ["driver_delete T"]);
    assert_eq!(gone.writes, [Change::remove(LAUNCHER, key("gpu_driver"))]);
}

#[test]
fn the_driver_pages() {
    let (mut s, f) = (fresh(), facts());
    assert_eq!(find(rows(Page::Graphics, &s, &f), "driver").value, "Default (System) ›");
    assert_eq!(walk(Page::Driver, "gpu_driver", 1, 3, &mut s, &f), ["System", "Turnip", "Default (System)"]);
    let listed = Facts {
        releases: Releases::Listed(vec![("Turnip_v28.ZIP".into(), 3 << 20)]),
        ..f.clone()
    };
    let r = rows(Page::DriverGet, &s, &listed);
    assert_eq!((r[0].label.as_str(), r[0].value.as_str()), ("Turnip_v28", "3 MB ›"));
    assert_eq!(activate(&r[0].id, false, &s, &listed).calls, ["driver_fetch 0"]);
    let failed = Facts {
        releases: Releases::Failed("No answer: x".into()),
        ..f
    };
    assert_eq!(rows(Page::DriverGet, &s, &failed)[0].value, "No answer: x");
}

#[test]
fn a_frame_dump_names_its_file() {
    for (skip, value) in [("DM_UE_SKIP_WARNINGS", "On"), ("DM_UE_SKIP_MOVIE", "Off")] {
        assert_eq!(find(rows(Page::Debug, &fresh(), &facts()), skip).value, value);
        assert!(change(skip, 1, &fresh(), &facts()).live.is_empty());
    }
    let fx = activate("dump_frame", false, &fresh(), &facts());
    assert_eq!(fx.live, ["shot /storage/emulated/0/Android/data/p.q/files/shots/040091C0232EE000-now.png"]);
    assert_eq!(fx.note.as_deref(), Some("The next frame goes to Android/data/p.q/files/shots/040091C0232EE000-now.png."));
    let off = Facts { live: false, ..facts() };
    assert!(activate("dump_frame", false, &fresh(), &off).live.is_empty());
}

#[test]
fn the_update_row_follows_the_download() {
    let s = fresh();
    let at = |phase: &str, can_install| Facts {
        update: Update {
            phase: phase.into(),
            tag: Some("v2".into()),
            done: 1,
            total: 4,
            ..Update::default()
        },
        can_install,
        ..facts()
    };
    let value = |f: &Facts| find(rows(Page::Main, &s, f), "update").value;
    assert_eq!(value(&at("idle", true)), "v1.2.0: check ›");
    assert_eq!(value(&at("found", true)), "v2 available: download ›");
    assert_eq!(value(&at("running", true)), "Downloading 25 %");
    assert_eq!(value(&at("ready", true)), "v2 ready: install ›");
    assert_eq!(activate("update", false, &s, &at("idle", true)).calls, ["update_check"]);
    assert_eq!(activate("update", false, &s, &at("found", true)).calls, ["update_download"]);
    assert_eq!(activate("update", false, &s, &at("ready", false)).calls, ["update_allow_installs"]);
    assert_eq!(activate("update", false, &s, &at("ready", true)).ask.unwrap().2, "update_yes");
    assert_eq!(activate("update_yes", false, &s, &at("ready", true)).calls, ["update_install"]);
    assert_eq!(check_note(&at("none", true)), Some(("You have the latest version, v1.2.0.".into(), true)));
}

#[test]
fn rows_and_effects_encode() {
    let (s, f) = (fresh(), facts());
    let text = String::from_utf8(encode(&rows(Page::Audio, &s, &f))).unwrap();
    assert_eq!(text.lines().next().unwrap(), "volume\t0\tVolume\t47 %\t\t0\t0");
    let fx = String::from_utf8(change("mix_audio", 1, &s, &f).encode()).unwrap();
    assert_eq!(fx.lines().next().unwrap(), "W\tpeanuts\tmix_audio\tb\tfalse");
}

/// The stored values after a change, by the way they take on the phone: the change as text, Java's preference file, and
/// Java's text of every value, where a boolean is 1 or 0.
fn through_java(s: &Stored, writes: &[Change]) -> Stored {
    let mut s = s.clone();
    s.apply(writes);
    let mut text = String::new();
    for file in [LAUNCHER, PEANUTS, PANEL, "controllers"] {
        for key in s.keys(file) {
            let line = Change::put(match file { LAUNCHER => LAUNCHER, PEANUTS => PEANUTS, PANEL => PANEL, _ => "controllers" }, key, s.get(file, key).unwrap().clone()).encode();
            let line = line.trim_end_matches('\n');
            let line = line.strip_suffix("\tb\ttrue").map(|l| format!("{l}\tb\t1")).unwrap_or(line.into());
            text += &line.strip_suffix("\tb\tfalse").map(|l| format!("{l}\tb\t0")).unwrap_or(line.clone());
            text.push('\n');
        }
    }
    Stored::parse(&text)
}

/// Every row that writes a choice shows another value at once, each way, in a running game.
#[test]
fn a_changed_row_shows_its_new_value() {
    let f = Facts {
        guide_installed: true,
        guides: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
        guide_newest: Some("b".into()),
        ..facts()
    };
    let mut seen = Vec::new();
    for page in [Page::Graphics, Page::FrameGen, Page::Controls, Page::Audio, Page::Screen, Page::App, Page::Debug, Page::Driver] {
        for id in rows(page, &fresh(), &f).into_iter().map(|r| r.id) {
            let mut s = fresh();
            let mut changed = 0;
            for dir in [1, 1, -1, -1, -1] {
                let fx = change(&id, dir, &s, &f);
                if fx.writes.is_empty() {
                    continue;
                }
                let before = find(rows(page, &s, &f), &id);
                let mut direct = s.clone();
                direct.apply(&fx.writes);
                s = through_java(&s, &fx.writes);
                let after = find(rows(page, &s, &f), &id);
                assert_eq!(after.value, find(rows(page, &direct, &f), &id).value, "{id}: lost on the way through Java");
                changed += usize::from(after.value != before.value);
            }
            if changed > 0 {
                seen.push(id);
            } else if !change(&id, 1, &fresh(), &f).writes.is_empty() {
                panic!("{id}: its value never changes");
            }
        }
    }
    eprintln!("rows: {}", seen.join(" "));
    assert!(seen.len() >= 18, "{seen:?}");
}

#[test]
fn the_output_resolution_is_the_next_starts() {
    let (mut s, mut f) = (fresh(), facts());
    f.screen = (1240, 1080);
    f.started = vec![("DM_UE_OUTPUT".into(), "1240x1080".into())];
    assert_eq!(find(rows(Page::Graphics, &s, &f), "output").value, "Native (1240x1080)");
    assert_eq!(
        walk(Page::Graphics, "output", 1, 4, &mut s, &f),
        ["1080p - next start", "720p - next start", "480p - next start", "Native (1240x1080)"]
    );
}

/// Staying signed in to Steam is the player's own choice, and taking it back ends the sign-in.
#[test]
fn staying_signed_in_to_steam_is_opt_in() {
    let (mut s, mut f) = (fresh(), Facts { has_save: true, ..facts() });
    let ids = |s: &Stored, f: &Facts| rows(Page::Steam, s, f).into_iter().map(|r| r.id).collect::<Vec<_>>().join(" ");
    assert_eq!(ids(&s, &f), "import_pc upload_pc steam_stay back");
    assert!(!find(rows(Page::Steam, &s, &f), "steam_stay").on);
    assert_eq!(activate("upload_pc", false, &s, &f).calls, ["upload_pc"]);
    assert!(activate("upload_pc", false, &s, &Facts { has_save: false, ..facts() }).calls.is_empty());
    s.apply(&change("steam_stay", 1, &s, &f).writes);
    assert!(find(rows(Page::Steam, &s, &f), "steam_stay").on);
    f.steam_login = true;
    assert_eq!(ids(&s, &f), "import_pc upload_pc steam_stay steam_out back");
    assert_eq!(activate("steam_out", false, &s, &f).calls, ["steam_out"]);
    let fx = change("steam_stay", 1, &s, &f);
    assert_eq!(fx.calls, ["steam_out"]);
    s.apply(&fx.writes);
    assert!(!find(rows(Page::Steam, &s, &f), "steam_stay").on);
}

/// The row names the folder the player picked, not the one with the title's number in it.
#[test]
fn the_save_folder_row() {
    let s = fresh();
    let f = Facts { save_folder: Some("My saves".into()), ..facts() };
    assert_eq!(find(rows(Page::App, &s, &f), "save_folder").value, "My saves ›");
    assert_eq!(find(rows(Page::App, &s, &facts()), "save_folder").value, "App only ›");
    assert_eq!(activate("save_folder", false, &s, &f).calls, ["save_folder"]);
}

/// Vietnamese is English to the console, with other texts added: the two are still told apart.
#[test]
fn vietnamese_is_not_english() {
    let mut s = fresh();
    let mut f = Facts { started: vec![("DM_LANG".into(), "en-US".into())], phone_language: "en-GB".into(), files_dir: "/f".into(), ..facts() };
    let fx = activate("language:vi", false, &s, &f);
    assert_eq!(fx.ask.unwrap().0, "Restart the game in Tiếng Việt?");
    s.apply(&fx.writes);
    assert_eq!(find(rows(Page::Main, &s, &f), "language").value, "Tiếng Việt - tomeocam.vn - next start ›");
    let plan = p3rapp::launch::plan(&s, &f);
    let added = "xrd777/Content/Paks=/f/translations/vi";
    assert_eq!((plan.value("DM_LANG"), plan.value("DM_ROMFS_ADD")), (Some("en-US"), Some(added)));

    f.started.push(("DM_ROMFS_ADD".into(), added.into()));
    assert!(activate("language:vi", false, &s, &f).ask.is_none());
    assert_eq!(find(rows(Page::Main, &s, &f), "language").value, "Tiếng Việt - tomeocam.vn ›");
    let fx = activate("language:en-US", false, &s, &f);
    assert!(fx.ask.is_some());
    s.apply(&fx.writes);
    assert_eq!(p3rapp::launch::plan(&s, &f).value("DM_ROMFS_ADD"), None);
}

/// The list keeps the choice at once and asks for a restart, but not for the language the game runs in.
#[test]
fn the_language_list() {
    let mut s = fresh();
    let f = Facts { started: vec![("DM_LANG".into(), "en-US".into())], phone_language: "en-GB".into(), ..facts() };
    assert_eq!(activate("language", false, &s, &f).page, Some("language"));
    assert_eq!(Page::Language.parent(), Some(Page::Main));
    let list = rows(Page::Language, &s, &f);
    assert_eq!(list.len(), 15);
    assert_eq!(find(list.clone(), "language:vi").label, "Tiếng Việt - tomeocam.vn");
    assert_eq!(list.iter().filter(|r| r.value == "Chosen").map(|r| r.label.as_str()).collect::<Vec<_>>(), ["English"]);

    let fx = activate("language:zh-Hant", false, &s, &f);
    let (question, _, row) = fx.ask.clone().unwrap();
    assert_eq!((question.as_str(), row), ("Restart the game in 繁體中文?", "language_restart"));
    s.apply(&fx.writes);
    assert_eq!(find(rows(Page::Main, &s, &f), "language").value, "繁體中文 - next start ›");
    assert_eq!(p3rapp::launch::plan(&s, &f).value("DM_LANG"), Some("zh-Hant"));
    let yes = activate(row, false, &s, &f);
    assert!(yes.close && yes.calls == ["restart"]);

    let back = activate("language:en-US", false, &s, &f);
    assert!(back.ask.is_none() && back.note.is_some());
    s.apply(&back.writes);
    assert_eq!(find(rows(Page::Main, &s, &f), "language").value, "English ›");
    assert!(activate("language:xx", false, &s, &f).writes.is_empty());

    let start = p3rapp::language::list(&p3rapp::settings::Ctx { s: &s, f: &f });
    assert_eq!(start.lines().count(), 14);
    assert!(start.ends_with("vi\tTiếng Việt - tomeocam.vn\t0"));
    assert_eq!(start.lines().filter(|l| l.ends_with("\t1")).collect::<Vec<_>>(), ["en-US\tEnglish\t1"]);
}

/// Every text a page, a step or a press can show is in the menu's translations, but for names and numbers.
#[test]
fn every_text_has_its_translations() {
    let base = facts();
    let update = |phase: &str, tag: Option<&str>, again: bool| Facts {
        update: Update {
            phase: phase.into(),
            tag: tag.map(Into::into),
            again,
            title: if again { "The download is damaged".into() } else { String::new() },
            done: 1,
            total: u64::from(tag.is_some()) as _,
            ..Update::default()
        },
        can_install: again,
        ..facts()
    };
    let all = [
        facts(),
        Facts { lsfg_build: false, lsfg_dll: None, live: false, has_save: true, up_to_date: true, updater_available: false, ..facts() },
        Facts {
            lsfg_dll: None,
            frame_gen_status: "-1 no Lossless.dll".into(),
            save_busy: true,
            pc_waiting: Some("3".into()),
            shot: Some(true),
            guides: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
            guide_installed: true,
            steam_login: true,
            releases: Releases::Listed(vec![]),
            pads: vec![Pad { map: "x".into(), ..Pad::default() }],
            ..facts()
        },
        Facts { import_pending: true, shot: Some(false), releases: Releases::Listed(vec![("d.zip".into(), 1 << 20)]), export_zip: Some("save.zip".into()), has_save: true, ..facts() },
        Facts { export_zip: Some("save.zip".into()), frame_gen_status: "-1 x".into(), releases: Releases::Listing, ..base },
        update("checking", None, false),
        update("found", Some("v9"), false),
        update("running", Some("v9"), false),
        update("running", None, false),
        update("ready", Some("v9"), false),
        update("ready", Some("v9"), true),
        update("installing", None, false),
        update("failed", Some("v9"), true),
        update("failed", None, false),
        update("none", None, false),
    ];
    let pages = [
        Page::Main, Page::Graphics, Page::FrameGen, Page::Controls, Page::Touch, Page::Audio, Page::Screen, Page::App, Page::Steam, Page::Debug, Page::Driver, Page::DriverGet,
        Page::Language,
    ];
    let mut missing = std::collections::BTreeSet::new();
    let mut look = |text: &str| {
        // what is the same in every language
        let names = ["Turnip", "T", "A", "B", "d", "TAA", "GSR 2", "FSR 3.1", "CRT", "LCD3x", "MAKO-FG", "LSFG 3.1", "LSFG 4.0", "›", "-", ""];
        let number = text.trim_end_matches(" fps").trim_end_matches(['%', 'p', 'x', ' ']).parse::<f32>().is_ok();
        let language = p3rapp::game::LANGUAGES.iter().any(|l| text == l.label() || text == format!("{} ›", l.label()));
        if !names.contains(&text) && !number && !language && !p3rapp::words::known(text) {
            missing.insert(text.to_string());
        }
    };
    for f in &all {
        for page in pages {
            look(page.title());
            let mut s = fresh();
            for row in rows(page, &s, f) {
                look(&row.label);
                look(&row.value);
                for _ in 0..8 {
                    let fx = change(&row.id, 1, &s, f);
                    s.apply(&fx.writes);
                    fx.note.iter().for_each(|n| look(n));
                    look(&find(rows(page, &s, f), &row.id).value);
                }
                for armed in [false, true] {
                    let fx = activate(&row.id, armed, &s, f);
                    fx.note.iter().chain(&fx.arm).for_each(|t| look(t));
                    if let Some((question, line, yes)) = fx.ask {
                        look(&question);
                        look(&line);
                        activate(yes, false, &s, f).note.iter().for_each(|n| look(n));
                    }
                }
            }
            status(&s, f).iter().for_each(|l| look(l));
        }
        check_note(f).iter().for_each(|(n, _)| look(n));
    }
    assert!(missing.is_empty(), "{missing:#?}");
}
