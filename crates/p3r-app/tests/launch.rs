//! Start options, against what the installed app gave the game.

use p3rapp::facts::{Driver, Facts};
use p3rapp::launch::{Plan, plan};
use p3rapp::settings::store::{Change, LAUNCHER, PANEL, Stored, Value};

const ID: &str = "040091C0232EE000";
const APP: &str = "/data/user/0/com.cid.p3r";
const EXT: &str = "/storage/emulated/0/Android/data/com.cid.p3r/files";

fn key(name: &str) -> String {
    format!("{name}@{ID}")
}

fn facts() -> Facts {
    let files = format!("{APP}/files");
    let profile = format!("{files}/peanuts/profiles/{ID}");
    Facts {
        build_tag: "peanuts-native-1.1.5-dev · signer 4fdf7ef060731a03".into(),
        build_commit: "ed49ae50b1c9".into(),
        romfs: "fd:120/Persona 3 Reload.nup:update/262144/romfs".into(),
        save_dir: format!("{EXT}/saves/{ID}"),
        temp_dir: format!("{EXT}/temp/{ID}"),
        aoc_dir: format!("{files}/aoc/{ID}"),
        home: EXT.into(),
        cache_dir: format!("{APP}/cache"),
        files_dir: files.clone(),
        ctl_file: format!("{EXT}/ctl.txt"),
        exit_record: format!("{files}/last-exit.txt"),
        shdump_dir: format!("{EXT}/shdump"),
        enemies_file: format!("{EXT}/packs/{ID}/enemies.tsv"),
        profile_pairs: format!("{profile}.pairs"),
        font_dir: Some(format!("{files}/fonts")),
        lsfg_dll: Some(format!("{files}/lsfg/Lossless.dll")),
        bf_model: Some(format!("{files}/bloodframe/mako-fg/model")),
        env_game_txt: "DM_NVN_SHDUMP=/sdcard/Android/data/com.cid.p3r/files/shdump\n# a comment\n\nDM_VK_B2T_SNAP=122\n".into(),
        drivers: vec![Driver {
            dir: "Turnip_v27.0.0-R4".into(),
            name: "Turnip".into(),
            version: "27".into(),
            path: format!("{files}/gpu_drivers/Turnip_v27.0.0-R4"),
        }],
        phone_language: "en-US".into(),
        guide_installed: true,
        lsfg_build: true,
        ..Facts::default()
    }
}

fn put(s: &mut Stored, name: &str, v: Value) {
    s.put(LAUNCHER, name, v);
}

fn text(v: &str) -> Value {
    Value::Str(v.into())
}

/// The owner's saved values.
fn owner() -> Stored {
    let mut s = Stored::default();
    put(&mut s, "option_reset_epoch", Value::Int(2));
    put(&mut s, &key("fps_cap"), Value::Int(40));
    put(&mut s, &key("host_rates"), Value::Int(63));
    put(&mut s, "fg_engine", text("lsfg4"));
    put(&mut s, "bf_fp16", Value::Bool(false));
    put(&mut s, "ndsr_choice2", Value::Int(0));
    put(&mut s, &key("pad_map"), text(""));
    put(&mut s, &key("gpu_driver"), text("Turnip_v27.0.0-R4"));
    put(&mut s, &key("env"), text("PN_BUILD_ID=D6C415C3D1FF71490B10784F46EC5C2A00000000000000000000000000000000"));
    s.put(PANEL, &format!("learn_{ID}"), Value::Bool(true));
    s
}

fn lines(p: &Plan) -> Vec<String> {
    p.env.iter().map(|(k, v)| format!("{k}={v}")).collect()
}

