//! `DM_VK_RT_LOG=<w>x<h>` (diagnostic, live): the passes whose render area is that size log their begin
//! and their draws. At most 400 lines in a run.

const LINES: u32 = 400;

/// Valid as zero bytes but `generation`, which starts at a value no switch generation has.
pub struct RtLog {
    generation: u32,
    w: u32,
    h: u32,
    lines: u32,
    /// The open pass is one that is logged, and its next draw's number.
    pub pass: bool,
    pub draw: u32,
}

impl RtLog {
    pub const fn new() -> RtLog {
        RtLog { generation: u32::MAX, w: 0, h: 0, lines: 0, pass: false, draw: 0 }
    }

    /// Whether `w` x `h` is logged; the switch is read again when the generation moves.
    pub fn size(&mut self, generation: u32, read: impl FnOnce() -> Option<String>, w: u32, h: u32) -> bool {
        if generation != self.generation {
            self.generation = generation;
            (self.w, self.h) = read().and_then(|s| parse(&s)).unwrap_or((0, 0));
        }
        self.w != 0 && w == self.w && h == self.h
    }

    /// Counts one line if the run has one left.
    pub fn room(&mut self) -> bool {
        let ok = self.lines < LINES;
        if ok {
            self.lines += 1;
        }
        ok
    }
}

impl Default for RtLog {
    fn default() -> Self {
        Self::new()
    }
}

/// `sscanf(s, "%ux%u")` matching both numbers.
fn parse(s: &str) -> Option<(u32, u32)> {
    fn number(s: &str) -> Option<(u32, &str)> {
        let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
        let s = s.strip_prefix('+').unwrap_or(s);
        let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        Some((s[..n].parse().ok()?, &s[n..]))
    }
    let (w, rest) = number(s)?;
    let (h, _) = number(rest.strip_prefix('x')?)?;
    Some((w, h))
}

/// C's `%g`.
pub fn fmt_g(v: f32) -> String {
    let v = f64::from(v);
    if v.is_nan() {
        return if v.is_sign_negative() { "-nan".into() } else { "nan".into() };
    }
    if v.is_infinite() {
        return if v < 0.0 { "-inf".into() } else { "inf".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{v:.5e}");
    let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if !(-4..6).contains(&e) {
        format!("{}e{}{:02}", trim(m), if e < 0 { '-' } else { '+' }, e.abs())
    } else {
        trim(&format!("{v:.*}", (5 - e) as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_is_read_once_a_generation_and_lines_are_limited() {
        let mut r = RtLog::new();
        assert!(r.size(1, || Some("213x120".into()), 213, 120));
        assert!(!r.size(1, || Some("1x1".into()), 1, 1));
        assert!(r.size(2, || Some(" 1x 2junk".into()), 1, 2));
        for bad in ["", "12", "12 x3", "x3"] {
            r.size(3, || Some(bad.into()), 0, 0);
            assert!(!r.size(3, || None, 12, 3), "{bad}");
            r.generation = 0;
        }
        assert!((0..400).all(|_| r.room()));
        assert!(!r.room());
    }

    #[test]
    fn numbers_as_percent_g() {
        for (v, s) in [(0.0, "0"), (1.0, "1"), (0.5, "0.5"), (-2.25, "-2.25"), (100000.0, "100000"), (1000000.0, "1e+06"), (0.0001, "0.0001"), (0.00001, "1e-05"), (1.0 / 3.0, "0.333333")] {
            assert_eq!(fmt_g(v), s);
        }
    }
}
