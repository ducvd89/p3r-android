//! The application's state as `nn::oe` reports it: the notification queue, the focus the game sees, the
//! operation mode's graphics scale, and the language.

#[cfg(target_os = "android")]
mod guest;
#[cfg(target_os = "android")]
pub use guest::set_graphics_mode;

use std::collections::VecDeque;

/// `nn::oe::Message` values the host sends.
pub const MSG_FOCUS: u32 = 15;
pub const MSG_OPMODE: u32 = 30;
pub const MSG_PERFMODE: u32 = 31;
pub const MSG_GFXSCALE: u32 = 300;

/// Notifications the game has not popped yet. All four messages only mean "query the state again", so one
/// that is still waiting is not queued twice and keeps its place.
pub struct Queue(VecDeque<u32>);

impl Queue {
    pub const fn new() -> Queue {
        Queue(VecDeque::new())
    }
    pub fn push(&mut self, msg: u32) {
        if !self.0.contains(&msg) {
            self.0.push_back(msg);
        }
    }
    pub fn pop(&mut self) -> Option<u32> {
        self.0.pop_front()
    }
}

/// The focus state the game sees (1 in focus, 2 out of focus, 3 background): the front end's, but out of
/// focus while a library applet is open over an application in focus.
pub fn seen_focus(front: i32, applets: u32) -> i32 {
    if front == 1 && applets > 0 { 2 } else { front }
}

/// The setting that follows the operation mode; 0 to 2 hold that scale in every mode.
pub const SCALE_FOLLOWS_MODE: i32 = 3;

pub fn graphics_scale(setting: i32, opmode: i32) -> i32 {
    if setting < SCALE_FOLLOWS_MODE { setting } else { i32::from(opmode == 1) }
}

/// The console's language code for a tag as a phone or a player writes it (`fr-FR`, `de_DE`, `zh-Hant-HK`),
/// NUL-padded to the 8 bytes of `nn::settings::LanguageCode`. `Err` carries en-US, for a tag the console
/// has no language for.
pub fn language_code(tag: &str) -> Result<[u8; 8], [u8; 8]> {
    let t: Vec<u8> = tag.bytes().take(31).map(|c| if c == b'_' { b'-' } else { c.to_ascii_lowercase() }).collect();
    let (mut lang, mut script, mut region): (&[u8], &[u8], &[u8]) = (b"", b"", b"");
    // Language, then an optional script (4 letters) and region (2 letters or 3 digits)
    for (part, s) in t.split(|&c| c == b'-').enumerate() {
        match s.len() {
            n if part == 0 => {
                if !(2..=3).contains(&n) {
                    break;
                }
                lang = s;
            }
            4 if script.is_empty() && region.is_empty() => script = s,
            2 | 3 if region.is_empty() => region = s,
            _ => {}
        }
    }
    let code = match lang {
        b"ja" => "ja",
        b"en" if matches!(region, b"" | b"us" | b"ca" | b"ph") => "en-US",
        b"en" => "en-GB",
        b"fr" if region == b"ca" => "fr-CA",
        b"fr" => "fr",
        b"de" => "de",
        b"it" => "it",
        b"es" if matches!(region, b"" | b"es") => "es",
        b"es" => "es-419",
        b"nl" => "nl",
        b"pt" if region == b"br" => "pt-BR",
        b"pt" => "pt",
        b"ru" => "ru",
        b"ko" => "ko",
        b"pl" => "pl",
        b"th" => "th",
        // no console has it, the game knows it
        b"tr" => "tr",
        // The script decides, else the region
        b"zh" if script == b"hant" || (script.is_empty() && matches!(region, b"tw" | b"hk" | b"mo")) => "zh-Hant",
        b"zh" => "zh-Hans",
        _ => "",
    };
    let mut out = [0; 8];
    let name = if code.is_empty() { "en-US" } else { code };
    out[..name.len()].copy_from_slice(name.as_bytes());
    if code.is_empty() { Err(out) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_keep_their_order_and_are_queued_once() {
        let mut q = Queue::new();
        for m in [MSG_OPMODE, MSG_FOCUS, MSG_OPMODE, MSG_PERFMODE, MSG_FOCUS] {
            q.push(m);
        }
        assert_eq!(q.pop(), Some(MSG_OPMODE));
        q.push(MSG_OPMODE);
        assert_eq!([q.pop(), q.pop(), q.pop(), q.pop()], [Some(MSG_FOCUS), Some(MSG_PERFMODE), Some(MSG_OPMODE), None]);
    }

    #[test]
    fn an_applet_takes_the_focus_only_from_an_application_that_has_it() {
        assert_eq!(seen_focus(1, 0), 1);
        assert_eq!(seen_focus(1, 2), 2);
        assert_eq!(seen_focus(3, 1), 3);
    }

    #[test]
    fn the_scale_follows_the_mode_unless_held() {
        assert_eq!(graphics_scale(SCALE_FOLLOWS_MODE, 0), 0);
        assert_eq!(graphics_scale(SCALE_FOLLOWS_MODE, 1), 1);
        assert_eq!(graphics_scale(2, 0), 2);
    }

    #[test]
    fn language_tags() {
        for (tag, code) in [
            ("en-US", "en-US"), ("EN", "en-US"), ("en_AU", "en-GB"), ("fr-FR", "fr"), ("fr_CA", "fr-CA"), ("es-MX", "es-419"),
            ("es-419", "es-419"), ("es", "es"), ("pt-BR", "pt-BR"), ("pt-PT", "pt"), ("zh-TW", "zh-Hant"), ("zh-Hant-CN", "zh-Hant"),
            ("zh-Hans-HK", "zh-Hans"), ("zh", "zh-Hans"), ("ja", "ja"), ("th-TH", "th"), ("tr", "tr"),
        ] {
            let mut want = [0; 8];
            want[..code.len()].copy_from_slice(code.as_bytes());
            assert_eq!(language_code(tag), Ok(want), "{tag}");
        }
        for tag in ["vi-VN", "e", "english", ""] {
            assert_eq!(language_code(tag), Err(*b"en-US\0\0\0"), "{tag}");
        }
    }
}
