//! Just enough of the zip format for a save: deflated entries written as a stream, stored or deflated
//! ones read as a stream. zlib is the system's.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::io::{self, Read, Write};

const LOCAL: u32 = 0x0403_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;
/// Sizes follow the data; names are UTF-8.
const FLAGS: u16 = 0x0808;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;

#[repr(C)]
struct ZStream {
    next_in: *const u8,
    avail_in: c_uint,
    total_in: c_ulong,
    next_out: *mut u8,
    avail_out: c_uint,
    total_out: c_ulong,
    msg: *const c_char,
    state: *mut c_void,
    zalloc: *const c_void,
    zfree: *const c_void,
    opaque: *const c_void,
    data_type: c_int,
    adler: c_ulong,
    reserved: c_ulong,
}

const Z_OK: c_int = 0;
const Z_STREAM_END: c_int = 1;
const Z_NO_FLUSH: c_int = 0;
const Z_FINISH: c_int = 4;
const RAW_WINDOW: c_int = -15;

unsafe extern "C" {
    fn zlibVersion() -> *const c_char;
    fn crc32(crc: c_ulong, data: *const u8, n: c_uint) -> c_ulong;
    fn deflateInit2_(s: *mut ZStream, level: c_int, method: c_int, bits: c_int, mem: c_int, strategy: c_int, version: *const c_char, size: c_int) -> c_int;
    fn deflate(s: *mut ZStream, flush: c_int) -> c_int;
    fn deflateEnd(s: *mut ZStream) -> c_int;
    fn inflateInit2_(s: *mut ZStream, bits: c_int, version: *const c_char, size: c_int) -> c_int;
    fn inflate(s: *mut ZStream, flush: c_int) -> c_int;
    fn inflateEnd(s: *mut ZStream) -> c_int;
}

fn crc(sum: u32, data: &[u8]) -> u32 {
    // SAFETY: the buffer and its own length; the callers' buffers are far below 4 GiB.
    unsafe { crc32(sum.into(), data.as_ptr(), data.len() as c_uint) as u32 }
}

/// One raw deflate stream, in either direction.
struct Z {
    /// Boxed: zlib keeps a pointer back to it.
    s: Box<ZStream>,
    deflating: bool,
}

impl Z {
    fn new(deflating: bool) -> io::Result<Z> {
        // SAFETY: an all-zero z_stream is what zlib's init takes (null allocators: its own).
        let mut s: Box<ZStream> = Box::new(unsafe { std::mem::zeroed() });
        let size = size_of::<ZStream>() as c_int;
        // SAFETY: a zeroed stream of the size given and zlib's own version string.
        let code = unsafe {
            if deflating {
                deflateInit2_(&mut *s, -1, DEFLATED.into(), RAW_WINDOW, 8, 0, zlibVersion(), size)
            } else {
                inflateInit2_(&mut *s, RAW_WINDOW, zlibVersion(), size)
            }
        };
        if code != Z_OK {
            return Err(io::Error::other("zlib cannot start"));
        }
        Ok(Z { s, deflating })
    }

    /// Takes from `input`, fills `out`: (bytes taken, bytes made, the stream ended).
    fn step(&mut self, input: &[u8], out: &mut [u8], finish: bool) -> io::Result<(usize, usize, bool)> {
        self.s.next_in = input.as_ptr();
        self.s.avail_in = input.len() as c_uint;
        self.s.next_out = out.as_mut_ptr();
        self.s.avail_out = out.len() as c_uint;
        let flush = if finish { Z_FINISH } else { Z_NO_FLUSH };
        // SAFETY: both buffers with their own lengths, set just above.
        let code = unsafe { if self.deflating { deflate(&mut *self.s, flush) } else { inflate(&mut *self.s, flush) } };
        const Z_BUF_ERROR: c_int = -5;
        if !matches!(code, Z_OK | Z_STREAM_END | Z_BUF_ERROR) {
            return Err(broken("the data does not unpack"));
        }
        Ok((input.len() - self.s.avail_in as usize, out.len() - self.s.avail_out as usize, code == Z_STREAM_END))
    }
}

