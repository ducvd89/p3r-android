//! The system's shared fonts (`nn::pl`). The host has none of the console's, so each type is served a
//! TrueType file that stands in: the player's (`DM_SHARED_FONT`, `DM_SHARED_FONT_EXT`), one of
//! `DM_FONT_DIR`, or one of the phone's. The game's own text uses its own fonts; these are for system
//! names and button icons.

#[cfg(target_os = "android")]
mod guest;

use crate::env;
use std::sync::Mutex;

/// Whether the file is a single TrueType font the SDK's engine can be handed: not a collection, not CFF
/// outlines, its table directory and tables inside the file, and the tables a renderer needs. `Err` says why
/// not.
pub fn check(font: &[u8]) -> Result<(), &'static str> {
    if font.len() < 12 {
        return Err("shorter than an sfnt header");
    }
    match &font[..4] {
        b"ttcf" => return Err("a font collection (.ttc)"),
        b"OTTO" => return Err("CFF outlines (OpenType, not TrueType)"),
        b"\0\x01\0\0" | b"true" => {}
        _ => return Err("not an sfnt font"),
    }
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let Some(directory) = font.get(12..12 + 16 * tables).filter(|d| !d.is_empty()) else {
        return Err("table directory outside the file");
    };
    let mut seen = 0;
    for record in directory.chunks_exact(16) {
        let word = |at: usize| u64::from(u32::from_be_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]]));
        if word(8) + word(12) > font.len() as u64 {
            return Err("a table lies outside the file");
        }
        if let Some(j) = [b"head", b"cmap", b"glyf", b"loca", b"maxp"].iter().position(|t| record[..4] == t[..]) {
            seen |= 1 << j;
        }
    }
    if seen == 31 { Ok(()) } else { Err("no TrueType outlines (head, cmap, glyf, loca, maxp)") }
}

/// A variable font: a renderer without variation support may still not draw its default instance.
fn variable(font: &[u8]) -> bool {
    let tables = font.get(4..6).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    font.len() >= 12 && font[12..].chunks(16).take(tables).any(|r| r.starts_with(b"fvar"))
}

/// The console's types: 0 standard, 1 and 2 Simplified Chinese and its extension, 3 Traditional Chinese,
/// 4 Korean, 5 the Nintendo extension (button icons).
pub const TYPES: usize = 6;
const NAMES: [&str; TYPES] = ["standard", "ChineseSimplified", "ExtChineseSimplified", "ChineseTraditional", "Korean", "NintendoExtension"];
/// The file of each type in `DM_FONT_DIR`.
const FILES: [&str; TYPES] = ["standard.ttf", "cjk_sc.ttf", "cjk_sc.ttf", "cjk_tc.ttf", "cjk_kr.ttf", "nintendo_ext.ttf"];

macro_rules! phone {
    ($($f:literal)+) => { &[$(concat!("/system/fonts/", $f, ".ttf")),+] };
}
/// The phone's own plain TrueType fonts, tried last as they differ per phone (the stock Noto Sans CJK is a
/// CFF collection and cannot be used).
const PHONE: [&[&str]; TYPES] = {
    let chinese_s: &[&str] = phone!("NotoSansSC-Regular" "NotoSansHans-Regular" "DroidSansFallbackFull" "DroidSansFallback");
    [
        phone!("RobotoStatic-Regular" "Roboto-Regular"),
        chinese_s,
        chinese_s,
        phone!("NotoSansTC-Regular" "NotoSansHant-Regular" "DroidSansFallbackFull" "DroidSansFallback"),
        phone!("NotoSansKR-Regular" "NotoSansKorean-Regular" "DroidSansFallbackFull" "DroidSansFallback"),
        &[],
    ]
};

#[derive(Clone)]
pub struct Font {
    /// The TTF, kept for the life of the process: the game holds its address.
    pub data: &'static [u8],
    path: String,
}

fn load(path: &str, checked: bool, what: &str) -> Option<Font> {
    let data = std::fs::read(path).ok()?;
    if checked {
        if let Err(why) = check(&data) {
            log!("shared font ({what}): {path} not used: {why}");
            return None;
        }
    }
    Some(Font { data: data.leak(), path: path.to_owned() })
}

/// The first of: the player's choice (`variable_name`, not checked), `DM_FONT_DIR`'s file, the phone's.
fn first(variable_name: Option<&str>, file: &str, phone: &[&str]) -> Option<Font> {
    let chosen = variable_name.and_then(env::non_empty).map(|p| (p, false));
    let bundled = env::non_empty("DM_FONT_DIR").map(|d| (format!("{d}/{file}"), true));
    let found = chosen.into_iter().chain(bundled).chain(phone.iter().map(|&p| (p.to_owned(), true))).find_map(|(p, checked)| load(&p, checked, file))?;
    let note = if variable(found.data) { "; a variable font" } else { "" };
    log!("shared font ({file}): {} ({} bytes{note})", found.path, found.data.len());
    Some(found)
}

