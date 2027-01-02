//! The side menu in the language chosen for the game. The menu is written in English; `words/<code>.tsv` has each of its texts and
//! the translation, `{}` standing for what differs (a version, a name, or a text that is in the list itself).

use crate::game::LANGUAGES;
use std::collections::HashMap;
use std::sync::OnceLock;

const LISTS: [(&str, &str); 13] = [
    ("ja", include_str!("words/ja.tsv")),
    ("de", include_str!("words/de.tsv")),
    ("es", include_str!("words/es.tsv")),
    ("fr", include_str!("words/fr.tsv")),
    ("it", include_str!("words/it.tsv")),
    ("pl", include_str!("words/pl.tsv")),
    ("pt", include_str!("words/pt.tsv")),
    ("ru", include_str!("words/ru.tsv")),
    ("tr", include_str!("words/tr.tsv")),
    ("ko", include_str!("words/ko.tsv")),
    ("zh-Hans", include_str!("words/zh-Hans.tsv")),
    ("zh-Hant", include_str!("words/zh-Hant.tsv")),
    ("vi", include_str!("words/vi.tsv")),
];

struct Words {
    whole: HashMap<&'static str, &'static str>,
    /// Texts with `{}`, the one with the most letters of its own first.
    forms: Vec<(Vec<&'static str>, &'static str)>,
}

fn read(list: &'static str) -> Words {
    let (forms, whole): (Vec<_>, Vec<_>) = list.lines().filter_map(|l| l.split_once('\t')).partition(|(text, _)| text.contains("{}"));
    let mut forms: Vec<(Vec<&str>, &str)> = forms.into_iter().map(|(text, said)| (text.split("{}").collect(), said)).collect();
    forms.sort_by_key(|(parts, _)| std::cmp::Reverse(parts.iter().map(|p| p.len()).sum::<usize>()));
    Words { whole: whole.into_iter().collect(), forms }
}

fn of(code: &str) -> Option<&'static Words> {
    static READ: [OnceLock<Words>; LISTS.len()] = [const { OnceLock::new() }; LISTS.len()];
    let at = LISTS.iter().position(|l| l.0 == code)?;
    Some(READ[at].get_or_init(|| read(LISTS[at].1)))
}

/// What stands at each `{}` of a form in `text`; None when it is another text.
fn holes<'t>(parts: &[&str], text: &'t str) -> Option<Vec<&'t str>> {
    let (first, rest) = parts.split_first()?;
    let (last, middle) = rest.split_last()?;
    let mut left = text.strip_prefix(first)?.strip_suffix(last)?;
    let mut out = Vec::new();
    for part in middle {
        let (hole, after) = left.split_once(part)?;
        out.push(hole);
        left = after;
    }
    out.push(left);
    out.iter().all(|h| !h.is_empty()).then_some(out)
}

impl Words {
    fn find(&self, text: &str) -> Option<String> {
        if let Some(said) = self.whole.get(text) {
            return Some(said.to_string());
        }
        let (holes, said) = self.forms.iter().find_map(|(parts, said)| Some((holes(parts, text)?, said)))?;
        let mut holes = holes.into_iter().map(|h| self.find(h).unwrap_or_else(|| h.into()));
        let mut out = String::new();
        for (i, part) in said.split("{}").enumerate() {
            if i > 0 {
                out.push_str(&holes.next().unwrap_or_default());
            }
            out.push_str(part);
        }
        Some(out)
    }
}

/// A text of the menu in a language of `game::LANGUAGES`; as it is when the list does not have it (a driver's name, a number).
pub fn say(code: &str, text: &str) -> String {
    of(code).and_then(|w| w.find(text)).unwrap_or_else(|| text.into())
}

/// Whether the lists have the text.
pub fn known(text: &str) -> bool {
    of(LANGUAGES[1].code).is_some_and(|w| w.find(text).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_text() {
        let keys = |list: &'static str| list.lines().map(|l| l.split_once('\t').unwrap_or_else(|| panic!("{l:?}"))).collect::<Vec<_>>();
        let first = keys(LISTS[0].1);
        for (i, l) in LANGUAGES.iter().enumerate().skip(1) {
            let list = LISTS[i - 1];
            assert_eq!(list.0, l.code);
            let these = keys(list.1);
            assert_eq!(these.len(), first.len(), "{}", l.code);
            for ((text, said), (same, _)) in these.into_iter().zip(&first) {
                assert_eq!(text, *same, "{}", l.code);
                assert!(!said.trim().is_empty() && !said.contains('\t'), "{}: {text}", l.code);
                assert_eq!(said.matches("{}").count(), text.matches("{}").count(), "{}: {text}", l.code);
            }
        }
    }

    #[test]
    fn a_text_is_said_with_what_stands_in_it() {
        assert_eq!(say("vi", "Shadows"), "Bóng đổ");
        assert_eq!(say("vi", "Default (System) ›"), "Mặc định (Hệ thống) ›");
        assert_eq!(say("vi", "Default (Turnip v27.0.0-R4) ›"), "Mặc định (Turnip v27.0.0-R4) ›");
        assert_eq!(say("vi", "Low - next start"), "Thấp - lần mở sau");
        assert_eq!(say("vi", "FPS 49.0    frame 20.6 ms"), "FPS 49.0    khung hình 20.6 ms");
        assert_eq!(say("vi", "It did not install: GitHub answered HTTP 500."), "Không cài được: GitHub trả về HTTP 500.");
        for same in ["1080p", "Turnip", "", "MAKO-FG"] {
            assert_eq!((say("vi", same), known(same)), (same.into(), false));
        }
        assert_eq!(say("en-US", "Shadows"), "Shadows");
        assert_eq!(say("nonsense", "Shadows"), "Shadows");
    }
}
