//! The start's options and the side menu.

use super::{optional, text};
use crate::facts::Facts;
use crate::launch;
use crate::menu::{self, Page};
use crate::settings::store::Stored;
use crate::{start_files, wire};
use p3r_jni::Object;

fn utf8(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

fn inputs(stored: &str, facts: &str) -> (Stored, Facts) {
    (Stored::parse(stored), Facts::decode(facts.as_bytes()))
}

fn upgrades(stored: &str) -> String {
    let writes = launch::upgrades(&Stored::parse(stored));
    writes.iter().map(|w| format!("W\t{}", w.encode())).collect::<Vec<_>>().join("\n")
}

fn plan(stored: &str, facts: &str) -> String {
    let (stored, mut facts) = inputs(stored, facts);
    let notes = start_files::prepare(&mut facts);
    let mut plan = launch::plan(&stored, &facts);
    plan.notes.extend(notes);
    utf8(plan.encode())
}

fn page(name: &str) -> Option<String> {
    let page = Page::from_name(name)?;
    Some(wire::record(&[page.title(), page.parent().map_or("", Page::name)]))
}

fn rows(name: &str, stored: &str, facts: &str) -> Option<String> {
    let (stored, facts) = inputs(stored, facts);
    Some(utf8(menu::encode(&menu::rows(Page::from_name(name)?, &stored, &facts))))
}

fn change(id: &str, dir: i32, stored: &str, facts: &str) -> String {
    let (stored, facts) = inputs(stored, facts);
    utf8(menu::change(id, dir, &stored, &facts).encode())
}

fn activate(id: &str, armed: bool, stored: &str, facts: &str) -> String {
    let (stored, facts) = inputs(stored, facts);
    utf8(menu::activate(id, armed, &stored, &facts).encode())
}

fn status(stored: &str, facts: &str) -> String {
    let (stored, facts) = inputs(stored, facts);
    let [res, bottom] = menu::status(&stored, &facts);
    wire::record(&[&res, &bottom, menu::shown_in(&stored, &facts)])
}

fn confirm_back(stored: &str, facts: &str) -> String {
    let (stored, facts) = inputs(stored, facts);
    let [a, b] = menu::confirm_back_keys(&stored, &facts);
    format!("{a}\t{b}")
}

fn languages(stored: &str, facts: &str) -> String {
    let (stored, facts) = inputs(stored, facts);
    crate::language::list(&crate::settings::Ctx { s: &stored, f: &facts })
}

fn translate(stored: &str, facts: &str) -> Option<String> {
    let (stored, facts) = inputs(stored, facts);
    crate::language::make(&crate::settings::Ctx { s: &stored, f: &facts })
}

fn check_note(facts: &str) -> Option<String> {
    menu::check_note(&Facts::decode(facts.as_bytes())).map(|(line, good)| wire::record(&[&line, if good { "1" } else { "0" }]))
}

core!(Java_dev_p3r_Core_upgrades(env, stored: Object) -> Object { env.new_string(&upgrades(&text(env, stored))) });
core!(Java_dev_p3r_Core_plan(env, stored: Object, facts: Object) -> Object { env.new_string(&plan(&text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_menuPage(env, name: Object) -> Object { optional(env, page(&text(env, name))) });
core!(Java_dev_p3r_Core_menuRows(env, name: Object, stored: Object, facts: Object) -> Object { optional(env, rows(&text(env, name), &text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_menuChange(env, id: Object, dir: i32, stored: Object, facts: Object) -> Object { env.new_string(&change(&text(env, id), dir, &text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_menuActivate(env, id: Object, armed: u8, stored: Object, facts: Object) -> Object {
    env.new_string(&activate(&text(env, id), armed != 0, &text(env, stored), &text(env, facts)))
});
core!(Java_dev_p3r_Core_menuStatus(env, stored: Object, facts: Object) -> Object { env.new_string(&status(&text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_menuSay(env, language: Object, said: Object) -> Object { env.new_string(&crate::words::say(&text(env, language), &text(env, said))) });
core!(Java_dev_p3r_Core_mapMade(env, pack: Object) -> u8 { crate::map::made(&std::path::Path::new(&text(env, pack)).join("map")).into() });
core!(Java_dev_p3r_Core_confirmBack(env, stored: Object, facts: Object) -> Object { env.new_string(&confirm_back(&text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_languages(env, stored: Object, facts: Object) -> Object { env.new_string(&languages(&text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_translate(env, stored: Object, facts: Object) -> Object { optional(env, translate(&text(env, stored), &text(env, facts))) });
core!(Java_dev_p3r_Core_checkNote(env, facts: Object) -> Object { optional(env, check_note(&text(env, facts))) });
