//! The day-by-day guide: reading its file, the days in the game's order, and one day's text.

pub mod day;
pub mod files;
pub mod walkthrough;

use std::collections::{BTreeMap, HashMap};

use crate::json::{self, Value};
use day::Day;

pub struct Guide {
    title: String,
    days: BTreeMap<i32, String>,
    by_date: HashMap<String, Vec<Value>>,
    schedule_key: HashMap<String, String>,
    root: Value,
}

impl Guide {
    pub fn parse(json: &str) -> Result<Guide, String> {
        let parsed = json::parse(json)?;
        if !matches!(parsed, Value::Map(_)) {
            return Err("not a guide object".to_string());
        }
        let root = &parsed;
        let inner = root.text_or("title", "Guide");
        let title = format!(
            "{}{}{}",
            parsed.text_or("game", inner),
            author_suffix(parsed.text_or("author", "")),
            version_suffix(parsed.text_or("version", ""))
        );
        let mut days = BTreeMap::new();
        let mut by_date = HashMap::new();
        let mut schedule_key = HashMap::new();
        let schedule = root.get("schedule").filter(|v| matches!(v, Value::Map(_)));
        let bd = root.get("by_date").ok_or("by_date is missing")?;
        if let Some(schedule) = schedule {
            for (k, v) in bd.as_map().ok_or("by_date is not an object")? {
                let o = order(k);
                let key = v.as_text_or(k);
                if o >= 0 && schedule.get(key).is_some() {
                    days.insert(o, k.clone());
                    schedule_key.insert(k.clone(), key.to_string());
                }
            }
        } else {
            let main = bd.map("main").ok_or("by_date.main is missing")?;
            for (k, v) in main {
                let o = order(k);
                if o >= 0 {
                    days.insert(o, k.clone());
                    by_date.insert(k.clone(), v.as_list().ok_or("an entry list is not a list")?.to_vec());
                }
            }
            root.get("entries").filter(|v| matches!(v, Value::Map(_))).ok_or("entries is missing")?;
        }
        Ok(Guide {
            title,
            days,
            by_date,
            schedule_key,
            root: parsed,
        })
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn first(&self) -> Option<&str> {
        self.days.values().next().map(|s| s.as_str())
    }

    /// The day the guide has for a date: the date itself, else the last earlier day it covers.
    pub fn day_for(&self, mmdd: &str) -> Option<&str> {
        self.days.range(..=order(mmdd)).next_back().map(|(_, v)| v.as_str())
    }

    pub fn step<'a>(&'a self, mmdd: &'a str, forward: bool) -> &'a str {
        let o = order(mmdd);
        let e = if forward { self.days.range(o + 1..).next() } else { self.days.range(..o).next_back() };
        e.map(|(_, v)| v.as_str()).unwrap_or(mmdd)
    }

    pub fn day(&self, mmdd: &str) -> Day {
        if let Some(schedule) = self.root.get("schedule").filter(|v| matches!(v, Value::Map(_))) {
            match self.schedule_key.get(mmdd) {
                Some(key) => day::scheduled(schedule, mmdd, key),
                None => Day {
                    text: String::new(),
                    marks: Vec::new(),
                },
            }
        } else {
            let entries = self.root.get("entries").unwrap_or(&Value::Null);
            match self.by_date.get(mmdd) {
                Some(ids) => day::text(ids, entries),
                None => Day {
                    text: String::new(),
                    marks: Vec::new(),
                },
            }
        }
    }

    /// Whether text is a guide this reader can show; None when it is.
    pub fn problem(json: &str) -> Option<String> {
        let bad = || Some("it is not a day-by-day guide export (it cannot be read)".to_string());
        let parsed = match json::parse(json) {
            Ok(v) if matches!(v, Value::Map(_)) => v,
            _ => return bad(),
        };
        let root = &parsed;
        let bv = match root.get("by_date") {
            Some(bv) if matches!(bv, Value::Map(_)) => bv,
            _ => return bad(),
        };
        if root.get("schedule").is_some() {
            if bv.as_map().unwrap_or(&[]).is_empty() {
                return Some("it has no days".to_string());
            }
            let schedule = match root.get("schedule") {
                Some(s) if matches!(s, Value::Map(_)) => s,
                _ => return bad(),
            };
            if schedule.as_map().unwrap_or(&[]).is_empty() {
                return Some("it has no days".to_string());
            }
            None
        } else {
            let main = match bv.map("main") {
                Some(m) => m,
                None => return bad(),
            };
            if main.is_empty() {
                return Some("it has no days".to_string());
            }
            if root.get("entries").and_then(Value::as_map).is_none() {
                return bad();
            }
            None
        }
    }
}

fn author_suffix(a: &str) -> String {
    if a.is_empty() { String::new() } else { format!(" by {}", a) }
}

fn version_suffix(v: &str) -> String {
    if v.is_empty() { String::new() } else { format!(" v{}", v) }
}

/// "MM-DD" in the game's year order (April first): April 1 is 0. -1 for anything else.
pub fn order(mmdd: &str) -> i32 {
    let cs: Vec<char> = mmdd.chars().collect();
    if cs.len() < 5 {
        return -1;
    }
    let m = match parse_int(&cs[0..2]) {
        Some(m) => m,
        None => return -1,
    };
    let d = match parse_int(&cs[3..5]) {
        Some(d) => d,
        None => return -1,
    };
    if m < 1 || m > 12 || d < 1 || d > 31 {
        return -1;
    }
    ((m + 8) % 12) * 100 + d
}

fn parse_int(s: &[char]) -> Option<i32> {
    let t: String = s.iter().collect();
    let (neg, rest) = match t.chars().next() {
        Some('-') => (true, &t[1..]),
        Some('+') => (false, &t[1..]),
        _ => (false, &t[..]),
    };
    if rest.is_empty() {
        return None;
    }
    let mut n: i64 = 0;
    for c in rest.chars() {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (c as i64 - 48);
        if n > i32::MAX as i64 {
            return None;
        }
    }
    Some(if neg { -(n as i32) } else { n as i32 })
}

/// The name store makes from a title: lower case, runs of other characters to "-", trimmed.
pub fn file_name(title: &str) -> String {
    let mut n = String::new();
    let mut dash = false;
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            n.push(c);
            dash = false;
        } else if !dash {
            n.push('-');
            dash = true;
        }
    }
    let mut n = n.trim_matches('-').to_string();
    if n.is_empty() {
        n = "guide".to_string();
    }
    truncate_utf16(&mut n, 60);
    n
}

