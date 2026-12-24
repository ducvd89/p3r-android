//! The host's log: lines on stderr, which the launcher writes to the run's log file.

use std::fmt;
use std::io::Write;

/// One line, in one `write`: another thread's line cannot land inside it. Does not allocate for lines
/// up to 1 KiB, so it can be used where the heap must not be.
pub fn line(args: fmt::Arguments<'_>) {
    struct Buf {
        b: [u8; 1024],
        n: usize,
        big: Option<Vec<u8>>,
    }
    impl Write for Buf {
        fn write(&mut self, s: &[u8]) -> std::io::Result<usize> {
            if let Some(v) = &mut self.big {
                v.extend_from_slice(s);
            } else if self.n + s.len() <= self.b.len() {
                self.b[self.n..self.n + s.len()].copy_from_slice(s);
                self.n += s.len();
            } else {
                let mut v = self.b[..self.n].to_vec();
                v.extend_from_slice(s);
                self.big = Some(v);
            }
            Ok(s.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut b = Buf { b: [0; 1024], n: 0, big: None };
    let _ = b.write_all(b"[dm] ");
    let _ = b.write_fmt(args);
    let _ = b.write_all(b"\n");
    let bytes: &[u8] = b.big.as_deref().unwrap_or(&b.b[..b.n]);
    // SAFETY: a plain write of an initialized buffer to stderr. libc directly: std's stderr lock is not
    // the one the C code takes, and one write is whole either way.
    unsafe { libc::write(2, bytes.as_ptr().cast(), bytes.len()) };
}

/// A line of the host's log. Start a line that reports a fault with `[RED]`: the log digest looks for it.
#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { $crate::log::line(::core::format_args!($($a)*)) };
}

/// Logs why and ends the process: for a state the game cannot run in.
#[macro_export]
macro_rules! die {
    ($($a:tt)*) => {{
        $crate::log::line(::core::format_args!("FATAL {}", ::core::format_args!($($a)*)));
        ::std::process::abort()
    }};
}
