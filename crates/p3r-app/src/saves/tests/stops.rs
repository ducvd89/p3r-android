//! A stop before each change, a full disk, and folders that cannot be written: the old save or the new
//! one, never a mix.

use super::super::fsx::faults::{SPACE, STEPS, Stopped};
use super::super::location::Places;
use super::super::start::start;
use super::super::{archive, backup, device, journal, lock, migrate, restore};
use super::{ID, Temp, put, tree};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

/// Runs `f`, stopping before its change number `at`. True when it stopped.
pub fn stopped_at(at: u32, f: impl FnOnce()) -> bool {
    STEPS.set(at);
    let r = catch_unwind(AssertUnwindSafe(f));
    STEPS.set(u32::MAX);
    match r {
        Ok(()) => false,
        Err(e) if e.is::<Stopped>() => true,
        Err(e) => std::panic::resume_unwind(e),
    }
}

fn old_save(save: &Path) {
    put(save, "slot0.sav", "old zero");
    put(save, "gone.sav", "gone");
    put(save, "sub/a", "old");
    put(&device(save), "system.sav", "old dev");
}

fn new_save(save: &Path) {
    put(save, "slot0.sav", "new zero");
    put(save, "sub/a", "new");
    put(save, "added.sav", "added");
    put(&device(save), "system.sav", "new dev");
}

/// The two parts of the save, and nothing beside it that matters.
fn save_now(save: &Path) -> (std::collections::BTreeMap<String, Vec<u8>>, std::collections::BTreeMap<String, Vec<u8>>) {
    (tree(save), tree(&device(save)))
}

struct Case {
    t: Temp,
    save: PathBuf,
    source: PathBuf,
}

fn case() -> Case {
    let t = Temp::new();
    let save = t.join("saves").join(ID);
    new_save(&save);
    let source = backup::backup_running(&save, &t.join("backups"), "new").unwrap().dir;
    std::fs::remove_dir_all(t.join("saves")).unwrap();
    old_save(&save);
    Case { t, save, source }
}

