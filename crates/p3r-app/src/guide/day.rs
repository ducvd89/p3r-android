//! One day's entries as styled text, the same text and spans Guide.text builds in Java.
//! Offsets count UTF-16 units, as Java's SpannableStringBuilder does.

use crate::json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Style {
    Head,
    Bigger,
    Cyan,
    Gold,
    Dim,
    Red,
    Tag,
    Italic,
    Bold,
    Indent,
    Hang,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub from: u32,
    pub to: u32,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day {
    pub text: String,
    pub marks: Vec<Mark>,
}

fn utf16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Java's trim: every character up to U+0020 at both ends, and nothing else.
fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= '\u{20}')
}

/// The byte offset of a UTF-16 offset, clamped to a character boundary.
fn byte_of(s: &str, off: usize) -> usize {
    let mut acc = 0;
    for (i, c) in s.char_indices() {
        if acc >= off {
            return i;
        }
        acc += c.len_utf16();
    }
    s.len()
}

struct Build {
    text: String,
    marks: Vec<Mark>,
    at: usize, // UTF-16 length of text so far
}

impl Build {
    fn new() -> Build {
        Build {
            text: String::new(),
            marks: Vec::new(),
            at: 0,
        }
    }
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        self.at += utf16(s);
    }
    fn mark(&mut self, from: usize, to: usize, style: Style) {
        self.marks.push(Mark {
            from: from as u32,
            to: to as u32,
            style,
        });
    }
    fn done(self) -> Day {
        Day {
            text: self.text,
            marks: self.marks,
        }
    }
}

/// The entries of one day, in the order the guide lists them.
pub fn text(ids: &[Value], entries: &Value) -> Day {
    let mut b = Build::new();
    let mut topic: Option<&str> = None;
    for id in ids {
        let Some(e) = entries.get(id.as_text_or("")).filter(|e| matches!(e, Value::Map(_))) else {
            continue;
        };
        let t = e.text_or("topic", "");
        if topic.is_none() {
            topic = Some(t);
        }
        if let Some(blocks) = e.list("blocks") {
            for bl in blocks {
                block(&mut b, bl, topic.unwrap_or(""));
            }
        }
    }
    b.done()
}

fn block(b: &mut Build, bl: &Value, topic: &str) {
    let kind = bl.text_or("type", "");
    let text = trim(bl.text_or("text", ""));
    match kind {
        "heading" => {
            if text != topic {
                styled(b, text, &[Style::Head, Style::Bigger, Style::Cyan]);
            }
        }
        "paragraph" => {
            if text.is_empty() || text == topic {
                return;
            }
            // a short line without a period or colon is a time-of-day tag
            if utf16(text) <= 28 && !text.contains('.') && !text.contains(':') {
                styled(b, &text.to_uppercase(), &[Style::Tag]);
            } else {
                line(b, text);
            }
        }
        "note" => styled(b, text, &[Style::Italic, Style::Gold, Style::Indent]),
        "list" | "ordered_list" => list(b, bl, kind == "list"),
        "table" => table(b, bl),
        _ => {
            if !text.is_empty() {
                line(b, text);
            }
        }
    }
}

fn styled(b: &mut Build, t: &str, styles: &[Style]) {
    let at = b.at;
    b.push(t);
    for s in styles {
        b.mark(at, b.at, *s);
    }
    b.push("\n\n");
}

fn line(b: &mut Build, t: &str) {
    b.push(t);
    b.push("\n\n");
}

fn list(b: &mut Build, bl: &Value, unordered: bool) {
    if let Some(items) = bl.list("items") {
        for (i, item) in items.iter().enumerate() {
            let at = b.at;
            let mark = if unordered { "◆  ".to_string() } else { format!("{}.  ", i + 1) };
            let mark_len = utf16(&mark);
            b.push(&mark);
            b.push(item.as_text_or(""));
            b.push("\n");
            b.mark(at, at + mark_len, Style::Cyan);
            b.mark(at, b.at, Style::Hang);
        }
    }
    b.push("\n");
}

fn table(b: &mut Build, bl: &Value) {
    if let Some(rows) = bl.list("rows") {
        for (r, row) in rows.iter().enumerate() {
            let cells: Vec<String> = match row.as_list() {
                Some(cs) => cs.iter().map(|c| trim(c.as_text_or("")).to_string()).collect(),
                None => Vec::new(),
            };
            let at = b.at;
            b.push(&cells.join("   ▸ "));
            b.push("\n");
            b.mark(at, b.at, if r == 0 { Style::Cyan } else { Style::Dim });
            if r == 0 {
                b.mark(at, b.at, Style::Head);
            }
        }
    }
    b.push("\n");
}

