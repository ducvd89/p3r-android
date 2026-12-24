//! An update's APK in a folder of its own: `update.part` while it comes, `update.apk` once its size and
//! SHA-256 are the release's, and `update.tsv`, which release they are of. A download that stopped goes on
//! where it stopped; one of another release is deleted. A file is only ever handed out checked.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::update::problem::{Problem, Why};
use crate::update::releases::{Want, allowed};
use p3r_pack::sha256::Sha256;

/// The most an APK may be.
const MAX: u64 = 1 << 30;
/// The room Android needs to copy the whole file when it installs.
const MARGIN: u64 = 64 << 20;
const REDIRECTS: usize = 5;
const TRIES: u32 = 4;
const CHUNK: usize = 1 << 16;
/// A record longer than this is no record.
const RECORD: u64 = 1 << 16;

const PART: &str = "update.part";
const APK: &str = "update.apk";
const META: &str = "update.tsv";
const NEW: &str = "update.tsv.new";

/// One HTTP answer, its redirects not followed.
pub trait Answer {
    fn code(&self) -> i32;
    fn header(&self, name: &str) -> Option<String>;
    /// The next bytes of the body, 0 at the end.
    fn read(&mut self, into: &mut [u8]) -> Result<usize, Problem>;
}

/// An https GET of an address: from a byte on, and with the tag of the file that part is of when there is one.
pub trait Web {
    fn get(&mut self, url: &str, from: u64, etag: Option<&str>) -> Result<Box<dyn Answer>, Problem>;
}

/// What the download needs from the device.
pub trait Device {
    /// Bytes free where the folder is.
    fn free(&self) -> u64;
    /// Fails when this network may not be used; asked before each connection.
    fn network(&self) -> Result<(), Problem>;
    fn sleep(&self, ms: u64);
    fn now_seconds(&self) -> i64;
    fn stopped(&self) -> bool;
    fn progress(&mut self, done: u64, total: u64);
}

/// The release's APK, downloaded and checked; what is in the folder already is used. Stops with
/// CANCELLED soon after the device says so. Never hands out a file whose bytes are not the release's.
pub fn run(dir: &Path, want: &Want, web: &mut dyn Web, device: &mut dyn Device) -> Result<PathBuf, Problem> {
    if !hex64(&want.sha256) {
        return Err(Problem::new(Why::NoChecksum, &want.name));
    }
    if want.size > MAX {
        return Err(Problem::new(Why::TooBig, format!("{} bytes", want.size)));
    }
    if want.size == 0 {
        return Err(Problem::new(Why::NoChecksum, "no size"));
    }
    if !allowed(&want.url) {
        return Err(Problem::new(Why::Host, plain(&want.url)));
    }
    if !dir.is_dir() && fs::create_dir_all(dir).is_err() {
        return Err(Problem::new(Why::NotWritten, format!("cannot make {}", dir.display())));
    }
    if !same(kept(dir), want) {
        clear(dir);
    }
    let apk = dir.join(APK);
    let part = dir.join(PART);
    if apk.is_file() {
        if length(&apk) == want.size && hash(&apk).as_deref() == Some(want.sha256.as_str()) {
            return Ok(apk);
        }
        let _ = fs::remove_file(&apk);
    }
    if length(&part) > want.size {
        let _ = fs::remove_file(&part);
    }
    let need = want.size - length(&part) + want.size + MARGIN;
    let free = device.free();
    if free < need {
        return Err(Problem::space(need, free));
    }
    write(dir, want, etag(dir).as_deref())?;

    // bytes of an earlier run: a wrong checksum may be theirs, so the whole file is asked for once more
    let mut resumed = length(&part) > 0;
    loop {
        fetch(dir, want, web, device)?;
        let got = hash(&part).ok_or_else(|| Problem::new(Why::NotWritten, "the part cannot be read"))?;
        if got == want.sha256 {
            break;
        }
        let _ = fs::remove_file(&part);
        write(dir, want, None)?;
        if !resumed {
            clear(dir);
            return Err(Problem::new(Why::Mismatch, format!("SHA-256 {}, the release says {}", got, want.sha256)));
        }
        resumed = false;
    }
    fs::rename(&part, &apk).map_err(|e| Problem::new(Why::NotWritten, e.to_string()))?;
    Ok(apk)
}

/// Fails unless the file's size and SHA-256 are the release's: read again just before it goes to the
/// installer, since a download that was checked may wait there and change.
pub fn verify(apk: &Path, want: &Want) -> Result<(), Problem> {
    if !hex64(&want.sha256) {
        return Err(Problem::new(Why::NoChecksum, &want.name));
    }
    if !apk.is_file() {
        return Err(Problem::new(Why::Mismatch, "the file is gone"));
    }
    let size = length(apk);
    if size != want.size {
        return Err(Problem::new(Why::Mismatch, format!("{} bytes of {}", size, want.size)));
    }
    let got = hash(apk).ok_or_else(|| Problem::new(Why::Mismatch, "not readable"))?;
    if got != want.sha256 {
        return Err(Problem::new(Why::Mismatch, format!("SHA-256 {}, the release says {}", got, want.sha256)));
    }
    Ok(())
}

