//! What the guide's search looks for: the enemy table, a battle unit's record, and the process's memory
//! ranges. No reading of the game here.

use crate::days;
use std::ops::Range;

pub fn parse_maps(maps: &str, names: &[&str]) -> Vec<Range<u64>> {
    maps.lines()
        .filter(|l| names.iter().any(|n| l.contains(n)))
        .filter_map(|l| {
            let (span, rest) = l.split_once(' ')?;
            let (a, b) = span.split_once('-')?;
            if !rest.starts_with("rw") {
                return None;
            }
            Some(u64::from_str_radix(a, 16).ok()?..u64::from_str_radix(b, 16).ok()?)
        })
        .collect()
}

const MAX_ID: usize = 1024;

/// The table the app makes from the player's game file (`DM_PN_ENEMIES`).
#[derive(Default)]
pub struct Enemies {
    /// By id: level and most HP; level 0 where there is none.
    pub rows: Vec<(u8, u32)>,
    pub count: usize,
    pub signals: Vec<Signal>,
}

/// `# signal <main build> <name> <module>+0x<offset>`: a place in the game's data that tells of a fight.
#[derive(Debug, PartialEq)]
pub struct Signal {
    pub build: String,
    pub name: String,
    pub module: String,
    pub off: u64,
}

fn parse_signal(line: &str) -> Option<Signal> {
    let mut w = line.strip_prefix("# signal ")?.split_whitespace();
    let (build, name, place) = (w.next()?, w.next()?, w.next()?);
    let (module, off) = place.split_once('+')?;
    let off = u64::from_str_radix(off.trim_start_matches("0x"), 16).ok().filter(|&o| o != 0)?;
    (build.len() >= 8).then(|| Signal { build: build.into(), name: name.into(), module: module.into(), off })
}

pub fn parse_enemies(text: &str) -> Enemies {
    let mut t = Enemies::default();
    for line in text.lines() {
        if line.starts_with('#') {
            t.signals.extend(parse_signal(line));
            continue;
        }
        let mut w = line.split('\t');
        let mut num = || w.next().and_then(|v| v.trim().parse::<u32>().ok());
        let (Some(id), Some(level), Some(hp)) = (num(), num(), num()) else { continue };
        let Ok(level) = u8::try_from(level) else { continue };
        let id = id as usize;
        if id >= MAX_ID || level == 0 || hp == 0 {
            continue;
        }
        if t.rows.len() <= id {
            t.rows.resize(id + 1, (0, 0));
        }
        t.rows[id] = (level, hp);
        t.count += 1;
    }
    t
}

/// A unit's record as read: two header words, then id, HP, SP, 0, state, level, 0, id again.
pub const REC: usize = 0x28;
/// The first header word is flags: 0xA001 for shadows, 0x1000_8001 for a full moon boss (Hierophant). These
/// bits are in both; the second word is 2.
const HEAD: u32 = 0x8001;
/// The state word's bit for an enemy that went down in this fight.
const DOWN: u32 = 0x8_0000;

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Unit {
    pub id: u32,
    pub hp: u32,
    /// Of the fight on screen: the records stay in the heap afterwards, with HP 0 and the state cleared.
    pub live: bool,
    /// The header is the one units have; without it, numbers that fit by chance.
    pub exact: bool,
}

