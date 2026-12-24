//! Decompressed files of a container.
//!
//! A file is held whole while it is open and then kept, newest first, within a budget: memory is tight on
//! the phone and a file decompresses again in milliseconds. A large one goes to an unlinked temporary file
//! and is mapped read-only instead: its pages are clean page cache the kernel can take back and read again,
//! not anonymous memory, and it is decompressed once.

use super::Codec;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::Instant;

const CHUNK: usize = 8 << 20;

pub struct Limits {
    /// Bytes of decompressed files kept in memory when nothing holds them.
    pub cache: u64,
    /// Files of this size and more go to a temporary file; 0: none does.
    pub disk_min: u64,
    /// Where the temporary files are made.
    pub tmp: PathBuf,
}

impl Limits {
    pub fn app(tmp: PathBuf) -> Self {
        Limits { cache: 128 << 20, disk_min: 64 << 20, tmp }
    }
}

pub struct Extent {
    pub off: u64,
    pub stored: u64,
    pub size: u64,
}

/// A decompressed file.
pub enum Buf {
    Heap(Vec<u8>),
    /// A read-only map of a temporary file.
    Map { at: *const u8, len: usize },
}
// SAFETY: neither kind is written after it is made.
unsafe impl Send for Buf {}
// SAFETY: as above.
unsafe impl Sync for Buf {}

impl std::ops::Deref for Buf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Buf::Heap(v) => v,
            // SAFETY: the map is `len` readable bytes until Drop.
            Buf::Map { at, len } => unsafe { std::slice::from_raw_parts(*at, *len) },
        }
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        if let Buf::Map { at, len } = *self {
            // SAFETY: the map made for this Buf, unmapped once.
            unsafe { libc::munmap(at.cast_mut().cast(), len.max(1)) };
        }
    }
}

#[derive(Default)]
struct Slot {
    buf: Option<Arc<Buf>>,
    used: u64,
}

pub(super) struct Cache {
    files: Vec<Extent>,
    /// One lock a file: a second thread that wants it waits for the first one's decompression.
    slots: Vec<Mutex<Slot>>,
    codec: Arc<dyn Codec>,
    limits: Limits,
    held: AtomicU64,
    clock: AtomicU64,
    what: String,
}

/// Why the temporary file did not do.
enum Disk {
    /// The frame or the container is bad: no point in trying memory.
    Bad(String),
    /// No temporary file, or the streaming decoder refused: memory is tried.
    Fallback(String),
}

/// The stored bytes of one extent, noting a failed read.
struct ExtentReader<'a> {
    file: &'a File,
    at: u64,
    left: u64,
    failed: Option<String>,
}

impl Read for ExtentReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.left.min(CHUNK as u64) as usize);
        if let Err(e) = self.file.read_exact_at(&mut out[..n], self.at) {
            self.failed = Some(format!("cannot read the extent ({e})"));
            return Err(e);
        }
        self.at += n as u64;
        self.left -= n as u64;
        Ok(n)
    }
}

