//! Learned view formats (`vka_tex.c` "Learned view formats"): a pair (image format, other format, size)
//! a declared-format view learns, kept in `$DM_TEMP/vk_view_formats.txt` so the next run makes the image
//! right from its first use. A pair is taken only when both formats are uncompressed colour formats of
//! one texel size; the file is written whole (a temporary renamed over it) so a run that ends while
//! writing leaves the old one. Run-only pairs are never written.

use crate::gfx::tex::fmt::{nvn, raw_unorm_twin, srgb_twin};
use crate::gfx::tex_layout::nvn_fmt_bpb;
use crate::gfx::vka::tex::VKFL_MAX;
use crate::gfx::vk::*;
use std::path::PathBuf;
use std::sync::Mutex;

/// `NVL`: at most this many pairs.
const NVL: usize = 64;
/// `VL_PER_IMAGE`: learned formats one image format and size takes at most.
const PER_IMAGE: i32 = VKFL_MAX as i32;

/// The bytes per texel of an uncompressed colour (kind 0..2) format of the textures that has `v` as its
/// own, its sRGB or its raw twin — the FIRST NVN format 1..0x100 that matches decides, also when the
/// answer is 0.
pub fn bytes(v: VkFormat) -> i32 {
    let mut nf = 1;
    while nf < 0x100 {
        let (evk, kind, srgb) = nvn(nf);
        if evk != VK_FORMAT_UNDEFINED && (evk == v || (srgb && srgb_twin(evk) == v) || raw_unorm_twin(evk) == v) {
            let (bw, bh, bpb) = bpb_of(nf);
            return if kind <= 2 && bpb != 0 && bw == 1 && bh == 1 { bpb } else { 0 };
        }
        nf += 1;
    }
    0
}

fn bpb_of(nf: i32) -> (i32, i32, i32) {
    let (mut bw, mut bh) = (0i32, 0i32);
    // SAFETY: nvn_fmt_bpb writes bw and bh through the pointers.
    let bpb = unsafe { nvn_fmt_bpb(nf, &mut bw, &mut bh) };
    (bw, bh, bpb)
}

/// `vl_pair_ok`: both formats uncompressed colour of one texel size, and different.
pub fn pair_ok(a: VkFormat, b: VkFormat) -> bool {
    let n = bytes(a);
    n != 0 && a != b && n == bytes(b)
}

#[derive(Clone, Copy)]
struct Learn {
    a: VkFormat,
    b: VkFormat,
    w: u32,
    h: u32,
    run: bool,
}

struct State {
    vl: Vec<Learn>,
    loaded: bool,
    path: Option<PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One fgets line: up to 127 bytes, ending at a newline (inclusive) or at 127.
fn fgets_lines(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let mut j = i;
        let mut n = 0;
        while j < data.len() && n < 127 {
            let c = data[j];
            j += 1;
            n += 1;
            if c == b'\n' {
                break;
            }
        }
        out.push(String::from_utf8_lossy(&data[i..j]).into_owned());
        i = j;
    }
    out
}

/// One line as `sscanf "%u %u %u %u %c"` reads it: four unsigned (blanks and a leading sign as it takes
/// them) and nothing after but blanks, or None.
fn parse_line(ln: &str) -> Option<(VkFormat, VkFormat, u32, u32)> {
    let b = ln.as_bytes();
    let mut i = 0;
    let mut vals = [0u32; 4];
    for k in 0..4 {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut neg = false;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            neg = b[i] == b'-';
            i += 1;
        }
        let mut v: u64 = 0;
        let mut nd = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add((b[i] - b'0') as u64);
            nd += 1;
            i += 1;
        }
        if nd == 0 {
            return None;
        }
        vals[k] = if neg { (v as u32).wrapping_neg() } else { v as u32 };
    }
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < b.len() {
        return None; // the %c matched a character
    }
    Some((vals[0] as VkFormat, vals[1] as VkFormat, vals[2], vals[3]))
}