#[test]
fn the_owners_start_is_the_one_on_the_phone() {
    let expected = "NX_BUILD_TAG=peanuts-native-1.1.5-dev · signer 4fdf7ef060731a03
DM_ROMFS=fd:120/Persona 3 Reload.nup:update/262144/romfs
DM_SAVE=<ext>/saves/040091C0232EE000
DM_TEMP=<ext>/temp/040091C0232EE000
DM_AOC_DIR=<app>/files/aoc/040091C0232EE000
HOME=<ext>
TMPDIR=<app>/cache
DM_BUILD_COMMIT=ed49ae50b1c9
DM_CTL=<ext>/ctl.txt
NX_EXIT_RECORD=<app>/files/last-exit.txt
DM_PROFILE_PAIRS=<app>/files/peanuts/profiles/040091C0232EE000.pairs
DM_PROFILE_PROGRAMS=
DM_PROFILE_MANIFEST=
DM_FONT_DIR=<app>/files/fonts
DM_OPMODE=0
PN_SHADERWATCH=1
DM_VK_CS_WAIT=1
DM_VK_TBUF_SWEEP=1
DM_UE_SHADOW_LOW=1
DM_UE_TEX_LOWEST=1
DM_UE_TEX_BUDGET=1
DM_UE_FX_REDUCED=1
DM_UE_DIST_SHORTEST=1
DM_UE_RES_LOW=1
DM_UE_TAA_UP=1
DM_LSFG_DLL=<app>/files/lsfg/Lossless.dll
DM_LSFG=0
DM_LSFG_MULT=2
DM_LSFG_TARGET=0
DM_LSFG_FLOW=50
DM_FG_ENGINE=lsfg4
DM_BF_FP16=0
DM_BF_MODEL=<app>/files/bloodframe/mako-fg/model
DM_VK_NDSR=3
DM_VK_NDSR_SHARP=0.25
DM_VK_FSR=0
DM_VK_FSR_SHARP=0.25
DM_VK_PRESENT_NEAREST=1
DM_VK_PRESENT_SGSR=0
DM_PN_GUIDE=1
DM_PN_ENEMIES=<ext>/packs/040091C0232EE000/enemies.tsv
DM_VK_CRT=0
DM_FPS_TARGET=40
DM_VK_DRIVER=<app>/files/gpu_drivers/Turnip_v27.0.0-R4
DM_VK_PSO_ASYNC=2
DM_NVN_SHDUMP=<ext>/shdump
DM_MOTION_SENS=0.5
DM_LANG=en-US
DM_UE_SKIP_WARNINGS=1
PN_BUILD_ID=D6C415C3D1FF71490B10784F46EC5C2A00000000000000000000000000000000
DM_NVN_SHDUMP=/sdcard/Android/data/com.cid.p3r/files/shdump
DM_VK_B2T_SNAP=122"
        .replace("<ext>", EXT)
        .replace("<app>", APP);
    let p = plan(&owner(), &facts());
    assert_eq!(lines(&p), expected.lines().collect::<Vec<_>>());
    assert!(p.writes.is_empty() && p.refused.is_empty() && p.save_override.is_none());
    assert!(p.rumble && !p.pin_threads);
}

#[test]
fn a_new_player_gets_the_recommended_settings() {
    let f = Facts {
        env_game_txt: String::new(),
        lsfg_dll: None,
        bf_model: None,
        guide_installed: false,
        ..facts()
    };
    let p = plan(&Stored::default(), &f);
    for (k, v) in [
        ("DM_OPMODE", "0"),
        ("DM_FG_ENGINE", "mako"),
        ("DM_LSFG", "0"),
        ("DM_VK_NDSR", "4"),
        ("DM_VK_PRESENT_SGSR", "1"),
        ("DM_PAD_MAP", "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y"),
    ] {
        assert_eq!(p.value(k), Some(v), "{k}");
    }
    for on in [
        "DM_VK_CS_WAIT",
        "DM_VK_TBUF_SWEEP",
        "DM_UE_SHADOW_LOW",
        "DM_UE_TEX_LOWEST",
        "DM_UE_TEX_BUDGET",
        "DM_UE_FX_REDUCED",
        "DM_UE_DIST_SHORTEST",
        "DM_UE_RES_LOW",
        "DM_UE_TAA_UP",
        "DM_UE_SKIP_WARNINGS",
    ] {
        assert_eq!(p.value(on), Some("1"), "{on}");
    }
    for unset in [
        "PN_SHADERWATCH",
        "DM_BF_FP16",
        "DM_BF_PERF",
        "DM_PN_GUIDE",
        "DM_LSFG_DLL",
        "DM_VK_DRIVER",
        "DM_USERS",
        "DM_TIME",
        "DM_VK_STRETCH",
        "DM_UE_SKIP_MOVIE",
    ] {
        assert_eq!(p.value(unset), None, "{unset}");
    }
    // no rates known yet: the recommended cap as it is
    assert_eq!(p.value("DM_FPS_TARGET"), Some("60"));
    assert_eq!(p.writes, [Change::put(LAUNCHER, "option_reset_epoch", Value::Int(2))]);
}