/// The temporary file, refusing more than the file's size.
struct Sink {
    file: File,
    done: u64,
    size: u64,
    too_long: bool,
}

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() as u64 > self.size - self.done {
            self.too_long = true;
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.file.write_all_at(b, self.done)?;
        self.done += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Cache {
    pub(super) fn new(files: Vec<Extent>, codec: Arc<dyn Codec>, limits: Limits, what: String) -> Self {
        let slots = files.iter().map(|_| Mutex::default()).collect();
        Cache { files, slots, codec, limits, held: AtomicU64::new(0), clock: AtomicU64::new(0), what }
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    pub(super) fn get(&self, file: &File, i: u32) -> Result<Arc<Buf>, String> {
        let buf = {
            let mut s = self.slots[i as usize].lock().unwrap_or_else(PoisonError::into_inner);
            s.used = self.clock.fetch_add(1, Relaxed) + 1;
            if let Some(b) = &s.buf {
                return Ok(b.clone());
            }
            let b = Arc::new(self.load(file, &self.files[i as usize])?);
            if matches!(*b, Buf::Heap(_)) {
                self.held.fetch_add(b.len() as u64, SeqCst);
            }
            s.buf = Some(b.clone());
            b
        };
        self.trim();
        Ok(buf)
    }

    /// Frees the oldest heap buffers nothing holds until the budget is met. A map stays for the image's life.
    pub(super) fn trim(&self) {
        while self.held.load(SeqCst) > self.limits.cache {
            let free = |s: &Slot| s.buf.as_ref().is_some_and(|b| Arc::strong_count(b) == 1 && matches!(**b, Buf::Heap(_)));
            let mut oldest: Option<(u64, usize)> = None;
            for (i, m) in self.slots.iter().enumerate() {
                // a slot that is busy is being loaded or taken: not one to give up
                let s = match m.try_lock() {
                    Ok(s) => s,
                    Err(TryLockError::Poisoned(p)) => p.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                };
                if free(&s) && oldest.is_none_or(|(u, _)| s.used < u) {
                    oldest = Some((s.used, i));
                }
            }
            let Some((_, i)) = oldest else { return };
            let mut s = self.slots[i].lock().unwrap_or_else(PoisonError::into_inner);
            // references are only taken under the slot's lock, so one that is free now stays free
            if free(&s)
                && let Some(b) = s.buf.take()
            {
                self.held.fetch_sub(b.len() as u64, SeqCst);
            }
        }
    }

    fn load(&self, file: &File, x: &Extent) -> Result<Buf, String> {
        if self.limits.disk_min != 0 && x.size >= self.limits.disk_min {
            let t0 = Instant::now();
            match self.load_disk(file, x) {
                Ok(b) => {
                    log!("fs NUP: a {} MiB compressed file of {} decompressed into a temporary file ({} ms), mapped read-only", x.size >> 20, self.what, t0.elapsed().as_millis());
                    return Ok(b);
                }
                Err(Disk::Bad(why)) => return Err(why),
                Err(Disk::Fallback(why)) => log!("[RED] fs NUP: a {} MiB compressed file is decompressed into memory: {why}", x.size >> 20),
            }
        }
        let size = usize::try_from(x.size).map_err(|_| "too large".to_string())?;
        let stored = usize::try_from(x.stored).map_err(|_| "too large".to_string())?;
        let (mut out, mut src) = (Vec::new(), Vec::new());
        if out.try_reserve_exact(size).is_err() || src.try_reserve_exact(stored).is_err() {
            return Err(format!("out of memory for {size} bytes"));
        }
        out.resize(size, 0);
        src.resize(stored, 0);
        file.read_exact_at(&mut src, x.off).map_err(|e| format!("cannot read the extent ({e})"))?;
        self.codec.decompress(&src, &mut out)?;
        Ok(Buf::Heap(out))
    }

    fn load_disk(&self, file: &File, x: &Extent) -> Result<Buf, Disk> {
        let mut template = self.limits.tmp.as_os_str().as_bytes().to_vec();
        template.extend_from_slice(b"/nup-XXXXXX\0");
        // SAFETY: a NUL-terminated template that mkstemp writes in place.
        let fd = unsafe { libc::mkstemp(template.as_mut_ptr().cast()) };
        if fd < 0 {
            return Err(Disk::Fallback(format!("no temporary file in {} ({})", self.limits.tmp.display(), io::Error::last_os_error())));
        }
        // SAFETY: a new descriptor nothing else holds.
        let out = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        if let Ok(path) = CString::new(&template[..template.len() - 1]) {
            // SAFETY: a NUL-terminated path; the descriptor keeps the file.
            unsafe { libc::unlink(path.as_ptr()) };
        }
        let mut src = ExtentReader { file, at: x.off, left: x.stored, failed: None };
        let mut sink = Sink { file: out, done: 0, size: x.size, too_long: false };
        let r = self.codec.stream(&mut src, &mut sink);
        if let Some(why) = src.failed {
            return Err(Disk::Bad(why));
        }
        if sink.too_long {
            return Err(Disk::Bad(format!("zstd: the frame is longer than the file's {} bytes", x.size)));
        }
        r.map_err(Disk::Fallback)?;
        if sink.done != x.size {
            return Err(Disk::Bad(format!("zstd: short frame ({} of {} bytes)", sink.done, x.size)));
        }
        let len = x.size as usize;
        // SAFETY: a fresh read-only map of a file of `len` bytes; the map keeps the file after it closes.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len.max(1), libc::PROT_READ, libc::MAP_SHARED, sink.file.as_raw_fd(), 0) };
        if p == libc::MAP_FAILED {
            return Err(Disk::Fallback(format!("cannot map the temporary file ({})", io::Error::last_os_error())));
        }
        Ok(Buf::Map { at: p.cast(), len })
    }
}