/// The release the folder's files are of, None when there are none or the record is not readable.
pub fn kept(dir: &Path) -> Option<Want> {
    let m = record(dir);
    let tag = m.get("tag")?.clone();
    let name = m.get("name")?.clone();
    let url = m.get("url")?.clone();
    let sha256 = m.get("sha256")?.clone();
    let size: u64 = m.get("size")?.parse().ok()?;
    if size == 0 {
        return None;
    }
    Some(Want { tag, name, url, size, sha256 })
}

/// The bytes in hand of this release: of the part, or all when the whole file is there (not checked here).
pub fn have(dir: &Path, want: &Want) -> u64 {
    if !same(kept(dir), want) {
        return 0;
    }
    let whole = length(&dir.join(APK));
    if whole == want.size {
        return whole;
    }
    length(&dir.join(PART)).min(want.size)
}

/// Deletes the folder's files; true when nothing is left.
pub fn clear(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    let mut ok = true;
    for e in entries.flatten() {
        if fs::remove_file(e.path()).is_err() {
            ok = false;
        }
    }
    ok
}

fn same(kept: Option<Want>, want: &Want) -> bool {
    match kept {
        Some(k) => k.tag == want.tag && k.size == want.size && k.sha256 == want.sha256,
        None => false,
    }
}

/// Fills the part to the release's size.
fn fetch(dir: &Path, want: &Want, web: &mut dyn Web, device: &mut dyn Device) -> Result<(), Problem> {
    let part = dir.join(PART);
    let mut last: Problem;
    let mut most = length(&part);
    let mut tries = 0u32;
    while length(&part) < want.size {
        if device.stopped() {
            return Err(Problem::new(Why::Cancelled, ""));
        }
        device.network()?;
        if tries > 0 {
            device.sleep(1000u64 << (tries - 1));
            if device.stopped() {
                return Err(Problem::new(Why::Cancelled, ""));
            }
        }
        match once(dir, want, web, device) {
            Ok(()) => last = Problem::new(Why::Slow, format!("the answer ended at {} of {}", length(&part), want.size)),
            Err(e) => {
                if !matches!(e.why, Why::Server | Why::Slow | Why::Offline) {
                    return Err(e);
                }
                last = e;
            }
        }
        if length(&part) >= want.size {
            break;
        }
        // it moves on: only tries that bring nothing new count, and a start over brings nothing new
        tries = if length(&part) > most { 1 } else { tries + 1 };
        most = most.max(length(&part));
        if tries >= TRIES {
            return Err(last);
        }
    }
    if length(&part) != want.size {
        return Err(Problem::new(Why::Mismatch, format!("{} bytes of {}", length(&part), want.size)));
    }
    Ok(())
}

/// One connection: the redirects, then the body into the part.
fn once(dir: &Path, want: &Want, web: &mut dyn Web, device: &mut dyn Device) -> Result<(), Problem> {
    let part = dir.join(PART);
    let mut from = length(&part);
    let mut url = want.url.clone();
    let etag = etag(dir);
    for hop in 0..=REDIRECTS {
        if !allowed(&url) {
            return Err(Problem::new(Why::Host, plain(&url)));
        }
        let mut answer = web.get(&url, from, if from > 0 { etag.as_deref() } else { None })?;
        let code = answer.code();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let to = answer.header("Location");
            if hop >= REDIRECTS || to.is_none() {
                return Err(Problem::new(Why::Server, too_many(code, &to)));
            }
            url = resolve(&url, to.as_deref().unwrap().trim()).ok_or_else(|| Problem::new(Why::Host, "a location that is no address"))?;
            continue;
        }
        if code == 416 && from > 0 {
            // GitHub has no such part: from the start
            let _ = fs::remove_file(&part);
            write(dir, want, None)?;
            return Ok(());
        }
        if code == 403 || code == 429 {
            return Err(limited(&*answer, device.now_seconds()));
        }
        if code == 404 || code == 410 {
            return Err(Problem::new(Why::Gone, format!("HTTP {}", code)));
        }
        if code != 200 && code != 206 {
            return Err(Problem::new(Why::Server, format!("HTTP {}", code)));
        }
        if let Some(t) = answer.header("Content-Type") {
            if t.to_ascii_lowercase().starts_with("text/html") {
                return Err(Problem::new(Why::Host, "a page, not a file"));
            }
        }
        if code == 206 {
            let range = answer.header("Content-Range");
            let right = range.as_deref().is_some_and(|r| {
                let r = r.trim();
                r.starts_with(&format!("bytes {}-", from)) && r.ends_with(&format!("/{}", want.size))
            });
            if !right {
                // another part, or of another file
                let _ = fs::remove_file(&part);
                write(dir, want, None)?;
                return Ok(());
            }
        }
        if code == 200 {
            from = 0;
        }
        let tag = answer.header("ETag");
        if tag.as_deref() != etag.as_deref() {
            write(dir, want, tag.as_deref())?;
        }
        return copy(&mut *answer, &part, from, want, device);
    }
    Err(Problem::new(Why::Server, "too many"))
}

fn too_many(code: i32, to: &Option<String>) -> String {
    match to {
        None => format!("HTTP {} without a location", code),
        Some(_) => format!("HTTP {}: too many", code),
    }
}