/// `vl_save`: write the kept pairs whole to `<path>.<pid>.tmp` and rename; on failure say so and remove
/// the tmp. The caller holds the lock.
fn save(st: &State) {
    let Some(path) = &st.path else { return };
    let tmp = format!("{}.{}.tmp", path.display(), std::process::id());
    let mut buf = Vec::new();
    for e in &st.vl {
        if !e.run {
            buf.extend_from_slice(format!("{} {} {} {}\n", e.a, e.b, e.w, e.h).as_bytes());
        }
    }
    let say = |name: &dyn std::fmt::Display, e: std::io::Error| {
        crate::vred!("learned view formats: cannot write {name} (errno {}): the pairs learned now are not kept", e.raw_os_error().unwrap_or(0));
    };
    // The temporary's own name when it cannot even be opened, the file's when a later step fails.
    let mut f = match std::fs::File::create(&tmp) {
        Ok(f) => f,
        Err(e) => return say(&tmp, e),
    };
    if let Err(e) = std::io::Write::write_all(&mut f, &buf).and_then(|()| std::fs::rename(&tmp, path)) {
        say(&path.display(), e);
        let _ = std::fs::remove_file(&tmp);
    }
}

/// `vl_load`: read the file once, at the first call that gets past pair_ok. The caller holds the lock.
fn load(st: &mut State) {
    if st.loaded {
        return;
    }
    st.loaded = true;
    let Some(path) = &st.path else { return };
    let Ok(data) = std::fs::read(path) else { return };
    let mut dropped = 0;
    for ln in fgets_lines(&data) {
        if st.vl.len() >= NVL {
            break;
        }
        let Some((a, b, w, h)) = parse_line(&ln) else {
            dropped += 1;
            continue;
        };
        if (w == 0) != (h == 0) || !pair_ok(a, b) {
            dropped += 1;
            continue;
        }
        let mut dup = false;
        let mut same = 0;
        for e in &st.vl {
            dup |= e.a == a && e.b == b && e.w == w && e.h == h;
            same += (e.a == a && e.w == w && e.h == h) as i32;
        }
        if dup || same >= PER_IMAGE {
            dropped += 1;
            continue;
        }
        st.vl.push(Learn { a, b, w, h, run: false });
    }
    if !st.vl.is_empty() || dropped != 0 {
        crate::vlog!(
            "learned view formats {}: {} pairs (images of those formats and sizes take the second format in their format list){}",
            path.display(),
            st.vl.len(),
            if dropped != 0 {
                "; dropped lines that are not a pair of uncompressed colour formats of one texel size, duplicates and those past 4 for one format and size (the file is written again without them)"
            } else {
                ""
            }
        );
    }
    if dropped != 0 {
        save(st);
    }
}

/// The learned pairs, as `vka_tex.c`'s table.
pub struct Learned {
    st: Mutex<State>,
}

