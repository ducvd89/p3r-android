//! The line encoding Java and Rust exchange: one record a line, fields split by TAB, with `\t`, `\n` and `\\`
//! escaped in a field.

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// The record's fields, unescaped.
pub fn fields(line: &str) -> Vec<String> {
    line.split('\t').map(unescape).collect()
}

pub fn record(fields: &[&str]) -> String {
    fields.iter().map(|f| escape(f)).collect::<Vec<_>>().join("\t")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_keeps_tabs_newlines_and_backslashes() {
        let line = record(&["a\tb", "c\nd", "e\\f", "\\t"]);
        assert_eq!(line.matches('\t').count(), 3);
        assert!(!line.contains('\n'));
        assert_eq!(fields(&line), ["a\tb", "c\nd", "e\\f", "\\t"]);
    }
}
