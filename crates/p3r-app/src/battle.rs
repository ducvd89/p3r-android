//! The battle page: which enemies of the running fight it shows, in which order, with which names,
//! HP bars and affinities. The fight is the host's snapshot, the rest the pack's enemy table.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use crate::wire;

/// The page shows the physical three, the five magic elements, Light, Dark, then Almighty; the table's
/// letters are Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light, Dark.
const ORDER: [usize; 10] = [0, 1, 2, 3, 4, 5, 6, 8, 9, 7];

pub struct Enemy {
    level: u32,
    hp: u32,
    name: String,
    affinity: Vec<char>,
}

pub type Table = HashMap<u32, Enemy>;

pub fn parse_table(text: &str) -> Table {
    let mut t = Table::new();
    for line in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() < 5 {
            continue;
        }
        let (Ok(id), Ok(level), Ok(hp)) = (c[0].parse(), c[1].parse(), c[2].parse()) else {
            continue;
        };
        t.insert(
            id,
            Enemy {
                level,
                hp,
                name: c[3].to_string(),
                affinity: c[4].chars().collect(),
            },
        );
    }
    t
}

/// The language of a table's names (`# enemies v1 <language>`).
fn language(text: &str) -> &str {
    text.lines().next().and_then(|l| l.strip_prefix("# enemies v1 ")).unwrap_or("").trim()
}

/// The value of a `key=value` line of the snapshot.
pub fn value<'a>(snapshot: &'a str, key: &str) -> Option<&'a str> {
    snapshot.lines().find_map(|l| l.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v))
}

/// The enemies on screen, each once, in the order the host gives them, with each unit's HP.
fn units(snapshot: &str) -> Vec<(u32, Vec<Option<u32>>)> {
    let ids = value(snapshot, "battle_ids").unwrap_or("");
    let hps: Vec<&str> = value(snapshot, "battle_hp").map(|h| h.split(',').collect()).unwrap_or_default();
    let mut out: Vec<(u32, Vec<Option<u32>>)> = Vec::new();
    for (i, id) in ids.split(',').enumerate() {
        let Ok(id) = id.trim().parse::<u32>() else { continue };
        let hp = match hps.get(i) {
            Some(h) => match h.trim().parse::<i64>() {
                Ok(v) => u32::try_from(v).ok(),
                Err(_) => continue,
            },
            None => None,
        };
        match out.iter_mut().find(|(k, _)| *k == id) {
            Some((_, list)) => list.push(hp),
            None => out.push((id, vec![hp])),
        }
    }
    out
}

/// One unit's bar: how full (0..1), its tone (0 green, 1 yellow, 2 red) and the numbers beside it.
fn bar(hp: Option<u32>, max: u32) -> String {
    let share = match hp {
        Some(h) if max > 0 => (h as f32 / max as f32).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let tone = if share > 0.5 {
        0
    } else if share > 0.2 {
        1
    } else {
        2
    };
    let now = hp.map_or_else(|| "?".to_string(), |h| h.to_string());
    let most = if max > 0 { max.to_string() } else { "?".to_string() };
    format!("{share:.4}|{tone}|{now} / {most} HP")
}

/// The page as lines: `page TAB count label TAB table read (0/1) TAB its names are in another language (0/1)`, then one line a card:
/// `card TAB id TAB name TAB level label TAB ten affinity letters in the page's order TAB bar...`.
pub fn page(table: &Table, other: bool, snapshot: &str) -> String {
    let list = units(snapshot);
    let n: usize = list.iter().map(|(_, u)| u.len()).sum();
    let count = match n {
        0 => String::new(),
        1 => "1 IN THIS FIGHT".to_string(),
        n => format!("{n} IN THIS FIGHT"),
    };
    let mut out = wire::record(&["page", &count, if table.is_empty() { "0" } else { "1" }, if other { "1" } else { "0" }]);
    for (id, hps) in &list {
        let e = table.get(id);
        let mut name = e.map_or_else(|| format!("Enemy {id}"), |e| e.name.clone());
        if hps.len() > 1 {
            let _ = write!(name, "  ×{}", hps.len());
        }
        let level = e.map_or_else(String::new, |e| format!("LV {}", e.level));
        let letters: String = ORDER.iter().map(|&i| e.and_then(|e| e.affinity.get(i).copied()).unwrap_or('-')).collect();
        let bars: Vec<String> = hps.iter().map(|&h| bar(h, e.map_or(0, |e| e.hp))).collect();
        let id = id.to_string();
        let mut fields = vec!["card", &id, &name, &level, &letters];
        fields.extend(bars.iter().map(String::as_str));
        out.push('\n');
        out.push_str(&wire::record(&fields));
    }
    out
}

struct Read {
    path: String,
    stamp: Option<SystemTime>,
    table: Table,
    language: String,
}

static READ: Mutex<Option<Read>> = Mutex::new(None);

/// `page` for the table file, read again only when it changes; None when the page is as `previous` says.
pub fn cards(path: &str, wanted: &str, snapshot: &str, previous: &str) -> Option<String> {
    let mut read = READ.lock().unwrap_or_else(PoisonError::into_inner);
    let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if read.as_ref().is_none_or(|r| r.path != path || r.stamp != stamp) {
        let text = std::fs::read(path).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        *read = Some(Read {
            path: path.to_string(),
            stamp,
            table: parse_table(&text),
            language: language(&text).into(),
        });
    }
    let r = read.as_ref()?;
    let next = page(&r.table, !r.table.is_empty() && r.language != wanted, snapshot);
    (next != previous).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "# enemies v1 en\n5\t16\t200\tBlob\tWR----NPD-\nbad line\n6\t2\t0\tSpike\tW\n";

    #[test]
    fn cards_in_host_order_with_bars_and_letters() {
        let p = page(&parse_table(TABLE), false, "frames=1\nbattle_ids=6,5,5\nbattle_hp=3,200,30\n");
        let lines: Vec<&str> = p.lines().collect();
        assert_eq!(lines[0], "page\t3 IN THIS FIGHT\t1\t0");
        assert_eq!(lines[1], "card\t6\tSpike\tLV 2\tW---------\t0.0000|2|3 / ? HP");
        // the table's eighth letter (Almighty) goes last
        assert_eq!(lines[2], "card\t5\tBlob  ×2\tLV 16\tWR----ND-P\t1.0000|0|200 / 200 HP\t0.1500|2|30 / 200 HP");
    }

    #[test]
    fn an_unknown_enemy_and_no_fight() {
        let p = page(&Table::new(), false, "battle_ids=9\n");
        assert_eq!(p, "page\t1 IN THIS FIGHT\t0\t0\ncard\t9\tEnemy 9\t\t----------\t0.0000|2|? / ? HP");
        assert_eq!(page(&Table::new(), false, "frames=2\n"), "page\t\t0\t0");
        assert_eq!(page(&parse_table(TABLE), true, "frames=2\n"), "page\t\t1\t1");
        assert_eq!((language(TABLE), language("5\t1"), language("")), ("en", "", ""));
    }

    #[test]
    fn the_tone_changes_at_half_and_a_fifth() {
        assert!(bar(Some(101), 200).contains("|0|"));
        assert!(bar(Some(100), 200).contains("|1|"));
        assert!(bar(Some(40), 200).contains("|2|"));
    }

    #[test]
    fn the_page_is_given_only_when_it_changed() {
        let first = cards("/nonexistent/enemies.tsv", "en", "", "").unwrap();
        assert_eq!(cards("/nonexistent/enemies.tsv", "en", "", &first), None);
    }
}
