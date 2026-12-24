//! PC saves: made-up ones here; the owner's own, when their folders are named, against the converter that was used by hand.

use super::super::location::Places;
use super::super::{archive, pc, start};
use super::{Temp, put};
use crate::game;
use std::path::Path;

const KEY: &[u8] = b"thirty-one bytes, not the key!!";
const AREA: usize = 917_888 / 4;

fn text(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32 + 1).to_le_bytes());
    out.extend(s.as_bytes());
    out.push(0);
}

fn tag(out: &mut Vec<u8>, name: &str, kind: &str, index: u32, value: &[u8]) {
    text(out, name);
    text(out, kind);
    out.extend((value.len() as u32).to_le_bytes());
    out.extend(index.to_le_bytes());
    if kind == "StructProperty" {
        text(out, "SaveDataHeadder");
        out.extend([0; 16]);
    }
    out.push(0);
    out.extend(value);
}

fn head(slot: &str, day: u8) -> Vec<u8> {
    let mut name = Vec::new();
    text(&mut name, slot);
    let mut inner = Vec::new();
    tag(&mut inner, "SaveSlotName", "StrProperty", 0, &name);
    tag(&mut inner, "Month", "UInt8Property", 0, &[6]);
    tag(&mut inner, "Day", "UInt8Property", 0, &[day]);
    tag(&mut inner, "PlayerLevel", "UInt32Property", 0, &32u32.to_le_bytes());
    text(&mut inner, "None");
    inner
}