#[test]
fn a_stopped_restore_leaves_the_old_save_or_the_new_one() {
    let c = case();
    let old = save_now(&c.save);
    restore::restore(&c.source, &c.save, &c.t.join("backups"), "s").unwrap();
    let new = save_now(&c.save);
    assert_ne!(old, new);
    let mut seen = [false; 2];
    for at in 0.. {
        let c = case();
        let stopped = stopped_at(at, || {
            restore::restore(&c.source, &c.save, &c.t.join("backups"), "s").unwrap();
        });
        journal::recover(&lock::lock(&c.save).unwrap()).unwrap();
        let now = save_now(&c.save);
        assert!(now == old || now == new, "stopped before change {at}: {now:?}");
        seen[usize::from(now == new)] = true;
        if !stopped {
            break;
        }
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn a_full_disk_in_a_restore_leaves_the_old_save_or_the_new_one() {
    let c = case();
    let old = save_now(&c.save);
    restore::restore(&c.source, &c.save, &c.t.join("backups"), "s").unwrap();
    let new = save_now(&c.save);
    let mut failures = 0;
    for space in 0.. {
        let c = case();
        SPACE.set(space);
        let done = restore::restore(&c.source, &c.save, &c.t.join("backups"), "s");
        SPACE.set(u64::MAX);
        journal::recover(&lock::lock(&c.save).unwrap()).unwrap();
        let now = save_now(&c.save);
        assert!(now == old || now == new, "space {space}: {now:?}");
        if done.is_ok() {
            break;
        }
        failures += 1;
    }
    assert!(failures > 0);
}

#[test]
fn a_full_disk_or_a_stop_in_a_backup_leaves_no_backup() {
    let t = Temp::new();
    let save = t.join("saves").join(ID);
    old_save(&save);
    let want = save_now(&save);
    for space in [0, 1, 9, 20, 40] {
        SPACE.set(space);
        let done = backup::backup_running(&save, &t.join("b"), "x");
        SPACE.set(u64::MAX);
        assert!(done.is_err(), "{space}");
    }
    assert!(backup::list(&t.join("b")).is_empty() && tree(&t.join("b")).is_empty());
    for at in 0.. {
        let dir = t.join(&format!("b{at}"));
        if !stopped_at(at, || {
            backup::backup_running(&save, &dir, "x").unwrap();
        }) {
            break;
        }
        for b in backup::list(&dir) {
            assert!(restore::source(&b.dir).is_ok(), "a listed backup is whole (stop {at})");
        }
        assert_eq!(save_now(&save), want);
    }
}

pub fn places(t: &Temp) -> Places {
    Places {
        app_root: t.join("app"),
        game: t.join("games/p3r.nup"),
        id: ID.into(),
        chosen: None,
        saves_root: None,
        migrated_from: None,
        all_files: true,
    }
}

#[test]
fn a_stopped_copy_of_the_old_save_is_made_again() {
    for at in 0.. {
        let t = Temp::new();
        let p = places(&t);
        old_save(&p.old_default());
        let want = save_now(&p.old_default());
        let stopped = stopped_at(at, || {
            start(&p, &mut None, None, "P3R", "s").unwrap();
        });
        let s = start(&p, &mut None, None, "P3R", "s").unwrap();
        assert_eq!(save_now(&s.save), want, "stop {at}");
        assert_eq!(save_now(&p.old_default()), want);
        if !stopped {
            break;
        }
    }
}

#[test]
fn a_stopped_fill_of_an_empty_folder_is_made_again() {
    for at in 0.. {
        let t = Temp::new();
        let p = places(&t);
        put(&p.private_save(), "a", "one");
        put(&p.private_save(), "b", "two");
        let stopped = stopped_at(at, || {
            start(&p, &mut None, None, "P3R", "s").unwrap();
        });
        let s = start(&p, &mut None, None, "P3R", "s").unwrap();
        assert_eq!(tree(&s.save), tree(&p.private_save()), "stop {at}");
        if !stopped {
            break;
        }
    }
}

#[test]
fn a_stopped_import_leaves_the_old_save_or_the_new_one() {
    let make = || {
        let t = Temp::new();
        let p = places(&t);
        new_save(&p.app_save());
        let out = archive::export(&p.app_save(), &p.backups(), &t.join("dl"), ID, "new").unwrap();
        std::fs::remove_dir_all(t.join("app/saves")).unwrap();
        old_save(&p.app_save());
        archive::stage_import(&p.app_root, std::fs::File::open(out.zip).unwrap(), None, "i").unwrap();
        (t, p)
    };
    let (_t, p) = make();
    let old = save_now(&p.app_save());
    drop(start(&p, &mut None, None, "P3R", "s").unwrap());
    let new = save_now(&p.app_save());
    assert_ne!(old, new);
    for at in 0.. {
        let (_t, p) = make();
        let stopped = stopped_at(at, || {
            start(&p, &mut None, None, "P3R", "s").unwrap();
        });
        // the next start finishes what the stopped one began
        drop(start(&p, &mut None, None, "P3R", "s2").unwrap());
        let now = save_now(&p.app_save());
        assert!(now == old || now == new, "stop {at}: {now:?}");
        if !stopped {
            assert_eq!(now, new);
            break;
        }
    }
}

#[test]
fn a_stopped_export_leaves_no_zip_to_import() {
    let t = Temp::new();
    let p = places(&t);
    old_save(&p.app_save());
    for at in 0.. {
        let out = t.join(&format!("dl{at}"));
        if !stopped_at(at, || {
            archive::export(&p.app_save(), &p.backups(), &out, ID, "x").unwrap();
        }) {
            break;
        }
        if let Some(zip) = archive::newest_zip(ID, &[out]) {
            archive::unpack(std::fs::File::open(zip).unwrap(), &t.join(&format!("s{at}"))).unwrap();
        }
    }
}

fn read_only(p: &Path) {
    assert!(std::process::Command::new("chmod").args(["-R", "a-w"]).arg(p).status().unwrap().success());
}

#[test]
fn read_only_targets_change_nothing() {
    let c = case();
    let dir = c.t.join("ro");
    std::fs::create_dir_all(&dir).unwrap();
    read_only(&dir);
    assert!(backup::backup_running(&c.save, &dir, "x").is_err());
    assert!(archive::export(&c.save, &c.t.join("backups"), &dir, ID, "x").is_err());
    assert!(archive::unpack(&b""[..], &dir.join("stage")).is_err());
    let old = save_now(&c.save);
    assert!(restore::restore(&c.source, &c.save, &dir, "s").is_err(), "no backup of the old save, no restore");
    // the folder of the save cannot be written: nothing can be staged beside it
    let _held = lock::lock(&c.save).unwrap();
    assert!(std::process::Command::new("chmod").arg("555").arg(c.t.join("saves")).status().unwrap().success());
    assert!(restore::restore_locked(&_held, &c.source, &c.t.join("backups"), "s").is_err());
    assert_eq!(save_now(&c.save), old);
    assert!(migrate::has_save(&c.save));
}
