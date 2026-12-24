//! Which pipeline cache file a run reads after a shader library update (`vka_pckeep.h`).
//!
//! The cache file's stamp names the library the file was saved with and lists the shaders whose
//! pipelines it holds, each with the hash of its library entry, and an estimate of the stale shaders
//! it also holds. Vulkan's cache finds a pipeline by the driver's hash, so an entry of an older
//! library is never used for a changed shader: it only takes space, and memory when a driver
//! deserializes every object of a cache it opens. Nothing can take single objects out of a cache, so
//! the stale ones are counted instead: a file of another library is read when the shaders it lists
//! that the new library has byte for byte the same outnumber the stale ones by the ratio
//! `DM_VK_PCACHE_KEEP` sets; otherwise the run starts empty.

/// One shader of a stamp: its key and the hash of its library entry.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ent {
    pub key: u64,
    pub hash: u64,
}

/// A stamp as read: the library the file was saved with, whether it lists its shaders, the stale
/// estimate, and the shaders whose pipelines it holds, by key.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct Stamp {
    pub lib: u64,
    pub table: bool,
    pub dead: u64,
    pub ent: Vec<Ent>,
}

/// The most shaders a stamp may list.
const MAX_ENT: u64 = 1 << 24;

impl Stamp {
    /// The stamp's text, read line by line. A stamp whose first line is no library id has no library;
    /// one whose list is cut, malformed or holds a zero hash keeps its library alone.
    pub fn parse(t: &[u8]) -> Stamp {
        let (first, rest) = match t.iter().position(|&b| b == b'\n') {
            Some(i) => (&t[..i], &t[i + 1..]),
            None => (t, &t[..0]),
        };
        let lib = match hex(first) {
            Some(l) => l,
            None => return Stamp::default(),
        };
        let mut s = Stamp { lib, ..Default::default() };
        // The second line: "keep 1 dead <stale> shaders <n>".
        let mut lines = rest.split(|&b| b == b'\n');
        let head = match lines.next() {
            Some(h) => h,
            None => return s,
        };
        let mut w = Words::new(head);
        if w.word() != Some(b"keep") {
            return s;
        }
        w.skip();
        if w.word() != Some(b"1") {
            return s;
        }
        w.skip();
        if w.word() != Some(b"dead") {
            return s;
        }
        let dead = match w.num() {
            Some(d) => d,
            None => return s,
        };
        w.skip();
        if w.word() != Some(b"shaders") {
            return s;
        }
        let cnt = match w.num() {
            Some(c) => c,
            None => return s,
        };
        if cnt > MAX_ENT {
            return s;
        }
        // Then cnt lines of "<key> <entry hash>", by key.
        let mut ent = Vec::new();
        for line in lines {
            if ent.len() as u64 == cnt {
                break;
            }
            let mut w = Words::new(line);
            let (key, h) = match (w.hex(), w.hex()) {
                (Some(k), Some(h)) => (k, h),
                _ => break,
            };
            if h == 0 {
                break;
            }
            ent.push(Ent { key, hash: h });
        }
        if ent.len() as u64 != cnt {
            return s;
        }
        ent.sort_by_key(|e| e.key);
        ent.dedup_by_key(|e| e.key);
        s.table = true;
        s.dead = dead;
        s.ent = ent;
        s
    }
}

/// A line's words: literals and numbers, as `sscanf` reads them (whitespace between, none before).
struct Words<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Words<'a> {
    fn new(b: &'a [u8]) -> Words<'a> {
        Words { b, i: 0 }
    }

    fn skip(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    /// The next literal, as `sscanf` matches one: it must start here, with no whitespace before it.
    fn word(&mut self) -> Option<&'a [u8]> {
        let start = self.i;
        while self.i < self.b.len() && !self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        Some(&self.b[start..self.i])
    }

    /// A decimal number, as `%llu` reads one.
    fn num(&mut self) -> Option<u64> {
        self.skip();
        let start = self.i;
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok()?.parse().ok()
    }

    /// Up to 16 hexadecimal digits, as `%16llx` reads them.
    fn hex(&mut self) -> Option<u64> {
        self.skip();
        let start = self.i;
        let mut n = 0;
        while self.i < self.b.len() && n < 16 && self.b[self.i].is_ascii_hexdigit() {
            n += 1;
            self.i += 1;
        }
        if n == 0 {
            return None;
        }
        let mut v = 0u64;
        for &c in &self.b[start..self.i] {
            v = v.wrapping_mul(16).wrapping_add(u64::from((c as char).to_digit(16)?));
        }
        Some(v)
    }
}