pub fn unit(t: &Enemies, p: &[u8]) -> Option<Unit> {
    let w = |i: usize| days::read_u32(p, i * 4);
    let (id, hp) = (w(2), w(3));
    let &(level, max_hp) = t.rows.get(id as usize)?;
    if id == 0 || level == 0 || w(9) != id || w(7) != u32::from(level) || w(5) != 0 || w(8) != 0 || hp > max_hp || w(4) > 9999 {
        return None;
    }
    Some(Unit { id, hp, live: hp > 0 || w(6) & DOWN != 0, exact: w(0) & HEAD == HEAD && w(1) == 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "# enemies v1 en\n# signal d6c415c3d1ff7149 seq main+0x855c1b4\n# signal short core main+0x10\n\
        5\t16\t214\tShadow\t----------\nbad\t1\t2\n1024\t1\t10\tx\n7\t0\t10\tx\n";

    fn record(w: [u32; 10]) -> Vec<u8> {
        w.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn the_table_keeps_good_rows_and_signals() {
        let t = parse_enemies(TABLE);
        assert_eq!((t.count, t.rows[5]), (1, (16, 214)));
        assert_eq!(t.signals, [Signal { build: "d6c415c3d1ff7149".into(), name: "seq".into(), module: "main".into(), off: 0x855c1b4 }]);
    }

    #[test]
    fn units_are_known_by_their_shape() {
        let t = parse_enemies(TABLE);
        let u = |w| unit(&t, &record(w));
        let full = [0xA001, 2, 5, 214, 30, 0, 0, 16, 0, 5];
        assert_eq!(u(full), Some(Unit { id: 5, hp: 214, live: true, exact: true }));
        let mut past = full;
        past[3] = 0;
        assert!(!u(past).unwrap().live);
        past[6] = DOWN;
        assert!(u(past).unwrap().live);
        // A full moon boss's flags, then numbers that fit by chance.
        for (word, v, exact) in [(0, 0x1000_8001, true), (0, 1, false), (1, 4, false)] {
            let mut other = full;
            other[word] = v;
            assert_eq!(u(other).unwrap().exact, exact, "word {word} = {v:#x}");
        }
        for (i, v) in [(3, 215), (7, 15), (9, 6), (5, 1), (4, 10_000), (2, 6)] {
            let mut bad = full;
            bad[i] = v;
            assert_eq!(u(bad), None, "word {i}");
        }
    }

    #[test]
    fn maps_lines_give_the_heap() {
        let m = "1000-2000 rw-p 00000000 00:00 0   [anon:scudo:primary]\n3000-4000 r--p 0 00:00 0 [anon:scudo:x]\n5000-6000 rw-p 0 00:00 0 [stack]\n";
        assert_eq!(parse_maps(m, &["[anon:scudo:"]), [0x1000..0x2000]);
    }
}

/// How far around a known unit others are looked for: the two of a fight were 7 MiB apart.
const BESIDE: u64 = 16 << 20;

/// The parts of `hot` within [`BESIDE`] of a unit, apart from each other.
pub fn beside(hot: &[Range<u64>], units: &[u64]) -> Vec<Range<u64>> {
    let mut out = Vec::<Range<u64>>::new();
    let mut units = units.to_vec();
    units.sort_unstable();
    for u in units {
        let Some(r) = hot.iter().find(|r| r.contains(&u)) else { continue };
        let (a, b) = (r.start.max((u & !4095).saturating_sub(BESIDE)), r.end.min((u & !4095) + BESIDE));
        match out.last_mut().filter(|l| l.contains(&a)) {
            Some(l) => l.end = b,
            None => out.push(a..b),
        }
    }
    out
}
/// The two units of a fight were 7 MiB apart.

#[cfg(test)]
mod beside_tests {
    use super::*;

    #[test]
    fn known_units_are_looked_for_around_them_only() {
        let m = 1u64 << 20;
        let hot = [0x1000_0000..0x1000_0000 + 512 * m, 0x9000_0000..0x9000_0000 + 8 * m];
        let (a, b) = (0x1000_0000 + 100 * m + 0x58, 0x1000_0000 + 107 * m);
        // two near each other share one part
        assert_eq!(beside(&hot, &[b, a]), [0x1000_0000 + 84 * m..0x1000_0000 + 123 * m]);
        // far apart: one each; never outside the mapping
        let c = 0x1000_0000 + 511 * m;
        assert_eq!(beside(&hot, &[a, c, 0x9000_0000 + m]).len(), 3);
        assert_eq!(beside(&hot, &[0x9000_0000 + m]), [0x9000_0000..0x9000_0000 + 8 * m]);
        assert!(beside(&hot, &[0x5000]).is_empty());
    }
}
