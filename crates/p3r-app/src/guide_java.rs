//! The entry points of `dev.p3r.guide.Logic`. Strings cross as `p3r-jni` passes them; a null result is "nothing".

use crate::second::{self, Seen};
use p3r_jni::{Env, Object};
use std::ffi::{c_int, c_void};

fn text(env: Env, s: Object) -> String {
    env.string(s).unwrap_or_default()
}

macro_rules! native {
    ($name:ident, ($($arg:ident: $ty:ty),*), |$env:ident| $body:expr) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(env: *mut c_void, _: Object, $($arg: $ty),*) -> Object {
            let $env = Env::from_raw(env);
            $body
        }
    };
}

native!(Java_dev_p3r_guide_Logic_step, (state: Object, snapshot: Object, now: i64, framed: u8, starting: u8, cover: u8, enemies: u8), |env| {
    let seen = Seen { now, framed: framed != 0, starting: starting != 0, cover_running: cover != 0, enemies_up: enemies != 0 };
    env.new_string(&second::step_text(&text(env, state), &text(env, snapshot), seen))
});
native!(Java_dev_p3r_guide_Logic_days, (from: Object, to: Object), |env| env.new_string(&second::days(&text(env, from), &text(env, to))));
native!(Java_dev_p3r_guide_Logic_banner, (day: Object), |env| env.new_string(&second::banner(&text(env, day))));
native!(Java_dev_p3r_guide_Logic_note, (shown: Object, today: Object, following: u8, title: Object), |env| {
    env.new_string(&second::note(&text(env, shown), &text(env, today), following != 0, &text(env, title)))
});
native!(Java_dev_p3r_guide_Logic_cardWords, (mode: c_int, hour: c_int), |env| env.new_string(&second::card_words(mode, hour)));
native!(Java_dev_p3r_guide_Logic_nameLanguage, (), |env| env.new_string(crate::language::running_names()));
native!(Java_dev_p3r_guide_Logic_panels, (w: c_int, h: c_int, density: f32), |env| env.new_string(&crate::onscreen::text((w, h), density)));
native!(Java_dev_p3r_guide_Logic_map, (folder: Object, place: Object), |env| {
    env.new_string(&crate::map::scene(std::path::Path::new(&text(env, folder)), &text(env, place), &crate::language::running()))
});
native!(Java_dev_p3r_guide_Logic_titleId, (), |env| env.new_string(crate::game::TITLE_ID));