/// A whole line as one hexadecimal number, as `strtoull(p, &end, 16)` reads it: no digits, or more
/// than 16 of them, is no library id.
fn hex(b: &[u8]) -> Option<u64> {
    let mut w = Words::new(b);
    w.skip();
    let start = w.i;
    while w.i < b.len() && b[w.i].is_ascii_hexdigit() {
        w.i += 1;
    }
    // (the C counts the blanks before the digits too)
    if w.i == start || w.i > 16 {
        return None;
    }
    let mut v = 0u64;
    for &c in &b[start..w.i] {
        v = v.wrapping_mul(16).wrapping_add(u64::from((c as char).to_digit(16)?));
    }
    Some(v)
}

/// What a run with library `cur` does with a file whose stamp is old. `keep_pct`: the most stale
/// shaders as a percent of the live ones (0: a file of another library is never read). `hash_of`: the
/// entry hash of a key in `cur`, 0: not in it.
#[derive(Clone)]
pub struct Decision {
    pub what: What,
    /// The shaders the file keeps for this library (empty unless it is read).
    pub out: Stamp,
    /// Of `old`'s list, the shaders the same in `cur`.
    pub live: usize,
    /// Of `old`'s list, the shaders changed or dropped.
    pub changed: usize,
    /// The stale estimate carried on (0 when started empty).
    pub dead: u64,
}

/// What was decided with the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    /// The stamp names this library: read.
    Same,
    /// Another library, its unchanged shaders kept: read.
    Carried,
    /// Another library, a stamp without the shader list: read once, its shaders counted from this run on.
    Unverified,
    /// No stamp: started empty.
    NoStamp,
    /// Another library, with more stale shaders than allowed: started empty.
    Stale,
    /// Another library, `keep_pct` 0: started empty.
    Off,
}

impl What {
    /// Whether the file is read.
    pub fn reads(self) -> bool {
        matches!(self, What::Same | What::Carried | What::Unverified)
    }
}

pub fn decide(old: &Stamp, cur: u64, keep_pct: i32, mut hash_of: impl FnMut(u64) -> u64) -> Decision {
    let mut out = Stamp { lib: cur, table: true, ..Default::default() };
    let mut live = 0;
    let mut changed = 0;
    let mut dead = 0;
    if old.lib == 0 {
        return Decision { what: What::NoStamp, out, live, changed, dead };
    }
    if old.lib == cur {
        out.ent = old.ent.clone();
        live = out.ent.len();
        dead = old.dead;
        out.dead = dead;
        return Decision { what: What::Same, out, live, changed, dead };
    }
    if keep_pct <= 0 {
        return Decision { what: What::Off, out, live, changed, dead };
    }
    if !old.table {
        return Decision { what: What::Unverified, out, live, changed, dead };
    }
    let mut kept = Vec::with_capacity(old.ent.len());
    for e in &old.ent {
        let h = hash_of(e.key);
        if h != 0 && h == e.hash {
            kept.push(*e);
        } else {
            changed += 1;
        }
    }
    live = kept.len();
    let d = old.dead.wrapping_add(changed as u64);
    if kept.is_empty() || d.wrapping_mul(100) > (kept.len() as u64).wrapping_mul(keep_pct as u64) {
        return Decision { what: What::Stale, out, live, changed, dead };
    }
    out.ent = kept;
    out.dead = d;
    dead = d;
    Decision { what: What::Carried, out, live, changed, dead }
}