#[test]
fn a_phone_with_turnip_facts_gets_the_recommended_driver_and_cap() {
    let turnip = "gpu.vendor=1\ndriver.id=18\n";
    let mut s = Stored::default();
    put(&mut s, "vk_facts@Turnip_v27.0.0-R4", text(turnip));
    let f = Facts {
        fixups: Some("# BUILD_ID abc\n# UE_CVAR:t.MaxFPS x\n".into()),
        ..facts()
    };
    let p = plan(&s, &f);
    assert_eq!(p.value("DM_VK_DRIVER"), Some(f.drivers[0].path.as_str()));
    // the vsync rates hold 15, 20, 30 and 60
    assert_eq!(p.value("DM_FPS_TARGET"), Some("60"));
    // the system's own driver is Turnip: nothing is loaded
    put(&mut s, "vk_facts@:system", text(turnip));
    assert_eq!(plan(&s, &f).value("DM_VK_DRIVER"), None);
}

#[test]
fn the_driver_choice_and_the_old_global_one() {
    let path = facts().drivers[0].path.clone();
    let mut s = Stored::default();
    put(&mut s, "gpu_driver", text("Turnip_v27.0.0-R4"));
    assert_eq!(plan(&s, &facts()).value("DM_VK_DRIVER"), Some(path.as_str()));
    for gone_or_system in [":system", "removed"] {
        put(&mut s, &key("gpu_driver"), text(gone_or_system));
        assert_eq!(plan(&s, &facts()).value("DM_VK_DRIVER"), None, "{gone_or_system}");
    }
}

#[test]
fn a_releases_reset_drops_saved_options_once() {
    let mut s = owner();
    put(&mut s, &key("opt_DM_UE_TAA_UP"), Value::Bool(false));
    put(&mut s, "option_reset_epoch", Value::Int(1));
    let p = plan(&s, &facts());
    assert_eq!(p.value("DM_UE_TAA_UP"), Some("1"));
    assert_eq!(
        p.writes,
        [
            Change::remove(LAUNCHER, key("opt_DM_UE_TAA_UP")),
            Change::put(LAUNCHER, "option_reset_epoch", Value::Int(2))
        ]
    );
    put(&mut s, "option_reset_epoch", Value::Int(2));
    assert_eq!(plan(&s, &facts()).value("DM_UE_TAA_UP"), None);
}

#[test]
fn saved_options_pick_one_member_of_each_group() {
    let mut s = owner();
    let groups = [
        ["DM_UE_SHADOW_MED", "DM_UE_SHADOW_LOW"],
        ["DM_UE_TEX_LOW", "DM_UE_TEX_LOWEST"],
        ["DM_UE_FX_REDUCED", "DM_UE_FX_MINIMAL"],
        ["DM_UE_DIST_SHORT", "DM_UE_DIST_SHORTEST"],
    ];
    let res = ["DM_UE_RES_HIGH", "DM_UE_RES_MED", "DM_UE_RES_LOW", "DM_UE_RES_LOWEST"];
    let up = ["DM_UE_TAA_UP", "DM_UE_GSR2", "DM_UE_FSR3"];
    for group in groups.iter().map(|g| g.to_vec()).chain([res.to_vec(), up.to_vec()]) {
        for pick in 0..=group.len() {
            for (i, m) in group.iter().enumerate() {
                put(&mut s, &key(&format!("opt_{m}")), Value::Bool(i + 1 == pick));
            }
            let p = plan(&s, &facts());
            for (i, m) in group.iter().enumerate() {
                assert_eq!(p.value(m), (i + 1 == pick).then_some("1"), "{m} at {pick}");
            }
        }
    }
}

