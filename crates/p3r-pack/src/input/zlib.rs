//! zlib streams, through the system's libz.

use super::{Error, Result};
use std::ffi::{c_int, c_ulong};

unsafe extern "C" {
    fn uncompress(dst: *mut u8, dst_len: *mut c_ulong, src: *const u8, src_len: c_ulong) -> c_int;
}

/// The most a deflate stream expands.
pub const RATIO: usize = 1032;

/// Inflates one whole zlib stream that must fill `dst` exactly.
pub fn inflate(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let mut n = dst.len() as c_ulong;
    // SAFETY: both buffers with their own lengths; libz writes no more than `n` and sets it to what it wrote.
    let code = unsafe { uncompress(dst.as_mut_ptr(), &mut n, src.as_ptr(), src.len() as c_ulong) };
    if code != 0 {
        return Err(Error(format!("zlib: the stream does not inflate (code {code})")));
    }
    if n as usize != dst.len() {
        return Err(Error(format!("zlib: {n:#x} bytes, not {:#x}", dst.len())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testing::deflate_stored;

    #[test]
    fn exact_size_or_an_error() {
        let z = deflate_stored(b"hello");
        let mut d = [0; 5];
        inflate(&z, &mut d).unwrap();
        assert_eq!(&d, b"hello");
        assert!(inflate(&z, &mut [0; 4]).is_err());
        assert!(inflate(&z, &mut [0; 6]).is_err());
        assert!(inflate(&z[..z.len() - 1], &mut [0; 5]).is_err());
    }
}
