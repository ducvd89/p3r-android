//! The player's folder: kept in step after each save, over any stop, beside imports, and with changes on either side.

use super::super::folder::{Item, Push, Start, Tree, answer, choose, chosen, forget, look, push, start};
use super::super::location::Places;
use super::super::{Result, archive, backup, device, fsx, pc};
use super::stops::{places, stopped_at};
use super::{ID, Temp, put, tree};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Held = BTreeMap<String, Vec<u8>>;

/// Android's folder: files with a time that every write moves on.
struct Card {
    root: PathBuf,
    times: BTreeMap<String, i64>,
    clock: i64,
    /// How often a file was read.
    reads: u32,
    /// The access is gone, or the card is out.
    away: bool,
}

impl Card {
    fn new(root: PathBuf) -> Card {
        std::fs::create_dir_all(&root).unwrap();
        Card { root, times: BTreeMap::new(), clock: 0, reads: 0, away: false }
    }

    /// Another app or device writes there.
    fn other(&mut self, path: &str, data: &str) {
        put(&self.root, path, data);
        self.touch(path);
    }

    fn touch(&mut self, path: &str) {
        self.clock += 1;
        self.times.insert(path.into(), self.clock);
    }

    fn there(&self) -> Result<()> {
        if self.away { Err("no access".into()) } else { Ok(()) }
    }
}

impl Tree for Card {
    fn list(&mut self, dir: &str) -> Result<Option<Vec<Item>>> {
        self.there()?;
        let at = self.root.join(dir);
        if !at.is_dir() {
            return Ok(None);
        }
        let item = |name: String| {
            let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            let m = std::fs::metadata(at.join(&name)).unwrap();
            Item { name, file: m.is_file().then(|| (m.len(), self.times.get(&path).copied().unwrap_or(1))) }
        };
        Ok(Some(fsx::names(&at)?.into_iter().map(item).collect()))
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        self.there()?;
        self.reads += 1;
        std::fs::read(self.root.join(path)).map_err(|e| format!("{path}: {e}"))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.there()?;
        // a stop inside a write leaves a part of it
        std::fs::write(self.root.join(path), &data[..data.len() / 2]).map_err(|e| e.to_string())?;
        self.touch(path);
        fsx::step();
        std::fs::write(self.root.join(path), data).map_err(|e| e.to_string())
    }

    fn make_dir(&mut self, path: &str) -> Result<()> {
        self.there()?;
        std::fs::create_dir(self.root.join(path)).map_err(|e| e.to_string())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.there()?;
        self.times.remove(path);
        std::fs::remove_file(self.root.join(path)).map_err(|e| e.to_string())
    }

    fn rename(&mut self, path: &str, name: &str) -> Result<()> {
        self.there()?;
        let to = format!("{}/{name}", path.rsplit_once('/').unwrap().0);
        assert!(!self.root.join(&to).exists(), "Android gives the file another name then");
        std::fs::rename(self.root.join(path), self.root.join(&to)).map_err(|e| e.to_string())?;
        let time = self.times.remove(path).unwrap_or(1);
        self.times.insert(to, time);
        Ok(())
    }
}

/// Files alone, without what is hidden: main, then the device's.
fn files(save: &Path) -> (Held, Held) {
    let only = |p: &Path| tree(p).into_iter().filter(|(n, _)| !n.ends_with('/') && !n.rsplit('/').next().unwrap().starts_with('.')).collect();
    (only(save), only(&device(save)))
}

fn first(save: &Path) {
    put(save, "SaveData001", "one");
    put(save, "SaveData002", "two");
    put(save, "sub/a", "a");
    put(&device(save), "system", "device");
}

fn setup() -> (Temp, Places, Card, PathBuf) {
    let t = Temp::new();
    let p = places(&t);
    let save = p.app_save();
    first(&save);
    let card = Card::new(t.join("card/My saves"));
    (t, p, card, save)
}

/// The folder chosen while it was empty, and in step.
fn in_step() -> (Temp, Places, Card, PathBuf) {
    let (t, p, mut card, save) = setup();
    assert!(!look(&mut card, ID).unwrap());
    choose(&p, &save, &mut card, ("content://x", "My saves"), true, "s").unwrap();
    assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(4)));
    (t, p, card, save)
}

fn kept(p: &Places, name: &str) -> Vec<(Held, Held)> {
    let all = backup::list(&p.backups());
    all.iter().filter(|b| b.name.ends_with(name)).map(|b| (files(&b.dir.join("main")).0, files(&b.dir.join("device")).0)).collect()
}