thread_local! {
    /// `t_vl_run`: set by `vka_tex_id_view_decl`, a pair learned under it is kept for this run only.
    static VL_RUN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `t_vl_run`: the next pairs learned on this thread are for this run only.
pub fn set_run(v: bool) {
    VL_RUN.with(|c| c.set(v));
}

fn run() -> bool {
    VL_RUN.with(|c| c.get())
}

impl Learned {
    /// `dir` is the folder of DM_TEMP; None (or an empty folder) means no file.
    pub fn new(dir: Option<PathBuf>) -> Learned {
        let path = dir.map(|d| d.join("vk_view_formats.txt"));
        Learned { st: Mutex::new(State { vl: Vec::new(), loaded: false, path }) }
    }

    pub fn len(&self) -> usize {
        lock(&self.st).vl.len()
    }

    /// `vl_formats`: the formats learned for image format `a` at size (w, h), or, when `img`, the ones
    /// kept for every size (w = h = 0); at most `max`, no duplicates. `out` is filled from empty.
    pub fn formats(&mut self, a: VkFormat, w: u32, h: u32, img: bool, out: &mut Vec<VkFormat>, max: usize) -> usize {
        let mut st = lock(&self.st);
        load(&mut st);
        let mut n = 0;
        for e in &st.vl {
            if n >= max {
                break;
            }
            if e.a == a && ((e.w == w && e.h == h) || (img && e.w == 0 && e.h == 0)) && !out.contains(&e.b) {
                out.push(e.b);
                n += 1;
            }
        }
        n
    }

    /// `vl_learn`: record the pair (a, b) at size (w, h); true = new. Run-only pairs are not written.
    pub fn learn(&mut self, a: VkFormat, b: VkFormat, w: u32, h: u32, run_only: bool) -> bool {
        // t_vl_run makes every pair learned on this thread run-only, as the C reads it in vl_learn.
        let run_only = run_only || run();
        if !pair_ok(a, b) {
            return false;
        }
        let mut st = lock(&self.st);
        load(&mut st);
        let mut same = 0;
        for e in &st.vl {
            if e.a == a && e.b == b && e.w == w && e.h == h {
                return false;
            }
            same += (e.a == a && e.w == w && e.h == h) as i32;
        }
        if st.vl.len() == NVL || same >= PER_IMAGE {
            // the red line at most four times
            static NR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
            if NR.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                crate::vred!(
                    "learned view formats: VkFormat {} as a view of VkFormat {} ({}x{}) not learned: {}",
                    b,
                    a,
                    w,
                    h,
                    if same >= PER_IMAGE { "that image format and size has its most already" } else { "the table is full (64 pairs)" }
                );
            }
            return false;
        }
        st.vl.push(Learn { a, b, w, h, run: run_only });
        if !run_only {
            save(&st);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_pair_ok() {
        // RGBA8 is 4 bytes; its sRGB twin and raw twin map to the same
        assert_eq!(bytes(VK_FORMAT_R8G8B8A8_UNORM), 4);
        assert_eq!(bytes(VK_FORMAT_R8G8B8A8_SRGB), 4);
        // an undefined format has no bytes
        assert_eq!(bytes(VK_FORMAT_UNDEFINED), 0);
        // a pair needs one texel size and different formats
        assert!(pair_ok(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB));
        assert!(!pair_ok(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM));
        assert!(!pair_ok(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8_UINT)); // 1 vs 4 bytes
    }

    #[test]
    fn parse_line_rules() {
        assert_eq!(parse_line("1 2 3 4\n"), Some((1, 2, 3, 4)));
        assert_eq!(parse_line("  +1 -2 3 4  \n"), Some((1i32, -2i32, 3u32, 4u32)));
        assert_eq!(parse_line("1 2 3 4 x\n"), None); // the %c matched
        assert_eq!(parse_line("1 2 3\n"), None); // only three numbers
        assert_eq!(parse_line("1 2 3 4"), Some((1, 2, 3, 4))); // no newline at end
    }

    #[test]
    fn fgets_splits_long_lines() {
        let long = "9".repeat(200);
        let lines = fgets_lines(long.as_bytes());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), 127);
        assert_eq!(lines[1].len(), 73);
    }

    #[test]
    fn learn_and_formats_roundtrip() {
        let dir = std::env::temp_dir().join(format!("p3r-learn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut l = Learned::new(Some(dir.clone()));
        assert_eq!(l.len(), 0);
        // a bad pair is refused
        assert!(!l.learn(VK_FORMAT_R8_UINT, VK_FORMAT_R8G8B8A8_SRGB, 8, 8, false));
        // a good pair is learned and written
        assert!(l.learn(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, 8, 8, false));
        assert_eq!(l.len(), 1);
        // a second at the same format and size is a duplicate of the pair? no: same pair -> false
        assert!(!l.learn(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, 8, 8, false));
        // formats returns the learned b for that format and size
        let mut out = Vec::new();
        assert_eq!(l.formats(VK_FORMAT_R8G8B8A8_UNORM, 8, 8, false, &mut out, 8), 1);
        assert_eq!(out, vec![VK_FORMAT_R8G8B8A8_SRGB]);
        // the file holds it; a fresh Learned reads it back (formats triggers the load)
        drop(l);
        let mut l2 = Learned::new(Some(dir.clone()));
        let mut out2 = Vec::new();
        assert_eq!(l2.formats(VK_FORMAT_R8G8B8A8_UNORM, 8, 8, false, &mut out2, 8), 1);
        assert_eq!(out2, vec![VK_FORMAT_R8G8B8A8_SRGB]);
        assert_eq!(l2.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_only_not_written() {
        let dir = std::env::temp_dir().join(format!("p3r-learn-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut l = Learned::new(Some(dir.clone()));
        assert!(l.learn(VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, 8, 8, true));
        assert_eq!(l.len(), 1);
        // the file was not written, so a fresh read sees nothing
        let mut l2 = Learned::new(Some(dir.clone()));
        let mut out = Vec::new();
        assert_eq!(l2.formats(VK_FORMAT_R8G8B8A8_UNORM, 8, 8, false, &mut out, 8), 0);
        assert_eq!(l2.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
