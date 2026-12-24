//! A small JSON reader, with getters that take a value of another kind as missing.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

const MAX_DEPTH: usize = 200;

/// As tolerant as Android's reader where players' files need it: a byte order mark, raw line breaks in a text, anything after the value.
pub fn parse(s: &str) -> Result<Value, String> {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    let mut p = Parser { s, i: 0, depth: 0 };
    p.ws();
    p.value()
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            None => Err("unexpected end of input".to_string()),
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::array),
            Some(b'"') => Ok(Value::Text(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err("unexpected character".to_string()),
        }
    }

    fn nested(&mut self, read: fn(&mut Self) -> Result<Value, String>) -> Result<Value, String> {
        if self.depth == MAX_DEPTH {
            return Err("nesting too deep".to_string());
        }
        self.i += 1;
        self.depth += 1;
        let v = read(self);
        self.depth -= 1;
        v
    }

    fn literal(&mut self, word: &str, v: Value) -> Result<Value, String> {
        if self.s[self.i..].starts_with(word) {
            self.i += word.len();
            Ok(v)
        } else {
            Err("invalid literal".to_string())
        }
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        if matches!(self.peek(), Some(b'-')) {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err("invalid number".to_string()),
        }
        if matches!(self.peek(), Some(b'.')) {
            self.i += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            self.digits()?;
        }
        Ok(Value::Number(self.s[start..self.i].to_string()))
    }

    fn digits(&mut self) -> Result<(), String> {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        if self.i == start { Err("expected a digit".to_string()) } else { Ok(()) }
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // opening quote
        let mut out = String::new();
        loop {
            let rest = &self.s[self.i..];
            let end = rest.find(['"', '\\']).ok_or("unterminated string")?;
            out.push_str(&rest[..end]);
            self.i += end + 1;
            if rest.as_bytes()[end] == b'"' {
                return Ok(out);
            }
            self.escape(&mut out)?;
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<(), String> {
        let c = self.peek().ok_or("unterminated escape")?;
        self.i += 1;
        match c {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let mut units = vec![self.hex4()?];
                if (0xD800..0xDC00).contains(&units[0]) && self.s[self.i..].starts_with("\\u") {
                    self.i += 2;
                    units.push(self.hex4()?);
                }
                out.push_str(&String::from_utf16_lossy(&units)); // Java keeps half a surrogate pair, Rust cannot
            }
            _ => return Err("invalid escape".to_string()),
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let digits = self.s.get(self.i..self.i + 4).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        self.i += 4;
        digits.and_then(|d| u16::from_str_radix(d, 16).ok()).ok_or("invalid \\u escape".to_string())
    }

    fn array(&mut self) -> Result<Value, String> {
        let mut items = Vec::new();
        self.ws();
        if matches!(self.peek(), Some(b']')) {
            self.i += 1;
            return Ok(Value::List(items));
        }
        loop {
            self.ws();
            items.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected , or ]".to_string()),
            }
        }
        Ok(Value::List(items))
    }

    fn object(&mut self) -> Result<Value, String> {
        let mut map: Vec<(String, Value)> = Vec::new();
        self.ws();
        if matches!(self.peek(), Some(b'}')) {
            self.i += 1;
            return Ok(Value::Map(map));
        }
        loop {
            self.ws();
            if !matches!(self.peek(), Some(b'"')) {
                return Err("expected a key".to_string());
            }
            let key = self.string()?;
            self.ws();
            if !matches!(self.peek(), Some(b':')) {
                return Err("expected :".to_string());
            }
            self.i += 1;
            self.ws();
            let v = self.value()?;
            map.push((key, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected , or }".to_string()),
            }
        }
        Ok(Value::Map(map))
    }
}

impl Value {
    pub fn as_map(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }

