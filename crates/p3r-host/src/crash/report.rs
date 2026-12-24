//! The pieces of the crash report that run in the signal handler: lines written with `write(2)` from a
//! buffer on the stack, so no lock another thread may hold and no allocation.

use crate::procfs;
use crate::sys::Module;
use std::ffi::{CStr, c_void};
use std::fmt::{self, Write};

unsafe extern "C" {
    // loader.c: the module holding an address, its patch area included.
    fn module_of(p: *const c_void) -> *const Module;
}

pub fn module_at<'a>(a: u64) -> Option<&'a Module> {
    // SAFETY: module_of only reads the module table, which does not move.
    unsafe { module_of(a as *const c_void).as_ref() }
}

/// A buffered writer of a file descriptor. Writes when a line ends, when full and when dropped.
pub struct Out {
    fd: i32,
    n: usize,
    buf: [u8; 512],
}

impl Out {
    pub fn new(fd: i32) -> Out {
        Out { fd, n: 0, buf: [0; 512] }
    }

    pub fn flush(&mut self) {
        let mut at = 0;
        while at < self.n {
            // SAFETY: the filled part of the buffer.
            let k = unsafe { libc::write(self.fd, self.buf[at..].as_ptr().cast(), self.n - at) };
            if k <= 0 {
                break;
            }
            at += k as usize;
        }
        self.n = 0;
    }

    pub fn bytes(&mut self, mut b: &[u8]) {
        while !b.is_empty() {
            let k = b.len().min(self.buf.len() - self.n);
            self.buf[self.n..self.n + k].copy_from_slice(&b[..k]);
            self.n += k;
            b = &b[k..];
            if self.n == self.buf.len() {
                self.flush();
            }
        }
    }
}

impl Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.bytes(s.as_bytes());
        if s.ends_with('\n') {
            self.flush();
        }
        Ok(())
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        self.flush();
    }
}

macro_rules! out {
    ($o:expr, $($a:tt)*) => {{ let _ = ::std::fmt::Write::write_fmt($o, ::core::format_args!($($a)*)); }};
}
pub(crate) use out;

/// As C's `%#llx`, which the log digest reads: 0 has no prefix.
pub struct Hex(pub u64);

impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 { f.write_str("0") } else { write!(f, "{:#x}", self.0) }
    }
}

fn text(p: *const libc::c_char) -> Option<&'static [u8]> {
    // SAFETY: the dynamic linker's strings live as long as their library, which is never unloaded here.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_bytes())
}

/// An address as ` tag=module+offset`, else ` tag=symbol+offset`, else (a stripped library) its file and
/// the offset in it for a symbolizer on the unstripped build, else the number.
pub fn address(o: &mut Out, tag: &str, a: u64) {
    let eq = if tag.is_empty() { "" } else { "=" };
    if let Some(m) = module_at(a) {
        out!(o, " {tag}{eq}{}+{}", m.name(), Hex(a.wrapping_sub(m.base_addr())));
        return;
    }
    // SAFETY: a plain struct of pointers that dladdr fills.
    let mut di: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: any address may be asked about.
    let known = unsafe { libc::dladdr(a as *const c_void, &mut di) } != 0;
    if known && let Some(sym) = text(di.dli_sname) {
        out!(o, " {tag}{eq}");
        o.bytes(sym);
        out!(o, "+{}", Hex(a.wrapping_sub(di.dli_saddr as u64)));
    } else if known && !di.dli_fbase.is_null() && let Some(file) = text(di.dli_fname) {
        out!(o, " {tag}{eq}{} (", Hex(a));
        o.bytes(file.rsplit(|&c| c == b'/').next().unwrap_or(file));
        out!(o, "+{})", Hex(a.wrapping_sub(di.dli_fbase as u64)));
    } else {
        out!(o, " {tag}{eq}{}", Hex(a));
    }
}

/// A word of memory that may not be readable.
pub fn read_words<const N: usize>(a: u64) -> Option<[u64; N]> {
    let mut w = [0u64; N];
    // SAFETY: the kernel checks the source; the destination is `w`.
    (unsafe { crate::plat::memory::plat_mem_read(a, w.as_mut_ptr().cast(), N * 8) } == 0).then_some(w)
}

/// The x29 chain from `fp`: `[fp]` is the caller's fp, `[fp + 8]` the return address. Only aligned,
/// rising frames, read so that a bad one fails: code without frame pointers keeps data in x29.
pub fn frames(mut fp: u64, mut f: impl FnMut(u64)) {
    for _ in 0..32 {
        if fp == 0 || fp & 7 != 0 {
            break;
        }
        let Some([next, ret]) = read_words::<2>(fp) else { break };
        f(ret);
        if next <= fp {
            break;
        }
        fp = next;
    }
}

pub fn backtrace(o: &mut Out, fp: u64) {
    out!(o, "[dm] bt:");
    frames(fp, |ra| address(o, "", ra));
    out!(o, "\n");
}

/// The lines of the memory map around `a`: the one before, the one holding it (or the gap), the next.
pub fn maps_around(o: &mut Out, a: u64) {
    let (mut buf, mut prev, mut prev_len, mut found) = ([0u8; 384], [0u8; 384], 0, false);
    procfs::file_lines(c"/proc/self/maps", &mut buf, |line| {
        let Some(m) = procfs::parse_map_line(line) else { return true };
        let show = |o: &mut Out, mark: &str, l: &[u8]| {
            out!(o, "[dm] fault maps: {mark}");
            o.bytes(l);
            out!(o, "\n");
        };
        if found {
            show(o, "  ", line);
            return false;
        }
        if m.end <= a {
            prev_len = line.len();
            prev[..prev_len].copy_from_slice(line);
            return true;
        }
        if prev_len != 0 {
            show(o, "  ", &prev[..prev_len]);
        }
        if m.start > a {
            out!(o, "[dm] fault maps: > {} is in no mapping\n", Hex(a));
            show(o, "  ", line);
            return false;
        }
        show(o, "> ", line);
        found = true;
        true
    });
}
