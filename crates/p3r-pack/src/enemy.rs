//! The enemy table for the battle panel, made from the player's own game file: three of the game's data
//! assets (cooked with tagged properties, so no class layout is needed) out of its IoStore containers.

use crate::cooked::{Found, Value, data_rows, get, int, open_game, write_whole};
use crate::input::dump::Game;
use crate::input::{Error, Result};
use std::path::Path;

/// Elements of attr[0..9], in order: Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light, Dark.
const ELEMENTS: usize = 10;
/// The host's fight signals in `main`'s data, by build.
const SIGNALS: [(&str, &str, &str); 2] = [("d6c415c3d1ff7149", "seq", "main+0x855c1b4"), ("d6c415c3d1ff7149", "core", "main+0x794d8e0")];
/// The folders of the translated names, and "ja", the game's own text beside them.
const LANGS: [&str; 13] = ["en", "ja", "de", "es", "fr", "it", "pl", "pt", "ru", "tr", "ko", "zh-Hans", "zh-Hant"];

/// One affinity word as a letter: the drain, repel and null flags first, then weak and resist.
fn letter(v: i64) -> char {
    let f = v >> 8;
    if f & 0x04 != 0 {
        'D'
    } else if f & 0x02 != 0 {
        'P'
    } else if f & 0x21 != 0 {
        'N'
    } else if f & 0x08 != 0 {
        'W'
    } else if f & 0x10 != 0 {
        'R'
    } else {
        '-'
    }
}

#[derive(Debug, PartialEq)]
struct Enemy {
    id: usize,
    level: i64,
    max_hp: i64,
    name: String,
    letters: String,
}

/// Each id with a name.
fn table(enemy: &[Value], affinity: &[Value], names: &[Value]) -> Result<Vec<Enemy>> {
    let mut out = Vec::new();
    for (id, n) in names.iter().enumerate() {
        let name = match get(n, "Name") {
            Some(Value::Text(s)) => s.trim(),
            _ => "",
        };
        if name.is_empty() {
            continue;
        }
        let (Some(e), Some(a)) = (enemy.get(id), affinity.get(id)) else { continue };
        let letters = (0..ELEMENTS)
            .map(|k| int(a, &if k == 0 { "attr".to_string() } else { format!("attr[{k}]") }, 0x14).map(letter))
            .collect::<Result<String>>()?;
        out.push(Enemy { id, level: int(e, "level", 0)?, max_hp: int(e, "maxhp", 0)?, name: name.replace(['\t', '\n'], " "), letters });
    }
    Ok(out)
}

fn text(lang: &str, rows: &[Enemy]) -> String {
    let mut out = format!("# enemies v1 {lang}\n");
    for (build, name, place) in SIGNALS {
        out.push_str(&format!("# signal {build} {name} {place}\n"));
    }
    for r in rows {
        out.push_str(&format!("{}\t{}\t{}\t{}\t{}\n", r.id, r.level, r.max_hp, r.name, r.letters));
    }
    out
}

/// The bytes of the three assets.
fn read_assets(game: &Game, lang: &str) -> Result<[Vec<u8>; 3]> {
    let want = [
        "xrd777/Battle/Tables/DatEnemyDataAsset.uasset".to_string(),
        "xrd777/Battle/Tables/DatEnemyAffinityDataAsset.uasset".to_string(),
        match lang {
            "ja" => "Content/xrd777/Blueprints/common/Names/DatEnemyNameDataAsset.uasset".to_string(),
            _ => format!("L10N/{lang}/xrd777/Blueprints/common/Names/DatEnemyNameDataAsset.uasset"),
        },
    ];
    let suffixes = want.clone().map(|w| format!("/{w}").to_lowercase());
    let found = Found::new(game, |path| suffixes.iter().position(|s| path.ends_with(s)))?;
    let (mut out, mut missing): ([Vec<u8>; 3], Vec<&str>) = Default::default();
    for (i, bytes) in out.iter_mut().enumerate() {
        match found.read(&i)? {
            Some(b) => *bytes = b,
            None => missing.push(&want[i]),
        }
    }
    if !missing.is_empty() {
        return Err(Error(format!("enemy table: not in the game file: {}", missing.join(", "))));
    }
    Ok(out)
}