#[test]
fn old_stored_values_are_honoured_and_nonsense_is_not() {
    let mut s = owner();
    put(&mut s, &key("console_mode"), Value::Int(0));
    put(&mut s, "time_override", text("2030-01-02T03:04"));
    put(&mut s, &key("ndsr_choice2"), Value::Int(2));
    put(&mut s, &key("ndsr_sharp"), Value::Float(1.0));
    put(&mut s, &key("crt_mode"), Value::Int(99));
    put(&mut s, &key("stretch"), Value::Bool(true));
    put(&mut s, &key("picture_size"), Value::Int(10));
    put(&mut s, &key("motion_pct"), Value::Int(1000));
    put(&mut s, &key("vk_pso_async"), Value::Bool(false));
    put(&mut s, &key("gpu_ts"), text("1"));
    put(&mut s, "lsfg_flow", Value::Int(0));
    put(&mut s, "rumble", Value::Bool(false));
    put(&mut s, &key("pin_threads"), Value::Bool(true));
    let p = plan(&s, &facts());
    let want = [
        ("DM_TIME", "2030-01-02T03:04"),
        ("DM_VK_NDSR", "2"),
        ("DM_VK_FSR", "1"),
        ("DM_VK_NDSR_SHARP", "1.0"),
        ("DM_VK_CRT", "0"),
        ("DM_VK_STRETCH", "1"),
        ("DM_VK_PICTURE_SIZE", "50"),
        ("DM_MOTION_SENS", "1.5"),
        ("DM_VK_PSO_ASYNC", "0"),
        ("DM_NVN_GPU_TS", "1"),
        ("DM_LSFG_FLOW", "100"),
    ];
    for (k, v) in want {
        assert_eq!(p.value(k), Some(v), "{k}");
    }
    assert_eq!(p.value("DM_OPMODE"), None);
    assert!(!p.rumble && p.pin_threads);
    put(&mut s, &key("picture_size"), Value::Int(0));
    put(&mut s, &key("ndsr_choice2"), Value::Int(-7));
    put(&mut s, &key("motion_pct"), text("fast"));
    let p = plan(&s, &facts());
    assert_eq!(p.value("DM_VK_PICTURE_SIZE"), None);
    assert_eq!(p.value("DM_VK_NDSR"), Some("3"));
    assert_eq!(p.value("DM_MOTION_SENS"), Some("0.5"));
}

#[test]
fn a_stored_cap_that_is_not_offered_reads_as_the_next_one_below() {
    let mut s = owner();
    for (rates, stored, want) in [(63, 120, "60"), (63, 50, "45"), (63, 10, "15"), (63, 0, "0"), (39, 45, "30"), (-1, 40, "40")] {
        put(&mut s, &key("host_rates"), Value::Int(rates));
        put(&mut s, &key("fps_cap"), Value::Int(stored));
        assert_eq!(plan(&s, &facts()).value("DM_FPS_TARGET"), Some(want), "{rates} {stored}");
    }
    put(&mut s, &key("fps_cap"), Value::Int(-1));
    assert_eq!(plan(&s, &facts()).value("DM_FPS_TARGET"), None);
}

#[test]
fn the_players_lines_win_in_the_apps_order() {
    let mut s = owner();
    put(&mut s, "adv:DM_X", text("all"));
    put(&mut s, &key("adv:DM_X"), text("own"));
    put(&mut s, "adv:DM_Y", text("adv"));
    put(&mut s, "adv:HOME", text("/x"));
    put(&mut s, "adv:DM_Z@0100000000000000", text("other"));
    put(
        &mut s,
        &key("env"),
        text(&format!("DM_Y=game\nDM_MII_DB={APP}/files/mii/database.bin\nDM_SAVE=/x\nPN_ONLINE_URL=u\n")),
    );
    let f = Facts {
        env_txt: " DM_Y=file \nDM_VK_CRT=4\n=no\nnoequals\nPN_NEXTENDO_A=1\nDM_ROMFS=/r".into(),
        env_game_txt: "DM_SAVE= /copy \nDM_LSFG=1".into(),
        ..facts()
    };
    let p = plan(&s, &f);
    assert_eq!(p.value("DM_X"), Some("own"));
    assert_eq!(p.value("DM_Y"), Some("game"));
    assert_eq!(p.value("DM_VK_CRT"), Some("4"));
    assert_eq!(p.value("DM_LSFG"), Some("1"));
    assert_eq!(p.value("DM_SAVE"), Some("/copy"));
    assert_eq!(p.save_override.as_deref(), Some("/copy"));
    assert_eq!(p.value("HOME"), Some(EXT));
    assert_eq!(p.value("DM_Z"), None);
    assert_eq!(p.value("DM_MII_DB"), None);
    assert_eq!(
        p.refused,
        [
            "PN_NEXTENDO_A (env.txt)",
            "DM_ROMFS (env.txt)",
            "DM_SAVE (the game's settings)",
            "PN_ONLINE_URL (the game's settings)"
        ]
    );
    assert!(p.notes.iter().any(|n| n.starts_with("[RED] env: not taken: PN_NEXTENDO_A")));
}

