//! The game file and the pack.

use super::text;
use crate::{game_file, pack_state, wire};
use p3r_jni::Object;
use std::path::Path;

fn check(name: &str, fd: i32) -> String {
    match game_file::check(name, fd) {
        Ok((version, build)) => wire::record(&["ok", &version.to_string(), &build]),
        Err(refused) => {
            if let game_file::Refused::Unreadable(why) = &refused {
                log!("game file: {why}");
            }
            wire::record(&["error", &refused.text()])
        }
    }
}

core!(Java_dev_p3r_Core_gameFile(env, name: Object, fd: i32) -> Object { env.new_string(&check(&text(env, name), fd)) });
core!(Java_dev_p3r_Core_packState(env, pack: Object, name: Object, fd: i32, plans: Object, profile: Object) -> Object {
    let [pack, name, plans, profile] = [pack, name, plans, profile].map(|s| text(env, s));
    env.new_string(&pack_state::encode(pack_state::state(Path::new(&pack), &name, fd, Path::new(&plans), Path::new(&profile))))
});
