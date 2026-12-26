use super::super::location::{Places, Problem, holds};
use super::super::start::start;
use super::super::{archive, backup, fsx, guard, journal, lock, manifest, migrate, restore, users, zip};
use super::{ID, Temp, put, tree};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const OTHER: &str = "000000000000000000000000000000aa";

fn places(t: &Temp) -> Places {
    Places {
        app_root: t.join("app"),
        game: t.join("sd/games/p3r.nup"),
        id: ID.into(),
        chosen: None,
        saves_root: None,
        migrated_from: None,
        all_files: true,
    }
}

fn save_in(t: &Temp) -> PathBuf {
    t.join("app/saves").join(ID)
}

fn a_save(t: &Temp) -> PathBuf {
    let save = save_in(t);
    put(&save, "slot0.sav", "zero");
    put(&save, "sub/slot1.sav", "one");
    std::fs::create_dir_all(save.join("empty")).unwrap();
    put(&super::super::device(&save), "system.sav", "dev");
    save
}

#[test]
fn the_save_folder_in_order() {
    let t = Temp::new();
    let mut p = places(&t);
    assert_eq!(p.current(), save_in(&t));
    // 0.1.0's folder beside the game, until it is copied
    put(&p.old_default(), "a", "old");
    assert_eq!(p.old_default(), t.join("sd/games/saves-test").join(ID));
    assert_eq!(p.current(), p.old_default());
    p.migrated_from = Some("x".into());
    assert_eq!(p.current(), save_in(&t));
    // the saves folder: the app's save is not hidden by an empty one
    std::fs::create_dir_all(t.join("all")).unwrap();
    p.saves_root = Some(t.join("all").display().to_string());
    assert_eq!(p.default_save(), t.join("all").join(ID));
    put(&save_in(&t), "a", "x");
    assert_eq!(p.default_save(), save_in(&t));
    put(&t.join("all").join(format!("{ID}_user_{OTHER}")), "a", "x");
    assert_eq!(p.default_save(), t.join("all").join(ID));
    // a picked folder wins over everything
    p.chosen = Some(t.join("picked"));
    assert_eq!(p.current(), t.join("picked"));
}

#[test]
fn reasons_the_folder_is_out_of_reach() {
    let t = Temp::new();
    let mut p = places(&t);
    p.chosen = Some(t.join("picked"));
    assert_eq!(p.problem("P3R"), Some(Problem::ChosenGone(t.join("picked").display().to_string())));
    p.all_files = false;
    assert!(matches!(p.problem("P3R"), Some(Problem::FolderUnreachable(w)) if w.contains("All files access")));
    p.chosen = None;
    p.saves_root = Some(t.join("all").display().to_string());
    assert!(matches!(p.problem("P3R"), Some(Problem::FolderUnreachable(w)) if w.contains("All files access")));
    p.all_files = true;
    assert!(matches!(p.problem("P3R"), Some(Problem::FolderUnreachable(w)) if w.contains("cannot be reached")));
    assert_eq!(p.default_save(), t.join("all").join(ID), "never the app's older copy");
    std::fs::create_dir_all(t.join("all")).unwrap();
    assert_eq!(p.problem("P3R"), None);
    p.note_played(&t.join("all").join(ID));
    assert_eq!(std::fs::read_to_string(p.record()).unwrap(), t.join("all").display().to_string());
    assert!(matches!(p.problem("P3R"), Some(Problem::GameGone(w)) if w.contains("P3R")));
    assert!(start(&p, &mut None, None, "P3R", "s").is_err_and(|e| e.contains("not started")));
    assert!(!t.join("all").join(ID).exists());
}

#[test]
fn backups_go_beside_the_game_or_into_the_app() {
    let t = Temp::new();
    let mut p = places(&t);
    assert_eq!(p.backups(), t.join("sd/games/save-backups").join(ID));
    p.all_files = false;
    assert_eq!(p.backups(), t.join("app/save-backups").join(ID));
    p.all_files = true;
    p.game = t.join("app/games/p3r.nup");
    assert_eq!(p.backups(), t.join("app/save-backups").join(ID));
}