#[test]
fn a_chosen_folder_gets_every_save() {
    let (_t, p, mut card, save) = in_step();
    let there = card.root.join(ID);
    assert_eq!(chosen(&p.app_root), Some(("content://x".into(), "My saves".into())));
    assert_eq!(files(&there), files(&save));
    // nothing new: nothing is read or written
    card.reads = 0;
    assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(0)));
    assert_eq!(card.reads, 0);
    put(&save, "SaveData001", "one again");
    put(&save, "SaveData003", "three");
    std::fs::remove_file(save.join("SaveData002")).unwrap();
    assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(3)));
    assert_eq!(files(&there), files(&save));
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
    // no longer chosen: the folder keeps what it has
    forget(&p.app_root);
    put(&save, "SaveData001", "alone");
    assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(0)));
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
    assert_eq!(files(&there).0["SaveData001"], b"one again");
}

#[test]
fn a_push_stopped_anywhere_goes_on_and_never_asks() {
    for later in [false, true] {
        for at in 0.. {
            let (_t, p, mut card, save) = in_step();
            put(&save, "SaveData001", "one, longer than before");
            put(&save, "SaveData003", "three");
            std::fs::remove_file(save.join("sub/a")).unwrap();
            let stopped = stopped_at(at, || drop(push(&p.app_root, ID, &save, &mut card).unwrap()));
            // no file under its own name is ever a part of one
            for (name, data) in files(&card.root.join(ID)).0 {
                let whole: [&[u8]; 5] = [b"one", b"two", b"a", b"one, longer than before", b"three"];
                assert!(whole.contains(&&data[..]), "stop {at}: {name}");
            }
            if later {
                put(&save, "SaveData001", "saved once more");
            }
            let mine = files(&save);
            assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go), "stop {at}");
            assert!(matches!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(_))), "stop {at}");
            assert_eq!((files(&save), files(&card.root.join(ID))), (mine.clone(), mine), "stop {at}");
            if !stopped {
                assert!(at > 8);
                break;
            }
        }
    }
}

#[test]
fn what_changed_in_the_folder_alone_is_taken_with_a_backup() {
    for at in 0.. {
        let (_t, p, mut card, save) = in_step();
        let before = files(&save);
        card.other(&format!("{ID}/SaveData001"), "played elsewhere");
        card.other(&format!("{ID}/.stfolder"), "of a sync app");
        let there = files(&card.root.join(ID));
        let stopped = stopped_at(at, || assert_eq!(start(&p, &mut card, "s"), Ok(Start::Taken)));
        let again = start(&p, &mut card, "t").unwrap();
        assert!(again == Start::Taken || again == Start::Go, "stop {at}: {again:?}");
        assert_eq!(files(&save), there, "stop {at}");
        assert!(!p.app_root.join("save-folder-work").exists());
        if !stopped {
            assert_eq!(kept(&p, "-before-restore"), [before]);
            assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Done(0)));
            assert!(at > 10);
            break;
        }
    }
}

#[test]
fn both_changed_is_the_players_to_say() {
    for mine in [true, false] {
        let (_t, p, mut card, save) = in_step();
        put(&save, "SaveData001", "here");
        card.other(&format!("{ID}/SaveData001"), "there");
        let (here, there) = (files(&save), files(&card.root.join(ID)));
        assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Changed), "a running game overwrites nothing");
        let asked = start(&p, &mut card, "s");
        assert!(matches!(asked, Ok(Start::Ask { here, there }) if here > 1 << 40 && there == card.clock), "{asked:?}");
        assert_eq!((files(&save), files(&card.root.join(ID))), (here.clone(), there.clone()), "nothing before the answer");
        answer(&p, &mut card, mine, "s").unwrap();
        assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
        push(&p.app_root, ID, &save, &mut card).unwrap();
        let (wins, loses) = if mine { (here, there) } else { (there, here) };
        assert_eq!((files(&save), files(&card.root.join(ID))), (wins.clone(), wins));
        assert_eq!(kept(&p, if mine { "-from-folder" } else { "-before-restore" }), [loses]);
    }
}

#[test]
fn a_folder_with_saves_is_used_or_replaced() {
    let (_t, p, mut card, save) = setup();
    card.other(&format!("{ID}/SaveData001"), "of another phone");
    let (here, there) = (files(&save), files(&card.root.join(ID)));
    assert!(look(&mut card, ID).unwrap());
    choose(&p, &save, &mut card, ("content://x", "x"), true, "s").unwrap();
    push(&p.app_root, ID, &save, &mut card).unwrap();
    assert_eq!((files(&card.root.join(ID)), kept(&p, "-from-folder")), (here.clone(), vec![there.clone()]));

    let (_t, p, mut card, save) = setup();
    card.other(&format!("{ID}/SaveData001"), "of another phone");
    choose(&p, &save, &mut card, ("content://x", "x"), false, "s").unwrap();
    // the game still runs: it does not write over the saves that were chosen
    assert_eq!(push(&p.app_root, ID, &save, &mut card), Ok(Push::Changed));
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Taken));
    assert_eq!((files(&save), kept(&p, "-before-restore")), (there, vec![here]));
}

