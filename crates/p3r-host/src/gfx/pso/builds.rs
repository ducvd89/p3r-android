//! The pipelines being made now, and the shaders known to take long (`vka_pso.c`, "Pipelines being made
//! now").
//!
//! A build claims one of [`NBUILD`] slots with a compare-and-swap on the thread id, so the watchdog's
//! dump can name the compiles that are running when a run is stopped inside the driver's compiler (a
//! frame-pointer backtrace ends in the stripped driver). A build that finds every slot taken is simply
//! not listed.
//!
//! The shaders whose build took [`HEAVY_MS`] or more are kept in the `.heavy` list beside the pipeline
//! cache: the driver compiles some of them again in every run, cache hit or not, and prewarm threads
//! that start them in the same second all pass the age check of [`hold`], so a known one is held from
//! its start.

use super::gate::HEAVY_MS;
use std::ffi::{c_char, c_int, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, Once, OnceLock, PoisonError};

/// The slots a build may claim.
pub const NBUILD: usize = 16;
/// The most shaders the `.heavy` list holds.
pub const NHEAVY: usize = 1024;
/// A line of the `.heavy` file: at most 63 bytes of text plus the newline.
const HEAVY_LINE: usize = 64;

/// The C's `now_ns`: nanoseconds of a monotonic clock.
pub fn now_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid out pointer; clock_gettime never fails for a monotonic clock.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(t.tv_nsec as u64)
}

/// One slot: the thread making the build, when it started, and the shaders of it.
///
/// `tid` is 0 free, -1 being filled and then the thread's id, and is stored last, so a reader that sees
/// an id sees the other fields too.
struct Slot {
    tid: AtomicI32,
    t0: AtomicU64,
    vs: AtomicU64,
    fs: AtomicU64,
    what: AtomicUsize,
}

// SAFETY: every field is an atomic.
unsafe impl Sync for Slot {}
// SAFETY: as above.
unsafe impl Send for Slot {}

static BUILD: [Slot; NBUILD] = [const {
    Slot { tid: AtomicI32::new(0), t0: AtomicU64::new(0), vs: AtomicU64::new(0), fs: AtomicU64::new(0), what: AtomicUsize::new(0) }
}; NBUILD];

/// A claimed slot: the build's end frees it and remembers a long compile.
pub struct Build {
    at: usize,
}

impl Drop for Build {
    fn drop(&mut self) {
        build_end(self.at);
    }
}

/// The dump the crash report calls: atomics and one `write(2)` per line, no lock and no allocation.
unsafe extern "C" fn wait_dump() {
    let mut out = Line::<512>::new();
    let t = now_ns();
    let mut n = 0;
    for s in BUILD.iter() {
        // A slot being filled (-1) is not yet a build; only the free one (0) is skipped.
        let id = s.tid.load(Acquire);
        if id == 0 {
            continue;
        }
        let _ = write!(
            &mut out,
            "[dm] [vk] {} being made by thread {} for {:.1} s: shaders {:016x} {:016x}\n",
            what(s),
            id,
            (t.wrapping_sub(s.t0.load(Relaxed))) as f64 / 1e9,
            s.vs.load(Relaxed),
            s.fs.load(Relaxed)
        );
        n += 1;
    }
    if n == 0 {
        out.text("[dm] [vk] no pipeline being made\n");
    }
    out.send();
}

fn what(s: &Slot) -> &'static str {
    // SAFETY: `what` holds a &'static CStr stored by `begin`, or null before the first build.
    let p = s.what.load(Relaxed) as *const c_char;
    if p.is_null() {
        "?"
    } else {
        // SAFETY: the pointer came from a &'static CStr that outlives the read.
        unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("?")
    }
}

/// Text built on the stack and written with one `write(2)`: for the signal handler.
struct Line<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Line<N> {
    fn new() -> Line<N> {
        Line { b: [0; N], n: 0 }
    }

    fn text(&mut self, s: &str) {
        for (d, &c) in self.b.iter_mut().skip(self.n).zip(s.as_bytes()) {
            *d = c;
            self.n += 1;
        }
    }

    fn send(&self) {
        // SAFETY: the first `n` bytes of the buffer, and `n` never passes its length.
        unsafe { libc::write(2, self.b.as_ptr().cast(), self.n.min(self.b.len())) };
    }
}

impl<const N: usize> Write for Line<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.text(s);
        Ok(())
    }
}

/// Claims a slot for a build of `what` on these shaders. None: every slot is taken, and the build is
/// not listed.
pub fn begin(what: &'static CStr, vs: u64, fs: u64) -> Option<Build> {
    // The dump is registered once, before the first build claims a slot.
    static REG: Once = Once::new();
    REG.call_once(|| {
        #[cfg(target_os = "android")]
        crate::crash::crash_set_wait_dump(wait_dump);
        #[cfg(not(target_os = "android"))]
        let _ = wait_dump as unsafe extern "C" fn();
    });
    for (i, s) in BUILD.iter().enumerate() {
        if s.tid.compare_exchange(0, -1, SeqCst, SeqCst).is_ok() {
            s.what.store(what.as_ptr() as usize, Relaxed);
            s.vs.store(vs, Relaxed);
            s.fs.store(fs, Relaxed);
            s.t0.store(now_ns(), Relaxed);
            // SAFETY: the id is stored last, so a reader that sees it sees the fields above.
            s.tid.store(tid(), Release);
            return Some(Build { at: i });
        }
    }
    None
}

