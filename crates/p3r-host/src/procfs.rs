//! The text `/proc` gives, and the thread names it keeps. Readers that must not allocate take their
//! buffer from the caller, or use a small one of their own: they also run in the crash handler, at the
//! process's mapping limit and on small guest stacks.

/// Calls `f` with each line `read` gives, without its newline, until `f` returns false. A line longer
/// than the buffer is cut. `read` returns how many bytes it put in, 0 at the end.
pub fn for_each_line(buf: &mut [u8], mut read: impl FnMut(&mut [u8]) -> usize, mut f: impl FnMut(&[u8]) -> bool) {
    let (mut len, mut skipping) = (0, false);
    loop {
        let n = read(&mut buf[len..]);
        let end = len + n;
        let mut at = 0;
        while let Some(i) = buf[at..end].iter().position(|&c| c == b'\n') {
            if !std::mem::take(&mut skipping) && !f(&buf[at..at + i]) {
                return;
            }
            at += i + 1;
        }
        if n == 0 {
            if at < end && !skipping {
                f(&buf[at..end]);
            }
            return;
        }
        len = end - at;
        buf.copy_within(at..end, 0);
        if len == buf.len() {
            if !skipping && !f(&buf[..len]) {
                return;
            }
            (skipping, len) = (true, 0);
        }
    }
}

/// `read(2)`, again after a signal; 0 at the end and on an error.
pub fn read_fd(fd: i32, buf: &mut [u8]) -> usize {
    loop {
        // SAFETY: a buffer of the length given.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            return n as usize;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return 0;
        }
    }
}

/// An open file that closes itself. No allocation.
pub struct Fd(pub i32);

impl Fd {
    pub fn open(path: &std::ffi::CStr) -> Option<Fd> {
        // SAFETY: a NUL-terminated path.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        (fd >= 0).then_some(Fd(fd))
    }
}

impl Drop for Fd {
    fn drop(&mut self) {
        // SAFETY: the descriptor this owns.
        unsafe { libc::close(self.0) };
    }
}

/// The start of a short `/proc` file, in one read.
pub fn read_small<'a>(path: &std::ffi::CStr, buf: &'a mut [u8]) -> Option<&'a [u8]> {
    let n = read_fd(Fd::open(path)?.0, buf);
    (n > 0).then(|| &buf[..n])
}

/// `for_each_line` over a file; false when it cannot be opened.
pub fn file_lines(path: &std::ffi::CStr, buf: &mut [u8], f: impl FnMut(&[u8]) -> bool) -> bool {
    let Some(fd) = Fd::open(path) else { return false };
    for_each_line(buf, |b| read_fd(fd.0, b), f);
    true
}

/// One line of `/proc/self/maps`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Mapping {
    pub start: u64,
    pub end: u64,
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

fn hex(s: &[u8]) -> Option<u64> {
    u64::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
}

pub fn parse_map_line(line: &[u8]) -> Option<Mapping> {
    let mut fields = line.split(|&c| c == b' ');
    let span = fields.next()?;
    let perm = fields.next()?;
    let dash = span.iter().position(|&c| c == b'-')?;
    Some(Mapping {
        start: hex(&span[..dash])?,
        end: hex(&span[dash + 1..])?,
        read: perm.first() == Some(&b'r'),
        write: perm.get(1) == Some(&b'w'),
        exec: perm.get(2) == Some(&b'x'),
    })
}

/// Field `n` (3 or later) of `/proc/<..>/stat`. The command name, field 2, may hold spaces and
/// parentheses: fields are counted from after its last `)`.
pub fn stat_field(stat: &[u8], n: usize) -> Option<&[u8]> {
    let close = stat.iter().rposition(|&c| c == b')')?;
    stat[close + 1..].split(|c| c.is_ascii_whitespace()).filter(|f| !f.is_empty()).nth(n.checked_sub(3)?)
}

/// The name a thread gets: printable ASCII, 15 bytes and a NUL. Linux keeps 15 bytes, so a longer
/// UTF-8 name could be cut inside a character; some phones' services read every thread's name over
/// JNI and abort the game on bytes that are not UTF-8. A run of other bytes becomes one `_`.
pub fn thread_name_ascii(name: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let mut n = 0;
    for &c in name.iter().take_while(|&&c| c != 0) {
        if n >= 15 {
            break;
        }
        if (0x20..=0x7e).contains(&c) {
            out[n] = c;
            n += 1;
        } else if n == 0 || out[n - 1] != b'_' {
            out[n] = b'_';
            n += 1;
        }
    }
    if n == 0 {
        out[..5].copy_from_slice(b"guest");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[u8], cap: usize, chunk: usize) -> Vec<Vec<u8>> {
        let mut buf = vec![0; cap];
        let (mut at, mut out) = (0, Vec::new());
        for_each_line(
            &mut buf,
            |b| {
                let n = chunk.min(b.len()).min(text.len() - at);
                b[..n].copy_from_slice(&text[at..at + n]);
                at += n;
                n
            },
            |l| {
                out.push(l.to_vec());
                true
            },
        );
        out
    }

    #[test]
    fn lines_across_reads_and_long_ones() {
        for chunk in [1, 2, 5, 100] {
            assert_eq!(lines(b"ab\ncd\n\nef", 8, chunk), [&b"ab"[..], b"cd", b"", b"ef"], "{chunk}");
            assert_eq!(lines(b"0123456789abc\nz\n", 4, chunk), [&b"0123"[..], b"z"], "{chunk}");
        }
    }

    #[test]
    fn map_lines() {
        let m = parse_map_line(b"7f00a000-7f00c000 rw-p 00000000 00:00 0   [anon:x]").unwrap();
        assert_eq!(m, Mapping { start: 0x7f00a000, end: 0x7f00c000, read: true, write: true, exec: false });
        assert!(parse_map_line(b"1000-2000 r-xp 0 0 0").unwrap().exec);
        assert_eq!(parse_map_line(b"garbage"), None);
    }

    #[test]
    fn stat_fields_after_a_name_with_spaces() {
        let s = b"12 (a) b) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 0\n";
        assert_eq!(stat_field(s, 3), Some(&b"S"[..]));
        assert_eq!(stat_field(s, 22), Some(&b"4242"[..]));
        assert_eq!(stat_field(s, 40), None);
    }

    #[test]
    fn names_are_printable_ascii() {
        let name = |s: &str| {
            let n = thread_name_ascii(s.as_bytes());
            String::from_utf8(n.iter().copied().take_while(|&c| c != 0).collect()).unwrap()
        };
        assert_eq!(name("RenderThread 1"), "RenderThread 1");
        assert_eq!(name("abセーブcd"), "ab_cd");
        assert_eq!(name("0123456789abcdefgh"), "0123456789abcde");
        assert_eq!(name(""), "guest");
        assert_eq!(name("\u{1}"), "_");
    }
}