/// The stamp a save writes: the library, the stale estimate, the shaders the file kept and those this
/// run made (any order: their hashes win).
pub fn format(lib: u64, dead: u64, keep: &[Ent], run: &[Ent]) -> String {
    let mut k = keep.to_vec();
    let mut r = run.to_vec();
    k.sort_by_key(|e| e.key);
    r.sort_by_key(|e| e.key);
    let mut all: Vec<Ent> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < k.len() || j < r.len() {
        // A key of both: this run's hash.
        let e = if j < r.len() && (i >= k.len() || r[j].key <= k[i].key) {
            let e = r[j];
            j += 1;
            while i < k.len() && k[i].key == e.key {
                i += 1;
            }
            e
        } else {
            let e = k[i];
            i += 1;
            e
        };
        if e.hash == 0 {
            continue;
        }
        if all.last().map_or(true, |l| l.key != e.key) {
            all.push(e);
        }
    }
    let mut s = format!("{:016x}\nkeep 1 dead {} shaders {}\n", lib, dead, all.len());
    for e in &all {
        s.push_str(&format!("{:016x} {:016x}\n", e.key, e.hash));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ent_is_sixteen_bytes() {
        assert_eq!(std::mem::size_of::<Ent>(), 16);
    }

    #[test]
    fn a_stamp_of_the_library_only() {
        // An older host wrote one line and reads it.
        let s = Stamp::parse(b"0123456789abcdef");
        assert_eq!(s.lib, 0x0123_4567_89ab_cdef);
        assert!(!s.table);
        assert_eq!(s.dead, 0);
        assert!(s.ent.is_empty());
        // No library id at all.
        assert_eq!(Stamp::parse(b""), Stamp::default());
        assert_eq!(Stamp::parse(b"nope\nkeep 1 dead 0 shaders 0\n"), Stamp::default());
        // More than 16 digits is no library id.
        assert_eq!(Stamp::parse(b"0123456789abcdef0\n"), Stamp::default());
        // Lower case reads the same.
        assert_eq!(Stamp::parse(b"0123456789abcdef").lib, Stamp::parse(b"0123456789ABCDEF").lib);
    }

    #[test]
    fn a_stamp_with_its_list() {
        let s = Stamp::parse(b"abcd\nkeep 1 dead 3 shaders 2\n000000000000000f 11\n0000000000000002 22\n");
        assert_eq!(s.lib, 0xabcd);
        assert!(s.table);
        assert_eq!(s.dead, 3);
        // By key, whatever the order they were listed in.
        assert_eq!(s.ent, vec![Ent { key: 2, hash: 0x22 }, Ent { key: 0xf, hash: 0x11 }]);
        // A list cut short keeps the library alone.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 3 shaders 3\n0000000000000002 22\n");
        assert_eq!(s.lib, 0xabcd);
        assert!(!s.table);
        assert!(s.ent.is_empty());
        // A zero hash ends the list, and the list is then short.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 0 shaders 2\n0000000000000002 00\n0000000000000003 33\n");
        assert!(!s.table);
        // An entry that is not two numbers ends it too.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 0 shaders 2\n0000000000000002 22\nzz\n");
        assert!(!s.table);
        // A stamp that lists no shader is a table of none.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 7 shaders 0\n");
        assert!(s.table);
        assert_eq!(s.dead, 7);
        assert!(s.ent.is_empty());
        // More than 1 << 24 shaders is malformed.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 0 shaders 16777217\n");
        assert!(!s.table);
        // A malformed head line.
        let s = Stamp::parse(b"abcd\nkeep 2 dead 0 shaders 0\n");
        assert!(!s.table);
        let s = Stamp::parse(b"abcd\ndead 0 shaders 0\n");
        assert!(!s.table);
        // Duplicate keys: one entry, the first of them.
        let s = Stamp::parse(b"abcd\nkeep 1 dead 0 shaders 2\n0000000000000002 22\n0000000000000002 33\n");
        assert_eq!(s.ent, vec![Ent { key: 2, hash: 0x22 }]);
    }

    #[test]
    fn decide_reads_what_it_names() {
        let old = Stamp { lib: 7, table: true, dead: 0, ent: vec![Ent { key: 1, hash: 11 }, Ent { key: 2, hash: 22 }] };
        // The same library: its shaders and its stale estimate carry over.
        let d = decide(&old, 7, 50, |_| 0);
        assert_eq!(d.what, What::Same);
        assert!(d.what.reads());
        assert_eq!(d.out.lib, 7);
        assert_eq!(d.out.ent, old.ent);
        assert_eq!(d.live, 2);
        assert_eq!(d.changed, 0);
        assert_eq!(d.dead, 0);
        // Another library, half of it the same: carried, with the stale estimate added.
        let old = Stamp { lib: 7, table: true, dead: 0, ent: vec![Ent { key: 1, hash: 11 }, Ent { key: 2, hash: 22 }] };
        let d = decide(&old, 8, 200, |k| if k == 1 { 11 } else { 0 });
        assert_eq!(d.what, What::Carried);
        assert!(d.what.reads());
        assert_eq!(d.out.ent, vec![Ent { key: 1, hash: 11 }]);
        assert_eq!(d.live, 1);
        assert_eq!(d.changed, 1);
        assert_eq!(d.dead, 1);
        assert_eq!(d.out.dead, 1);
        // All of them changed: nothing is kept, and the file is started empty.
        let d = decide(&old, 8, 50, |_| 0);
        assert_eq!(d.what, What::Stale);
        assert!(!d.what.reads());
        assert!(d.out.ent.is_empty());
        assert_eq!(d.live, 0);
        assert_eq!(d.changed, 2);
        assert_eq!(d.dead, 0);
        // Too many stale for the ratio.
        let old = Stamp { lib: 7, table: true, dead: 9, ent: vec![Ent { key: 1, hash: 11 }] };
        assert_eq!(decide(&old, 8, 50, |_| 0).what, What::Stale);
        assert_eq!(decide(&old, 8, 1000, |k| if k == 1 { 11 } else { 0 }).what, What::Carried);
        assert_eq!(decide(&old, 8, 100, |k| if k == 1 { 11 } else { 0 }).what, What::Stale);
        // keep_pct 0: never read.
        assert_eq!(decide(&old, 8, 0, |_| 0).what, What::Off);
        assert_eq!(decide(&old, 8, -1, |_| 0).what, What::Off);
        // No stamp at all.
        assert_eq!(decide(&Stamp::default(), 8, 50, |_| 0).what, What::NoStamp);
        // A stamp of another library without its list: read once.
        let d = decide(&Stamp { lib: 7, ..Default::default() }, 8, 50, |_| 0);
        assert_eq!(d.what, What::Unverified);
        assert!(d.what.reads());
        assert!(d.out.ent.is_empty());
        assert_eq!(d.out.lib, 8);
        assert!(d.out.table);
    }

    #[test]
    fn format_writes_the_stamp_a_save_writes() {
        let keep = [Ent { key: 5, hash: 55 }, Ent { key: 1, hash: 11 }];
        let run = [Ent { key: 1, hash: 99 }];
        let s = format(0xabcd, 3, &keep, &run);
        assert_eq!(
            s,
            "000000000000abcd\nkeep 1 dead 3 shaders 2\n0000000000000001 0000000000000063\n0000000000000005 0000000000000037\n"
        );
        // A key of both: this run's hash wins, and the kept one is dropped.
        // An entry of no hash is not written.
        let s = format(0, 0, &[Ent { key: 1, hash: 0 }], &[]);
        assert_eq!(s, "0000000000000000\nkeep 1 dead 0 shaders 0\n");
        // A cold cache has no kept shaders and an empty list is written as one.
        let s = format(9, 0, &[], &[]);
        assert_eq!(s, "0000000000000009\nkeep 1 dead 0 shaders 0\n");
        // What format writes, parse reads back.
        let s = format(9, 4, &keep, &run);
        let back = Stamp::parse(s.as_bytes());
        assert_eq!(back.lib, 9);
        assert!(back.table);
        assert_eq!(back.dead, 4);
        assert_eq!(back.ent, vec![Ent { key: 1, hash: 99 }, Ent { key: 5, hash: 55 }]);
    }
}