#[test]
fn a_start_takes_the_lock_and_fills_an_empty_folder() {
    let t = Temp::new();
    let p = places(&t);
    put(&p.seed(), "seed.sav", "s");
    let mut held = None;
    let s = start(&p, &mut held, None, "P3R", "s").unwrap();
    assert_eq!((s.how, s.save.clone()), ("seeded", save_in(&t)));
    assert!(lock::in_use(&s.save));
    let again = start(&p, &mut held, None, "P3R", "s").unwrap();
    assert_eq!(again.how, "existing");
    assert!(lock::in_use(&again.save));
    // a start that fails keeps the lock it had
    let mut other = places(&t);
    other.chosen = Some(t.join("gone"));
    assert!(start(&other, &mut held, None, "P3R", "s").is_err());
    assert!(lock::in_use(&save_in(&t)));
    drop(held);
    assert!(!lock::in_use(&save_in(&t)));
    // the first versions' private save comes before the seed
    let t = Temp::new();
    let p = places(&t);
    put(&p.private_save(), "priv.sav", "p");
    put(&p.seed(), "seed.sav", "s");
    assert_eq!(start(&p, &mut None, None, "P3R", "s").unwrap().how, "migrated");
    assert_eq!(std::fs::read(save_in(&t).join("priv.sav")).unwrap(), b"p");
}

#[test]
fn a_start_copies_the_old_default_once() {
    let t = Temp::new();
    let mut p = places(&t);
    put(&p.old_default(), "a", "old");
    put(&super::super::device(&p.old_default()), "d", "dev");
    let s = start(&p, &mut None, None, "P3R", "s").unwrap();
    assert_eq!(s.save, save_in(&t));
    assert_eq!(s.migrated_from, Some(p.old_default().display().to_string()));
    assert_eq!(tree(&s.save), tree(&p.old_default()));
    assert!(!s.tell.is_empty() && !migrate::staging(&s.save).exists());
    drop(s);
    p.migrated_from = Some("x".into());
    fsx::delete_tree(&save_in(&t));
    assert_eq!(start(&p, &mut None, None, "P3R", "s").unwrap().how, "new", "never copied again");
}

#[test]
fn a_failed_copy_plays_the_old_folder() {
    let t = Temp::new();
    let p = places(&t);
    put(&p.old_default(), "a", "old");
    std::os::unix::fs::symlink("a", p.old_default().join("link")).unwrap();
    let s = start(&p, &mut None, None, "P3R", "s").unwrap();
    assert_eq!(s.save, p.old_default());
    assert_eq!(s.migrated_from, None);
    assert!(!fsx::has_files(&save_in(&t)));
}

#[test]
fn a_test_save_is_taken_as_it_is() {
    let t = Temp::new();
    let p = places(&t);
    let s = start(&p, &mut None, Some(&t.join("test")), "P3R", "s").unwrap();
    assert_eq!(s.save, t.join("test"));
}

#[test]
fn nothing_stands_in_for_a_folder_that_cannot_be_written() {
    let t = Temp::new();
    let mut p = places(&t);
    std::fs::create_dir_all(t.join("picked")).unwrap();
    std::fs::write(t.join("picked.lock"), "").unwrap();
    std::process::Command::new("chmod").args(["555"]).arg(t.join("picked")).status().unwrap();
    p.chosen = Some(t.join("picked"));
    let mut held = None;
    assert!(start(&p, &mut held, None, "P3R", "s").is_err_and(|e| e.contains("not started")));
    assert!(held.is_none() && !p.private_save().exists());
    let root = t.join("all");
    std::fs::create_dir_all(root.join(ID)).unwrap();
    std::fs::write(root.join(format!("{ID}.lock")), "").unwrap();
    std::process::Command::new("chmod").args(["555"]).arg(root.join(ID)).status().unwrap();
    p.chosen = None;
    p.saves_root = Some(root.display().to_string());
    assert!(start(&p, &mut None, None, "P3R", "s").is_err_and(|e| e.contains("not started")));
}

#[test]
fn backups_hold_both_parts_and_names_do_not_collide() {
    let t = Temp::new();
    let save = a_save(&t);
    let l = lock::lock(&save).unwrap();
    let dir = t.join("backups");
    let a = backup::backup(&l, &dir, "20260101-000000").unwrap();
    let b = backup::backup(&l, &dir, "20260101-000000").unwrap();
    assert_eq!((a.name.as_str(), b.name.as_str()), ("20260101-000000", "20260101-000000-2"));
    assert!(a.has_device());
    assert_eq!(tree(&a.dir.join("main")), tree(&save));
    assert_eq!(backup::list(&dir).iter().map(|x| x.name.clone()).collect::<Vec<_>>(), [b.name, a.name]);
    assert!(manifest::read(&manifest::file_of(&a.dir)).unwrap().diff(&manifest::scan(&a.dir).unwrap()).is_none());
    assert!(backup::backup(&l, &save.join("in"), "x").is_err_and(|e| e.contains("overlap")));
}