#[test]
fn the_old_xbox_swap_becomes_a_button_mapping() {
    let mut s = owner();
    put(&mut s, &key("xbox_buttons"), Value::Int(2));
    let p = plan(&s, &facts());
    assert_eq!(p.value("DM_PAD_MAP"), Some("BUTTON_A=A,BUTTON_B=B"));
    assert_eq!(
        p.writes,
        [
            Change::put(LAUNCHER, key("pad_map"), text("BUTTON_A=A,BUTTON_B=B")),
            Change::remove(LAUNCHER, key("xbox_buttons"))
        ]
    );
}

#[test]
fn a_plan_encodes_one_record_a_line() {
    let out = String::from_utf8(plan(&owner(), &facts()).encode()).unwrap();
    assert!(out.starts_with("E\tNX_BUILD_TAG\t"));
    assert!(out.ends_with("U\t1\nT\t0"));
    assert!(out.lines().any(|l| l == "E\tDM_PROFILE_PROGRAMS\t"));
}

#[test]
fn the_output_resolution() {
    use p3rapp::settings::table::output_size;
    // native fills the screen, whichever way it is reported, with at most 1080 lines
    for (screen, size) in [
        ((1240, 1080), Some((1240, 1080))),
        ((1080, 1240), Some((1240, 1080))),
        ((1920, 1080), None),
        ((3840, 2160), None),
        ((2400, 1080), Some((2400, 1080))),
        ((3200, 1440), Some((2400, 1080))),
        ((2560, 1600), Some((1728, 1080))),
        ((1280, 960), Some((1280, 960))),
        ((0, 0), None),
    ] {
        assert_eq!(output_size(screen, 0), size, "{screen:?}");
    }
    assert_eq!([1080, 720, 480].map(|l| output_size((1240, 1080), l)), [None, Some((1280, 720)), Some((854, 480))]);
    let mut f = facts();
    let mut s = owner();
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT"), None);
    f.screen = (1240, 1080);
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT"), Some("1240x1080"));
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT_CUTOUT"), None);
    // a phone held upright, with a camera at its top
    (f.screen, f.cutout) = ((1440, 3200), 120);
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT"), Some("2400x1080"));
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT_CUTOUT"), Some("90"));
    put(&mut s, &key("output_lines"), Value::Int(720));
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT"), Some("1280x720"));
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT_CUTOUT"), None);
    f.screen = (1240, 1080);
    put(&mut s, &key("output_lines"), Value::Int(5));
    assert_eq!(plan(&s, &f).value("DM_UE_OUTPUT"), Some("1240x1080"));
}

/// The battle page needs the date finder, guide or not.
#[test]
fn the_date_is_looked_for_when_a_guide_screen_is_on() {
    let f = Facts { guide_installed: false, ..facts() };
    let with = |name: &str, v: Value| {
        let mut s = Stored::default();
        s.put(PANEL, &format!("{name}_{ID}"), v);
        plan(&s, &f).value("DM_PN_GUIDE").map(str::to_string)
    };
    assert_eq!(with("page", text("guide")).as_deref(), Some("1"));
    assert_eq!(with("guide_float", Value::Bool(true)).as_deref(), Some("1"));
    assert_eq!(with("page", text("off")), None);
}