/// This thread's id, as the C's `gettid`.
#[cfg(target_os = "android")]
fn tid() -> c_int {
    // SAFETY: a call of the C library.
    unsafe { libc::gettid() }
}

/// The Mac's tests set the ids themselves.
#[cfg(not(target_os = "android"))]
fn tid() -> c_int {
    1
}

/// The build ends: the slot is free again, and a build of [`HEAVY_MS`] or more remembers its shader.
fn build_end(at: usize) {
    let s = &BUILD[at];
    let vs = s.vs.load(Relaxed);
    let fs = s.fs.load(Relaxed);
    let age = now_ns().wrapping_sub(s.t0.load(Relaxed));
    let what = what(s);
    s.tid.store(0, Release);
    let k = if vs != 0 { vs } else { fs };
    if k != 0 && age >= HEAVY_MS * 1_000_000 && !heavy_has(k) {
        Heavy::add(k, true);
        pvlog!(
            "long compile: {} of shader {k:016x} took {:.1} s: remembered ({}), compiles hold for such shaders",
            what,
            age as f64 / 1e9,
            Heavy::path().map(|p| p.to_string()).unwrap_or_else(|| "this run only".to_string())
        );
    }
}

/// The shaders of pre-rasterization or compute keys whose build took a second on this driver, kept in
/// an array of atomics with a count published after the key, so a reader takes no lock.
static HEAVY: [AtomicU64; NHEAVY] = [const { AtomicU64::new(0) }; NHEAVY];
static HEAVY_N: AtomicI32 = AtomicI32::new(0);
static HEAVY_MU: Mutex<()> = Mutex::new(());
static HEAVY_PATH: OnceLock<Vec<u8>> = OnceLock::new();

/// The `.heavy` list.
pub struct Heavy;

/// Whether the list knows this shader.
pub fn heavy_has(k: u64) -> bool {
    let n = HEAVY_N.load(Acquire);
    (0..n as usize).any(|i| HEAVY[i].load(Relaxed) == k)
}

/// The `.heavy` file's name, once the pipeline cache's file is known; before that a key is kept in
/// memory only.
fn heavy_path() -> Option<&'static [u8]> {
    HEAVY_PATH.get().map(|p| p.as_slice())
}

impl Heavy {
    /// The cache file's name, so that the `.heavy` file beside it can be named. Called by the pipeline
    /// cache when it has chosen its file.
    pub fn set_cache(path: &[u8]) {
        if path.is_empty() {
            return;
        }
        let mut p = path.to_vec();
        p.extend_from_slice(b".heavy");
        let _ = HEAVY_PATH.set(p);
    }

    /// The `.heavy` file's name, for a log line.
    pub fn path() -> Option<String> {
        heavy_path().map(|p| String::from_utf8_lossy(p).into_owned())
    }

    /// A shader of a long build: kept, and appended to the file when there is one.
    pub fn add(k: u64, save: bool) {
        // SAFETY: the mutex is private to this file and never poisoned by a panic inside it.
        let _g = HEAVY_MU.lock().unwrap_or_else(PoisonError::into_inner);
        let n = HEAVY_N.load(Relaxed);
        if k != 0 && (n as usize) < NHEAVY && !heavy_has(k) {
            HEAVY[n as usize].store(k, Relaxed);
            // The count is published after the key, so a reader that sees it sees the key.
            HEAVY_N.store(n + 1, Release);
            // An append of one line; a file that cannot be opened leaves the key in memory, as in the C.
            if let (true, Some(p)) = (save, heavy_path())
                && let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(OsStr::from_bytes(p))
            {
                let _ = std::io::Write::write_all(&mut f, format!("{k:016x}\n").as_bytes());
            }
        }
    }

    /// The keys of earlier runs on this driver, once per process.
    pub fn load() {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if heavy_path().is_none() || ONCE.swap(true, Relaxed) {
            return;
        }
        let p = match heavy_path() {
            Some(p) => p,
            None => return,
        };
        let Ok(text) = std::fs::read(OsStr::from_bytes(p)) else { return };
        // `fgets` into 64 bytes: a longer line comes in pieces of 63.
        for k in text.split(|&c| c == b'\n').flat_map(|l| l.chunks(HEAVY_LINE - 1)).map(hex).filter(|&k| k != 0) {
            Heavy::add(k, false);
        }
        pvlog!(
            "long compiles: {} shaders of earlier runs on this driver ({}): prewarm makes them one at a time (VKPG_HEAVY_MS)",
            HEAVY_N.load(Relaxed),
            Heavy::path().unwrap_or_default()
        );
    }
}

