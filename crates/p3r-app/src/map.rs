//! What the second screen's map draws: the pictures, icons and marks of the place the host tells of (`map_*` lines),
//! by the table made from the game file (`p3r-pack`'s `map`). In the map's pixels, as the game places them.

use crate::battle::value;
use crate::wire;
use std::path::Path;

const HEAD: &str = "# map v1";
/// The game's own scale for a floor of rooms.
const FLOOR_SCALE: &str = "0.7";
/// Arrows of the first icon sheet, which turn with the map: outlined and plain. All others stay upright.
const ARROWS: [u32; 2] = [0, 49];
const FIRST_EXPANSION_SHEET: u32 = 2;
const VELVET_SHEET: &str = "10";

/// The word behind the map, as the game's own place cards have them.
fn word(area: &str) -> &'static str {
    match area.get(..3).unwrap_or("") {
        "101" => "SCHOOL",
        "102" | "122" => "BASE",
        "103" | "123" => "MALL",
        "104" | "105" => "STATION",
        "106" => "SHRINE",
        "201" | "202" | "203" | "204" | "205" | "206" | "207" => "TARTARUS",
        "401" | "402" | "403" | "404" | "405" | "406" | "407" | "408" | "409" => "ABYSS",
        _ => "",
    }
}

struct Table<'a>(&'a str);

impl<'a> Table<'a> {
    fn rows(&self, kind: &'static str) -> impl Iterator<Item = Vec<&'a str>> + use<'a> {
        self.0.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(move |f| f.len() == 7 && f[0] == kind)
    }

    /// The game's name of an area in a language, else in English.
    fn name(&self, area: &str, lang: &str) -> Option<&'a str> {
        let all = || self.0.lines().filter_map(|l| l.strip_prefix("name\t")?.strip_prefix(area)?.strip_prefix('\t')?.split_once('\t'));
        [lang, "en"].iter().find_map(|l| all().find(|(of, _)| of == l)).map(|(_, text)| text)
    }

    /// An icon's picture and its edges there; the expansion's sheets lack some, which the game's own have.
    fn sprite(&self, sheet: u32, number: u32) -> Option<Vec<String>> {
        let of = |s: u32| {
            let at = [s.to_string(), number.to_string()];
            self.rows("sprite").find(|f| f[1..3] == at[..]).map(|f| [vec![format!("icons{s}")], f[3..].iter().map(|v| v.to_string()).collect()].concat())
        };
        of(sheet).or_else(|| of(sheet.checked_sub(FIRST_EXPANSION_SHEET)?))
    }

    /// `icon TAB picture TAB its four edges TAB x TAB y TAB angle TAB turns with the map`.
    fn icon(&self, out: &mut Vec<String>, sheet: u32, number: u32, at: [f32; 2], angle: &str) {
        let Some(sprite) = self.sprite(sheet, number) else { return };
        let turns = sheet % FIRST_EXPANSION_SHEET == 0 && ARROWS.contains(&number);
        let end = [at[0].to_string(), at[1].to_string(), angle.to_string(), i32::from(turns).to_string()];
        let all: Vec<&str> = ["icon"].into_iter().chain(sprite.iter().chain(&end).map(String::as_str)).collect();
        out.push(wire::record(&all));
    }
}

fn head(title: &str, sub: &str, scale: &str, angle: &str, word: &str) -> String {
    wire::record(&["map", title, sub, scale, angle, word])
}

fn number(s: &str) -> f32 {
    s.parse().ok().filter(|v: &f32| v.is_finite()).unwrap_or(0.0)
}

fn picture(out: &mut Vec<String>, folder: &Path, file: &str, x: &str, y: &str, angle: &str) {
    if folder.join(format!("{file}.png")).is_file() {
        out.push(wire::record(&["pic", file, x, y, angle]));
    }
}

/// An area with a picture of its own.
fn area(t: &Table, folder: &Path, area: &str, lang: &str, velvet: bool) -> Option<Vec<String>> {
    let row = t.rows("area").find(|f| f[1] == area && f[4] != "1")?;
    let (scale, angle, x, y) = (row[2], row[3], row[5], row[6]);
    let mut out = vec![head(t.name(area, lang).unwrap_or(""), "", scale, angle, word(area))];
    picture(&mut out, folder, area, x, y, "0");
    if out.len() == 1 {
        return None;
    }
    for f in t.rows("icon").filter(|f| f[1] == area) {
        // the icons are placed from the picture's middle
        let at = [number(f[4]) + number(x), number(f[5]) + number(y)];
        if f[2] == VELVET_SHEET {
            if velvet {
                out.push(wire::record(&["door", &at[0].to_string(), &at[1].to_string()]));
            }
        } else if let (Ok(sheet), Ok(number)) = (f[2].parse(), f[3].parse()) {
            t.icon(&mut out, sheet, number, at, f[6]);
        }
    }
    Some(out)
}

/// A floor made of rooms: each room's picture, its walled-up ways, then the marks.
fn floor(t: &Table, folder: &Path, here: &str, which: &str, rooms: &str, marks: &str) -> Option<Vec<String>> {
    let f: Vec<&str> = which.split(',').collect();
    let &[tower, block] = &f[..] else { return None };
    let block: u32 = block.parse().ok()?;
    let expansion = tower == "a";
    let storey = here.split('_').nth(1).unwrap_or("");
    let mut out = vec![head(&format!("{storey}F"), "", FLOOR_SCALE, "0", if expansion { "ABYSS" } else { "TARTARUS" })];
    for r in rooms.split(';') {
        let f: Vec<&str> = r.split(',').collect();
        let [kind, variant, x, y, angle, walls @ ..] = &f[..] else { continue };
        let (Ok(kind), Ok(variant)) = (kind.parse::<u32>(), variant.parse::<u32>()) else { continue };
        picture(&mut out, folder, &format!("{tower}{block:02}_{kind:02}_{variant:02}"), x, y, angle);
        for w in walls {
            picture(&mut out, folder, &format!("{tower}{block:02}_wall"), x, y, w);
        }
    }
    for m in marks.split(';') {
        let f: Vec<&str> = m.split(',').collect();
        let [sprite, x, y] = f[..] else { continue };
        let Ok(sprite) = sprite.parse::<u32>() else { continue };
        let (sheet, sprite) = if sprite >= 100 { (0, sprite - 100) } else { (1, sprite) };
        t.icon(&mut out, sheet + if expansion { FIRST_EXPANSION_SHEET } else { 0 }, sprite, [number(x), number(y)], "0");
    }
    Some(out)
}

