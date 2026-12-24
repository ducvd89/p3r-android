//! The run's log: the host's stdout and stderr go straight into the file, so nothing is lost when the
//! process dies, and a thread copies the new lines to logcat.

/// Cuts what is read from the file into lines; a line longer than the buffer comes out in pieces.
pub struct Lines {
    buf: Box<[u8; 8191]>,
    have: usize,
}

impl Lines {
    pub fn new() -> Lines {
        Lines { buf: Box::new([0; 8191]), have: 0 }
    }

    /// Where the next read goes; never empty.
    pub fn spare(&mut self) -> &mut [u8] {
        &mut self.buf[self.have..]
    }

    /// `n` bytes were read into [`Self::spare`].
    pub fn took(&mut self, n: usize, mut line: impl FnMut(&[u8])) {
        self.have += n;
        let mut start = 0;
        while let Some(end) = self.buf[start..self.have].iter().position(|&b| b == b'\n') {
            line(&self.buf[start..start + end]);
            start += end + 1;
        }
        self.buf.copy_within(start..self.have, 0);
        self.have -= start;
        if self.have == self.buf.len() {
            line(&self.buf[..]);
            self.have = 0;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
}

pub fn level(line: &[u8]) -> Level {
    let has = |word: &[u8]| line.windows(word.len()).any(|w| w == word);
    if has(b"FATAL") || has(b"CRASH") {
        Level::Error
    } else if has(b"[RED]") {
        Level::Warn
    } else {
        Level::Info
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub use device::open;

#[cfg(all(target_os = "android", not(test)))]
mod device {
    use super::{Level, Lines, level};
    use std::ffi::{CString, c_char, c_int};
    use std::fs::{File, OpenOptions};
    use std::io::Read;
    use std::os::fd::{AsRawFd, IntoRawFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Duration;

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    unsafe extern "C" {
        static stdout: *mut libc::FILE;
        static stderr: *mut libc::FILE;
    }

    fn logcat(line: &[u8]) {
        let priority = match level(line) {
            Level::Error => 6,
            Level::Warn => 5,
            Level::Info => 4,
        };
        let text: Vec<u8> = line.iter().copied().take_while(|&b| b != 0).chain([0]).collect();
        // SAFETY: a NUL-terminated tag and text.
        unsafe { __android_log_write(priority, c"nxnative".as_ptr(), text.as_ptr().cast()) };
    }

    /// Blocks until the file is written, so an idle game costs no wake-ups; a timer without inotify.
    struct Watch(c_int);

    impl Watch {
        fn new(path: &str) -> Watch {
            let Ok(path) = CString::new(path) else { return Watch(-1) };
            // SAFETY: a descriptor of this thread's and a NUL-terminated path.
            unsafe {
                let fd = libc::inotify_init1(libc::IN_CLOEXEC);
                if fd >= 0 && libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_MODIFY) < 0 {
                    libc::close(fd);
                    return Watch(-1);
                }
                Watch(fd)
            }
        }

        fn wait(&self) {
            if self.0 >= 0 {
                let mut events = [0u8; 512];
                // SAFETY: reads into the buffer. A write made before this read has left its event.
                let n = unsafe { libc::read(self.0, events.as_mut_ptr().cast(), events.len()) };
                if n > 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn tail(path: String) {
        let Ok(mut file) = File::open(&path) else { return };
        let watch = Watch::new(&path);
        let mut lines = Lines::new();
        loop {
            match file.read(lines.spare()) {
                Ok(n) if n > 0 => lines.took(n, logcat),
                _ => watch.wait(),
            }
        }
    }

    /// Starts the log at `path`, empty. False when it cannot be made.
    pub fn open(path: &str) -> bool {
        // append: every writer of either descriptor adds at the end
        let file = OpenOptions::new().append(true).create(true).mode(0o644).open(path).and_then(|f| f.set_len(0).map(|()| f));
        let file = match file {
            Ok(f) => f,
            Err(e) => {
                logcat(format!("FATAL cannot open the log {path}: {e}").as_bytes());
                return false;
            }
        };
        // SAFETY: stdio's own streams, and a descriptor that stays open for the process's life.
        unsafe {
            libc::fflush(stdout);
            libc::fflush(stderr);
            libc::dup2(file.as_raw_fd(), 1);
            libc::dup2(file.as_raw_fd(), 2);
            libc::setvbuf(stdout, std::ptr::null_mut(), libc::_IOLBF, 0);
            libc::setvbuf(stderr, std::ptr::null_mut(), libc::_IONBF, 0);
        }
        let _ = file.into_raw_fd();
        let path = path.to_string();
        let _ = std::thread::Builder::new().name("nxlog".into()).spawn(move || tail(path));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(lines: &mut Lines, mut data: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while !data.is_empty() {
            let spare = lines.spare();
            let n = spare.len().min(data.len());
            spare[..n].copy_from_slice(&data[..n]);
            lines.took(n, |l| out.push(l.to_vec()));
            data = &data[n..];
        }
        out
    }

    #[test]
    fn lines_wait_for_their_end() {
        let mut l = Lines::new();
        assert!(feed(&mut l, b"one").is_empty());
        assert_eq!(feed(&mut l, b" two\n\nthree"), [b"one two".to_vec(), Vec::new()]);
        assert_eq!(feed(&mut l, b"\n"), [b"three".to_vec()]);
        let long = feed(&mut l, &[vec![b'x'; 9000], vec![b'\n']].concat());
        assert_eq!(long.iter().map(Vec::len).collect::<Vec<_>>(), [8191, 809]);
    }

    #[test]
    fn levels() {
        assert_eq!(level(b"[dm] FATAL x"), Level::Error);
        assert_eq!(level(b"[dm] CRASH sig=11"), Level::Error);
        assert_eq!(level(b"[RED] [nxlaunch] x"), Level::Warn);
        assert_eq!(level(b"main: ok"), Level::Info);
    }
}
