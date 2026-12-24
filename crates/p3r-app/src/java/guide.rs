//! The second screen's guide and battle page.

use super::{optional, text};
use crate::guide::{files, walkthrough};
use crate::{battle, game, second};
use p3r_jni::Object;
use std::path::Path;

fn day(path: &str, yyyymmdd: i32) -> Option<String> {
    second::guide_day(&std::fs::read_to_string(path).ok()?, yyyymmdd)
}

core!(Java_dev_p3r_Core_guideImport(env, json: Object, _name: Object) -> Object { env.new_string(&files::import(&text(env, json))) });
core!(Java_dev_p3r_Core_guidePage(env) -> Object { env.new_string(game::GUIDE_PAGE) });
core!(Java_dev_p3r_Core_guideMake(env, html: Object) -> Object { env.new_string(&walkthrough::answer(&text(env, html))) });
core!(Java_dev_p3r_Core_guideDay(env, path: Object, date: i32) -> Object { optional(env, day(&text(env, path), date)) });
core!(Java_dev_p3r_Core_guideList(env, dir: Object) -> Object { env.new_strings(&files::list(Path::new(&text(env, dir)))) });
core!(Java_dev_p3r_Core_battle(env, enemies: Object, snapshot: Object, previous: Object) -> Object {
    optional(env, battle::cards(&text(env, enemies), crate::language::running_names(), &text(env, snapshot), &text(env, previous)))
});
