//! The save folder, reached through `dev.p3r.FolderWire`.

use super::caller::Caller;
use super::saves::{current, places};
use super::{optional, text};
use crate::saves::folder::{self, Item, Push, Start, Tree};
use crate::{game, wire};
use p3r_jni::{Env, Object, Value};
use std::ffi::CStr;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

type Result<T> = std::result::Result<T, String>;

/// One at a time: a push after a save, and what the player chooses meanwhile.
static ONE: Mutex<()> = Mutex::new(());

impl Caller {
    fn at(&mut self, name: &CStr, path: &str) -> Result<()> {
        let path = self.env.new_string(path);
        let done = self.done(name, c"(Ljava/lang/String;)Z", &[Value::object(path)]);
        self.release(&[path]);
        done
    }

    fn of(&mut self, name: &CStr, path: &str) -> Result<Vec<u8>> {
        let path = self.env.new_string(path);
        let got = self.data(name, c"(Ljava/lang/String;)[B", &[Value::object(path)]);
        self.release(&[path]);
        got
    }
}

/// `-`: no such folder. Else a line each: name, and for a file its size and time.
fn items(listed: &str) -> Result<Option<Vec<Item>>> {
    if listed == "-" {
        return Ok(None);
    }
    let bad = || "the folder cannot be listed".to_string();
    let item = |r: Vec<String>| match &r[..] {
        [name] => Ok(Item { name: name.clone(), file: None }),
        [name, size, time] => Ok(Item {
            name: name.clone(),
            file: Some((size.parse().map_err(|_| bad())?, time.parse().map_err(|_| bad())?)),
        }),
        _ => Err(bad()),
    };
    listed.lines().map(|l| item(wire::fields(l))).collect::<Result<_>>().map(Some)
}

impl Tree for Caller {
    fn list(&mut self, dir: &str) -> Result<Option<Vec<Item>>> {
        items(&String::from_utf8_lossy(&self.of(c"list", dir)?))
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        self.of(c"read", path)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let args = [self.env.new_string(path), self.env.new_bytes(data)];
        let done = self.done(c"write", c"(Ljava/lang/String;[B)Z", &args.map(Value::object));
        self.release(&args);
        done
    }

    fn make_dir(&mut self, path: &str) -> Result<()> {
        self.at(c"makeDir", path)
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.at(c"remove", path)
    }

    fn rename(&mut self, path: &str, name: &str) -> Result<()> {
        let args = [self.env.new_string(path), self.env.new_string(name)];
        let done = self.done(c"rename", c"(Ljava/lang/String;Ljava/lang/String;)Z", &args.map(Value::object));
        self.release(&args);
        done
    }
}

fn with<T>(env: Env, tree: Object, run: impl FnOnce(&mut dyn Tree) -> Result<T>) -> Result<T> {
    if tree.is_null() {
        return Err("the folder is missing".into());
    }
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    run(&mut Caller::new(env, tree))
}

/// `error` and why, else what `words` makes of it.
fn said<T>(r: Result<T>, words: impl FnOnce(T) -> Vec<String>) -> String {
    let all = r.map_or_else(|why| vec!["error".into(), why], words);
    wire::record(&all.iter().map(String::as_str).collect::<Vec<_>>())
}

core!(Java_dev_p3r_Core_folderChosen(env, root: Object) -> Object {
    optional(env, folder::chosen(Path::new(&text(env, root))).map(|(uri, label)| wire::record(&[&uri, &label])))
});
core!(Java_dev_p3r_Core_folderForget(env, root: Object) -> () { folder::forget(Path::new(&text(env, root))); });
core!(Java_dev_p3r_Core_folderLook(env, tree: Object) -> Object {
    env.new_string(&said(with(env, tree, |t| folder::look(t, game::TITLE_ID)), |saves| vec!["ok".into(), u8::from(saves).to_string()]))
});
core!(Java_dev_p3r_Core_folderChoose(env, records: Object, tree: Object, uri: Object, label: Object, mine: u8, stamp: Object) -> Object {
    let p = places(&text(env, records));
    let [uri, label, stamp] = [uri, label, stamp].map(|s| text(env, s));
    optional(env, with(env, tree, |t| folder::choose(&p, &current(&p), t, (&uri, &label), mine != 0, &stamp)).err())
});
core!(Java_dev_p3r_Core_folderStart(env, records: Object, tree: Object, stamp: Object) -> Object {
    let (p, stamp) = (places(&text(env, records)), text(env, stamp));
    env.new_string(&said(with(env, tree, |t| folder::start(&p, t, &stamp)), |s| match s {
        Start::Go => vec!["go".into()],
        Start::Taken => vec!["taken".into()],
        Start::Ask { here, there } => vec!["ask".into(), here.to_string(), there.to_string()],
    }))
});
core!(Java_dev_p3r_Core_folderAnswer(env, records: Object, tree: Object, mine: u8, stamp: Object) -> Object {
    let (p, stamp) = (places(&text(env, records)), text(env, stamp));
    optional(env, with(env, tree, |t| folder::answer(&p, t, mine != 0, &stamp)).err())
});
core!(Java_dev_p3r_Core_folderPush(env, records: Object, tree: Object) -> Object {
    let p = places(&text(env, records));
    env.new_string(&said(with(env, tree, |t| folder::push(&p.app_root, &p.id, &current(&p), t)), |d| match d {
        Push::Done(files) => vec!["done".into(), files.to_string()],
        Push::Changed => vec!["changed".into()],
    }))
});
