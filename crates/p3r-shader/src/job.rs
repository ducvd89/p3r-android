//! The translator's two files: the job (what the driver asks) and `res.json` (what the translation used). Both are written back byte for
//! byte, so the Rust driver and the original can be compared as files.

use std::fmt::Write as _;

pub use json::{Json, JsonError};

mod json {
    use std::fmt;

    /// Neither file holds a fraction, so numbers are integers. Objects keep their order.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Json {
        Null,
        Bool(bool),
        Int(i64),
        Str(String),
        Array(Vec<Json>),
        Object(Vec<(String, Json)>),
    }

    #[derive(Debug, PartialEq)]
    pub struct JsonError(pub String);

    impl fmt::Display for JsonError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for JsonError {}

    // Deeper than anything either file holds; keeps a damaged file from overflowing the stack.
    const MAX_DEPTH: u32 = 32;

    struct Reader<'a> {
        text: &'a str,
        at: usize,
    }

    impl Reader<'_> {
        fn fail<T>(&self, what: &str) -> Result<T, JsonError> {
            Err(JsonError(format!("JSON: {what} at byte {}", self.at)))
        }

        fn peek(&mut self) -> Option<u8> {
            let bytes = self.text.as_bytes();
            while matches!(bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
                self.at += 1;
            }
            bytes.get(self.at).copied()
        }

        fn eat(&mut self, byte: u8) -> bool {
            let found = self.peek() == Some(byte);
            if found {
                self.at += 1;
            }
            found
        }

        fn word(&mut self, word: &str, value: Json) -> Result<Json, JsonError> {
            if !self.text[self.at..].starts_with(word) {
                return self.fail("unknown word");
            }
            self.at += word.len();
            Ok(value)
        }

        fn value(&mut self, depth: u32) -> Result<Json, JsonError> {
            if depth > MAX_DEPTH {
                return self.fail("too deeply nested");
            }
            match self.peek() {
                Some(b'"') => Ok(Json::Str(self.string()?)),
                Some(b'[') => {
                    self.at += 1;
                    let mut items = Vec::new();
                    if !self.eat(b']') {
                        loop {
                            items.push(self.value(depth + 1)?);
                            if self.eat(b']') {
                                break;
                            }
                            if !self.eat(b',') {
                                return self.fail("expected , or ]");
                            }
                        }
                    }
                    Ok(Json::Array(items))
                }
                Some(b'{') => {
                    self.at += 1;
                    let mut fields = Vec::new();
                    if !self.eat(b'}') {
                        loop {
                            if self.peek() != Some(b'"') {
                                return self.fail("expected a name");
                            }
                            let name = self.string()?;
                            if !self.eat(b':') {
                                return self.fail("expected :");
                            }
                            fields.push((name, self.value(depth + 1)?));
                            if self.eat(b'}') {
                                break;
                            }
                            if !self.eat(b',') {
                                return self.fail("expected , or }");
                            }
                        }
                    }
                    Ok(Json::Object(fields))
                }
                Some(b't') => self.word("true", Json::Bool(true)),
                Some(b'f') => self.word("false", Json::Bool(false)),
                Some(b'n') => self.word("null", Json::Null),
                Some(b'-' | b'0'..=b'9') => {
                    let start = self.at;
                    self.at += 1;
                    while self
                        .text
                        .as_bytes()
                        .get(self.at)
                        .is_some_and(u8::is_ascii_digit)
                    {
                        self.at += 1;
                    }
                    match self.text[start..self.at].parse() {
                        Ok(n) => Ok(Json::Int(n)),
                        Err(_) => self.fail("bad number"),
                    }
                }
                _ => self.fail("expected a value"),
            }
        }

        fn hex4(&mut self) -> Result<u32, JsonError> {
            let digits = self.text.get(self.at..self.at + 4);
            match digits.and_then(|d| u32::from_str_radix(d, 16).ok()) {
                Some(n) => {
                    self.at += 4;
                    Ok(n)
                }
                None => self.fail("bad \\u escape"),
            }
        }

        fn string(&mut self) -> Result<String, JsonError> {
            self.at += 1;
            let mut out = String::new();
            loop {
                let Some(c) = self.text[self.at..].chars().next() else {
                    return self.fail("unterminated string");
                };
                self.at += c.len_utf8();
                match c {
                    '"' => return Ok(out),
                    '\\' => {
                        let Some(e) = self.text[self.at..].chars().next() else {
                            return self.fail("unterminated escape");
                        };
                        self.at += e.len_utf8();
                        out.push(match e {
                            '"' | '\\' | '/' => e,
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            'b' => '\u{8}',
                            'f' => '\u{c}',
                            'u' => {
                                let mut unit = self.hex4()?;
                                if (0xd800..0xdc00).contains(&unit)
                                    && self.text[self.at..].starts_with("\\u")
                                {
                                    self.at += 2;
                                    unit = 0x10000
                                        + ((unit - 0xd800) << 10)
                                        + (self.hex4()?.wrapping_sub(0xdc00) & 0x3ff);
                                }
                                char::from_u32(unit).unwrap_or('\u{fffd}')
                            }
                            _ => return self.fail("unknown escape"),
                        });
                    }
                    c => out.push(c),
                }
            }
        }
    }

    impl Json {
        pub fn parse(text: &str) -> Result<Json, JsonError> {
            let mut reader = Reader { text, at: 0 };
            let value = reader.value(0)?;
            if reader.peek().is_some() {
                return reader.fail("text after the value");
            }
            Ok(value)
        }
    }
}