/// Writes `<pack>/enemies.tsv` (a temporary name, then a rename) and returns the number of enemies.
/// `game_file` is the `.nup`; an unknown language is English.
pub fn make(pack: &Path, game_file: &str, language: &str) -> Result<usize> {
    let lang = if LANGS.contains(&language) { language } else { "en" };
    let game = open_game(pack, game_file)?;
    let [enemy, affinity, names] = read_assets(&game, lang)?;
    let rows = table(&data_rows(&enemy)?, &data_rows(&affinity)?, &data_rows(&names)?)?;
    if rows.is_empty() {
        return Err("enemy table: no named enemies read".into());
    }
    let out = pack.join("enemies.tsv");
    write_whole(&out, text(lang, &rows).as_bytes())?;
    crate::report::line(&format!("enemy table: {} enemies → {}", rows.len(), out.display()));
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooked::testing::{Asset, fstring};

    fn assets() -> [Vec<u8>; 3] {
        let mut e = Asset::new();
        let mut row = Vec::new();
        e.tag(&mut row, "level", "IntProperty", 0, &[], &16i32.to_le_bytes());
        e.tag(&mut row, "maxhp", "IntProperty", 0, &[], &214i32.to_le_bytes());
        e.tag(&mut row, "odd", "MapProperty", 0, &[0; 16], &[1, 2, 3]);
        let enemy = e.package(&[Vec::new(), row]);
        let mut a = Asset::new();
        let mut row = Vec::new();
        for (k, v) in [(0, 0x0800u16), (1, 0x1000), (3, 0x0400), (9, 0x8800)] {
            a.tag(&mut row, "attr", "UInt16Property", k, &[], &v.to_le_bytes());
        }
        let affinity = a.package(&[Vec::new(), row]);
        let mut n = Asset::new();
        let mut row = Vec::new();
        let mut value = vec![0; 4];
        value.push(0);
        value.extend([fstring("ns"), fstring("key"), fstring(" Made\tUp ")].concat());
        n.tag(&mut row, "Name", "TextProperty", 0, &[], &value);
        let mut blank = Vec::new();
        n.tag(&mut blank, "Name", "TextProperty", 0, &[], &[0, 0, 0, 0, 0xff, 0, 0, 0, 0]);
        let names = n.package(&[blank, row]);
        [enemy, affinity, names]
    }

    #[test]
    fn made_up_assets_give_the_row() {
        let [e, a, n] = assets();
        let rows = table(&data_rows(&e).unwrap(), &data_rows(&a).unwrap(), &data_rows(&n).unwrap()).unwrap();
        assert_eq!(rows, [Enemy { id: 1, level: 16, max_hp: 214, name: "Made Up".into(), letters: "WR-D-----W".into() }]);
        let out = text("en", &rows);
        assert!(out.starts_with("# enemies v1 en\n# signal d6c415c3d1ff7149 seq main+0x855c1b4\n"));
        assert!(out.ends_with("\n1\t16\t214\tMade Up\tWR-D-----W\n"));
    }

    #[test]
    fn damaged_assets_are_errors_and_never_a_panic() {
        for good in assets() {
            for n in 0..good.len() {
                assert!(data_rows(&good[..n]).map_or(true, |r| r.is_empty()), "{n}");
            }
            for at in 0..good.len() {
                for v in [0xffu8, 0x7f] {
                    let mut b = good.clone();
                    b[at] = v;
                    let _ = data_rows(&b);
                }
            }
        }
    }

    #[test]
    fn affinity_flags_in_their_order() {
        for (v, l) in [(0x14, '-'), (0x0814, 'W'), (0x1000, 'R'), (0x2000, 'N'), (0x0100, 'N'), (0x0200, 'P'), (0x0400, 'D'), (0x0c00, 'D'), (0x8800, 'W')] {
            assert_eq!(letter(v), l, "{v:#x}");
        }
    }
}