fn truncate_utf16(s: &mut String, max: usize) {
    let mut acc = 0;
    for (i, c) in s.char_indices() {
        if acc + c.len_utf16() > max {
            s.truncate(i);
            return;
        }
        acc += c.len_utf16();
    }
}

/// For Java: the mark count, then each mark, then the text as UTF-8.
pub fn encode(d: &Day) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&(d.marks.len() as u32).to_le_bytes());
    for m in &d.marks {
        v.extend_from_slice(&m.from.to_le_bytes());
        v.extend_from_slice(&m.to.to_le_bytes());
        v.push(m.style as u8);
    }
    v.extend_from_slice(d.text.as_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::day::{Mark, Style};
    use super::*;

    #[test]
    fn order_values() {
        assert_eq!(order("04-01"), 1);
        assert_eq!(order("04-30"), 30);
        assert_eq!(order("05-01"), 101);
        assert_eq!(order("12-31"), 831);
        assert_eq!(order("13-40"), -1);
        assert_eq!(order("00-01"), -1);
        assert_eq!(order("04-00"), -1);
        assert_eq!(order("4-01"), -1);
        assert_eq!(order("04-1"), -1);
        assert_eq!(order(""), -1);
        assert_eq!(order("04"), -1);
        assert_eq!(order("+4-01"), 1);
    }

    #[test]
    fn file_name_values() {
        assert_eq!(file_name("My Guide!"), "my-guide");
        assert_eq!(file_name("  !!  "), "guide");
        assert_eq!(file_name(""), "guide");
        assert_eq!(file_name("ABC123"), "abc123");
        let long = "a".repeat(70);
        assert_eq!(file_name(&long).len(), 60);
    }

    #[test]
    fn title() {
        let base = r#""by_date":{"main":{}},"entries":{}"#;
        let g = Guide::parse(&format!("{{\"game\":\"G\",\"author\":\"A\",\"version\":\"1\",{}}}", base)).unwrap();
        assert_eq!(g.title(), "G by A v1");
        let g = Guide::parse(&format!("{{\"title\":\"T\",{}}}", base)).unwrap();
        assert_eq!(g.title(), "T");
        let g = Guide::parse(&format!("{{\"game\":\"G\",{}}}", base)).unwrap();
        assert_eq!(g.title(), "G");
    }

    #[test]
    fn days_and_steps() {
        let g = Guide::parse(r#"{"by_date":{"main":{"04-01":["a"],"04-03":["b"]}},"entries":{}}"#).unwrap();
        assert_eq!(g.first(), Some("04-01"));
        assert_eq!(g.day_for("04-02"), Some("04-01"));
        assert_eq!(g.day_for("04-03"), Some("04-03"));
        assert_eq!(g.day_for("13-40"), None);
        assert_eq!(g.step("04-01", true), "04-03");
        assert_eq!(g.step("04-03", true), "04-03");
        assert_eq!(g.step("04-03", false), "04-01");
        assert_eq!(g.step("04-01", false), "04-01");
    }

    #[test]
    fn shared_day() {
        let g = Guide::parse(r#"{"by_date":{"04-01":"X","04-02":"X"},"schedule":{"X":{"label":"L","periods":[]}}}"#).unwrap();
        assert_eq!(g.day_for("04-01"), Some("04-01"));
        assert_eq!(g.day("04-01").text, "L\n\n");
        assert_eq!(g.day("04-02").text, "L\n\n");
    }

    #[test]
    fn problem() {
        assert_eq!(Guide::problem(r#"{"by_date":{"main":{}},"entries":{}}"#), Some("it has no days".to_string()));
        assert_eq!(Guide::problem(r#"{"by_date":{"main":{"04-01":[]}},"entries":{}}"#), None);
        assert_eq!(
            Guide::problem(r#"{"by_date":{"main":{"04-01":[]}}}"#),
            Some("it is not a day-by-day guide export (it cannot be read)".to_string())
        );
        assert_eq!(Guide::problem(r#"{"by_date":{},"schedule":{"X":{}}}"#), Some("it has no days".to_string()));
        assert_eq!(Guide::problem(r#"{"by_date":{"04-01":"X"},"schedule":{}}"#), Some("it has no days".to_string()));
        assert_eq!(Guide::problem(r#"{"by_date":{"04-01":"X"},"schedule":{"X":{}}}"#), None);
        assert!(Guide::problem("not json").is_some());
        assert!(Guide::problem("[1]").is_some());
    }

    #[test]
    fn encode_layout() {
        let d = Day {
            text: "ab".to_string(),
            marks: vec![Mark {
                from: 0,
                to: 1,
                style: Style::Cyan,
            }],
        };
        assert_eq!(encode(&d), vec![1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 97, 98]);
    }
}
