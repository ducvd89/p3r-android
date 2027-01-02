//! The language of the game's texts: the player's choice, else the phone's, else the first of the game's.

use crate::game::{LANGUAGES, Language, PAKS};
use crate::settings::Ctx;
use crate::wire;
use p3r_pack::translation;
use std::path::Path;

/// The game's language for a BCP-47 tag. Regions do not matter, the game has one text a language; Chinese goes by
/// its script.
fn of(tag: &str) -> Option<usize> {
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let mut parts = tag.split('-');
    let lang = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    if lang == "zh" {
        let hant = rest.contains(&"hant") || !rest.contains(&"hans") && rest.iter().any(|r| matches!(*r, "tw" | "hk" | "mo"));
        let code = if hant { "zh-Hant" } else { "zh-Hans" };
        return LANGUAGES.iter().position(|l| l.code == code);
    }
    LANGUAGES.iter().position(|l| l.code.split('-').next() == Some(lang))
}

/// The place in `LANGUAGES` of what the game starts with.
pub fn pick(choice: Option<&str>, phone: &str) -> usize {
    choice.and_then(of).or_else(|| of(phone)).unwrap_or(0)
}

/// One record a language, for the first start: code, name, 1 for the one to offer first.
pub fn list(c: &Ctx) -> String {
    let now = crate::settings::table::language(c);
    let line = |(i, l): (usize, &Language)| wire::record(&[l.code, &l.label(), if i == now { "1" } else { "0" }]);
    LANGUAGES.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
}

/// What makes the game start in this language: names and values for its environment.
pub fn env(l: &Language, files_dir: &str) -> Vec<(&'static str, String)> {
    let mut out = vec![("DM_LANG", l.console.to_string())];
    if l.translation.is_some() {
        out.push(("DM_ROMFS_ADD", format!("{PAKS}={}", folder(l, files_dir))));
    }
    out
}

fn folder(l: &Language, files_dir: &str) -> String {
    format!("{files_dir}/translations/{}", l.code)
}

/// Joins the chosen translation with the game file, when that has not been done yet. A sentence for the player when it
/// fails: the game then has its English texts.
pub fn make(c: &Ctx) -> Option<String> {
    let l = &LANGUAGES[crate::settings::table::language(c)];
    let t = l.translation.as_ref()?;
    let file = Path::new(&c.f.translations_dir).join(t.file);
    match translation::make(c.f.romfs.as_bytes(), &file, Path::new(&folder(l, &c.f.files_dir))) {
        Ok(made) => {
            log!("translation: {}: {}", l.code, made.map_or("ready".into(), |m| format!("{m:?}")));
            None
        }
        Err(e) => {
            log!("[RED] translation: {}: {}", l.code, e.0);
            Some(format!("{} could not be prepared, so the texts stay in English: {}", l.name, e.0))
        }
    }
}

/// The running game's folder of translated names.
pub fn running_names() -> &'static str {
    names(std::env::var("DM_LANG").ok().as_deref())
}

/// The running game's language: a translation by its own code.
pub fn running() -> String {
    translated(std::env::var("DM_ROMFS_ADD").ok().as_deref()).unwrap_or(running_names()).to_string()
}

fn translated(added: Option<&str>) -> Option<&'static str> {
    let code = added?.rsplit_once("/translations/")?.1;
    LANGUAGES.iter().find(|l| l.translation.is_some() && l.code == code).map(|l| l.code)
}

fn names(started: Option<&str>) -> &'static str {
    LANGUAGES[pick(started, "")].names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_translation_goes_by_its_own_code() {
        let vi = LANGUAGES.iter().find(|l| l.code == "vi").unwrap();
        let env = env(vi, "/data/files");
        assert_eq!(translated(env.iter().find(|(n, _)| *n == "DM_ROMFS_ADD").map(|(_, v)| &**v)), Some("vi"));
        assert_eq!((translated(None), translated(Some("a=/mods"))), (None, None));
    }

    #[test]
    fn a_phone_tag_becomes_a_language_of_the_game() {
        let cases = [
            ("en-US", "en-US"), ("en-GB", "en-US"), ("en", "en-US"), ("fr-CA", "fr"), ("es-MX", "es"), ("es-419", "es"), ("pt_BR", "pt"), ("pt-PT", "pt"),
            ("zh-TW", "zh-Hant"), ("zh-Hant-CN", "zh-Hant"), ("zh-Hans-HK", "zh-Hans"), ("zh", "zh-Hans"), ("tr-TR", "tr"), ("pl", "pl"), ("ja-JP", "ja"),
            ("vi-VN", "vi"), ("vi", "vi"), ("fil-PH", "en-US"), ("", "en-US"),
        ];
        for (tag, code) in cases {
            assert_eq!(LANGUAGES[pick(None, tag)].code, code, "{tag}");
        }
    }

    #[test]
    fn the_choice_goes_before_the_phone() {
        assert_eq!(LANGUAGES[pick(Some("ja"), "de-DE")].code, "ja");
        assert_eq!(LANGUAGES[pick(Some("nonsense"), "de-DE")].code, "de");
        assert_eq!(names(Some("pt")), "pt");
        assert_eq!(names(Some("en-US")), "en");
        assert_eq!(names(None), "en");
    }

    /// Every code finds itself again: the menu stores it and reads it back.
    #[test]
    fn codes_are_stable() {
        for (i, l) in LANGUAGES.iter().enumerate() {
            assert_eq!(pick(Some(l.code), ""), i, "{}", l.code);
        }
    }
}
