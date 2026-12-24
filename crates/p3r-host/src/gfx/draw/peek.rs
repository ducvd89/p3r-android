//! `DM_VK_TEX_PEEK=<hex key>[,…]` or `all`: each texture and image binding of those shaders, and (under
//! `all` only) the render targets of every pass that opens. Also the note of a texture read in another
//! numeric class than the view's.

use crate::gfx::bind::Res;
use crate::gfx::tex::registry::TexObj;
use crate::gfx::vk::*;
use crate::gfx::vka::tex::Img;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};

const MAX_KEYS: usize = 64;
const SEEN: usize = 8192;
const CLASS_SEEN: usize = 4096;
/// Class mismatches logged.
const CLASS_LINES: u32 = 64;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

pub trait Api {
    /// Moves when a live control line changed a switch.
    fn env_gen(&mut self) -> u32;
    /// `DM_VK_TEX_PEEK`, when set and not empty.
    fn env_keys(&mut self) -> Option<String>;
    fn max_lines(&mut self) -> i32;
    fn frame(&mut self) -> u64;
    fn tex_peek(&mut self, id: i32) -> String;
    fn tex_desc(&mut self, id: i32) -> String;
    fn samp_peek(&mut self, id: i32) -> String;
    /// The numeric class of the texture's view: 0 float, 1 uint, 2 sint.
    fn class_rec(&mut self, id: i32) -> i32;
    fn log(&mut self, line: &str);
}

/// Valid as zero bytes.
pub struct Peek {
    keys: [u64; MAX_KEYS],
    nk: usize,
    all: bool,
    latched: bool,
    seen_gen: AtomicU32,
    lines: AtomicI32,
    seen: [AtomicU64; SEEN],
    /// Whether the switch was set at the first binding: 0 not looked at, 1 no, 2 yes.
    any: u8,
    class_lines: u32,
    class_seen: [u64; CLASS_SEEN],
}

/// C's `strtoull(s, &end, 16)`: the value and the bytes used (0: no digits).
fn strtoull16(s: &[u8]) -> (u64, usize) {
    let mut i = 0;
    while s.get(i).is_some_and(|&c| c == b' ' || (9..=13).contains(&c)) {
        i += 1;
    }
    let neg = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let hex = |i: usize| s.get(i).and_then(|&c| char::from(c).to_digit(16));
    if s.get(i) == Some(&b'0') && matches!(s.get(i + 1), Some(b'x' | b'X')) && hex(i + 2).is_some() {
        i += 2;
    }
    let (mut v, mut over, start) = (0u64, false, i);
    while let Some(d) = hex(i) {
        match v.checked_mul(16).and_then(|v| v.checked_add(u64::from(d))) {
            Some(n) => v = n,
            None => over = true,
        }
        i += 1;
    }
    if i == start {
        return (0, 0);
    }
    (if over { u64::MAX } else if neg { v.wrapping_neg() } else { v }, i)
}

/// C's `%#x`: `0` for zero.
fn alt(v: u64) -> String {
    super::unplaced::hex(v)
}

fn cut(mut s: String, n: usize) -> String {
    let mut n = n.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
    s
}

impl Peek {
    /// `tex_peek_on`: whether lines of shader `key` are logged now (0: a pass's targets).
    pub fn on(&mut self, api: &mut impl Api, key: u64) -> bool {
        if !self.latched {
            // The list is taken at the first call that sees the switch set: a control line sets it at a
            // frame boundary, after draws have already asked. Read again only after a change, as a
            // `getenv` per binding is costly.
            let g = api.env_gen();
            if self.seen_gen.swap(g, AcqRel) == g {
                return false;
            }
            let Some(q) = api.env_keys() else { return false };
            let mut n = 0;
            if q == "all" {
                self.all = true;
            } else {
                let mut q = q.as_bytes();
                while !q.is_empty() && n < MAX_KEYS {
                    let (k, used) = strtoull16(q);
                    if used == 0 {
                        break;
                    }
                    self.keys[n] = k;
                    n += 1;
                    q = &q[used..];
                    if q.first() == Some(&b',') {
                        q = &q[1..];
                    }
                }
            }
            self.nk = n;
            self.latched = true;
        }
        if !self.all && self.nk == 0 {
            return false;
        }
        let hit = self.all || (key != 0 && self.keys[..self.nk].contains(&key));
        hit && self.lines.load(SeqCst) < api.max_lines()
    }