/// How a writer escapes and lays out, to match the file's original writer.
#[derive(Clone, Copy, PartialEq)]
enum Style {
    /// Python's `json.dump` without spaces: the job file.
    Compact,
    /// `System.Text.Json` indented: `res.json`.
    Indented,
}

fn write_str(out: &mut String, s: &str, style: Style) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' if style == Style::Compact => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // System.Text.Json's default encoder also escapes what could end up in HTML.
            '"' | '&' | '\'' | '+' | '<' | '>' | '`' if style == Style::Indented => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            ' '..='~' => out.push(c),
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = match style {
                        Style::Compact => write!(out, "\\u{unit:04x}"),
                        Style::Indented => write!(out, "\\u{unit:04X}"),
                    };
                }
            }
        }
    }
    out.push('"');
}

fn write_json(out: &mut String, value: &Json, style: Style, depth: usize) {
    let line = |out: &mut String, depth: usize| {
        if style == Style::Indented {
            out.push('\n');
            out.extend(std::iter::repeat_n("  ", depth));
        }
    };
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(n) => {
            let _ = write!(out, "{n}");
        }
        Json::Str(s) => write_str(out, s, style),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                write_json(out, item, style, depth + 1);
            }
            if !items.is_empty() {
                line(out, depth);
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            for (i, (name, item)) in fields.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                write_str(out, name, style);
                out.push_str(if style == Style::Indented { ": " } else { ":" });
                write_json(out, item, style, depth + 1);
            }
            if !fields.is_empty() {
                line(out, depth);
            }
            out.push('}');
        }
    }
}

fn bad(what: &str) -> JsonError {
    JsonError(format!("{what}: missing or of the wrong type"))
}

/// An object's fields, taken one by one, so a field nobody took is noticed: the port must not silently ignore an input.
struct Fields {
    fields: Vec<(String, Json)>,
}

impl Fields {
    fn of(value: Json) -> Result<Self, JsonError> {
        match value {
            Json::Object(fields) => Ok(Self { fields }),
            _ => Err(bad("object")),
        }
    }

    fn take(&mut self, name: &str) -> Option<Json> {
        let at = self.fields.iter().position(|(n, _)| n == name)?;
        Some(self.fields.remove(at).1)
    }

    fn get<T: FromJson>(&mut self, name: &str) -> Result<T, JsonError> {
        self.take(name)
            .and_then(T::from_json)
            .ok_or_else(|| bad(name))
    }

    fn opt<T: FromJson>(&mut self, name: &str) -> Result<Option<T>, JsonError> {
        self.take(name)
            .map(|v| T::from_json(v).ok_or_else(|| bad(name)))
            .transpose()
    }

    fn list<T>(
        &mut self,
        name: &str,
        item: impl Fn(Json) -> Result<T, JsonError>,
    ) -> Result<Vec<T>, JsonError> {
        match self.take(name) {
            Some(Json::Array(items)) => items.into_iter().map(item).collect(),
            _ => Err(bad(name)),
        }
    }

    fn done(self) -> Result<(), JsonError> {
        match self.fields.first() {
            Some((name, _)) => Err(JsonError(format!("unknown field {name}"))),
            None => Ok(()),
        }
    }
}

trait FromJson: Sized {
    fn from_json(value: Json) -> Option<Self>;
}

impl FromJson for bool {
    fn from_json(value: Json) -> Option<Self> {
        match value {
            Json::Bool(b) => Some(b),
            _ => None,
        }
    }
}