#[test]
fn a_new_install_takes_the_folders_saves() {
    let (_t, p, mut card, save) = in_step();
    let there = files(&card.root.join(ID));
    std::fs::remove_dir_all(&p.app_root).unwrap();
    std::fs::create_dir_all(&p.app_root).unwrap();
    choose(&p, &save, &mut card, ("content://x", "x"), false, "s").unwrap();
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Taken));
    assert_eq!(files(&save), there);
}

#[test]
fn a_folder_out_of_reach_or_emptied_takes_nothing_away() {
    let (_t, p, mut card, save) = in_step();
    let mine = files(&save);
    card.away = true;
    start(&p, &mut card, "s").unwrap_err();
    push(&p.app_root, ID, &save, &mut card).unwrap_err();
    card.away = false;
    std::fs::rename(&card.root, card.root.with_extension("gone")).unwrap();
    start(&p, &mut card, "s").unwrap_err();
    push(&p.app_root, ID, &save, &mut card).unwrap_err();
    assert_eq!(files(&save), mine);
    // there again, with nothing in it: the saves go there anew
    std::fs::create_dir_all(&card.root).unwrap();
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
    push(&p.app_root, ID, &save, &mut card).unwrap();
    assert_eq!((files(&save), files(&card.root.join(ID))), (mine.clone(), mine));
}

/// A save of the PC version, waiting for slot 1, as the Steam import leaves it.
fn import(p: &Places) {
    put(&p.app_root, "save-import-pc/SaveData001", "from Steam");
    assert_eq!(pc::waiting(&p.app_root), [1]);
}

fn begin(p: &Places) {
    super::super::start::start(p, &mut None, None, "P3R", "s").unwrap();
}

#[test]
fn an_import_from_steam_reaches_the_folder() {
    let (_t, p, mut card, save) = in_step();
    import(&p);
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
    begin(&p);
    assert_eq!(files(&save).0["SaveData001"], b"from Steam");
    push(&p.app_root, ID, &save, &mut card).unwrap();
    assert_eq!(files(&card.root.join(ID)), files(&save));
    // the next start does not take the old one back
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Go));
    assert_eq!(files(&save).0["SaveData001"], b"from Steam");
}

#[test]
fn an_import_never_meets_other_saves_unasked() {
    for mine in [true, false] {
        let (_t, p, mut card, save) = in_step();
        import(&p);
        card.other(&format!("{ID}/SaveData001"), "played elsewhere");
        card.other(&format!("{ID}/SaveData002"), "this too");
        assert!(matches!(start(&p, &mut card, "s"), Ok(Start::Ask { .. })), "the folder's slot 1 is not the one the player saw");
        answer(&p, &mut card, mine, "s").unwrap();
        assert_eq!(pc::waiting(&p.app_root), [1], "still to come");
        begin(&p);
        push(&p.app_root, ID, &save, &mut card).unwrap();
        let now = files(&save);
        assert_eq!(now.0["SaveData001"], b"from Steam");
        assert_eq!(now.0["SaveData002"], if mine { &b"two"[..] } else { b"this too" });
        assert_eq!(files(&card.root.join(ID)), now);
    }
    // the same for a zip
    let (_t, p, mut card, _) = in_step();
    std::fs::create_dir_all(archive::import_base(&p.app_root)).unwrap();
    card.other(&format!("{ID}/SaveData001"), "played elsewhere");
    assert_eq!(start(&p, &mut card, "s"), Ok(Start::Taken), "none waits");
}

#[test]
fn saves_never_get_names_from_outside() {
    let (_t, p, mut card, save) = in_step();
    // a name the storage of a phone does not have, but a listing may claim
    struct Bad<'a>(&'a mut Card);
    impl Tree for Bad<'_> {
        fn list(&mut self, dir: &str) -> Result<Option<Vec<Item>>> {
            let mut l = self.0.list(dir)?;
            if let Some(l) = l.as_mut().filter(|_| dir == ID) {
                l.push(Item { name: "x/../../../out".into(), file: Some((1, 1)) });
            }
            Ok(l)
        }
        fn read(&mut self, _: &str) -> Result<Vec<u8>> { Ok(b"x".into()) }
        fn write(&mut self, _: &str, _: &[u8]) -> Result<()> { unreachable!() }
        fn make_dir(&mut self, _: &str) -> Result<()> { unreachable!() }
        fn remove(&mut self, _: &str) -> Result<()> { unreachable!() }
        fn rename(&mut self, _: &str, _: &str) -> Result<()> { unreachable!() }
    }
    let mine = files(&save);
    start(&p, &mut Bad(&mut card), "s").unwrap_err();
    assert_eq!(files(&save), mine);
}