    fn room(&mut self, api: &mut impl Api) -> bool {
        self.lines.fetch_add(1, SeqCst) < api.max_lines()
    }

    /// `tex_peek_new`: whether a line of this hash was not logged yet; false too when the table is full.
    fn new_line(&self, h: u64) -> bool {
        let h = h | 1;
        let mut i = (h ^ h >> 29) as u32 as usize & (SEEN - 1);
        for _ in 0..SEEN {
            match self.seen[i].compare_exchange(0, h, SeqCst, SeqCst) {
                Ok(_) => return true,
                Err(o) if o == h => return false,
                Err(_) => i = (i + 1) & (SEEN - 1),
            }
        }
        false
    }

    /// `tex_peek`: one binding of a draw or dispatch.
    pub fn tex_peek(&mut self, api: &mut impl Api, key: u64, st: i32, r: &Res, view: VkImageView, storage: bool) {
        if !self.on(api, key) {
            return;
        }
        let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (u64::from(r.binding) << 48)
            ^ (u64::from(r.tid as u32) << 8)
            ^ u64::from(!view.is_null())
            ^ ((st as u64) << 40);
        if !self.new_line(h) || !self.room(api) {
            return;
        }
        let why = cut(api.tex_peek(r.tid), 399);
        let sw = cut(api.samp_peek(r.sid), 299);
        let line = format!(
            "tex peek: frame {} shader {key:016x} stage {st} binding {} shape {}{} texture ID {} sampler ID {} ({sw}) view {}: {why}",
            api.frame(),
            r.binding,
            alt(u64::from(r.dim)),
            if storage { " (storage)" } else { "" },
            r.tid,
            r.sid,
            if view.is_null() { "none" } else { "made" },
        );
        api.log(&line);
    }

    /// `rt_peek`: a render target of a pass that opens.
    #[allow(clippy::too_many_arguments)]
    pub fn rt_peek(&mut self, api: &mut impl Api, what: &str, i: i32, t: &TexObj, im: Option<&Img>, lv: u32, l0: u32, nl: u32) {
        if !self.on(api, 0) {
            return;
        }
        let h = t.serial.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ u64::from(lv).wrapping_shl(56)
            ^ u64::from(l0).wrapping_shl(40)
            ^ u64::from(nl).wrapping_shl(24)
            ^ u64::from(what.bytes().next().unwrap_or(0));
        if !self.new_line(h) || !self.room(api) {
            return;
        }
        let (serial, mem, w, ht, layers, levels) = im.map_or((0, 0, 0, 0, 0, 0), |im| (im.serial, im.mem as usize, im.w, im.h, im.layers, im.levels));
        let line = format!(
            "rt peek: frame {} {what} {i}: serial {} target {} format {} {}x{}x{} levels {} mem {:#x}; drawn level {lv} layers {l0}+{nl}; image serial {serial} mem {mem:#x} {w}x{ht} layers {layers} levels {levels}",
            api.frame(),
            t.serial,
            t.d.target,
            alt(u64::from(t.d.format as u32)),
            t.d.width,
            t.d.height,
            t.d.depth,
            t.d.levels,
            t.mem as usize,
        );
        api.log(&line);
    }

    /// `tex_peek_any`: whether the switch was set when first asked.
    pub fn any(&mut self, api: &mut impl Api) -> bool {
        if self.any == 0 {
            self.any = if api.env_keys().is_some() { 2 } else { 1 };
        }
        self.any == 2
    }

    /// Whether [`class_note`](Peek::class_note) still logs: the caller asks before it gathers what it needs.
    pub fn class_open(&self) -> bool {
        self.class_lines < CLASS_LINES
    }