impl Drop for Z {
    fn drop(&mut self) {
        // SAFETY: a stream its init accepted.
        unsafe { if self.deflating { deflateEnd(&mut *self.s) } else { inflateEnd(&mut *self.s) } };
    }
}

/// The content of a plain gzip block that is `size` long.
pub fn gunzip(data: &[u8], size: usize) -> io::Result<Vec<u8>> {
    const HEAD: usize = 10;
    if data.len() < HEAD + 8 || data[..4] != [0x1f, 0x8b, 8, 0] || size > 64 << 20 {
        return Err(broken("the data does not unpack"));
    }
    let mut out = vec![0; size];
    // one more byte of room shows a content that is longer
    let mut over = [0; 1];
    let mut z = Z::new(false)?;
    let (taken, made, ended) = z.step(&data[HEAD..], &mut out, false)?;
    let ended = ended || z.step(&data[HEAD + taken..], &mut over, false)?.1 == 0;
    let sum = u32::from_le_bytes(data[data.len() - 8..data.len() - 4].try_into().unwrap_or_default());
    if made != size || !ended || crc(0, &out) != sum {
        return Err(broken("the data does not unpack"));
    }
    Ok(out)
}

fn broken(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// The local time as zip keeps it.
fn dos_time() -> u32 {
    // SAFETY: libc fills the struct from the time given.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    let year = (tm.tm_year - 80).max(0) as u32;
    year << 25 | (tm.tm_mon as u32 + 1) << 21 | (tm.tm_mday as u32) << 16 | (tm.tm_hour as u32) << 11 | (tm.tm_min as u32) << 5 | (tm.tm_sec as u32 / 2)
}

struct Record {
    name: String,
    crc: u32,
    packed: u32,
    size: u32,
    at: u32,
}

pub struct Writer<W: Write> {
    out: W,
    written: u64,
    time: u32,
    records: Vec<Record>,
}

fn small(n: u64) -> io::Result<u32> {
    u32::try_from(n)
        .ok()
        .filter(|&n| n < u32::MAX)
        .ok_or_else(|| io::Error::other("4 GiB or more does not go into a save's zip"))
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> Self {
        Writer {
            out,
            written: 0,
            time: dos_time(),
            records: Vec::new(),
        }
    }

    fn put(&mut self, data: &[u8]) -> io::Result<()> {
        self.out.write_all(data)?;
        self.written += data.len() as u64;
        Ok(())
    }

    /// One entry; a folder's name ends in `/` and has no data.
    pub fn entry(&mut self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        let at = small(self.written)?;
        let length = u16::try_from(name.len()).map_err(|_| io::Error::other("a name is too long"))?;
        let mut head = Vec::new();
        put32(&mut head, LOCAL);
        for x in [20, FLAGS, DEFLATED] {
            put16(&mut head, x);
        }
        put32(&mut head, self.time);
        head.extend_from_slice(&[0; 12]);
        put16(&mut head, length);
        put16(&mut head, 0);
        head.extend_from_slice(name.as_bytes());
        self.put(&head)?;

        let mut z = Z::new(true)?;
        let (mut input, mut out) = (vec![0; 1 << 16], vec![0; 1 << 16]);
        let (mut sum, mut size, start) = (0, 0u64, self.written);
        loop {
            let n = match data.read(&mut input) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            sum = crc(sum, &input[..n]);
            size += n as u64;
            let mut taken = 0;
            loop {
                let (used, made, end) = z.step(&input[taken..n], &mut out, n == 0)?;
                taken += used;
                self.put(&out[..made])?;
                if end || (n != 0 && taken == n && made < out.len()) {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        let record = Record {
            name: name.into(),
            crc: sum,
            packed: small(self.written - start)?,
            size: small(size)?,
            at,
        };
        let mut tail = Vec::new();
        for x in [DESCRIPTOR, record.crc, record.packed, record.size] {
            put32(&mut tail, x);
        }
        self.records.push(record);
        self.put(&tail)
    }

    /// The central directory; the zip is whole only after this.
    pub fn finish(mut self) -> io::Result<W> {
        let start = self.written;
        let mut dir = Vec::new();
        for r in &self.records {
            put32(&mut dir, CENTRAL);
            for x in [20, 20, FLAGS, DEFLATED] {
                put16(&mut dir, x);
            }
            for x in [self.time, r.crc, r.packed, r.size] {
                put32(&mut dir, x);
            }
            put16(&mut dir, r.name.len() as u16);
            dir.extend_from_slice(&[0; 12]);
            put32(&mut dir, r.at);
            dir.extend_from_slice(r.name.as_bytes());
        }
        let (count, length, start32) = (self.records.len() as u64, dir.len() as u64, small(start)?);
        if count >= u64::from(u16::MAX) {
            put32(&mut dir, END64);
            put64(&mut dir, 44);
            put16(&mut dir, 45);
            put16(&mut dir, 45);
            put32(&mut dir, 0);
            put32(&mut dir, 0);
            for x in [count, count, length, start] {
                put64(&mut dir, x);
            }
            put32(&mut dir, LOCATOR64);
            put32(&mut dir, 0);
            put64(&mut dir, start + length);
            put32(&mut dir, 1);
        }
        put32(&mut dir, END);
        put32(&mut dir, 0);
        let short = count.min(u64::from(u16::MAX)) as u16;
        put16(&mut dir, short);
        put16(&mut dir, short);
        put32(&mut dir, small(length)?);
        put32(&mut dir, start32);
        put16(&mut dir, 0);
        self.put(&dir)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

struct Entry {
    method: u16,
    described: bool,
    crc: u32,
    packed: u64,
    size: u64,
}

/// Reads entry after entry from the front, then requires the directory at the end, so that a zip that
/// was cut off is an error and not a shorter zip.
pub struct Reader<R: Read> {
    from: R,
    buf: Box<[u8]>,
    pos: usize,
    len: usize,
    open: Option<Entry>,
}

fn cut_off() -> io::Error {
    broken("the zip is cut off or is not a zip")
}

impl<R: Read> Reader<R> {
    pub fn new(from: R) -> Self {
        Reader {
            from,
            buf: vec![0; 1 << 16].into_boxed_slice(),
            pos: 0,
            len: 0,
            open: None,
        }
    }

    /// Bytes waiting; empty only at the end of the input.
    fn waiting(&mut self) -> io::Result<&[u8]> {
        while self.pos == self.len {
            match self.from.read(&mut self.buf) {
                Ok(0) => break,
                Ok(n) => (self.pos, self.len) = (0, n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(&self.buf[self.pos..self.len])
    }

    fn exact(&mut self, out: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < out.len() {
            let have = self.waiting()?;
            let n = have.len().min(out.len() - done);
            if n == 0 {
                return Err(cut_off());
            }
            out[done..done + n].copy_from_slice(&have[..n]);
            self.pos += n;
            done += n;
        }
        Ok(())
    }

    fn bytes(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; n];
        self.exact(&mut out)?;
        Ok(out)
    }

    fn u16(&mut self) -> io::Result<u16> {
        let mut b = [0; 2];
        self.exact(&mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn u32(&mut self) -> io::Result<u32> {
        let mut b = [0; 4];
        self.exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn u64(&mut self) -> io::Result<u64> {
        let mut b = [0; 8];
        self.exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    /// The next entry's name; `None` after the last one of a whole zip.
    pub fn next(&mut self) -> io::Result<Option<String>> {
        if self.open.is_some() {
            self.data(&mut io::sink())?;
        }
        let signature = self.u32()?;
        if signature != LOCAL {
            self.end(signature)?;
            return Ok(None);
        }
        let _version = self.u16()?;
        let flags = self.u16()?;
        let method = self.u16()?;
        let _time = self.u32()?;
        let crc = self.u32()?;
        let mut packed = u64::from(self.u32()?);
        let mut size = u64::from(self.u32()?);
        let name_length = self.u16()?;
        let extra_length = self.u16()?;
        let name = String::from_utf8(self.bytes(name_length.into())?).map_err(|_| broken("a name in the zip cannot be read"))?;
        let extra = self.bytes(extra_length.into())?;
        if size == u64::from(u32::MAX) {
            (size, packed) = zip64(&extra).ok_or_else(|| broken("the zip has a bad entry"))?;
        }
        let described = flags & 8 != 0;
        if flags & 1 != 0 {
            return Err(broken("the zip is encrypted"));
        }
        if !matches!(method, STORED | DEFLATED) || (method == STORED && described) {
            return Err(broken("the zip is packed in a way the app cannot read"));
        }
        self.open = Some(Entry {
            method,
            described,
            crc,
            packed,
            size,
        });
        Ok(Some(name))
    }

    /// The open entry's data into `to`, checked against its CRC and size. Returns the size.
    pub fn data(&mut self, to: &mut dyn Write) -> io::Result<u64> {
        let Some(mut e) = self.open.take() else { return Ok(0) };
        let (mut sum, mut size, mut packed) = (0, 0u64, 0u64);
        if e.method == STORED {
            while packed < e.packed {
                let n = (e.packed - packed).min(self.waiting()?.len() as u64) as usize;
                if n == 0 {
                    return Err(cut_off());
                }
                to.write_all(&self.buf[self.pos..self.pos + n])?;
                sum = crc(sum, &self.buf[self.pos..self.pos + n]);
                self.pos += n;
                packed += n as u64;
            }
            size = packed;
        } else {
            let mut z = Z::new(false)?;
            let mut out = vec![0; 1 << 16];
            loop {
                if self.waiting()?.is_empty() {
                    return Err(cut_off());
                }
                let (used, made, end) = z.step(&self.buf[self.pos..self.len], &mut out, false)?;
                self.pos += used;
                packed += used as u64;
                to.write_all(&out[..made])?;
                sum = crc(sum, &out[..made]);
                size += made as u64;
                if end {
                    break;
                }
                if used == 0 && made == 0 {
                    return Err(broken("the data does not unpack"));
                }
            }
        }
        if e.described {
            let wide = packed > u64::from(u32::MAX) || size > u64::from(u32::MAX);
            let mut first = self.u32()?;
            if first == DESCRIPTOR {
                first = self.u32()?;
            }
            e.crc = first;
            (e.packed, e.size) = if wide { (self.u64()?, self.u64()?) } else { (self.u32()?.into(), self.u32()?.into()) };
        }
        if (sum, packed, size) != (e.crc, e.packed, e.size) {
            return Err(broken("an entry of the zip is damaged"));
        }
        Ok(size)
    }

    fn end(&mut self, mut signature: u32) -> io::Result<()> {
        loop {
            match signature {
                CENTRAL => {
                    self.bytes(24)?;
                    let lengths = usize::from(self.u16()?) + usize::from(self.u16()?) + usize::from(self.u16()?);
                    self.bytes(12 + lengths)?;
                }
                END64 => {
                    let n = self.u64()?;
                    self.bytes(usize::try_from(n).ok().filter(|&n| n <= 1 << 16).ok_or_else(cut_off)?)?;
                }
                LOCATOR64 => {
                    self.bytes(16)?;
                }
                END => {
                    self.bytes(16)?;
                    let comment = self.u16()?;
                    self.bytes(comment.into())?;
                    return Ok(());
                }
                _ => return Err(cut_off()),
            }
            signature = self.u32()?;
        }
    }
}

/// The unpacked and packed sizes of a local header's zip64 field.
fn zip64(mut extra: &[u8]) -> Option<(u64, u64)> {
    while extra.len() >= 4 {
        let (id, n) = (u16::from_le_bytes([extra[0], extra[1]]), usize::from(u16::from_le_bytes([extra[2], extra[3]])));
        let field = extra.get(4..4 + n)?;
        if id == 1 && n >= 16 {
            return Some((u64::from_le_bytes(field[..8].try_into().ok()?), u64::from_le_bytes(field[8..16].try_into().ok()?)));
        }
        extra = &extra[4 + n..];
    }
    None
}