/// A location as an address of its own: an absolute address, `//host/path` or `/path` of the one before;
/// any other form is no address.
fn resolve(from: &str, to: &str) -> Option<String> {
    if let Some(rest) = to.strip_prefix("//") {
        return Some(format!("{}{}", &from[..scheme_end(from)?], rest));
    }
    if to.starts_with('/') {
        let host = &from[scheme_end(from)?..];
        let cut = host.find(['/', '?', '#']).unwrap_or(host.len());
        return Some(format!("https://{}{}", &host[..cut], to));
    }
    if to.contains("://") {
        return Some(to.to_string());
    }
    None
}

/// Where the scheme of an address ends.
fn scheme_end(url: &str) -> Option<usize> {
    url.find("://").map(|i| i + 3)
}

fn limited(answer: &dyn Answer, now: i64) -> Problem {
    let after = answer.header("Retry-After");
    let reset = answer.header("X-RateLimit-Reset");
    let until = match after.as_deref() {
        // a date instead of seconds names no time here
        Some(a) => a.trim().parse().map_or(0, |s: i64| now.saturating_add(s)),
        None => match (reset.as_deref(), answer.header("X-RateLimit-Remaining").as_deref()) {
            (Some(r), Some("0")) => r.trim().parse().unwrap_or(0),
            _ => 0,
        },
    };
    Problem::busy(until, now, format!("HTTP {}", answer.code()))
}

/// The body into the part, from where the part is; more bytes than the release says are not its file.
fn copy(answer: &mut dyn Answer, part: &Path, from: u64, want: &Want, device: &mut dyn Device) -> Result<(), Problem> {
    let mut out = OpenOptions::new()
        .write(true)
        .create(true)
        .append(from > 0)
        .truncate(from == 0)
        .open(part)
        .map_err(|e| full(&e))?;
    let mut done = from;
    let mut shown = from;
    let mut buf = [0u8; CHUNK];
    device.progress(done, want.size);
    loop {
        let n = answer.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if device.stopped() {
            return Err(Problem::new(Why::Cancelled, ""));
        }
        if done + n as u64 > want.size {
            drop(out);
            let _ = fs::remove_file(part);
            return Err(Problem::new(Why::Mismatch, format!("more than {} bytes", want.size)));
        }
        out.write_all(&buf[..n]).map_err(|e| full(&e))?;
        done += n as u64;
        if done - shown >= 256 << 10 {
            shown = done;
            device.progress(done, want.size);
        }
    }
    out.sync_all().map_err(|e| full(&e))?;
    device.progress(done, want.size);
    Ok(())
}

fn full(e: &std::io::Error) -> Problem {
    let why = if e.raw_os_error() == Some(libc::ENOSPC) { Why::NoSpace } else { Why::NotWritten };
    Problem::new(why, e.to_string())
}

/// A file's SHA-256, or None when it cannot be read.
fn hash(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut s = Sha256::new();
    let mut buf = [0u8; CHUNK];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        s.update(&buf[..n]);
    }
    Some(hex(&s.finish()))
}

const HEX: [u8; 16] = *b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(*b >> 4) as usize] as char);
        s.push(HEX[(*b & 15) as usize] as char);
    }
    s
}

fn length(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// 64 lower-case hex digits, as `hex` writes them.
fn hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An address without its query, which can hold a signature.
fn plain(url: &str) -> String {
    match url.find('?') {
        Some(i) => url[..i].to_string(),
        None => url.to_string(),
    }
}

fn etag(dir: &Path) -> Option<String> {
    record(dir).get("etag").cloned()
}

/// The folder's record, as the pairs it holds.
fn record(dir: &Path) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Ok(bytes) = fs::read(dir.join(META)) else {
        return map;
    };
    if bytes.len() as u64 > RECORD {
        return map;
    }
    for line in String::from_utf8_lossy(&bytes).split('\n') {
        if let Some(t) = line.find('\t') {
            if t > 0 {
                map.insert(line[..t].to_string(), line[t + 1..].to_string());
            }
        }
    }
    map
}

fn write(dir: &Path, want: &Want, etag: Option<&str>) -> Result<(), Problem> {
    let mut s = format!(
        "tag\t{}\nname\t{}\nurl\t{}\nsize\t{}\nsha256\t{}\n",
        line(&want.tag),
        line(&want.name),
        plain(&want.url),
        want.size,
        want.sha256
    );
    if let Some(e) = etag {
        if !e.starts_with("W/") {
            s.push_str(&format!("etag\t{}\n", line(e)));
        }
    }
    let tmp = dir.join(NEW);
    fs::write(&tmp, s.as_bytes()).map_err(|e| full(&e))?;
    fs::rename(&tmp, dir.join(META)).map_err(|e| full(&e))?;
    Ok(())
}

