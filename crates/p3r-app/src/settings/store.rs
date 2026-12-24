//! The player's saved values, as Java hands them over from Android's preference files, and the changes to write
//! back in the same form.
//!
//! One line each: `file TAB key TAB type TAB value`; type `b` (true / false), `i`, `l`, `f` or `s`; TAB, newline
//! and backslash are escaped (`wire`). A change to remove a key is `file TAB key` alone. File and key names are
//! the installed app's, so what a player saved keeps working.

use crate::wire;
use std::collections::BTreeMap;

pub const LAUNCHER: &str = "launcher";
pub const PEANUTS: &str = "peanuts";
pub const PANEL: &str = "peanuts_panel";

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i32),
    Long(i64),
    Float(f32),
    Str(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Put(&'static str, String, Value),
    Remove(&'static str, String),
}

impl Change {
    pub fn put(file: &'static str, key: impl Into<String>, value: Value) -> Change {
        Change::Put(file, key.into(), value)
    }

    pub fn remove(file: &'static str, key: impl Into<String>) -> Change {
        Change::Remove(file, key.into())
    }

    /// `file TAB key [TAB type TAB value]`
    pub fn encode(&self) -> String {
        match self {
            Change::Remove(file, key) => wire::record(&[file, key]),
            Change::Put(file, key, value) => {
                let (t, v) = match value {
                    Value::Bool(b) => ("b", b.to_string()),
                    Value::Int(i) => ("i", i.to_string()),
                    Value::Long(l) => ("l", l.to_string()),
                    Value::Float(f) => ("f", float(*f)),
                    Value::Str(s) => ("s", s.clone()),
                };
                wire::record(&[file, key, t, &v])
            }
        }
    }
}

/// A float as Java's string concatenation writes the values these settings take: `1.0`, `0.25`.
pub fn float(f: f32) -> String {
    if f.fract() == 0.0 { format!("{f:.1}") } else { f.to_string() }
}

/// The preference files by (file, key). The typed getters answer `None` for a key that is absent or of another
/// type.
#[derive(Clone, Debug, Default)]
pub struct Stored {
    values: BTreeMap<String, BTreeMap<String, Value>>,
}

impl Stored {
    /// Lines that cannot be read are left out: an unknown type or a number that is none.
    pub fn parse(text: &str) -> Stored {
        let mut out = Stored::default();
        for line in text.lines() {
            let f = wire::fields(line);
            let [file, key, kind, value] = f.as_slice() else { continue };
            let value = match kind.as_str() {
                "b" => match value.as_str() {
                    "true" | "1" => Some(Value::Bool(true)),
                    "false" | "0" => Some(Value::Bool(false)),
                    _ => None,
                },
                "i" => value.parse().ok().map(Value::Int),
                "l" => value.parse().ok().map(Value::Long),
                "f" => value.parse().ok().map(Value::Float),
                "s" => Some(Value::Str(value.clone())),
                _ => None,
            };
            if let Some(v) = value {
                out.put(file, key, v);
            }
        }
        out
    }

    pub fn put(&mut self, file: &str, key: &str, value: Value) {
        self.values.entry(file.into()).or_default().insert(key.into(), value);
    }

    pub fn apply(&mut self, changes: &[Change]) {
        for c in changes {
            match c {
                Change::Put(file, key, value) => self.put(file, key, value.clone()),
                Change::Remove(file, key) => {
                    if let Some(f) = self.values.get_mut(*file) {
                        f.remove(key);
                    }
                }
            }
        }
    }

    pub fn get(&self, file: &str, key: &str) -> Option<&Value> {
        self.values.get(file)?.get(key)
    }

    pub fn contains(&self, file: &str, key: &str) -> bool {
        self.get(file, key).is_some()
    }

    /// The keys of a file, sorted.
    pub fn keys(&self, file: &str) -> impl Iterator<Item = &String> {
        self.values.get(file).into_iter().flat_map(|f| f.keys())
    }

    pub fn bool(&self, file: &str, key: &str) -> Option<bool> {
        match self.get(file, key)? {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn int(&self, file: &str, key: &str) -> Option<i32> {
        match self.get(file, key)? {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn float(&self, file: &str, key: &str) -> Option<f32> {
        match self.get(file, key)? {
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn str(&self, file: &str, key: &str) -> Option<&str> {
        match self.get(file, key)? {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_changes_round_trip() {
        let s = Stored::parse("launcher\ta\tb\ttrue\nlauncher\tb\ti\t-3\nlauncher\tc\tf\t0.25\nlauncher\td\ts\tx\\ny\nlauncher\te\ti\tnope\nbad line\n");
        assert_eq!(s.bool(LAUNCHER, "a"), Some(true));
        assert_eq!(s.int(LAUNCHER, "b"), Some(-3));
        assert_eq!(s.float(LAUNCHER, "c"), Some(0.25));
        assert_eq!(s.str(LAUNCHER, "d"), Some("x\ny"));
        assert_eq!(s.int(LAUNCHER, "e"), None);
        assert_eq!(s.int(LAUNCHER, "a"), None);
        // every form Java has written them in
        for (text, want) in [("true", Some(true)), ("1", Some(true)), ("false", Some(false)), ("0", Some(false)), ("x", None)] {
            assert_eq!(Stored::parse(&format!("launcher\ta\tb\t{text}")).bool(LAUNCHER, "a"), want, "{text}");
        }
        assert_eq!(Change::put(LAUNCHER, "d", Value::Str("x\ny".into())).encode(), "launcher\td\ts\tx\\ny");
        assert_eq!(Change::remove(LAUNCHER, "d").encode(), "launcher\td");
    }

    #[test]
    fn floats_are_written_as_java_does() {
        assert_eq!([float(1.0), float(-1.0), float(0.0), float(0.25), float(0.5)], ["1.0", "-1.0", "0.0", "0.25", "0.5"]);
    }
}