    /// `class_note`: a binding the shader declares in another numeric class than the texture's view, once
    /// per shader, stage, binding and class, the first 64.
    pub fn class_note(&mut self, api: &mut impl Api, key: u64, st: i32, r: &Res, tid: i32, storage: bool) {
        if !self.class_open() {
            return;
        }
        let want: i32 = if r.dim & DIM_SINT != 0 {
            2
        } else if r.dim & DIM_UINT != 0 {
            1
        } else {
            0
        };
        let h = (key ^ (st as u64) << 56 ^ u64::from(r.binding) << 40 ^ (want as u64) << 38) | 1;
        let mut s = (h.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize;
        for _ in 0..CLASS_SEEN {
            if self.class_seen[s] == h {
                return;
            }
            if self.class_seen[s] == 0 {
                break;
            }
            s = (s + 1) & (CLASS_SEEN - 1);
        }
        self.class_seen[s] = h;
        let have = api.class_rec(tid);
        if have == want {
            return;
        }
        self.class_lines += 1;
        const NAME: [&str; 3] = ["float", "uint", "sint"];
        let name = |c: i32| NAME.get(c as usize).copied().unwrap_or("?");
        let why = cut(api.tex_desc(tid), 319);
        let line = format!(
            "class: shader {key:016x} stage {st} binding {} declares a {} {}, texture ID {tid} is {} ({why})",
            r.binding,
            name(want),
            if storage { "image" } else { "texture" },
            name(have)
        );
        api.log(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::draw::Draw;

    #[derive(Default)]
    struct Fake {
        gen_: u32,
        env: Option<String>,
        max: i32,
        reads: u32,
        class: i32,
        lines: Vec<String>,
    }

    impl Api for Fake {
        fn env_gen(&mut self) -> u32 {
            self.gen_
        }
        fn env_keys(&mut self) -> Option<String> {
            self.reads += 1;
            self.env.clone()
        }
        fn max_lines(&mut self) -> i32 {
            self.max
        }
        fn frame(&mut self) -> u64 {
            9
        }
        fn tex_peek(&mut self, id: i32) -> String {
            format!("tex{id}")
        }
        fn tex_desc(&mut self, id: i32) -> String {
            format!("desc{id}")
        }
        fn samp_peek(&mut self, id: i32) -> String {
            format!("samp{id}")
        }
        fn class_rec(&mut self, _id: i32) -> i32 {
            self.class
        }
        fn log(&mut self, line: &str) {
            self.lines.push(line.into());
        }
    }

    fn fake(env: Option<&str>) -> Fake {
        Fake { gen_: 1, env: env.map(String::from), max: 400, ..Fake::default() }
    }

    fn res(binding: u16, tid: i32, dim: u8) -> Res {
        // SAFETY: integers, valid as zero bytes.
        let mut r: Res = unsafe { std::mem::zeroed() };
        (r.binding, r.tid, r.sid, r.dim) = (binding, tid, 3, dim);
        r
    }

    #[test]
    fn the_keys_are_taken_when_first_seen_set() {
        let (mut f, mut d) = (fake(None), Draw::boxed());
        let p = &mut d.guest.peek;
        assert!(!p.on(&mut f, 1));
        assert!(!p.on(&mut f, 1));
        assert_eq!(f.reads, 1);
        f.env = Some("1a, 0x2B,zz,5".into());
        // no change: not read
        assert!(!p.on(&mut f, 0x1a));
        f.gen_ = 2;
        assert!(p.on(&mut f, 0x1a));
        assert!(p.on(&mut f, 0x2b));
        assert!(!p.on(&mut f, 5), "the list ends at the first entry without digits");
        assert!(!p.on(&mut f, 0), "a pass's targets only under all");
        f.gen_ = 3;
        f.env = Some("all".into());
        assert!(!p.on(&mut f, 7), "latched");
        assert_eq!(f.reads, 2);
    }

    #[test]
    fn strtoull_as_the_c() {
        assert_eq!(strtoull16(b" 1f,"), (31, 3));
        assert_eq!(strtoull16(b"0x10"), (16, 4));
        assert_eq!(strtoull16(b"0xg"), (0, 1));
        assert_eq!(strtoull16(b"-1"), (u64::MAX, 2));
        assert_eq!(strtoull16(b"10000000000000000"), (u64::MAX, 17));
        assert_eq!(strtoull16(b",1"), (0, 0));
    }

    #[test]
    fn a_binding_s_line_once() {
        let (mut f, mut d) = (fake(Some("all")), Draw::boxed());
        let p = &mut d.guest.peek;
        let r = res(4, 77, 0);
        p.tex_peek(&mut f, 0xab, 1, &r, VkImageView(1), false);
        p.tex_peek(&mut f, 0xab, 1, &r, VkImageView(2), false);
        assert_eq!(f.lines, ["tex peek: frame 9 shader 00000000000000ab stage 1 binding 4 shape 0 texture ID 77 sampler ID 3 (samp3) view made: tex77"]);
        // the made bit is the hash's lowest, which h | 1 takes: the other outcome is not a new line
        p.tex_peek(&mut f, 0xab, 1, &r, VkImageView::NULL, false);
        assert_eq!(f.lines.len(), 1);
        p.tex_peek(&mut f, 0xab, 1, &res(5, 77, 9), VkImageView::NULL, true);
        assert_eq!(f.lines[1], "tex peek: frame 9 shader 00000000000000ab stage 1 binding 5 shape 0x9 (storage) texture ID 77 sampler ID 3 (samp3) view none: tex77");
    }

    #[test]
    fn the_line_limit() {
        let (mut f, mut d) = (fake(Some("all")), Draw::boxed());
        f.max = 2;
        let p = &mut d.guest.peek;
        for b in 0..5 {
            p.tex_peek(&mut f, 1, 0, &res(b, 1, 1), VkImageView::NULL, false);
        }
        assert_eq!(f.lines.len(), 2);
    }

    #[test]
    fn a_target_s_line() {
        let (mut f, mut d) = (fake(Some("all")), Draw::boxed());
        let p = &mut d.guest.peek;
        let mut t = TexObj { serial: 5, ..TexObj::default() };
        (t.d.target, t.d.format, t.d.width, t.d.height, t.d.depth, t.d.levels) = (1, 0x25, 8, 4, 1, 2);
        p.rt_peek(&mut f, "colour", 0, &t, None, 1, 2, 3);
        p.rt_peek(&mut f, "colour", 0, &t, None, 1, 2, 3);
        assert_eq!(
            f.lines,
            ["rt peek: frame 9 colour 0: serial 5 target 1 format 0x25 8x4x1 levels 2 mem 0x0; drawn level 1 layers 2+3; image serial 0 mem 0x0 0x0 layers 0 levels 0"]
        );
        p.rt_peek(&mut f, "depth", 0, &t, None, 1, 2, 3);
        assert_eq!(f.lines.len(), 2);
    }

    #[test]
    fn any_is_asked_once() {
        let (mut f, mut d) = (fake(None), Draw::boxed());
        assert!(!d.guest.peek.any(&mut f));
        f.env = Some("1".into());
        assert!(!d.guest.peek.any(&mut f));
        let mut d = Draw::boxed();
        assert!(d.guest.peek.any(&mut f));
    }

    #[test]
    fn a_class_note_once_and_only_on_a_mismatch() {
        let (mut f, mut d) = (fake(None), Draw::boxed());
        let p = &mut d.guest.peek;
        p.class_note(&mut f, 1, 0, &res(2, 0, 64), 7, false);
        assert_eq!(f.lines, ["class: shader 0000000000000001 stage 0 binding 2 declares a sint texture, texture ID 7 is float (desc7)"]);
        p.class_note(&mut f, 2, 0, &res(2, 0, 1), 7, false);
        assert_eq!(f.lines.len(), 1, "both float: no line");
        let mut f2 = fake(None);
        f2.class = 1;
        p.class_note(&mut f2, 3, 1, &res(2, 0, 64), 7, true);
        p.class_note(&mut f2, 3, 1, &res(2, 0, 64), 7, true);
        assert_eq!(f2.lines, ["class: shader 0000000000000003 stage 1 binding 2 declares a sint image, texture ID 7 is uint (desc7)"]);
        // (keys two apart: the hash's lowest bit is always 1)
        for k in 10..100 {
            p.class_note(&mut f2, 2 * k, 0, &res(0, 0, 1), 7, false);
        }
        assert_eq!(f2.lines.len(), 63, "64 with the one before");
        assert!(!p.class_open());
    }
}