impl FromJson for String {
    fn from_json(value: Json) -> Option<Self> {
        match value {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

macro_rules! int_from_json {
    ($($t:ty),*) => {$(
        impl FromJson for $t {
            fn from_json(value: Json) -> Option<Self> {
                match value {
                    Json::Int(n) => n.try_into().ok(),
                    _ => None,
                }
            }
        }
    )*};
}
int_from_json!(i32, u32);

impl<T: FromJson> FromJson for Vec<T> {
    fn from_json(value: Json) -> Option<Self> {
        match value {
            Json::Array(items) => items.into_iter().map(T::from_json).collect(),
            _ => None,
        }
    }
}

impl<T: FromJson, const N: usize> FromJson for [T; N] {
    fn from_json(value: Json) -> Option<Self> {
        Vec::<T>::from_json(value)?.try_into().ok()
    }
}

/// The answers a game profile gives by slot or location, in the file's order.
pub type Table<T> = Vec<(u32, T)>;

#[derive(Clone, Debug, PartialEq)]
pub struct ImageFact {
    pub kind: String,
    pub format: Option<String>,
}

/// One shader to translate (`dmsh_xlate`'s job). A field that is `None` was not in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub key: String,
    /// "vs", "gs", "ps" or "cs".
    pub stage: String,
    /// The path of the machine code.
    pub code: String,
    pub tex: Table<String>,
    pub img: Table<ImageFact>,
    pub attr: Table<String>,
    pub fout: Table<String>,
    /// The constant segment holding jump tables.
    pub c1: Vec<u8>,
    pub arch: Option<String>,
    /// Compute: uniform, storage and texture counts, size, push constant bytes, separate texture and sampler counts.
    pub nvn2_cs: Option<[u32; 7]>,
    pub debug: bool,
    pub reduced: bool,
    pub no_facts: bool,
    pub local: Option<[u32; 3]>,
    pub shared: Option<u32>,
    pub subgroup_size: Option<u32>,
    pub ssbo_align: Option<u32>,
    pub gs_passthrough: Option<bool>,
    pub shared_max: Option<u32>,
    pub gather_bias: Option<u32>,
}

fn table<T>(
    value: Json,
    name: &str,
    item: impl Fn(Json) -> Result<T, JsonError>,
) -> Result<Table<T>, JsonError> {
    Fields::of(value)?
        .fields
        .into_iter()
        .map(|(slot, v)| Ok((slot.parse().map_err(|_| bad(name))?, item(v)?)))
        .collect()
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

impl Job {
    pub fn from_json(value: Json) -> Result<Job, JsonError> {
        let mut f = Fields::of(value)?;
        let string = |v: Json| String::from_json(v).ok_or_else(|| bad("table entry"));
        let image = |v: Json| {
            let mut f = Fields::of(v)?;
            let fact = ImageFact {
                kind: f.get("type")?,
                format: f.opt("fmt")?,
            };
            f.done()?;
            Ok(fact)
        };
        let job = Job {
            key: f.get("key")?,
            stage: f.get("stage")?,
            code: f.get("code")?,
            tex: table(f.take("tex").ok_or_else(|| bad("tex"))?, "tex", string)?,
            img: table(f.take("img").ok_or_else(|| bad("img"))?, "img", image)?,
            attr: table(f.take("attr").ok_or_else(|| bad("attr"))?, "attr", string)?,
            fout: table(f.take("fout").ok_or_else(|| bad("fout"))?, "fout", string)?,
            c1: hex_bytes(&f.get::<String>("c1")?).ok_or_else(|| bad("c1"))?,
            arch: f.opt("arch")?,
            nvn2_cs: f.opt("nvn2_cs")?,
            debug: f.get("debug")?,
            reduced: f.get("reduced")?,
            no_facts: f.opt("no_facts")?.unwrap_or(false),
            local: f.opt("local")?,
            shared: f.opt("shared")?,
            subgroup_size: f.opt("subgroup_size")?,
            ssbo_align: f.opt("ssbo_align")?,
            gs_passthrough: f.opt("gs_passthrough")?,
            shared_max: f.opt("shared_max")?,
            gather_bias: f.opt("gather_bias")?,
        };
        f.done()?;
        Ok(job)
    }

    /// A job file holds a list of jobs; the oracle's `all/jobs` holds one object each.
    pub fn parse_file(text: &str) -> Result<Vec<Job>, JsonError> {
        match Json::parse(text)? {
            Json::Array(items) => items.into_iter().map(Job::from_json).collect(),
            one => Ok(vec![Job::from_json(one)?]),
        }
    }

    pub fn to_json(&self) -> Json {
        fn table<T>(t: &Table<T>, item: impl Fn(&T) -> Json) -> Json {
            Json::Object(
                t.iter()
                    .map(|(slot, v)| (slot.to_string(), item(v)))
                    .collect(),
            )
        }
        let string = |s: &String| Json::Str(s.clone());
        let int = |n: u32| Json::Int(n.into());
        let ints = |n: &[u32]| Json::Array(n.iter().map(|&n| int(n)).collect());
        let image = |i: &ImageFact| {
            let mut o = vec![("type".to_string(), Json::Str(i.kind.clone()))];
            o.extend(
                i.format
                    .iter()
                    .map(|f| ("fmt".to_string(), Json::Str(f.clone()))),
            );
            Json::Object(o)
        };
        let mut o: Vec<(String, Json)> = Vec::new();
        let mut put = |name: &str, v: Json| o.push((name.to_string(), v));
        put("key", string(&self.key));
        put("stage", string(&self.stage));
        put("code", string(&self.code));
        put("tex", table(&self.tex, string));
        put("img", table(&self.img, image));
        put("attr", table(&self.attr, string));
        put("fout", table(&self.fout, string));
        put(
            "c1",
            Json::Str(self.c1.iter().map(|b| format!("{b:02x}")).collect()),
        );
        if let Some(arch) = &self.arch {
            put("arch", string(arch));
        }
        if let Some(n) = &self.nvn2_cs {
            put("nvn2_cs", ints(n));
        }
        put("debug", Json::Bool(self.debug));
        put("reduced", Json::Bool(self.reduced));
        if self.no_facts {
            put("no_facts", Json::Bool(true));
        }
        if let Some(n) = &self.local {
            put("local", ints(n));
        }
        if let Some(n) = self.shared {
            put("shared", int(n));
        }
        if let Some(n) = self.subgroup_size {
            put("subgroup_size", int(n));
        }
        if let Some(n) = self.ssbo_align {
            put("ssbo_align", int(n));
        }
        if let Some(b) = self.gs_passthrough {
            put("gs_passthrough", Json::Bool(b));
        }
        if let Some(n) = self.shared_max {
            put("shared_max", int(n));
        }
        if let Some(n) = self.gather_bias {
            put("gather_bias", int(n));
        }
        Json::Object(o)
    }

    /// The file for a list of jobs.
    pub fn write_file(jobs: &[Job]) -> String {
        let mut out = String::new();
        write_json(
            &mut out,
            &Json::Array(jobs.iter().map(Job::to_json).collect()),
            Style::Compact,
            0,
        );
        out.push('\n');
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConstantBuffer {
    pub binding: i32,
    pub slot: i32,
    pub fixed: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StorageBuffer {
    pub binding: i32,
    pub slot: i32,
    pub cb_slot: i32,
    pub cb_offset: i32,
    pub flags: i32,
}

/// A texture or an image.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    pub binding: i32,
    pub kind: i32,
    pub format: String,
    pub cbuf_slot: i32,
    pub handle: i32,
    pub array: i32,
    pub separate: bool,
    pub flags: i32,
    pub tbx: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharedSpill {
    pub bytes: u32,
    pub workgroup: u32,
}

/// `<key>.res.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Resources {
    pub key: String,
    pub stage: String,
    pub notes: Vec<String>,
    pub cbufs: Vec<ConstantBuffer>,
    pub sbufs: Vec<StorageBuffer>,
    pub textures: Vec<Texture>,
    pub images: Vec<Texture>,
    pub geometry_stride: i32,
    pub uses_frag_coord: bool,
    pub frag_out_map: i32,
    pub shared_spill: Option<SharedSpill>,
    pub fetch1d: Vec<i32>,
}

fn texture(value: Json) -> Result<Texture, JsonError> {
    let mut f = Fields::of(value)?;
    let t = Texture {
        binding: f.get("binding")?,
        kind: f.get("type")?,
        format: f.get("format")?,
        cbuf_slot: f.get("cbuf_slot")?,
        handle: f.get("handle")?,
        array: f.get("array")?,
        separate: f.get("separate")?,
        flags: f.get("flags")?,
        tbx: f.opt("tbx")?,
    };
    f.done()?;
    Ok(t)
}

fn object<const N: usize>(fields: [(&str, Json); N]) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(n, v)| (n.to_string(), v))
            .collect(),
    )
}

impl Resources {
    pub fn parse(text: &str) -> Result<Resources, JsonError> {
        let mut f = Fields::of(Json::parse(text)?)?;
        let cbuf = |v: Json| {
            let mut f = Fields::of(v)?;
            let b = ConstantBuffer {
                binding: f.get("binding")?,
                slot: f.get("slot")?,
                fixed: f.get("fixed")?,
            };
            f.done()?;
            Ok(b)
        };
        let sbuf = |v: Json| {
            let mut f = Fields::of(v)?;
            let b = StorageBuffer {
                binding: f.get("binding")?,
                slot: f.get("slot")?,
                cb_slot: f.get("cb_slot")?,
                cb_offset: f.get("cb_offset")?,
                flags: f.get("flags")?,
            };
            f.done()?;
            Ok(b)
        };
        let res = Resources {
            key: f.get("key")?,
            stage: f.get("stage")?,
            notes: f.get("notes")?,
            cbufs: f.list("cbufs", cbuf)?,
            sbufs: f.list("sbufs", sbuf)?,
            textures: f.list("textures", texture)?,
            images: f.list("images", texture)?,
            geometry_stride: f.get("geometry_stride")?,
            uses_frag_coord: f.get("uses_frag_coord")?,
            frag_out_map: f.get("frag_out_map")?,
            shared_spill: match f.take("shared_spill") {
                Some(v) => {
                    let mut s = Fields::of(v)?;
                    let spill = SharedSpill {
                        bytes: s.get("bytes")?,
                        workgroup: s.get("workgroup")?,
                    };
                    s.done()?;
                    Some(spill)
                }
                None => None,
            },
            fetch1d: f.opt("fetch1d")?.unwrap_or_default(),
        };
        f.done()?;
        Ok(res)
    }

    /// The text the original writes (no final newline).
    pub fn write(&self) -> String {
        let int = |n: i32| Json::Int(n.into());
        let texture = |t: &Texture| {
            let mut o = object([
                ("binding", int(t.binding)),
                ("type", int(t.kind)),
                ("format", Json::Str(t.format.clone())),
                ("cbuf_slot", int(t.cbuf_slot)),
                ("handle", int(t.handle)),
                ("array", int(t.array)),
                ("separate", Json::Bool(t.separate)),
                ("flags", int(t.flags)),
            ]);
            if let (Json::Object(fields), Some(tbx)) = (&mut o, t.tbx) {
                fields.push(("tbx".to_string(), int(tbx)));
            }
            o
        };
        let cbufs = self.cbufs.iter().map(|b| {
            object([
                ("binding", int(b.binding)),
                ("slot", int(b.slot)),
                ("fixed", int(b.fixed)),
            ])
        });
        let sbufs = self.sbufs.iter().map(|b| {
            object([
                ("binding", int(b.binding)),
                ("slot", int(b.slot)),
                ("cb_slot", int(b.cb_slot)),
                ("cb_offset", int(b.cb_offset)),
                ("flags", int(b.flags)),
            ])
        });
        let mut o = object([
            ("key", Json::Str(self.key.clone())),
            ("stage", Json::Str(self.stage.clone())),
            (
                "notes",
                Json::Array(self.notes.iter().map(|n| Json::Str(n.clone())).collect()),
            ),
            ("cbufs", Json::Array(cbufs.collect())),
            ("sbufs", Json::Array(sbufs.collect())),
            (
                "textures",
                Json::Array(self.textures.iter().map(texture).collect()),
            ),
            (
                "images",
                Json::Array(self.images.iter().map(texture).collect()),
            ),
            ("geometry_stride", int(self.geometry_stride)),
            ("uses_frag_coord", Json::Bool(self.uses_frag_coord)),
            ("frag_out_map", int(self.frag_out_map)),
        ]);
        if let Json::Object(fields) = &mut o {
            if let Some(s) = self.shared_spill {
                let spill = object([
                    ("bytes", Json::Int(s.bytes.into())),
                    ("workgroup", Json::Int(s.workgroup.into())),
                ]);
                fields.push(("shared_spill".to_string(), spill));
            }
            if !self.fetch1d.is_empty() {
                fields.push((
                    "fetch1d".to_string(),
                    Json::Array(self.fetch1d.iter().map(|&n| int(n)).collect()),
                ));
            }
        }
        let mut out = String::new();
        write_json(&mut out, &o, Style::Indented, 0);
        out
    }
}
