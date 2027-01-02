//! The second screen's map, made from the player's own game file: the minimap's pictures as PNGs and a table of
//! how they are placed, in `<pack>/map/`. Pictures are in the map's pixels, as the game draws them: 0.065 a world unit.

use crate::cooked::{Found, Value, data_rows, get, open_game, properties, table_rows, write_whole};
use crate::input::Result;
use crate::translation::Translation;
use crate::{bc7, png};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// The table's first line; the app has another version made again.
const HEAD: &str = "# map v1";
/// The game's area without a row of its own, and the scale it gives all those.
const EVERY_AREA: &str = "999_999_001";
const WORLD: f32 = 0.065;
/// The icon sheets: two of the game's, then the expansion's two.
const SHEETS: usize = 4;

#[derive(Debug, PartialEq, Eq, Hash, Clone, PartialOrd, Ord)]
enum Asset {
    /// A picture by the name it gets.
    Picture(String),
    Sprites(usize),
    /// An area's icons, and whether the expansion draws them.
    Icons(String, bool),
    /// By story: the game's own, the expansion's.
    Info(bool),
    /// The fields' binary tables, which number each area's name; the names in a language.
    Fields(bool),
    Names(String, bool),
    Offset(bool),
}

/// The expansion's areas: its dorm and mall, and all from 400.
fn of_expansion(area: &str) -> bool {
    ["122_", "123_", "4"].iter().any(|a| area.starts_with(a))
}

fn numbers(s: &str, n: usize) -> bool {
    s.split('_').count() == n && s.split('_').all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
}

/// What a file is to the map, by its path in lower case.
fn wanted(path: &str) -> Option<Asset> {
    if let Some(at) = path.strip_suffix("/field/data/datatable/texts/dt_fldplacename.uasset") {
        let (root, expansion) = at.strip_suffix("/xrd777").map(|a| (a, false)).or_else(|| Some((at.strip_suffix("/astrea")?, true)))?;
        return Some(Asset::Names(root.rsplit_once("/l10n/").map_or("ja", |(_, lang)| lang).to_string(), expansion));
    }
    if path.contains("/l10n/") {
        return None;
    }
    let (folder, file) = path.strip_suffix(".uasset")?.rsplit_once('/')?;
    let expansion = folder.contains("/astrea/");
    if file == "af_fldbinarydata" {
        return Some(Asset::Fields(expansion));
    }
    let (_, place) = folder.rsplit_once("/ui/")?;
    match place.split('/').collect::<Vec<_>>()[..] {
        ["minimap", "bg", "tartarus", _] => {
            let part = file.strip_prefix("t_bp_dpart_")?;
            (numbers(part, 3) || part.strip_suffix("_wall").is_some_and(|b| numbers(b, 1))).then(|| Asset::Picture(format!("t{part}")))
        }
        ["minimap", "bg", "abyssoftime", block] => {
            let (part, block) = (file.strip_prefix("t_bp_dpart_")?, block.parse::<u32>().ok()?);
            (numbers(part, 2) || part == "wall").then(|| Asset::Picture(format!("a{block:02}_{part}")))
        }
        ["minimap", "bg", _] => {
            let area = file.strip_prefix("t_ui_minimap_f")?.strip_suffix("_bg")?;
            numbers(area, 3).then(|| Asset::Picture(area.to_string()))
        }
        ["minimap"] => {
            let sheet = |n: &str| ["00", "01"].iter().position(|&s| s == n).map(|i| i + 2 * usize::from(expansion));
            match file.strip_prefix("t_ui_minimap_icon_") {
                Some(n) => sheet(n.strip_suffix("_texture")?).map(|i| Asset::Picture(format!("icons{i}"))),
                None => sheet(file.strip_prefix("spr_ui_minimap_icon_")?).map(Asset::Sprites),
            }
        }
        ["tables", "minimap"] => match file {
            "minimapinfodataasset" => Some(Asset::Info(expansion)),
            "minimapoffsetdataasset" => Some(Asset::Offset(expansion)),
            _ => None,
        },
        ["tables", "minimapicon"] => file.strip_prefix("datminimapicon_").filter(|a| numbers(a, 3)).map(|a| Asset::Icons(a.to_string(), expansion)),
        _ => None,
    }
}