/// Chinese and Korean with `DM_SHARED_FONT` set: that font only has the characters Japanese shares, so the
/// firmware's fonts for these types, when they lie beside it, come first.
fn beside_the_standard(kind: usize) -> Option<Font> {
    let standard = env::non_empty("DM_SHARED_FONT")?;
    let folder = &standard[..standard.rfind('/')?];
    let files: &[&str] = if kind == 2 { &["cjk_sc_ext.ttf", "cjk_sc.ttf"] } else { std::slice::from_ref(&FILES[kind]) };
    files.iter().find_map(|f| load(&format!("{folder}/{f}"), true, f))
}

/// What each type is served, resolved at its first query.
pub struct Fonts([Option<Option<Font>>; TYPES]);

impl Fonts {
    pub const fn new() -> Fonts {
        Fonts([const { None }; TYPES])
    }

    /// The font of a type; a type the console does not have gets the standard one.
    pub fn get(&mut self, kind: usize) -> Option<Font> {
        let kind = if kind < TYPES { kind } else { 0 };
        if let Some(f) = &self.0[kind] {
            return f.clone();
        }
        let own = match kind {
            0 => first(Some("DM_SHARED_FONT"), FILES[0], PHONE[0]),
            5 => first(Some("DM_SHARED_FONT_EXT"), FILES[5], PHONE[5]),
            _ => {
                let own = env::non_empty("DM_SHARED_FONT").is_none().then(|| first(None, FILES[kind], PHONE[kind])).flatten();
                own.or_else(|| beside_the_standard(kind))
            }
        };
        let fallback = own.is_none() && kind != 0;
        let font = match own {
            // Types that resolved to one file share one copy
            Some(f) => Some(self.0[..kind].iter().flatten().flatten().find(|e| e.path == f.path).cloned().unwrap_or(f)),
            None if fallback => self.get(0),
            None => None,
        };
        let name = NAMES[kind];
        match &font {
            Some(f) => {
                let note = if fallback { " (the standard font: nothing of its own was found)" } else { "" };
                log!("shared font type {kind} ({name}): {}, {} bytes{note}", f.path, f.data.len());
            }
            None => log!("shared font type {kind} ({name}): none"),
        }
        if kind == 0 && font.is_none() {
            log!("[RED] cannot open a usable standard shared font (point DM_SHARED_FONT or DM_FONT_DIR/standard.ttf at a TrueType font)");
        }
        if kind == 5 && fallback {
            log!("[YELLOW] Nintendo extended shared font missing (nintendo_ext.ttf): button icons will be drawn as the notdef box");
        }
        self.0[kind] = Some(font.clone());
        font
    }
}

pub static FONTS: Mutex<Fonts> = Mutex::new(Fonts::new());

#[cfg(test)]
mod tests {
    use super::*;

    /// An sfnt with the given tables, each empty.
    fn sfnt(tables: &[&[u8; 4]]) -> Vec<u8> {
        let mut f = vec![0, 1, 0, 0];
        f.extend((tables.len() as u16).to_be_bytes());
        f.resize(12, 0);
        for t in tables {
            f.extend_from_slice(*t);
            f.extend([0; 12]);
        }
        f
    }

    #[test]
    fn which_files_are_usable() {
        let good = sfnt(&[b"head", b"cmap", b"glyf", b"loca", b"maxp"]);
        assert_eq!(check(&good), Ok(()));
        assert!(!variable(&good));
        assert!(variable(&sfnt(&[b"head", b"fvar"])));
        assert_eq!(check(&good[..11]), Err("shorter than an sfnt header"));
        assert_eq!(check(&good[..40]), Err("table directory outside the file"));
        assert_eq!(check(b"ttcf00000000"), Err("a font collection (.ttc)"));
        assert_eq!(check(b"OTTO00000000"), Err("CFF outlines (OpenType, not TrueType)"));
        assert_eq!(check(&sfnt(&[])), Err("table directory outside the file"));
        assert_eq!(check(&sfnt(&[b"head"])), Err("no TrueType outlines (head, cmap, glyf, loca, maxp)"));
        let mut long = good.clone();
        long[12 + 15] = 200;
        assert_eq!(check(&long), Err("a table lies outside the file"));
    }
}
