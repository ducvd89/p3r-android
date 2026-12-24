//! The game's language: the player's choice, else the phone's, as a console language code (`DM_LANG`) the game
//! has.

/// The NACP's language order: bit i of its SupportedLanguageFlag.
const NACP: [&str; 16] = [
    "en-US", "en-GB", "ja", "fr", "de", "es-419", "es", "it", "nl", "fr-CA", "pt", "ru", "ko", "zh-Hant", "zh-Hans", "pt-BR",
];

/// The console's code for a BCP-47 tag, `None` when the console has no such language.
pub fn console_code(tag: &str) -> Option<&'static str> {
    let tag = tag.replace('_', "-");
    let mut parts = tag.split('-');
    let lang = parts.next()?.to_ascii_lowercase();
    let (mut script, mut region) = (String::new(), String::new());
    for p in parts {
        if p.len() == 4 && script.is_empty() && region.is_empty() {
            script = p.to_ascii_lowercase();
        } else if (p.len() == 2 || p.len() == 3) && region.is_empty() {
            region = p.to_ascii_lowercase();
        }
    }
    let region = region.as_str();
    Some(match lang.as_str() {
        "ja" => "ja",
        "en" if matches!(region, "" | "us" | "ca" | "ph") => "en-US",
        "en" => "en-GB",
        "fr" if region == "ca" => "fr-CA",
        "fr" => "fr",
        "de" => "de",
        "it" => "it",
        "es" if matches!(region, "" | "es") => "es",
        "es" => "es-419",
        "nl" => "nl",
        "pt" if region == "br" => "pt-BR",
        "pt" => "pt",
        "ru" => "ru",
        "ko" => "ko",
        "pl" => "pl",
        "th" => "th",
        "zh" if script == "hant" || (script.is_empty() && matches!(region, "tw" | "hk" | "mo")) => "zh-Hant",
        "zh" => "zh-Hans",
        _ => return None,
    })
}

/// A code the game lacks becomes one it has: the same language's variant, else its first. `flags` 0: not known.
pub fn supported(code: &str, flags: u32) -> String {
    if flags == 0 {
        return code.into();
    }
    let index = NACP.iter().position(|c| *c == code);
    let has = |i: usize| flags >> i & 1 != 0;
    match index {
        // codes past the sixteen stay only for a NACP that marks languages past them
        None if flags >> NACP.len() != 0 => return code.into(),
        Some(i) if has(i) => return code.into(),
        _ => {}
    }
    let language = |c: &str| c.split('-').next().unwrap_or("").to_string();
    let same = (0..NACP.len()).find(|&j| has(j) && language(NACP[j]) == language(code));
    let first = (0..NACP.len()).find(|&j| has(j));
    same.or(first).map_or_else(|| code.into(), |j| NACP[j].into())
}

/// The `DM_LANG` value, `None` when nothing is set (the host's default, en-US).
pub fn pick(choice: Option<&str>, phone: &str, flags: u32) -> Option<String> {
    let want = choice
        .map(String::from)
        .or_else(|| console_code(phone).map(String::from))
        .or_else(|| (flags != 0).then(|| "en-US".into()))?;
    Some(supported(&want, flags))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_tag_becomes_a_console_code() {
        let cases = [
            ("en-US", "en-US"),
            ("en", "en-US"),
            ("en-GB", "en-GB"),
            ("en-AU", "en-GB"),
            ("fr-CA", "fr-CA"),
            ("es-MX", "es-419"),
            ("zh-TW", "zh-Hant"),
            ("zh-Hant-CN", "zh-Hant"),
            ("zh", "zh-Hans"),
            ("pt_BR", "pt-BR"),
        ];
        for (tag, code) in cases {
            assert_eq!(console_code(tag), Some(code), "{tag}");
        }
        assert_eq!(console_code("vi-VN"), None);
    }

    #[test]
    fn a_language_the_game_lacks_becomes_one_it_has() {
        let british_and_french = 1 << 1 | 1 << 3;
        assert_eq!(pick(None, "en-US", british_and_french), Some("en-GB".into()));
        assert_eq!(pick(None, "vi-VN", british_and_french), Some("en-GB".into()));
        assert_eq!(pick(None, "vi-VN", 0), None);
        assert_eq!(pick(Some("ja"), "en-US", british_and_french), Some("en-GB".into()));
        assert_eq!(pick(Some("pl"), "", 1 | 1 << 16), Some("pl".into()));
        assert_eq!(pick(Some("pl"), "", 1 << 2), Some("ja".into()));
    }
}