/// A cooked picture of one BC7 level kept in the file: width, height and its blocks. The few others are single
/// texels, for rooms without a picture.
fn blocks(d: &[u8]) -> Option<(usize, usize, &[u8])> {
    const FORMAT: &[u8] = b"PF_BC7\0";
    let word = |at: usize| Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?) as usize);
    // the name is in the name map too, with no zero behind it
    let at = d.windows(FORMAT.len()).rposition(|w| w == FORMAT).filter(|&a| a >= 16)?;
    let (w, h) = (word(at - 16)?, word(at - 12)?);
    let (levels, size) = (word(at + 11)?, word(at + 23)?);
    let data = d.get(at + 39..(at + 39).checked_add(size)?)?;
    (levels == 1 && (4..=4096).contains(&w) && (4..=4096).contains(&h) && size == w * h).then_some((w, h, data))
}

fn float(row: &Value, name: &str) -> f32 {
    match get(row, name) {
        Some(Value::Float(v)) => *v,
        Some(Value::Int(v)) => *v as f32,
        _ => 0.0,
    }
}

fn string<'a>(row: &'a Value, name: &str) -> &'a str {
    match get(row, name) {
        Some(Value::Text(s)) => s.trim(),
        _ => "",
    }
}

/// `sprite TAB sheet TAB number TAB left TAB top TAB right TAB bottom`, in the sheet's pixels.
fn sprites(out: &mut String, sheet: usize, asset: &Value, (w, h): (usize, usize)) {
    let Some(Value::Array(maps)) = get(asset, "SprDatas") else { return };
    let Some(Value::Array(rows)) = maps.first().and_then(|m| get(m, "SprDatas")) else { return };
    for (i, r) in rows.iter().enumerate() {
        let edge = |name: &str, size: usize| (float(r, name) * size as f32).round() as i64;
        let [l, t, r, b] = [edge("U0", w), edge("V0", h), edge("U1", w), edge("V1", h)];
        if l >= 0 && t >= 0 && l < r && t < b && r <= w as i64 && b <= h as i64 {
            let _ = writeln!(out, "sprite\t{sheet}\t{i}\t{l}\t{t}\t{r}\t{b}");
        }
    }
}

/// `icon TAB area TAB sheet TAB number TAB x TAB y TAB angle`, from the middle of the area's picture. What a mission
/// shows for a while (a flag of the game's) is left out; the Velvet Room's door is of sheet 10.
fn icons(out: &mut String, area: &str, expansion: bool, rows: &[Value]) {
    for r in rows {
        let (sheet, number) = (float(r, "SprType") as i64, float(r, "SprNo") as i64);
        if sheet != 1 || string(r, "VisibleFlag").is_empty() {
            let sheet = if sheet < 2 { sheet + 2 * i64::from(expansion) } else { sheet };
            let _ = writeln!(out, "icon\t{area}\t{sheet}\t{number}\t{}\t{}\t{}", float(r, "X"), float(r, "Y"), float(r, "DegreeAngle"));
        }
    }
}

/// `area TAB area TAB scale TAB angle TAB hidden TAB x TAB y`: the picture's middle, in the map's pixels.
fn areas<'a>(out: &mut String, pictures: impl Iterator<Item = &'a str>, info: &[Value], offset: &[Value]) {
    fn of<'r>(rows: &'r [Value], area: &str) -> Option<&'r Value> {
        rows.iter().find(|r| string(r, "FieldID") == area)
    }
    let every = of(info, EVERY_AREA).map_or(0.7, |r| float(r, "Scale"));
    for area in pictures {
        let i = of(info, area);
        let scale = i.map(|r| float(r, "Scale")).filter(|&s| s > 0.0).unwrap_or(every);
        let angle = i.map_or(0.0, |r| float(r, "DegreeAngle"));
        let hidden = i.is_some_and(|r| matches!(get(r, "Hide"), Some(Value::Int(1))));
        let at = |name: &str| (of(offset, area).map_or(0.0, |r| float(r, name)) * WORLD + 0.5).floor();
        let _ = writeln!(out, "area\t{area}\t{scale}\t{angle}\t{}\t{}\t{}", i32::from(hidden), at("OffsetX"), at("OffsetY"));
    }
}

/// The number of each area's name, from the table of them among the fields' binary ones.
fn name_numbers(d: &[u8]) -> BTreeMap<String, u16> {
    const FILE: &[u8] = b"FldPlaceNameTable.fbd";
    const ROW: usize = 54;
    let word = |at: usize| d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut out = BTreeMap::new();
    // the file's name fills 32 bytes; its size and the number of rows follow
    let Some(at) = d.windows(FILE.len()).position(|w| w == FILE).map(|a| a + 36) else { return out };
    for row in 0..usize::from(word(at).unwrap_or(0)) {
        let at = at + 2 + row * ROW;
        let (Some(n), Some(a), Some(b), Some(c)) = (word(at), word(at + 2), word(at + 4), word(at + 6)) else { break };
        out.entry(format!("{a}_{b}_{c:03}")).or_insert(n);
    }
    out
}