fn line(s: &str) -> String {
    s.chars().map(|c| if c == '\t' || c == '\r' || c == '\n' { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // ---- a fake web, with a list of answers that checks each request ----

    struct Fake {
        answers: Vec<Result<Box<dyn Answer>, Problem>>,
        asked: Vec<(String, u64, Option<String>)>,
    }

    impl Fake {
        fn new(answers: Vec<Result<Box<dyn Answer>, Problem>>) -> Self {
            Fake { answers, asked: vec![] }
        }
        /// The address, the byte it starts from and the tag of the file, of every request.
        fn asked(&self) -> Vec<(String, u64, Option<String>)> {
            self.asked.clone()
        }
    }

    impl Web for Fake {
        fn get(&mut self, url: &str, from: u64, etag: Option<&str>) -> Result<Box<dyn Answer>, Problem> {
            self.asked.push((url.to_string(), from, etag.map(|e| e.to_string())));
            if self.answers.is_empty() {
                return Err(Problem::new(Why::Slow, "no answer left"));
            }
            self.answers.remove(0)
        }
    }

    struct Body {
        code: i32,
        headers: Vec<(String, String)>,
        data: Vec<u8>,
        at: usize,
    }

    impl Body {
        fn new(code: i32, data: Vec<u8>) -> Self {
            Body {
                code,
                headers: vec![],
                data,
                at: 0,
            }
        }
        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }
    }

    impl Answer for Body {
        fn code(&self) -> i32 {
            self.code
        }
        fn header(&self, name: &str) -> Option<String> {
            self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
        }
        fn read(&mut self, into: &mut [u8]) -> Result<usize, Problem> {
            let n = (self.data.len() - self.at).min(into.len());
            into[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    fn ok(code: i32, data: Vec<u8>) -> Result<Box<dyn Answer>, Problem> {
        Ok(Box::new(Body::new(code, data)))
    }

    fn range(from: u64, to: u64, size: u64, data: Vec<u8>, etag: &str) -> Result<Box<dyn Answer>, Problem> {
        Ok(Box::new(
            Body::new(206, data)
                .header("Content-Range", &format!("bytes {}-{}/{}", from, to, size))
                .header("ETag", etag),
        ))
    }

    fn broken(why: Why) -> Result<Box<dyn Answer>, Problem> {
        Err(Problem::new(why, "the connection broke"))
    }

    // ---- a fake device ----

    struct Dev {
        free: u64,
        stopped: bool,
        now: i64,
        blocked: Option<Problem>,
        sleeps: RefCell<Vec<u64>>,
        marks: Vec<(u64, u64)>,
    }

    impl Dev {
        fn new(free: u64) -> Self {
            Dev {
                free,
                stopped: false,
                now: 1_000,
                blocked: None,
                sleeps: RefCell::new(vec![]),
                marks: vec![],
            }
        }
        fn slept(&self) -> Vec<u64> {
            self.sleeps.borrow().clone()
        }
    }

    impl Device for Dev {
        fn free(&self) -> u64 {
            self.free
        }
        fn network(&self) -> Result<(), Problem> {
            match &self.blocked {
                None => Ok(()),
                Some(p) => Err(p.clone()),
            }
        }
        fn sleep(&self, ms: u64) {
            self.sleeps.borrow_mut().push(ms);
        }
        fn now_seconds(&self) -> i64 {
            self.now
        }
        fn stopped(&self) -> bool {
            self.stopped
        }
        fn progress(&mut self, done: u64, total: u64) {
            self.marks.push((done, total));
        }
    }

    // ---- a folder of its own per test ----

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("p3r-download-{}-{}", name, std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn want(size: u64, sha: &str) -> Want {
        Want {
            tag: "v0.1.3".to_string(),
            name: "P3R.apk".to_string(),
            url: "https://github.com/owner/repo/releases/download/v0.1.3/P3R.apk".to_string(),
            size,
            sha256: sha.to_string(),
        }
    }

    fn sha_of(bytes: &[u8]) -> String {
        hex(&p3r_pack::sha256::digest(bytes))
    }

    fn part(dir: &Path) -> PathBuf {
        dir.join(PART)
    }

    fn apk(dir: &Path) -> PathBuf {
        dir.join(APK)
    }

    fn meta(dir: &Path) -> PathBuf {
        dir.join(META)
    }

    fn write_part(dir: &Path, bytes: &[u8]) {
        fs::write(part(dir), bytes).unwrap();
    }

    fn record_of(dir: &Path, w: &Want, etag: Option<&str>) {
        let mut s = format!("tag\tv0.1.3\nname\tP3R.apk\nurl\t{}\nsize\t{}\nsha256\t{}\n", w.url, w.size, w.sha256);
        if let Some(e) = etag {
            s.push_str(&format!("etag\t{}\n", e));
        }
        fs::write(meta(dir), s).unwrap();
    }

    #[test]
    fn a_whole_file_in_one_answer() {
        let b = Temp::new("whole");
        let data = b"one apk".to_vec();
        let w = want(data.len() as u64, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(got, apk(&b.0));
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 0, None)]);
        assert_eq!(kept(&b.0), Some(w.clone()));
        assert_eq!(have(&b.0, &w), data.len() as u64);
        // and it is not asked for again
        let mut web = Fake::new(vec![]);
        assert_eq!(run(&b.0, &w, &mut web, &mut dev).unwrap(), apk(&b.0));
        assert_eq!(web.asked(), vec![]);
        verify(&apk(&b.0), &w).unwrap();
    }

    #[test]
    fn a_resume_goes_on_where_it_stopped() {
        let b = Temp::new("resume");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        write_part(&b.0, &data[..4]);
        record_of(&b.0, &w, Some("t0"));
        let mut web = Fake::new(vec![range(4, 9, 10, data[4..].to_vec(), "t1")]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 4, Some("t0".to_string()))]);
        // the new tag is kept
        assert!(fs::read_to_string(meta(&b.0)).unwrap().contains("etag\tt1\n"));
    }

    #[test]
    fn a_tag_is_only_asked_for_when_the_file_is_there() {
        let b = Temp::new("etag");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        write_part(&b.0, &data[..4]);
        record_of(&b.0, &w, Some("t0"));
        let mut web = Fake::new(vec![range(4, 9, 10, data[4..].to_vec(), "t0")]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        // the tag of the file that is there is sent, and the same tag is not written again
        assert_eq!(web.asked(), vec![(w.url.clone(), 4, Some("t0".to_string()))]);
        assert!(fs::read_to_string(meta(&b.0)).unwrap().contains("etag\tt0\n"));
    }

    #[test]
    fn a_weak_tag_is_not_kept() {
        let b = Temp::new("weak");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![Ok(Box::new(Body::new(200, data.clone()).header("ETag", "W/\"abc\"")))]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert!(!fs::read_to_string(meta(&b.0)).unwrap().contains("etag"));
    }

    #[test]
    fn a_wrong_range_starts_over() {
        let b = Temp::new("range");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        write_part(&b.0, &data[..4]);
        record_of(&b.0, &w, None);
        let mut web = Fake::new(vec![
            Ok(Box::new(Body::new(206, data[4..].to_vec()).header("Content-Range", "bytes 0-9/10"))),
            ok(200, data.clone()),
        ]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 4, None), (w.url.clone(), 0, None)]);
    }

    #[test]
    fn a_416_starts_over() {
        let b = Temp::new("416");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        write_part(&b.0, &data[..4]);
        record_of(&b.0, &w, None);
        let mut web = Fake::new(vec![ok(416, vec![]), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 4, None), (w.url.clone(), 0, None)]);
    }

    #[test]
    fn a_416_of_a_whole_file_is_an_error() {
        let b = Temp::new("416whole");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(416, vec![]), ok(416, vec![]), ok(416, vec![]), ok(416, vec![])]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Server);
        assert_eq!(e.detail, "HTTP 416");
    }

    #[test]
    fn redirects_are_followed_and_checked() {
        let b = Temp::new("redirect");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk".to_string();
        let mut web = Fake::new(vec![
            Ok(Box::new(Body::new(302, vec![]).header("Location", "//objects.githubusercontent.com/a.apk"))),
            ok(200, data.clone()),
        ]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(
            web.asked(),
            vec![
                ("https://github.com/a.apk".to_string(), 0, None),
                ("https://objects.githubusercontent.com/a.apk".to_string(), 0, None),
            ]
        );
    }

    #[test]
    fn a_relative_location_is_resolved() {
        let b = Temp::new("relative");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk".to_string();
        let mut web = Fake::new(vec![Ok(Box::new(Body::new(302, vec![]).header("Location", "/b.apk"))), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(web.asked()[1].0, "https://github.com/b.apk");
    }

    #[test]
    fn too_many_redirects() {
        let b = Temp::new("hops");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk".to_string();
        // six hops in one connection, and the connection is tried four times
        let mut answers: Vec<Result<Box<dyn Answer>, Problem>> = vec![];
        for _ in 0..24 {
            answers.push(Ok(Box::new(Body::new(302, vec![]).header("Location", "https://github.com/a.apk"))));
        }
        let mut web = Fake::new(answers);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Server);
        assert_eq!(e.detail, "HTTP 302: too many");
        assert_eq!(web.asked().len(), 24);
    }

    #[test]
    fn a_redirect_without_a_location() {
        let b = Temp::new("noloc");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(302, vec![]), ok(302, vec![]), ok(302, vec![]), ok(302, vec![])]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Server);
        assert_eq!(e.detail, "HTTP 302 without a location");
    }

    #[test]
    fn a_location_that_is_no_address() {
        let b = Temp::new("badloc");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk".to_string();
        let mut web = Fake::new(vec![Ok(Box::new(Body::new(302, vec![]).header("Location", "a.apk"))), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Host);
        assert_eq!(e.detail, "a location that is no address");
    }

    #[test]
    fn a_redirect_to_a_host_that_is_not_allowed() {
        let b = Temp::new("host");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk".to_string();
        let mut web = Fake::new(vec![
            Ok(Box::new(Body::new(302, vec![]).header("Location", "https://evil.test/a.apk"))),
            ok(200, data.clone()),
        ]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Host);
        assert_eq!(e.detail, "https://evil.test/a.apk");
    }

    #[test]
    fn an_address_is_never_written_with_its_query() {
        let b = Temp::new("query");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk?sig=secret".to_string();
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        let record = fs::read_to_string(meta(&b.0)).unwrap();
        assert!(record.contains("url\thttps://github.com/a.apk\n"), "{}", record);
        assert!(!record.contains("secret"));
    }

    #[test]
    fn the_answers_of_github() {
        let b = Temp::new("codes");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        for (code, why, detail) in [
            (403, Why::Busy, "HTTP 403"),
            (429, Why::Busy, "HTTP 429"),
            (404, Why::Gone, "HTTP 404"),
            (410, Why::Gone, "HTTP 410"),
            (500, Why::Server, "HTTP 500"),
        ] {
            let mut answers = vec![];
            for _ in 0..TRIES {
                answers.push(ok(code, vec![]));
            }
            let mut web = Fake::new(answers);
            let mut dev = Dev::new(1 << 30);
            let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
            assert_eq!(e.why, why, "{}", code);
            assert_eq!(e.detail, detail, "{}", code);
            assert_eq!(web.asked().len(), if code == 500 { 4 } else { 1 }, "{}", code);
        }
    }

    #[test]
    fn a_busy_answer_says_when_to_come_back() {
        let b = Temp::new("busy");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![Ok(Box::new(Body::new(429, vec![]).header("Retry-After", "120").header("X-RateLimit-Reset", "99999")))]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Busy);
        assert_eq!(e.text, "Try again in 2 minutes, or use another network.");
        assert_eq!(e.detail, "HTTP 429");
    }

    #[test]
    fn a_rate_limit_reset_is_used_when_no_retry_is_named() {
        let b = Temp::new("reset");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![Ok(Box::new(
            Body::new(403, vec![]).header("X-RateLimit-Reset", "1120").header("X-RateLimit-Remaining", "0"),
        ))]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.text, "Try again in 2 minutes, or use another network.");
    }

    #[test]
    fn a_page_is_not_a_file() {
        let b = Temp::new("html");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![Ok(Box::new(Body::new(200, data.clone()).header("Content-Type", "text/html; charset=utf-8")))]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Host);
        assert_eq!(e.detail, "a page, not a file");
    }

    #[test]
    fn more_bytes_than_the_release_says() {
        let b = Temp::new("more");
        let data = b"abcdefghijk".to_vec();
        let w = want(10, &sha_of(b"abcdefghij"));
        let mut web = Fake::new(vec![ok(200, data)]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert_eq!(e.detail, "more than 10 bytes");
        assert!(!part(&b.0).exists(), "the part is deleted");
    }

    #[test]
    fn a_wrong_checksum_of_a_resumed_file_asks_for_it_all_once_more() {
        let b = Temp::new("resumed");
        let good = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&good));
        // the part of an earlier run holds the wrong bytes
        write_part(&b.0, b"XXXX");
        record_of(&b.0, &w, None);
        let mut web = Fake::new(vec![ok(200, b"XXXXXXXXXX".to_vec()), ok(200, good.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), good);
        assert_eq!(web.asked(), vec![(w.url.clone(), 4, None), (w.url.clone(), 0, None)]);
    }

    #[test]
    fn a_wrong_checksum_that_is_not_resumed_fails() {
        let b = Temp::new("mismatch");
        let good = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&good));
        let mut web = Fake::new(vec![ok(200, b"XXXXXXXXXX".to_vec())]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert_eq!(e.detail, format!("SHA-256 {}, the release says {}", sha_of(b"XXXXXXXXXX"), w.sha256));
        assert!(!apk(&b.0).exists());
        assert!(!part(&b.0).exists(), "the folder is cleared");
    }

    #[test]
    fn four_tries_that_bring_nothing_new() {
        let b = Temp::new("tries");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, vec![]), ok(200, vec![]), ok(200, vec![]), ok(200, vec![])]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Slow);
        assert_eq!(e.detail, "the answer ended at 0 of 10");
        assert_eq!(web.asked().len(), 4);
        // and it waits between them
        assert_eq!(dev.slept(), vec![1000, 2000, 4000]);
    }

    #[test]
    fn a_try_that_moves_on_does_not_count() {
        let b = Temp::new("moves");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data[..3].to_vec()), ok(200, data[..6].to_vec()), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked().len(), 3);
    }

    #[test]
    fn a_server_error_is_tried_again() {
        let b = Temp::new("server");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![Err(Problem::new(Why::Server, "HTTP 500")), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
    }

    #[test]
    fn a_secure_error_is_not_tried_again() {
        let b = Temp::new("secure");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![broken(Why::Secure), ok(200, data)]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Secure);
        assert_eq!(web.asked().len(), 1);
    }

    #[test]
    fn an_answer_that_ends_early_is_tried_again() {
        let b = Temp::new("short");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data[..4].to_vec()), ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 0, None), (w.url.clone(), 4, None)]);
    }

    #[test]
    fn the_space_that_is_needed() {
        let b = Temp::new("space");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data)]);
        let mut dev = Dev::new(10);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::NoSpace);
        // the rest, the copy Android makes, and the margin
        assert_eq!(e.detail, "67108884 needed, 10 free");
        assert!(e.text.starts_with("The update needs 64 MB free, and 1 MB are."));
    }

    #[test]
    fn a_disk_that_is_full_is_told_by_its_error_number() {
        assert_eq!(full(&std::io::Error::from_raw_os_error(28)).why, Why::NoSpace);
        assert_eq!(full(&std::io::Error::from_raw_os_error(5)).why, Why::NotWritten);
        // a file system that cannot be synced is no space either
        assert_eq!(full(&std::io::Error::from_raw_os_error(27)).why, Why::NotWritten);
        assert_eq!(full(&std::io::Error::from_raw_os_error(27)).why, Why::NotWritten);
    }

    #[test]
    fn a_network_that_may_not_be_used() {
        let b = Temp::new("metered");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data)]);
        let mut dev = Dev::new(1 << 30);
        dev.blocked = Some(Problem::new(Why::Metered, ""));
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Metered);
        assert_eq!(web.asked().len(), 0, "nothing was asked for");
    }

    #[test]
    fn the_record_is_of_this_release_and_nothing_is_left_of_it() {
        let b = Temp::new("record-form");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.url = "https://github.com/a.apk?sig=secret".to_string();
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(
            fs::read_to_string(meta(&b.0)).unwrap(),
            format!("tag\tv0.1.3\nname\tP3R.apk\nurl\thttps://github.com/a.apk\nsize\t10\nsha256\t{}\n", w.sha256)
        );
        let mut left: Vec<String> = fs::read_dir(&b.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        left.sort();
        assert_eq!(left, vec!["update.apk".to_string(), "update.tsv".to_string()]);
    }

    #[test]
    fn a_stopped_download_keeps_what_is_there() {
        let b = Temp::new("stopped");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data[..4].to_vec())]);
        let mut dev = Dev::new(1 << 30);
        dev.stopped = true;
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Cancelled);
        assert_eq!(e.detail, "");
        assert_eq!(web.asked().len(), 0, "nothing was asked for");
    }

    #[test]
    fn a_file_of_another_release_is_deleted() {
        let b = Temp::new("other");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        fs::write(part(&b.0), b"old").unwrap();
        fs::write(apk(&b.0), b"old").unwrap();
        fs::write(meta(&b.0), "tag\tv0.1.2\n").unwrap();
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(kept(&b.0), Some(w.clone()));
    }

    #[test]
    fn a_download_of_an_older_app_goes_on() {
        let b = Temp::new("older");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        // a record with no url: a download begun by an older app
        write_part(&b.0, &data[..4]);
        fs::write(meta(&b.0), "tag\tv0.1.3\nname\tP3R.apk\nsize\t10\nsha256\t\n").unwrap();
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        // it was not taken for this release: from the start
        assert_eq!(web.asked(), vec![(w.url.clone(), 0, None)]);
    }

    #[test]
    fn a_part_longer_than_the_release_is_deleted() {
        let b = Temp::new("long");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        write_part(&b.0, b"0123456789extra");
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        assert_eq!(web.asked(), vec![(w.url.clone(), 0, None)]);
    }

    #[test]
    fn what_is_in_hand() {
        let b = Temp::new("have");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        assert_eq!(have(&b.0, &w), 0);
        write_part(&b.0, &data[..4]);
        record_of(&b.0, &w, Some("t0"));
        assert_eq!(have(&b.0, &w), 4);
        fs::write(apk(&b.0), &data).unwrap();
        assert_eq!(have(&b.0, &w), 10);
        let other = Want { tag: "v0.1.4".to_string(), ..w };
        assert_eq!(have(&b.0, &other), 0);
    }

    #[test]
    fn clear_removes_the_files() {
        let b = Temp::new("clear");
        fs::write(part(&b.0), b"x").unwrap();
        fs::write(apk(&b.0), b"x").unwrap();
        fs::write(meta(&b.0), b"x").unwrap();
        assert!(clear(&b.0));
        assert_eq!(fs::read_dir(&b.0).unwrap().count(), 0);
        assert!(clear(&b.0), "an empty folder is clear");
        assert!(clear(Path::new("/no/such/folder")), "nothing is left of nothing");
    }

    #[test]
    fn a_record_that_is_not_readable() {
        let b = Temp::new("record");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        fs::write(meta(&b.0), b"\xff\xfe tag\tv0.1.3\n").unwrap();
        assert_eq!(kept(&b.0), None);
        // longer than a record is no record
        let long = "x".repeat(RECORD as usize + 1);
        fs::write(meta(&b.0), long.as_bytes()).unwrap();
        assert_eq!(kept(&b.0), None);
        // a size that is no number, or not above 0
        for size in ["abc", "0", "-1"] {
            fs::write(meta(&b.0), format!("tag\tv0.1.3\nname\tP3R.apk\nurl\t{}\nsize\t{}\nsha256\t{}\n", w.url, size, w.sha256)).unwrap();
            assert_eq!(kept(&b.0), None, "{}", size);
        }
        record_of(&b.0, &w, Some("t0"));
        assert_eq!(kept(&b.0), Some(w.clone()));
    }

    #[test]
    fn a_file_that_is_not_the_release_is_never_handed_out() {
        // one byte of the part is wrong
        let b = Temp::new("flip-part");
        let good = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&good));
        let mut bad = good.clone();
        bad[3] = b'Z';
        write_part(&b.0, &bad[..4]);
        record_of(&b.0, &w, None);
        let mut web = Fake::new(vec![ok(200, bad.clone()), ok(200, bad.clone())]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert!(!apk(&b.0).exists());

        // one byte of the finished file is wrong
        let b = Temp::new("flip-apk");
        let mut bad = good.clone();
        bad[7] = b'Z';
        fs::write(apk(&b.0), &bad).unwrap();
        let mut web = Fake::new(vec![ok(200, good.clone())]);
        let mut dev = Dev::new(1 << 30);
        let got = run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(fs::read(&got).unwrap(), good, "the bad file was taken again");
        verify(&apk(&b.0), &w).unwrap();

        // the answer itself is wrong
        let b = Temp::new("flip-answer");
        let mut bad = good.clone();
        bad[0] = b'Z';
        let mut web = Fake::new(vec![ok(200, bad.clone()), ok(200, bad)]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert!(!apk(&b.0).exists());
        assert!(verify(&apk(&b.0), &w).is_err());
    }

    #[test]
    fn a_release_that_cannot_be_checked() {
        let b = Temp::new("nosh");
        let data = b"abcdefghij".to_vec();
        let mut w = want(10, &sha_of(&data));
        w.sha256 = "abc".to_string();
        let mut web = Fake::new(vec![ok(200, data.clone())]);
        let mut dev = Dev::new(1 << 30);
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::NoChecksum);
        assert_eq!(e.detail, "P3R.apk");
        assert_eq!(web.asked().len(), 0);
        assert!(verify(&apk(&b.0), &w).is_err());

        let mut w = want(10, &sha_of(&data));
        w.size = 0;
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::NoChecksum);
        assert_eq!(e.detail, "no size");

        let w = want(MAX + 1, &sha_of(&data));
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::TooBig);
        assert_eq!(e.detail, format!("{} bytes", MAX + 1));

        let mut w = want(10, &sha_of(&data));
        w.url = "https://evil.test/a.apk".to_string();
        let e = run(&b.0, &w, &mut web, &mut dev).unwrap_err();
        assert_eq!(e.why, Why::Host);
        assert_eq!(e.detail, "https://evil.test/a.apk");
    }

    #[test]
    fn verify_of_a_file_that_is_not_there() {
        let b = Temp::new("gone");
        let data = b"abcdefghij".to_vec();
        let w = want(10, &sha_of(&data));
        let e = verify(&apk(&b.0), &w).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert_eq!(e.detail, "the file is gone");
        fs::write(apk(&b.0), &data[..4]).unwrap();
        let e = verify(&apk(&b.0), &w).unwrap_err();
        assert_eq!(e.why, Why::Mismatch);
        assert_eq!(e.detail, "4 bytes of 10");
    }

    #[test]
    fn the_progress_is_shown() {
        let b = Temp::new("progress");
        let data = vec![7u8; 300 << 10];
        let w = want(data.len() as u64, &sha_of(&data));
        let mut web = Fake::new(vec![ok(200, data)]);
        let mut dev = Dev::new(1 << 30);
        run(&b.0, &w, &mut web, &mut dev).unwrap();
        assert_eq!(dev.marks[0], (0, 300 << 10));
        assert!(dev.marks.len() > 2, "every 256 KiB");
        assert_eq!(dev.marks[dev.marks.len() - 1], (300 << 10, 300 << 10));
    }

    #[test]
    fn a_connection_that_breaks_is_tried_again() {
        let t = Temp::new("broken");
        let data = vec![7u8; 1000];
        let w = want(1000, &sha_of(&data));
        let mut web = Fake::new(vec![broken(Why::Offline), broken(Why::Slow), ok(200, data)]);
        let mut dev = Dev::new(1 << 40);
        assert!(run(&t.0, &w, &mut web, &mut dev).is_ok());
        assert_eq!(dev.slept(), [1000, 2000]);
    }

    #[test]
    fn a_whole_answer_replaces_the_part() {
        let t = Temp::new("replaced");
        let data: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let w = want(1000, &sha_of(&data));
        write(&t.0, &w, Some("\"x\"")).unwrap();
        write_part(&t.0, &[9; 900]);
        // the server starts over and stops early: what is left is only its own bytes
        let mut web = Fake::new(vec![ok(200, data[..300].to_vec()), range(300, 999, 1000, data[300..].to_vec(), "\"y\"")]);
        assert!(run(&t.0, &w, &mut web, &mut Dev::new(1 << 40)).is_ok());
        assert_eq!(web.asked().iter().map(|a| a.1).collect::<Vec<_>>(), [900, 300]);
    }

    #[test]
    fn a_date_in_retry_after_names_no_time() {
        let busy = |v: &str| limited(&Body::new(429, vec![]).header("Retry-After", v), 1000).text;
        assert_eq!(busy("Wed, 21 Oct 2026 07:28:00 GMT"), Why::Busy.text());
        assert_eq!(busy("120"), "Try again in 2 minutes, or use another network.");
        assert_eq!(busy("9223372036854775807"), Why::Busy.text());
    }

    #[test]
    fn a_file_that_changed_while_it_waited_is_refused() {
        let t = Temp::new("verify");
        let data = b"the release's file".to_vec();
        let w = want(data.len() as u64, &sha_of(&data));
        let mut other = data.clone();
        other[3] ^= 1;
        let state = |bytes: &[u8]| {
            fs::write(apk(&t.0), bytes).unwrap();
            verify(&apk(&t.0), &w).map_err(|e| e.why)
        };
        assert_eq!(state(&data), Ok(()));
        assert_eq!(state(&other), Err(Why::Mismatch));
        assert_eq!(state(&data[1..]), Err(Why::Mismatch));
        let unchecked = Want {
            sha256: String::new(),
            ..w.clone()
        };
        assert_eq!(verify(&apk(&t.0), &unchecked).unwrap_err().why, Why::NoChecksum);
    }
}