#[test]
fn a_link_in_a_save_is_never_followed() {
    let t = Temp::new();
    let save = a_save(&t);
    std::os::unix::fs::symlink(t.join("elsewhere"), save.join("l")).unwrap();
    assert!(backup::backup_running(&save, &t.join("backups"), "x").is_err_and(|e| e.contains("link")));
    assert!(backup::list(&t.join("backups")).is_empty());
}

#[test]
fn a_running_game_s_commit_fails_the_copy() {
    let t = Temp::new();
    let save = a_save(&t);
    put(&save.parent().unwrap().to_path_buf(), &format!("{ID}.pend1"), "x");
    assert!(backup::backup_running(&save, &t.join("b"), "x").is_err_and(|e| e.contains("changed while")));
}

#[test]
fn stale_leftovers_go_and_finished_backups_stay() {
    let t = Temp::new();
    let save = a_save(&t);
    let dir = t.join("backups");
    let kept = backup::backup_running(&save, &dir, "20260101-000000").unwrap();
    let checked = backup::backup_running(&save, &dir, "20260102-000000").unwrap();
    std::fs::rename(&checked.dir, dir.join(".partial-20260102-000000")).unwrap();
    put(&dir, ".partial-cut/main/a", "half");
    put(&dir, "lone.manifest.tsv", "x");
    backup::clean_stale(&dir, SystemTime::now());
    assert!(dir.join(".partial-cut").exists(), "too young");
    backup::clean_stale(&dir, SystemTime::now() + Duration::from_secs(25 * 3600));
    assert!(!dir.join(".partial-cut").exists() && !dir.join("lone.manifest.tsv").exists());
    assert!(checked.dir.exists() && kept.dir.exists());
}

#[test]
fn restore_backs_up_first_and_swaps_both_parts() {
    let t = Temp::new();
    let save = a_save(&t);
    let dir = t.join("backups");
    let old = backup::backup_running(&save, &dir, "old").unwrap();
    let want = tree(&t.join("app/saves"));
    put(&save, "slot0.sav", "changed");
    put(&save, "extra.sav", "x");
    let r = restore::restore(&old.dir, &save, &dir, "now").unwrap();
    assert_eq!(tree(&t.join("app/saves")), want);
    let before = r.before.unwrap();
    assert_eq!(before.name, "now-before-restore");
    assert_eq!(std::fs::read(before.dir.join("main/extra.sav")).unwrap(), b"x");
}

#[test]
fn restore_refuses_what_could_lose_a_save() {
    let t = Temp::new();
    let save = a_save(&t);
    let dir = t.join("backups");
    let want = tree(&t.join("app"));
    for from in [save.clone(), save.join("sub"), t.join("app/saves"), save.with_file_name(format!("{ID}.restore"))] {
        assert!(restore::restore(&from, &save, &dir, "s").is_err());
    }
    let damaged = backup::backup_running(&save, &dir, "d").unwrap();
    put(&damaged.dir, "main/slot0.sav", "rot");
    assert!(restore::restore(&damaged.dir, &save, &dir, "s").is_err_and(|e| e.contains("damaged")));
    put(&t.join("folder"), "slot0.sav", "new");
    assert!(restore::restore(&t.join("folder"), &save, &dir, "s").is_err_and(|e| e.contains("no device save")));
    let held = lock::lock(&save).unwrap();
    assert!(restore::restore(&t.join("folder"), &save, &dir, "s").is_err_and(|e| e.contains("in use")));
    drop(held);
    assert_eq!(tree(&t.join("app")), want);
}

#[test]
fn another_users_save_has_no_device_save() {
    let t = Temp::new();
    let save = a_save(&t);
    let other = save.with_file_name(format!("{ID}_user_{OTHER}"));
    put(&other, "slot0.sav", "theirs");
    assert_eq!(users::others(&save), [other.clone()]);
    assert_eq!(users::user_of(&other), OTHER);
    // their account save goes into the first user's, which keeps its device save
    restore::restore(&other, &save, &t.join("b"), "s").unwrap();
    assert_eq!(std::fs::read(super::super::device(&save).join("system.sav")).unwrap(), b"dev");
    // and a backup's device save does not go into theirs
    let full = backup::backup_running(&save, &t.join("b"), "full").unwrap();
    restore::restore(&full.dir, &other, &t.join("b"), "s2").unwrap();
    assert!(!super::super::device(&other).exists());
}