/// The bytes before the properties.
fn start_of_file(class: &str) -> Vec<u8> {
    let mut out = game::PC_SAVE_START[..22].to_vec();
    out.extend(0x13u32.to_le_bytes());
    out.extend(b"++UE4+Release-4.27\0");
    out.extend(3u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend([7; 20]);
    text(&mut out, class);
    out
}

/// Block `k` (from 1): a record at word 100 k, two words of content and the marker.
fn words() -> Vec<(u32, u32)> {
    let mut out = vec![(3, 0xABCD)];
    for k in 1..=7u32 {
        let r = 4000 * k;
        out.extend([
            (r, 1),
            (r + 1, k << 16 | 0x200),
            (r + 2, 1),
            (r + 3, 0x810),
            (r + 9, 77),
            (r + 520, 10 + k),
            (r + 522, 20 + k),
            (r + 523, 0xF0F0_F0F0),
        ]);
    }
    out
}

fn pc_save(slot: &str, day: u8, words: &[(u32, u32)]) -> Vec<u8> {
    let mut out = start_of_file(game::SAVE_CLASS);
    tag(&mut out, "SaveDataHeadder", "StructProperty", 0, &head(slot, day));
    for (i, w) in words {
        tag(&mut out, "SaveDataArea", "UInt32Property", *i, &w.to_le_bytes());
    }
    text(&mut out, "None");
    out.extend([0; 4]);
    pc::scramble(&out, KEY)
}

fn area(save: &[u8]) -> Vec<u32> {
    let end = save.len() - 13;
    save[end - AREA * 4..end]
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn a_pc_save_becomes_one_of_this_version() {
    let save = pc_save("SaveData004", 9, &words());
    assert_eq!(
        pc::info(&save).unwrap(),
        pc::Info {
            slot: Some(4),
            month: 6,
            day: 9,
            level: 32
        }
    );
    let out = pc::convert(&save, 12, 1234).unwrap();
    assert!(out.starts_with(&start_of_file(game::SAVE_CLASS)));
    assert_eq!(
        pc::info(&out).unwrap(),
        pc::Info {
            slot: Some(12),
            month: 6,
            day: 9,
            level: 32
        }
    );
    let w = area(&out);
    assert_eq!(w[3], 0xABCD);
    for k in 1..=7usize {
        let r = 4000 * k;
        assert_eq!(
            w[r..r + 12],
            [
                1,
                (k as u32) << 16 | 0x201,
                1,
                0x10,
                0,
                1234,
                0,
                0,
                10 + k as u32,
                0,
                20 + k as u32,
                0xF0F0_F0F0
            ]
        );
        assert!(w[r + 12..r + 4000].iter().all(|x| *x == 0));
    }
    assert_eq!(
        pc::convert(&out, 1, 0).unwrap_err(),
        "it is a save of this version already, not one of the PC's"
    );
}

#[test]
fn a_slot_name_of_another_length_keeps_the_sizes_right() {
    let out = pc::convert(&pc_save("Slot", 1, &words()), 3, 0).unwrap();
    assert_eq!(pc::info(&out).unwrap().slot, Some(3));
    assert_eq!(area(&out)[3], 0xABCD);
}

#[test]
fn what_is_no_pc_save_is_refused() {
    let good = pc_save("SaveData001", 1, &words());
    let mut other = start_of_file("/Script/Other.Save");
    text(&mut other, "None");
    for bad in [
        &b""[..],
        b"GVAS",
        &[0; 5000],
        &good[..good.len() / 2],
        &other,
        b"<!DOCTYPE html><html><head><title>Sign In</title>",
    ] {
        assert!(pc::convert(bad, 1, 0).is_err(), "{} bytes", bad.len());
    }
    let mut six = words();
    six.retain(|(i, _)| *i < 28000);
    assert!(pc::convert(&pc_save("SaveData001", 1, &six), 1, 0).unwrap_err().contains("6 blocks"));
    let mut full = words();
    full.push((4000 + 600, 5));
    assert!(
        pc::convert(&pc_save("SaveData001", 1, &full), 1, 0)
            .unwrap_err()
            .contains("not where it should be")
    );
    let mut far = words();
    far.push((u32::MAX, 5));
    assert!(pc::convert(&pc_save("SaveData001", 1, &far), 1, 0).is_err());
}

fn places(t: &Temp) -> Places {
    Places {
        app_root: t.join("app"),
        game: t.join("game/p3r.nup"),
        id: game::TITLE_ID.into(),
        chosen: None,
        saves_root: None,
        migrated_from: Some("x".into()),
        all_files: false,
    }
}

fn started(p: &Places, stamp: &str) -> (std::path::PathBuf, Vec<String>) {
    let mut held = None;
    let s = start::start(p, &mut held, None, "Persona 3 Reload", stamp).unwrap();
    (s.save, s.tell)
}

#[test]
fn a_start_puts_the_waiting_slots_in_and_keeps_the_rest() {
    let t = Temp::new();
    let p = places(&t);
    let (save, _) = started(&p, "20260101-000000");
    put(&save, "SaveData001", "one");
    put(&save, "SaveData004", "old four");
    let file = t.join("SaveData009.sav");
    std::fs::write(&file, pc_save("SaveData009", 9, &words())).unwrap();
    assert!(pc::stage(&p.app_root, &file, 0, 5).is_err() && pc::stage(&p.app_root, &file, 16, 5).is_err());
    for slot in [4, 7] {
        pc::stage(&p.app_root, &file, slot, 5).unwrap();
    }
    assert_eq!(pc::waiting(&p.app_root), [4, 7]);
    // the running game goes on saving until the restart
    put(&save, "SaveData002", "played on");
    let (save, tell) = started(&p, "20260101-000001");
    assert_eq!(tell, ["Your PC save is in slot 4, 7. If the graphics are glitched after loading it, go to another area once."]);
    assert_eq!(std::fs::read(save.join("SaveData001")).unwrap(), b"one");
    assert_eq!(std::fs::read(save.join("SaveData002")).unwrap(), b"played on");
    let slots: Vec<_> = pc::list(&save).into_iter().map(|(n, i)| (n, i.ok().and_then(|i| i.slot))).collect();
    let want = [
        ("SaveData001", None),
        ("SaveData002", None),
        ("SaveData004", Some(4)),
        ("SaveData007", Some(7)),
    ];
    assert_eq!(slots, want.map(|(n, s)| (n.to_string(), s)));
    let backup = p.backups().join("20260101-000001-before-restore/main/SaveData004");
    assert_eq!(std::fs::read(backup).unwrap(), b"old four");
    assert!(pc::waiting(&p.app_root).is_empty() && !p.app_root.join("save-import-pc-work").exists());
    // once only
    put(&save, "SaveData004", "played");
    let (save, tell) = started(&p, "20260101-000002");
    assert!(tell.is_empty());
    assert_eq!(std::fs::read(save.join("SaveData004")).unwrap(), b"played");
}

#[test]
fn a_first_start_can_take_a_pc_save() {
    let t = Temp::new();
    let p = places(&t);
    let file = t.join("a.sav");
    std::fs::write(&file, pc_save("SaveData001", 2, &words())).unwrap();
    pc::stage(&p.app_root, &file, 1, 5).unwrap();
    let (save, tell) = started(&p, "20260101-000000");
    assert_eq!((pc::list(&save).len(), tell.len()), (1, 1));
}

#[test]
fn a_cancelled_or_refused_save_leaves_nothing() {
    let t = Temp::new();
    let p = places(&t);
    let file = t.join("a.sav");
    std::fs::write(&file, b"<html>").unwrap();
    assert!(pc::stage(&p.app_root, &file, 1, 5).is_err());
    assert!(pc::waiting(&p.app_root).is_empty());
    std::fs::write(&file, pc_save("SaveData001", 2, &words())).unwrap();
    pc::stage(&p.app_root, &file, 1, 5).unwrap();
    pc::cancel(&p.app_root);
    assert!(pc::waiting(&p.app_root).is_empty() && archive::take_import_failed(&p.app_root).is_none());
}

/// P3R_PC_SAVES: a folder of `SaveData*.sav`; P3R_PC_WANT: the same ones converted by hand at Unix time 1700000000 into slot 3.
#[test]
fn real_saves_equal_the_reference() {
    let (Ok(from), Ok(want)) = (std::env::var("P3R_PC_SAVES"), std::env::var("P3R_PC_WANT")) else {
        return;
    };
    let mut n = 0;
    for e in std::fs::read_dir(want).unwrap().flatten() {
        let data = std::fs::read(Path::new(&from).join(e.file_name())).unwrap();
        assert!(
            pc::convert(&data, 3, 1_700_000_000).unwrap() == std::fs::read(e.path()).unwrap(),
            "{:?}",
            e.file_name()
        );
        n += 1;
    }
    println!("{n} real saves equal");
    assert!(n > 0);
}