/// `strtoull` base 16 of a line of at most 63 bytes; 0 when it names none.
fn hex(b: &[u8]) -> u64 {
    let mut k = 0u64;
    for &c in b.trim_ascii_start() {
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u64,
            b'a'..=b'f' => (c - b'a' + 10) as u64,
            b'A'..=b'F' => (c - b'A' + 10) as u64,
            _ => break,
        };
        k = k.wrapping_mul(16).wrapping_add(d);
    }
    k
}

/// Whether a pipeline thread holds its next compile: while a build anywhere in the process has run for
/// `heavy_ns` or more, or while another build of the same shader (`key`) runs, or while a build of a
/// shader the `.heavy` list knows runs.
pub fn hold(key: u64, heavy_ns: u64) -> bool {
    let t = now_ns();
    let mine = key != 0 && heavy_has(key);
    BUILD.iter().any(|s| {
        let id = s.tid.load(Acquire);
        if id <= 0 {
            return false;
        }
        let vs = s.vs.load(Relaxed);
        let fs = s.fs.load(Relaxed);
        t.wrapping_sub(s.t0.load(Relaxed)) >= heavy_ns
            || (key != 0 && (vs == key || fs == key))
            || (mine && ((vs != 0 && heavy_has(vs)) || (fs != 0 && heavy_has(fs))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::MutexGuard;

    /// The tests share the slots and the `.heavy` list, so one runs at a time.
    static MU: Mutex<()> = Mutex::new(());

    fn clear() -> MutexGuard<'static, ()> {
        let m = MU.lock().unwrap_or_else(PoisonError::into_inner);
        for s in BUILD.iter() {
            s.tid.store(0, Release);
        }
        for h in HEAVY.iter() {
            h.store(0, Relaxed);
        }
        HEAVY_N.store(0, Relaxed);
        m
    }

    fn claim(what: &'static CStr, vs: u64, fs: u64, tid: i32) -> Build {
        let b = begin(what, vs, fs).expect("a free slot");
        BUILD[b.at].tid.store(tid, Relaxed);
        b
    }

    #[test]
    fn a_slot_is_claimed_and_freed() {
        let _m = clear();
        let a = claim(c"whole graphics pipeline", 7, 9, 11);
        let at = a.at;
        assert_eq!(BUILD[at].tid.load(Relaxed), 11);
        assert_eq!(BUILD[at].vs.load(Relaxed), 7);
        assert_eq!(BUILD[at].fs.load(Relaxed), 9);
        drop(a);
        assert_eq!(BUILD[at].tid.load(Relaxed), 0);
        // The slot is free again.
        let b = begin(c"graphics pipeline (no cache)", 1, 2).expect("a free slot");
        assert_eq!(b.at, at);
        drop(b);
    }

    #[test]
    fn sixteen_builds_fill_the_slots() {
        let _m = clear();
        let mut v = Vec::new();
        for i in 0..NBUILD {
            v.push(claim(c"x", i as u64, 0, 100 + i as i32));
        }
        assert!(begin(c"x", 0, 0).is_none());
        for b in v {
            drop(b);
        }
        assert!(begin(c"x", 0, 0).is_some());
    }

    #[test]
    fn a_hold_is_a_long_build_or_the_same_shader() {
        let _m = clear();
        // Nothing running: no hold, whatever the key or the time.
        assert!(!hold(5, 1));
        let b = claim(c"x", 5, 6, 3);
        // Any build at all holds once it has run heavy_ns (0: at once).
        assert!(hold(0, 0));
        assert!(!hold(0, u64::MAX));
        // Another build of the same shader holds at once.
        assert!(hold(5, u64::MAX));
        assert!(hold(6, u64::MAX));
        // A shader of the .heavy list holds while a build of another known long shader runs.
        HEAVY[0].store(5, Relaxed);
        HEAVY[1].store(9, Relaxed);
        HEAVY_N.store(2, Relaxed);
        assert!(hold(9, u64::MAX));
        assert!(!hold(8, u64::MAX));
        drop(b);
    }

    #[test]
    fn a_slot_being_filled_is_not_a_build() {
        let _m = clear();
        BUILD[0].tid.store(-1, Relaxed);
        // `hold` skips ids that are not positive; the dump prints them.
        assert!(!hold(0, 1));
        BUILD[0].tid.store(0, Relaxed);
    }

    #[test]
    fn a_heavy_key_is_kept_once() {
        let _m = clear();
        Heavy::add(4, false);
        Heavy::add(4, false);
        Heavy::add(0, false);
        assert_eq!(HEAVY_N.load(Relaxed), 1);
        assert!(heavy_has(4));
        assert!(!heavy_has(5));
    }

    #[test]
    fn a_heavy_line_is_read_as_hex() {
        assert_eq!(hex(b"b1f06157308e3b22\n"), 0xb1f0_6157_308e_3b22);
        assert_eq!(hex(b"0\n"), 0);
        assert_eq!(hex(b""), 0);
        assert_eq!(hex(b"zz"), 0);
        assert_eq!(hex(b"ABCD"), 0xabcd);
    }
}