#[test]
fn a_stopped_swap_is_finished_and_a_foreign_marker_refused() {
    let t = Temp::new();
    let save = a_save(&t);
    put(&journal::marker(&save, 1).with_file_name(format!("{ID}.restore")), "slot0.sav", "new");
    std::fs::write(journal::marker(&save, 1), save.with_file_name(format!("{ID}.restore")).display().to_string()).unwrap();
    let l = lock::lock(&save).unwrap();
    assert!(journal::recover(&l).unwrap());
    assert_eq!(tree(&save), [("slot0.sav".to_string(), b"new".to_vec())].into());
    put(&t.join("foreign"), "k", "keep");
    std::fs::write(journal::marker(&save, 1), t.join("foreign").display().to_string()).unwrap();
    assert!(journal::recover(&l).is_err());
    assert!(t.join("foreign/k").exists() && journal::marker(&save, 1).exists() && save.join("slot0.sav").exists());
    std::fs::remove_file(journal::marker(&save, 1)).unwrap();
    std::fs::write(journal::set_file(&save), "/a\t/b\n").unwrap();
    assert!(journal::recover(&l).is_err_and(|e| e.contains("not this save's parts")));
}

#[test]
fn guard_keeps_ten_of_its_own() {
    let t = Temp::new();
    let save = a_save(&t);
    let dir = t.join("backups");
    backup::backup_running(&save, &dir, "20260101-000000").unwrap();
    for i in 0..12 {
        guard::run(&save, &dir, &format!("20260102-0000{i:02}")).unwrap();
    }
    let names: Vec<_> = backup::list(&dir).iter().map(|b| b.name.clone()).collect();
    assert_eq!(names.len(), 11);
    assert!(names.contains(&"20260101-000000".to_string()) && !names.contains(&"20260102-000000-guard".to_string()));
    assert!(guard::is_save_change(&save, &format!("{ID}.pend1")) && !guard::is_save_change(&save, "other"));
    assert_eq!((guard::wait_ms(None), guard::wait_ms(Some(1000)), guard::wait_ms(Some(90_000))), (3000, 59_000, 3000));
}

#[test]
fn before_start_backs_up_a_changed_start_once() {
    let t = Temp::new();
    let save = a_save(&t);
    let l = lock::lock(&save).unwrap();
    let (dir, stamp) = (t.join("b"), t.join("save-starts/x.txt"));
    assert_eq!(backup::before_start(&l, &[], &dir, "1", &stamp, "v1").unwrap().len(), 1);
    assert!(backup::before_start(&l, &[], &dir, "2", &stamp, "v1").unwrap().is_empty());
    assert!(backup::before_start(&l, &[], &dir, "3", &stamp, "v2").unwrap().is_empty(), "same as the newest");
    put(&save, "slot0.sav", "changed");
    assert_eq!(backup::before_start(&l, &[], &dir, "4", &stamp, "v3").unwrap()[0].name, "4-before-update");
    assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "v3\n");
}

#[test]
fn users_env() {
    assert!(users::env("", None).is_empty());
    let stored = format!("{OTHER}\tA, b%\u{e9}\n");
    assert_eq!(
        users::env(&stored, Some(OTHER)),
        [
            ("DM_USERS".to_string(), format!("{}:Player,{OTHER}:A%2C b%25%C3%A9", users::FIRST)),
            ("DM_USER".to_string(), OTHER.to_string())
        ]
    );
    assert_eq!(users::env(&stored, Some("gone"))[1].1, users::FIRST);
}

#[test]
fn export_then_import_at_the_next_start() {
    let t = Temp::new();
    let p = places(&t);
    let save = a_save(&t);
    let want = tree(&t.join("app/saves"));
    let out = archive::export(&save, &p.backups(), &t.join("Download"), ID, "20260101-000000").unwrap();
    assert_eq!(out.zip, t.join("Download").join(format!("save-{ID}-20260101-000000.zip")));
    assert_eq!(archive::newest_zip(ID, &[t.join("Download")]), Some(out.zip.clone()));
    put(&save, "slot0.sav", "later");
    archive::stage_import(&p.app_root, std::fs::File::open(&out.zip).unwrap(), Some(&save), "20260102-000000").unwrap();
    assert!(archive::import_waits(&p.app_root));
    assert_eq!(std::fs::read(save.join("slot0.sav")).unwrap(), b"later", "not before the next start");
    let s = start(&p, &mut None, None, "P3R", "20260103-000000").unwrap();
    assert_eq!(tree(&t.join("app/saves")), want);
    assert!(s.note.unwrap().contains("replaced the save"));
    assert!(!archive::import_base(&p.app_root).exists());
}