/// `name TAB area TAB language TAB text`, for areas with a picture.
fn place_names<'a>(out: &mut String, areas: impl Iterator<Item = &'a str>, numbers: &BTreeMap<String, u16>, lang: &str, rows: &[(String, Value)]) {
    // as the game spells its languages' folders
    let lang = lang.replace("-hans", "-Hans").replace("-hant", "-Hant");
    for area in areas {
        // a part without a name of its own has its area's first
        let first = || area.rsplit_once('_').and_then(|(whole, _)| numbers.range(format!("{whole}_")..).next().filter(|(k, _)| k.starts_with(whole)));
        let row = numbers.get(area).or_else(|| first().map(|(_, n)| n)).map(|n| format!("FLD_SCND_{n:03}"));
        let text = row.and_then(|r| rows.iter().find(|(n, _)| *n == r)).and_then(|(_, v)| match v {
            Value::Struct(fields) => fields.iter().find_map(|(_, v)| if let Value::Text(s) = v { Some(s.trim()) } else { None }),
            _ => None,
        });
        if let Some(t) = text.filter(|t| !t.is_empty() && !t.contains(['\t', '\n', '\r'])) {
            let _ = writeln!(out, "name\t{area}\t{lang}\t{t}");
        }
    }
}

/// The translations the app carries, by their files' names (`vi.bin`). One that cannot be read costs only its names.
fn translations(folder: &Path) -> Vec<(String, Translation)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|f| f.path());
    files.filter(|f| f.extension().is_some_and(|e| e == "bin")).filter_map(|f| Some((f.file_stem()?.to_str()?.to_string(), Translation::open(&std::fs::read(&f).ok()?).ok()?))).collect()
}