/// A day of the schedule kind: its label when several days share it, then each time of day
/// as a tag and its actions as a list, the highlighted parts in red.
pub fn scheduled(schedule: &Value, mmdd: &str, key: &str) -> Day {
    let mut b = Build::new();
    let day = match schedule.get(key) {
        Some(d) if matches!(d, Value::Map(_)) => d,
        _ => return b.done(),
    };
    if key != mmdd {
        styled(&mut b, day.text_or("label", ""), &[Style::Head, Style::Cyan]);
    }
    let periods = match day.list("periods") {
        Some(p) => p,
        None => return b.done(),
    };
    for per in periods {
        if !matches!(per, Value::Map(_)) {
            continue;
        }
        let time = trim(per.text_or("time", ""));
        if !time.is_empty() {
            styled(&mut b, &time.to_uppercase(), &[Style::Tag]);
        }
        let acts = match per.list("actions") {
            Some(a) => a,
            None => continue,
        };
        for (i, act) in acts.iter().enumerate() {
            let text = if matches!(act, Value::Map(_)) {
                act.text_or("text", "")
            } else {
                acts.get(i).map(|v| v.as_text_or("")).unwrap_or("")
            };
            let text = trim(text);
            if text.is_empty() {
                continue;
            }
            let at = b.at;
            b.push("◆  ");
            b.push(text);
            b.push("\n");
            b.mark(at, at + 3, Style::Cyan);
            if matches!(act, Value::Map(_)) {
                if let Some(hl) = act.list("highlight") {
                    for part in hl {
                        let part = trim(part.as_text_or(""));
                        if part.is_empty() {
                            continue;
                        }
                        // search from the start of this action's text, as Java does
                        let start = byte_of(&b.text, at + 3);
                        let found = b.text[start..].find(part).map(|pos| at + 3 + utf16(&b.text[start..start + pos]));
                        if let Some(from) = found {
                            let to = from + utf16(part);
                            b.mark(from, to, Style::Red);
                            b.mark(from, to, Style::Bold);
                        }
                    }
                }
            }
            b.mark(at, b.at, Style::Hang);
        }
        b.push("\n");
    }
    b.done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn day_of(entries: &str, ids: &[&str]) -> Day {
        let e = json::parse(entries).unwrap();
        let ids: Vec<Value> = ids.iter().map(|s| Value::Text(s.to_string())).collect();
        text(&ids, &e)
    }

    #[test]
    fn heading_and_paragraph() {
        let d = day_of(
            r#"{"a":{"topic":"T","blocks":[
                {"type":"heading","text":"H"},
                {"type":"paragraph","text":"Early Morning"},
                {"type":"paragraph","text":"A long paragraph with a period."}]}}"#,
            &["a"],
        );
        assert_eq!(d.text, "H\n\nEARLY MORNING\n\nA long paragraph with a period.\n\n");
        assert_eq!(
            d.marks,
            vec![
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Head
                },
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Bigger
                },
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Cyan
                },
                Mark {
                    from: 3,
                    to: 16,
                    style: Style::Tag
                },
            ]
        );
    }

    #[test]
    fn heading_equal_to_topic_is_dropped() {
        let d = day_of(r#"{"a":{"topic":"H","blocks":[{"type":"heading","text":"H"}]}}"#, &["a"]);
        assert_eq!(d.text, "");
        assert!(d.marks.is_empty());
    }

    #[test]
    fn note_and_unknown_type() {
        let d = day_of(
            r#"{"a":{"topic":"","blocks":[
                {"type":"note","text":" N "},
                {"type":"weird","text":"W"},
                {"type":"weird","text":"  "}]}}"#,
            &["a"],
        );
        assert_eq!(d.text, "N\n\nW\n\n");
        assert_eq!(
            d.marks,
            vec![
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Italic
                },
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Gold
                },
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Indent
                },
            ]
        );
    }

    #[test]
    fn lists() {
        let d = day_of(
            r#"{"a":{"topic":"","blocks":[
                {"type":"list","items":["x","y"]},
                {"type":"ordered_list","items":["z"]},
                {"type":"list","items":[]}]}}"#,
            &["a"],
        );
        assert_eq!(d.text, "◆  x\n◆  y\n\n1.  z\n\n\n");
        assert_eq!(
            d.marks,
            vec![
                Mark {
                    from: 0,
                    to: 3,
                    style: Style::Cyan
                },
                Mark {
                    from: 0,
                    to: 5,
                    style: Style::Hang
                },
                Mark {
                    from: 5,
                    to: 8,
                    style: Style::Cyan
                },
                Mark {
                    from: 5,
                    to: 10,
                    style: Style::Hang
                },
                Mark {
                    from: 11,
                    to: 15,
                    style: Style::Cyan
                },
                Mark {
                    from: 11,
                    to: 17,
                    style: Style::Hang
                },
            ]
        );
    }

    #[test]
    fn table() {
        let d = day_of(
            r#"{"a":{"topic":"","blocks":[
                {"type":"table","rows":[["h1","h2"],["a","b"]]}]}}"#,
            &["a"],
        );
        assert_eq!(d.text, "h1   ▸ h2\na   ▸ b\n\n");
        assert_eq!(
            d.marks,
            vec![
                Mark {
                    from: 0,
                    to: 10,
                    style: Style::Cyan
                },
                Mark {
                    from: 0,
                    to: 10,
                    style: Style::Head
                },
                Mark {
                    from: 10,
                    to: 18,
                    style: Style::Dim
                },
            ]
        );
    }

    #[test]
    fn emoji_offsets() {
        let d = day_of(r#"{"a":{"topic":"","blocks":[{"type":"note","text":"😀x"}]}}"#, &["a"]);
        assert_eq!(d.text, "😀x\n\n");
        // the emoji is two UTF-16 units, so the span ends at 3
        assert_eq!(
            d.marks[0],
            Mark {
                from: 0,
                to: 3,
                style: Style::Italic
            }
        );
    }

    #[test]
    fn scheduled_day() {
        let s = json::parse(r#"{"X":{"label":"L","periods":[{"time":"morning","actions":[{"text":"do A","highlight":["A"]}]}]}}"#).unwrap();
        let d = scheduled(&s, "04-01", "X");
        assert_eq!(d.text, "L\n\nMORNING\n\n◆  do A\n\n");
        assert_eq!(
            d.marks,
            vec![
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Head
                },
                Mark {
                    from: 0,
                    to: 1,
                    style: Style::Cyan
                },
                Mark {
                    from: 3,
                    to: 10,
                    style: Style::Tag
                },
                Mark {
                    from: 12,
                    to: 15,
                    style: Style::Cyan
                },
                Mark {
                    from: 18,
                    to: 19,
                    style: Style::Red
                },
                Mark {
                    from: 18,
                    to: 19,
                    style: Style::Bold
                },
                Mark {
                    from: 12,
                    to: 20,
                    style: Style::Hang
                },
            ]
        );
    }

    #[test]
    fn scheduled_shared_day_has_no_label() {
        let s = json::parse(r#"{"X":{"label":"L","periods":[]}}"#).unwrap();
        let d = scheduled(&s, "X", "X");
        assert_eq!(d.text, "");
        assert!(d.marks.is_empty());
    }

    #[test]
    fn numbers_where_text_is_expected_and_missing_blocks() {
        // a number where a string is expected gives its text; an entry without blocks adds nothing
        let d = day_of(
            r#"{"a":{"topic":7,"blocks":[{"type":"paragraph","text":8}]},
                "b":{"topic":"T"}}"#,
            &["a", "b", "c"],
        );
        assert_eq!(d.text, "8\n\n");
        assert_eq!(
            d.marks,
            vec![Mark {
                from: 0,
                to: 1,
                style: Style::Tag
            }]
        );
    }

    #[test]
    fn trim_cuts_only_low_characters() {
        assert_eq!(trim(" \t\u{1}x\u{20}"), "x");
        assert_eq!(trim("\u{1}"), "");
        // a non-breaking space is above U+0020 and stays
        assert_eq!(trim("\u{a0}x\u{a0}"), "\u{a0}x\u{a0}");
    }

    #[test]
    fn an_entry_that_is_no_object_does_not_name_the_topic() {
        let ids = json::parse(r#"["a", "b"]"#).unwrap();
        let entries = json::parse(r#"{"a": 1, "b": {"topic": "T", "blocks": [{"type": "heading", "text": "T"}]}}"#).unwrap();
        assert_eq!(text(ids.as_list().unwrap(), &entries).text, "");
    }
}