#[test]
fn a_refused_import_is_told_once_and_changes_nothing() {
    let t = Temp::new();
    let p = places(&t);
    let save = a_save(&t);
    put(&archive::import_base(&p.app_root), "pending", &t.join("elsewhere").display().to_string());
    let s = start(&p, &mut None, None, "P3R", "s").unwrap();
    assert_eq!(s.tell.len(), 1);
    assert_eq!(std::fs::read(save.join("slot0.sav")).unwrap(), b"zero");
    assert!(archive::take_import_failed(&p.app_root).is_some() && archive::take_import_failed(&p.app_root).is_none());
}

#[test]
fn a_zip_of_a_plain_folder_or_a_bare_backup_is_found() {
    for (entries, main) in [
        (vec!["MySave/slot0.sav"], "MySave"),
        (vec!["slot0.sav"], ""),
        (vec!["s/x", "s_device/y"], "s"),
        (vec!["b/main/slot0.sav", "b/device/system.sav"], "b.save"),
    ] {
        let t = Temp::new();
        let z = a_zip(&entries);
        archive::unpack(&z[..], &t.join("stage")).unwrap();
        let root = archive::import_root(&t.join("stage")).unwrap();
        assert_eq!(root, if main.is_empty() { t.join("stage") } else { t.join("stage").join(main) });
    }
}

fn a_zip(names: &[&str]) -> Vec<u8> {
    let mut w = zip::Writer::new(Vec::new());
    for n in names {
        let data = if n.ends_with('/') { "" } else { n };
        w.entry(n, &mut data.as_bytes()).unwrap();
    }
    w.finish().unwrap()
}

#[test]
fn nothing_lands_outside_the_folder() {
    for bad in ["../x", "/x", "a/../../x", "a\\x", "C:x", "a//x", "./x", "a/.."] {
        let t = Temp::new();
        let z = a_zip(&["ok", bad]);
        assert!(archive::unpack(&z[..], &t.join("stage")).is_err(), "{bad}");
        assert!(!t.join("x").exists() && tree(&t.0).keys().all(|k| k.starts_with("stage/")));
    }
    let t = Temp::new();
    assert!(archive::unpack(&a_zip(&["a", "a"])[..], &t.join("s")).is_err_and(|e| e.contains("twice")));
    // a manifest named to point above the folder
    let t = Temp::new();
    archive::unpack(&a_zip(&["...manifest.tsv", "f"])[..], &t.join("s")).unwrap();
    assert_eq!(archive::import_root(&t.join("s")).unwrap(), t.join("s"));
}

#[test]
fn zip_limits() {
    let z = a_zip(&["a", "b", "c"]);
    let t = Temp::new();
    assert!(archive::unpack_within(&z[..], &t.join("1"), 2, 100).is_err_and(|e| e.contains("more than 2 files")));
    assert!(archive::unpack_within(&z[..], &t.join("2"), 3, 2).is_err_and(|e| e.contains("not a save")));
    assert_eq!(archive::unpack_within(&z[..], &t.join("3"), 3, 3).unwrap(), 3);
    assert!(archive::unpack(&a_zip(&[])[..], &t.join("4")).is_err_and(|e| e.contains("empty")));
    assert!(archive::unpack(&z[..], &t.join("3")).is_err_and(|e| e.contains("not empty")));
}

#[test]
fn a_cut_off_or_broken_zip_is_refused() {
    let t = Temp::new();
    let z = a_zip(&["d/", "d/file one", "two"]);
    for n in 0..z.len() {
        let stage = t.join(&format!("cut{n}"));
        assert!(archive::unpack(&z[..n], &stage).is_err(), "cut at {n} of {}", z.len());
    }
    assert!(archive::unpack(&b"not a zip at all"[..], &t.join("text")).is_err());
    // one byte changed: an error, or the same files (a time, a version), or another name; never other data
    let data: Vec<Vec<u8>> = vec![b"d/file one".to_vec(), b"two".to_vec()];
    for n in 0..z.len() {
        let mut bad = z.clone();
        bad[n] ^= 0x41;
        let stage = t.join(&format!("flip{n}"));
        if archive::unpack(&bad[..], &stage).is_ok() {
            let got: Vec<_> = tree(&stage).into_iter().filter(|(k, _)| !k.ends_with('/')).map(|(_, v)| v).collect();
            // an entry with no data is a folder whose name lost its '/'
            assert!(got.iter().all(|v| v.is_empty() || data.contains(v)), "byte {n}");
        }
    }
}

