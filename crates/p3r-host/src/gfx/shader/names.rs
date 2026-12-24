//! Which of the pack's `shaders/live/` folder a run takes (`vka_shader.c`'s `live_scan_locked`), and
//! what it remembers of them: the names and the state, not the folder.
//!
//! The files are named by time, so the folder's order is not the order they are taken in: the scan sorts
//! them. A name that was taken or refused is remembered for the run, so a refused file is not opened
//! again at the next poll.

/// A name the scan takes: at least 5 bytes, at most 95 (`vka_libname` is 96), ending in `.lib`.
pub fn name_ok(n: &str) -> bool {
    n.len() >= 5 && n.len() < 96 && n.ends_with(".lib")
}

/// The folder's names to try, oldest first: those not tried yet, in name order.
pub fn live_names(entries: &[String], tried: &Tried) -> Vec<String> {
    let mut v: Vec<String> = entries.iter().filter(|n| name_ok(n) && !tried.has(n)).cloned().collect();
    v.sort_unstable();
    v
}

/// The names taken or refused this run.
#[derive(Default)]
pub struct Tried {
    names: Vec<String>,
}

impl Tried {
    pub const fn new() -> Tried {
        Tried { names: Vec::new() }
    }

    pub fn has(&self, n: &str) -> bool {
        self.names.iter().any(|m| m == n)
    }

    pub fn remember(&mut self, n: &str) {
        self.names.push(n.to_owned());
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_name_is_a_short_dot_lib_file() {
        assert!(name_ok("a.lib"));
        assert!(name_ok("1700000000.lib"));
        assert!(!name_ok("abcd"));
        assert!(!name_ok(".lib"));
        assert!(!name_ok("a.libx"));
        assert!(!name_ok("a.LIB"));
        // 95 bytes fits, 96 does not
        let mut n = "b".repeat(91);
        n.push_str(".lib");
        assert_eq!(n.len(), 95);
        assert!(name_ok(&n));
        assert!(!name_ok(&format!("{n}x")));
    }

    #[test]
    fn the_scan_takes_the_new_names_in_name_order() {
        let entries = s(&["z.lib", "a.lib", "m.lib", "short", "toolong.lib.bak"]);
        let mut tried = Tried::default();
        tried.remember("m.lib");
        assert_eq!(live_names(&entries, &tried), s(&["a.lib", "z.lib"]));
        // what it took is remembered, so the next scan of the same folder takes nothing
        for n in &["a.lib", "z.lib"] {
            tried.remember(n);
        }
        assert!(live_names(&entries, &tried).is_empty());
        assert_eq!(tried.len(), 3);
    }

    #[test]
    fn names_are_compared_as_bytes() {
        let entries = s(&["B.lib", "a.lib", "Z.lib"]);
        assert_eq!(live_names(&entries, &Tried::default()), s(&["B.lib", "Z.lib", "a.lib"]));
    }
}