/// Whether the map has been made from the game file, by this version.
pub fn made(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join("map.tsv")).is_ok_and(|t| t.lines().next() == Some(HEAD))
}

/// What to draw, a record a line: `map TAB title TAB second title TAB scale TAB angle TAB word behind it`, then `pic`, `icon` and `door`.
/// Or one record: `make`, the map has not been made from the game file; `none TAB title TAB word`, this place has none.
/// `lang`: the names' language.
pub fn scene(folder: &Path, place: &str, lang: &str) -> String {
    let text = std::fs::read_to_string(folder.join("map.tsv")).unwrap_or_default();
    if !text.lines().next().is_some_and(|l| l == HEAD) {
        return "make".into();
    }
    let t = Table(&text);
    let of = |key: &str| value(place, key).unwrap_or("");
    let here = of("map_area");
    let made = match of("map_floor") {
        "" => area(&t, folder, here, lang, of("map_velvet") == "1"),
        f => floor(&t, folder, here, f, of("map_rooms"), of("map_marks")),
    };
    made.map_or_else(|| wire::record(&["none", t.name(here, lang).unwrap_or(""), word(here)]), |l| l.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "# map v1\nsprite\t0\t44\t1\t2\t3\t4\nsprite\t0\t20\t5\t6\t7\t8\nsprite\t1\t13\t9\t10\t11\t12\n\
        area\t101_101_000\t0.7\t0\t0\t130\t0\narea\t201_102_000\t1\t0\t1\t0\t0\narea\t103_101_001\t0.7\t-90\t0\t0\t0\n\
        icon\t101_101_000\t0\t20\t-131\t-170\t0\nicon\t101_101_000\t0\t44\t1\t2\t180\nicon\t101_101_000\t0\t9\t1\t2\t0\nicon\t103_101_001\t10\t4\t64\t-146\t0\n\
        name\t101_101_000\ten\tSchool\nname\t101_101_000\tde\tSchule\n";

    fn folder(name: &str) -> std::path::PathBuf {
        let f = std::env::temp_dir().join(format!("p3r-map-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("map.tsv"), TABLE).unwrap();
        for p in ["101_101_000", "103_101_001", "t02_06_10", "t02_wall"] {
            std::fs::write(f.join(format!("{p}.png")), "").unwrap();
        }
        f
    }

    #[test]
    fn an_area_has_its_picture_and_icons() {
        let f = folder("area");
        assert!(made(&f));
        assert_eq!(
            scene(&f, "map_area=101_101_000\n", "de"),
            "map\tSchule\t\t0.7\t0\tSCHOOL\npic\t101_101_000\t130\t0\t0\nicon\ticons0\t5\t6\t7\t8\t-1\t-170\t0\t0\nicon\ticons0\t1\t2\t3\t4\t131\t2\t180\t0"
        );
        assert!(scene(&f, "map_area=101_101_000\n", "ko").starts_with("map\tSchool\t"));
        assert!(!scene(&f, "map_area=103_101_001\n", "en").contains("door"));
        assert!(scene(&f, "map_area=103_101_001\nmap_velvet=1\n", "en").ends_with("\ndoor\t64\t-146"));
        // one the game shows no map in, and one that is not in the table
        assert_eq!(scene(&f, "map_area=201_102_000\n", "en"), "none\t\tTARTARUS");
        assert_eq!(scene(&f, "map_area=999_101_000\n", "en"), "none\t\t");
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn a_floor_is_put_together_from_its_rooms() {
        let f = folder("floor");
        let place = "map_area=299_45_045\nmap_floor=t,2\nmap_rooms=6,10,65.0,-130.0,90.0,180.0;9,9,0,0,0;bad;\nmap_marks=13,1.5,2.0;144,3.0,4.0;99,0,0;\n";
        assert_eq!(
            scene(&f, place, "en"),
            "map\t45F\t\t0.7\t0\tTARTARUS\npic\tt02_06_10\t65.0\t-130.0\t90.0\npic\tt02_wall\t65.0\t-130.0\t180.0\n\
            icon\ticons1\t9\t10\t11\t12\t1.5\t2\t0\t0\nicon\ticons0\t1\t2\t3\t4\t3\t4\t0\t0"
        );
        // the expansion's tower: its own pictures, and the game's icon where its sheet has none
        let other = scene(&f, &place.replace("=t,2", "=a,2"), "en");
        assert!(other.starts_with("map\t45F\t\t0.7\t0\tABYSS\nicon\ticons1\t"), "{other}");
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn without_a_table_of_this_version_it_is_made() {
        let f = folder("make");
        std::fs::write(f.join("map.tsv"), TABLE.replace("v1", "v0")).unwrap();
        assert_eq!((scene(&f, "map_area=101_101_000\n", "en"), made(&f)), ("make".into(), false));
        std::fs::remove_dir_all(&f).unwrap();
        assert_eq!(scene(&f, "", "en"), "make");
    }
}