#[test]
fn zip_reads_stored_entries() {
    // "a" stored, sizes in the header, as other tools write it
    let data = b"hi";
    let crc: u32 = 0xD893_2AAC;
    let mut z = Vec::new();
    z.extend_from_slice(b"PK\x03\x04\x0a\0\0\0\0\0\0\0\0\0");
    for x in [crc, 2, 2] {
        z.extend_from_slice(&x.to_le_bytes());
    }
    z.extend_from_slice(b"\x01\0\0\0a");
    z.extend_from_slice(data);
    z.extend_from_slice(b"PK\x05\x06");
    z.extend_from_slice(&[0; 18]);
    let t = Temp::new();
    archive::unpack(&z[..], &t.join("s")).unwrap();
    assert_eq!(std::fs::read(t.join("s/a")).unwrap(), data);
}

#[test]
fn a_big_file_survives_the_zip() {
    let t = Temp::new();
    let data: Vec<u8> = (0..1_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let mut w = zip::Writer::new(Vec::new());
    w.entry("big", &mut &data[..]).unwrap();
    w.entry("zeros", &mut &vec![0; 300_000][..]).unwrap();
    let z = w.finish().unwrap();
    archive::unpack(&z[..], &t.join("s")).unwrap();
    assert_eq!(std::fs::read(t.join("s/big")).unwrap(), data);
    assert_eq!(std::fs::read(t.join("s/zeros")).unwrap(), vec![0; 300_000]);
}

#[test]
fn holds_and_locks() {
    let t = Temp::new();
    assert!(!holds(Path::new(&t.join("none/x"))) && !lock::in_use(&t.join("none/x")));
    assert!(!t.join("none").exists(), "asking makes no folder");
    let save = a_save(&t);
    let l = lock::lock(&save).unwrap();
    assert!(lock::try_lock(&save).unwrap().is_none() && lock::in_use(&save));
    drop(l);
    assert!(!lock::in_use(&save));
}

fn closed<T>(dir: &std::path::Path, work: impl FnOnce() -> T) -> T {
    use std::os::unix::fs::PermissionsExt;
    let mode = |m| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o300);
    let out = work();
    mode(0o700);
    out
}

#[test]
fn a_save_that_cannot_be_listed_is_not_an_empty_one() {
    let t = Temp::new();
    let (save, from, old) = (t.join("saves/X"), t.join("from"), t.join("old"));
    put(&save, "a.bin", "mine");
    put(&from, "a.bin", "other");
    put(&old, "a.bin", "older");
    assert!(closed(&save, || restore::restore(&from, &save, &t.join("backups"), "20260101-000000")).is_err());
    assert!(matches!(closed(&save, || migrate::migrate(&old, &save)), migrate::Migration::Failed(_)));
    assert_eq!(std::fs::read_to_string(save.join("a.bin")).unwrap(), "mine");
}

#[test]
fn a_copy_that_came_out_wrong_is_never_moved_in() {
    let t = Temp::new();
    let (save, from) = (t.join("saves/X"), t.join("from"));
    put(&from, "a.bin", "other");
    fsx::faults::SPOIL.set(true);
    let restored = restore::restore(&from, &save, &t.join("backups"), "20260101-000000");
    let copied = migrate::migrate(&from, &t.join("saves/Y"));
    fsx::faults::SPOIL.set(false);
    assert!(restored.is_err_and(|e| e.contains("the save was not changed")));
    assert!(matches!(copied, migrate::Migration::Failed(_)));
    assert!(!fsx::has_files(&save) && !fsx::has_files(&t.join("saves/Y")) && !journal::pending(&save));
}

#[test]
fn an_old_save_in_the_middle_of_a_commit_is_not_copied() {
    let t = Temp::new();
    let (old, app) = (t.join("old/X"), t.join("saves/X"));
    put(&old, "a.bin", "half");
    put(&t.join("old/X.new"), "a.bin", "whole");
    std::fs::write(t.join("old/X.pend1"), t.join("old/X.new").to_str().unwrap()).unwrap();
    assert!(matches!(migrate::migrate(&old, &app), migrate::Migration::Failed(_)));
    assert!(!fsx::has_files(&app));
}