/// Writes `<pack>/map/`, its table last, and returns the number of pictures. `others`: the folder of translations.
pub fn make(pack: &Path, game_file: &str, others: Option<&Path>) -> Result<usize> {
    let game = open_game(pack, game_file)?;
    let found = Found::new(&game, wanted)?;
    let folder = pack.join("map");
    std::fs::create_dir_all(&folder)?;
    let table = folder.join("map.tsv");
    let mut all: Vec<&Asset> = found.keys().collect();
    all.sort();
    let names: Vec<&str> = all.iter().filter_map(|a| if let Asset::Picture(n) = a { Some(n.as_str()) } else { None }).collect();
    if names.is_empty() {
        return Err("map: no map pictures in the game file".into());
    }
    let mut sizes = BTreeMap::new();
    for (i, name) in names.iter().enumerate() {
        crate::report::checkpoint()?;
        crate::report::progress(i as u64, names.len() as u64, None);
        let d = found.read(&Asset::Picture(name.to_string()))?.unwrap_or_default();
        let made = blocks(&d).and_then(|(w, h, b)| Some((w, h, png::encode(w, h, &bc7::picture(w, h, b)?)?)));
        let Some((w, h, file)) = made else { continue };
        write_whole(&folder.join(format!("{name}.png")), &file)?;
        sizes.insert(*name, (w, h));
    }
    let rows = |a: &Asset| -> Result<Vec<Value>> { found.read(a)?.map_or(Ok(Vec::new()), |d| data_rows(&d)) };
    let mut out = format!("{HEAD}\n");
    for sheet in 0..SHEETS {
        if let (Some(d), Some(size)) = (found.read(&Asset::Sprites(sheet))?, sizes.get(format!("icons{sheet}").as_str())) {
            sprites(&mut out, sheet, &properties(&d)?, *size);
        }
    }
    let (mut info, mut offset) = (rows(&Asset::Info(false))?, rows(&Asset::Offset(false))?);
    info.extend(rows(&Asset::Info(true))?);
    offset.extend(rows(&Asset::Offset(true))?);
    let with_picture: Vec<&str> = sizes.keys().copied().filter(|n| n.starts_with(|c: char| c.is_ascii_digit())).collect();
    areas(&mut out, with_picture.iter().copied(), &info, &offset);
    let numbers = [false, true].map(|expansion| found.read(&Asset::Fields(expansion)));
    let numbers = numbers.into_iter().map(|d| Ok(d?.map(|d| name_numbers(&d)).unwrap_or_default())).collect::<Result<Vec<_>>>()?;
    let others = others.map(translations).unwrap_or_default();
    for a in &all {
        let Asset::Names(lang, expansion) = a else { continue };
        let Some(d) = found.read(a)? else { continue };
        let mut add = |lang: &str, d: &[u8]| -> Result<()> {
            let here = with_picture.iter().copied().filter(|a| of_expansion(a) == *expansion);
            place_names(&mut out, here, &numbers[usize::from(*expansion)], lang, &table_rows(d)?);
            Ok(())
        };
        add(lang, &d)?;
        for (code, t) in others.iter().filter(|(_, t)| t.language.eq_ignore_ascii_case(lang)) {
            if let Some(d) = found.chunk(a).and_then(|c| t.package(c, &d)) {
                add(code, &d)?;
            }
        }
    }
    for a in &all {
        if let Asset::Icons(area, expansion) = a {
            icons(&mut out, area, *expansion, &rows(a)?);
        }
    }
    write_whole(&table, out.as_bytes())?;
    crate::report::line(&format!("map: {} pictures → {}", sizes.len(), folder.display()));
    Ok(sizes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooked::testing::{Asset as Made, fstring};

    #[test]
    fn files_of_the_map_by_their_paths() {
        let picture = |s: &str| Some(Asset::Picture(s.into()));
        for (path, want) in [
            ("ui/minimap/bg/f101/t_ui_minimap_f101_102_001_bg.uasset", picture("101_102_001")),
            ("ui/minimap/bg/f101/t_ui_minimap_f101_102_bg.uasset", None),
            ("ui/minimap/bg/tartarus/02/t_bp_dpart_02_06_10.uasset", picture("t02_06_10")),
            ("ui/minimap/bg/tartarus/02/t_bp_dpart_02_wall.uasset", picture("t02_wall")),
            ("ui/minimap/bg/tartarus/partblank/t_partblank.uasset", None),
            ("ui/minimap/bg/abyssoftime/3/t_bp_dpart_02_30.uasset", picture("a03_02_30")),
            ("ui/minimap/bg/abyssoftime/3/t_bp_dpart_wall.uasset", picture("a03_wall")),
            ("ui/minimap/t_ui_minimap_icon_01_texture.uasset", picture("icons1")),
            ("ui/minimap/spr_ui_minimap_icon_00.uasset", Some(Asset::Sprites(0))),
            ("ui/tables/minimapicon/datminimapicon_103_101_001.uasset", Some(Asset::Icons("103_101_001".into(), false))),
            ("ui/tables/minimap/minimapinfodataasset.uasset", Some(Asset::Info(false))),
            ("ui/tables/minimap/other.uasset", None),
            ("field/data/dataasset/af_fldbinarydata.uasset", Some(Asset::Fields(false))),
            ("field/data/datatable/texts/dt_fldplacename.uasset", Some(Asset::Names("ja".into(), false))),
        ] {
            assert_eq!(wanted(&format!("xrd777/content/xrd777/{path}")), want, "{path}");
        }
        assert_eq!(wanted("xrd777/content/astrea/ui/tables/minimap/minimapoffsetdataasset.uasset"), Some(Asset::Offset(true)));
        assert_eq!(wanted("xrd777/content/astrea/ui/minimap/t_ui_minimap_icon_01_texture.uasset"), picture("icons3"));
        assert_eq!(wanted("xrd777/content/xrd777/ui/minimap/t_ui_minimap_icon_02_texture.uasset"), None);
        assert_eq!(wanted("xrd777/content/l10n/zh-hans/astrea/field/data/datatable/texts/dt_fldplacename.uasset"), Some(Asset::Names("zh-hans".into(), true)));
        assert_eq!(wanted("xrd777/content/l10n/ko/xrd777/ui/minimap/spr_ui_minimap_icon_00.uasset"), None);
    }

    #[test]
    fn a_picture_s_blocks_are_found() {
        let mut d = b"names PF_BC7 more".to_vec();
        for v in [8u32, 4, 1, 7] {
            d.extend(v.to_le_bytes());
        }
        d.extend(b"PF_BC7\0");
        for v in [0u32, 1, 1, 0x48, 32] {
            d.extend(v.to_le_bytes());
        }
        d.extend([0; 12]);
        d.extend(1..=32);
        let data: Vec<u8> = (1..=32).collect();
        assert_eq!(blocks(&d), Some((8, 4, &data[..])));
        for n in 0..d.len() {
            assert!(blocks(&d[..n]).is_none(), "{n}");
        }
    }

    #[test]
    fn area_names_by_number() {
        let mut d = b"xxFldPlaceNameTable.fbd".to_vec();
        d.resize(2 + 36, 0);
        d.extend(2u16.to_le_bytes());
        for row in [[9u16, 102, 102, 1], [2, 101, 102, 1]] {
            d.extend(row.iter().flat_map(|v| v.to_le_bytes()));
            d.extend([b' '; 46]);
        }
        let numbers = name_numbers(&d);
        assert_eq!((numbers.len(), numbers["102_102_001"], numbers["101_102_001"]), (2, 9, 2));
        assert_eq!(name_numbers(&d[..d.len() - 50]).len(), 1);
        assert!(name_numbers(b"").is_empty());

        let text = |s: &str| Value::Struct(vec![("Text".into(), Value::Text(s.into()))]);
        let rows = [("FLD_SCND_009".to_string(), text("Lounge")), ("FLD_SCND_002".to_string(), text(""))];
        let mut out = String::new();
        place_names(&mut out, ["101_102_001", "102_102_001", "102_102_004", "103_101_001"].into_iter(), &numbers, "zh-hans", &rows);
        assert_eq!(out, "name\t102_102_001\tzh-Hans\tLounge\nname\t102_102_004\tzh-Hans\tLounge\n");
    }

    fn rows(of: &[&[(&str, f32, &str)]]) -> Vec<Value> {
        let mut a = Made::new();
        let made: Vec<Vec<u8>> = of
            .iter()
            .map(|row| {
                let mut out = Vec::new();
                for (name, number, text) in *row {
                    if text.is_empty() {
                        a.tag(&mut out, name, "FloatProperty", 0, &[], &number.to_le_bytes());
                    } else {
                        a.tag(&mut out, name, "StrProperty", 0, &[], &fstring(text));
                    }
                }
                out
            })
            .collect();
        data_rows(&a.package(&made)).unwrap()
    }

    #[test]
    fn the_table_s_rows() {
        let info = rows(&[&[("FieldID", 0., "999_999_001"), ("Scale", 0.7, "")], &[("FieldID", 0., "102_101_000"), ("Scale", 1.3, ""), ("DegreeAngle", -90., "")]]);
        let offset = rows(&[&[("FieldID", 0., "101_101_000"), ("OffsetX", 2000., ""), ("OffsetY", -250., "")]]);
        let mut out = String::new();
        areas(&mut out, ["101_101_000", "102_101_000"].into_iter(), &info, &offset);
        assert_eq!(out, "area\t101_101_000\t0.7\t0\t0\t130\t-16\narea\t102_101_000\t1.3\t-90\t0\t0\t0\n");
        out.clear();
        let some = rows(&[
            &[("SprType", 0., ""), ("SprNo", 21., ""), ("X", -131., ""), ("Y", -170.5, ""), ("DegreeAngle", 180., "")],
            &[("SprType", 1., ""), ("SprNo", 2., ""), ("VisibleFlag", 0., "A_MISSION")],
            &[("SprType", 10., ""), ("SprNo", 4., ""), ("VisibleFlag", 0., "A_DOOR")],
        ]);
        icons(&mut out, "101_101_000", false, &some);
        assert_eq!(out, "icon\t101_101_000\t0\t21\t-131\t-170.5\t180\nicon\t101_101_000\t10\t4\t0\t0\t0\n");
    }

    #[test]
    fn sprites_from_a_map_of_structs() {
        let mut a = Made::new();
        let none = a.name("None");
        let (inner, rows_name) = (a.name("StructProperty"), a.name("SprDatas"));
        let mut list = 2i32.to_le_bytes().to_vec();
        for n in [rows_name, inner] {
            list.extend(n);
        }
        list.extend([0; 8]);
        list.extend(rows_name);
        list.extend([0; 17]);
        for edges in [[0.25f32, 0.5, 0.5, 1.0], [0.0; 4]] {
            for (name, v) in ["U0", "V0", "U1", "V1"].into_iter().zip(edges) {
                a.tag(&mut list, name, "FloatProperty", 0, &[], &v.to_le_bytes());
            }
            list.extend(none);
        }
        // one entry, 0: a struct with the list
        let mut map = [0i32.to_le_bytes(), 1i32.to_le_bytes(), 0i32.to_le_bytes()].concat();
        a.tag(&mut map, "SprDatas", "ArrayProperty", 0, &inner, &list);
        map.extend(none);
        let mut row = Vec::new();
        let kinds = [a.name("UInt32Property"), inner].concat();
        a.tag(&mut row, "SprDatas", "MapProperty", 0, &kinds, &map);
        let asset = data_rows(&a.package(&[row])).unwrap().remove(0);
        let mut out = String::new();
        sprites(&mut out, 1, &asset, (512, 256));
        assert_eq!(out, "sprite\t1\t0\t128\t128\t256\t256\n");
    }
}