    /// A key that comes twice: the last one counts.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_map()?.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// org.json optString: a number or a boolean gives its text, null or missing the default.
    pub fn text_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).map(|v| v.as_text_or(default)).unwrap_or(default)
    }

    pub fn as_text_or<'a>(&'a self, default: &'a str) -> &'a str {
        match self {
            Value::Text(s) => s,
            Value::Number(n) => n,
            Value::Bool(b) => {
                if *b {
                    "true"
                } else {
                    "false"
                }
            }
            _ => default,
        }
    }

    pub fn list(&self, key: &str) -> Option<&[Value]> {
        self.get(key).and_then(Value::as_list)
    }

    pub fn map(&self, key: &str) -> Option<&[(String, Value)]> {
        self.get(key).and_then(Value::as_map)
    }

    pub fn at(&self, i: usize) -> Option<&Value> {
        self.as_list()?.get(i)
    }

    pub fn text_at<'a>(&'a self, i: usize, default: &'a str) -> &'a str {
        self.at(i).map(|v| v.as_text_or(default)).unwrap_or(default)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        parse(s).unwrap()
    }

    #[test]
    fn scalars() {
        assert_eq!(v("null"), Value::Null);
        assert_eq!(v("true"), Value::Bool(true));
        assert_eq!(v("false"), Value::Bool(false));
        assert_eq!(v("12"), Value::Number("12".into()));
        assert_eq!(v("-0.5e3"), Value::Number("-0.5e3".into()));
        assert_eq!(v("\"ab\""), Value::Text("ab".into()));
    }

    #[test]
    fn containers() {
        assert_eq!(v("[]"), Value::List(vec![]));
        assert_eq!(v("{}"), Value::Map(vec![]));
        assert_eq!(v("[1,2]"), Value::List(vec![Value::Number("1".into()), Value::Number("2".into())]));
        assert_eq!(v("{\"a\":1}"), Value::Map(vec![("a".into(), Value::Number("1".into()))]));
    }

    #[test]
    fn whitespace_and_trailing() {
        assert_eq!(v(" \t\n\r 1 "), Value::Number("1".into()));
        assert_eq!(v("1 2"), Value::Number("1".into()));
        assert_eq!(v("\u{feff}1"), Value::Number("1".into()));
        assert!(parse("").is_err());
        assert!(parse("[").is_err());
        assert!(parse("[1,").is_err());
        assert!(parse("{\"a\"}").is_err());
        assert!(parse("{\"a\":}").is_err());
    }

    #[test]
    fn strict_numbers() {
        assert!(parse("[01]").is_err());
        assert!(parse("+1").is_err());
        assert!(parse("1.").is_err());
        assert!(parse(".5").is_err());
        assert!(parse("1e").is_err());
        assert_eq!(v("1E+5"), Value::Number("1E+5".into()));
    }

    #[test]
    fn escapes_and_pairs() {
        assert_eq!(v("\"\\n\\t\\\\\\\"\\/\""), Value::Text("\n\t\\\"/".into()));
        assert_eq!(v("\"\\u0041\""), Value::Text("A".into()));
        assert_eq!(v("\"\\ud83d\\ude00\""), Value::Text("\u{1F600}".into()));
        // a lone surrogate becomes the replacement char: Rust cannot hold one
        assert_eq!(v("\"\\ud83d\""), Value::Text("\u{FFFD}".into()));
        assert!(parse("\"\\uZZ00\"").is_err());
        assert!(parse("\"unterminated").is_err());
        assert_eq!(v("\"a\nb\""), Value::Text("a\nb".into()));
        assert_eq!(v("\"\\ud83dx\\u0041\""), Value::Text("\u{FFFD}xA".into()));
        assert_eq!(v("\"\\ud83d\\u0041\""), Value::Text("\u{FFFD}A".into()));
        assert!(parse("\"\\u00é1\"").is_err());
        assert!(parse("\"\\u00").is_err());
    }

    #[test]
    fn depth_limit() {
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        assert!(parse(&deep).is_ok());
        let too = format!("{}1{}", "[".repeat(201), "]".repeat(201));
        assert!(parse(&too).is_err());
        let wide = format!("[{}]", vec!["[],{}"; 300].join(","));
        assert!(parse(&wide).is_ok());
    }

    #[test]
    fn last_key_wins() {
        let o = v("{\"a\":1,\"b\":2,\"a\":3}");
        assert_eq!(o.get("a"), Some(&Value::Number("3".into())));
        assert_eq!(o.get("b"), Some(&Value::Number("2".into())));
        assert_eq!(o.get("c"), None);
    }

    #[test]
    fn lenient_getters() {
        let o = v("{\"s\":\"x\",\"n\":7,\"b\":true,\"z\":null,\"l\":[1],\"m\":{}}");
        assert_eq!(o.text_or("s", "d"), "x");
        assert_eq!(o.text_or("n", "d"), "7");
        assert_eq!(o.text_or("b", "d"), "true");
        assert_eq!(o.text_or("z", "d"), "d");
        assert_eq!(o.text_or("missing", "d"), "d");
        assert_eq!(o.list("l"), Some(&[Value::Number("1".into())][..]));
        assert_eq!(o.list("s"), None);
        assert_eq!(o.map("m"), Some(&[][..]));
        assert_eq!(o.map("s"), None);
        assert_eq!(o.at(0), None);
        assert_eq!(o.text_at(0, "d"), "d");
        let l = v("[1,\"a\",null]");
        assert_eq!(l.text_at(0, "d"), "1");
        assert_eq!(l.text_at(1, "d"), "a");
        assert_eq!(l.text_at(2, "d"), "d");
        assert_eq!(l.text_at(3, "d"), "d");
    }
}
