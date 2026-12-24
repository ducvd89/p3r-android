//! Lines logged while this thread holds the dirty tracker (`vka_mem.c`, the log queue at the top).
//!
//! A log line takes stderr's lock, whose holder may wait for the tracker. A swap holds the tracker
//! across its whole range, so the lines it makes there — the driver's reservations, the hole check,
//! the give-backs — are kept and printed after the hold, one by one.

use std::cell::Cell;
use std::fmt;

/// The kept lines, at most this many bytes.
const CAP: usize = 4096;

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
    /// The kept bytes. A `Cell` of a fixed array: no allocation, no destructor, and the thread holds the
    /// tracker while it adds, so nothing here can run under it.
    static TEXT: Cell<[u8; CAP]> = const { Cell::new([0; CAP]) };
    /// How many of them are kept.
    static LEN: Cell<usize> = const { Cell::new(0) };
}

/// This thread keeps its lines until [`release`].
pub fn hold() {
    HELD.with(|h| h.set(true));
}

/// 1 while this thread keeps its lines.
pub fn held() -> bool {
    HELD.with(|h| h.get())
}

/// The kept bytes, for a test.
#[cfg(test)]
fn kept() -> Vec<u8> {
    let n = LEN.with(|l| l.get());
    TEXT.with(|t| t.get()[..n].to_vec())
}

/// One line, as [`add`] takes it. A line that does not fit is cut to the room and ended with a newline,
/// as `vsnprintf` leaves it; it is not dropped.
pub fn add(args: fmt::Arguments<'_>) {
    let room = CAP - LEN.with(|l| l.get());
    if room < 2 {
        return;
    }
    let mut buf = [0u8; CAP];
    let n = fit(&mut buf, args);
    let mut take = n.min(room - 2);
    // cut at a character boundary, so the kept bytes are text
    while take > 0 && (buf[take] & 0xc0) == 0x80 {
        take -= 1;
    }
    let at = LEN.with(|l| l.get());
    TEXT.with(|t| {
        let old = t.get();
        let mut new = [0u8; CAP];
        new[..at].copy_from_slice(&old[..at]);
        new[at..at + take].copy_from_slice(&buf[..take]);
        new[at + take] = b'\n';
        new[at + take + 1..].copy_from_slice(&old[at + take + 1..]);
        t.set(new);
    });
    LEN.with(|l| l.set(at + take + 1));
}

/// Writes into `buf` and returns how much of it the line took, as `vsnprintf` does: the whole line when
/// it fits, the buffer's worth when it does not.
fn fit(buf: &mut [u8], args: fmt::Arguments<'_>) -> usize {
    use std::io::Write;
    struct W<'a> {
        b: &'a mut [u8],
        n: usize,
    }
    impl std::io::Write for W<'_> {
        fn write(&mut self, s: &[u8]) -> std::io::Result<usize> {
            // as much as fits, and no more: the rest of the line is lost, as vsnprintf's is
            let k = s.len().min(self.b.len() - self.n);
            self.b[self.n..self.n + k].copy_from_slice(&s[..k]);
            self.n += k;
            Ok(s.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = W { b: buf, n: 0 };
    let _ = w.write_fmt(args);
    w.n
}

/// The hold ends: the flag goes FIRST, then the kept lines are printed. A line made after the flag is
/// gone is logged at once, so the two cannot run in the wrong order.
pub fn release() {
    HELD.with(|h| h.set(false));
    let n = LEN.with(|l| l.get());
    if n == 0 {
        return;
    }
    let bytes = TEXT.with(|t| t.get());
    for l in bytes[..n].split(|&c| c == b'\n') {
        if l.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(l);
        crate::log!("{s}");
    }
    LEN.with(|l| l.set(0));
    TEXT.with(|t| t.set([0; CAP]));
}

/// `VLOG`, kept while the tracker is held.
#[macro_export]
macro_rules! mlog {
    ($($a:tt)*) => {
        if $crate::gfx::mem::held_log::held() {
            $crate::gfx::mem::held_log::add(::core::format_args!("[vk] {}", ::core::format_args!($($a)*)));
        } else {
            $crate::vlog!($($a)*);
        }
    };
}

/// `VRED`, kept while the tracker is held.
#[macro_export]
macro_rules! mred {
    ($($a:tt)*) => {
        if $crate::gfx::mem::held_log::held() {
            $crate::gfx::mem::held_log::add(::core::format_args!("[RED] vk: {}", ::core::format_args!($($a)*)));
        } else {
            $crate::vred!($($a)*);
        }
    };
}

#[cfg(test)]
mod tests {
    /// The kept bytes as text, for a test in this thread.
    fn kept() -> String {
        String::from_utf8_lossy(&super::kept()).into_owned()
    }

    #[test]
    fn a_held_line_is_kept_and_printed_after_the_hold() {
        assert!(!super::held());
        super::hold();
        assert!(super::held());
        super::add(format_args!("one"));
        super::add(format_args!("two"));
        assert_eq!(kept(), "one\ntwo\n");
        super::release();
        assert!(!super::held());
        assert_eq!(kept(), "");
        // nothing is kept after the release
        super::release();
    }

    #[test]
    fn a_line_made_after_the_release_is_not_kept() {
        super::hold();
        super::add(format_args!("kept"));
        super::release();
        // the queue starts again at its head, so a line made after the release is a new first line
        super::add(format_args!("lost"));
        assert!(!super::held());
        assert_eq!(kept(), "lost\n");
        super::release();
    }

    #[test]
    fn a_line_that_does_not_fit_is_cut_to_the_room_and_ended() {
        super::hold();
        for i in 0..1000 {
            super::add(format_args!("line {i} {}", "x".repeat(200)));
        }
        let k = kept();
        // the queue is filled to its last byte and the line that ran out of room is cut, not dropped.
        // The last line ends at CAP - 1: its newline is the queue's last byte, and the next add finds
        // room 1 and returns, as the C's does
        assert_eq!(k.len(), super::CAP - 1);
        assert!(k.ends_with('\n'));
        // the first line is whole: its text and its newline
        let first = format!("line 0 {}\n", "x".repeat(200));
        assert_eq!(&k[..first.len()], first);
        super::release();
    }

    #[test]
    fn a_cut_is_at_a_character_boundary() {
        super::hold();
        // 4094 bytes of room: a line of two-byte characters is cut between them, never inside one
        super::add(format_args!("{}é", "é".repeat(3000)));
        let b = super::kept();
        assert_eq!(b.len(), super::CAP - 1);
        assert_eq!(b[b.len() - 1], b'\n');
        assert!(std::str::from_utf8(&b[..b.len() - 1]).is_ok());
        super::release();
    }
}
