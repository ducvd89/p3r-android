//! The zstd decoder of `third_party`, as the shared `.nup` reader asks for it.

use crate::nup::Codec;
use std::ffi::{CStr, c_char, c_void};
use std::io::{Read, Write};

#[repr(C)]
struct ZBuffer {
    data: *mut c_void,
    size: usize,
    pos: usize,
}

unsafe extern "C" {
    fn ZSTD_decompress(dst: *mut c_void, cap: usize, src: *const c_void, size: usize) -> usize;
    fn ZSTD_isError(code: usize) -> u32;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
    fn ZSTD_createDStream() -> *mut c_void;
    fn ZSTD_freeDStream(s: *mut c_void) -> usize;
    fn ZSTD_decompressStream(s: *mut c_void, out: *mut ZBuffer, input: *mut ZBuffer) -> usize;
}

fn check(code: usize) -> Result<usize, String> {
    // SAFETY: both take any value; the name is a static string.
    unsafe { if ZSTD_isError(code) != 0 { Err(format!("zstd: {}", CStr::from_ptr(ZSTD_getErrorName(code)).to_string_lossy())) } else { Ok(code) } }
}

struct Stream(*mut c_void);

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the stream made in `stream`, freed once; NULL is accepted.
        unsafe { ZSTD_freeDStream(self.0) };
    }
}

pub struct Zstd;

impl Codec for Zstd {
    fn decompress(&self, src: &[u8], dst: &mut [u8]) -> Result<(), String> {
        // SAFETY: the two buffers with their own lengths.
        let n = check(unsafe { ZSTD_decompress(dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len()) })?;
        if n == dst.len() { Ok(()) } else { Err("zstd: short frame".into()) }
    }

    fn stream(&self, src: &mut dyn Read, dst: &mut dyn Write) -> Result<(), String> {
        const CHUNK: usize = 1 << 20;
        // SAFETY: no arguments.
        let s = Stream(unsafe { ZSTD_createDStream() });
        if s.0.is_null() {
            return Err("zstd: out of memory".into());
        }
        let (mut ib, mut ob) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
        let mut left = 1;
        loop {
            let n = src.read(&mut ib).map_err(|e| e.to_string())?;
            if n == 0 {
                return if left == 0 { Ok(()) } else { Err("zstd: the frame ends early".into()) };
            }
            let mut input = ZBuffer { data: ib.as_mut_ptr().cast(), size: n, pos: 0 };
            // until the input is used and the decoder holds nothing back
            loop {
                let mut out = ZBuffer { data: ob.as_mut_ptr().cast(), size: CHUNK, pos: 0 };
                // SAFETY: both buffers describe live memory of the given size.
                left = check(unsafe { ZSTD_decompressStream(s.0, &mut out, &mut input) })?;
                dst.write_all(&ob[..out.pos]).map_err(|e| e.to_string())?;
                if input.pos == input.size && out.pos < out.size {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nup::testing::frame;

    #[test]
    fn a_frame_both_ways_and_a_damaged_one() {
        let data = vec![5u8; 200_000];
        let z = frame(&data);
        let mut d = vec![0; data.len()];
        Zstd.decompress(&z, &mut d).unwrap();
        assert_eq!(d, data);
        let mut out = Vec::new();
        Zstd.stream(&mut &z[..], &mut out).unwrap();
        assert_eq!(out, data);
        assert!(Zstd.decompress(&z[..100], &mut d).is_err());
        assert!(Zstd.stream(&mut &z[..100], &mut Vec::new()).is_err());
    }
}
